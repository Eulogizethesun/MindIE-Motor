// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Configuration file hot-reload watcher, ported from
//! `motor/common/utils/config_watcher.py`.
//!
//! The Python implementation wraps `watchdog` and debounces successive events
//! by `debounce_seconds` measured from the last *successful* reload. The Rust
//! port keeps that rule in [`DebounceState`] (a pure, clock-injected state
//! machine that is unit-tested) and uses `notify` only for the transport.
//! Event mapping matches the Python handler:
//!
//! * `on_modified` → the event path must equal the absolute config path;
//! * `on_moved` → the destination path is matched (atomic replace);
//! * rename-from and directory events are ignored.

use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notify::event::{EventKind, ModifyKind, RenameMode};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};

/// inotify instance limit probed for the error hint.
pub const INOTIFY_MAX_USER_INSTANCES_PATH: &str = "/proc/sys/fs/inotify/max_user_instances";
/// inotify watch limit probed for the error hint.
pub const INOTIFY_MAX_USER_WATCHES_PATH: &str = "/proc/sys/fs/inotify/max_user_watches";
/// Default debounce window (`ConfigFileHandler.debounce_seconds = 1.0`).
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_secs(1);

/// Reload callback: `Ok(true)` = reloaded, `Ok(false)` = rejected, `Err` = the
/// Python callback raised.
pub type ReloadFn = Box<dyn FnMut() -> Result<bool, String> + Send>;
/// Post-reload propagation callback.
pub type UpdatedFn = Box<dyn FnMut() -> Result<(), String> + Send>;

/// Result of [`start_config_watcher`].
pub enum WatchStart {
    /// Watcher thread is running.
    Started(ConfigWatcher),
    /// A watcher is already attached to this application.
    AlreadyStarted,
    /// The config file does not exist yet; Python logs a warning and skips.
    MissingPath,
    /// The underlying watcher could not be created (message already logged).
    Failed(String),
}

/// The debounce rule, extracted from the file-system backend.
#[derive(Debug)]
pub struct DebounceState {
    config_path: PathBuf,
    debounce: Duration,
    last_reload: Option<Instant>,
}

impl DebounceState {
    /// Build the state for `config_path` (made absolute like `os.path.abspath`).
    pub fn new(config_path: impl AsRef<Path>, debounce: Duration) -> Self {
        Self {
            config_path: absolute(config_path.as_ref()),
            debounce,
            last_reload: None,
        }
    }

    /// Absolute config path being watched.
    #[must_use]
    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    /// Debounce window.
    #[must_use]
    pub fn debounce(&self) -> Duration {
        self.debounce
    }

    /// Whether an event on `changed` should trigger a reload at `now`.
    ///
    /// Path comparison is absolute-path equality. The window starts at the
    /// last successful reload (`last_reload`), so a failed reload does not
    /// suppress the next event — identical to the Python handler.
    pub fn should_trigger(&mut self, changed: &Path, now: Instant) -> bool {
        if absolute(changed) != self.config_path {
            return false;
        }
        !matches!(
            self.last_reload,
            Some(last) if now.duration_since(last) < self.debounce
        )
    }

    /// Record a successful reload at `now`.
    pub fn mark_reloaded(&mut self, now: Instant) {
        self.last_reload = Some(now);
    }

    /// Last successful reload instant.
    #[must_use]
    pub fn last_reload(&self) -> Option<Instant> {
        self.last_reload
    }
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn read_limit(path: &str) -> i64 {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| text.trim().parse::<i64>().ok())
        .unwrap_or(-1)
}

/// Build the three-line hint for an inotify limit error.
///
/// Returns `None` for unrelated errors. The limits are passed in so the text
/// is testable without `/proc`.
#[must_use]
pub fn limit_error_messages(
    error: &str,
    instance_limit: i64,
    watch_limit: i64,
) -> Option<Vec<String>> {
    if error.contains("inotify instance limit reached") {
        return Some(vec![
            format!(
                "Failed to start config watcher: inotify instance limit reached. \
                 Please increase fs.inotify.max_user_instances limit. Current limit: {instance_limit}"
            ),
            format!(
                "You can temporarily fix this by running: echo 1024 | sudo tee {INOTIFY_MAX_USER_INSTANCES_PATH}"
            ),
            "For permanent fix, add 'fs.inotify.max_user_instances=1024' to /etc/sysctl.conf"
                .to_string(),
        ]);
    }
    if error.contains("inotify watch limit reached") {
        return Some(vec![
            format!(
                "Failed to start config watcher: inotify watch limit reached. \
                 Please increase fs.inotify.max_user_watches limit. Current limit: {watch_limit}"
            ),
            format!(
                "You can temporarily fix this by running: echo 524288 | sudo tee {INOTIFY_MAX_USER_WATCHES_PATH}"
            ),
            "For permanent fix, add 'fs.inotify.max_user_watches=524288' to /etc/sysctl.conf"
                .to_string(),
        ]);
    }
    None
}

fn log_start_failure(error: &str) {
    if let Some(lines) = limit_error_messages(
        error,
        read_limit(INOTIFY_MAX_USER_INSTANCES_PATH),
        read_limit(INOTIFY_MAX_USER_WATCHES_PATH),
    ) {
        for line in lines {
            tracing::error!("{line}");
        }
    } else {
        tracing::error!("Failed to start config watcher: {error}");
    }
}

/// Event paths that the Python handler would inspect.
fn event_paths(event: &notify::Event) -> &[PathBuf] {
    match event.kind {
        // `on_moved` checks the destination only.
        EventKind::Modify(ModifyKind::Name(RenameMode::From)) => &[],
        EventKind::Modify(_) | EventKind::Create(_) => &event.paths,
        _ => &[],
    }
}

struct Callbacks {
    reload: ReloadFn,
    on_updated: Option<UpdatedFn>,
}

/// A started watcher. Dropping it stops the backend thread.
pub struct ConfigWatcher {
    watcher: Option<RecommendedWatcher>,
    alive: Arc<AtomicBool>,
    config_path: PathBuf,
}

impl ConfigWatcher {
    /// Whether the backend is still running.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    /// Absolute path being watched.
    #[must_use]
    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    /// Stop the watcher (idempotent; also happens on drop).
    pub fn stop(&mut self) {
        if let Some(watcher) = self.watcher.take() {
            drop(watcher);
        }
        self.alive.store(false, Ordering::Release);
    }
}

impl Drop for ConfigWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Start watching `config_path`.
///
/// The Python `start()` logs and returns when the file is missing; the Rust
/// port reports [`WatchStart::MissingPath`] so the caller can decide.
pub fn start_config_watcher(
    config_path: impl AsRef<Path>,
    debounce: Duration,
    reload: ReloadFn,
    on_updated: Option<UpdatedFn>,
) -> WatchStart {
    let path = absolute(config_path.as_ref());
    if !path.exists() {
        tracing::warn!("Configuration file does not exist: {}", path.display());
        return WatchStart::MissingPath;
    }
    let directory = path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    let state = Arc::new(Mutex::new(DebounceState::new(&path, debounce)));
    let callbacks = Arc::new(Mutex::new(Callbacks { reload, on_updated }));
    let watched_path = path.clone();

    let handler = move |result: Result<notify::Event, notify::Error>| {
        let event = match result {
            Ok(event) => event,
            Err(error) => {
                tracing::error!("Config watcher error: {error}");
                return;
            }
        };
        for changed in event_paths(&event) {
            let now = Instant::now();
            let matched = state
                .lock()
                .map(|mut guard| guard.should_trigger(changed, now))
                .unwrap_or(false);
            if !matched {
                continue;
            }
            tracing::info!(
                "Configuration file change detected: {}",
                watched_path.display()
            );
            let mut guard = match callbacks.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            let reload_result = catch_unwind(AssertUnwindSafe(|| (guard.reload)()));
            let reloaded = match reload_result {
                Ok(Ok(true)) => true,
                Ok(Ok(false)) => {
                    tracing::error!("Configuration reload failed");
                    false
                }
                Ok(Err(error)) => {
                    tracing::error!("Error during configuration reload: {error}");
                    false
                }
                Err(_) => {
                    tracing::error!("Error during configuration reload: callback panicked");
                    false
                }
            };
            if !reloaded {
                continue;
            }
            tracing::info!("Configuration reloaded successfully");
            if let Ok(mut debounce_state) = state.lock() {
                debounce_state.mark_reloaded(now);
            }
            if let Some(on_updated) = guard.on_updated.as_mut() {
                let updated = catch_unwind(AssertUnwindSafe(on_updated));
                match updated {
                    Ok(Ok(())) => {
                        tracing::info!("Configuration update callback executed successfully");
                    }
                    Ok(Err(error)) => {
                        tracing::error!("Error during configuration update callback: {error}");
                    }
                    Err(_) => {
                        tracing::error!(
                            "Error during configuration update callback: callback panicked"
                        );
                    }
                }
            }
        }
    };

    let mut watcher = match notify::recommended_watcher(handler) {
        Ok(watcher) => watcher,
        Err(error) => {
            log_start_failure(&error.to_string());
            return WatchStart::Failed(error.to_string());
        }
    };
    if let Err(error) = watcher.watch(&directory, RecursiveMode::NonRecursive) {
        log_start_failure(&error.to_string());
        return WatchStart::Failed(error.to_string());
    }
    tracing::info!("Started watching configuration file: {}", path.display());
    WatchStart::Started(ConfigWatcher {
        watcher: Some(watcher),
        alive: Arc::new(AtomicBool::new(true)),
        config_path: path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("motor-rt-cw-{tag}-{}-{seq}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn path_comparison_is_absolute_and_debounced_from_last_success() {
        let dir = temp_dir("debounce");
        let file = dir.join("user_config.json");
        fs::write(&file, "{}").expect("write");
        let mut state = DebounceState::new(&file, Duration::from_secs(1));
        let t0 = Instant::now();

        assert!(state.should_trigger(&file, t0));
        assert_eq!(state.last_reload(), None);
        state.mark_reloaded(t0);

        // Inside the window: suppressed.
        assert!(!state.should_trigger(&file, t0 + Duration::from_millis(999)));
        // Window elapsed: triggers again.
        assert!(state.should_trigger(&file, t0 + Duration::from_secs(1)));

        // A different file never triggers.
        let other = dir.join("other.json");
        fs::write(&other, "{}").expect("write");
        assert!(!state.should_trigger(&other, t0 + Duration::from_secs(2)));

        // The debounce starts at the last *successful* reload: a new event is
        // admitted when the previous one failed (no mark_reloaded).
        assert!(state.should_trigger(&file, t0 + Duration::from_secs(2)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn limit_messages_match_python() {
        let instance = limit_error_messages("... inotify instance limit reached ...", 128, 0)
            .expect("instance hint");
        assert_eq!(instance.len(), 3);
        assert_eq!(
            instance[0],
            "Failed to start config watcher: inotify instance limit reached. \
             Please increase fs.inotify.max_user_instances limit. Current limit: 128"
        );
        assert!(
            instance[1].contains("echo 1024 | sudo tee /proc/sys/fs/inotify/max_user_instances")
        );
        assert_eq!(
            instance[2],
            "For permanent fix, add 'fs.inotify.max_user_instances=1024' to /etc/sysctl.conf"
        );

        let watch = limit_error_messages("... inotify watch limit reached ...", 0, 65536)
            .expect("watch hint");
        assert!(watch[0].contains("Current limit: 65536"));
        assert!(watch[1].contains("echo 524288 | sudo tee /proc/sys/fs/inotify/max_user_watches"));
        assert_eq!(
            watch[2],
            "For permanent fix, add 'fs.inotify.max_user_watches=524288' to /etc/sysctl.conf"
        );

        assert!(limit_error_messages("permission denied", 1, 1).is_none());
    }

    #[test]
    fn missing_path_is_reported_not_failed() {
        let dir = temp_dir("missing");
        let path = dir.join("absent.json");
        let started = start_config_watcher(&path, DEFAULT_DEBOUNCE, Box::new(|| Ok(true)), None);
        assert!(matches!(started, WatchStart::MissingPath));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn watcher_starts_and_stops() {
        let dir = temp_dir("lifecycle");
        let file = dir.join("user_config.json");
        fs::write(&file, "{}").expect("write");
        let started = start_config_watcher(
            &file,
            Duration::from_millis(50),
            Box::new(|| Ok(true)),
            None,
        );
        let mut watcher = match started {
            WatchStart::Started(watcher) => watcher,
            _ => panic!("watcher must start"),
        };
        assert!(watcher.is_alive());
        assert_eq!(watcher.config_path(), absolute(&file));
        watcher.stop();
        assert!(!watcher.is_alive());
        let _ = fs::remove_dir_all(&dir);
    }
}

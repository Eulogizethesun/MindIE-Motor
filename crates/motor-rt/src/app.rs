// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Daemon application lifecycle, ported from `motor/common/app/application.py`.
//!
//! [`Application`] owns an ordered module registry and reproduces the Python
//! semantics that the daemons depend on:
//!
//! * modules stop in reverse registration order and one failing module does
//!   not prevent the others from stopping;
//! * a successful config reload refreshes the loop interval, calls
//!   `update_config` on every module and then logs the new summary;
//! * the daemon loop ticks once per interval, reads stdin, and treats a
//!   case-insensitive `stop` line as shutdown; EOF waits one interval instead
//!   of busy-looping;
//! * `SIGINT` / `SIGTERM` set the same stop flag (`signal_hook` instead of
//!   Python's `signal.signal`).

use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::config_watch::{start_config_watcher, ConfigWatcher, WatchStart};

/// Default daemon tick (`Application(check_interval=1.0)`).
pub const DEFAULT_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// One long-running module managed by [`Application`].
///
/// `update_config` mirrors the Python duck-typed `module.update_config(config)`
/// hook; `stop` mirrors `module.stop()`. Errors are logged and do not abort
/// sibling modules.
pub trait Module: Send {
    /// Apply a hot-reloaded configuration.
    ///
    /// # Errors
    /// Returned as a string so the application can log it and continue.
    fn update_config(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// Stop the module.
    ///
    /// # Errors
    /// Returned as a string so the application can log it and continue.
    fn stop(&mut self) -> Result<(), String> {
        Ok(())
    }
}

impl<T: Module + ?Sized> Module for Box<T> {
    fn update_config(&mut self) -> Result<(), String> {
        (**self).update_config()
    }

    fn stop(&mut self) -> Result<(), String> {
        (**self).stop()
    }
}

/// Outcome of one [`LineSource::read_line`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadOutcome {
    /// A line arrived (without the trailing newline).
    Line(String),
    /// No line arrived within the timeout.
    Timeout,
    /// stdin reached EOF; the caller should wait one interval and continue.
    Eof,
}

/// Injectable stdin replacement so the daemon loop is testable.
pub trait LineSource {
    /// Read one line, blocking at most `timeout`.
    fn read_line(&mut self, timeout: Duration) -> ReadOutcome;
}

/// Real stdin reader. A background thread feeds lines so the loop can time out.
pub struct StdinLines {
    rx: mpsc::Receiver<String>,
    eof: bool,
}

impl Default for StdinLines {
    fn default() -> Self {
        Self::new()
    }
}

impl StdinLines {
    /// Spawn the stdin reader thread.
    #[must_use]
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("stdin-reader".to_string())
            .spawn(move || {
                let stdin = std::io::stdin();
                for line in stdin.lock().lines() {
                    match line {
                        Ok(line) => {
                            if tx.send(line).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            })
            .ok();
        Self { rx, eof: false }
    }
}

impl LineSource for StdinLines {
    fn read_line(&mut self, timeout: Duration) -> ReadOutcome {
        if self.eof {
            std::thread::sleep(timeout);
            return ReadOutcome::Eof;
        }
        match self.rx.recv_timeout(timeout) {
            Ok(line) => ReadOutcome::Line(line),
            Err(RecvTimeoutError::Timeout) => ReadOutcome::Timeout,
            Err(RecvTimeoutError::Disconnected) => {
                self.eof = true;
                ReadOutcome::Eof
            }
        }
    }
}

/// Outcome of [`AppCore::start_config_watcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartWatch {
    /// The watcher is attached and the backend is running.
    Started,
    /// A watcher is already attached.
    AlreadyStarted,
    /// The config file does not exist; Python logs a warning and skips.
    MissingPath,
    /// The backend could not be created (message already logged).
    Failed(String),
}

/// The shared half of an [`Application`]; clonable for watcher callbacks.
#[derive(Clone)]
pub struct AppCore {
    state: Arc<Mutex<AppState>>,
    stop: Arc<AtomicBool>,
}

struct AppState {
    check_interval: Duration,
    modules: Vec<(String, Box<dyn Module>)>,
    config_watcher: Option<ConfigWatcher>,
    interval_source: Option<Box<dyn Fn() -> Duration + Send>>,
    summary: Option<Box<dyn Fn() + Send>>,
    stop_errors: Vec<String>,
    update_errors: Vec<String>,
}

impl AppCore {
    fn new(check_interval: Duration) -> Self {
        Self {
            state: Arc::new(Mutex::new(AppState {
                check_interval,
                modules: Vec::new(),
                config_watcher: None,
                interval_source: None,
                summary: None,
                stop_errors: Vec::new(),
                update_errors: Vec::new(),
            })),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, AppState> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Register a module under `name` (Python `add_module`).
    pub fn add_module(&self, name: impl Into<String>, module: impl Module + 'static) {
        self.lock().modules.push((name.into(), Box::new(module)));
    }

    /// Registered module names in registration order.
    #[must_use]
    pub fn module_names(&self) -> Vec<String> {
        self.lock()
            .modules
            .iter()
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Current daemon tick interval.
    #[must_use]
    pub fn check_interval(&self) -> Duration {
        self.lock().check_interval
    }

    /// Install the interval reader used by config hot-reload.
    pub fn set_interval_source(&self, source: impl Fn() -> Duration + Send + 'static) {
        self.lock().interval_source = Some(Box::new(source));
    }

    /// Install the configuration-summary logger.
    pub fn set_config_summary(&self, summary: impl Fn() + Send + 'static) {
        self.lock().summary = Some(Box::new(summary));
    }

    /// Errors produced by the last [`Self::stop_all_modules`] pass.
    #[must_use]
    pub fn stop_errors(&self) -> Vec<String> {
        self.lock().stop_errors.clone()
    }

    /// Errors produced by the last [`Self::on_config_updated`] pass.
    #[must_use]
    pub fn update_errors(&self) -> Vec<String> {
        self.lock().update_errors.clone()
    }

    /// Ask the daemon loop to exit.
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    /// Whether shutdown was requested.
    #[must_use]
    pub fn stop_requested(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    /// Whether a config watcher is attached and alive.
    #[must_use]
    pub fn config_watcher_alive(&self) -> Option<bool> {
        self.lock()
            .config_watcher
            .as_ref()
            .map(ConfigWatcher::is_alive)
    }

    /// Propagate a successful reload to every module (Python `on_config_updated`).
    ///
    /// Order: refresh the loop interval, call `update_config` on each module,
    /// then emit the configuration summary.
    pub fn on_config_updated(&self) {
        let mut state = self.lock();
        if let Some(source) = state.interval_source.as_ref() {
            state.check_interval = source();
        }
        let mut errors = Vec::new();
        for (name, module) in &mut state.modules {
            match module.update_config() {
                Ok(()) => tracing::info!("Updated configuration for {name}"),
                Err(error) => {
                    tracing::error!("Failed to update configuration for {name:?}: {error}");
                    errors.push(format!("{name}: {error}"));
                }
            }
        }
        state.update_errors = errors;
        if let Some(summary) = state.summary.as_ref() {
            summary();
        }
    }

    /// Stop all modules in reverse registration order (Python `stop_all_modules`).
    pub fn stop_all_modules(&self) {
        let mut state = self.lock();
        let mut errors = Vec::new();
        for (name, module) in state.modules.iter_mut().rev() {
            match module.stop() {
                Ok(()) => {}
                Err(error) => {
                    tracing::error!("Failed to stop module {name:?}: {error}");
                    errors.push(format!("{name}: {error}"));
                }
            }
        }
        state.stop_errors = errors;
        state.modules.clear();
        tracing::info!("All modules stopped.");
    }

    /// Stop modules and the config watcher (Python `shutdown`).
    pub fn shutdown(&self) {
        self.stop_all_modules();
        let watcher = self.lock().config_watcher.take();
        if let Some(mut watcher) = watcher {
            watcher.stop();
            tracing::info!("Configuration file watcher stopped");
        }
    }

    /// Start the config watcher for `config_path`.
    ///
    /// Mirrors `Application._start_config_watcher`: a missing path is skipped,
    /// an already-attached watcher is a no-op.
    pub fn start_config_watcher(
        &self,
        config_path: impl AsRef<std::path::Path>,
        debounce: Duration,
        reload: impl FnMut() -> Result<bool, String> + Send + 'static,
    ) -> StartWatch {
        if self.config_watcher_alive().is_some() {
            return StartWatch::AlreadyStarted;
        }
        let core = self.clone();
        let outcome = start_config_watcher(
            config_path,
            debounce,
            Box::new(reload),
            Some(Box::new(move || {
                core.on_config_updated();
                Ok(())
            })),
        );
        match outcome {
            WatchStart::Started(watcher) => {
                let mut state = self.lock();
                if state.config_watcher.is_some() {
                    drop(watcher);
                    return StartWatch::AlreadyStarted;
                }
                state.config_watcher = Some(watcher);
                drop(state);
                tracing::info!("Configuration file watcher started");
                StartWatch::Started
            }
            WatchStart::AlreadyStarted => StartWatch::AlreadyStarted,
            WatchStart::MissingPath => StartWatch::MissingPath,
            WatchStart::Failed(error) => StartWatch::Failed(error),
        }
    }
}

/// Daemon application with signal handlers and a blocking run loop.
pub struct Application {
    core: AppCore,
    signal_ids: Vec<signal_hook::SigId>,
}

impl Application {
    /// Create an application with the given daemon tick.
    #[must_use]
    pub fn new(check_interval: Duration) -> Self {
        Self {
            core: AppCore::new(check_interval),
            signal_ids: Vec::new(),
        }
    }

    /// Shared core (clonable; safe to hand to callbacks).
    #[must_use]
    pub fn core(&self) -> AppCore {
        self.core.clone()
    }

    /// Register a module under `name`.
    pub fn add_module(&self, name: impl Into<String>, module: impl Module + 'static) {
        self.core.add_module(name, module);
    }

    /// Delegating accessor for the shared core.
    #[must_use]
    pub fn handle(&self) -> &AppCore {
        &self.core
    }

    /// Ask the loop to exit.
    pub fn request_stop(&self) {
        self.core.request_stop();
    }

    /// Whether shutdown was requested.
    #[must_use]
    pub fn stop_requested(&self) -> bool {
        self.core.stop_requested()
    }

    /// Install `SIGINT` / `SIGTERM` handlers that set the stop flag.
    ///
    /// # Errors
    /// Returns the `signal_hook` error text when registration fails.
    pub fn install_signal_handlers(&mut self) -> Result<(), String> {
        if !self.signal_ids.is_empty() {
            return Ok(());
        }
        let mut ids = Vec::new();
        #[cfg(unix)]
        {
            for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
                match signal_hook::flag::register(signal, self.core.stop.clone()) {
                    Ok(id) => ids.push(id),
                    Err(error) => {
                        tracing::warn!("Cannot register signal handler for {signal}: {error}");
                    }
                }
            }
        }
        #[cfg(not(unix))]
        {
            match signal_hook::flag::register(signal_hook::consts::SIGINT, self.core.stop.clone()) {
                Ok(id) => ids.push(id),
                Err(error) => {
                    tracing::warn!("Cannot register signal handler for SIGINT: {error}");
                }
            }
        }
        if ids.is_empty() {
            return Err("no signal handler could be registered".to_string());
        }
        self.signal_ids = ids;
        Ok(())
    }

    /// Run the daemon loop until `stop` is requested, then shut down and
    /// return the process exit code (Python `run`).
    ///
    /// `on_tick` is the Python `_on_daemon_tick` hook.
    pub fn run<F: FnMut()>(&mut self, input: &mut dyn LineSource, mut on_tick: F) -> i32 {
        if let Err(error) = self.install_signal_handlers() {
            tracing::warn!("Signal handlers unavailable: {error}");
        }
        tracing::info!(
            "Entering daemon loop (interval={:.1}s)",
            self.core.check_interval().as_secs_f64()
        );
        while !self.core.stop_requested() {
            on_tick();
            let interval = self.core.check_interval();
            match input.read_line(interval) {
                ReadOutcome::Line(line) => {
                    if line.trim().eq_ignore_ascii_case("stop") {
                        self.core.request_stop();
                        break;
                    }
                }
                ReadOutcome::Timeout | ReadOutcome::Eof => {}
            }
        }
        tracing::info!("Daemon loop exited.");
        self.core.shutdown();
        self.exit_code()
    }

    /// Process exit code. Defaults to `-1` so k8s reschedules the pod.
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        -1
    }
}

impl Drop for Application {
    fn drop(&mut self) {
        for id in self.signal_ids.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ScriptedLines {
        script: Vec<ReadOutcome>,
        index: usize,
    }

    impl ScriptedLines {
        fn new(script: Vec<ReadOutcome>) -> Self {
            Self { script, index: 0 }
        }
    }

    impl LineSource for ScriptedLines {
        fn read_line(&mut self, _timeout: Duration) -> ReadOutcome {
            let outcome = self
                .script
                .get(self.index)
                .cloned()
                .unwrap_or(ReadOutcome::Eof);
            self.index += 1;
            outcome
        }
    }

    #[test]
    fn run_stops_on_case_insensitive_stop_line() {
        let mut app = Application::new(Duration::from_millis(1));
        let mut lines = ScriptedLines::new(vec![
            ReadOutcome::Line("keep-going".to_string()),
            ReadOutcome::Line("  StOp ".to_string()),
            ReadOutcome::Line("never-read".to_string()),
        ]);
        let mut ticks = 0;
        let code = app.run(&mut lines, || ticks += 1);
        assert_eq!(code, -1);
        assert!(app.stop_requested());
        assert_eq!(ticks, 2);
        assert_eq!(lines.index, 2);
    }

    #[test]
    fn eof_does_not_busy_loop_or_stop() {
        let mut app = Application::new(Duration::from_millis(1));
        let mut lines = ScriptedLines::new(vec![
            ReadOutcome::Eof,
            ReadOutcome::Timeout,
            ReadOutcome::Line("stop".to_string()),
        ]);
        let mut ticks = 0;
        let code = app.run(&mut lines, || ticks += 1);
        assert_eq!(code, -1);
        assert_eq!(ticks, 3);
    }

    #[test]
    fn interval_defaults_and_exit_code_match_python() {
        let app = Application::new(Duration::from_secs(2));
        assert_eq!(app.handle().check_interval(), Duration::from_secs(2));
        assert_eq!(app.exit_code(), -1);
        assert!(!app.stop_requested());
        assert_eq!(app.handle().config_watcher_alive(), None);
    }
}

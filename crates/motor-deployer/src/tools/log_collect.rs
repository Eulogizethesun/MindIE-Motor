// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Kubernetes log collector (PLAN §p20 细节 batch B).
//!
//! Rust port of `examples/deployer/log_collect/log_monitor.py`. The reference
//! tails every Pod in a namespace with `kubectl logs -f`, strips ANSI colour,
//! rotates `{pod}_{node}_{n}.log` files, reconnects with `--since-time`, and
//! applies exponential backoff when a stream fails immediately.
//!
//! The port keeps the Python shape: one collector thread per Pod, a stop file
//! `stop_log_<namespace>`, a five second idle exit, and the same file naming.
//! It differs in exactly one place: Python rewrites its process title with
//! `setproctitle` (falling back to `.log_monitor_<ns>.pid`); a Rust process
//! cannot rewrite its `cmdline`, so the PID file is always written and
//! `delete.sh` kills through it.

use std::collections::HashMap;
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Node name used when `kubectl get pod` cannot tell us where the Pod runs.
pub const UNKNOWN_NODE_NAME: &str = "unknown";
/// Exit after this many seconds without Pods in the namespace.
pub const IDLE_EXIT_SECONDS: u64 = 5;
/// Restart-backoff window; the counter resets after this quiet period.
pub const BACKOFF_WINDOW_SECONDS: u64 = 60;
/// First restart delay.
pub const BACKOFF_BASE_SECONDS: u64 = 2;
/// Backoff ceiling.
pub const BACKOFF_MAX_SECONDS: u64 = 120;
/// A `kubectl logs -f` that lived this long without output is a quiet
/// disconnect, not a crash loop.
pub const QUIET_FOLLOW_SECONDS: u64 = 10;

const DEFAULT_TARGET_LOG: &str = "./log/";
const DEFAULT_MAX_LOG_SIZE: i64 = 10_000_000;
const DEFAULT_BACKUP_COUNT: i64 = 10;
const CONFIG_SECTION: &str = "LogSetting";
const DEFAULT_SECTION: &str = "DEFAULT";

/// Parsed `[LogSetting]` values with Python defaults applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogSettings {
    /// Kubernetes namespace (`name_space`).
    pub name_space: String,
    /// Raw `out_path` value (relative paths resolve against the script dir).
    pub out_path: String,
    /// Rotate a log file once it would exceed this many bytes.
    pub max_log_size: i64,
    /// Number of rotated backups to keep.
    pub backup_count: i64,
}

impl Default for LogSettings {
    fn default() -> Self {
        Self {
            name_space: String::new(),
            out_path: DEFAULT_TARGET_LOG.to_string(),
            max_log_size: DEFAULT_MAX_LOG_SIZE,
            backup_count: DEFAULT_BACKUP_COUNT,
        }
    }
}

/// Read and validate a `log_config.ini` document.
///
/// # Errors
/// Missing/unreadable file, missing `[LogSetting]`, a non-integer size or a
/// non-positive size / negative backup count (same rejections as the Python
/// reference, which calls `sys.exit(1)`).
pub fn read_config(text: &str) -> Result<LogSettings, String> {
    let ini = parse_ini(text)?;
    if ini.section(CONFIG_SECTION).is_none() {
        return Err(format!(
            "The [{CONFIG_SECTION}] section is missing; add it and required keys"
        ));
    }
    let max_log_size = ini.get_int(CONFIG_SECTION, "max_log_size", DEFAULT_MAX_LOG_SIZE)?;
    let backup_count = ini.get_int(CONFIG_SECTION, "backup_count", DEFAULT_BACKUP_COUNT)?;
    let name_space = ini
        .get(CONFIG_SECTION, "name_space")
        .unwrap_or_default()
        .trim()
        .to_string();
    let out_raw = ini
        .get(CONFIG_SECTION, "out_path")
        .unwrap_or_default()
        .trim()
        .to_string();
    let out_path = if out_raw.is_empty() {
        DEFAULT_TARGET_LOG.to_string()
    } else {
        out_raw
    };
    if max_log_size <= 0 {
        return Err(format!("max_log_size must be positive, got {max_log_size}"));
    }
    if backup_count < 0 {
        return Err(format!(
            "backup_count must be non-negative, got {backup_count}"
        ));
    }
    Ok(LogSettings {
        name_space,
        out_path,
        max_log_size,
        backup_count,
    })
}

/// Read and validate a `log_config.ini` file.
///
/// # Errors
/// Propagates I/O failures and [`read_config`] validation.
pub fn read_config_file(path: &Path) -> Result<LogSettings, String> {
    let text = fs::read_to_string(path).map_err(|error| {
        format!(
            "The configuration file {} does not exist or cannot be read: {error}",
            path.display()
        )
    })?;
    read_config(&text)
}

/// Minimal `configparser` model (sections, `=`/`:` separators, continuations).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ini {
    sections: Vec<(String, Vec<(String, String)>)>,
}

impl Ini {
    /// Options of one section, if it exists.
    #[must_use]
    pub fn section(&self, name: &str) -> Option<&[(String, String)]> {
        self.sections
            .iter()
            .find(|(section, _)| section == name)
            .map(|(_, options)| options.as_slice())
    }

    /// `config[section].get(key)` including `[DEFAULT]` fallbacks.
    #[must_use]
    pub fn get(&self, section: &str, key: &str) -> Option<String> {
        let own = self.section(section)?;
        if let Some((_, value)) = own.iter().find(|(name, _)| name == key) {
            return Some(value.clone());
        }
        self.section(DEFAULT_SECTION).and_then(|defaults| {
            defaults
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
        })
    }

    /// `getint`: the value must parse as a base-10 integer.
    ///
    /// # Errors
    /// Reports the offending value (the reference exits 1 on `ValueError`).
    pub fn get_int(&self, section: &str, key: &str, default: i64) -> Result<i64, String> {
        let Some(raw) = self.get(section, key) else {
            return Ok(default);
        };
        raw.trim()
            .parse::<i64>()
            .map_err(|_| format!("Invalid integer in [{section}] ({key}): {raw:?}"))
    }
}

fn is_comment(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with('#') || trimmed.starts_with(';')
}

/// Parse the configparser subset used by `log_config.ini`.
///
/// # Errors
/// Duplicate sections/options, a value before the first section, or an
/// unclosed continuation.
pub fn parse_ini(text: &str) -> Result<Ini, String> {
    let mut ini = Ini::default();
    let mut current: Option<usize> = None;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        if is_comment(line) {
            continue;
        }
        let trimmed = line.trim();
        if let Some(name) = trimmed
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            let name = name.trim();
            if ini.sections.iter().any(|(section, _)| section == name) {
                return Err(format!("duplicate section: {name}"));
            }
            ini.sections.push((name.to_string(), Vec::new()));
            current = Some(ini.sections.len() - 1);
            continue;
        }
        let Some(index) = current else {
            return Err(format!("option before any section: {trimmed}"));
        };
        let separator = trimmed
            .char_indices()
            .find(|(_, character)| *character == '=' || *character == ':')
            .map(|(offset, _)| offset);
        if let Some(offset) = separator {
            let key = trimmed[..offset].trim().to_ascii_lowercase();
            let value = trimmed[offset + 1..].trim().to_string();
            let options = &mut ini.sections[index].1;
            if options.iter().any(|(name, _)| name == &key) {
                return Err(format!("duplicate option: {key}"));
            }
            options.push((key, value));
        } else if line.starts_with(char::is_whitespace) {
            let options = &mut ini.sections[index].1;
            let Some((_, value)) = options.last_mut() else {
                return Err(format!("continuation without an option: {trimmed}"));
            };
            value.push('\n');
            value.push_str(trimmed);
        } else {
            return Err(format!("invalid line: {trimmed}"));
        }
    }
    Ok(ini)
}

/// Lexical `os.path.normpath`: collapse `.`/`..` and duplicate separators.
#[must_use]
pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    let mut prefix = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                let can_pop = parts.last().is_some_and(|last| last.to_str() != Some(".."));
                if can_pop {
                    parts.pop();
                } else if !path.is_absolute() {
                    parts.push("..".into());
                }
            }
            std::path::Component::RootDir => {
                prefix.push(std::path::MAIN_SEPARATOR.to_string());
            }
            std::path::Component::Prefix(prefix_component) => {
                prefix.push(prefix_component.as_os_str());
            }
            std::path::Component::Normal(part) => parts.push(part.to_owned()),
        }
    }
    let mut normalized = prefix;
    for part in parts {
        normalized.push(part);
    }
    if normalized.as_os_str().is_empty() {
        normalized.push(".");
    }
    normalized
}

/// `os.path.isabs` with POSIX semantics on every host.
#[must_use]
pub fn is_absolute(path: &str) -> bool {
    Path::new(path).is_absolute() || path.starts_with('/')
}

/// Resolve `out_path` against the script directory.
#[must_use]
pub fn resolve_out_base(script_dir: &Path, out_path: &str) -> PathBuf {
    let raw = Path::new(out_path);
    if is_absolute(out_path) {
        lexical_normalize(raw)
    } else {
        lexical_normalize(&script_dir.join(raw))
    }
}

/// `<out_base>/<stamp>`.
#[must_use]
pub fn session_dir(out_base: &Path, stamp: &str) -> PathBuf {
    out_base.join(stamp)
}

/// Local wall-clock stamp `%Y%m%d_%H%M%S` (UTC when `date` is unavailable).
#[must_use]
pub fn local_stamp() -> String {
    #[cfg(unix)]
    {
        if let Ok(output) = Command::new("date").arg("+%Y%m%d_%H%M%S").output() {
            if output.status.success() {
                let stamp = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !stamp.is_empty() {
                    return stamp;
                }
            }
        }
    }
    utc_stamp(now_seconds())
}

/// Current Unix time in seconds (clamped at zero).
#[must_use]
pub fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// `%Y%m%d_%H%M%S` for a Unix timestamp (UTC).
#[must_use]
pub fn utc_stamp(seconds: u64) -> String {
    let (year, month, day, hour, minute, second) = civil_from_unix(seconds);
    format!("{year:04}{month:02}{day:02}_{hour:02}{minute:02}{second:02}")
}

/// `kubectl logs --since-time` value: RFC3339 UTC with a two second lookback.
#[must_use]
pub fn since_time(seconds: u64, lookback: u64) -> String {
    let (year, month, day, hour, minute, second) =
        civil_from_unix(seconds.saturating_sub(lookback));
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn civil_from_unix(seconds: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (seconds / 86_400) as i64;
    let remainder = seconds % 86_400;
    let hour = (remainder / 3_600) as u32;
    let minute = ((remainder % 3_600) / 60) as u32;
    let second = (remainder % 60) as u32;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_position = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_position + 2) / 5 + 1) as u32;
    let month_value = if month_position < 10 {
        month_position + 3
    } else {
        month_position - 9
    };
    let month = u32::try_from(month_value).unwrap_or(1);
    let year = if month <= 2 { year + 1 } else { year };
    (year, month, day, hour, minute, second)
}

/// Remove SGR colour escapes (`\x1b[32m`, `\x1b[0m`).
///
/// Only the reference regex `\x1b\[[0-9;]*m` is removed; any other escape
/// (for example `\x1b[2J`) is preserved byte for byte.
#[must_use]
pub fn strip_ansi(line: &str) -> String {
    let characters: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut index = 0_usize;
    while index < characters.len() {
        if characters[index] == '\u{1b}' && characters.get(index + 1) == Some(&'[') {
            let mut end = index + 2;
            while end < characters.len()
                && (characters[end].is_ascii_digit() || characters[end] == ';')
            {
                end += 1;
            }
            if characters.get(end) == Some(&'m') {
                index = end + 1;
                continue;
            }
        }
        out.push(characters[index]);
        index += 1;
    }
    out
}

/// Classification of one `kubectl logs -f` session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullOutcome {
    /// At least one line was written.
    Wrote,
    /// No lines, but the follow lived at least [`QUIET_FOLLOW_SECONDS`].
    Quiet,
    /// No lines and an immediate exit.
    Failed,
}

/// Classify a stream session (reference `_pull_outcome`).
#[must_use]
pub fn classify_outcome(wrote: bool, elapsed: Duration) -> PullOutcome {
    if wrote {
        PullOutcome::Wrote
    } else if elapsed.as_secs() >= QUIET_FOLLOW_SECONDS {
        PullOutcome::Quiet
    } else {
        PullOutcome::Failed
    }
}

/// Delay for restart number `count` (`2 * 2^count`, capped at 120s).
#[must_use]
pub fn backoff_delay(count: u32) -> u64 {
    BACKOFF_BASE_SECONDS
        .saturating_mul(1_u64.checked_shl(count).unwrap_or(u64::MAX))
        .min(BACKOFF_MAX_SECONDS)
}

/// Per-Pod exponential backoff state (reference `_pod_backoff`).
#[derive(Debug, Default)]
pub struct Backoff {
    state: HashMap<String, (u32, Instant)>,
}

impl Backoff {
    /// Register a restart and return the delay to sleep.
    pub fn next_delay(&mut self, pod: &str, now: Instant) -> u64 {
        let (count, first) = match self.state.get(pod) {
            None => (0_u32, now),
            Some((count, first)) => {
                if now.duration_since(*first).as_secs() > BACKOFF_WINDOW_SECONDS {
                    (0, now)
                } else {
                    (count.saturating_add(1), *first)
                }
            }
        };
        self.state.insert(pod.to_string(), (count, first));
        backoff_delay(count)
    }

    /// Count recorded for a Pod (tests/diagnostics).
    #[must_use]
    pub fn count(&self, pod: &str) -> Option<u32> {
        self.state.get(pod).map(|(count, _)| *count)
    }
}

/// First unused `{pod}_{node}_{n}.log` starting at `start_index`.
#[must_use]
pub fn allocate_unique_log_path(
    target_dir: &Path,
    pod: &str,
    node: &str,
    start_index: u64,
    exists: impl Fn(&Path) -> bool,
) -> (PathBuf, u64) {
    let mut index = start_index;
    loop {
        let candidate = target_dir.join(format!("{pod}_{node}_{index}.log"));
        if !exists(&lexical_normalize(&candidate)) {
            return (candidate, index);
        }
        index = index.saturating_add(1);
    }
}

/// `kubectl get pod <pod> -n <ns> -o jsonpath={.spec.nodeName}`.
#[must_use]
pub fn pod_node_argv(kubectl: &Path, namespace: &str, pod: &str) -> Vec<String> {
    vec![
        kubectl.display().to_string(),
        "get".to_string(),
        "pod".to_string(),
        pod.to_string(),
        "-n".to_string(),
        namespace.to_string(),
        "-o".to_string(),
        "jsonpath={.spec.nodeName}".to_string(),
    ]
}

/// `kubectl get pod <pod> -n <ns> -o jsonpath={.status.phase}`.
#[must_use]
pub fn pod_phase_argv(kubectl: &Path, namespace: &str, pod: &str) -> Vec<String> {
    vec![
        kubectl.display().to_string(),
        "get".to_string(),
        "pod".to_string(),
        pod.to_string(),
        "-n".to_string(),
        namespace.to_string(),
        "-o".to_string(),
        "jsonpath={.status.phase}".to_string(),
    ]
}

/// `kubectl get pods -n <ns> -o wide`.
#[must_use]
pub fn list_pods_argv(kubectl: &Path, namespace: &str) -> Vec<String> {
    vec![
        kubectl.display().to_string(),
        "get".to_string(),
        "pods".to_string(),
        "-n".to_string(),
        namespace.to_string(),
        "-o".to_string(),
        "wide".to_string(),
    ]
}

/// `awk NR>1 {print $1}` argv used to skip the kubectl header row.
#[must_use]
pub fn pod_list_awk_argv(awk: &Path) -> Vec<String> {
    vec![awk.display().to_string(), "NR>1 {print $1}".to_string()]
}

/// `kubectl logs -f ...` argv, optionally bound to a `--since-time`.
#[must_use]
pub fn pull_log_argv(
    kubectl: &Path,
    namespace: &str,
    pod: &str,
    since: Option<&str>,
) -> Vec<String> {
    let mut argv = vec![
        kubectl.display().to_string(),
        "logs".to_string(),
        "-f".to_string(),
        "-n".to_string(),
        namespace.to_string(),
        pod.to_string(),
        "--all-containers=true".to_string(),
    ];
    if let Some(since) = since {
        argv.push("--since-time".to_string());
        argv.push(since.to_string());
    }
    argv
}

/// Rotating file writer equivalent to `logging.handlers.RotatingFileHandler`.
#[derive(Debug)]
pub struct RotatingFile {
    path: PathBuf,
    max_bytes: u64,
    backups: usize,
    file: File,
    size: u64,
}

impl RotatingFile {
    /// Open `path` in append mode, rotating at `max_bytes` and keeping
    /// `backups` numbered copies.
    ///
    /// # Errors
    /// Propagates creation/open failures.
    pub fn open(path: &Path, max_bytes: u64, backups: usize) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
        Ok(Self {
            path: path.to_path_buf(),
            max_bytes,
            backups,
            file,
            size,
        })
    }

    /// Write one record plus the logging terminator (`\n`), rotating first.
    ///
    /// # Errors
    /// Propagates write/rotate failures.
    pub fn write_line(&mut self, line: &str) -> io::Result<()> {
        let mut record = Vec::with_capacity(line.len() + 1);
        record.extend_from_slice(line.as_bytes());
        record.push(b'\n');
        let length = record.len() as u64;
        if self.max_bytes > 0 && self.size > 0 && self.size + length > self.max_bytes {
            self.rotate()?;
        }
        self.file.write_all(&record)?;
        self.file.flush()?;
        self.size += length;
        Ok(())
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file.flush()?;
        if self.backups == 0 {
            self.file = OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&self.path)?;
            self.size = 0;
            return Ok(());
        }
        let oldest = numbered(&self.path, self.backups);
        let _ = fs::remove_file(&oldest);
        for index in (1..self.backups).rev() {
            let from = numbered(&self.path, index);
            if from.exists() {
                fs::rename(&from, numbered(&self.path, index + 1))?;
            }
        }
        fs::rename(&self.path, numbered(&self.path, 1))?;
        self.file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&self.path)?;
        self.size = 0;
        Ok(())
    }
}

fn numbered(path: &Path, index: usize) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{index}"));
    PathBuf::from(name)
}

/// Configuration for one collector run.
#[derive(Clone, Debug)]
pub struct MonitorConfig {
    /// Namespace and rotation settings.
    pub settings: LogSettings,
    /// Session directory where `{pod}_{node}_{n}.log` files are created.
    pub target_log: PathBuf,
    /// Directory holding the scripts (used for relative `out_path`).
    pub script_dir: PathBuf,
    /// `kubectl` binary.
    pub kubectl: PathBuf,
    /// `awk` binary.
    pub awk: PathBuf,
}

impl MonitorConfig {
    /// Build a run configuration from parsed settings.
    #[must_use]
    pub fn new(settings: LogSettings, script_dir: &Path) -> Self {
        let out_base = resolve_out_base(script_dir, &settings.out_path);
        let target_log = session_dir(&out_base, &local_stamp());
        Self {
            settings,
            target_log,
            script_dir: script_dir.to_path_buf(),
            kubectl: PathBuf::from("/usr/bin/kubectl"),
            awk: PathBuf::from("/usr/bin/awk"),
        }
    }
}

#[derive(Default)]
struct SharedState {
    logged_save_paths: HashSet<PathBuf>,
    pod_log_next_slot: HashMap<String, u64>,
    pod_log_collector_generation: HashMap<String, u64>,
    backoff: Backoff,
}

/// Multi-Pod collector mirroring `LogMonitor`.
pub struct LogMonitor {
    config: MonitorConfig,
    exit_flag: Arc<AtomicBool>,
    idle: bool,
    threads: Vec<JoinHandle<()>>,
    shared: Arc<Mutex<SharedState>>,
}

impl LogMonitor {
    /// Create a monitor for `config`.
    #[must_use]
    pub fn new(config: MonitorConfig) -> Self {
        Self {
            config,
            exit_flag: Arc::new(AtomicBool::new(false)),
            idle: false,
            threads: Vec::new(),
            shared: Arc::new(Mutex::new(SharedState::default())),
        }
    }

    /// Stop flag shared with the collector threads.
    #[must_use]
    pub fn exit_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.exit_flag)
    }

    fn run_output(&self, argv: &[String]) -> Option<std::process::Output> {
        let (program, rest) = argv.split_first()?;
        Command::new(program)
            .args(rest)
            .stdin(Stdio::null())
            .output()
            .ok()
    }

    /// Node hosting `pod`, or [`UNKNOWN_NODE_NAME`].
    #[must_use]
    pub fn pod_node(&self, pod: &str) -> String {
        let argv = pod_node_argv(&self.config.kubectl, &self.config.settings.name_space, pod);
        let Some(output) = self.run_output(&argv) else {
            return UNKNOWN_NODE_NAME.to_string();
        };
        if !output.status.success() {
            return UNKNOWN_NODE_NAME.to_string();
        }
        let node = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if node.is_empty() {
            UNKNOWN_NODE_NAME.to_string()
        } else {
            node
        }
    }

    /// `Some(true)` Running, `Some(false)` not Running, `None` kubectl failed.
    #[must_use]
    pub fn pod_is_running(&self, pod: &str) -> Option<bool> {
        let argv = pod_phase_argv(&self.config.kubectl, &self.config.settings.name_space, pod);
        let output = self.run_output(&argv)?;
        if !output.status.success() {
            return None;
        }
        Some(String::from_utf8_lossy(&output.stdout).trim() == "Running")
    }

    /// Pod names in the namespace (`kubectl get pods -o wide | awk`).
    #[must_use]
    pub fn list_pods(&self) -> Option<Vec<String>> {
        let kits = list_pods_argv(&self.config.kubectl, &self.config.settings.name_space);
        let (program, rest) = kits.split_first()?;
        let output = Command::new(program)
            .args(rest)
            .stdin(Stdio::null())
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        // `awk NR>1 {print $1}`: skip the header row and keep column one.
        let text = String::from_utf8_lossy(&output.stdout);
        let pods: Vec<String> = text
            .lines()
            .skip(1)
            .filter_map(|line| line.split_whitespace().next())
            .map(str::to_string)
            .collect();
        Some(pods)
    }

    /// One long-lived `kubectl logs -f` session appended to `file_path`.
    #[must_use]
    pub fn pull_log(
        &self,
        pod: &str,
        file_path: &Path,
        interval: Duration,
        since: Option<&str>,
    ) -> PullOutcome {
        let started = Instant::now();
        let max_bytes = u64::try_from(self.config.settings.max_log_size).unwrap_or(0);
        let backups = usize::try_from(self.config.settings.backup_count).unwrap_or(0);
        let mut writer = match RotatingFile::open(file_path, max_bytes, backups) {
            Ok(writer) => writer,
            Err(_) => return PullOutcome::Failed,
        };
        {
            let normalized = lexical_normalize(file_path);
            let mut shared = match self.shared.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if shared.logged_save_paths.insert(normalized) {
                // Reference logs the target once per absolute path.
            }
        }
        let argv = pull_log_argv(
            &self.config.kubectl,
            &self.config.settings.name_space,
            pod,
            since,
        );
        let (program, rest) = match argv.split_first() {
            Some(parts) => parts,
            None => return PullOutcome::Failed,
        };
        let mut child: Child = match Command::new(program)
            .args(rest)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(_) => return PullOutcome::Failed,
        };
        let mut wrote = false;
        if let Some(stdout) = child.stdout.take() {
            // A dedicated reader keeps `try_wait` responsive; Python's readline
            // loop distinguishes "process exited without output" (FAILED) from
            // "follow lived quietly" (QUIET) the same way.
            let (sender, receiver) = std::sync::mpsc::channel::<String>();
            let reader = thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if sender.send(line).is_err() {
                        break;
                    }
                }
            });
            loop {
                if self.exit_flag.load(Ordering::SeqCst) {
                    break;
                }
                match receiver.recv_timeout(interval) {
                    Ok(line) => {
                        wrote = true;
                        let cleaned = strip_ansi(line.trim_end_matches('\n'));
                        if writer.write_line(&cleaned).is_err() {
                            break;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        if child.try_wait().ok().flatten().is_some() {
                            break;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
            let _ = reader.join();
        }
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
        classify_outcome(wrote, started.elapsed())
    }

    fn collect_loop(&self, pod: String, interval: Duration) {
        let mut node = self.pod_node(&pod);
        let mut index = {
            let shared = match self.shared.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            let floor = shared
                .pod_log_collector_generation
                .get(&pod)
                .copied()
                .unwrap_or(0);
            floor.max(shared.pod_log_next_slot.get(&pod).copied().unwrap_or(0))
        };
        let mut file_path: Option<PathBuf> = None;
        let mut allocated: u64 = 0;
        let mut since: Option<String> = None;
        while !self.exit_flag.load(Ordering::SeqCst) {
            match self.pod_is_running(&pod) {
                None => return,
                Some(false) => {
                    thread::sleep(interval);
                    continue;
                }
                Some(true) => {}
            }
            let fetched = self.pod_node(&pod);
            if fetched != node {
                node = fetched;
                if file_path.is_some() {
                    index = index.max(allocated.saturating_add(1));
                }
                file_path = None;
                since = None;
            }
            if file_path.is_none() {
                let (path, slot) = allocate_unique_log_path(
                    &self.config.target_log,
                    &pod,
                    &node,
                    index,
                    |candidate| candidate.exists(),
                );
                index = slot;
                file_path = Some(path);
                allocated = slot;
            }
            let Some(path) = file_path.clone() else {
                continue;
            };
            let existed = lexical_normalize(&path).exists();
            let outcome = self.pull_log(&pod, &path, interval, since.as_deref());
            match outcome {
                PullOutcome::Wrote => {
                    {
                        let mut shared = match self.shared.lock() {
                            Ok(guard) => guard,
                            Err(poisoned) => poisoned.into_inner(),
                        };
                        let slot = shared.pod_log_next_slot.entry(pod.clone()).or_insert(0);
                        *slot = (*slot).max(allocated.saturating_add(1));
                    }
                    since = Some(since_time(now_seconds(), 2));
                    thread::sleep(interval);
                }
                PullOutcome::Quiet => {
                    thread::sleep(interval);
                }
                PullOutcome::Failed => {
                    if !existed {
                        let _ = fs::remove_file(&path);
                        file_path = None;
                        since = None;
                    }
                    let delay = {
                        let mut shared = match self.shared.lock() {
                            Ok(guard) => guard,
                            Err(poisoned) => poisoned.into_inner(),
                        };
                        shared.backoff.next_delay(&pod, Instant::now())
                    };
                    thread::sleep(Duration::from_secs(delay));
                }
            }
        }
        let mut shared = match self.shared.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let generation = shared.pod_log_collector_generation.entry(pod).or_insert(0);
        *generation = generation.saturating_add(1);
    }

    /// Start one collector thread per new Pod; returns false when the pod list
    /// could not be read.
    pub fn start_log_thread(&mut self) -> bool {
        let Some(pods) = self.list_pods() else {
            return false;
        };
        if pods.is_empty() {
            self.idle = true;
            return true;
        }
        self.idle = false;
        self.threads.retain(|handle| !handle.is_finished());
        let mut running: HashSet<String> = self
            .threads
            .iter()
            .filter_map(|handle| handle.thread().name().map(str::to_string))
            .collect();
        for pod in pods {
            let name = format!("thread-log-{pod}");
            if running.contains(&name) {
                continue;
            }
            let owned = pod.clone();
            let exit_flag = Arc::clone(&self.exit_flag);
            let config = self.config.clone();
            let shared = Arc::clone(&self.shared);
            let handle = thread::Builder::new().name(name.clone()).spawn(move || {
                let monitor = LogMonitor {
                    config,
                    exit_flag,
                    idle: false,
                    threads: Vec::new(),
                    shared,
                };
                monitor.collect_loop(owned, Duration::from_secs(3));
            });
            match handle {
                Ok(handle) => {
                    self.threads.push(handle);
                    running.insert(name);
                }
                Err(_) => return false,
            }
        }
        true
    }

    /// Main loop: collect until the stop file appears, no Pods for
    /// [`IDLE_EXIT_SECONDS`], or no collector threads remain.
    pub fn run(&mut self, interval: Duration) {
        if !self.start_log_thread() {
            return;
        }
        let stop_file = PathBuf::from(stop_file_name(&self.config.settings.name_space));
        {
            let exit_flag = Arc::clone(&self.exit_flag);
            // Detached, like Python's daemon `thread-monitor`: main returning
            // ends the process and the thread with it.
            thread::Builder::new()
                .name("thread-monitor".to_string())
                .spawn(move || {
                    while !exit_flag.load(Ordering::SeqCst) {
                        if stop_file.exists() {
                            exit_flag.store(true, Ordering::SeqCst);
                            break;
                        }
                        thread::sleep(Duration::from_secs(1));
                    }
                })
                .ok();
        }
        let mut idle_since: Option<Instant> = if self.idle {
            Some(Instant::now())
        } else {
            None
        };
        while !self.exit_flag.load(Ordering::SeqCst) {
            if !self.start_log_thread() {
                break;
            }
            if self.idle {
                match idle_since {
                    None => idle_since = Some(Instant::now()),
                    Some(start) if start.elapsed().as_secs() >= IDLE_EXIT_SECONDS => {
                        self.exit_flag.store(true, Ordering::SeqCst);
                        break;
                    }
                    Some(_) => {}
                }
            } else {
                idle_since = None;
            }
            thread::sleep(interval);
        }
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

/// Write the PID file used by `delete.sh` (`.log_monitor_<namespace>.pid`).
///
/// # Errors
/// Propagates write failures.
pub fn write_pid_file(script_dir: &Path, namespace: &str) -> io::Result<PathBuf> {
    let path = script_dir.join(format!(".log_monitor_{namespace}.pid"));
    fs::write(&path, std::process::id().to_string())?;
    Ok(path)
}

/// Stop-file name for a namespace.
#[must_use]
pub fn stop_file_name(namespace: &str) -> String {
    format!("stop_log_{namespace}")
}

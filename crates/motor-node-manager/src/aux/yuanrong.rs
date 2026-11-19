// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Yuanrong Worker lifecycle (`core/services/yuanrong/lifecycle.py`).
//!
//! Every P/D node runs one Yuanrong Worker started through `dscli start`; the
//! worker daemonizes itself, so readiness is "listening port + a matching
//! `datasystem_worker` process", not the launcher child. Process inspection,
//! signalling and the `dscli` invocation sit behind [`WorkerProbe`] and
//! [`ProcessSpawner`]; the restart/backoff/wait state machine is pure and
//! testable without a cluster.

use std::collections::BTreeMap;
use std::net::ToSocketAddrs as _;
use std::time::{Duration, Instant};

use motor_config::node_manager::KVCacheStoreConfig;
use serde_json::{Map, Value};

use crate::supervisor::{CommandSpec, ProcessSpawner, SpawnedProcess, WaitOutcome};

/// Fallback Worker log root when `MOTOR_LOG_PATH` is unset.
pub const DEFAULT_LOG_ROOT: &str = "/root/ascend/log";
/// Restart backoff base after a failed recovery restart.
pub const RESTART_BACKOFF_BASE_S: u64 = 10;
/// Restart backoff cap (5 minutes).
pub const RESTART_BACKOFF_MAX_S: u64 = 300;
/// `prepare()` readiness wait budget.
pub const WORKER_READY_TIMEOUT_S: u64 = 30;
/// `dscli stop` timeout.
pub const WORKER_STOP_TIMEOUT_S: u64 = 30;
/// Forced-cleanup wait budget after `SIGKILL`.
pub const WORKER_KILL_TIMEOUT_S: u64 = 5;
/// Motor-managed argument names a user may not repeat.
pub const RESERVED_ARGS: [&str; 4] = [
    "w",
    "worker_address",
    "etcd_address",
    "shared_memory_size_mb",
];

/// Client-side environment overrides exported before engines launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YuanrongParams {
    /// `host:port` of the local Worker.
    pub worker_address: String,
    /// Effective ETCD endpoints (comma-separated).
    pub etcd_address: String,
    /// Worker shared-memory limit in MB.
    pub shared_memory_size_mb: i64,
    /// Ordered `dscli start` arguments before `-w`.
    pub start_args: Vec<Map<String, Value>>,
    /// Ordered Worker arguments after `-w`.
    pub worker_args: Vec<Map<String, Value>>,
    /// Environment exported so engine subprocesses reach the Worker.
    pub client_env: Vec<(String, String)>,
    /// Environment variables removed from the inherited environment.
    pub removed_env: Vec<String>,
    /// Client log directory created before engines launch.
    pub client_log_dir: String,
    /// Whether the yuanrong backend is enabled.
    pub active: bool,
}

impl YuanrongParams {
    /// Resolve the Worker parameters from the store configuration and env.
    ///
    /// # Errors
    /// Returns a description for a missing/invalid worker port, shared memory
    /// size or ETCD address (the Python `RuntimeError`/`ValueError` messages).
    pub fn from_config(
        kv: &KVCacheStoreConfig,
        env: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let active = kv.enable && kv.backend == "yuanrong";
        let host_ip = env
            .get("POD_IP")
            .or_else(|| env.get("HOST_IP"))
            .filter(|value| !value.is_empty())
            .cloned()
            .unwrap_or_else(|| "127.0.0.1".to_string());
        let worker_port = kv.worker_port;
        if !(1..=65535).contains(&worker_port) {
            return Err(
                "kv_cache_store_config.worker_port is required for the yuanrong backend"
                    .to_string(),
            );
        }
        let shared_memory_size_mb = kv.shared_memory_size_mb;
        if shared_memory_size_mb <= 0 {
            return Err(
                "kv_cache_store_config.shared_memory_size_mb is required for the yuanrong backend"
                    .to_string(),
            );
        }
        let etcd_source = env
            .get("ETCD_ADDRESS")
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| kv.etcd_address.trim().to_string());
        let etcd_address = validate_etcd_address(&etcd_source)?;
        let worker_address = format_address(&host_ip, worker_port);
        let log_root = log_root(env);
        let role = env
            .get("ROLE")
            .filter(|value| !value.is_empty())
            .cloned()
            .unwrap_or_else(|| "worker".to_string());
        let role_home = format!("{log_root}/{role}");
        let client_log_dir = format!("{role_home}/client");
        let mut client_env = Vec::new();
        client_env.push(("DS_WORKER_ADDR".to_string(), worker_address.clone()));
        client_env.push(("ETCD_ADDRESS".to_string(), etcd_address.clone()));
        if !env.contains_key("DATASYSTEM_LOG_ONLY_WRITE_INFO_FILE") {
            client_env.push((
                "DATASYSTEM_LOG_ONLY_WRITE_INFO_FILE".to_string(),
                "false".to_string(),
            ));
        }
        if !env.contains_key("DATASYSTEM_CLIENT_LOG_DIR") {
            client_env.push((
                "DATASYSTEM_CLIENT_LOG_DIR".to_string(),
                client_log_dir.clone(),
            ));
        }
        let ld_path = env.get("LD_LIBRARY_PATH").map(String::as_str).unwrap_or("");
        if !ld_path.split(':').any(|entry| entry == "/usr/local/lib") {
            let merged = if ld_path.is_empty() {
                "/usr/local/lib".to_string()
            } else {
                format!("/usr/local/lib:{ld_path}")
            };
            client_env.push(("LD_LIBRARY_PATH".to_string(), merged));
        }
        Ok(Self {
            worker_address,
            etcd_address,
            shared_memory_size_mb,
            start_args: kv.worker_launcher.start_args.clone(),
            worker_args: kv.worker_launcher.worker_args.clone(),
            client_env,
            removed_env: ["GOOGLE_LOGTOSTDERR", "GOOGLE_ALSOLOGTOSTDERR"]
                .iter()
                .filter(|key| env.contains_key(**key))
                .map(|key| (*key).to_string())
                .collect(),
            client_log_dir,
            active,
        })
    }

    /// `dscli start <start_args> -w <managed> <worker_args>` (`_build_cmd`).
    ///
    /// # Errors
    /// Returns a description when a launcher argument record is invalid.
    pub fn start_argv(&self) -> Result<Vec<String>, String> {
        let mut argv = vec!["dscli".to_string(), "start".to_string()];
        argv.extend(expand_args(&self.start_args, "worker_launcher.start_args")?);
        argv.extend([
            "-w".to_string(),
            "--worker_address".to_string(),
            self.worker_address.clone(),
            "--etcd_address".to_string(),
            self.etcd_address.clone(),
            "--shared_memory_size_mb".to_string(),
            self.shared_memory_size_mb.to_string(),
        ]);
        argv.extend(expand_args(
            &self.worker_args,
            "worker_launcher.worker_args",
        )?);
        Ok(argv)
    }

    /// `dscli stop --worker_address <addr>`.
    #[must_use]
    pub fn stop_argv(&self) -> Vec<String> {
        vec![
            "dscli".to_string(),
            "stop".to_string(),
            "--worker_address".to_string(),
            self.worker_address.clone(),
        ]
    }
}

/// Restart backoff delay for the n-th consecutive failure (`10 * 2^(n-1)`, cap 300).
#[must_use]
pub fn restart_backoff_seconds(failures: u32) -> u64 {
    let exponent = failures.saturating_sub(1).min(5);
    (RESTART_BACKOFF_BASE_S * (1_u64 << exponent)).min(RESTART_BACKOFF_MAX_S)
}

/// Resolve the Yuanrong log root (`YuanrongService._log_root`).
#[must_use]
pub fn log_root(env: &BTreeMap<String, String>) -> String {
    if let Some(path) = env.get("MOTOR_LOG_PATH").filter(|path| !path.is_empty()) {
        let parent = std::path::Path::new(path)
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned())
            .unwrap_or_default();
        return format!("{parent}/yuanrong");
    }
    let root = env
        .get("MOTOR_LOG_ROOT_PATH")
        .filter(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| DEFAULT_LOG_ROOT.to_string());
    let model = env.get("MODEL_NAME").map(String::as_str).unwrap_or("");
    let service = env.get("SERVICE_ID").map(String::as_str).unwrap_or("");
    if !model.is_empty() && !service.is_empty() {
        return format!("{root}/{model}/{service}/yuanrong");
    }
    format!("{root}/yuanrong")
}

/// RFC 3986 `host:port` (`net.format_address`).
#[must_use]
pub fn format_address(host: &str, port: i64) -> String {
    let formatted_host = if host.is_empty() || host.starts_with('[') {
        host.to_string()
    } else if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    format!("{formatted_host}:{port}")
}

/// Validate a comma-separated `host:port` list (`_validate_yuanrong_etcd_address`).
///
/// # Errors
/// Returns the Python error message for an empty/invalid endpoint list.
pub fn validate_etcd_address(address: &str) -> Result<String, String> {
    const MESSAGE: &str =
        "kv_cache_store_config.etcd_address or ETCD_ADDRESS must contain valid host:port endpoints";
    let address = address.trim();
    if address.is_empty() {
        return Err(MESSAGE.to_string());
    }
    for endpoint in address.split(',') {
        let (host, port) = split_endpoint(endpoint).ok_or_else(|| MESSAGE.to_string())?;
        if port.parse::<u16>().map_or(true, |port| port == 0) {
            return Err(MESSAGE.to_string());
        }
        let valid_host = if let Some(inner) = host
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            inner.parse::<std::net::Ipv6Addr>().is_ok()
        } else if host.chars().all(|c| c.is_ascii_digit() || c == '.') {
            host.parse::<std::net::Ipv4Addr>().is_ok()
        } else {
            is_valid_dns_name(host)
        };
        if !valid_host {
            return Err(MESSAGE.to_string());
        }
    }
    Ok(address.to_string())
}

fn split_endpoint(endpoint: &str) -> Option<(&str, &str)> {
    if let Some(rest) = endpoint.strip_prefix('[') {
        let (host, port) = rest.split_once(']')?;
        return Some((&endpoint[..host.len() + 2], port.strip_prefix(':')?));
    }
    let (host, port) = endpoint.rsplit_once(':')?;
    if host.is_empty() || port.is_empty() || port.len() > 5 {
        return None;
    }
    if !port.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((host, port))
}

fn is_valid_dns_name(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            && label
                .chars()
                .last()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

/// Expand ordered one-entry objects into CLI argv tokens (`_expand_args`).
///
/// # Errors
/// Returns a description for a record that is not a single valid argument.
pub fn expand_args(
    records: &[Map<String, Value>],
    field_name: &str,
) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let prefix = format!("kv_cache_store_config.{field_name}");
        if record.len() != 1 {
            return Err(format!(
                "{prefix}[{index}] must be an object containing exactly one argument"
            ));
        }
        let Some((name, value)) = record.iter().next() else {
            return Err(format!(
                "{prefix}[{index}] must contain exactly one argument"
            ));
        };
        if name.is_empty()
            || name.starts_with('-')
            || name.chars().any(char::is_whitespace)
            || RESERVED_ARGS.contains(&name.as_str())
        {
            return Err(format!(
                "{prefix}[{index}] has invalid argument name {name:?}"
            ));
        }
        tokens.push(if name.chars().count() == 1 {
            format!("-{name}")
        } else {
            format!("--{name}")
        });
        if value.is_null() {
            continue;
        }
        match value {
            Value::String(text) => tokens.push(text.clone()),
            Value::Bool(flag) => tokens.push(flag.to_string()),
            Value::Number(number) => tokens.push(number.to_string()),
            _ => return Err(format!("{prefix}[{index}] value must be a scalar or null")),
        }
    }
    Ok(tokens)
}

/// Parse a command line the way `shlex.split` does for the forms `pgrep -af`
/// prints (quotes and backslash escapes, no expansions).
#[must_use]
pub fn shlex_split(command: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut token = String::new();
    let mut has_token = false;
    let mut quote: Option<char> = None;
    let mut chars = command.chars();
    while let Some(character) = chars.next() {
        match quote {
            Some(active) => {
                if character == active {
                    quote = None;
                } else if character == '\\' && active == '"' {
                    if let Some(escaped) = chars.next() {
                        token.push(escaped);
                    }
                } else {
                    token.push(character);
                }
                has_token = true;
            }
            None => match character {
                '\'' | '"' => {
                    quote = Some(character);
                    has_token = true;
                }
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        token.push(escaped);
                        has_token = true;
                    }
                }
                ' ' | '\t' | '\n' => {
                    if has_token {
                        tokens.push(std::mem::take(&mut token));
                        has_token = false;
                    }
                }
                other => {
                    token.push(other);
                    has_token = true;
                }
            },
        }
    }
    if has_token {
        tokens.push(token);
    }
    tokens
}

/// Whether an argv string is this service's `datasystem_worker`
/// (`_command_matches_worker`).
#[must_use]
pub fn command_matches_worker(command: &str, worker_address: &str) -> bool {
    let argv = shlex_split(command);
    let Some(program) = argv.first() else {
        return false;
    };
    if std::path::Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        != Some("datasystem_worker")
    {
        return false;
    }
    for (index, token) in argv.iter().enumerate() {
        let normalized = token.trim_start_matches('-');
        if normalized == format!("worker_address={worker_address}") {
            return true;
        }
        if normalized == "worker_address" {
            return argv
                .get(index + 1)
                .is_some_and(|value| value == worker_address);
        }
    }
    false
}

/// Local Worker inspection port (`pgrep` / `/proc` / TCP connect / `SIGKILL`).
pub trait WorkerProbe: Send {
    /// Whether the Worker port accepts a connection.
    fn port_open(&mut self, host: &str, port: u16) -> bool;
    /// Matching `datasystem_worker` PIDs for this address.
    ///
    /// # Errors
    /// Returns the Python `RuntimeError` text when process inspection is
    /// unavailable or fails.
    fn worker_pids(&mut self, worker_address: &str) -> Result<Vec<u32>, String>;
    /// Recheck one PID's current command line.
    ///
    /// # Errors
    /// Returns a description when `/proc` cannot be read.
    fn pid_matches(&mut self, pid: u32, worker_address: &str) -> Result<bool, String>;
    /// `SIGKILL` one PID.
    ///
    /// # Errors
    /// Returns a description when the signal cannot be delivered.
    fn kill_pid(&mut self, pid: u32) -> Result<(), String>;
}

/// Production probe backed by `pgrep` and `/proc`.
#[derive(Debug, Default, Clone, Copy)]
pub struct StdWorkerProbe;

impl WorkerProbe for StdWorkerProbe {
    fn port_open(&mut self, host: &str, port: u16) -> bool {
        let target = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        let Ok(addresses) = target.to_socket_addrs() else {
            return false;
        };
        for address in addresses {
            if std::net::TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_ok() {
                return true;
            }
        }
        false
    }

    fn worker_pids(&mut self, worker_address: &str) -> Result<Vec<u32>, String> {
        let output = std::process::Command::new("pgrep")
            .args(["-af", "datasystem_worker"])
            .output()
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    "Failed to inspect Yuanrong Worker processes: pgrep not found on PATH; install procps"
                        .to_string()
                } else {
                    "Failed to inspect Yuanrong Worker processes".to_string()
                }
            })?;
        if output.status.code() == Some(1) {
            return Ok(Vec::new());
        }
        if !output.status.success() {
            return Err(format!(
                "Failed to inspect Yuanrong Worker processes (returncode={:?}, stderr={})",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut pids = Vec::new();
        for line in stdout.lines() {
            let Some((pid_text, command)) = line.split_once(' ') else {
                continue;
            };
            let Ok(pid) = pid_text.parse::<u32>() else {
                continue;
            };
            if pid > 0 && command_matches_worker(command, worker_address) {
                pids.push(pid);
            }
        }
        Ok(pids)
    }

    fn pid_matches(&mut self, pid: u32, worker_address: &str) -> Result<bool, String> {
        let raw = match std::fs::read(format!("/proc/{pid}/cmdline")) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(_) => {
                return Err(format!("Failed to inspect Yuanrong Worker pid={pid}"));
            }
        };
        let text = String::from_utf8_lossy(&raw)
            .trim_end_matches('\0')
            .replace('\0', " ");
        Ok(command_matches_worker(&text, worker_address))
    }

    fn kill_pid(&mut self, pid: u32) -> Result<(), String> {
        motor_sys::kill_pid(pid)
            .map_err(|error| format!("Failed to kill Yuanrong Worker pid={pid}: {error}"))
    }
}

/// One health-check tick outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YuanrongHealth {
    /// The service was never started.
    NotStarted,
    /// Worker port and process are both present.
    Ready,
    /// The Worker is starting; the readiness deadline has not elapsed.
    WaitingReady,
    /// The Worker died and was restarted.
    Restarted,
    /// The Worker died and the restart is inside the backoff window.
    Backoff,
    /// Restarts are disabled; the health check is disarmed.
    Disarmed,
    /// Recovery failed (reason); a later tick retries after the backoff.
    RestartFailed(String),
}

/// Result of one `prepare` readiness probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YuanrongPrepare {
    /// Worker ready (or the backend is inactive).
    Ready,
    /// Worker not ready inside the wait budget.
    NotReady,
}

/// Yuanrong Worker lifecycle owner.
#[derive(Debug)]
pub struct YuanrongService<P: ProcessSpawner, W: WorkerProbe> {
    params: YuanrongParams,
    spawner: P,
    probe: W,
    restart_worker: bool,
    launcher: Option<P::Process>,
    started: bool,
    ready_deadline: Option<Instant>,
    restart_failures: u32,
    next_restart: Option<Instant>,
}

impl<P: ProcessSpawner, W: WorkerProbe> YuanrongService<P, W> {
    /// Build the lifecycle owner.
    #[must_use]
    pub fn new(params: YuanrongParams, spawner: P, probe: W, restart_worker: bool) -> Self {
        Self {
            params,
            spawner,
            probe,
            restart_worker,
            launcher: None,
            started: false,
            ready_deadline: None,
            restart_failures: 0,
            next_restart: None,
        }
    }

    /// Resolved parameters.
    #[must_use]
    pub fn params(&self) -> &YuanrongParams {
        &self.params
    }

    /// Whether the backend is active.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.params.active
    }

    /// Readiness/death predicate: listening port **and** matching process.
    ///
    /// # Errors
    /// Propagates process-inspection failures.
    pub fn worker_ready(&mut self) -> Result<bool, String> {
        if !self.probe.port_open(
            &host_of(&self.params.worker_address),
            port_of(&self.params.worker_address),
        ) {
            return Ok(false);
        }
        Ok(!self
            .probe
            .worker_pids(&self.params.worker_address)?
            .is_empty())
    }

    /// Export client env, then start the Worker before engines launch.
    ///
    /// Returns [`YuanrongPrepare::NotReady`] after the 30s budget without
    /// making a failed start fatal (engines may retry).
    pub fn prepare(&mut self, now: Instant) -> Result<YuanrongPrepare, String> {
        if !self.is_active() {
            return Ok(YuanrongPrepare::Ready);
        }
        self.pull(now)?;
        let deadline = now + Duration::from_secs(WORKER_READY_TIMEOUT_S);
        loop {
            if self.worker_ready()? {
                return Ok(YuanrongPrepare::Ready);
            }
            if Instant::now() >= deadline {
                return Ok(YuanrongPrepare::NotReady);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// Idempotent Worker start.
    ///
    /// # Errors
    /// Returns a description when `dscli start` cannot be spawned or exits
    /// immediately with a non-zero status.
    pub fn pull(&mut self, now: Instant) -> Result<(), String> {
        if !self.is_active() {
            return Ok(());
        }
        if self.launcher_alive()
            || !self
                .probe
                .worker_pids(&self.params.worker_address)?
                .is_empty()
        {
            self.started = true;
            if self.ready_deadline.is_none() {
                self.ready_deadline = Some(now + Duration::from_secs(WORKER_READY_TIMEOUT_S));
            }
            return Ok(());
        }
        let argv = self.params.start_argv()?;
        let spec = CommandSpec {
            argv,
            env: std::collections::BTreeMap::new(),
            cwd: None,
        };
        let mut launcher = match self.spawner.spawn(&spec) {
            Ok(launcher) => launcher,
            Err(error) => {
                self.reset_after_failed_start();
                return Err(format!("Failed to start Yuanrong Worker: {error:?}"));
            }
        };
        self.started = true;
        self.ready_deadline = Some(now + Duration::from_secs(WORKER_READY_TIMEOUT_S));
        if let Some(code) = launcher.poll() {
            if code != 0 {
                self.reset_after_failed_start();
                return Err(format!("Yuanrong Worker exited with code {code}"));
            }
        }
        self.launcher = Some(launcher);
        Ok(())
    }

    fn reset_after_failed_start(&mut self) {
        self.started = false;
        self.ready_deadline = None;
        self.launcher = None;
    }

    fn launcher_alive(&mut self) -> bool {
        self.launcher
            .as_mut()
            .is_some_and(|launcher| launcher.poll().is_none())
    }

    /// Stop the launcher and the daemonized Worker.
    ///
    /// # Errors
    /// Returns a description when the Worker survives `dscli stop` + forced
    /// cleanup, or when process inspection fails.
    pub fn stop(&mut self, now: Instant) -> Result<(), String> {
        self.stop_worker(now)?;
        self.started = false;
        self.ready_deadline = None;
        Ok(())
    }

    fn stop_worker(&mut self, now: Instant) -> Result<(), String> {
        let worker_exists = !self
            .probe
            .worker_pids(&self.params.worker_address)?
            .is_empty();
        let should_stop = self.started || self.launcher.is_some() || worker_exists;
        if let Some(mut launcher) = self.launcher.take() {
            if launcher.poll().is_none() {
                launcher.terminate_group();
                if launcher.wait(Duration::from_secs(5)) == WaitOutcome::TimedOut {
                    launcher.kill_group();
                    if launcher.wait(Duration::from_secs(5)) == WaitOutcome::TimedOut {
                        tracing::warn!(
                            worker = %self.params.worker_address,
                            "Timed out waiting for Yuanrong Worker launcher to exit after kill"
                        );
                    }
                }
            }
        }
        if should_stop {
            let spec = CommandSpec {
                argv: self.params.stop_argv(),
                env: std::collections::BTreeMap::new(),
                cwd: None,
            };
            match self.spawner.spawn(&spec) {
                Ok(mut stopper) => {
                    if stopper.wait(Duration::from_secs(WORKER_STOP_TIMEOUT_S))
                        == WaitOutcome::TimedOut
                    {
                        stopper.kill_group();
                        tracing::warn!(
                            worker = %self.params.worker_address,
                            "Yuanrong Worker stop command timed out at {}",
                            self.params.worker_address
                        );
                    } else if stopper.poll().is_some_and(|code| code != 0) {
                        tracing::warn!(
                            worker = %self.params.worker_address,
                            "Yuanrong Worker stop command failed at {}; checking for forced cleanup",
                            self.params.worker_address
                        );
                    }
                }
                Err(error) => tracing::warn!(
                    worker = %self.params.worker_address,
                    "Yuanrong Worker stop command failed at {}: {error:?}",
                    self.params.worker_address
                ),
            }
            if !self
                .probe
                .worker_pids(&self.params.worker_address)?
                .is_empty()
            {
                self.kill_worker_processes(now)?;
                if !self
                    .probe
                    .worker_pids(&self.params.worker_address)?
                    .is_empty()
                {
                    return Err("Yuanrong Worker is still running after forced cleanup".to_string());
                }
            }
        }
        Ok(())
    }

    fn kill_worker_processes(&mut self, now: Instant) -> Result<(), String> {
        let pids = self.probe.worker_pids(&self.params.worker_address)?;
        for pid in &pids {
            if self
                .probe
                .pid_matches(*pid, &self.params.worker_address)
                .unwrap_or(false)
            {
                tracing::warn!(
                    pid,
                    worker = %self.params.worker_address,
                    "Force-killing Yuanrong Worker"
                );
                self.probe.kill_pid(*pid)?;
            }
        }
        let deadline = now + Duration::from_secs(WORKER_KILL_TIMEOUT_S);
        while pids.iter().any(|pid| {
            self.probe
                .pid_matches(*pid, &self.params.worker_address)
                .unwrap_or(false)
        }) {
            if Instant::now() >= deadline {
                return Err(
                    "Timed out waiting for Yuanrong Worker to exit after SIGKILL".to_string(),
                );
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// Restart the Worker when the managed process / port is down.
    ///
    /// # Errors
    /// Never returns an error: failures are surfaced as
    /// [`YuanrongHealth::RestartFailed`] and retried after the backoff.
    pub fn health_check(&mut self, now: Instant) -> YuanrongHealth {
        if !self.started {
            return YuanrongHealth::NotStarted;
        }
        let ready = match self.worker_ready() {
            Ok(ready) => ready,
            Err(error) => return self.record_failure("inspect", &error, now),
        };
        if ready {
            self.ready_deadline = None;
            self.restart_failures = 0;
            return YuanrongHealth::Ready;
        }
        let launcher_alive = self.launcher_alive();
        let worker_exists = match self.probe.worker_pids(&self.params.worker_address) {
            Ok(pids) => !pids.is_empty(),
            Err(error) => return self.record_failure("inspect", &error, now),
        };
        if launcher_alive || worker_exists {
            let deadline = self
                .ready_deadline
                .get_or_insert(now + Duration::from_secs(WORKER_READY_TIMEOUT_S));
            if now < *deadline {
                return YuanrongHealth::WaitingReady;
            }
        }
        if self.restart_failures > 0 {
            if let Some(next) = self.next_restart {
                if now < next {
                    return YuanrongHealth::Backoff;
                }
            }
        }
        tracing::warn!(
            worker = %self.params.worker_address,
            restart_worker = self.restart_worker,
            "Yuanrong Worker is not ready"
        );
        if !self.restart_worker {
            self.started = false;
            return YuanrongHealth::Disarmed;
        }
        if launcher_alive || worker_exists {
            if let Err(error) = self.stop_worker(now) {
                return self.record_failure("stop", &error, now);
            }
        } else {
            self.launcher = None;
        }
        self.ready_deadline = None;
        match self.pull(now) {
            Ok(()) => YuanrongHealth::Restarted,
            Err(error) => self.record_failure("start", &error, now),
        }
    }

    fn record_failure(&mut self, phase: &str, error: &str, now: Instant) -> YuanrongHealth {
        self.restart_failures += 1;
        let delay = restart_backoff_seconds(self.restart_failures);
        self.next_restart = Some(now + Duration::from_secs(delay));
        // `pull` clears `started` on failure; restore it so the next tick
        // retries once the backoff window elapses.
        self.started = true;
        let message = format!(
            "Failed to {phase} Yuanrong Worker during recovery (attempt {}, next retry in {delay}s): {error}",
            self.restart_failures
        );
        tracing::error!(
            worker = %self.params.worker_address,
            "{}",
            message
        );
        YuanrongHealth::RestartFailed(message)
    }
}

fn host_of(address: &str) -> String {
    if let Some(rest) = address.strip_prefix('[') {
        return rest
            .split_once(']')
            .map(|(host, _)| host.to_string())
            .unwrap_or_else(|| address.to_string());
    }
    address
        .rsplit_once(':')
        .map(|(host, _)| host.to_string())
        .unwrap_or_else(|| address.to_string())
}

fn port_of(address: &str) -> u16 {
    address
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse().ok())
        .unwrap_or(0)
}

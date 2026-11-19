// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Native engine process supervisor
//! (`motor/node_manager/core/services/native_engine/supervisor.py`).
//!
//! The supervisor owns native engine process groups and their node-local
//! runtime state. Spawning and signalling sit behind [`ProcessSpawner`];
//! readiness probing sits behind [`ReadinessProbe`]. The state machine itself
//! (start idempotency, generation-safe state commits, rebind, death detection,
//! graceful stop) is platform independent and fully testable.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use motor_config::tls_config::TlsConfig;
use motor_types::EndpointStatus;

use crate::error::NodeManagerError;
use crate::runtime::RuntimeState;

/// Native process invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    /// Full argv (argv[0] is the executable).
    pub argv: Vec<String>,
    /// Environment replacing the parent environment.
    pub env: BTreeMap<String, String>,
    /// Working directory.
    pub cwd: Option<PathBuf>,
}

/// Native readiness probe for one engine process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeSpec {
    /// HTTP path probed for readiness.
    pub path: String,
    /// Per-request timeout.
    pub timeout_seconds: u64,
    /// How long a STARTING engine is allowed to keep failing the probe.
    pub startup_timeout_seconds: u64,
    /// Consecutive probe attempts inside one observation.
    pub max_attempts: u32,
    /// Client TLS material for the probe.
    pub tls_config: Option<TlsConfig>,
    /// Treat the running process as RUNNING without an HTTP probe.
    pub process_only: bool,
}

impl Default for ProbeSpec {
    fn default() -> Self {
        Self {
            path: "/health".to_string(),
            timeout_seconds: 5,
            startup_timeout_seconds: 600,
            max_attempts: 1,
            tls_config: None,
            process_only: false,
        }
    }
}

/// Outcome of waiting for a spawned process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    /// The process exited.
    Exited,
    /// The grace deadline elapsed first.
    TimedOut,
}

/// One OS process owned by the supervisor.
pub trait SpawnedProcess: Send {
    /// Process id of the group leader.
    fn pid(&self) -> u32;
    /// Non-blocking exit status: `Some(code)` when the process exited.
    fn poll(&mut self) -> Option<i32>;
    /// Wait up to `timeout` for the process to exit.
    fn wait(&mut self, timeout: Duration) -> WaitOutcome;
    /// `SIGTERM` the process group (or terminate the process on non-Unix).
    fn terminate_group(&mut self);
    /// `SIGKILL` the process group (or kill the process on non-Unix).
    fn kill_group(&mut self);
    /// Whether the cached process group still has a member.
    fn group_exists(&mut self) -> bool;
}

/// Process creation and signalling port.
pub trait ProcessSpawner: Send {
    /// Spawned process handle.
    type Process: SpawnedProcess;

    /// Spawn one process (a new session/process group on POSIX).
    ///
    /// # Errors
    /// Propagates spawn failures.
    fn spawn(&mut self, command: &CommandSpec) -> Result<Self::Process, NodeManagerError>;

    /// PIDs in the endpoint process group whose cmdline looks like a vLLM
    /// worker. Empty when the platform cannot enumerate processes.
    fn find_worker_pids(&mut self, leader_pid: u32) -> Vec<u32> {
        let _ = leader_pid;
        Vec::new()
    }

    /// `SIGKILL` one pid. Returns whether the signal was delivered.
    fn kill_pid(&mut self, pid: u32) -> bool {
        let _ = pid;
        false
    }
}

/// HTTP readiness probe port.
pub trait ReadinessProbe: Send {
    /// GET `spec.path` at `host:port`; returns the HTTP status code.
    ///
    /// # Errors
    /// Transport errors and malformed responses.
    fn probe(
        &mut self,
        endpoint_id: i64,
        host: &str,
        port: u16,
        spec: &ProbeSpec,
    ) -> Result<u16, String>;
}

/// Production probe over [`motor_rt::http::SafeHttpsClient`].
#[derive(Debug, Default)]
pub struct HttpReadinessProbe;

impl ReadinessProbe for HttpReadinessProbe {
    fn probe(
        &mut self,
        endpoint_id: i64,
        host: &str,
        port: u16,
        spec: &ProbeSpec,
    ) -> Result<u16, String> {
        let _ = endpoint_id;
        let address = format_address(host, port);
        let tls = match &spec.tls_config {
            Some(config) if config.enable_tls => {
                motor_rt::tls::build_tls_material(config).map_err(|error| error.to_string())?
            }
            _ => None,
        };
        let protocol = if tls.is_some() { "https" } else { "http" };
        let client = motor_rt::http::SafeHttpsClient::new(
            &address,
            protocol,
            tls,
            motor_rt::http::ConnectionMode::Short,
            Duration::from_secs(spec.timeout_seconds),
        )
        .map_err(|error| error.to_string())?;
        let status = client
            .get_status(&spec.path)
            .map_err(|error| error.to_string())?;
        Ok(status)
    }
}

fn format_address(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// One supervised endpoint.
#[derive(Debug)]
pub struct RuntimeProcess<Proc> {
    /// Endpoint id.
    pub endpoint_id: i64,
    /// Spawned process handle.
    pub process: Proc,
    /// Launch command.
    pub command: CommandSpec,
    /// Readiness probe associated with this process.
    pub probe: ProbeSpec,
    /// Monotonic spawn timestamp.
    pub started_at: Instant,
    /// POSIX process group id (the leader pid).
    pub process_group_id: Option<u32>,
    /// Node-local runtime state.
    pub state: RuntimeState,
    /// First successful readiness timestamp.
    pub ready_at: Option<Instant>,
}

/// Process-group owner for native engines.
#[derive(Debug)]
pub struct ProcessSupervisor<P: ProcessSpawner, R: ReadinessProbe = HttpReadinessProbe> {
    processes: BTreeMap<i64, RuntimeProcess<P::Process>>,
    spawner: P,
    readiness: R,
    stop_grace_seconds: Duration,
}

impl<P: ProcessSpawner> ProcessSupervisor<P, HttpReadinessProbe> {
    /// Build a supervisor with the production HTTP probe.
    #[must_use]
    pub fn with_spawner(spawner: P, stop_grace_seconds: Duration) -> Self {
        Self {
            processes: BTreeMap::new(),
            spawner,
            readiness: HttpReadinessProbe,
            stop_grace_seconds,
        }
    }
}

impl<P: ProcessSpawner, R: ReadinessProbe> ProcessSupervisor<P, R> {
    /// Build a supervisor with an explicit probe (tests, TLS-less backends).
    #[must_use]
    pub fn new(spawner: P, readiness: R, stop_grace_seconds: Duration) -> Self {
        Self {
            processes: BTreeMap::new(),
            spawner,
            readiness,
            stop_grace_seconds,
        }
    }

    /// Start one endpoint atomically.
    ///
    /// Returns `Ok(false)` when the endpoint already runs with the same spec;
    /// returns [`NodeManagerError::AlreadyRunning`] when it runs with a
    /// different spec and [`NodeManagerError::ImmediateExit`] when the process
    /// exits during spawn.
    ///
    /// # Errors
    /// See the return contract above plus spawner failures.
    pub fn start(
        &mut self,
        endpoint_id: i64,
        command: CommandSpec,
        probe: ProbeSpec,
        now: Instant,
    ) -> Result<bool, NodeManagerError> {
        if let Some(existing) = self.processes.get_mut(&endpoint_id) {
            if existing.process.poll().is_none() {
                if existing.command == command && existing.probe == probe {
                    return Ok(false);
                }
                return Err(NodeManagerError::AlreadyRunning(endpoint_id));
            }
        }
        self.processes.remove(&endpoint_id);
        let process = self.spawner.spawn(&command)?;
        let pid = process.pid();
        let mut process = process;
        if let Some(code) = process.poll() {
            return Err(NodeManagerError::ImmediateExit(code));
        }
        self.processes.insert(
            endpoint_id,
            RuntimeProcess {
                endpoint_id,
                process,
                command,
                probe,
                started_at: now,
                process_group_id: if cfg!(unix) { Some(pid) } else { None },
                state: RuntimeState::Starting,
                ready_at: None,
            },
        );
        Ok(true)
    }

    /// Re-key local runtimes when a restore start command remaps endpoint ids.
    ///
    /// # Errors
    /// [`NodeManagerError::Spawn`] when the counts differ.
    pub fn rebind_endpoint_ids(
        &mut self,
        new_endpoint_ids: &[i64],
        now: Instant,
    ) -> Result<BTreeMap<i64, i64>, NodeManagerError> {
        let mut old_ids: Vec<i64> = self.processes.keys().copied().collect();
        let mut new_ids: Vec<i64> = new_endpoint_ids.to_vec();
        old_ids.sort_unstable();
        new_ids.sort_unstable();
        if old_ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        if old_ids.len() != new_ids.len() {
            return Err(NodeManagerError::Spawn(format!(
                "Cannot rebind engine endpoints after restore: local runtime count {} ({old_ids:?}) != start_cmd endpoint count {} ({new_ids:?})",
                old_ids.len(),
                new_ids.len()
            )));
        }
        if old_ids == new_ids {
            return Ok(old_ids
                .into_iter()
                .map(|endpoint_id| (endpoint_id, endpoint_id))
                .collect());
        }
        let mut moved = BTreeMap::new();
        let mut mapping = BTreeMap::new();
        for (old_id, new_id) in old_ids.into_iter().zip(new_ids) {
            let mut runtime = self
                .processes
                .remove(&old_id)
                .expect("old ids were collected from the map");
            runtime.endpoint_id = new_id;
            if runtime.state != RuntimeState::Stopping && runtime.state != RuntimeState::Stopped {
                runtime.state = RuntimeState::Starting;
                runtime.ready_at = None;
                runtime.started_at = now;
            }
            moved.insert(new_id, runtime);
            mapping.insert(old_id, new_id);
        }
        self.processes = moved;
        Ok(mapping)
    }

    /// Snapshot of engine PIDs.
    #[must_use]
    pub fn pid_list(&self) -> Vec<u32> {
        self.processes
            .values()
            .map(|runtime| runtime.process.pid())
            .collect()
    }

    /// Probe associated with one endpoint.
    #[must_use]
    pub fn probe_spec(&self, endpoint_id: i64) -> Option<&ProbeSpec> {
        self.processes
            .get(&endpoint_id)
            .map(|runtime| &runtime.probe)
    }

    /// The spawner/policy handle (inspection and tests).
    #[must_use]
    pub fn spawner(&self) -> &P {
        &self.spawner
    }

    /// Inspect one endpoint and commit the observed runtime state.
    pub fn state(&mut self, endpoint_id: i64, host: &str, port: u16, now: Instant) -> RuntimeState {
        let Some(runtime) = self.processes.get_mut(&endpoint_id) else {
            return RuntimeState::Stopped;
        };
        if runtime.state == RuntimeState::Stopping {
            return RuntimeState::Stopping;
        }
        if runtime.process.poll().is_some() {
            return self.commit_state(endpoint_id, RuntimeState::Stopped, false);
        }
        if runtime.probe.process_only {
            return self.commit_state(endpoint_id, RuntimeState::Running, false);
        }
        let spec = runtime.probe.clone();
        let mut attempts = 0_u32;
        let result = loop {
            attempts += 1;
            match self.readiness.probe(endpoint_id, host, port, &spec) {
                Ok(status) => break Ok(status),
                Err(error) => {
                    if attempts >= spec.max_attempts.max(1) {
                        break Err(error);
                    }
                }
            }
        };
        match result {
            Ok(status) if spec.path == "/snapshot/health" => {
                if status == 202 {
                    self.commit_state(endpoint_id, RuntimeState::Running, false)
                } else if status != 200 {
                    self.commit_state(endpoint_id, RuntimeState::Unhealthy, false)
                } else {
                    self.commit_state(endpoint_id, RuntimeState::Ready, true)
                }
            }
            Ok(_) => self.commit_state(endpoint_id, RuntimeState::Ready, true),
            Err(error) => {
                let Some(runtime) = self.processes.get(&endpoint_id) else {
                    return RuntimeState::Stopped;
                };
                let elapsed = now.saturating_duration_since(runtime.started_at);
                if runtime.state == RuntimeState::Starting
                    && elapsed < Duration::from_secs(spec.startup_timeout_seconds)
                {
                    let _ = error;
                    return runtime.state;
                }
                self.commit_state(endpoint_id, RuntimeState::Unhealthy, false)
            }
        }
    }

    /// `(pid, endpoint_id)` for processes that died; each death is reported once.
    pub fn dead_pids(&mut self) -> Vec<(u32, i64)> {
        let mut dead = Vec::new();
        let mut dead_ids = Vec::new();
        for (endpoint_id, runtime) in &mut self.processes {
            if runtime.state == RuntimeState::Stopping {
                continue;
            }
            if runtime.process.poll().is_some() {
                runtime.state = RuntimeState::Stopped;
                dead.push((runtime.process.pid(), *endpoint_id));
                dead_ids.push(*endpoint_id);
            }
        }
        let mut runtimes = Vec::new();
        for endpoint_id in dead_ids {
            if let Some(runtime) = self.processes.remove(&endpoint_id) {
                runtimes.push(runtime);
            }
        }
        for runtime in &mut runtimes {
            runtime.process.kill_group();
        }
        dead
    }

    /// Stop every endpoint gracefully (TERM → grace → KILL) and return PIDs.
    pub fn stop_all(&mut self) -> Vec<u32> {
        let mut runtimes = std::mem::take(&mut self.processes)
            .into_values()
            .collect::<Vec<_>>();
        for runtime in &mut runtimes {
            runtime.state = RuntimeState::Stopping;
        }
        let stopped = self.stop_runtimes(&mut runtimes);
        for runtime in &mut runtimes {
            runtime.state = RuntimeState::Stopped;
        }
        stopped
    }

    /// Stop one endpoint without touching unrelated engines.
    pub fn stop(&mut self, endpoint_id: i64) -> Option<u32> {
        let mut runtime = self.processes.remove(&endpoint_id)?;
        runtime.state = RuntimeState::Stopping;
        let mut runtimes = [runtime];
        let stopped = self.stop_runtimes(&mut runtimes);
        stopped.first().copied()
    }

    /// `SIGKILL` vLLM worker children only; leaves the launcher/API alive.
    pub fn kill_workers(&mut self, endpoint_ids: Option<&[i64]>) -> KillWorkersReport {
        let targets: Vec<i64> = match endpoint_ids {
            Some(ids) => self
                .processes
                .keys()
                .copied()
                .filter(|endpoint_id| ids.contains(endpoint_id))
                .collect(),
            None => self.processes.keys().copied().collect(),
        };
        let mut killed = Vec::new();
        for endpoint_id in &targets {
            let Some(runtime) = self.processes.get(endpoint_id) else {
                continue;
            };
            let leader = runtime.process.pid();
            for pid in self.spawner.find_worker_pids(leader) {
                if self.spawner.kill_pid(pid) {
                    killed.push(pid);
                }
            }
        }
        KillWorkersReport {
            endpoint_ids: targets,
            killed_pids: killed,
        }
    }

    /// Commit an observed state unless the record was replaced or is stopping.
    fn commit_state(&mut self, endpoint_id: i64, state: RuntimeState, ready: bool) -> RuntimeState {
        let Some(runtime) = self.processes.get_mut(&endpoint_id) else {
            return RuntimeState::Stopped;
        };
        if runtime.state == RuntimeState::Stopping {
            return RuntimeState::Stopping;
        }
        runtime.state = state;
        if ready && runtime.ready_at.is_none() {
            runtime.ready_at = Some(Instant::now());
        }
        runtime.state
    }

    fn stop_runtimes<T: SpawnedProcess>(&mut self, runtimes: &mut [RuntimeProcess<T>]) -> Vec<u32> {
        for runtime in runtimes.iter_mut() {
            runtime.state = RuntimeState::Stopping;
            runtime.process.terminate_group();
        }
        let deadline = Instant::now() + self.stop_grace_seconds;
        for runtime in runtimes.iter_mut() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match runtime.process.wait(remaining) {
                WaitOutcome::TimedOut => runtime.process.kill_group(),
                WaitOutcome::Exited => {
                    if runtime.process.group_exists() {
                        runtime.process.kill_group();
                    }
                }
            }
        }
        runtimes
            .iter()
            .map(|runtime| runtime.process.pid())
            .collect()
    }
}

/// Result of [`ProcessSupervisor::kill_workers`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KillWorkersReport {
    /// Endpoints considered.
    pub endpoint_ids: Vec<i64>,
    /// Worker PIDs that received `SIGKILL`.
    pub killed_pids: Vec<u32>,
}

/// One endpoint's status derived from a runtime-state observation.
#[must_use]
pub fn status_for_state(state: RuntimeState, previous: EndpointStatus) -> EndpointStatus {
    state.detected_status().unwrap_or(previous)
}

/// Production process spawner backed by [`std::process::Command`].
///
/// On POSIX each engine starts in its own session/process group
/// (`start_new_session=True` in Python), so graceful and forced stops signal the
/// whole group — including vLLM workers whose launcher already exited.
#[derive(Debug, Default, Clone, Copy)]
pub struct StdProcessSpawner;

/// One real child process owned by [`StdProcessSpawner`].
#[derive(Debug)]
pub struct StdProcess {
    child: std::process::Child,
    #[cfg_attr(not(unix), allow(dead_code))]
    process_group: Option<u32>,
}

impl StdProcess {
    /// OS process id of the group leader.
    #[must_use]
    pub fn pid_value(&self) -> u32 {
        self.child.id()
    }
}

impl SpawnedProcess for StdProcess {
    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn poll(&mut self) -> Option<i32> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(status.code().unwrap_or(-1)),
            Ok(None) => None,
            Err(_) => Some(-1),
        }
    }

    fn wait(&mut self, timeout: Duration) -> WaitOutcome {
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) | Err(_) => return WaitOutcome::Exited,
                Ok(None) => {}
            }
            if Instant::now() >= deadline {
                return WaitOutcome::TimedOut;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn terminate_group(&mut self) {
        #[cfg(unix)]
        if let Some(pgid) = self.process_group {
            if motor_sys::terminate_group(pgid).is_ok() {
                return;
            }
        }
        let _ = self.child.kill();
    }

    fn kill_group(&mut self) {
        #[cfg(unix)]
        if let Some(pgid) = self.process_group {
            if motor_sys::kill_group(pgid).is_ok() {
                return;
            }
        }
        let _ = self.child.kill();
    }

    fn group_exists(&mut self) -> bool {
        #[cfg(unix)]
        if let Some(pgid) = self.process_group {
            return motor_sys::group_exists(pgid);
        }
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl ProcessSpawner for StdProcessSpawner {
    type Process = StdProcess;

    fn spawn(&mut self, command: &CommandSpec) -> Result<Self::Process, NodeManagerError> {
        let Some((program, arguments)) = command.argv.split_first() else {
            return Err(NodeManagerError::Spawn("empty launch command".to_string()));
        };
        let mut process = std::process::Command::new(program);
        process.args(arguments);
        process.env_clear();
        process.envs(&command.env);
        if let Some(cwd) = &command.cwd {
            process.current_dir(cwd);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            process.process_group(0);
        }
        let child = process
            .spawn()
            .map_err(|error| NodeManagerError::Spawn(error.to_string()))?;
        let pid = child.id();
        Ok(StdProcess {
            child,
            process_group: if cfg!(unix) { Some(pid) } else { None },
        })
    }

    fn find_worker_pids(&mut self, leader_pid: u32) -> Vec<u32> {
        find_worker_pids(leader_pid)
    }

    fn kill_pid(&mut self, pid: u32) -> bool {
        motor_sys::kill_pid(pid).is_ok()
    }
}

/// PIDs in `leader_pid`'s process group whose cmdline/comm looks like a vLLM
/// `VLLM::Worker` (Linux `/proc` scan, Python `_find_worker_pids`).
#[cfg(target_os = "linux")]
fn find_worker_pids(leader_pid: u32) -> Vec<u32> {
    const MARKERS: [&str; 4] = ["VLLM::Worker", "Worker_TP", "Worker_PP", "Worker_DP"];
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut workers = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if pid == leader_pid || proc_pgrp(pid) != Some(leader_pid) {
            continue;
        }
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline"))
            .map(|raw| String::from_utf8_lossy(&raw).replace('\0', " "))
            .unwrap_or_default();
        if MARKERS.iter().any(|marker| cmdline.contains(marker)) {
            workers.push(pid);
            continue;
        }
        let comm = std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .map(|value| value.trim().to_string())
            .unwrap_or_default();
        if MARKERS.iter().any(|marker| comm.contains(marker)) {
            workers.push(pid);
        }
    }
    workers
}

/// Non-Linux stub for [`find_worker_pids`]: process groups cannot be inspected.
#[cfg(not(target_os = "linux"))]
fn find_worker_pids(_leader_pid: u32) -> Vec<u32> {
    Vec::new()
}

#[cfg(target_os = "linux")]
fn proc_pgrp(pid: u32) -> Option<u32> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close = text.rfind(')')?;
    let fields: Vec<&str> = text[close + 2..].split_whitespace().collect();
    fields.get(2)?.parse::<u32>().ok()
}

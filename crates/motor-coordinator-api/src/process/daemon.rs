// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Rust daemon takeover (PLAN §p18 细节, batch B).
//!
//! The daemon is the process the startup dispatcher selects when
//! `capabilities/runtime-dispatch.json` maps
//! `coordinator_role_entries.daemon.rust` to `rust_bin`. It:
//!
//! * owns the role SHM region ([`RoleShmWriter`]) so the management role can
//!   answer `DaemonLivenessProvider`;
//! * spawns `motor-coordinator --role {mgmt,obs,infer} --daemon-pid <pid>
//!   --config <snapshot>` in `Mgmt -> Obs -> Infer` order using the frozen
//!   [`spawn_argv`] contract;
//! * restarts a dead role within the 5-per-minute window
//!   ([`RestartSupervisor`]);
//! * stops every role in reverse start order with the three-stage
//!   `TERM -> join 10 s -> KILL` termination;
//! * writes `out/runtime_provenance.json` from the children it actually
//!   spawned (A8.4), so the provenance is evidence of this process tree and
//!   not a re-derivation of the environment matrix.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use motor_config::{ROLE_HEARTBEAT_INTERVAL_SEC, ROLE_HEARTBEAT_STALE_SEC, ROLE_SHM_NAME};
use serde_json::{json, Value};

use super::restart::RestartSupervisor;
use super::role_shm_writer::RoleShmWriter;
use super::shutdown::{stop_all_roles, ManagedProcess, ProcessChild};
use super::topology::Topology;
use super::Role;

/// Default provenance path written by the daemon (PLAN §p18 细节).
pub const DEFAULT_PROVENANCE_PATH: &str = "out/runtime_provenance.json";
/// Environment override for [`DEFAULT_PROVENANCE_PATH`] (tests, gate).
pub const PROVENANCE_PATH_ENV: &str = "MOTOR_PROVENANCE_PATH";
/// Provenance schema version shared with `motor/_runtime_switch.py`.
pub const PROVENANCE_SCHEMA: u64 = 1;

/// One supervised role process group.
struct RoleGroup {
    children: Vec<ProcessChild>,
}

impl RoleGroup {
    fn new() -> Self {
        Self {
            children: Vec::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.children.is_empty()
    }
}

/// Daemon settings frozen from the command line and the environment.
#[derive(Clone, Debug)]
pub struct DaemonSettings {
    /// The `motor-coordinator` binary the daemon spawns for every role.
    pub binary: PathBuf,
    /// Daemon-owned effective configuration passed through `--config`.
    pub config_snapshot: PathBuf,
    /// Where the A8.4 provenance document is written.
    pub provenance_path: PathBuf,
    /// Supervision tick.
    pub check_interval: Duration,
    /// Three-stage termination join timeout.
    pub terminate_timeout: Duration,
    /// Whether the daemon owns the role SHM region.
    pub role_shm: bool,
}

impl DaemonSettings {
    /// Settings for `binary` and `config_snapshot` with the production knobs.
    #[must_use]
    pub fn new(binary: impl Into<PathBuf>, config_snapshot: impl Into<PathBuf>) -> Self {
        let provenance_path = std::env::var(PROVENANCE_PATH_ENV)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map_or_else(|| PathBuf::from(DEFAULT_PROVENANCE_PATH), PathBuf::from);
        Self {
            binary: binary.into(),
            config_snapshot: config_snapshot.into(),
            provenance_path,
            check_interval: Duration::from_millis(500),
            terminate_timeout: super::shutdown::TERMINATE_TIMEOUT,
            role_shm: true,
        }
    }

    /// Override the provenance path.
    #[must_use]
    pub fn with_provenance_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.provenance_path = path.into();
        self
    }

    /// Override the supervision tick.
    #[must_use]
    pub fn with_check_interval(mut self, interval: Duration) -> Self {
        self.check_interval = interval;
        self
    }

    /// Override the termination timeout.
    #[must_use]
    pub fn with_terminate_timeout(mut self, timeout: Duration) -> Self {
        self.terminate_timeout = timeout;
        self
    }

    /// Disable the role SHM writer (tests that must not touch `/dev/shm`).
    #[must_use]
    pub fn without_role_shm(mut self) -> Self {
        self.role_shm = false;
        self
    }
}

/// Why the daemon could not start a role.
#[derive(Debug)]
pub enum DaemonError {
    /// The role binary could not be spawned.
    Spawn {
        /// Role that failed.
        role: Role,
        /// Spawn error.
        source: std::io::Error,
    },
    /// The role SHM region could not be created or taken over.
    RoleShm(std::io::Error),
    /// The provenance document could not be written.
    Provenance(std::io::Error),
}

impl std::fmt::Display for DaemonError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn { role, source } => {
                write!(formatter, "spawn {} role: {source}", role.as_arg())
            }
            Self::RoleShm(error) => write!(formatter, "role shm: {error}"),
            Self::Provenance(error) => write!(formatter, "write provenance: {error}"),
        }
    }
}

impl std::error::Error for DaemonError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn { source, .. } => Some(source),
            Self::RoleShm(error) | Self::Provenance(error) => Some(error),
        }
    }
}

/// Provenance document for the four roles the daemon owns.
///
/// A8.4: every row is `actual == "rust"` with a non-empty `binary_sha256`,
/// `degraded` is `false` and `skips` is empty. `components.coordinator.actual`
/// is derived from the daemon row, exactly like the Python matrix.
#[must_use]
pub fn provenance_document(binary_sha256: &str) -> Value {
    let row = || {
        json!({
            "actual": "rust",
            "degraded": false,
            "binary_sha256": binary_sha256,
        })
    };
    let mut roles = serde_json::Map::new();
    for role in ["daemon", "obs", "mgmt", "infer"] {
        roles.insert(role.to_string(), row());
    }
    json!({
        "schema": PROVENANCE_SCHEMA,
        "components": {
            "coordinator": {
                "actual": "rust",
                "degraded": false,
                "binary_sha256": binary_sha256,
                "roles": Value::Object(roles),
            }
        },
        "skips": [],
    })
}

/// Atomically write a provenance document (tmp + rename, LF).
fn write_document(path: &Path, document: &Value) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut text = serde_json::to_string_pretty(document)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    text.push('\n');
    let file_name = path.file_name().map_or_else(
        || "provenance.json".to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let tmp = path.with_file_name(format!(".{file_name}.tmp-{}", std::process::id()));
    std::fs::write(&tmp, text.as_bytes())?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// SHA-256 of the binary the daemon spawns.
fn binary_sha256(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};

    let bytes = std::fs::read(path)?;
    let digest = Sha256::digest(&bytes);
    let mut text = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(text, "{byte:02x}");
    }
    Ok(text)
}

/// The Rust Coordinator daemon.
pub struct CoordinatorDaemon {
    settings: DaemonSettings,
    topology: Topology,
    groups: BTreeMap<Role, RoleGroup>,
    shm: Option<RoleShmWriter>,
    supervisor: RestartSupervisor,
    log: Box<dyn FnMut(String)>,
}

impl std::fmt::Debug for CoordinatorDaemon {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CoordinatorDaemon")
            .field("settings", &self.settings)
            .field("topology", &self.topology)
            .field("started", &self.started())
            .finish_non_exhaustive()
    }
}

impl CoordinatorDaemon {
    /// Build a daemon over one topology.
    #[must_use]
    pub fn new(settings: DaemonSettings, topology: Topology) -> Self {
        let mut groups = BTreeMap::new();
        for role in Role::ALL {
            groups.insert(role, RoleGroup::new());
        }
        Self {
            settings,
            topology,
            groups,
            shm: None,
            supervisor: RestartSupervisor::new(),
            log: Box::new(|line| eprintln!("motor-coordinator: {line}")),
        }
    }

    /// Replace the lifecycle log sink.
    #[must_use]
    pub fn with_log(mut self, log: impl FnMut(String) + 'static) -> Self {
        self.log = Box::new(log);
        self
    }

    /// Whether every role has at least one live child.
    #[must_use]
    pub fn started(&self) -> bool {
        Role::ALL.into_iter().all(|role| {
            self.groups
                .get(&role)
                .is_some_and(|group| !group.is_empty())
        })
    }

    /// Settings in effect.
    #[must_use]
    pub fn settings(&self) -> &DaemonSettings {
        &self.settings
    }

    /// Start the role SHM region and every role in `Mgmt -> Obs -> Infer` order.
    ///
    /// On a spawn failure every already-started role is stopped again and no
    /// provenance is written, so a half-started daemon never claims Rust rows.
    ///
    /// # Errors
    ///
    /// Returns [`DaemonError::RoleShm`] when the region cannot be created and
    /// [`DaemonError::Spawn`] when a role binary cannot be spawned.
    pub fn start(&mut self) -> Result<(), DaemonError> {
        if self.settings.role_shm {
            let mut writer = RoleShmWriter::new(
                ROLE_SHM_NAME,
                Duration::from_secs_f64(ROLE_HEARTBEAT_INTERVAL_SEC),
                true,
            )
            .with_stale_sec(ROLE_HEARTBEAT_STALE_SEC);
            writer.start().map_err(DaemonError::RoleShm)?;
            self.shm = Some(writer);
        }
        for role in Role::ALL {
            if let Err(error) = self.spawn_role(role) {
                self.stop();
                return Err(error);
            }
        }
        self.write_provenance().map_err(DaemonError::Provenance)
    }

    /// Spawn every process of one role.
    fn spawn_role(&mut self, role: Role) -> Result<(), DaemonError> {
        let count = self.topology.role_count(role);
        for index in 0..count {
            let child = self.spawn_child(role, index)?;
            if let Some(group) = self.groups.get_mut(&role) {
                group.children.push(child);
            }
        }
        Ok(())
    }

    /// Spawn one role process with the frozen argv.
    fn spawn_child(&self, role: Role, index: usize) -> Result<ProcessChild, DaemonError> {
        let name = if self.topology.role_count(role) > 1 {
            format!("{}[{}]", role.process_key(), index)
        } else {
            role.process_key().to_string()
        };
        ProcessChild::spawn(
            name,
            &self.settings.binary,
            role,
            std::process::id(),
            &self.settings.config_snapshot,
        )
        .map_err(|source| DaemonError::Spawn { role, source })
    }

    /// Write the A8.4 provenance document for the spawned tree.
    ///
    /// # Errors
    ///
    /// Returns the binary read or provenance write failure.
    pub fn write_provenance(&self) -> std::io::Result<()> {
        let digest = binary_sha256(&self.settings.binary)?;
        write_document(
            &self.settings.provenance_path,
            &provenance_document(&digest),
        )
    }

    /// One supervision round: restart dead children within the rate limit.
    ///
    /// Returns `true` when every role is still supervised by a live child.
    pub fn supervise_once(&mut self) -> bool {
        let binary = self.settings.binary.clone();
        let snapshot = self.settings.config_snapshot.clone();
        let daemon_pid = std::process::id();
        let mut healthy = true;
        for role in Role::ALL {
            let count = self.topology.role_count(role);
            for index in 0..count {
                // `wait_timeout(0)` also reaps an exited child, so a zombie is
                // never mistaken for a live role (`kill(pid, 0)` still succeeds
                // for a zombie).
                let alive = self
                    .groups
                    .get_mut(&role)
                    .and_then(|group| group.children.get_mut(index))
                    .is_some_and(|child| !child.wait_timeout(Duration::ZERO));
                let name = format!("{}/{}", role.process_key(), index);
                let mut replacement: Option<ProcessChild> = None;
                let mut log = |line: String| (self.log)(line);
                let outcome = self.supervisor.supervise(
                    &name,
                    alive,
                    &mut || {
                        let child_name = if count > 1 {
                            format!("{}[{}]", role.process_key(), index)
                        } else {
                            role.process_key().to_string()
                        };
                        match ProcessChild::spawn(
                            child_name.clone(),
                            &binary,
                            role,
                            daemon_pid,
                            &snapshot,
                        ) {
                            Ok(child) => {
                                replacement = Some(child);
                                true
                            }
                            Err(error) => {
                                eprintln!(
                                    "motor-coordinator: restart of {child_name} failed: {error}"
                                );
                                false
                            }
                        }
                    },
                    &mut log,
                );
                if let Some(child) = replacement {
                    if let Some(group) = self.groups.get_mut(&role) {
                        if let Some(slot) = group.children.get_mut(index) {
                            *slot = child;
                        }
                    }
                }
                if matches!(
                    outcome,
                    super::restart::RestartOutcome::RestartFailed
                        | super::restart::RestartOutcome::LimitExceeded
                ) {
                    healthy = false;
                }
            }
        }
        healthy
    }

    /// Blocking supervision loop until `stop` answers `true`.
    ///
    /// Returns `0` on an orderly stop signal and `1` when a role could not be
    /// kept alive.
    pub fn run<F: Fn() -> bool>(&mut self, stop: F) -> i32 {
        let mut healthy = true;
        while !stop() {
            healthy &= self.supervise_once();
            std::thread::sleep(self.settings.check_interval);
        }
        self.stop();
        i32::from(!healthy)
    }

    /// Stop every role (`Infer -> Obs -> Mgmt`) and unlink the role SHM.
    pub fn stop(&mut self) {
        let mut children: BTreeMap<Role, Vec<Box<dyn super::shutdown::ManagedProcess>>> =
            BTreeMap::new();
        for role in Role::ALL {
            if let Some(group) = self.groups.get_mut(&role) {
                let drained: Vec<_> = group.children.drain(..).collect();
                children.insert(
                    role,
                    drained
                        .into_iter()
                        .map(|child| Box::new(child) as Box<dyn super::shutdown::ManagedProcess>)
                        .collect(),
                );
            }
        }
        let timeout = self.settings.terminate_timeout;
        let mut log = |line: String| (self.log)(line);
        let _ = stop_all_roles(&mut children, timeout, &mut log);
        if let Some(mut writer) = self.shm.take() {
            if let Err(error) = writer.stop() {
                eprintln!("motor-coordinator: role shm stop failed: {error}");
            }
        }
    }
}

impl Drop for CoordinatorDaemon {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Resolve the daemon's configuration source.
///
/// `--config` (the daemon-owned snapshot) wins, then `USER_CONFIG_PATH` (the
/// Python `CoordinatorConfig.from_json` source). An empty or whitespace-only
/// `USER_CONFIG_PATH` is treated as unset.
#[must_use]
pub fn resolve_config_source(
    explicit: Option<&Path>,
    user_config: Option<&str>,
) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(path.to_path_buf());
    }
    user_config
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Resolve the daemon's configuration source, generating a default snapshot
/// when neither `--config` nor `USER_CONFIG_PATH` is present so the children
/// always receive a real path.
///
/// # Errors
///
/// Returns the default snapshot write failure.
pub fn resolve_config_snapshot(explicit: Option<&Path>) -> std::io::Result<PathBuf> {
    let user_config = motor_config::env::user_config_path();
    if let Some(path) = resolve_config_source(explicit, user_config.as_deref()) {
        return Ok(path);
    }
    let path = std::env::temp_dir().join(format!("motor-coordinator-{}.json", std::process::id()));
    std::fs::write(&path, b"{\"motor_coordinator_config\":{}}\n")?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provenance_rows_are_all_rust_with_a_digest() {
        let document = provenance_document("ab".repeat(32).as_str());
        let coordinator = &document["components"]["coordinator"];
        assert_eq!(coordinator["actual"], "rust");
        assert_eq!(coordinator["degraded"], false);
        let roles = coordinator["roles"].as_object().expect("roles object");
        assert_eq!(roles.len(), 4);
        for role in ["daemon", "obs", "mgmt", "infer"] {
            assert_eq!(roles[role]["actual"], "rust", "{role}");
            assert_eq!(roles[role]["degraded"], false, "{role}");
            assert_eq!(
                roles[role]["binary_sha256"].as_str().map(str::len),
                Some(64),
                "{role}"
            );
        }
        assert_eq!(document["skips"], json!([]));
    }

    #[test]
    fn provenance_write_is_atomic_and_lf_terminated() {
        let root = std::env::temp_dir().join(format!(
            "motor-daemon-provenance-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos())
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        let path = root.join("nested").join("runtime_provenance.json");
        write_document(&path, &provenance_document("cd")).expect("write");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.ends_with("}\n"));
        assert!(!text.ends_with("\r\n"));
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().expect("parent"))
            .expect("list")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "temporary file left behind");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_binary_is_a_spawn_error_and_writes_no_provenance() {
        let root = std::env::temp_dir().join(format!(
            "motor-daemon-missing-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos())
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        let settings = DaemonSettings::new(root.join("absent-binary"), root.join("config.json"))
            .with_provenance_path(root.join("runtime_provenance.json"))
            .without_role_shm();
        let topology =
            Topology::from_config(&motor_config::coordinator::CoordinatorConfig::new_default())
                .expect("default topology");
        let mut daemon = CoordinatorDaemon::new(settings, topology);
        let error = daemon.start().expect_err("missing binary must fail");
        assert!(matches!(error, DaemonError::Spawn { .. }));
        assert!(!daemon.settings().provenance_path.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn start_spawns_roles_and_stop_terminates_them() {
        use std::io::Write as _;
        use std::os::unix::fs::PermissionsExt as _;

        let root = std::env::temp_dir().join(format!(
            "motor-daemon-start-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos())
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        let binary = root.join("fake-coordinator");
        let mut file = std::fs::File::create(&binary).expect("script");
        file.write_all(b"#!/bin/sh\nsleep 30\n").expect("write");
        drop(file);
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let snapshot = root.join("config.json");
        std::fs::write(&snapshot, b"{}\n").expect("config");

        let mut config = motor_config::coordinator::CoordinatorConfig::new_default();
        config.inference_workers_config.num_workers = 1;
        let topology = Topology::from_config(&config).expect("topology");
        let settings = DaemonSettings::new(&binary, &snapshot)
            .with_provenance_path(root.join("runtime_provenance.json"))
            .with_terminate_timeout(Duration::from_secs(5))
            .without_role_shm();
        let mut daemon = CoordinatorDaemon::new(settings, topology);
        daemon.start().expect("start");
        assert!(daemon.started());
        assert!(daemon.settings().provenance_path.exists());
        assert!(daemon.supervise_once(), "children must be alive");
        daemon.stop();
        assert!(!daemon.started());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn config_source_prefers_the_explicit_snapshot() {
        assert_eq!(
            resolve_config_source(
                Some(Path::new("/tmp/snapshot.json")),
                Some("/tmp/user.json")
            ),
            Some(PathBuf::from("/tmp/snapshot.json"))
        );
        assert_eq!(
            resolve_config_source(None, Some("/tmp/user.json")),
            Some(PathBuf::from("/tmp/user.json"))
        );
        assert_eq!(resolve_config_source(None, Some("   ")), None);
        assert_eq!(resolve_config_source(None, None), None);
    }

    #[test]
    fn settings_default_to_out_runtime_provenance() {
        let settings = DaemonSettings::new("/bin/motor-coordinator", "/tmp/config.json");
        if std::env::var(PROVENANCE_PATH_ENV).is_err() {
            assert_eq!(
                settings.provenance_path,
                PathBuf::from(DEFAULT_PROVENANCE_PATH)
            );
        }
        assert!(!settings.provenance_path.as_os_str().is_empty());
    }
}

// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Role-SHM reader (`domain/probe.py:RoleShmDaemonLivenessProvider`).
//!
//! The daemon owns the 9-byte region: byte 0 is the role
//! (`1` master, `0` standby, `2` isolated) and bytes 1..=8 are a little-endian
//! monotonic-nanosecond heartbeat. The constants come from `motor-config`
//! (p3), so the reader and the future p18 writer cannot drift.
//!
//! Python opens the region through `multiprocessing.shared_memory`, which on
//! Linux maps `/dev/shm/<name>`. The reader therefore opens
//! `<root>/<name>`; `root` is injectable so tests do not need a live daemon
//! (and so the reader is unit-testable on the Windows host).

use std::path::{Path, PathBuf};

use motor_config::{
    ROLE_HEARTBEAT_STALE_SEC, ROLE_SHM_ISOLATED, ROLE_SHM_MASTER, ROLE_SHM_NAME, ROLE_SHM_SIZE,
};
use motor_coordinator_domain::probe::{DaemonLivenessProvider, RoleHeartbeatResult};

/// Default POSIX shared-memory mount point.
pub const DEFAULT_SHM_ROOT: &str = "/dev/shm";

/// Injectable parent-PID source.
pub type ParentPidFn = Box<dyn Fn() -> Option<u32> + Send + Sync>;
/// Injectable monotonic clock (nanoseconds).
pub type ClockFn = Box<dyn Fn() -> u64 + Send + Sync>;

/// Concrete [`DaemonLivenessProvider`] over the daemon-owned role SHM.
pub struct RoleShmReader {
    root: PathBuf,
    name: String,
    stale_sec: f64,
    daemon_pid: Option<u32>,
    parent_pid: ParentPidFn,
    clock_ns: ClockFn,
}

impl std::fmt::Debug for RoleShmReader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RoleShmReader")
            .field("root", &self.root)
            .field("name", &self.name)
            .field("stale_sec", &self.stale_sec)
            .field("daemon_pid", &self.daemon_pid)
            .finish_non_exhaustive()
    }
}

impl RoleShmReader {
    /// Reader for the production role SHM (`/dev/shm/coordinator_standby_role`).
    #[must_use]
    pub fn new(daemon_pid: Option<u32>) -> Self {
        Self {
            root: PathBuf::from(DEFAULT_SHM_ROOT),
            name: ROLE_SHM_NAME.to_string(),
            stale_sec: ROLE_HEARTBEAT_STALE_SEC,
            daemon_pid,
            parent_pid: Box::new(motor_sys::getppid),
            clock_ns: Box::new(monotonic_ns),
        }
    }

    /// Point the reader at another directory (tests, non-default mounts).
    #[must_use]
    pub fn with_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = root.into();
        self
    }

    /// Override the region name.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Override the heartbeat staleness threshold (seconds).
    #[must_use]
    pub fn with_stale_sec(mut self, stale_sec: f64) -> Self {
        self.stale_sec = stale_sec;
        self
    }

    /// Inject the parent-PID source (tests/orphan simulation).
    #[must_use]
    pub fn with_parent_pid(mut self, parent_pid: ParentPidFn) -> Self {
        self.parent_pid = parent_pid;
        self
    }

    /// Inject the monotonic clock.
    #[must_use]
    pub fn with_clock(mut self, clock_ns: ClockFn) -> Self {
        self.clock_ns = clock_ns;
        self
    }

    /// Path of the backing file/region.
    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.root.join(&self.name)
    }

    fn heartbeat_stale(&self, payload: &[u8]) -> bool {
        if payload.len() < ROLE_SHM_SIZE {
            // Python warns and does not treat a short region as stale.
            return false;
        }
        let mut heartbeat = [0_u8; 8];
        heartbeat.copy_from_slice(&payload[1..ROLE_SHM_SIZE]);
        let heartbeat_ns = u64::from_le_bytes(heartbeat);
        if heartbeat_ns == 0 {
            return false;
        }
        let now_ns = (self.clock_ns)();
        let age_ns = now_ns.saturating_sub(heartbeat_ns);
        if now_ns < heartbeat_ns {
            // Clock went backwards: never stale.
            return false;
        }
        let threshold_ns = (self.stale_sec * 1e9) as u64;
        age_ns > threshold_ns
    }
}

/// `time.monotonic_ns()` — the system monotonic clock on Unix (the same clock
/// the Python daemon writes), with a process-local fallback elsewhere.
#[must_use]
#[cfg(unix)]
pub fn monotonic_ns() -> u64 {
    nix::time::clock_gettime(nix::time::ClockId::CLOCK_MONOTONIC).map_or(0, |spec| {
        (spec.tv_sec() as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(spec.tv_nsec() as u64)
    })
}

/// Non-Unix fallback: one process-wide monotonic origin in nanoseconds.
#[must_use]
#[cfg(not(unix))]
pub fn monotonic_ns() -> u64 {
    use std::time::Instant;
    static ORIGIN: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    ORIGIN.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

impl DaemonLivenessProvider for RoleShmReader {
    fn read_role_and_heartbeat(&self) -> RoleHeartbeatResult {
        if let Some(daemon_pid) = self.daemon_pid {
            match (self.parent_pid)() {
                Some(ppid) if ppid != daemon_pid => {
                    return RoleHeartbeatResult {
                        is_master: false,
                        heartbeat_stale: false,
                        orphaned: true,
                        isolated: false,
                    };
                }
                _ => {}
            }
        }

        let path = self.path();
        let payload = match read_region(&path) {
            Ok(payload) => payload,
            Err(_) => {
                // Missing/unreadable region means "no daemon yet" -> standby.
                return RoleHeartbeatResult::default();
            }
        };
        let role_byte = payload.first().copied().unwrap_or_default();
        RoleHeartbeatResult {
            is_master: role_byte == ROLE_SHM_MASTER,
            heartbeat_stale: self.heartbeat_stale(&payload),
            orphaned: false,
            isolated: role_byte == ROLE_SHM_ISOLATED,
        }
    }
}

fn read_region(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut bytes = std::fs::read(path)?;
    // A short region keeps its length so the staleness check can skip it,
    // exactly like Python's `len(shm_buf) < ROLE_SHM_SIZE` branch.
    bytes.truncate(ROLE_SHM_SIZE);
    Ok(bytes)
}

/// Whether a region payload reports master (route-layer helper).
#[must_use]
pub fn is_master(payload: &[u8]) -> bool {
    payload.first().copied() == Some(ROLE_SHM_MASTER)
}

#[cfg(test)]
mod tests {
    use super::*;
    use motor_config::ROLE_SHM_STANDBY;

    fn write_region(dir: &Path, payload: &[u8; ROLE_SHM_SIZE]) {
        std::fs::write(dir.join(ROLE_SHM_NAME), payload).expect("write region");
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("motor-p17-roleshm-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn missing_region_reads_as_standby() {
        let dir = temp_dir("missing");
        let reader = RoleShmReader::new(None)
            .with_root(&dir)
            .with_name("absent-region");
        let result = reader.read_role_and_heartbeat();
        assert_eq!(result, RoleHeartbeatResult::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn master_isolated_and_stale_are_decoded() {
        let dir = temp_dir("roles");
        let now = 10_000_000_000_u64;
        let reader = |clock: u64| {
            RoleShmReader::new(None)
                .with_root(&dir)
                .with_stale_sec(5.0)
                .with_clock(Box::new(move || clock))
        };

        write_region(
            &dir,
            &motor_config::role_shm::encode_role_shm(ROLE_SHM_MASTER, now - 1_000_000_000),
        );
        let result = reader(now).read_role_and_heartbeat();
        assert!(result.is_master);
        assert!(!result.isolated);
        assert!(!result.heartbeat_stale);

        write_region(
            &dir,
            &motor_config::role_shm::encode_role_shm(ROLE_SHM_ISOLATED, now),
        );
        let result = reader(now).read_role_and_heartbeat();
        assert!(!result.is_master);
        assert!(result.isolated);

        write_region(
            &dir,
            &motor_config::role_shm::encode_role_shm(ROLE_SHM_STANDBY, now - 6_000_000_000),
        );
        let result = reader(now).read_role_and_heartbeat();
        assert!(result.heartbeat_stale);

        // A zero heartbeat is never stale (daemon has not started its clock).
        write_region(
            &dir,
            &motor_config::role_shm::encode_role_shm(ROLE_SHM_STANDBY, 0),
        );
        assert!(!reader(now).read_role_and_heartbeat().heartbeat_stale);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn orphan_check_wins_over_the_region() {
        let dir = temp_dir("orphan");
        write_region(
            &dir,
            &motor_config::role_shm::encode_role_shm(ROLE_SHM_MASTER, 0),
        );
        let reader = RoleShmReader::new(Some(42))
            .with_root(&dir)
            .with_parent_pid(Box::new(|| Some(7)));
        let result = reader.read_role_and_heartbeat();
        assert!(result.orphaned);
        assert!(!result.is_master);
        let _ = std::fs::remove_dir_all(dir);
    }
}

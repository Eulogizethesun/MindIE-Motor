// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Writer for the daemon-owned role SHM (`daemon/role_shm_holder.py`).
//!
//! The region is [`ROLE_SHM_SIZE`] bytes: byte 0 is the role byte
//! (`MASTER`/`STANDBY`/`ISOLATED`) and bytes 1..=8 are a little-endian
//! monotonic-nanosecond heartbeat. The daemon creates the region, or takes over
//! an existing one after a restart:
//!
//! * existing size ≥ 9: attach and write the initial heartbeat (role byte only
//!   when `initial_role_master` is set);
//! * existing size < 9: unlink and recreate the 9-byte region;
//! * no region: create it.
//!
//! `stop()` joins the heartbeat thread and unlinks the region. An abrupt exit
//! (`SIGKILL`) skips `stop()`, so the region survives with a frozen heartbeat;
//! [`crate::role_shm::RoleShmReader`] then reports staleness until a new
//! daemon takes the region over. Each write is a plain `pwrite`-style seek +
//! write on the Linux `/dev/shm/<name>` file, which is what Python's
//! `multiprocessing.shared_memory` maps.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use motor_config::{ROLE_SHM_MASTER, ROLE_SHM_SIZE};

use crate::role_shm::{monotonic_ns, DEFAULT_SHM_ROOT};

/// Injectable monotonic clock (nanoseconds).
pub type ClockFn = Arc<dyn Fn() -> u64 + Send + Sync>;
/// Injectable lifecycle logger.
pub type LogFn = Box<dyn FnMut(&str) + Send>;

/// How the writer obtained its region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionOrigin {
    /// The region did not exist and was created.
    Created,
    /// An existing region of at least [`ROLE_SHM_SIZE`] bytes was adopted.
    Attached,
    /// A too-small stale region was unlinked and recreated.
    Recreated,
}

struct Region {
    file: File,
    origin: RegionOrigin,
    size: usize,
}

struct State {
    file: Arc<Mutex<File>>,
    stop: Arc<(Mutex<bool>, Condvar)>,
    heartbeat: Option<JoinHandle<()>>,
}

/// Daemon-owned role SHM writer.
pub struct RoleShmWriter {
    root: PathBuf,
    name: String,
    heartbeat_interval: Duration,
    stale_sec: Option<f64>,
    initial_role_master: bool,
    clock_ns: ClockFn,
    log: Option<LogFn>,
    state: Option<State>,
}

impl std::fmt::Debug for RoleShmWriter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RoleShmWriter")
            .field("root", &self.root)
            .field("name", &self.name)
            .field("heartbeat_interval", &self.heartbeat_interval)
            .field("stale_sec", &self.stale_sec)
            .field("initial_role_master", &self.initial_role_master)
            .field("started", &self.state.is_some())
            .finish()
    }
}

impl RoleShmWriter {
    /// Writer for the production role region under `/dev/shm`.
    ///
    /// `heartbeat_interval` is `ROLE_HEARTBEAT_INTERVAL_SEC`; a zero interval
    /// disables the heartbeat thread (the initial heartbeat is still written).
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        heartbeat_interval: Duration,
        initial_role_master: bool,
    ) -> Self {
        Self {
            root: PathBuf::from(DEFAULT_SHM_ROOT),
            name: name.into(),
            heartbeat_interval,
            stale_sec: None,
            initial_role_master,
            clock_ns: Arc::new(monotonic_ns),
            log: None,
            state: None,
        }
    }

    /// Point the writer at another directory (tests, non-default mounts).
    #[must_use]
    pub fn with_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = root.into();
        self
    }

    /// Override the heartbeat interval (tests use short intervals).
    #[must_use]
    pub fn with_heartbeat_interval(mut self, interval: Duration) -> Self {
        self.heartbeat_interval = interval;
        self
    }

    /// Set the staleness threshold so `start()` can warn about a too-short one.
    #[must_use]
    pub fn with_stale_sec(mut self, stale_sec: f64) -> Self {
        self.stale_sec = Some(stale_sec);
        self
    }

    /// Inject the monotonic clock.
    #[must_use]
    pub fn with_clock(mut self, clock_ns: ClockFn) -> Self {
        self.clock_ns = clock_ns;
        self
    }

    /// Receive lifecycle log lines instead of stderr.
    #[must_use]
    pub fn with_log(mut self, log: LogFn) -> Self {
        self.log = Some(log);
        self
    }

    /// Path of the backing region.
    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.root.join(&self.name)
    }

    /// Create or take over the region and start the heartbeat thread.
    ///
    /// Idempotent: a second call on a started writer is a no-op.
    ///
    /// # Errors
    /// Returns the underlying I/O error when the region cannot be created,
    /// attached or read.
    pub fn start(&mut self) -> std::io::Result<()> {
        if self.state.is_some() {
            return Ok(());
        }
        if let Some(parent) = self.path().parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let region = self.open_region()?;
        match region.origin {
            RegionOrigin::Created => self.log(format!(
                "[Standby] Daemon role shm created: name={} (Mgmt can detect Daemon liveness)",
                self.name
            )),
            RegionOrigin::Attached => self.log(format!(
                "[Standby] Daemon role shm attached to existing: name={} size={} \
                 (take over after restart)",
                self.name, region.size
            )),
            RegionOrigin::Recreated => self.log(format!(
                "[Standby] Removed stale role shm name={} size={}, will create new",
                self.name, region.size
            )),
        }
        let file = Arc::new(Mutex::new(region.file));
        self.write_initial(&file)?;
        if let Some(stale) = self.stale_sec {
            let interval = self.heartbeat_interval.as_secs_f64();
            if stale > 0.0 && stale < 2.0 * interval {
                self.log(format!(
                    "[Standby] role_heartbeat_stale_sec={stale:.1} < \
                     2*role_heartbeat_interval_sec={interval:.1}, may cause false 503"
                ));
            }
        }
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let heartbeat = self.spawn_heartbeat(&file, Arc::clone(&stop));
        self.state = Some(State {
            file,
            stop,
            heartbeat,
        });
        Ok(())
    }

    /// Write the role byte (byte 0), leaving the heartbeat untouched.
    ///
    /// # Errors
    /// Returns an I/O error when the writer is not started or the write fails.
    pub fn write_role(&self, role: u8) -> std::io::Result<()> {
        let state = self.state.as_ref().ok_or_else(not_started)?;
        let file = state.file.lock().expect("role shm file lock poisoned");
        write_at(&file, 0, &[role])
    }

    /// Write the current clock value as the heartbeat (bytes 1..=8).
    ///
    /// # Errors
    /// Returns an I/O error when the writer is not started or the write fails.
    pub fn heartbeat_now(&self) -> std::io::Result<()> {
        let state = self.state.as_ref().ok_or_else(not_started)?;
        let file = state.file.lock().expect("role shm file lock poisoned");
        write_at(&file, 1, &(self.clock_ns)().to_le_bytes())
    }

    /// Read the current 9-byte payload (tests and diagnostics).
    ///
    /// # Errors
    /// Returns [`ErrorKind::Other`] when the writer is not started, or the
    /// underlying I/O error when the region cannot be read.
    pub fn payload(&self) -> std::io::Result<[u8; ROLE_SHM_SIZE]> {
        let bytes = std::fs::read(self.path())?;
        if bytes.len() < ROLE_SHM_SIZE {
            return Err(std::io::Error::other(format!(
                "role shm {} is {} bytes",
                self.path().display(),
                bytes.len()
            )));
        }
        let mut payload = [0_u8; ROLE_SHM_SIZE];
        payload.copy_from_slice(&bytes[..ROLE_SHM_SIZE]);
        Ok(payload)
    }

    /// Stop the heartbeat thread and unlink the region.
    ///
    /// # Errors
    /// Returns the unlink error (a missing region is ignored).
    pub fn stop(&mut self) -> std::io::Result<()> {
        self.halt();
        match std::fs::remove_file(self.path()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Stop the heartbeat thread but keep the region (abrupt-exit semantics).
    fn halt(&mut self) {
        if let Some(mut state) = self.state.take() {
            {
                let (lock, condvar) = &*state.stop;
                let mut stopped = lock.lock().expect("stop flag poisoned");
                *stopped = true;
                condvar.notify_all();
            }
            if let Some(handle) = state.heartbeat.take() {
                let _ = handle.join();
            }
        }
    }

    fn open_region(&self) -> std::io::Result<Region> {
        let path = self.path();
        match create_region(&path) {
            Ok(file) => Ok(Region {
                file,
                origin: RegionOrigin::Created,
                size: ROLE_SHM_SIZE,
            }),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => self.adopt(&path),
            Err(error) => Err(error),
        }
    }

    fn adopt(&self, path: &Path) -> std::io::Result<Region> {
        let existing = OpenOptions::new().read(true).write(true).open(path)?;
        let size = existing.metadata()?.len() as usize;
        if size >= ROLE_SHM_SIZE {
            return Ok(Region {
                file: existing,
                origin: RegionOrigin::Attached,
                size,
            });
        }
        drop(existing);
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        Ok(Region {
            file: create_region(path)?,
            origin: RegionOrigin::Recreated,
            size,
        })
    }

    fn write_initial(&self, file: &Arc<Mutex<File>>) -> std::io::Result<()> {
        let file = file.lock().expect("role shm file lock poisoned");
        if self.initial_role_master {
            write_at(&file, 0, &[ROLE_SHM_MASTER])?;
        }
        write_at(&file, 1, &(self.clock_ns)().to_le_bytes())
    }

    fn spawn_heartbeat(
        &self,
        file: &Arc<Mutex<File>>,
        signal: Arc<(Mutex<bool>, Condvar)>,
    ) -> Option<JoinHandle<()>> {
        if self.heartbeat_interval.is_zero() {
            return None;
        }
        let file = Arc::clone(file);
        let clock = Arc::clone(&self.clock_ns);
        let interval = self.heartbeat_interval;
        thread::Builder::new()
            .name("DaemonRoleHeartbeat".to_string())
            .spawn(move || {
                let (lock, condvar) = &*signal;
                loop {
                    let stopped = lock.lock().expect("stop flag poisoned");
                    let (stopped, _) = condvar
                        .wait_timeout_while(stopped, interval, |flag| !*flag)
                        .expect("stop flag poisoned");
                    if *stopped {
                        break;
                    }
                    drop(stopped);
                    let guard = file.lock().expect("role shm file lock poisoned");
                    let _ = write_at(&guard, 1, &(clock)().to_le_bytes());
                }
            })
            .ok()
    }

    fn log(&mut self, line: String) {
        if let Some(log) = self.log.as_mut() {
            log(&line);
        }
    }
}

impl Drop for RoleShmWriter {
    fn drop(&mut self) {
        // Abrupt exit (`SIGKILL`) cannot run this, but a dropped writer must not
        // leave a heartbeat thread writing into the region: stop it and keep
        // the region behind with a frozen heartbeat.
        self.halt();
    }
}

fn create_region(path: &Path) -> std::io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)?;
    file.set_len(ROLE_SHM_SIZE as u64)?;
    Ok(file)
}

fn write_at(file: &File, offset: u64, bytes: &[u8]) -> std::io::Result<()> {
    let mut handle = file;
    handle.seek(SeekFrom::Start(offset))?;
    handle.write_all(bytes)
}

fn not_started() -> std::io::Error {
    std::io::Error::other("role shm writer is not started")
}

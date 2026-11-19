// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Three-stage termination (`process/base.py:BaseProcessManager`).
//!
//! Every supervised process is stopped with `SIGTERM -> join(10 s) -> SIGKILL`.
//! A process that survives the join is killed and logs the frozen warning
//! `{name} (PID: {pid}) did not terminate, killing`.
//!
//! The daemon stops roles in reverse start order (`Infer -> Obs -> Mgmt`) so
//! the inference workers release router connections before the management
//! plane tears down ROUTER/PUB and the shared memory.

use std::collections::BTreeMap;
use std::time::Duration;

use super::Role;

/// Join timeout between `SIGTERM` and `SIGKILL` (`TERMINATE_TIMEOUT = 10.0`).
pub const TERMINATE_TIMEOUT: Duration = Duration::from_secs(10);

/// One supervised child process.
pub trait ManagedProcess {
    /// Process name used in logs (`MgmtServer`, `ObsServer`,
    /// `InferenceWorker-<i>`).
    fn name(&self) -> &str;
    /// Operating-system process id.
    fn pid(&self) -> u32;
    /// Whether the process is still alive.
    fn is_alive(&self) -> bool;
    /// Send `SIGTERM`.
    fn terminate(&mut self);
    /// Wait up to `timeout`; returns `true` when the process exited.
    fn wait_timeout(&mut self, timeout: Duration) -> bool;
    /// Send `SIGKILL`.
    fn kill(&mut self);
}

/// What happened to one child during [`stop_role`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopEvent {
    /// The child exited after `SIGTERM`.
    Terminated {
        /// Process name.
        name: String,
        /// Process id.
        pid: u32,
    },
    /// The child ignored `SIGTERM` and had to be killed.
    Killed {
        /// Process name.
        name: String,
        /// Process id.
        pid: u32,
    },
    /// The child was already gone.
    AlreadyExited {
        /// Process name.
        name: String,
        /// Process id.
        pid: u32,
    },
}

impl StopEvent {
    /// Process name (all variants carry one).
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Terminated { name, .. }
            | Self::Killed { name, .. }
            | Self::AlreadyExited { name, .. } => name,
        }
    }
}

/// Stop every child of one role with the three-stage termination.
pub fn stop_role(
    children: &mut [Box<dyn ManagedProcess>],
    timeout: Duration,
    log: &mut dyn FnMut(String),
) -> Vec<StopEvent> {
    let was_alive: Vec<bool> = children
        .iter_mut()
        .map(|child| {
            let alive = child.is_alive();
            if alive {
                child.terminate();
            }
            alive
        })
        .collect();
    let mut events = Vec::with_capacity(children.len());
    for (child, alive) in children.iter_mut().zip(was_alive) {
        let name = child.name().to_string();
        let pid = child.pid();
        if !alive {
            events.push(StopEvent::AlreadyExited { name, pid });
            continue;
        }
        // Python calls `join()` on every terminated child; an already exiting
        // child returns from the join immediately.
        if child.wait_timeout(timeout) {
            events.push(StopEvent::Terminated { name, pid });
        } else {
            log(format!("{name} (PID: {pid}) did not terminate, killing"));
            child.kill();
            events.push(StopEvent::Killed { name, pid });
        }
    }
    events
}

/// Stop all roles in reverse start order (`Infer -> Obs -> Mgmt`).
pub fn stop_all_roles(
    groups: &mut BTreeMap<Role, Vec<Box<dyn ManagedProcess>>>,
    timeout: Duration,
    log: &mut dyn FnMut(String),
) -> BTreeMap<Role, Vec<StopEvent>> {
    let mut stopped = BTreeMap::new();
    for role in Role::STOP_ORDER {
        if let Some(children) = groups.get_mut(&role) {
            let events = stop_role(children, timeout, log);
            stopped.insert(role, events);
        }
    }
    stopped
}

/// A real spawned role process.
///
/// Production role supervision uses `std::process::Command` (argv frozen by
/// [`super::topology::spawn_argv`]) and the same three-stage termination as the
/// Python `BaseProcessManager`.
pub struct ProcessChild {
    name: String,
    child: std::process::Child,
}

impl std::fmt::Debug for ProcessChild {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProcessChild")
            .field("name", &self.name)
            .field("pid", &self.child.id())
            .finish_non_exhaustive()
    }
}

impl ProcessChild {
    /// Wrap an already spawned child.
    #[must_use]
    pub fn new(name: impl Into<String>, child: std::process::Child) -> Self {
        Self {
            name: name.into(),
            child,
        }
    }

    /// Spawn a role with the frozen argv.
    ///
    /// # Errors
    /// Returns the spawn error (missing binary, permission, ...).
    pub fn spawn(
        name: impl Into<String>,
        binary: &std::path::Path,
        role: Role,
        daemon_pid: u32,
        config_snapshot: &std::path::Path,
    ) -> std::io::Result<Self> {
        let argv = super::topology::spawn_argv(binary, role, daemon_pid, config_snapshot);
        let child = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .spawn()?;
        Ok(Self::new(name, child))
    }
}

impl ManagedProcess for ProcessChild {
    fn name(&self) -> &str {
        &self.name
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn is_alive(&self) -> bool {
        process_alive(self.child.id())
    }

    fn terminate(&mut self) {
        terminate_pid(self.child.id());
    }

    fn wait_timeout(&mut self, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return true,
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Ok(None) => return false,
                Err(_) => return !self.is_alive(),
            }
        }
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    use nix::errno::Errno;
    use nix::sys::signal::kill;
    use nix::unistd::Pid;

    match kill(Pid::from_raw(pid as i32), None) {
        Ok(()) => true,
        Err(Errno::EPERM) => true,
        Err(_) => false,
    }
}

#[cfg(not(unix))]
fn process_alive(pid: u32) -> bool {
    let _ = pid;
    false
}

#[cfg(unix)]
fn terminate_pid(pid: u32) {
    use nix::sys::signal::{kill, Signal};
    use nix::unistd::Pid;

    let _ = kill(Pid::from_raw(pid as i32), Signal::SIGTERM);
}

#[cfg(not(unix))]
fn terminate_pid(pid: u32) {
    let _ = pid;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        name: String,
        pid: u32,
        alive: bool,
        exits_on_term: bool,
        calls: Vec<&'static str>,
    }

    impl ManagedProcess for Fake {
        fn name(&self) -> &str {
            &self.name
        }
        fn pid(&self) -> u32 {
            self.pid
        }
        fn is_alive(&self) -> bool {
            self.alive
        }
        fn terminate(&mut self) {
            self.calls.push("term");
            if self.exits_on_term {
                self.alive = false;
            }
        }
        fn wait_timeout(&mut self, _timeout: Duration) -> bool {
            self.calls.push("wait");
            !self.alive
        }
        fn kill(&mut self) {
            self.calls.push("kill");
            self.alive = false;
        }
    }

    #[test]
    fn stubborn_child_is_killed_after_the_join_timeout() {
        let mut children: Vec<Box<dyn ManagedProcess>> = vec![Box::new(Fake {
            name: "MgmtServer".to_string(),
            pid: 41,
            alive: true,
            exits_on_term: false,
            calls: Vec::new(),
        })];
        let mut logs = Vec::new();
        let events = stop_role(&mut children, Duration::from_millis(1), &mut |line| {
            logs.push(line)
        });
        assert_eq!(
            events,
            vec![StopEvent::Killed {
                name: "MgmtServer".to_string(),
                pid: 41
            }]
        );
        assert_eq!(
            logs,
            vec!["MgmtServer (PID: 41) did not terminate, killing"]
        );
    }
}

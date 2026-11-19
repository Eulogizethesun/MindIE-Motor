// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `motor-sys` — thin OS wrappers shared by the runtime crates (PLAN.md p4
//! batch A, `common/utils/process_utils.py` / `coordinator/domain/probe.py` /
//! `coordinator/process/inference_manager.py`).
//!
//! Only three syscalls live here:
//!
//! * process title / thread name (`prctl(PR_SET_NAME)`), truncated to the
//!   Linux `TASK_COMM_LEN - 1` limit;
//! * parent pid (`getppid`), used for the mgmt orphan check;
//! * `SO_REUSEADDR` / `SO_REUSEPORT` listen-socket options.
//!
//! PLAN.md A4 carves this crate out of the workspace
//! `#![forbid(unsafe_code)]` rule. The current implementation introduces no
//! unsafe block: every raw call is delegated to `nix`, so the `forbid`
//! attribute stays on and a future hand-written syscall must remove it
//! deliberately and carry a `// SAFETY:` note.

#![forbid(unsafe_code)]

use std::fmt;

/// Prefix used by `process_utils.set_process_title` (`MindIE-Motor::<name>`).
pub const PROCESS_NAME_PREFIX: &str = "MindIE-Motor";

/// `TASK_COMM_LEN - 1`: the kernel keeps at most 15 bytes in the comm field.
pub const COMM_NAME_MAX_BYTES: usize = 15;

/// Errors raised by the wrappers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SysError {
    /// The platform does not expose the requested syscall.
    Unsupported(&'static str),
    /// The operating system rejected the call (`errno` text).
    Os(String),
}

impl fmt::Display for SysError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(what) => write!(formatter, "unsupported on this platform: {what}"),
            Self::Os(message) => write!(formatter, "{message}"),
        }
    }
}

impl std::error::Error for SysError {}

/// Build the OS-visible title exactly like `process_utils.set_process_title`:
/// `<prefix>::<name>` when a prefix is supplied, otherwise the bare name.
#[must_use]
pub fn process_title(name: &str, prefix: &str) -> String {
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}::{name}")
    }
}

/// Truncate a process name to the kernel comm limit on a UTF-8 char boundary.
///
/// `prctl(PR_SET_NAME)` truncates silently at 15 bytes; doing it here keeps
/// the result stable and testable for multi-byte names.
#[must_use]
pub fn truncate_comm(name: &str) -> &str {
    if name.len() <= COMM_NAME_MAX_BYTES {
        return name;
    }
    let mut end = COMM_NAME_MAX_BYTES;
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

/// Parent process id.
///
/// Mirrors `os.getppid()`. Returns `None` only on non-Unix hosts, where the
/// product does not run; callers keep the orphan check behind `if let Some`.
#[must_use]
pub fn getppid() -> Option<u32> {
    #[cfg(unix)]
    {
        Some(nix::unistd::getppid().as_raw() as u32)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Set the calling thread/process name (`prctl(PR_SET_NAME, ...)`).
///
/// The kernel records at most [`COMM_NAME_MAX_BYTES`] bytes; the input is
/// truncated on a char boundary first. This replaces the `comm` field only;
/// argv rewriting (`setproctitle`) is not attempted.
///
/// # Errors
/// Returns [`SysError::Unsupported`] on non-Unix hosts, or [`SysError::Os`]
/// when the syscall fails.
pub fn set_process_name(name: &str) -> Result<(), SysError> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        let truncated = truncate_comm(name);
        let c_name = CString::new(truncated)
            .map_err(|_| SysError::Unsupported("process name contains an interior NUL"))?;
        nix::sys::prctl::set_name(&c_name).map_err(os_error)
    }
    #[cfg(not(unix))]
    {
        let _ = name;
        Err(SysError::Unsupported("prctl(PR_SET_NAME)"))
    }
}

/// Read back the calling thread/process name (`prctl(PR_GET_NAME, ...)`).
///
/// # Errors
/// Returns [`SysError::Unsupported`] off Linux, or [`SysError::Os`] when the
/// syscall fails.
pub fn process_name() -> Result<String, SysError> {
    #[cfg(target_os = "linux")]
    {
        nix::sys::prctl::get_name()
            .map(|name| name.to_string_lossy().into_owned())
            .map_err(os_error)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(SysError::Unsupported("prctl(PR_GET_NAME)"))
    }
}

/// Enable or disable `SO_REUSEADDR` on a listening socket.
///
/// `port_allocator.probe_tcp` sets it unconditionally before binding; the
/// explicit boolean keeps the wrapper usable for both directions.
///
/// # Errors
/// Returns [`SysError::Unsupported`] on non-Unix hosts, or [`SysError::Os`]
/// when `setsockopt` fails.
#[cfg(unix)]
pub fn set_reuse_address(
    socket: &impl std::os::unix::io::AsFd,
    enabled: bool,
) -> Result<(), SysError> {
    nix::sys::socket::setsockopt(socket, nix::sys::socket::sockopt::ReuseAddr, &enabled)
        .map_err(os_error)
}

/// Non-Unix stub for [`set_reuse_address`]: always [`SysError::Unsupported`].
///
/// # Errors
/// Always returns [`SysError::Unsupported`].
#[cfg(not(unix))]
pub fn set_reuse_address<F>(socket: &F, enabled: bool) -> Result<(), SysError> {
    let _ = (socket, enabled);
    Err(SysError::Unsupported("SO_REUSEADDR"))
}

/// Whether the platform supports `SO_REUSEPORT`.
#[must_use]
pub fn reuse_port_supported() -> bool {
    cfg!(target_os = "linux")
}

/// Enable or disable `SO_REUSEPORT` on a listening socket.
///
/// `create_shared_socket` relies on it so several inference workers can share
/// one listen socket. The call is Linux-only; other platforms report
/// [`SysError::Unsupported`] instead of silently dropping the option.
///
/// # Errors
/// Returns [`SysError::Unsupported`] off Linux, or [`SysError::Os`] when
/// `setsockopt` fails.
#[cfg(target_os = "linux")]
pub fn set_reuse_port(
    socket: &impl std::os::unix::io::AsFd,
    enabled: bool,
) -> Result<(), SysError> {
    nix::sys::socket::setsockopt(socket, nix::sys::socket::sockopt::ReusePort, &enabled)
        .map_err(os_error)
}

/// Non-Linux stub for [`set_reuse_port`]: always [`SysError::Unsupported`].
///
/// # Errors
/// Always returns [`SysError::Unsupported`].
#[cfg(not(target_os = "linux"))]
pub fn set_reuse_port<F>(socket: &F, enabled: bool) -> Result<(), SysError> {
    let _ = (socket, enabled);
    Err(SysError::Unsupported("SO_REUSEPORT"))
}

#[cfg(unix)]
fn os_error(error: nix::errno::Errno) -> SysError {
    SysError::Os(error.to_string())
}

/// Send `SIGTERM` to a process group (`os.killpg(pgid, SIGTERM)`).
///
/// # Errors
/// Returns [`SysError::Unsupported`] on non-Unix hosts; `ESRCH` (the group is
/// already gone) is reported as [`SysError::Os`] so callers can ignore it.
#[cfg(unix)]
pub fn terminate_group(pgid: u32) -> Result<(), SysError> {
    nix::sys::signal::killpg(
        nix::unistd::Pid::from_raw(pgid as i32),
        nix::sys::signal::Signal::SIGTERM,
    )
    .map_err(os_error)
}

/// Send `SIGKILL` to a process group (`os.killpg(pgid, SIGKILL)`).
///
/// # Errors
/// Same contract as [`terminate_group`].
#[cfg(unix)]
pub fn kill_group(pgid: u32) -> Result<(), SysError> {
    nix::sys::signal::killpg(
        nix::unistd::Pid::from_raw(pgid as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .map_err(os_error)
}

/// Send `SIGKILL` to one process (`os.kill(pid, SIGKILL)`).
///
/// # Errors
/// Returns [`SysError::Unsupported`] on non-Unix hosts; a missing process is
/// reported as [`SysError::Os`].
#[cfg(unix)]
pub fn kill_pid(pid: u32) -> Result<(), SysError> {
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid as i32),
        nix::sys::signal::Signal::SIGKILL,
    )
    .map_err(os_error)
}

/// Whether a process group still has at least one member
/// (`os.killpg(pgid, 0)`).
#[cfg(unix)]
#[must_use]
pub fn group_exists(pgid: u32) -> bool {
    match nix::sys::signal::kill(nix::unistd::Pid::from_raw(-(pgid as i32)), None) {
        Ok(()) | Err(nix::errno::Errno::EPERM) => true,
        Err(_) => false,
    }
}

/// Non-Unix stub for [`terminate_group`]: always [`SysError::Unsupported`].
///
/// # Errors
/// Always returns [`SysError::Unsupported`].
#[cfg(not(unix))]
pub fn terminate_group(pgid: u32) -> Result<(), SysError> {
    let _ = pgid;
    Err(SysError::Unsupported("killpg"))
}

/// Non-Unix stub for [`kill_group`]: always [`SysError::Unsupported`].
///
/// # Errors
/// Always returns [`SysError::Unsupported`].
#[cfg(not(unix))]
pub fn kill_group(pgid: u32) -> Result<(), SysError> {
    let _ = pgid;
    Err(SysError::Unsupported("killpg"))
}

/// Non-Unix stub for [`kill_pid`]: always [`SysError::Unsupported`].
///
/// # Errors
/// Always returns [`SysError::Unsupported`].
#[cfg(not(unix))]
pub fn kill_pid(pid: u32) -> Result<(), SysError> {
    let _ = pid;
    Err(SysError::Unsupported("kill"))
}

/// Non-Unix stub for [`group_exists`]: always `false`.
#[cfg(not(unix))]
#[must_use]
pub fn group_exists(pgid: u32) -> bool {
    let _ = pgid;
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_title_matches_python_prefix_rules() {
        assert_eq!(
            process_title("MgmtServer", PROCESS_NAME_PREFIX),
            "MindIE-Motor::MgmtServer"
        );
        assert_eq!(process_title("MainProcess", ""), "MainProcess");
        assert_eq!(process_title("", PROCESS_NAME_PREFIX), "MindIE-Motor::");
    }

    #[test]
    fn comm_truncation_respects_utf8_boundaries() {
        assert_eq!(truncate_comm("short"), "short");
        assert_eq!(truncate_comm("abcdefghijklmno"), "abcdefghijklmno");
        assert_eq!(truncate_comm("abcdefghijklmnop"), "abcdefghijklmno");
        // 5 × 3-byte chars = 15 bytes exactly — kept.
        assert_eq!(truncate_comm("日本語日本"), "日本語日本");
        // 6 × 3 = 18 bytes: the sixth would cross the limit — dropped.
        assert_eq!(truncate_comm("日本語日本語"), "日本語日本");
        // 1 ASCII byte + 5 × 3 = 16 bytes: the last char must be dropped.
        assert_eq!(truncate_comm("a日本語日本"), "a日本語日");
    }

    #[cfg(unix)]
    #[test]
    fn getppid_returns_the_spawner() {
        let ppid = getppid().expect("unix getppid");
        assert_ne!(ppid, 0);
        assert_ne!(ppid, std::process::id());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn process_name_round_trips_through_prctl() {
        let original = process_name().expect("PR_GET_NAME");
        set_process_name("motor-sys-test").expect("PR_SET_NAME");
        assert_eq!(process_name().expect("PR_GET_NAME"), "motor-sys-test");
        set_process_name(&original).expect("restore PR_SET_NAME");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn process_name_is_truncated_to_comm_limit() {
        let original = process_name().expect("PR_GET_NAME");
        set_process_name("0123456789abcdefghij").expect("PR_SET_NAME");
        assert_eq!(process_name().expect("PR_GET_NAME"), "0123456789abcde");
        set_process_name(&original).expect("restore PR_SET_NAME");
    }

    #[cfg(unix)]
    #[test]
    fn reuse_options_are_accepted_by_a_tcp_socket() {
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        set_reuse_address(&listener, true).expect("SO_REUSEADDR");
        if reuse_port_supported() {
            set_reuse_port(&listener, true).expect("SO_REUSEPORT");
        } else {
            assert_eq!(
                set_reuse_port(&listener, true),
                Err(SysError::Unsupported("SO_REUSEPORT"))
            );
        }
    }
}

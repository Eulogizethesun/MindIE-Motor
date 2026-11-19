// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Per-worker `SO_REUSEPORT` binder (`process/inference_manager.py`).
//!
//! Sharing one inherited listen fd makes `accept()` unfair: a worker whose
//! loop is idle keeps winning. Every inference worker therefore creates its own
//! listen socket in one `SO_REUSEPORT` group. If that bind fails the worker
//! falls back to the inherited fd and logs the frozen warning; if there is no
//! inherited fd either, the worker is not started.
//!
//! The Python contract kept verbatim:
//!
//! * `SO_REUSEADDR` and `SO_REUSEPORT` are set *before* `bind()`;
//! * backlog is [`LISTEN_BACKLOG`];
//! * the fallback line is
//!   `Worker {i}: per-process SO_REUSEPORT bind failed; falling back to inherited listen fd`.

use std::io;
use std::net::TcpListener;

#[cfg(target_os = "linux")]
use super::topology::LISTEN_BACKLOG;

/// How a worker obtained its listen socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindMode {
    /// The worker bound its own socket into the `SO_REUSEPORT` group.
    PerProcess,
    /// The worker inherited the parent listen fd.
    Inherited,
}

/// A bound worker listener plus the provenance of the bind.
#[derive(Debug)]
pub struct BoundWorker {
    /// The listening socket.
    pub listener: TcpListener,
    /// Whether the worker bound it itself.
    pub mode: BindMode,
}

/// Why a worker could not obtain a listener.
#[derive(Debug)]
pub enum ReusePortError {
    /// The per-process bind failed and no inherited listener was supplied.
    NoListener {
        /// Host from the topology.
        host: String,
        /// Port from the topology.
        port: u16,
        /// Worker index.
        worker_index: u32,
        /// Underlying bind error, when there was one.
        source: Option<io::Error>,
    },
}

impl std::fmt::Display for ReusePortError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoListener {
                host,
                port,
                worker_index,
                ..
            } => write!(
                formatter,
                "Inference worker {worker_index} failed to bind SO_REUSEPORT socket on {host}:{port}"
            ),
        }
    }
}

impl std::error::Error for ReusePortError {}

/// Strip the brackets Python's `_socket_host` removes (`[::1]` -> `::1`).
#[must_use]
pub fn socket_host(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host)
}

/// Create one listener in the `SO_REUSEPORT` group.
///
/// `port == 0` asks the kernel for an ephemeral port (tests).
///
/// # Errors
/// Returns the platform or `bind()` error; callers fall back to the inherited
/// listener when one is available.
#[cfg(target_os = "linux")]
pub fn bind_reuse_port(host: &str, port: u16) -> io::Result<TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    use std::net::{SocketAddr, ToSocketAddrs};

    let bind_host = socket_host(host);
    let mut addresses = (bind_host, port).to_socket_addrs()?;
    let address: SocketAddr = addresses
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::AddrNotAvailable, format!("{host}:{port}")))?;
    let socket = Socket::new(
        Domain::for_address(address),
        Type::STREAM,
        Some(Protocol::TCP),
    )?;
    socket.set_reuse_address(true)?;
    socket.set_reuse_port(true)?;
    socket.bind(&address.into())?;
    socket.listen(i32::from(LISTEN_BACKLOG))?;
    Ok(socket.into())
}

/// `SO_REUSEPORT` is Linux-only; elsewhere the worker always falls back.
///
/// # Errors
/// Always returns [`io::ErrorKind::Unsupported`].
#[cfg(not(target_os = "linux"))]
pub fn bind_reuse_port(host: &str, port: u16) -> io::Result<TcpListener> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("SO_REUSEPORT is not available for {host}:{port}"),
    ))
}

/// Bind one worker listener with the inherited-fd fallback.
///
/// `attempt_per_process == false` models a platform where the per-process bind
/// is known to be unavailable; the fallback and its log line are identical.
///
/// # Errors
/// Returns [`ReusePortError::NoListener`] when neither strategy yields a
/// listener.
pub fn bind_worker_listener(
    host: &str,
    port: u16,
    worker_index: u32,
    inherited: Option<TcpListener>,
    attempt_per_process: bool,
    log: &mut dyn FnMut(String),
) -> Result<BoundWorker, ReusePortError> {
    let bind_error = if attempt_per_process {
        match bind_reuse_port(host, port) {
            Ok(listener) => {
                // Python resolves an ephemeral port (`0`) before spawning the
                // workers, so the log always carries the real bound address.
                let bound = listener
                    .local_addr()
                    .map_or_else(|_| format!("{host}:{port}"), |address| address.to_string());
                log(format!(
                    "Worker {worker_index}: listening on per-process SO_REUSEPORT socket {bound}"
                ));
                if let Some(inherited) = inherited {
                    drop(inherited);
                }
                return Ok(BoundWorker {
                    listener,
                    mode: BindMode::PerProcess,
                });
            }
            Err(error) => Some(error),
        }
    } else {
        None
    };
    match inherited {
        Some(listener) => {
            log(format!(
                "Worker {worker_index}: per-process SO_REUSEPORT bind failed; falling back to \
                 inherited listen fd"
            ));
            Ok(BoundWorker {
                listener,
                mode: BindMode::Inherited,
            })
        }
        None => Err(ReusePortError::NoListener {
            host: host.to_string(),
            port,
            worker_index,
            source: bind_error,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_host_strips_ipv6_brackets() {
        assert_eq!(socket_host("[::1]"), "::1");
        assert_eq!(socket_host("127.0.0.1"), "127.0.0.1");
    }
}

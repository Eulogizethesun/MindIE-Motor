// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! ZMQ log transport, ported from `motor/common/logger/log_collector.py` and
//! `zmq_handler.py` (PLAN.md p4 batch A: the collector stays in `motor-rt`).
//!
//! Contract (A6-adjacent, frozen by the p4 gate):
//!
//! * one PULL frame per log line, raw UTF-8 bytes of the already-formatted
//!   line (no msgpack, no topic prefix);
//! * HWM 10000 on both sides;
//! * the collector writes each frame to the merged file through a
//!   [`LineSink`]; invalid UTF-8 is decoded lossily, exactly like Python's
//!   `decode("utf-8", errors="replace")`;
//! * `__SHUTDOWN__` is a control frame, never written;
//! * the collector exports its bound endpoint through
//!   `MOTOR_LOG_COLLECTOR_ADDRESS`;
//! * the pusher drops lines while the collector is unreachable, retries at
//!   most once per 5s, and throttles HWM warnings to one per 60s.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use motor_log::MergedLogFile;

/// Environment variable used to discover the collector endpoint.
pub const COLLECTOR_ADDRESS_ENV: &str = "MOTOR_LOG_COLLECTOR_ADDRESS";
/// Control frame that unblocks the collector on shutdown.
pub const SHUTDOWN_SENTINEL: &[u8] = b"__SHUTDOWN__";
/// High-water mark on both PULL and PUSH sockets.
pub const SOCKET_HWM: i32 = 10_000;
/// Collector poll timeout (`self._socket.poll(timeout=500)`).
pub const POLL_TIMEOUT_MS: i64 = 500;
/// Minimum interval between pusher reconnect attempts.
pub const RECONNECT_INTERVAL: Duration = Duration::from_secs(5);
/// Minimum interval between HWM-full warnings.
pub const HWM_WARN_INTERVAL: Duration = Duration::from_secs(60);

/// Destination for merged log lines.
pub trait LineSink: Send {
    /// Append one line (no trailing newline).
    ///
    /// # Errors
    /// Propagated to the collector loop, which logs and continues.
    fn write_line(&mut self, line: &str) -> io::Result<()>;
}

/// Appends to a merged log file through `motor-log`'s `MergedLogFile`.
pub struct FileLineSink {
    file: MergedLogFile,
}

impl FileLineSink {
    /// Create a sink writing to `path`.
    #[must_use]
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            file: MergedLogFile::new(path),
        }
    }

    /// Underlying path.
    #[must_use]
    pub fn path(&self) -> &str {
        self.file.path()
    }
}

impl LineSink for FileLineSink {
    fn write_line(&mut self, line: &str) -> io::Result<()> {
        self.file.append(line)
    }
}

/// In-memory sink used by tests and embedding callers.
#[derive(Debug, Clone, Default)]
pub struct MemoryLineSink {
    lines: Arc<Mutex<Vec<String>>>,
}

impl MemoryLineSink {
    /// Empty sink.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot of the received lines.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        match self.lines.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

impl LineSink for MemoryLineSink {
    fn write_line(&mut self, line: &str) -> io::Result<()> {
        match self.lines.lock() {
            Ok(mut guard) => guard.push(line.to_string()),
            Err(poisoned) => poisoned.into_inner().push(line.to_string()),
        }
        Ok(())
    }
}

/// Collector construction failures.
#[derive(Debug)]
pub enum CollectorError {
    /// libzmq rejected an operation.
    Zmq(String),
    /// The socket could not be bound.
    Io(io::Error),
}

impl std::fmt::Display for CollectorError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Zmq(message) => write!(formatter, "zmq: {message}"),
            Self::Io(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for CollectorError {}

impl From<zmq::Error> for CollectorError {
    fn from(error: zmq::Error) -> Self {
        Self::Zmq(error.to_string())
    }
}

impl From<io::Error> for CollectorError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Default IPC endpoint: `ipc:///tmp/motor-log-<8 hex>.sock`.
#[must_use]
pub fn default_ipc_address(token: u64) -> String {
    format!("ipc:///tmp/motor-log-{:08x}.sock", token as u32)
}

fn unique_token() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    nanos ^ (u64::from(std::process::id()) << 32)
}

/// PULL collector writing merged log lines to a sink.
pub struct LogCollector {
    address: String,
    log_file: String,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    socket: Option<zmq::Socket>,
    sink: Option<Box<dyn LineSink>>,
    context: zmq::Context,
    ipc_path: Option<PathBuf>,
}

impl LogCollector {
    /// Bind the default IPC endpoint and write to `log_file`.
    ///
    /// # Errors
    /// Returns [`CollectorError`] when libzmq cannot create or bind the socket.
    pub fn bind_default(log_file: impl Into<String>) -> Result<Self, CollectorError> {
        let log_file = log_file.into();
        let address = default_ipc_address(unique_token());
        Self::bind_with_sink(
            &address,
            &log_file,
            Box::new(FileLineSink::new(log_file.clone())),
        )
    }

    /// Bind `endpoint` (use `tcp://127.0.0.1:*` in tests to get a free port).
    ///
    /// # Errors
    /// Returns [`CollectorError`] when libzmq cannot create or bind the socket.
    pub fn bind_with_sink(
        endpoint: &str,
        log_file: &str,
        sink: Box<dyn LineSink>,
    ) -> Result<Self, CollectorError> {
        let context = zmq::Context::new();
        let socket = context.socket(zmq::PULL)?;
        socket.set_rcvhwm(SOCKET_HWM)?;
        socket.set_sndhwm(SOCKET_HWM)?;
        // Python closes with `linger=0`; without it `zmq_ctx_term` can block
        // on an undelivered sentinel frame.
        socket.set_linger(0)?;
        socket.bind(endpoint)?;
        let bound = socket
            .get_last_endpoint()?
            .map_err(|bytes| CollectorError::Zmq(String::from_utf8_lossy(&bytes).into_owned()))?;
        // Python exports the endpoint from `__init__` so child processes can
        // connect before `start()`.
        std::env::set_var(COLLECTOR_ADDRESS_ENV, &bound);
        let ipc_path = bound.strip_prefix("ipc://").map(PathBuf::from);
        Ok(Self {
            address: bound,
            log_file: log_file.to_string(),
            stop: Arc::new(AtomicBool::new(false)),
            handle: None,
            socket: Some(socket),
            sink: Some(sink),
            context,
            ipc_path,
        })
    }

    /// Bound endpoint (concrete, with the resolved port).
    #[must_use]
    pub fn address(&self) -> &str {
        &self.address
    }

    /// Start the collector thread (idempotent).
    pub fn start(&mut self) {
        if self.handle.is_some() {
            return;
        }
        let Some(socket) = self.socket.take() else {
            return;
        };
        let Some(sink) = self.sink.take() else {
            return;
        };
        let stop = self.stop.clone();
        match std::thread::Builder::new()
            .name("log-collector".to_string())
            .spawn(move || run_loop(socket, sink, stop))
        {
            Ok(handle) => {
                self.handle = Some(handle);
                tracing::info!(
                    "LogCollector started on {}, writing to {}",
                    self.address,
                    self.log_file
                );
            }
            Err(error) => {
                tracing::error!("LogCollector: failed to spawn thread: {error}");
            }
        }
    }

    /// Stop the collector: set the flag, unblock the poll with a sentinel,
    /// join the thread and remove the IPC socket file.
    ///
    /// `timeout` is accepted for API parity; the loop exits on the next poll
    /// (`POLL_TIMEOUT_MS`) and the join is unconditional.
    pub fn stop(&mut self, timeout: Duration) {
        self.stop.store(true, Ordering::Release);
        if self.handle.is_some() {
            if let Ok(push) = self.context.socket(zmq::PUSH) {
                let _ = push.set_sndhwm(1);
                let _ = push.set_linger(0);
                if push.connect(&self.address).is_ok() {
                    let _ = push.send(SHUTDOWN_SENTINEL, zmq::DONTWAIT);
                }
                drop(push);
            }
        }
        if let Some(handle) = self.handle.take() {
            let _ = timeout;
            let _ = handle.join();
        }
        if let Some(path) = self.ipc_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Drop for LogCollector {
    fn drop(&mut self) {
        self.stop(Duration::from_secs(5));
    }
}

fn run_loop(socket: zmq::Socket, mut sink: Box<dyn LineSink>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Acquire) {
        let ready = match socket.poll(zmq::POLLIN, POLL_TIMEOUT_MS) {
            Ok(ready) => ready > 0,
            Err(error) => {
                if error != zmq::Error::ETERM {
                    tracing::error!("LogCollector: poll failed: {error}");
                }
                continue;
            }
        };
        if !ready {
            continue;
        }
        match socket.recv_bytes(zmq::DONTWAIT) {
            Ok(frame) => {
                if frame == SHUTDOWN_SENTINEL {
                    continue;
                }
                let line = String::from_utf8_lossy(&frame);
                if let Err(error) = sink.write_line(&line) {
                    tracing::error!("LogCollector: failed to write merged line: {error}");
                }
            }
            Err(error) => {
                if error == zmq::Error::EAGAIN {
                    continue;
                }
                tracing::error!("LogCollector: receive failed: {error}");
            }
        }
    }
}

type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// PUSH side of the log transport (`ZmqPushHandler`).
pub struct LogPusher {
    address: Option<String>,
    socket: Option<zmq::Socket>,
    connected: bool,
    warned: bool,
    last_attempt: Option<Instant>,
    hwm_drops: u64,
    last_hwm_warn: Option<Instant>,
    context: zmq::Context,
    clock: Clock,
}

impl LogPusher {
    /// Create a pusher for `address` (`None` disables sending, like a missing
    /// `MOTOR_LOG_COLLECTOR_ADDRESS`).
    #[must_use]
    pub fn new(address: Option<String>) -> Self {
        let mut pusher = Self {
            address,
            socket: None,
            connected: false,
            warned: false,
            last_attempt: None,
            hwm_drops: 0,
            last_hwm_warn: None,
            context: zmq::Context::new(),
            clock: Arc::new(Instant::now),
        };
        pusher.connect();
        pusher
    }

    /// Read the collector endpoint from the environment.
    #[must_use]
    pub fn from_env() -> Self {
        Self::new(std::env::var(COLLECTOR_ADDRESS_ENV).ok())
    }

    /// Replace the clock (tests inject a controlled one).
    #[must_use]
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// Whether the PUSH socket is connected.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.connected
    }

    /// Number of lines dropped because the send HWM was full.
    #[must_use]
    pub fn hwm_drops(&self) -> u64 {
        self.hwm_drops
    }

    /// Whether a reconnect may run at `now` (5s throttle).
    #[must_use]
    pub fn should_attempt_reconnect(&self, now: Instant) -> bool {
        if self.address.is_none() {
            return false;
        }
        match self.last_attempt {
            Some(last) => now.duration_since(last) >= RECONNECT_INTERVAL,
            None => true,
        }
    }

    fn connect(&mut self) {
        let Some(address) = self.address.as_deref() else {
            return;
        };
        match self.context.socket(zmq::PUSH) {
            Ok(socket) => {
                let configured = socket
                    .set_sndhwm(SOCKET_HWM)
                    .and_then(|()| socket.set_linger(0))
                    .and_then(|()| socket.connect(address));
                match configured {
                    Ok(()) => {
                        self.socket = Some(socket);
                        self.connected = true;
                    }
                    Err(error) => {
                        tracing::debug!("ZmqPushHandler: connect to {address} failed: {error}");
                        self.connected = false;
                    }
                }
            }
            Err(error) => {
                tracing::debug!("ZmqPushHandler: socket creation failed: {error}");
                self.connected = false;
            }
        }
    }

    fn try_reconnect(&mut self) -> bool {
        let now = (self.clock)();
        if !self.should_attempt_reconnect(now) {
            return false;
        }
        self.last_attempt = Some(now);
        self.socket = None;
        self.connected = false;
        self.connect();
        if self.connected {
            self.warned = false;
            if let Some(address) = self.address.as_deref() {
                tracing::info!("ZmqPushHandler: reconnected to collector at {address}");
            }
        }
        self.connected
    }

    fn warn_unreachable(&mut self) {
        if self.warned {
            return;
        }
        tracing::warn!(
            "ZmqPushHandler: collector unreachable at {}, log line dropped (this warning is emitted only once).",
            self.address.as_deref().unwrap_or("<unset>")
        );
        self.warned = true;
    }

    fn note_hwm_drop(&mut self) {
        self.hwm_drops += 1;
        let now = (self.clock)();
        let report = match self.last_hwm_warn {
            Some(last) => now.duration_since(last) >= HWM_WARN_INTERVAL,
            None => true,
        };
        if report {
            tracing::warn!(
                "ZmqPushHandler: HWM full, {} log lines dropped since last report (collector at {} may be overloaded).",
                self.hwm_drops,
                self.address.as_deref().unwrap_or("<unset>")
            );
            self.hwm_drops = 0;
            self.last_hwm_warn = Some(now);
        }
    }

    /// Send one already-formatted line as a single UTF-8 frame.
    pub fn emit_line(&mut self, line: &str) {
        if (!self.connected || self.socket.is_none()) && !self.try_reconnect() {
            self.warn_unreachable();
            return;
        }
        let Some(socket) = self.socket.as_ref() else {
            self.warn_unreachable();
            return;
        };
        match socket.send(line.as_bytes(), zmq::DONTWAIT) {
            Ok(()) => {}
            Err(zmq::Error::EAGAIN) => self.note_hwm_drop(),
            Err(error) => {
                tracing::debug!("ZmqPushHandler: send failed: {error}");
                self.connected = false;
                self.warn_unreachable();
                self.try_reconnect();
            }
        }
    }
}

impl Drop for LogPusher {
    fn drop(&mut self) {
        self.socket = None;
        self.connected = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_address_is_unique_ipc_path() {
        let address = default_ipc_address(0x12ab_cdef);
        assert_eq!(address, "ipc:///tmp/motor-log-12abcdef.sock");
        assert_ne!(default_ipc_address(1), default_ipc_address(2));
    }

    #[test]
    fn reconnect_is_throttled_to_five_seconds() {
        use std::sync::atomic::AtomicU64;

        let t0 = Instant::now();
        let offset = Arc::new(AtomicU64::new(0));
        let offset_for_clock = offset.clone();
        let clock: Clock =
            Arc::new(move || t0 + Duration::from_millis(offset_for_clock.load(Ordering::Relaxed)));
        let mut pusher = LogPusher::new(Some("tcp://127.0.0.1:1".to_string())).with_clock(clock);
        assert!(pusher.is_connected());
        // Force a disconnected state; the first reconnect is never throttled.
        pusher.connected = false;
        assert!(pusher.should_attempt_reconnect(t0));
        assert!(pusher.try_reconnect());
        assert!(pusher.is_connected());
        offset.store(1, Ordering::Relaxed);
        assert!(!pusher.should_attempt_reconnect(t0 + Duration::from_millis(1)));
        offset.store(5_000, Ordering::Relaxed);
        assert!(pusher.should_attempt_reconnect(t0 + Duration::from_secs(5)));
    }

    #[test]
    fn unset_address_never_connects() {
        let mut pusher = LogPusher::new(None);
        assert!(!pusher.is_connected());
        pusher.emit_line("dropped");
        assert!(!pusher.is_connected());
        assert_eq!(pusher.hwm_drops(), 0);
    }
}

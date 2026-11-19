// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Blocking libzmq transports for the scheduler control plane.
//!
//! `zmq` is a blocking API: calling `recv` on a reactor thread would stall the
//! whole runtime. Every socket therefore lives on its own OS thread and is
//! reached through channels — the "阻塞 ZMQ 独占线程 + channel 交接" rule from
//! roadmap §Phase 12.
//!
//! Socket shapes (frozen from `scheduler_server.py` / `scheduler_client.py`):
//!
//! * frontend: `ROUTER` bind, `ROUTER_MANDATORY = 1`. A send to a peer that
//!   left the routing table raises `EHOSTUNREACH` instead of dropping the
//!   response silently.
//! * client: `DEALER` connect; requests are multiplexed on one socket and
//!   responses are matched by `request_id`. A timed-out request keeps its slot
//!   for `cleanup_delay` so a late response is discarded, not double-delivered.
//! * instance push: `PUB` bind + `SUB` connect, payload `[topic, *frames]`.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use motor_protocol::{pack_send_frames, unpack_recv_payload, SchedulerResponse};

use crate::runtime::zmq_protocol::SchedulerSerializer;

/// How long the ROUTER thread blocks on the command channel before polling.
const POLL_SLICE_MS: i64 = 20;
/// Upper bound for a blocking send; a full peer queue must not pin shutdown.
const SEND_TIMEOUT_MS: i32 = 1_000;
/// DEALER polling backoff when no request deadline is pending.
const DEALER_IDLE_POLL_MS: i64 = 20;

/// One request received by the ROUTER.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundRequest {
    /// DEALER identity (`parts[0]`).
    pub client_id: Vec<u8>,
    /// Payload frames (`parts[2..]`): main frame plus zero-copy aux frames.
    pub frames: Vec<Vec<u8>>,
}

/// Error binding or reaching a ROUTER.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterError {
    /// The socket or the thread could not start.
    Bind(String),
    /// The socket thread is gone.
    Closed,
    /// `ROUTER_MANDATORY` refused the response: the peer left the routing table.
    UnknownClient(Vec<u8>),
    /// Any other send failure (including a send timeout).
    Transport(String),
}

impl std::fmt::Display for RouterError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bind(message) => write!(formatter, "bind failed: {message}"),
            Self::Closed => write!(formatter, "router is closed"),
            Self::UnknownClient(client) => {
                write!(
                    formatter,
                    "unknown client: {}",
                    String::from_utf8_lossy(client)
                )
            }
            Self::Transport(message) => write!(formatter, "send failed: {message}"),
        }
    }
}

impl std::error::Error for RouterError {}

enum RouterCommand {
    Send {
        client_id: Vec<u8>,
        frames: Vec<Vec<u8>>,
        reply: Sender<Result<(), RouterError>>,
    },
    Shutdown,
}

fn last_endpoint(socket: &zmq::Socket, fallback: &str) -> String {
    match socket.get_last_endpoint() {
        Ok(Ok(endpoint)) if !endpoint.is_empty() => endpoint,
        Ok(Err(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
        _ => fallback.to_string(),
    }
}

/// ROUTER frontend: bind, receive `(client_id, frames)`, send responses.
pub struct FrontendRouter {
    address: String,
    inbound: Receiver<InboundRequest>,
    commands: Sender<RouterCommand>,
    socket_thread: ThreadId,
    worker: Option<JoinHandle<()>>,
}

impl FrontendRouter {
    /// Bind a ROUTER socket and start its thread.
    ///
    /// # Errors
    /// Returns [`RouterError::Bind`] when the address cannot be bound.
    pub fn bind(address: &str) -> Result<Self, RouterError> {
        let (command_tx, command_rx) = mpsc::channel();
        let (inbound_tx, inbound_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(String, ThreadId), String>>();
        let requested = address.to_string();
        let worker = thread::Builder::new()
            .name("motor-scheduler-router".to_string())
            .spawn(move || router_loop(&requested, command_rx, inbound_tx, ready_tx))
            .map_err(|error| RouterError::Bind(error.to_string()))?;
        let (address, socket_thread) = ready_rx
            .recv()
            .map_err(|_| RouterError::Bind("router thread exited during bind".to_string()))?
            .map_err(RouterError::Bind)?;
        Ok(Self {
            address,
            inbound: inbound_rx,
            commands: command_tx,
            socket_thread,
            worker: Some(worker),
        })
    }

    /// Bound endpoint (`get_last_endpoint`, so a `:0` port is resolved).
    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.address
    }

    /// OS thread that owns the socket (must differ from the caller's thread).
    #[must_use]
    pub fn socket_thread_id(&self) -> ThreadId {
        self.socket_thread
    }

    /// Receive one request, waiting at most `timeout`.
    #[must_use]
    pub fn recv_timeout(&self, timeout: Duration) -> Option<InboundRequest> {
        self.inbound.recv_timeout(timeout).ok()
    }

    /// Send response frames to one client.
    ///
    /// # Errors
    /// [`RouterError::UnknownClient`] when the client left the routing table.
    pub fn send(&self, client_id: &[u8], frames: Vec<Vec<u8>>) -> Result<(), RouterError> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.commands
            .send(RouterCommand::Send {
                client_id: client_id.to_vec(),
                frames,
                reply: reply_tx,
            })
            .map_err(|_| RouterError::Closed)?;
        reply_rx.recv().map_err(|_| RouterError::Closed)?
    }

    /// Stop the socket thread and wait for it.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        let _ = self.commands.send(RouterCommand::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for FrontendRouter {
    fn drop(&mut self) {
        self.stop();
    }
}

fn router_loop(
    address: &str,
    commands: Receiver<RouterCommand>,
    inbound: Sender<InboundRequest>,
    ready: Sender<Result<(String, ThreadId), String>>,
) {
    let context = zmq::Context::new();
    let socket = match context.socket(zmq::ROUTER) {
        Ok(socket) => socket,
        Err(error) => {
            let _ = ready.send(Err(format!("ROUTER socket: {error}")));
            return;
        }
    };
    if let Err(error) = socket.set_router_mandatory(true) {
        let _ = ready.send(Err(format!("ROUTER_MANDATORY: {error}")));
        return;
    }
    if let Err(error) = socket.set_sndtimeo(SEND_TIMEOUT_MS) {
        let _ = ready.send(Err(format!("SNDTIMEO: {error}")));
        return;
    }
    if let Err(error) = socket.bind(address) {
        let _ = ready.send(Err(format!("bind {address}: {error}")));
        return;
    }
    let endpoint = last_endpoint(&socket, address);
    let _ = ready.send(Ok((endpoint, thread::current().id())));

    loop {
        let mut shutdown = false;
        loop {
            match commands.try_recv() {
                Ok(RouterCommand::Send {
                    client_id,
                    frames,
                    reply,
                }) => {
                    // `get_last_endpoint` also resolves port 0, so the caller
                    // never needs to discover the bound port separately.
                    let parts = pack_send_frames(&[client_id.clone(), Vec::new()], frames);
                    let outcome = match socket.send_multipart(parts, 0) {
                        Ok(()) => Ok(()),
                        Err(zmq::Error::EHOSTUNREACH) => Err(RouterError::UnknownClient(client_id)),
                        Err(error) => Err(RouterError::Transport(error.to_string())),
                    };
                    let _ = reply.send(outcome);
                }
                Ok(RouterCommand::Shutdown) => {
                    shutdown = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    shutdown = true;
                    break;
                }
            }
        }
        if shutdown {
            break;
        }
        match socket.poll(zmq::POLLIN, POLL_SLICE_MS) {
            Ok(0) => continue,
            Ok(_) => match socket.recv_multipart(0) {
                Ok(parts) => {
                    if parts.len() < 3 {
                        continue;
                    }
                    let request = InboundRequest {
                        client_id: parts[0].clone(),
                        frames: parts[2..].to_vec(),
                    };
                    if inbound.send(request).is_err() {
                        break;
                    }
                }
                Err(zmq::Error::ETERM) => break,
                Err(_) => continue,
            },
            Err(zmq::Error::ETERM) => break,
            Err(_) => continue,
        }
    }
}

/// Per-request timeout and late-response retention for a DEALER client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DealerConfig {
    /// How long a request waits for its response.
    pub timeout: Duration,
    /// How long a timed-out request id is remembered (defaults to `2 * timeout`).
    pub cleanup_delay: Duration,
}

impl DealerConfig {
    /// Configuration with the Python `cleanup_delay = timeout * 2`.
    #[must_use]
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            cleanup_delay: timeout * 2,
        }
    }
}

/// Result of one DEALER request.
#[derive(Debug, Clone, PartialEq)]
pub enum RequestOutcome {
    /// Response received; `frames` are the raw payload frames that produced it.
    Response {
        response: SchedulerResponse,
        frames: Vec<Vec<u8>>,
    },
    /// The deadline passed before a response arrived.
    Timeout,
    /// The socket thread is gone (shutdown or fatal transport error).
    Disconnected,
    /// The socket could not send the request.
    Transport(String),
}

enum DealerCommand {
    Request {
        request_id: String,
        frames: Vec<Vec<u8>>,
        reply: Sender<RequestOutcome>,
    },
    Shutdown,
}

struct Pending {
    deadline: Instant,
    reply: Option<Sender<RequestOutcome>>,
    timed_out_at: Option<Instant>,
}

/// DEALER client with request/response correlation and reconnect-free lifetime.
pub struct DealerClient {
    commands: Sender<DealerCommand>,
    address: String,
    socket_thread: ThreadId,
    worker: Option<JoinHandle<()>>,
}

impl DealerClient {
    /// Connect a DEALER socket and start its thread.
    ///
    /// # Errors
    /// Returns an error string when the socket or thread cannot start.
    pub fn connect(address: &str, config: DealerConfig) -> Result<Self, String> {
        let (command_tx, command_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<ThreadId, String>>();
        let requested = address.to_string();
        let thread_address = requested.clone();
        let worker = thread::Builder::new()
            .name("motor-scheduler-dealer".to_string())
            .spawn(move || dealer_loop(&thread_address, config, command_rx, ready_tx))
            .map_err(|error| error.to_string())?;
        let socket_thread = ready_rx
            .recv()
            .map_err(|_| "dealer thread exited during connect".to_string())??;
        Ok(Self {
            commands: command_tx,
            address: requested,
            socket_thread,
            worker: Some(worker),
        })
    }

    /// Connected endpoint.
    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.address
    }

    /// OS thread that owns the socket.
    #[must_use]
    pub fn socket_thread_id(&self) -> ThreadId {
        self.socket_thread
    }

    /// Send one serialized request and wait for the correlated response.
    #[must_use]
    pub fn request(&self, request_id: &str, frames: Vec<Vec<u8>>) -> RequestOutcome {
        let (reply_tx, reply_rx) = mpsc::channel();
        match self.commands.send(DealerCommand::Request {
            request_id: request_id.to_string(),
            frames,
            reply: reply_tx,
        }) {
            Ok(()) => reply_rx.recv().unwrap_or(RequestOutcome::Disconnected),
            Err(_) => RequestOutcome::Disconnected,
        }
    }

    /// Stop the socket thread and wait for it.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        let _ = self.commands.send(DealerCommand::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for DealerClient {
    fn drop(&mut self) {
        self.stop();
    }
}

fn dealer_loop(
    address: &str,
    config: DealerConfig,
    commands: Receiver<DealerCommand>,
    ready: Sender<Result<ThreadId, String>>,
) {
    let context = zmq::Context::new();
    let socket = match context.socket(zmq::DEALER) {
        Ok(socket) => socket,
        Err(error) => {
            let _ = ready.send(Err(format!("DEALER socket: {error}")));
            return;
        }
    };
    // Teardown must be bounded: a request queued for a peer that never comes up
    // would otherwise make `zmq_ctx_term` wait forever (the default linger is -1).
    if let Err(error) = socket.set_linger(0) {
        let _ = ready.send(Err(format!("LINGER: {error}")));
        return;
    }
    if let Err(error) = socket.connect(address) {
        let _ = ready.send(Err(format!("connect {address}: {error}")));
        return;
    }
    let _ = ready.send(Ok(thread::current().id()));

    let serializer = SchedulerSerializer::default();
    let mut pending: HashMap<String, Pending> = HashMap::new();
    loop {
        let mut shutdown = false;
        loop {
            match commands.try_recv() {
                Ok(DealerCommand::Request {
                    request_id,
                    frames,
                    reply,
                }) => {
                    let parts = pack_send_frames(&[Vec::new()], frames);
                    // Never block the socket thread on send: the Python reference
                    // uses a non-blocking asyncio socket. A dead peer (EAGAIN)
                    // still registers the request so its deadline produces the
                    // same `Timeout` outcome.
                    match socket.send_multipart(parts, zmq::DONTWAIT) {
                        Ok(()) | Err(zmq::Error::EAGAIN) => {
                            pending.insert(
                                request_id,
                                Pending {
                                    deadline: Instant::now() + config.timeout,
                                    reply: Some(reply),
                                    timed_out_at: None,
                                },
                            );
                        }
                        Err(error) => {
                            let outcome = if matches!(error, zmq::Error::ETERM) {
                                RequestOutcome::Disconnected
                            } else {
                                RequestOutcome::Transport(error.to_string())
                            };
                            let _ = reply.send(outcome);
                        }
                    }
                }
                Ok(DealerCommand::Shutdown) => {
                    shutdown = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    shutdown = true;
                    break;
                }
            }
        }
        if shutdown {
            break;
        }

        let now = Instant::now();
        for entry in pending.values_mut() {
            let Some(reply) = entry.reply.take() else {
                continue;
            };
            if now >= entry.deadline {
                let _ = reply.send(RequestOutcome::Timeout);
                entry.timed_out_at = Some(now);
            } else {
                entry.reply = Some(reply);
            }
        }
        pending.retain(|_, entry| {
            entry
                .timed_out_at
                .is_none_or(|timed_out_at| now.duration_since(timed_out_at) <= config.cleanup_delay)
        });

        let wait = pending
            .values()
            .filter_map(|entry| entry.reply.as_ref().map(|_| entry.deadline))
            .min()
            .map_or(DEALER_IDLE_POLL_MS, |deadline| {
                let remaining = deadline.saturating_duration_since(now);
                remaining.as_millis().clamp(1, DEALER_IDLE_POLL_MS as u128) as i64
            });
        match socket.poll(zmq::POLLIN, wait) {
            Ok(0) => continue,
            Ok(_) => match socket.recv_multipart(0) {
                Ok(parts) => {
                    if parts.len() < 2 {
                        continue;
                    }
                    let frames = unpack_recv_payload(&parts, 1);
                    let Ok(response) = serializer.deserialize_response(&frames) else {
                        continue;
                    };
                    let key = response.request_id.clone();
                    let reply = pending.get_mut(&key).and_then(|entry| entry.reply.take());
                    if let Some(reply) = reply {
                        // A timed-out request keeps its id until
                        // `cleanup_delay` passes; a late response is dropped
                        // exactly like Python.
                        let _ = reply.send(RequestOutcome::Response { response, frames });
                        pending.remove(&key);
                    }
                }
                Err(zmq::Error::ETERM) => break,
                Err(_) => continue,
            },
            Err(zmq::Error::ETERM) => break,
            Err(_) => continue,
        }
    }
}

/// PUB socket bound by the management process.
pub struct Publisher {
    address: String,
    commands: Sender<PublisherCommand>,
    socket_thread: ThreadId,
    worker: Option<JoinHandle<()>>,
}

enum PublisherCommand {
    Publish {
        topic: Vec<u8>,
        frames: Vec<Vec<u8>>,
        reply: Sender<Result<(), String>>,
    },
    Shutdown,
}

impl Publisher {
    /// Bind the PUB socket and start its thread.
    ///
    /// # Errors
    /// Returns an error string when the socket or thread cannot start.
    pub fn bind(address: &str) -> Result<Self, String> {
        let (command_tx, command_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(String, ThreadId), String>>();
        let requested = address.to_string();
        let worker = thread::Builder::new()
            .name("motor-scheduler-pub".to_string())
            .spawn(move || publisher_loop(&requested, command_rx, ready_tx))
            .map_err(|error| error.to_string())?;
        let (address, socket_thread) = ready_rx
            .recv()
            .map_err(|_| "publisher thread exited during bind".to_string())??;
        Ok(Self {
            address,
            commands: command_tx,
            socket_thread,
            worker: Some(worker),
        })
    }

    /// Bound endpoint.
    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.address
    }

    /// OS thread that owns the socket.
    #[must_use]
    pub fn socket_thread_id(&self) -> ThreadId {
        self.socket_thread
    }

    /// Publish `[topic, *frames]`. PUB drops when no subscriber is ready; the
    /// caller decides whether to retry (Python never retries a notification).
    ///
    /// # Errors
    /// Returns an error string when the socket thread is gone or the send fails.
    pub fn publish(&self, topic: &[u8], frames: Vec<Vec<u8>>) -> Result<(), String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.commands
            .send(PublisherCommand::Publish {
                topic: topic.to_vec(),
                frames,
                reply: reply_tx,
            })
            .map_err(|_| "publisher is closed".to_string())?;
        reply_rx
            .recv()
            .map_err(|_| "publisher is closed".to_string())?
    }

    /// Stop the socket thread.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        let _ = self.commands.send(PublisherCommand::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn publisher_loop(
    address: &str,
    commands: Receiver<PublisherCommand>,
    ready: Sender<Result<(String, ThreadId), String>>,
) {
    let context = zmq::Context::new();
    let socket = match context.socket(zmq::PUB) {
        Ok(socket) => socket,
        Err(error) => {
            let _ = ready.send(Err(format!("PUB socket: {error}")));
            return;
        }
    };
    if let Err(error) = socket.bind(address) {
        let _ = ready.send(Err(format!("bind {address}: {error}")));
        return;
    }
    let endpoint = last_endpoint(&socket, address);
    let _ = ready.send(Ok((endpoint, thread::current().id())));
    while let Ok(command) = commands.recv() {
        match command {
            PublisherCommand::Publish {
                topic,
                frames,
                reply,
            } => {
                let parts = pack_send_frames(&[topic], frames);
                let outcome = socket
                    .send_multipart(parts, 0)
                    .map_err(|error| error.to_string());
                let _ = reply.send(outcome);
            }
            PublisherCommand::Shutdown => break,
        }
    }
}

/// SUB socket used by workers to follow instance/circuit-breaker/agent events.
pub struct Subscriber {
    address: String,
    events: Receiver<(Vec<u8>, Vec<Vec<u8>>)>,
    commands: Sender<SubscriberCommand>,
    socket_thread: ThreadId,
    worker: Option<JoinHandle<()>>,
}

enum SubscriberCommand {
    Subscribe(Vec<u8>),
    Shutdown,
}

impl Subscriber {
    /// Connect the SUB socket, subscribe to every topic (Python `subscribe(b"")`)
    /// and start its thread.
    ///
    /// # Errors
    /// Returns an error string when the socket or thread cannot start.
    pub fn connect(address: &str) -> Result<Self, String> {
        let (command_tx, command_rx) = mpsc::channel();
        let (events_tx, events_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<ThreadId, String>>();
        let requested = address.to_string();
        let thread_address = requested.clone();
        let worker = thread::Builder::new()
            .name("motor-scheduler-sub".to_string())
            .spawn(move || subscriber_loop(&thread_address, command_rx, events_tx, ready_tx))
            .map_err(|error| error.to_string())?;
        let socket_thread = ready_rx
            .recv()
            .map_err(|_| "subscriber thread exited during connect".to_string())??;
        Ok(Self {
            address: requested,
            events: events_rx,
            commands: command_tx,
            socket_thread,
            worker: Some(worker),
        })
    }

    /// Connected endpoint.
    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.address
    }

    /// OS thread that owns the socket.
    #[must_use]
    pub fn socket_thread_id(&self) -> ThreadId {
        self.socket_thread
    }

    /// Subscribe to one more prefix.
    pub fn subscribe(&self, prefix: &[u8]) {
        let _ = self
            .commands
            .send(SubscriberCommand::Subscribe(prefix.to_vec()));
    }

    /// Receive one `[topic, *frames]` message, waiting at most `timeout`.
    #[must_use]
    pub fn recv_timeout(&self, timeout: Duration) -> Option<(Vec<u8>, Vec<Vec<u8>>)> {
        self.events.recv_timeout(timeout).ok()
    }

    /// Stop the socket thread.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        let _ = self.commands.send(SubscriberCommand::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Subscriber {
    fn drop(&mut self) {
        self.stop();
    }
}

fn subscriber_loop(
    address: &str,
    commands: Receiver<SubscriberCommand>,
    events: Sender<(Vec<u8>, Vec<Vec<u8>>)>,
    ready: Sender<Result<ThreadId, String>>,
) {
    let context = zmq::Context::new();
    let socket = match context.socket(zmq::SUB) {
        Ok(socket) => socket,
        Err(error) => {
            let _ = ready.send(Err(format!("SUB socket: {error}")));
            return;
        }
    };
    if let Err(error) = socket.set_subscribe(b"") {
        let _ = ready.send(Err(format!("SUBSCRIBE: {error}")));
        return;
    }
    if let Err(error) = socket.connect(address) {
        let _ = ready.send(Err(format!("connect {address}: {error}")));
        return;
    }
    let _ = ready.send(Ok(thread::current().id()));
    loop {
        loop {
            match commands.try_recv() {
                Ok(SubscriberCommand::Subscribe(prefix)) => {
                    let _ = socket.set_subscribe(&prefix);
                }
                Ok(SubscriberCommand::Shutdown) => return,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        match socket.poll(zmq::POLLIN, POLL_SLICE_MS) {
            Ok(0) => continue,
            Ok(_) => match socket.recv_multipart(0) {
                Ok(parts) if parts.len() >= 2 => {
                    let topic = parts[0].clone();
                    let frames = parts[1..].to_vec();
                    if events.send((topic, frames)).is_err() {
                        return;
                    }
                }
                Ok(_) => continue,
                Err(zmq::Error::ETERM) => return,
                Err(_) => continue,
            },
            Err(zmq::Error::ETERM) => return,
            Err(_) => continue,
        }
    }
}

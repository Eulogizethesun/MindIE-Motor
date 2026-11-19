// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Agent-hint KV-cache (KVC) lifecycle controller.
//!
//! Ported from `motor/coordinator/scheduler/runtime/agent_hint_lifecycle.py`
//! (frozen Python reference `bed3374c`). The controller is driven by
//! out-of-band `/agent-status` events and never sits on the inference request
//! path. The four canonical states and their transitions live in the p11
//! domain crate ([`motor_coordinator_domain::agent_session_status`]); this
//! module is the scheduler-side runtime adapter and must not redefine them.
//!
//! * `pause` starts idle timers (`tool`/`suspend` are normalized aliases);
//! * `idle_offload_s` -> engine `offload`, `idle_evict_s` -> engine `evict`
//!   (0 disables each stage);
//! * `resume` cancels idle timers and, when the session was offloaded, sends
//!   `prefetch` before the next turn; plain `running` never prefetches;
//! * `finalize` sends `evict`. A later `running` with a newer epoch reuses the
//!   same session id as a fresh context generation and clears the ledgers.
//!
//! All engine actions are best-effort, serialized through one bounded queue,
//! and gated on capacity pressure. Failures only count; they never retry in a
//! storm and never fail the status report.
//!
//! The Python implementation is asyncio-based. This port keeps the same
//! observable state machine and replaces the event loop with a deterministic
//! [`IdleTimerScheduler`] abstraction (thread-backed in production, manually
//! fired in tests) plus one dispatch thread draining a bounded channel.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use motor_config::coordinator::KvcLifecycleConfig;
use motor_coordinator_domain::agent_session_status::{
    normalize_agent_state, AgentSessionStateMachine, FINAL_STATE, PAUSE_STATE, RESUME_STATE,
    RUNNING_STATE,
};
use serde_json::{json, Map, Value};

const EDIT_OFFLOAD: &str = "offload";
const EDIT_PREFETCH: &str = "prefetch";
const EDIT_EVICT: &str = "evict";

const TARGET_SESSION: &str = "session";
const TARGET_MESSAGES: &str = "messages";
const TARGET_TOOLS: &str = "tools";

const EDIT_TYPES: [&str; 3] = [EDIT_OFFLOAD, EDIT_PREFETCH, EDIT_EVICT];
const EDIT_TARGETS: [&str; 3] = [TARGET_SESSION, TARGET_MESSAGES, TARGET_TOOLS];

/// Lifecycle state of one session's KV cache (`KvcSessionState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvcSessionState {
    /// Unrecognized state string.
    Unknown,
    /// Session has a live KV cache on an engine.
    Resident,
    /// Session is paused; idle timers are armed.
    Idle,
    /// Session's KV blocks were offloaded.
    Offloaded,
    /// Session's KV blocks were evicted.
    Evicted,
    /// Session was finalized.
    Finalized,
}

impl KvcSessionState {
    /// Frozen enum value string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Resident => "resident",
            Self::Idle => "idle",
            Self::Offloaded => "offloaded",
            Self::Evicted => "evicted",
            Self::Finalized => "finalized",
        }
    }
}

/// One `agent_hint_response.edit_results` entry.
///
/// An entry without `op_status` is skipped by [`summarize_edit_results`],
/// matching the reference's `if "op_status" not in result: continue`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditResult {
    /// Engine-reported outcome; `None` means the entry carries no status.
    pub op_status: Option<bool>,
}

impl EditResult {
    /// Entry with an explicit status.
    #[must_use]
    pub const fn new(op_status: bool) -> Self {
        Self {
            op_status: Some(op_status),
        }
    }

    /// Entry without `op_status` (ignored by the summary).
    #[must_use]
    pub const fn without_status() -> Self {
        Self { op_status: None }
    }
}

/// Why a management request body could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildError {
    /// `edit_type` is not one of offload/prefetch/evict.
    UnsupportedEditType(String),
    /// `target` is not session/messages/tools.
    UnsupportedTarget(String),
    /// `messages`/`tools` target without block coordinates.
    MissingBlockCoordinates(String),
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedEditType(edit_type) => {
                write!(formatter, "unsupported edit_type: {edit_type:?}")
            }
            Self::UnsupportedTarget(target) => write!(formatter, "unsupported target: {target:?}"),
            Self::MissingBlockCoordinates(target) => {
                write!(
                    formatter,
                    "target={target:?} requires block_start/block_end"
                )
            }
        }
    }
}

impl std::error::Error for BuildError {}

/// Build one engine `context_management` management request.
///
/// `target="session"` needs no block coordinates (the engine expands the whole
/// session); `messages`/`tools` must carry them, otherwise the engine rejects
/// the edit.
///
/// # Errors
///
/// Returns [`BuildError`] for unsupported types/targets or missing coordinates.
pub fn build_manage_request_body(
    session_id: &str,
    edit_type: &str,
    model: &str,
    target: &str,
    block_start: Option<i64>,
    block_end: Option<i64>,
) -> Result<Value, BuildError> {
    if !EDIT_TYPES.contains(&edit_type) {
        return Err(BuildError::UnsupportedEditType(edit_type.to_string()));
    }
    if !EDIT_TARGETS.contains(&target) {
        return Err(BuildError::UnsupportedTarget(target.to_string()));
    }
    let mut edit = Map::new();
    edit.insert("type".to_string(), json!(edit_type));
    edit.insert("target".to_string(), json!(target));
    if target != TARGET_SESSION {
        let (Some(start), Some(end)) = (block_start, block_end) else {
            return Err(BuildError::MissingBlockCoordinates(target.to_string()));
        };
        edit.insert("block_start".to_string(), json!(start));
        edit.insert("block_end".to_string(), json!(end));
    }
    let mut context_management = Map::new();
    context_management.insert("manage_request".to_string(), json!(true));
    context_management.insert("edits".to_string(), Value::Array(vec![Value::Object(edit)]));
    let mut agent_hint = Map::new();
    agent_hint.insert("session_id".to_string(), json!(session_id));
    agent_hint.insert(
        "context_management".to_string(),
        Value::Object(context_management),
    );
    let mut body = Map::new();
    body.insert("model".to_string(), json!(model));
    body.insert(
        "messages".to_string(),
        json!([{"role": "user", "content": ""}]),
    );
    body.insert("max_tokens".to_string(), json!(1));
    body.insert("agent_hint".to_string(), Value::Object(agent_hint));
    Ok(Value::Object(body))
}

/// Return `(succeeded, failed)` from engine edit results.
#[must_use]
pub fn summarize_edit_results(results: &[EditResult]) -> (usize, usize) {
    let mut succeeded = 0;
    let mut failed = 0;
    for result in results {
        match result.op_status {
            Some(true) => succeeded += 1,
            Some(false) => failed += 1,
            None => {}
        }
    }
    (succeeded, failed)
}

/// Callback invoked after an applied `finalize` (pin release / PUB fan-out).
pub type FinalizeRelease<'a> = dyn Fn(&str, Option<i64>) + 'a;

/// Async callback: `(session_id, edit_type) -> engine edit results`.
pub trait ManageSender: Send + Sync {
    /// Send one best-effort management edit.
    ///
    /// # Errors
    ///
    /// A transport failure; counted as `send_fail`, never retried.
    fn send_edit(&self, session_id: &str, edit_type: &str) -> Result<Vec<EditResult>, String>;
}

/// Capacity-pressure gate; `true` allows the action (mirrors the reference
/// where a `None` provider means "always act").
pub trait PressureGate: Send + Sync {
    /// Whether engine work may proceed.
    fn allow_action(&self) -> bool;
}

/// Deterministic idle-timer backend.
pub trait IdleTimerScheduler: Send + Sync {
    /// Run `job` after `delay`.
    fn schedule(&self, delay: Duration, job: Box<dyn FnOnce() + Send + 'static>);
}

/// Production backend: one detached thread per timer.
#[derive(Debug, Default, Clone, Copy)]
pub struct ThreadTimerScheduler;

impl IdleTimerScheduler for ThreadTimerScheduler {
    fn schedule(&self, delay: Duration, job: Box<dyn FnOnce() + Send + 'static>) {
        let _ = std::thread::Builder::new()
            .name("kvc-idle-timer".to_string())
            .spawn(move || {
                std::thread::sleep(delay);
                job();
            });
    }
}

/// KVC counters (`stats`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KvcCounters {
    /// Evict actions dispatched.
    pub evict_total: i64,
    /// Offload actions dispatched.
    pub offload_total: i64,
    /// Prefetch actions dispatched.
    pub prefetch_total: i64,
    /// Engine edits that returned `op_status=true`.
    pub edit_success: i64,
    /// Engine edits that returned `op_status=false`.
    pub edit_fail: i64,
    /// Management requests that failed to send.
    pub send_fail: i64,
    /// Actions skipped by the capacity gate.
    pub gate_skip: i64,
    /// Actions dropped because the queue was full.
    pub queue_full: i64,
    /// Sessions revived by a newer epoch.
    pub epoch_revive: i64,
}

impl KvcCounters {
    /// Counter keys in the reference order.
    pub const KEYS: [&'static str; 9] = [
        "evict_total",
        "offload_total",
        "prefetch_total",
        "edit_success",
        "edit_fail",
        "send_fail",
        "gate_skip",
        "queue_full",
        "epoch_revive",
    ];

    /// Read one counter by its reference key.
    #[must_use]
    pub fn get(self, key: &str) -> Option<i64> {
        match key {
            "evict_total" => Some(self.evict_total),
            "offload_total" => Some(self.offload_total),
            "prefetch_total" => Some(self.prefetch_total),
            "edit_success" => Some(self.edit_success),
            "edit_fail" => Some(self.edit_fail),
            "send_fail" => Some(self.send_fail),
            "gate_skip" => Some(self.gate_skip),
            "queue_full" => Some(self.queue_full),
            "epoch_revive" => Some(self.epoch_revive),
            _ => None,
        }
    }
}

/// Lifecycle manager configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct LifecycleConfig {
    /// Whether engine management actions are dispatched.
    pub enabled: bool,
    /// Per-session table bound.
    pub max_sessions: usize,
    /// Idle delay before `offload` (0 disables).
    pub idle_offload_s: f64,
    /// Idle delay before `evict` (0 disables).
    pub idle_evict_s: f64,
    /// Dispatch queue bound.
    pub queue_size: usize,
    /// Whether `resume` prefetches an offloaded session.
    pub prefetch_enabled: bool,
}

impl Default for LifecycleConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_sessions: 65_536,
            idle_offload_s: 0.0,
            idle_evict_s: 0.0,
            queue_size: 1024,
            prefetch_enabled: true,
        }
    }
}

impl LifecycleConfig {
    /// Apply the reference constructor's clamps.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.max_sessions = self.max_sessions.max(1);
        self.idle_offload_s = self.idle_offload_s.max(0.0);
        self.idle_evict_s = self.idle_evict_s.max(0.0);
        self.queue_size = self.queue_size.max(1);
        self
    }

    /// Build from the typed coordinator config (`KvcLifecycleConfig`).
    #[must_use]
    pub fn from_kvc_config(config: &KvcLifecycleConfig, max_sessions: usize) -> Self {
        Self {
            enabled: config.enabled,
            max_sessions,
            idle_offload_s: config.idle_offload_s,
            idle_evict_s: config.idle_evict_s,
            queue_size: usize::try_from(config.queue_size).unwrap_or(1).max(1),
            prefetch_enabled: config.prefetch_enabled,
        }
        .normalized()
    }
}

#[derive(Debug)]
struct Session {
    state: String,
    epoch: i64,
    finalized: bool,
    finalized_epoch: Option<i64>,
    offloaded: bool,
    evicted: bool,
    idle_generation: u64,
    tick: u64,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            state: KvcSessionState::Unknown.as_str().to_string(),
            epoch: 0,
            finalized: false,
            finalized_epoch: None,
            offloaded: false,
            evicted: false,
            idle_generation: 0,
            tick: 0,
        }
    }
}

#[derive(Debug, Default)]
struct Core {
    sessions: HashMap<String, Session>,
    counters: KvcCounters,
    tick: u64,
}

impl Core {
    fn session(&mut self, session_id: &str, max_sessions: usize) -> &mut Session {
        if !self.sessions.contains_key(session_id) {
            self.sessions
                .insert(session_id.to_string(), Session::default());
        }
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.tick = tick;
        }
        while self.sessions.len() > max_sessions {
            let Some(oldest) = self
                .sessions
                .iter()
                .min_by_key(|(_key, session)| session.tick)
                .map(|(key, _session)| key.clone())
            else {
                break;
            };
            self.sessions.remove(&oldest);
        }
        self.sessions
            .get_mut(session_id)
            .expect("session was inserted above")
    }

    fn found(&self, session_id: &str) -> Option<&Session> {
        self.sessions.get(session_id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Offload,
    EvictIdle,
    EvictFinalize,
    Prefetch,
}

impl Action {
    const fn edit_type(self) -> &'static str {
        match self {
            Self::Offload => EDIT_OFFLOAD,
            Self::Prefetch => EDIT_PREFETCH,
            Self::EvictIdle | Self::EvictFinalize => EDIT_EVICT,
        }
    }
}

struct DispatchItem {
    action: Action,
    session_id: String,
    epoch: i64,
    reply: Option<SyncSender<Option<Vec<EditResult>>>>,
}

type StatsListener = Arc<dyn Fn(KvcCounters) + Send + Sync>;

/// Shared runtime used by the manager, the dispatch thread and idle timers.
struct Dispatch {
    config: LifecycleConfig,
    core: Arc<Mutex<Core>>,
    sender: RwLock<Option<Arc<dyn ManageSender>>>,
    pressure: RwLock<Option<Arc<dyn PressureGate>>>,
    stats_listener: RwLock<Option<StatsListener>>,
    queue: Mutex<Option<SyncSender<DispatchItem>>>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    closed: AtomicBool,
}

impl std::fmt::Debug for Dispatch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Dispatch")
            .field("config", &self.config)
            .field("closed", &self.closed.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Dispatch {
    fn stats(&self) -> KvcCounters {
        self.core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .counters
    }

    fn publish_stats(&self) {
        let listener = self
            .stats_listener
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(listener) = listener else {
            return;
        };
        let stats = self.stats();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(stats)));
    }

    fn pressure_ok(&self) -> bool {
        let provider = self
            .pressure
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        match provider {
            None => true,
            Some(provider) => {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| provider.allow_action()))
                    .unwrap_or(true)
            }
        }
    }

    fn ensure_worker(self: &Arc<Self>) {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let alive = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|handle| !handle.is_finished());
        if queue.is_some() && alive {
            return;
        }
        let (sender, receiver) = mpsc::sync_channel::<DispatchItem>(self.config.queue_size);
        let worker_context = Arc::clone(self);
        let handle = std::thread::Builder::new()
            .name("kvc-dispatch".to_string())
            .spawn(move || {
                while let Ok(item) = receiver.recv() {
                    let result =
                        execute(&worker_context, item.action, &item.session_id, item.epoch);
                    if let Some(reply) = item.reply {
                        let _ = reply.send(result);
                    }
                }
            })
            .ok();
        *queue = Some(sender);
        *self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = handle;
    }

    fn enqueue(
        self: &Arc<Self>,
        action: Action,
        session_id: &str,
        epoch: i64,
        wait: bool,
    ) -> Option<Vec<EditResult>> {
        if self.closed.load(Ordering::Relaxed) {
            return None;
        }
        self.ensure_worker();
        let reply = wait.then(|| mpsc::sync_channel::<Option<Vec<EditResult>>>(1));
        let item = DispatchItem {
            action,
            session_id: session_id.to_string(),
            epoch,
            reply: reply.as_ref().map(|(sender, _receiver)| sender.clone()),
        };
        let send_result = {
            let queue = self
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            queue.as_ref().map(|sender| sender.try_send(item))
        };
        match send_result {
            None => None,
            Some(Ok(())) => reply.and_then(|(_sender, receiver)| {
                receiver
                    .recv_timeout(Duration::from_secs(60))
                    .ok()
                    .flatten()
            }),
            Some(Err(mpsc::TrySendError::Full(_item))) => {
                self.core
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .counters
                    .queue_full += 1;
                self.publish_stats();
                None
            }
            Some(Err(mpsc::TrySendError::Disconnected(_item))) => None,
        }
    }
}

fn execute(
    dispatch: &Arc<Dispatch>,
    action: Action,
    session_id: &str,
    epoch: i64,
) -> Option<Vec<EditResult>> {
    {
        let core = dispatch
            .core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = core.found(session_id)?;
        if session.epoch != epoch {
            return None;
        }
        let idle = session.state == PAUSE_STATE;
        match action {
            Action::Prefetch => {
                if !session.offloaded || session.state != RESUME_STATE {
                    return None;
                }
            }
            Action::Offload => {
                if !idle || session.offloaded || session.evicted || session.finalized {
                    return None;
                }
            }
            Action::EvictIdle => {
                if !idle || session.evicted || session.finalized {
                    return None;
                }
            }
            Action::EvictFinalize => {
                if !session.finalized || session.finalized_epoch != Some(epoch) || session.evicted {
                    return None;
                }
            }
        }
    }

    if !dispatch.pressure_ok() {
        dispatch
            .core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .counters
            .gate_skip += 1;
        dispatch.publish_stats();
        return None;
    }

    let edit_type = action.edit_type();
    let results = send_edit(dispatch, session_id, edit_type)?;
    {
        let mut core = dispatch
            .core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match edit_type {
            EDIT_PREFETCH => core.counters.prefetch_total += 1,
            EDIT_OFFLOAD => core.counters.offload_total += 1,
            _ => core.counters.evict_total += 1,
        }
    }
    let (succeeded, failed) = summarize_edit_results(&results);
    if failed > 0 || succeeded == 0 {
        return Some(results);
    }
    {
        let mut core = dispatch
            .core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(session) = core.sessions.get_mut(session_id) else {
            return Some(results);
        };
        if session.epoch != epoch {
            return Some(results);
        }
        match edit_type {
            EDIT_OFFLOAD => {
                session.offloaded = true;
                session.evicted = false;
                if session.state == RESUME_STATE && dispatch.config.prefetch_enabled {
                    // The session resumed while the offload was in flight; pull
                    // the blocks back before the next turn.
                    let send_result = dispatch
                        .queue
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .as_ref()
                        .map(|sender| {
                            sender.try_send(DispatchItem {
                                action: Action::Prefetch,
                                session_id: session_id.to_string(),
                                epoch,
                                reply: None,
                            })
                        });
                    if !matches!(send_result, Some(Ok(()))) {
                        core.counters.queue_full += 1;
                    }
                }
            }
            EDIT_EVICT => {
                session.evicted = true;
                session.offloaded = false;
            }
            EDIT_PREFETCH => {
                session.offloaded = false;
                session.evicted = false;
            }
            _ => {}
        }
    }
    Some(results)
}

fn send_edit(
    dispatch: &Arc<Dispatch>,
    session_id: &str,
    edit_type: &str,
) -> Option<Vec<EditResult>> {
    let sender = dispatch
        .sender
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()?;
    match sender.send_edit(session_id, edit_type) {
        Err(_error) => {
            dispatch
                .core
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .counters
                .send_fail += 1;
            dispatch.publish_stats();
            None
        }
        Ok(results) => {
            let (succeeded, failed) = summarize_edit_results(&results);
            {
                let mut core = dispatch
                    .core
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                core.counters.edit_success += i64::try_from(succeeded).unwrap_or(i64::MAX);
                core.counters.edit_fail += i64::try_from(failed).unwrap_or(i64::MAX);
            }
            Some(results)
        }
    }
}

/// Bounded per-session KVC state machine + serialized engine dispatch.
pub struct AgentHintLifecycleManager {
    config: LifecycleConfig,
    dispatch: Arc<Dispatch>,
    scheduler: Arc<dyn IdleTimerScheduler>,
}

impl AgentHintLifecycleManager {
    /// Build a manager with an explicit timer backend.
    #[must_use]
    pub fn new(config: LifecycleConfig, scheduler: Arc<dyn IdleTimerScheduler>) -> Self {
        let config = config.normalized();
        Self {
            dispatch: Arc::new(Dispatch {
                config: config.clone(),
                core: Arc::new(Mutex::new(Core::default())),
                sender: RwLock::new(None),
                pressure: RwLock::new(None),
                stats_listener: RwLock::new(None),
                queue: Mutex::new(None),
                worker: Mutex::new(None),
                closed: AtomicBool::new(false),
            }),
            config,
            scheduler,
        }
    }

    /// Build a manager with the thread-backed timer backend.
    #[must_use]
    pub fn with_thread_timers(config: LifecycleConfig) -> Self {
        Self::new(config, Arc::new(ThreadTimerScheduler))
    }

    /// Whether engine management actions are dispatched.
    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.config.enabled
    }

    /// Inject the sender lazily (the scheduler client connects after start).
    pub fn set_sender(&self, sender: Option<Arc<dyn ManageSender>>) {
        *self
            .dispatch
            .sender
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = sender;
    }

    /// Inject the capacity-pressure gate (`None` means always act).
    pub fn set_pressure_provider(&self, provider: Option<Arc<dyn PressureGate>>) {
        *self
            .dispatch
            .pressure
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = provider;
    }

    /// Publish counter snapshots (e.g. to the cross-process metrics shm).
    pub fn set_stats_listener(&self, listener: Option<StatsListener>) {
        *self
            .dispatch
            .stats_listener
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = listener.clone();
        if let Some(listener) = listener {
            let stats = self.dispatch.stats();
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(stats)));
        }
    }

    /// Snapshot of the KVC counters.
    #[must_use]
    pub fn stats(&self) -> KvcCounters {
        self.dispatch.stats()
    }

    /// Record one agent lifecycle state without dispatching engine work.
    pub fn record_state(&self, session_id: &str, state: &str) -> KvcSessionState {
        if session_id.is_empty() {
            return KvcSessionState::Unknown;
        }
        let state = normalize_agent_state(state);
        let mapped = match state {
            PAUSE_STATE => KvcSessionState::Idle,
            RESUME_STATE | RUNNING_STATE => KvcSessionState::Resident,
            FINAL_STATE => KvcSessionState::Finalized,
            _ => KvcSessionState::Unknown,
        };
        self.dispatch
            .core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .session(session_id, self.config.max_sessions)
            .state = state.to_string();
        mapped
    }

    /// Apply one out-of-band status event.
    ///
    /// Returns the engine edit results when a terminal `finalize` or resume
    /// `prefetch` action was dispatched and awaited; `None` otherwise (idle
    /// actions are timer-driven and never awaited).
    pub fn on_status(
        &self,
        session_id: &str,
        state: &str,
        epoch: i64,
        applied: bool,
        previous_state: Option<&str>,
    ) -> Option<Vec<EditResult>> {
        if !self.config.enabled || !applied || session_id.is_empty() {
            return None;
        }
        let state = normalize_agent_state(state);
        if !matches!(
            state,
            PAUSE_STATE | RESUME_STATE | RUNNING_STATE | FINAL_STATE
        ) {
            return None;
        }
        let epoch = epoch.max(0);
        let mut action: Option<Action> = None;
        let mut offloaded_without_resume = false;
        let mut revived = false;
        let mut schedule: Option<(i64, u64)> = None;
        {
            let mut core = self
                .dispatch
                .core
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let max_sessions = self.config.max_sessions;
            let session = core.session(session_id, max_sessions);
            if epoch < session.epoch {
                return None;
            }
            let previous = previous_state
                .map(normalize_agent_state)
                .unwrap_or(session.state.as_str())
                .to_string();
            if session.finalized {
                if state == FINAL_STATE {
                    return None;
                }
                if state == RUNNING_STATE && epoch > session.finalized_epoch.unwrap_or(0) {
                    revived = true;
                } else {
                    return None;
                }
            }
            let epoch_changed = epoch > session.epoch;
            session.epoch = session.epoch.max(epoch);
            session.state = state.to_string();
            if state == PAUSE_STATE {
                if previous != PAUSE_STATE || epoch_changed {
                    session.idle_generation = session.idle_generation.wrapping_add(1);
                    schedule = Some((session.epoch, session.idle_generation));
                }
            } else {
                session.idle_generation = session.idle_generation.wrapping_add(1);
                match state {
                    RESUME_STATE => {
                        session.finalized = false;
                        session.finalized_epoch = None;
                        session.evicted = false;
                        if session.offloaded && self.config.prefetch_enabled {
                            action = Some(Action::Prefetch);
                        }
                    }
                    RUNNING_STATE => {
                        session.finalized = false;
                        session.finalized_epoch = None;
                        session.evicted = false;
                        offloaded_without_resume = previous == PAUSE_STATE
                            && session.offloaded
                            && self.config.prefetch_enabled;
                    }
                    FINAL_STATE => {
                        session.finalized = true;
                        session.finalized_epoch = Some(session.epoch);
                        session.offloaded = false;
                        action = Some(Action::EvictFinalize);
                    }
                    _ => {}
                }
            }
        }
        if revived {
            self.dispatch
                .core
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .counters
                .epoch_revive += 1;
        }
        if let Some((session_epoch, generation)) = schedule {
            self.schedule_idle(session_id, session_epoch, generation);
        }
        let _ = offloaded_without_resume;
        let result = action.and_then(|action| {
            self.dispatch.enqueue(
                action,
                session_id,
                epoch_or_current(&self.dispatch, session_id, epoch),
                true,
            )
        });
        self.dispatch.publish_stats();
        result
    }

    fn schedule_idle(&self, session_id: &str, epoch: i64, generation: u64) {
        let dispatch = Arc::clone(&self.dispatch);
        let idle_offload_s = self.config.idle_offload_s;
        let idle_evict_s = self.config.idle_evict_s;
        if idle_offload_s > 0.0 {
            let dispatch = Arc::clone(&dispatch);
            let session_id = session_id.to_string();
            self.scheduler.schedule(
                duration_from_seconds(idle_offload_s),
                Box::new(move || {
                    fire_idle(&dispatch, Action::Offload, &session_id, epoch, generation);
                }),
            );
        }
        if idle_evict_s > 0.0 {
            let dispatch = Arc::clone(&dispatch);
            let session_id = session_id.to_string();
            self.scheduler.schedule(
                duration_from_seconds(idle_evict_s),
                Box::new(move || {
                    fire_idle(&dispatch, Action::EvictIdle, &session_id, epoch, generation);
                }),
            );
        }
    }

    /// Stop timers and the serial dispatch queue.
    pub fn aclose(&self) {
        self.dispatch.closed.store(true, Ordering::Relaxed);
        self.dispatch
            .core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sessions
            .clear();
        let sender = self
            .dispatch
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        drop(sender);
        let worker = self
            .dispatch
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(worker) = worker {
            let _ = worker.join();
        }
    }
}

/// The epoch stored on the session after the transition (the effective
/// version), which is what the dispatch/drain state check compares against.
fn epoch_or_current(dispatch: &Arc<Dispatch>, session_id: &str, requested: i64) -> i64 {
    dispatch
        .core
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .sessions
        .get(session_id)
        .map_or(requested, |session| session.epoch)
}

fn duration_from_seconds(seconds: f64) -> Duration {
    if seconds <= 0.0 {
        Duration::ZERO
    } else {
        Duration::from_secs_f64(seconds)
    }
}

fn fire_idle(
    dispatch: &Arc<Dispatch>,
    action: Action,
    session_id: &str,
    epoch: i64,
    generation: u64,
) {
    if dispatch.closed.load(Ordering::Relaxed) {
        return;
    }
    {
        let core = dispatch
            .core
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(session) = core.found(session_id) else {
            return;
        };
        if session.idle_generation != generation
            || session.epoch != epoch
            || session.state != PAUSE_STATE
        {
            return;
        }
    }
    let _ = dispatch.enqueue(action, session_id, epoch, false);
}

/// Single-owner agent status + KVC lifecycle for multi-worker coordinators.
///
/// `/agent-status` is served by every inference worker; workers in central mode
/// forward every event to the Obs process, which owns one state machine, one
/// timer set and one manage-dispatch queue for the whole coordinator.
pub struct CentralAgentLifecycle {
    machine: AgentSessionStateMachine,
    lifecycle: Option<AgentHintLifecycleManager>,
}

impl CentralAgentLifecycle {
    /// Build the owner; KVC is enabled only when the typed config says so.
    #[must_use]
    pub fn new(
        session_ttl_s: i64,
        max_sessions: usize,
        kvc_config: Option<&KvcLifecycleConfig>,
    ) -> Self {
        let lifecycle = kvc_config.filter(|config| config.enabled).map(|config| {
            AgentHintLifecycleManager::with_thread_timers(LifecycleConfig::from_kvc_config(
                config,
                max_sessions,
            ))
        });
        Self {
            machine: AgentSessionStateMachine::new(session_ttl_s, max_sessions),
            lifecycle,
        }
    }

    /// The KVC timer/queue owner, or `None` when KVC is disabled.
    #[must_use]
    pub fn lifecycle(&self) -> Option<&AgentHintLifecycleManager> {
        self.lifecycle.as_ref()
    }

    /// Inject the engine manage sender after the scheduler client connects.
    pub fn set_sender(&self, sender: Option<Arc<dyn ManageSender>>) {
        if let Some(lifecycle) = &self.lifecycle {
            lifecycle.set_sender(sender);
        }
    }

    /// Inject the capacity-pressure probe after the scheduler client connects.
    pub fn set_pressure_provider(&self, provider: Option<Arc<dyn PressureGate>>) {
        if let Some(lifecycle) = &self.lifecycle {
            lifecycle.set_pressure_provider(provider);
        }
    }

    /// Apply one event on the single owner; never panics for valid input.
    #[allow(clippy::too_many_arguments)]
    pub fn apply(
        &mut self,
        session_id: &str,
        state: &str,
        epoch: Option<i64>,
        reason: Option<&str>,
        tools: Vec<Value>,
        state_since_ms: Option<i64>,
        finalize_release: Option<&FinalizeRelease<'_>>,
    ) -> Value {
        self.apply_at(
            session_id,
            state,
            epoch,
            reason,
            tools,
            state_since_ms,
            finalize_release,
            monotonic_ms(),
        )
    }

    /// [`Self::apply`] with an explicit clock (deterministic tests).
    #[allow(clippy::too_many_arguments)]
    pub fn apply_at(
        &mut self,
        session_id: &str,
        state: &str,
        epoch: Option<i64>,
        reason: Option<&str>,
        tools: Vec<Value>,
        state_since_ms: Option<i64>,
        finalize_release: Option<&FinalizeRelease<'_>>,
        now_ms: i64,
    ) -> Value {
        let transition = self.machine.apply(
            session_id,
            state,
            reason,
            tools,
            state_since_ms,
            epoch,
            now_ms,
        );
        if transition.applied {
            if let Some(lifecycle) = &self.lifecycle {
                let _ = lifecycle.on_status(
                    session_id,
                    &transition.state,
                    epoch.unwrap_or(0),
                    true,
                    transition.previous_state.as_deref(),
                );
            }
            if transition.state == FINAL_STATE {
                if let Some(release) = finalize_release {
                    release(session_id, epoch);
                }
            }
        }
        json!({
            "status": "ok",
            "applied": transition.applied,
            "reason": transition.reason.as_str(),
            "state": transition.state,
            "previous_state": transition.previous_state,
        })
    }

    /// Hot-reload state-machine TTL/capacity.
    pub fn update_limits(&mut self, session_ttl_s: i64, max_sessions: usize) {
        self.machine
            .update_limits(session_ttl_s, max_sessions, monotonic_ms());
    }

    /// Return the central lifecycle record for one session.
    pub fn get(&mut self, session_id: &str) -> Option<Value> {
        self.machine
            .get(session_id, monotonic_ms())
            .map(|record| record.to_dict())
    }

    /// Return the KVC counters owned by this process (`None` when disabled).
    #[must_use]
    pub fn stats(&self) -> Option<KvcCounters> {
        self.lifecycle
            .as_ref()
            .map(AgentHintLifecycleManager::stats)
    }

    /// Stop timers and the serial dispatch queue.
    pub fn aclose(&self) {
        if let Some(lifecycle) = &self.lifecycle {
            lifecycle.aclose();
        }
    }
}

/// Milliseconds from the system monotonic clock, matching the domain machine's
/// `now_ms` argument (and therefore the reference's `time.monotonic`).
#[must_use]
pub fn monotonic_ms() -> i64 {
    nix::time::clock_gettime(nix::time::ClockId::CLOCK_MONOTONIC).map_or(0, |spec| {
        spec.tv_sec()
            .saturating_mul(1000)
            .saturating_add(spec.tv_nsec() / 1_000_000)
    })
}

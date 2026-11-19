// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! P/D dispatch session state (PLAN §p15 batch 2).
//!
//! Ports the synchronous half of `motor/coordinator/router/dispatch_session.py`:
//! the attempt state machine, release flags, per-Trigger-prompt callback state
//! and the session's monotonically increasing attempt sequence. asyncio tasks,
//! locks and HTTP-client cancellers stay in p17.

use std::collections::BTreeMap;

use motor_types::PDRole;

/// Attempt lifecycle (`AttemptState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptState {
    /// Created but not yet dispatched.
    Created,
    /// Dispatching to P/D.
    Dispatching,
    /// Active on both legs.
    Active,
    /// First byte/token became visible to the client.
    FirstVisible,
    /// Completed successfully.
    Done,
    /// Stop requested, teardown in progress.
    Stopping,
    /// Fully stopped.
    Stopped,
}

impl AttemptState {
    /// Wire name (`created`, `dispatching`, ...).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Dispatching => "dispatching",
            Self::Active => "active",
            Self::FirstVisible => "first_visible",
            Self::Done => "done",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
        }
    }

    /// Whether this state blocks any further work.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Stopping | Self::Stopped)
    }
}

/// Why an attempt was stopped (`AttemptStopReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptStopReason {
    /// The client disconnected.
    ClientDisconnect,
    /// The P/D peer failed.
    PeerFailed,
    /// A deadline expired.
    Timeout,
    /// Anything else.
    Other,
}

impl AttemptStopReason {
    /// Wire name (`client_disconnect`, `peer_failed`, ...).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClientDisconnect => "client_disconnect",
            Self::PeerFailed => "peer_failed",
            Self::Timeout => "timeout",
            Self::Other => "other",
        }
    }
}

/// Which leg's ledger tokens were released (`AttemptReleaseFlags`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AttemptReleaseFlags {
    /// Prefill tokens released.
    pub prefill_tokens: bool,
    /// Decode tokens released.
    pub decode_tokens: bool,
}

/// Scheduled resource identity required by the state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceRef {
    /// Instance id.
    pub instance_id: i64,
    /// Endpoint id.
    pub endpoint_id: i64,
    /// Endpoint IP (log label only).
    pub ip: String,
    /// Instance job name (log label only).
    pub job_name: String,
    /// Engine type.
    pub engine_type: String,
}

/// Per-prompt Trigger callback state (`TriggerPromptContext`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TriggerPromptContext {
    /// Prefill leg dispatched.
    pub prefill_dispatched: bool,
    /// Prefill leg completed.
    pub prefill_completed: bool,
    /// Completion timestamp (`time.perf_counter()` in the reference).
    pub prefill_completed_at: Option<f64>,
}

impl TriggerPromptContext {
    /// Mark the prefill leg dispatched.
    pub fn mark_dispatched(&mut self) {
        self.prefill_dispatched = true;
    }

    /// Mark the prefill leg completed and record the timestamp.
    pub fn mark_completed(&mut self, at: f64) {
        self.prefill_completed = true;
        self.prefill_completed_at = Some(at);
    }
}

/// One P/D attempt (`AttemptContext`).
#[derive(Debug, Clone)]
pub struct AttemptContext {
    /// Request id shared by every attempt of one client request.
    pub root_request_id: String,
    /// 1-based attempt sequence.
    pub attempt_seq: u32,
    /// Stable pair id (blake2b bootstrap room seed).
    pub pair_id: String,
    /// Prefill resource, when allocated.
    pub prefill_resource: Option<ResourceRef>,
    /// Decode resource, when allocated.
    pub decode_resource: Option<ResourceRef>,
    /// Lifecycle state.
    pub state: AttemptState,
    /// Release flags.
    pub release_flags: AttemptReleaseFlags,
    /// Prefill leg dispatched.
    pub prefill_dispatched: bool,
    /// Prefill leg completed.
    pub prefill_completed: bool,
    /// Prefill completion timestamp.
    pub prefill_completed_at: Option<f64>,
    /// Decode leg dispatched.
    pub decode_dispatched: bool,
    /// Decode leg completed.
    pub decode_completed: bool,
    /// Whether the Render plan has been resolved for this attempt.
    pub render_plan_resolved: bool,
    /// Whether a whole-batch Trigger generation is active.
    pub trigger_batch_active: bool,
    /// Per-prompt callback state, keyed by `prompt_index` (or `None`).
    pub trigger_prompts: BTreeMap<Option<i64>, TriggerPromptContext>,
}

impl AttemptContext {
    /// A freshly created attempt.
    #[must_use]
    pub fn new(
        root_request_id: impl Into<String>,
        attempt_seq: u32,
        pair_id: impl Into<String>,
    ) -> Self {
        Self {
            root_request_id: root_request_id.into(),
            attempt_seq,
            pair_id: pair_id.into(),
            prefill_resource: None,
            decode_resource: None,
            state: AttemptState::Created,
            release_flags: AttemptReleaseFlags::default(),
            prefill_dispatched: false,
            prefill_completed: false,
            prefill_completed_at: None,
            decode_dispatched: false,
            decode_completed: false,
            render_plan_resolved: false,
            trigger_batch_active: false,
            trigger_prompts: BTreeMap::new(),
        }
    }

    /// `AttemptContext.transition`.
    ///
    /// `Stopped` absorbs everything; `Stopping` only advances to `Stopped`;
    /// `Done` absorbs everything. Other states move freely.
    pub fn transition(&mut self, state: AttemptState) -> bool {
        match self.state {
            AttemptState::Stopped => state == AttemptState::Stopped,
            AttemptState::Stopping => {
                if state == AttemptState::Stopped {
                    self.state = state;
                    true
                } else {
                    state == AttemptState::Stopping
                }
            }
            AttemptState::Done => state == AttemptState::Done,
            _ => {
                self.state = state;
                true
            }
        }
    }

    /// `AttemptContext.stop`: request teardown unless already finished.
    pub fn stop(&mut self) {
        if !matches!(self.state, AttemptState::Done | AttemptState::Stopped) {
            self.state = AttemptState::Stopping;
        }
    }

    /// `AttemptContext.mark_dispatched`.
    pub fn mark_dispatched(&mut self, role: PDRole) {
        if role == PDRole::Prefill {
            self.prefill_dispatched = true;
        } else {
            self.decode_dispatched = true;
        }
    }

    /// `AttemptContext.mark_completed`.
    pub fn mark_completed(&mut self, role: PDRole, at: f64) {
        if role == PDRole::Prefill {
            self.prefill_completed = true;
            self.prefill_completed_at = Some(at);
        } else {
            self.decode_completed = true;
        }
    }

    /// `AttemptContext.needs_abort`: was a leg dispatched and not completed?
    #[must_use]
    pub fn needs_abort(&self, role: PDRole) -> bool {
        if role == PDRole::Prefill {
            if !self.trigger_prompts.is_empty() {
                return self
                    .trigger_prompts
                    .values()
                    .any(|prompt| prompt.prefill_dispatched && !prompt.prefill_completed);
            }
            return self.prefill_dispatched && !self.prefill_completed;
        }
        self.decode_dispatched && !self.decode_completed
    }

    /// `AttemptContext.trigger_prompt`: stable callback state per prompt.
    pub fn trigger_prompt(&mut self, prompt_index: Option<i64>) -> &mut TriggerPromptContext {
        self.trigger_prompts.entry(prompt_index).or_default()
    }

    /// `AttemptContext.reset_trigger_prompts`.
    pub fn reset_trigger_prompts(&mut self) {
        self.trigger_prompts.clear();
    }

    /// Whether the attempt can no longer accept Trigger callbacks.
    #[must_use]
    pub fn is_inactive(&self) -> bool {
        matches!(
            self.state,
            AttemptState::Stopping | AttemptState::Stopped | AttemptState::Done
        )
    }
}

/// Session owner (`PDDispatchSession`): allocates attempt sequences.
#[derive(Debug, Clone)]
pub struct PDDispatchSession {
    /// Client request id.
    pub root_request_id: String,
    attempt_seq: u32,
}

impl PDDispatchSession {
    /// New session for one client request.
    #[must_use]
    pub fn new(root_request_id: impl Into<String>) -> Self {
        Self {
            root_request_id: root_request_id.into(),
            attempt_seq: 0,
        }
    }

    /// Current attempt sequence.
    #[must_use]
    pub const fn attempt_seq(&self) -> u32 {
        self.attempt_seq
    }

    /// Next attempt sequence without allocating it.
    #[must_use]
    pub const fn next_attempt_seq(&self) -> u32 {
        self.attempt_seq + 1
    }

    /// Allocate a new attempt. `pair_id` is injected so bootstrap rooms are
    /// reproducible in fixtures.
    pub fn new_attempt(
        &mut self,
        prefill: Option<ResourceRef>,
        decode: Option<ResourceRef>,
        pair_id: impl Into<String>,
    ) -> AttemptContext {
        self.attempt_seq += 1;
        let mut attempt = AttemptContext::new(&self.root_request_id, self.attempt_seq, pair_id);
        attempt.prefill_resource = prefill;
        attempt.decode_resource = decode;
        attempt
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopped_absorbs_every_transition() {
        let mut attempt = AttemptContext::new("req", 1, "pair");
        attempt.state = AttemptState::Stopped;
        assert!(attempt.transition(AttemptState::Stopped));
        assert!(!attempt.transition(AttemptState::Active));
        assert_eq!(attempt.state, AttemptState::Stopped);
    }

    #[test]
    fn stopping_only_advances_to_stopped() {
        let mut attempt = AttemptContext::new("req", 1, "pair");
        attempt.stop();
        assert_eq!(attempt.state, AttemptState::Stopping);
        assert!(!attempt.transition(AttemptState::Done));
        assert_eq!(attempt.state, AttemptState::Stopping);
        assert!(attempt.transition(AttemptState::Stopped));
        assert_eq!(attempt.state, AttemptState::Stopped);
    }

    #[test]
    fn trigger_prompt_state_wins_over_the_batch_flags() {
        let mut attempt = AttemptContext::new("req", 1, "pair");
        attempt.prefill_dispatched = true;
        attempt.prefill_completed = true;
        attempt.trigger_prompt(Some(0)).mark_dispatched();
        assert!(attempt.needs_abort(PDRole::Prefill));
        attempt.trigger_prompt(Some(0)).mark_completed(1.5);
        assert!(!attempt.needs_abort(PDRole::Prefill));
        assert_eq!(
            attempt.trigger_prompt(Some(0)).prefill_completed_at,
            Some(1.5)
        );
    }

    #[test]
    fn session_allocates_increasing_attempts() {
        let mut session = PDDispatchSession::new("req");
        assert_eq!(session.next_attempt_seq(), 1);
        let first = session.new_attempt(None, None, "pair-1");
        assert_eq!(first.attempt_seq, 1);
        let second = session.new_attempt(None, None, "pair-2");
        assert_eq!(second.attempt_seq, 2);
        assert_eq!(second.root_request_id, "req");
        assert_eq!(session.attempt_seq(), 2);
    }
}

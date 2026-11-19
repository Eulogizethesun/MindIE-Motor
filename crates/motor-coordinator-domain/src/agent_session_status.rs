// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Out-of-band agent session state machine (`domain/agent_session_status.py`).
//!
//! Semantics (Agent Hint spec §2.2 / design 20261012-01 §2.3):
//!
//! * exactly four canonical states — `pause` / `resume` / `running` /
//!   `finalize`; `tool` and `suspend` are deprecated aliases of `pause`;
//! * transitions are out-of-order tolerant (no legal-transition table);
//! * `finalize` terminates the current epoch: repeated `finalize` is an
//!   idempotent success, other states are rejected (`terminal`) unless a
//!   `running` event carries a newer epoch (`resumed_epoch`);
//! * a missing epoch is not treated as epoch 0 for staleness checks;
//! * expiry uses the server receipt clock, and storage is bounded by lazy TTL
//!   expiry plus LRU eviction at `max_sessions`.
//!
//! The Python class locks internally; the Rust machine takes `&mut self` and
//! receives `now_ms` from the caller (the inference endpoint owns the clock),
//! which is what makes the expiry tests deterministic.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

/// Canonical lifecycle states.
pub const PAUSE_STATE: &str = "pause";
/// Explicit resume event.
pub const RESUME_STATE: &str = "resume";
/// Running state.
pub const RUNNING_STATE: &str = "running";
/// Terminal state for the current epoch.
pub const FINAL_STATE: &str = "finalize";

/// Normalize deprecated wire aliases onto canonical states.
#[must_use]
pub fn normalize_agent_state(state: &str) -> &str {
    match state {
        "tool" | "suspend" => PAUSE_STATE,
        other => other,
    }
}

/// Why a transition was applied or rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionReason {
    /// New or updated record, or an idempotent duplicate `finalize`.
    Applied,
    /// Duplicate `finalize`.
    Idempotent,
    /// State after `finalize` without a newer epoch.
    Terminal,
    /// `running` with a newer epoch after `finalize`.
    ResumedEpoch,
    /// Older epoch than the stored record.
    StaleEpoch,
    /// Session id missing / empty / not a string.
    InvalidSession,
    /// State missing / empty / not canonical.
    InvalidState,
}

impl TransitionReason {
    /// Frozen reason string returned by `POST /agent-status`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Idempotent => "idempotent",
            Self::Terminal => "terminal",
            Self::ResumedEpoch => "resumed_epoch",
            Self::StaleEpoch => "stale_epoch",
            Self::InvalidSession => "invalid_session",
            Self::InvalidState => "invalid_state",
        }
    }
}

/// Outcome of applying one out-of-band status event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSessionTransition {
    /// Whether the event changed the machine.
    pub applied: bool,
    /// Machine-readable reason.
    pub reason: TransitionReason,
    /// Session id (empty for `invalid_session`).
    pub session_id: String,
    /// Resulting (or attempted) canonical state.
    pub state: String,
    /// Previous state, when a record existed.
    pub previous_state: Option<String>,
}

impl AgentSessionTransition {
    /// JSON-friendly view for the POST response.
    #[must_use]
    pub fn to_dict(&self) -> Value {
        json!({
            "applied": self.applied,
            "reason": self.reason.as_str(),
            "session_id": self.session_id,
            "state": self.state,
            "previous_state": self.previous_state,
        })
    }
}

/// Bounded per-session lifecycle record.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentSessionRecord {
    /// Current canonical state.
    pub state: String,
    /// Last reason supplied with an applied event.
    pub reason: Option<String>,
    /// Tools awaited while paused.
    pub tools: Vec<Value>,
    /// Client-reported entry timestamp (unix ms); observability only.
    pub state_since_ms: Option<i64>,
    /// Agent-hint session epoch.
    pub epoch: i64,
    /// Epoch terminated by `finalize`, when the record is final.
    pub finalized_epoch: Option<i64>,
    /// Server receipt time of the latest applied event (unix ms).
    pub updated_at_ms: i64,
    /// Number of applied transitions.
    pub transition_count: u64,
}

impl AgentSessionRecord {
    /// JSON-friendly view served by `GET /agent-status`.
    #[must_use]
    pub fn to_dict(&self) -> Value {
        json!({
            "state": self.state,
            "reason": self.reason,
            "tools": self.tools,
            "state_since_ms": self.state_since_ms,
            "epoch": self.epoch,
            "finalized_epoch": self.finalized_epoch,
            "updated_at_ms": self.updated_at_ms,
            "transition_count": self.transition_count,
        })
    }
}

fn normalize_epoch(epoch: Option<i64>) -> i64 {
    epoch.unwrap_or(0).max(0)
}

/// Bounded LRU map of session id to lifecycle record.
#[derive(Debug)]
pub struct AgentSessionStateMachine {
    ttl_ms: i64,
    max_sessions: usize,
    records: BTreeMap<String, AgentSessionRecord>,
    /// Recency order: `(sequence, session_id)`, lowest = least recently used.
    lru: BTreeSet<(u64, String)>,
    /// Expiry order: `(updated_at_ms, session_id)`, lowest = oldest.
    expiry: BTreeSet<(i64, String)>,
    lru_seq: u64,
}

impl Default for AgentSessionStateMachine {
    fn default() -> Self {
        Self::new(3600, 65536)
    }
}

impl AgentSessionStateMachine {
    /// New machine with the frozen defaults (`ttl=3600s`, `max=65536`).
    #[must_use]
    pub fn new(session_ttl_s: i64, max_sessions: usize) -> Self {
        Self {
            ttl_ms: session_ttl_s.max(1) * 1000,
            max_sessions: max_sessions.max(1),
            records: BTreeMap::new(),
            lru: BTreeSet::new(),
            expiry: BTreeSet::new(),
            lru_seq: 0,
        }
    }

    /// Hot-reload TTL / capacity. Shrinking capacity evicts the LRU records.
    pub fn update_limits(&mut self, session_ttl_s: i64, max_sessions: usize, now_ms: i64) {
        self.ttl_ms = session_ttl_s.max(1) * 1000;
        self.max_sessions = max_sessions.max(1);
        self.expire(now_ms);
        while self.records.len() > self.max_sessions {
            self.evict_lru();
        }
    }

    /// Number of stored records (no expiry sweep, matching Python `__len__`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether the machine has no records.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Apply one out-of-band event; never panics.
    #[allow(clippy::too_many_arguments)]
    pub fn apply(
        &mut self,
        session_id: &str,
        state: &str,
        reason: Option<&str>,
        tools: Vec<Value>,
        state_since_ms: Option<i64>,
        epoch: Option<i64>,
        now_ms: i64,
    ) -> AgentSessionTransition {
        if session_id.is_empty() {
            return AgentSessionTransition {
                applied: false,
                reason: TransitionReason::InvalidSession,
                session_id: String::new(),
                state: state.to_string(),
                previous_state: None,
            };
        }
        if state.is_empty() {
            return AgentSessionTransition {
                applied: false,
                reason: TransitionReason::InvalidState,
                session_id: session_id.to_string(),
                state: String::new(),
                previous_state: None,
            };
        }
        let state = normalize_agent_state(state);
        if !matches!(
            state,
            PAUSE_STATE | RESUME_STATE | RUNNING_STATE | FINAL_STATE
        ) {
            return AgentSessionTransition {
                applied: false,
                reason: TransitionReason::InvalidState,
                session_id: session_id.to_string(),
                state: state.to_string(),
                previous_state: None,
            };
        }
        self.expire(now_ms);
        let event_epoch = normalize_epoch(epoch);
        let epoch_supplied = epoch.is_some();

        if let Some(record) = self.records.get(session_id) {
            if record.state == FINAL_STATE {
                if state == FINAL_STATE {
                    return AgentSessionTransition {
                        applied: true,
                        reason: TransitionReason::Idempotent,
                        session_id: session_id.to_string(),
                        state: FINAL_STATE.to_string(),
                        previous_state: None,
                    };
                }
                let finalized_epoch = record.finalized_epoch.unwrap_or(record.epoch);
                if state == RUNNING_STATE && event_epoch > finalized_epoch {
                    let previous_state = record.state.clone();
                    let record = self
                        .records
                        .get_mut(session_id)
                        .expect("record existed above");
                    record.state = state.to_string();
                    record.reason = reason.map(str::to_string);
                    record.tools = tools;
                    record.state_since_ms = state_since_ms;
                    record.epoch = event_epoch;
                    record.finalized_epoch = None;
                    record.updated_at_ms = now_ms;
                    record.transition_count += 1;
                    self.touch(session_id, now_ms);
                    return AgentSessionTransition {
                        applied: true,
                        reason: TransitionReason::ResumedEpoch,
                        session_id: session_id.to_string(),
                        state: state.to_string(),
                        previous_state: Some(previous_state),
                    };
                }
                return AgentSessionTransition {
                    applied: false,
                    reason: TransitionReason::Terminal,
                    session_id: session_id.to_string(),
                    state: state.to_string(),
                    previous_state: Some(FINAL_STATE.to_string()),
                };
            }
        }

        let previous_state = self
            .records
            .get(session_id)
            .map(|record| record.state.clone());
        match self.records.get_mut(session_id) {
            None => {
                let record = AgentSessionRecord {
                    state: state.to_string(),
                    reason: reason.map(str::to_string),
                    tools,
                    state_since_ms,
                    epoch: event_epoch,
                    finalized_epoch: (state == FINAL_STATE).then_some(event_epoch),
                    updated_at_ms: now_ms,
                    transition_count: 1,
                };
                self.records.insert(session_id.to_string(), record);
            }
            Some(record) => {
                if epoch_supplied && event_epoch < record.epoch {
                    return AgentSessionTransition {
                        applied: false,
                        reason: TransitionReason::StaleEpoch,
                        session_id: session_id.to_string(),
                        state: state.to_string(),
                        previous_state: Some(record.state.clone()),
                    };
                }
                record.state = state.to_string();
                record.reason = reason.map(str::to_string);
                record.tools = tools;
                record.state_since_ms = state_since_ms;
                record.epoch = record.epoch.max(event_epoch);
                if state == FINAL_STATE {
                    record.finalized_epoch = Some(event_epoch);
                }
                record.updated_at_ms = now_ms;
                record.transition_count += 1;
            }
        }
        self.touch(session_id, now_ms);
        while self.records.len() > self.max_sessions {
            self.evict_lru();
        }
        AgentSessionTransition {
            applied: true,
            reason: TransitionReason::Applied,
            session_id: session_id.to_string(),
            state: state.to_string(),
            previous_state,
        }
    }

    /// Return the current record, refreshing LRU recency; `None` when
    /// absent or expired.
    pub fn get(&mut self, session_id: &str, now_ms: i64) -> Option<AgentSessionRecord> {
        if session_id.is_empty() {
            return None;
        }
        self.expire(now_ms);
        let record = self.records.get(session_id).cloned();
        if record.is_some() {
            self.bump_recency(session_id);
        }
        record
    }

    fn bump_recency(&mut self, session_id: &str) {
        self.lru_seq += 1;
        let sequence = self.lru_seq;
        self.lru.retain(|(_, id)| id != session_id);
        self.lru.insert((sequence, session_id.to_string()));
    }

    fn touch(&mut self, session_id: &str, now_ms: i64) {
        self.expiry.retain(|(_, id)| id != session_id);
        self.expiry.insert((now_ms, session_id.to_string()));
        self.bump_recency(session_id);
    }

    fn evict_lru(&mut self) {
        if let Some((_, session_id)) = self.lru.pop_first() {
            self.records.remove(&session_id);
            self.expiry.retain(|(_, id)| id != &session_id);
        }
    }

    fn expire(&mut self, now_ms: i64) {
        let deadline = now_ms - self.ttl_ms;
        while let Some((updated_at, session_id)) = self.expiry.first().cloned() {
            if updated_at >= deadline {
                break;
            }
            self.expiry.remove(&(updated_at, session_id.clone()));
            self.records.remove(&session_id);
            self.lru.retain(|(_, id)| id != &session_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_790_000_000_000;

    fn apply(
        machine: &mut AgentSessionStateMachine,
        session: &str,
        state: &str,
    ) -> AgentSessionTransition {
        machine.apply(session, state, None, Vec::new(), None, None, T0)
    }

    #[test]
    fn new_session_creates_record() {
        let mut machine = AgentSessionStateMachine::default();
        let transition = machine.apply(
            "s-1",
            "pause",
            Some("await_tool"),
            vec![json!({"name": "write", "call_id": "c1"})],
            None,
            None,
            T0,
        );
        assert!(transition.applied);
        assert_eq!(transition.reason, TransitionReason::Applied);
        assert_eq!(transition.previous_state, None);
        let record = machine.get("s-1", T0).expect("record");
        assert_eq!(record.state, "pause");
        assert_eq!(record.reason.as_deref(), Some("await_tool"));
        assert_eq!(
            record.tools,
            vec![json!({"name": "write", "call_id": "c1"})]
        );
        assert_eq!(record.transition_count, 1);
    }

    #[test]
    fn aliases_normalize_and_unknown_states_are_rejected() {
        let mut machine = AgentSessionStateMachine::default();
        assert!(apply(&mut machine, "s-1", "tool").applied);
        assert_eq!(machine.get("s-1", T0).expect("record").state, "pause");
        assert!(apply(&mut machine, "s-1", "suspend").applied);
        let invalid = apply(&mut machine, "s-1", "waiting");
        assert!(!invalid.applied);
        assert_eq!(invalid.reason, TransitionReason::InvalidState);
    }

    #[test]
    fn finalize_is_terminal_and_idempotent() {
        let mut machine = AgentSessionStateMachine::default();
        assert!(apply(&mut machine, "s-1", "pause").applied);
        assert!(apply(&mut machine, "s-1", "finalize").applied);
        let duplicate = apply(&mut machine, "s-1", "finalize");
        assert!(duplicate.applied);
        assert_eq!(duplicate.reason, TransitionReason::Idempotent);
        assert_eq!(machine.get("s-1", T0).expect("record").transition_count, 2);
        let rejected = apply(&mut machine, "s-1", "running");
        assert!(!rejected.applied);
        assert_eq!(rejected.reason, TransitionReason::Terminal);
        assert_eq!(rejected.previous_state.as_deref(), Some("finalize"));
    }

    #[test]
    fn newer_epoch_running_revives_a_finalized_session() {
        let mut machine = AgentSessionStateMachine::default();
        assert!(
            machine
                .apply("s-1", "pause", None, Vec::new(), None, Some(0), T0)
                .applied
        );
        assert!(
            machine
                .apply("s-1", "finalize", None, Vec::new(), None, Some(0), T0)
                .applied
        );
        assert!(
            !machine
                .apply("s-1", "resume", None, Vec::new(), None, Some(1), T0)
                .applied
        );
        let revived = machine.apply("s-1", "running", None, Vec::new(), None, Some(1), T0);
        assert!(revived.applied);
        assert_eq!(revived.reason, TransitionReason::ResumedEpoch);
        let record = machine.get("s-1", T0).expect("record");
        assert_eq!(record.state, "running");
        assert_eq!(record.epoch, 1);
        assert_eq!(record.finalized_epoch, None);
    }

    #[test]
    fn stale_epoch_is_rejected_and_missing_epoch_is_not_stale() {
        let mut machine = AgentSessionStateMachine::default();
        assert!(
            machine
                .apply("s-1", "running", None, Vec::new(), None, Some(2), T0)
                .applied
        );
        let stale = machine.apply("s-1", "pause", None, Vec::new(), None, Some(1), T0);
        assert!(!stale.applied);
        assert_eq!(stale.reason, TransitionReason::StaleEpoch);
        let missing = machine.apply("s-1", "pause", None, Vec::new(), None, None, T0);
        assert!(missing.applied);
        let record = machine.get("s-1", T0).expect("record");
        assert_eq!(record.state, "pause");
        assert_eq!(record.epoch, 2);
    }

    #[test]
    fn ttl_expiry_uses_the_supplied_receipt_clock() {
        let mut machine = AgentSessionStateMachine::new(1, 16);
        assert!(apply(&mut machine, "s-old", "running").applied);
        assert!(machine.get("s-old", T0 + 999).is_some());
        assert!(machine.get("s-old", T0 + 1001).is_none());
        assert_eq!(machine.len(), 0);
    }

    #[test]
    fn lru_eviction_and_get_recency() {
        let mut machine = AgentSessionStateMachine::new(3600, 2);
        assert!(apply(&mut machine, "s-1", "running").applied);
        assert!(apply(&mut machine, "s-2", "running").applied);
        assert!(machine.get("s-1", T0).is_some());
        assert!(apply(&mut machine, "s-3", "running").applied);
        assert!(machine.get("s-1", T0).is_some());
        assert!(machine.get("s-2", T0).is_none());
        assert!(machine.get("s-3", T0).is_some());
    }

    #[test]
    fn update_limits_expires_and_shrinks() {
        let mut machine = AgentSessionStateMachine::new(3600, 10);
        assert!(apply(&mut machine, "s-1", "running").applied);
        machine.update_limits(10, 10, T0 + 100_000);
        assert!(machine.get("s-1", T0 + 100_000).is_none());
        machine.update_limits(3600, 1, T0 + 100_000);
        assert!(apply(&mut machine, "s-2", "running").applied);
        assert!(apply(&mut machine, "s-3", "running").applied);
        assert_eq!(machine.len(), 1);
    }

    #[test]
    fn invalid_inputs_and_dict_shapes() {
        let mut machine = AgentSessionStateMachine::default();
        assert!(!apply(&mut machine, "", "running").applied);
        assert_eq!(
            apply(&mut machine, "", "running").reason,
            TransitionReason::InvalidSession
        );
        assert!(!apply(&mut machine, "s-1", "").applied);
        assert_eq!(
            apply(&mut machine, "s-1", "").reason,
            TransitionReason::InvalidState
        );
        assert!(machine.is_empty());
        let transition = apply(&mut machine, "s-1", "running");
        let payload = transition.to_dict();
        assert_eq!(payload["applied"], json!(true));
        assert_eq!(payload["session_id"], json!("s-1"));
        assert_eq!(payload["previous_state"], Value::Null);
        let record = machine.get("s-1", T0).expect("record");
        let payload = record.to_dict();
        assert_eq!(payload["epoch"], json!(0));
        assert_eq!(payload["finalized_epoch"], Value::Null);
        assert_eq!(payload["transition_count"], json!(1));
    }
}

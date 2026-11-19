// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test agent_hint_states`: four-state agent session lifecycle matrix.
//!
//! Expectations are ported from the frozen Python suite
//! `tests/coordinator/domain/test_agent_session_status.py`.

use motor_coordinator_domain::agent_session_status::{
    AgentSessionStateMachine, TransitionReason, FINAL_STATE, PAUSE_STATE, RESUME_STATE,
    RUNNING_STATE,
};
use serde_json::json;

const T0: i64 = 1_790_000_000_000;

fn apply(
    machine: &mut AgentSessionStateMachine,
    session: &str,
    state: &str,
    epoch: Option<i64>,
) -> motor_coordinator_domain::agent_session_status::AgentSessionTransition {
    machine.apply(session, state, None, Vec::new(), None, epoch, T0)
}

#[test]
fn canonical_states_and_legacy_aliases() {
    for state in [PAUSE_STATE, RESUME_STATE, RUNNING_STATE, FINAL_STATE] {
        let mut machine = AgentSessionStateMachine::default();
        assert!(apply(&mut machine, "s-1", state, None).applied, "{state}");
        assert_eq!(machine.get("s-1", T0).expect("record").state, state);
    }
    for alias in ["tool", "suspend"] {
        let mut machine = AgentSessionStateMachine::default();
        assert!(apply(&mut machine, "s-1", alias, None).applied);
        assert_eq!(machine.get("s-1", T0).expect("record").state, PAUSE_STATE);
    }
    let mut machine = AgentSessionStateMachine::default();
    let invalid = apply(&mut machine, "s-1", "waiting", None);
    assert!(!invalid.applied);
    assert_eq!(invalid.reason, TransitionReason::InvalidState);
    assert!(machine.get("s-1", T0).is_none());
}

#[test]
fn out_of_order_transitions_are_accepted() {
    let mut machine = AgentSessionStateMachine::default();
    assert!(apply(&mut machine, "s-1", RUNNING_STATE, None).applied);
    assert!(apply(&mut machine, "s-1", "tool", None).applied);
    assert_eq!(machine.get("s-1", T0).expect("record").state, PAUSE_STATE);
    assert!(apply(&mut machine, "s-1", RESUME_STATE, None).applied);
    assert!(apply(&mut machine, "s-1", RUNNING_STATE, None).applied);
    let record = machine.get("s-1", T0).expect("record");
    assert_eq!(record.state, RUNNING_STATE);
    assert_eq!(record.transition_count, 4);
}

#[test]
fn finalize_is_idempotent_and_terminal() {
    let mut machine = AgentSessionStateMachine::default();
    assert!(apply(&mut machine, "s-1", PAUSE_STATE, None).applied);
    assert!(apply(&mut machine, "s-1", FINAL_STATE, None).applied);
    let duplicate = apply(&mut machine, "s-1", FINAL_STATE, None);
    assert!(duplicate.applied);
    assert_eq!(duplicate.reason, TransitionReason::Idempotent);
    let rejected = apply(&mut machine, "s-1", RUNNING_STATE, None);
    assert!(!rejected.applied);
    assert_eq!(rejected.reason, TransitionReason::Terminal);
    assert_eq!(rejected.previous_state.as_deref(), Some(FINAL_STATE));
    assert_eq!(machine.get("s-1", T0).expect("record").transition_count, 2);
}

#[test]
fn newer_epoch_running_revives_finalized_session_but_resume_does_not() {
    let mut machine = AgentSessionStateMachine::default();
    assert!(apply(&mut machine, "s-1", PAUSE_STATE, Some(0)).applied);
    assert!(apply(&mut machine, "s-1", FINAL_STATE, Some(0)).applied);
    assert!(!apply(&mut machine, "s-1", RUNNING_STATE, Some(0)).applied);
    assert!(!apply(&mut machine, "s-1", RESUME_STATE, Some(1)).applied);
    let revived = apply(&mut machine, "s-1", RUNNING_STATE, Some(1));
    assert!(revived.applied);
    assert_eq!(revived.reason, TransitionReason::ResumedEpoch);
    let record = machine.get("s-1", T0).expect("record");
    assert_eq!(record.state, RUNNING_STATE);
    assert_eq!(record.epoch, 1);
    assert_eq!(record.finalized_epoch, None);
}

#[test]
fn stale_epoch_is_ignored_and_missing_epoch_is_not_stale() {
    let mut machine = AgentSessionStateMachine::default();
    assert!(apply(&mut machine, "s-1", RUNNING_STATE, Some(2)).applied);
    let stale = apply(&mut machine, "s-1", PAUSE_STATE, Some(1));
    assert!(!stale.applied);
    assert_eq!(stale.reason, TransitionReason::StaleEpoch);
    let missing = apply(&mut machine, "s-1", PAUSE_STATE, None);
    assert!(missing.applied);
    let record = machine.get("s-1", T0).expect("record");
    assert_eq!(record.state, PAUSE_STATE);
    assert_eq!(record.epoch, 2);
}

#[test]
fn invalid_inputs_never_panic() {
    let mut machine = AgentSessionStateMachine::default();
    assert!(!apply(&mut machine, "", RUNNING_STATE, None).applied);
    assert_eq!(
        apply(&mut machine, "", RUNNING_STATE, None).reason,
        TransitionReason::InvalidSession
    );
    assert!(!apply(&mut machine, "s-1", "", None).applied);
    assert!(machine.is_empty());
}

#[test]
fn ttl_and_lru_bounds() {
    let mut machine = AgentSessionStateMachine::new(1, 2);
    assert!(apply(&mut machine, "s-old", RUNNING_STATE, None).applied);
    assert!(machine.get("s-old", T0 + 1_001).is_none());
    assert!(apply(&mut machine, "s-1", RUNNING_STATE, None).applied);
    assert!(apply(&mut machine, "s-2", RUNNING_STATE, None).applied);
    assert!(machine.get("s-1", T0).is_some());
    assert!(apply(&mut machine, "s-3", RUNNING_STATE, None).applied);
    assert!(machine.get("s-2", T0).is_none());
    assert!(machine.get("s-1", T0).is_some());
    assert!(machine.get("s-3", T0).is_some());
}

#[test]
fn record_and_transition_json_shapes() {
    let mut machine = AgentSessionStateMachine::default();
    let transition = machine.apply(
        "s-1",
        PAUSE_STATE,
        Some("await_tool"),
        vec![json!({"name": "write"})],
        Some(1_790_000_000_000),
        None,
        T0,
    );
    assert_eq!(
        transition.to_dict(),
        json!({
            "applied": true,
            "reason": "applied",
            "session_id": "s-1",
            "state": "pause",
            "previous_state": null,
        })
    );
    let record = machine.get("s-1", T0).expect("record");
    assert_eq!(
        record.to_dict(),
        json!({
            "state": "pause",
            "reason": "await_tool",
            "tools": [{"name": "write"}],
            "state_since_ms": 1_790_000_000_000_i64,
            "epoch": 0,
            "finalized_epoch": null,
            "updated_at_ms": T0,
            "transition_count": 1,
        })
    );
}

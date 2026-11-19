// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p12 batch 2 boundary: the scheduler runtime must consume the p11 domain
//! state machine, never redefine it (PLAN §p12 细节 R48-5, `p12-domain-reuse`).
//!
//! The check has two halves:
//!
//! 1. **Type identity** — the lifecycle module's observable state mapping and
//!    terminal semantics go through `motor_coordinator_domain::agent_session_status`
//!    (same constants, same transition reason strings).
//! 2. **Redefinition negative enumeration** — no runtime source file may declare
//!    its own `AgentSessionState`/`AgentSessionRecord`/`TransitionReason` or the
//!    four canonical state constants. Comments are ignored.

use std::path::PathBuf;

use motor_coordinator_domain::agent_session_status::{
    normalize_agent_state, AgentSessionStateMachine, FINAL_STATE, PAUSE_STATE, RESUME_STATE,
    RUNNING_STATE,
};
use motor_scheduler::runtime::agent_hint_lifecycle::{
    AgentHintLifecycleManager, CentralAgentLifecycle, KvcSessionState, LifecycleConfig,
    ThreadTimerScheduler,
};
use serde_json::Value;

fn runtime_sources() -> Vec<(String, String)> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![(root.join("lib.rs"), "lib.rs".to_string())];
    let runtime = root.join("runtime");
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&runtime)
        .expect("read src/runtime")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
        .collect();
    entries.sort();
    for path in entries {
        let label = path
            .strip_prefix(&root)
            .expect("runtime file is under src")
            .to_string_lossy()
            .replace('\\', "/");
        files.push((path, label));
    }
    files
        .into_iter()
        .map(|(path, label)| {
            (
                label,
                std::fs::read_to_string(&path).expect("read runtime source"),
            )
        })
        .collect()
}

fn code_lines(source: &str) -> impl Iterator<Item = &str> {
    source.lines().filter(|line| {
        let trimmed = line.trim_start();
        !(trimmed.starts_with("//") || trimmed.starts_with('*'))
    })
}

#[test]
fn lifecycle_uses_the_domain_state_machine_types() {
    // The deprecated aliases normalize through the p11 helper.
    assert_eq!(normalize_agent_state("tool"), PAUSE_STATE);
    assert_eq!(normalize_agent_state("suspend"), PAUSE_STATE);
    assert_eq!(normalize_agent_state("running"), RUNNING_STATE);
    assert_eq!(normalize_agent_state("resume"), RESUME_STATE);
    assert_eq!(normalize_agent_state("finalize"), FINAL_STATE);

    let manager = AgentHintLifecycleManager::new(
        LifecycleConfig::default(),
        std::sync::Arc::new(ThreadTimerScheduler),
    );
    // The observable mapping matches the domain's canonical strings.
    assert_eq!(manager.record_state("s", "tool"), KvcSessionState::Idle);
    assert_eq!(
        manager.record_state("s", "running"),
        KvcSessionState::Resident
    );
    assert_eq!(
        manager.record_state("s", "finalize"),
        KvcSessionState::Finalized
    );
    assert_eq!(
        manager.record_state("s", "not-a-state"),
        KvcSessionState::Unknown
    );
    manager.aclose();

    // The central owner drives the domain machine: transition reason strings
    // are the domain's frozen values.
    let mut central = CentralAgentLifecycle::new(3600, 8, None);
    let applied = central.apply_at("s", "pause", Some(0), None, Vec::new(), None, None, 10);
    assert_eq!(applied["reason"], Value::String("applied".to_string()));
    assert_eq!(applied["state"], Value::String(PAUSE_STATE.to_string()));
    let repeated = central.apply_at("s", "finalize", Some(0), None, Vec::new(), None, None, 20);
    assert_eq!(repeated["state"], Value::String(FINAL_STATE.to_string()));
    let idempotent = central.apply_at("s", "finalize", Some(0), None, Vec::new(), None, None, 30);
    assert_eq!(
        idempotent["reason"],
        Value::String("idempotent".to_string()),
        "the domain's idempotent-finalize reason is preserved"
    );
    let stale = central.apply_at("s", "running", Some(0), None, Vec::new(), None, None, 40);
    assert_eq!(stale["reason"], Value::String("terminal".to_string()));
    let epoch = central.apply_at("t", "pause", Some(5), None, Vec::new(), None, None, 50);
    assert!(epoch["applied"].as_bool().unwrap());
    let stale_epoch = central.apply_at("t", "pause", Some(3), None, Vec::new(), None, None, 60);
    assert_eq!(
        stale_epoch["reason"],
        Value::String("stale_epoch".to_string())
    );
    central.aclose();

    // The domain machine remains the single owner of the type.
    let mut machine = AgentSessionStateMachine::new(3600, 8);
    let transition = machine.apply("d", RUNNING_STATE, None, Vec::new(), None, None, 70);
    assert!(transition.applied);
}

#[test]
fn runtime_sources_do_not_redefine_the_domain_state_machine() {
    let forbidden = [
        "enum AgentSessionState",
        "struct AgentSessionRecord",
        "enum TransitionReason",
        "const PAUSE_STATE:",
        "const RESUME_STATE:",
        "const RUNNING_STATE:",
        "const FINAL_STATE:",
        "fn normalize_agent_state",
    ];
    let sources = runtime_sources();
    assert!(sources.len() >= 8, "the runtime module tree is scanned");
    for (label, source) in &sources {
        for (index, line) in code_lines(source).enumerate() {
            for needle in forbidden {
                assert!(
                    !line.contains(needle),
                    "{label}:{} redefines the p11 domain type: {line}",
                    index + 1
                );
            }
        }
    }
    let lifecycle = sources
        .iter()
        .find(|(label, _source)| label == "runtime/agent_hint_lifecycle.rs")
        .map(|(_label, source)| source.as_str())
        .expect("lifecycle module is part of the runtime tree");
    assert!(
        lifecycle.contains("motor_coordinator_domain::agent_session_status"),
        "the lifecycle module must import the domain state machine"
    );
    let domain_imports = sources
        .iter()
        .filter(|(_label, source)| {
            source.contains("motor_coordinator_domain::agent_session_status")
        })
        .count();
    assert_eq!(
        domain_imports, 1,
        "exactly one runtime module owns the domain boundary"
    );
}

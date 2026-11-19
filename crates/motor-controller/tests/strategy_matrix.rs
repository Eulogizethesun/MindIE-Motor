// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p10 acceptance: the strategy table matches the frozen Python reference.
//!
//! Expectations come from `fixtures/p10/strategy_matrix.json`, generated from
//! `strategy/strategy.py` at the `python-reference` tag by
//! `scripts/gen_p10_strategy_matrix.py`; this test never re-derives them.

use std::path::PathBuf;

use motor_config::controller::FaultToleranceConfig;
use motor_controller::fault_types::FaultLevel;
use motor_controller::policy::{
    engine_fast_recovery_applicable, select_strategy, strategy_for_level, StrategyKind,
    StrategyLifecycle, StrategySelection,
};
use motor_types::resources::{Instance, NodeManagerInfo};
use serde_json::Value;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p10/strategy_matrix.json")
}

fn load_fixture() -> Value {
    let raw = std::fs::read_to_string(fixture_path()).expect("read p10 strategy matrix");
    serde_json::from_str(&raw).expect("parse p10 strategy matrix")
}

fn instance_for(role: &str, node_manager_count: usize) -> Instance {
    Instance {
        job_name: "job-1".to_string(),
        model_name: "model".to_string(),
        engine_type: None,
        dispatch_capabilities: Vec::new(),
        ft_capability: Default::default(),
        id: 1,
        role: role.to_string(),
        status: Default::default(),
        parallel_config: None,
        enable_multi_endpoints: true,
        node_managers: (0..node_manager_count)
            .map(|index| NodeManagerInfo {
                pod_ip: format!("10.0.0.{index}"),
                port: "1026".to_string(),
                device_num: 1,
            })
            .collect(),
        endpoints: Default::default(),
        gathered_workload: Default::default(),
    }
}

fn config_for(flags: &Value) -> FaultToleranceConfig {
    FaultToleranceConfig {
        enable_scale_p2d: flags["enable_scale_p2d"].as_bool().unwrap_or(false),
        enable_token_reinference: flags["enable_token_reinference"].as_bool().unwrap_or(false),
        enable_engine_relaunch: flags["enable_engine_relaunch"].as_bool().unwrap_or(false),
        ..FaultToleranceConfig::default()
    }
}

#[test]
fn strategy_matrix_matches_frozen_python_reference() {
    let fixture = load_fixture();
    let cases = fixture["cases"].as_array().expect("cases array");
    assert!(!cases.is_empty(), "fixture must contain cases");
    let mut mismatches = Vec::new();
    let mut mismatch_count = 0usize;
    for case in cases {
        let level = FaultLevel::from_value(case["level"].as_i64().expect("level"))
            .expect("fault level in range");
        let fault_code = case["fault_code"].as_i64().expect("fault code");
        let hardware_type = case["hardware_type"].as_str().unwrap_or_default();
        let config = config_for(&case["flags"]);
        let role = case["role"].as_str();
        let node_managers = case["node_managers"].as_u64().unwrap_or(0) as usize;
        let instance = role.map(|role| instance_for(role, node_managers));
        let input = StrategySelection {
            fault_level: level,
            fault_code,
            instance: instance.as_ref(),
            hardware_type,
            config: &config,
        };
        let actual = strategy_for_level(level, &input);
        let expected = case["strategy"].as_str().and_then(StrategyKind::parse);
        if actual != expected {
            mismatch_count += 1;
            if mismatches.len() < 10 {
                mismatches.push(format!(
                    "level={} code=0x{fault_code:X} role={role:?} nm={node_managers} hw={hardware_type:?} flags={} expected={expected:?} actual={actual:?}",
                    level.value(),
                    case["flags"],
                ));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "strategy table mismatches ({mismatch_count} total, first {}):\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
    assert_eq!(
        fixture["reference"]["tag"].as_str(),
        Some("python-reference")
    );
}

#[test]
fn select_strategy_uses_the_input_level() {
    let config = FaultToleranceConfig::default();
    let instance = instance_for("decode", 1);
    let input = StrategySelection {
        fault_level: FaultLevel::L4,
        fault_code: 0,
        instance: Some(&instance),
        hardware_type: "800I_A3",
        config: &config,
    };
    assert_eq!(select_strategy(&input), Some(StrategyKind::ScaleP2D));
    let input = StrategySelection {
        fault_level: FaultLevel::L1,
        ..input
    };
    assert_eq!(select_strategy(&input), None);
}

#[test]
fn strategy_kind_names_round_trip() {
    let kinds = [
        StrategyKind::ScaleP2D,
        StrategyKind::TokenReinference,
        StrategyKind::EngineRelaunch,
        StrategyKind::EngineFastRecovery,
        StrategyKind::DpScaleDown,
        StrategyKind::InstanceReconfiguration,
        StrategyKind::NmSuicide,
    ];
    for kind in kinds {
        assert_eq!(StrategyKind::parse(kind.as_str()), Some(kind));
    }
    assert_eq!(StrategyKind::parse("NoSuchStrategy"), None);
}

#[test]
fn union_l6_nm_suicide_requires_multi_pod_and_a2_isolation_code() {
    let config = FaultToleranceConfig::default();
    let single = instance_for("union", 1);
    let multi = instance_for("union", 2);
    let linkdown = 0x8107_8603;

    fn selection<'a>(
        instance: &'a Instance,
        code: i64,
        config: &'a FaultToleranceConfig,
    ) -> StrategySelection<'a> {
        StrategySelection {
            fault_level: FaultLevel::L6,
            fault_code: code,
            instance: Some(instance),
            hardware_type: "800I_A2",
            config,
        }
    }

    let single_selection = selection(&single, linkdown, &config);
    let multi_selection = selection(&multi, linkdown, &config);
    assert_eq!(strategy_for_level(FaultLevel::L6, &single_selection), None);
    assert_eq!(
        strategy_for_level(FaultLevel::L6, &multi_selection),
        Some(StrategyKind::NmSuicide)
    );
    let multi_non_isolation = selection(&multi, 0, &config);
    assert_eq!(
        strategy_for_level(FaultLevel::L6, &multi_non_isolation),
        None
    );
}

#[test]
fn engine_fast_recovery_hook_is_never_applicable() {
    assert!(!engine_fast_recovery_applicable());
}

#[test]
fn strategy_lifecycle_flags_are_independent() {
    let lifecycle = StrategyLifecycle::new("TokenReinferenceStrategy");
    assert_eq!(lifecycle.name(), "TokenReinferenceStrategy");
    assert!(!lifecycle.is_failed());
    assert!(!lifecycle.is_finished());
    lifecycle.mark_failed();
    assert!(lifecycle.is_failed());
    assert!(!lifecycle.is_finished());
    lifecycle.mark_finished();
    assert!(lifecycle.is_finished());
    assert!(!lifecycle.stop_requested());
    lifecycle.request_stop();
    assert!(lifecycle.stop_requested());
}

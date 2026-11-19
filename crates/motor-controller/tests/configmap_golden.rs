// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p9 acceptance: ConfigMap parsing matches the frozen Python reference.
//!
//! Expectations come from `fixtures/p9/configmap_golden.json`, generated from
//! `configmap_parser.py` at the `python-reference` tag by
//! `scripts/gen_p9_configmap_golden.py`; this test never re-derives them.

use std::collections::BTreeMap;
use std::path::PathBuf;

use motor_controller::fault::{
    is_configmap_valid, process_device_info, process_manually_separate_npu, process_switch_info,
    FaultInfo,
};
use serde_json::{json, Value};

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p9/configmap_golden.json")
}

fn load_fixture() -> Value {
    let raw = std::fs::read_to_string(fixture_path()).expect("read p9 configmap golden");
    serde_json::from_str(&raw).expect("parse p9 configmap golden")
}

fn normalize(fault: &FaultInfo) -> Value {
    json!({
        "fault_category": fault.fault_category,
        "fault_level": fault.fault_level.value(),
        "fault_code": fault.fault_code,
        "fault_type": fault.fault_type,
        "npu_name": fault.npu_name,
        "origin_fault_level": fault.origin_fault_level,
    })
}

fn sorted(mut values: Vec<Value>) -> Vec<Value> {
    values.sort_by_key(|value| {
        (
            value["fault_code"].as_i64().unwrap_or_default(),
            value["fault_level"].as_i64().unwrap_or_default(),
            value["npu_name"].as_str().unwrap_or_default().to_string(),
        )
    });
    values
}

fn validity_input(value: &Value) -> BTreeMap<String, String> {
    value
        .as_object()
        .map(|object| {
            object
                .iter()
                .map(|(key, item)| {
                    let text = match item {
                        Value::String(text) => text.clone(),
                        Value::Null => String::new(),
                        _ => "present".to_string(),
                    };
                    (key.clone(), text)
                })
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn configmap_golden_parsing_matches_the_python_reference() {
    let fixture = load_fixture();
    assert_eq!(fixture["phase"], "p9");
    let commit = fixture["python_reference_commit"]
        .as_str()
        .expect("python reference commit");
    assert_eq!(
        commit.len(),
        40,
        "python-reference commit must be a full sha"
    );
    assert!(!fixture["source_sha256"]
        .as_object()
        .expect("source hashes")
        .is_empty());

    let cases = fixture["cases"].as_array().expect("cases array");
    assert_eq!(
        cases.len(),
        fixture["case_count"].as_u64().expect("case_count") as usize
    );
    assert!(
        cases.len() >= 30,
        "p9 golden must cover both key generations"
    );

    for case in cases {
        let name = case["name"].as_str().expect("case name");
        let kind = case["kind"].as_str().expect("case kind");
        let expected = &case["expected"];
        match kind {
            "device" => {
                let input = case["input"].as_str().expect("device input");
                let actual: Vec<Value> = process_device_info(input).iter().map(normalize).collect();
                assert_eq!(
                    actual,
                    expected["faults"]
                        .as_array()
                        .expect("device faults")
                        .clone(),
                    "device case {name}"
                );
            }
            "switch" => {
                let input = case["input"].as_str().expect("switch input");
                let actual = sorted(process_switch_info(input).iter().map(normalize).collect());
                let wanted = sorted(
                    expected["faults"]
                        .as_array()
                        .expect("switch faults")
                        .clone(),
                );
                assert_eq!(actual, wanted, "switch case {name}");
            }
            "manually" => {
                let input = case["input"].as_str().expect("manual input");
                let actual: Vec<i64> = process_manually_separate_npu(input);
                let wanted: Vec<i64> = expected["ranks"]
                    .as_array()
                    .expect("ranks")
                    .iter()
                    .map(|value| value.as_i64().expect("rank"))
                    .collect();
                assert_eq!(actual, wanted, "manually case {name}");
            }
            "validity" => {
                let data = validity_input(&case["input"]);
                assert_eq!(
                    is_configmap_valid(&data),
                    expected["valid"].as_bool().expect("valid flag"),
                    "validity case {name}"
                );
            }
            other => panic!("unknown p9 golden case kind {other}"),
        }
    }
}

#[test]
fn new_device_key_generation_wins_over_the_old_one() {
    let raw = serde_json::json!({
        "DeviceInfo": {
            "DeviceList": {
                "huawei.com/npu-Fault": [{
                    "fault_type": "CardUnhealthy",
                    "npu_name": "npu-0",
                    "fault_level": "SeparateNPU",
                    "fault_code": "0xB001"
                }],
                "huawei.com/Ascend910-Fault": [{
                    "fault_type": "CardNetworkUnhealthy",
                    "npu_name": "Ascend910-1",
                    "fault_level": "RestartRequest",
                    "fault_code": "0xA001"
                }]
            }
        }
    });
    let faults = process_device_info(&raw.to_string());
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].npu_name, "npu-0");
    assert_eq!(faults[0].fault_code, 0xB001);
}

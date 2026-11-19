// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test metric_types`: enums / constants / Metric serialization frozen
//! against the Python reference golden (generated on the linux-gate venv).

use motor_types::{
    Metric, MetricType, CLEAR_INSTANCE_TIMEOUT, DEFAULT_ACTIVE_HEARTBEAT_TIMEOUT,
    DEFAULT_ZERO_COPY_THRESHOLD, HEARTBEAT_TIMEOUT, MOTOR_ENDPOINT_STATE_HELP,
    MOTOR_ENDPOINT_STATE_METRIC, ZERO_COPY_REF_KEY,
};
use serde_json::Value;

fn golden() -> Value {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/p2/golden.json");
    let raw = std::fs::read_to_string(path).expect("read p2 golden.json");
    serde_json::from_str(&raw).expect("parse p2_golden.json")
}

#[test]
fn metric_type_members_match_python() {
    let golden = golden();
    let expected = golden["enums"]["MetricType"]
        .as_object()
        .expect("MetricType map");
    for (name, value) in expected {
        let member = MetricType::from_string(name).unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(member.as_str(), value.as_str().expect("string value"));
    }
}

#[test]
fn frozen_constants_match_python() {
    let golden = golden();
    let constants = golden["constants"].as_object().expect("constants map");
    assert_eq!(
        constants["CLEAR_INSTANCE_TIMEOUT"].as_u64(),
        Some(CLEAR_INSTANCE_TIMEOUT)
    );
    assert_eq!(
        constants["DEFAULT_ACTIVE_HEARTBEAT_TIMEOUT"].as_u64(),
        Some(DEFAULT_ACTIVE_HEARTBEAT_TIMEOUT)
    );
    assert_eq!(
        constants["HEARTBEAT_TIMEOUT"].as_u64(),
        Some(HEARTBEAT_TIMEOUT)
    );
    assert_eq!(
        constants["DEFAULT_ZERO_COPY_THRESHOLD"].as_u64(),
        Some(DEFAULT_ZERO_COPY_THRESHOLD as u64)
    );
    assert_eq!(
        constants["ZERO_COPY_REF_KEY"].as_str(),
        Some(ZERO_COPY_REF_KEY)
    );
    assert_eq!(
        constants["MOTOR_ENDPOINT_STATE_METRIC"].as_str(),
        Some(MOTOR_ENDPOINT_STATE_METRIC)
    );
    assert_eq!(
        constants["MOTOR_ENDPOINT_STATE_HELP"].as_str(),
        Some(MOTOR_ENDPOINT_STATE_HELP)
    );
}

#[test]
fn metric_serializes_on_the_wire() {
    let golden = golden();
    let sample = &golden["metric"]["sample"];
    let metric = Metric {
        name: sample["name"].as_str().expect("name").to_string(),
        help: sample["help"].as_str().expect("help").to_string(),
        metric_type: MetricType::Gauge,
        label: sample["label"]
            .as_array()
            .expect("label")
            .iter()
            .map(|item| item.as_str().expect("label item").to_string())
            .collect(),
        value: sample["value"]
            .as_array()
            .expect("value")
            .iter()
            .map(|item| item.as_f64().expect("value item"))
            .collect(),
    };
    let encoded = serde_json::to_value(&metric).expect("serialize metric");
    assert_eq!(encoded, *sample);
    assert_eq!(metric.copy_metric(), metric);
}

#[test]
fn metric_defaults_match_dataclass() {
    let metric = Metric::default();
    assert_eq!(metric.metric_type, MetricType::None);
    assert!(metric.label.is_empty() && metric.value.is_empty());
    assert_eq!(
        serde_json::to_string(&metric.metric_type).unwrap(),
        "\"\"",
        "MetricType.NONE serializes to the empty string"
    );
}

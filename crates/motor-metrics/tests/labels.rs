// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Metric family / label / bucket-boundary equality with the Python reference.
//!
//! `fixtures/p16/prometheus_text.json` carries the scenario corpus; the label
//! view is derived from both the Rust output and the frozen reference text
//! with the same parser, then compared.

mod support;

use motor_metrics::kvstore::filter_kvstore_metrics;
use motor_metrics::MetricsResponse;

#[test]
fn labels_and_bucket_boundaries_match_the_reference() {
    let fixture = support::load_fixture("prometheus_text.json");
    let mut checked = 0usize;
    for scenario in &fixture.scenarios {
        if let Some(kvstore) = scenario.kvstore.as_ref() {
            let rendered = filter_kvstore_metrics(&kvstore.raw, &kvstore.backend);
            assert_eq!(
                support::family_views(&rendered),
                support::family_views(&scenario.expected_text),
                "scenario {} labels diverged",
                scenario.name
            );
            checked += 1;
            continue;
        }
        if scenario.expected_json.is_some() {
            continue;
        }
        let MetricsResponse::Text(actual) = support::run_scenario(scenario) else {
            panic!("scenario {} expected Prometheus text", scenario.name);
        };
        assert_eq!(
            support::family_views(&actual),
            support::family_views(&scenario.expected_text),
            "scenario {} labels diverged",
            scenario.name
        );
        checked += 1;
    }
    assert!(
        checked >= 5,
        "the gate requires at least five scenarios, found {checked}"
    );
}

// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Shared fixture plumbing for the p16 golden tests.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use motor_config::coordinator::{CoordinatorDeployConfig, PrometheusMetricsConfig};
use motor_metrics::collects::{EndpointCollect, InstanceCollect};
use motor_metrics::{Collects, MetricsCollector, MetricsResponse};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
pub struct Fixture {
    pub commit: String,
    pub scenarios: Vec<Scenario>,
}

#[derive(Debug, Deserialize)]
pub struct Scenario {
    pub name: String,
    #[serde(default)]
    pub cycles: Vec<Cycle>,
    #[serde(default)]
    pub view: Option<View>,
    #[serde(default)]
    pub kvstore: Option<KvStore>,
    #[serde(default)]
    pub expected_text: String,
    #[serde(default)]
    pub expected_json: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub struct Cycle {
    pub now: f64,
    pub collects: BTreeMap<String, InstanceSpec>,
}

#[derive(Debug, Deserialize)]
pub struct InstanceSpec {
    pub role: String,
    #[serde(default)]
    pub job_name: String,
    #[serde(default)]
    pub model_name: String,
    #[serde(default)]
    pub engine_type: String,
    pub endpoints: BTreeMap<String, EndpointSpec>,
}

#[derive(Debug, Deserialize)]
pub struct EndpointSpec {
    pub metrics_str: String,
    #[serde(default)]
    pub pod_ip: String,
}

#[derive(Debug, Deserialize)]
pub struct View {
    pub metrics_type: String,
    #[serde(default)]
    pub role: Option<String>,
    pub format: String,
}

#[derive(Debug, Deserialize)]
pub struct KvStore {
    pub raw: String,
    pub backend: String,
}

/// Load the fixture from the repository root.
#[must_use]
pub fn load_fixture(name: &str) -> Fixture {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/p16")
        .join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

/// Run one scenario and return the rendered Prometheus text / JSON.
pub fn run_scenario(scenario: &Scenario) -> MetricsResponse {
    let now_cell = Arc::new(Mutex::new(0.0f64));
    let clock = {
        let cell = Arc::clone(&now_cell);
        Arc::new(move || *cell.lock().expect("clock")) as Arc<dyn Fn() -> f64 + Send + Sync>
    };
    let mut collector = MetricsCollector::new(
        PrometheusMetricsConfig::default(),
        CoordinatorDeployConfig::default(),
    );
    collector.set_clock(clock);
    let view = scenario.view.as_ref().expect("scenario view");
    let mut rendered = None;
    for cycle in &scenario.cycles {
        let collects = build_collects(cycle);
        collector
            .apply_collect_cycle(collects, cycle.now)
            .expect("collect cycle");
        *now_cell.lock().expect("clock") = cycle.now;
        rendered = Some(
            collector
                .get_metrics(&view.metrics_type, view.role.as_deref(), &view.format)
                .expect("render"),
        );
    }
    rendered.expect("scenario cycle")
}

fn build_collects(cycle: &Cycle) -> Collects {
    let mut collects = Collects::new();
    for (ins_id, instance) in &cycle.collects {
        let mut endpoints = BTreeMap::new();
        for (ep_id, endpoint) in &instance.endpoints {
            endpoints.insert(
                ep_id.parse::<i64>().expect("endpoint id"),
                EndpointCollect {
                    metrics_str: Some(endpoint.metrics_str.clone()),
                    pod_ip: endpoint.pod_ip.clone(),
                    metrics: Vec::new(),
                },
            );
        }
        collects.insert(
            ins_id.parse::<i64>().expect("instance id"),
            InstanceCollect {
                role: instance.role.clone(),
                job_name: instance.job_name.clone(),
                model_name: instance.model_name.clone(),
                engine_type: instance.engine_type.clone(),
                endpoints,
            },
        );
    }
    collects
}

/// Normalize Prometheus text: families sorted by name/help, sample lines sorted.
#[must_use]
pub fn normalize_prometheus(text: &str) -> String {
    let mut families: Vec<(String, String, String, Vec<String>)> = Vec::new();
    let mut current: Option<(String, String, String, Vec<String>)> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("# HELP ") {
            if let Some(family) = current.take() {
                families.push(family);
            }
            let (name, help) = rest.split_once(' ').unwrap_or((rest, ""));
            current = Some((
                name.to_string(),
                help.to_string(),
                String::new(),
                Vec::new(),
            ));
            continue;
        }
        if let Some(rest) = line.strip_prefix("# TYPE ") {
            if let Some((_, _, metric_type, _)) = current.as_mut() {
                let (_, kind) = rest.split_once(' ').unwrap_or((rest, ""));
                *metric_type = kind.to_string();
            }
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        if let Some((_, _, _, samples)) = current.as_mut() {
            samples.push(line.to_string());
        }
    }
    if let Some(family) = current.take() {
        families.push(family);
    }
    families.sort();
    for (_, _, _, samples) in &mut families {
        samples.sort();
    }
    families
        .into_iter()
        .map(|(name, help, metric_type, samples)| {
            let mut block = vec![
                format!("# HELP {name} {help}"),
                format!("# TYPE {name} {metric_type}"),
            ];
            block.extend(samples);
            block.join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// First differing line between two normalized texts (test diagnostics).
#[must_use]
pub fn first_diff(expected: &str, actual: &str) -> String {
    let expected_lines: Vec<&str> = expected.lines().collect();
    let actual_lines: Vec<&str> = actual.lines().collect();
    for (index, (left, right)) in expected_lines.iter().zip(actual_lines.iter()).enumerate() {
        if left != right {
            return format!(
                "line {}:
  expected: {left}
  actual:   {right}",
                index + 1
            );
        }
    }
    format!(
        "line counts differ: expected {} actual {}",
        expected_lines.len(),
        actual_lines.len()
    )
}

/// One family's label/bucket view for the `labels` golden.
#[derive(Debug, PartialEq, Eq)]
pub struct FamilyView {
    pub metric_type: String,
    pub help: String,
    pub labels: BTreeSet<String>,
    pub buckets: BTreeSet<String>,
}

/// Parse Prometheus text into the family/label/bucket view.
#[must_use]
pub fn family_views(text: &str) -> BTreeMap<String, FamilyView> {
    let mut views: BTreeMap<String, FamilyView> = BTreeMap::new();
    let mut current = String::new();
    let mut current_type = String::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("# HELP ") {
            let (name, help) = rest.split_once(' ').unwrap_or((rest, ""));
            current = name.to_string();
            current_type.clear();
            views.entry(current.clone()).or_insert_with(|| FamilyView {
                metric_type: String::new(),
                help: help.to_string(),
                labels: BTreeSet::new(),
                buckets: BTreeSet::new(),
            });
            continue;
        }
        if let Some(rest) = line.strip_prefix("# TYPE ") {
            let (_, kind) = rest.split_once(' ').unwrap_or((rest, ""));
            current_type = kind.to_string();
            if let Some(view) = views.get_mut(&current) {
                view.metric_type = current_type.clone();
            }
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        let Some(view) = views.get_mut(&current) else {
            continue;
        };
        let label = line.rsplit_once(' ').map_or(line, |(label, _)| label);
        view.labels.insert(label.to_string());
        if let Some(start) = line.find("le=\"") {
            let rest = &line[start + 4..];
            if let Some(end) = rest.find('"') {
                view.buckets.insert(rest[..end].to_string());
            }
        }
    }
    for (name, view) in &mut views {
        if view.help.is_empty() {
            view.help = name.clone();
        }
    }
    views
}

// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Motor-specific computed metrics (`metric_computer.py`).
//!
//! Two injection points mirror the Python collector:
//!
//! * `pre_aggregation` — DP-level metrics injected into each endpoint's metric
//!   list so they flow through the normal aggregation pipeline;
//! * `post_aggregation` — service-level metrics appended after engine-metric
//!   aggregation.
//!
//! The collector feeds [`MotorMetricComputer::update_planner`] on the
//! collection path; the full view and the role view only render the planner's
//! cached output.

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use motor_config::coordinator::{
    CapacityPlanningConfig, CoordinatorDeployConfig, PrometheusMetricsConfig,
};
use motor_types::{Metric, MetricType, PDRole};
use regex::Regex;

use crate::collects::{Collects, InstanceCollect};
use crate::planner::{CapacityPlanner, PlannerConfig, PlannerSnapshot, RoleSnapshot};

/// Declarative definition of a single Motor-computed metric.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputedMetricDef {
    /// Prometheus metric name.
    pub name: &'static str,
    /// HELP text.
    pub help: &'static str,
    /// `pre_aggregation` or `post_aggregation`.
    pub phase: ComputePhase,
    /// `counter_rate`, `worker_count` or `pd_ratio`.
    pub compute_type: ComputeType,
    /// Counters the definition reads.
    pub source_counters: &'static [&'static str],
    /// e.g. `["decode"]`, or empty for all roles.
    pub role_filter: &'static [&'static str],
}

/// Injection phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComputePhase {
    /// Before engine-metric aggregation.
    PreAggregation,
    /// After engine-metric aggregation.
    PostAggregation,
}

/// Computation strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComputeType {
    /// Counter delta → per-second gauge.
    CounterRate,
    /// Active / inactive worker counts.
    WorkerCount,
    /// `active_prefill / max(active_decode, 1)`.
    PdRatio,
}

/// Built-in registry of Motor computed metrics (`_MOTOR_COMPUTED_METRICS`).
pub static MOTOR_COMPUTED_METRICS: &[ComputedMetricDef] = &[
    ComputedMetricDef {
        name: "motor:prompt_tokens_per_second",
        help: "Prompt tokens per second computed from vllm:prompt_tokens_total counter deltas",
        phase: ComputePhase::PreAggregation,
        compute_type: ComputeType::CounterRate,
        source_counters: &["vllm:prompt_tokens_total"],
        role_filter: &[],
    },
    ComputedMetricDef {
        name: "motor:generation_tokens_per_second",
        help: "Generation tokens per second computed from vllm:generation_tokens_total counter deltas",
        phase: ComputePhase::PreAggregation,
        compute_type: ComputeType::CounterRate,
        source_counters: &["vllm:generation_tokens_total"],
        role_filter: &[],
    },
    ComputedMetricDef {
        name: "motor:request_rate",
        help: "Request completion rate (requests/s) computed from vllm:request_success_total counter deltas",
        phase: ComputePhase::PreAggregation,
        compute_type: ComputeType::CounterRate,
        source_counters: &["vllm:request_success_total"],
        role_filter: &[],
    },
    ComputedMetricDef {
        name: "motor:active_prefill_workers",
        help: "Number of active prefill instances",
        phase: ComputePhase::PostAggregation,
        compute_type: ComputeType::WorkerCount,
        source_counters: &[],
        role_filter: &["prefill"],
    },
    ComputedMetricDef {
        name: "motor:active_decode_workers",
        help: "Number of active decode instances",
        phase: ComputePhase::PostAggregation,
        compute_type: ComputeType::WorkerCount,
        source_counters: &[],
        role_filter: &["decode"],
    },
    ComputedMetricDef {
        name: "motor:inactive_prefill_workers",
        help: "Number of inactive prefill instances",
        phase: ComputePhase::PostAggregation,
        compute_type: ComputeType::WorkerCount,
        source_counters: &[],
        role_filter: &["prefill"],
    },
    ComputedMetricDef {
        name: "motor:inactive_decode_workers",
        help: "Number of inactive decode instances",
        phase: ComputePhase::PostAggregation,
        compute_type: ComputeType::WorkerCount,
        source_counters: &[],
        role_filter: &["decode"],
    },
    ComputedMetricDef {
        name: "motor:pd_ratio_current",
        help: "Current PD ratio: active_prefill_workers / max(active_decode_workers, 1)",
        phase: ComputePhase::PostAggregation,
        compute_type: ComputeType::PdRatio,
        source_counters: &[],
        role_filter: &[],
    },
    ComputedMetricDef {
        name: "motor:pd_ratio_suggested",
        help: "Suggested PD ratio derived from the CapacityPlanner's pd_ratio_required_raw, \
               EMA-smoothed and clamped; equals the current ratio while capacity is uncalibrated \
               or demand-free; advisory signal for an external controller",
        phase: ComputePhase::PostAggregation,
        compute_type: ComputeType::PdRatio,
        source_counters: &[],
        role_filter: &[],
    },
];

/// Planner `compute()` key → (metric name, HELP text).
static PLANNER_GAUGE_METRICS: &[(&str, &str, &str)] = &[
    (
        "prefill_utilization",
        "motor:prefill_utilization",
        "Prefill utilization: demand_tps / (active_instances * capacity_tps)",
    ),
    (
        "decode_utilization",
        "motor:decode_utilization",
        "Decode utilization: demand_tps / (active_instances * capacity_tps)",
    ),
    (
        "prefill_replicas_required",
        "motor:prefill_replicas_required",
        "Prefill replicas required by the demand/capacity model (0 when uncalibrated)",
    ),
    (
        "decode_replicas_required",
        "motor:decode_replicas_required",
        "Decode replicas required: max of throughput and KV constraints",
    ),
    (
        "prefill_capacity_tps",
        "motor:prefill_capacity_tps",
        "Estimated per-instance prefill capacity in prompt tokens/s",
    ),
    (
        "decode_capacity_tps",
        "motor:decode_capacity_tps",
        "Estimated per-instance decode capacity in generation tokens/s",
    ),
    (
        "prefill_demand_tps",
        "motor:prefill_demand_tps",
        "Prefill demand in prompt tokens/s: EMA(arrival rate) x EMA(mean length)",
    ),
    (
        "decode_demand_tps",
        "motor:decode_demand_tps",
        "Decode demand in generation tokens/s: EMA(arrival rate) x EMA(mean length)",
    ),
    (
        "kv_demand_tokens",
        "motor:kv_demand_tokens",
        "KV cache demand in tokens: arrival_rate x W_kv x (mean input + output length)",
    ),
];

const CAPACITY_CALIBRATED_METRIC: (&str, &str) = (
    "motor:capacity_calibrated",
    "Whether the role capacity estimate is calibrated (1) or not (0)",
);

/// Cumulative counters that must stay monotonic across engine restarts.
pub static CUMULATIVE_COUNTERS: &[&str] = &[
    "vllm:prompt_tokens_total",
    "vllm:generation_tokens_total",
    "vllm:new_tokens_total",
    "vllm:request_success_total",
    "vllm:num_preemptions_total",
    "vllm:prefix_cache_queries_total",
    "vllm:prefix_cache_hits_total",
    "vllm:gpu_prefix_cache_queries_total",
    "vllm:gpu_prefix_cache_hits_total",
];

#[derive(Debug, Clone)]
struct DpState {
    baseline: f64,
    last_effective: f64,
    last_raw: f64,
    last_ts: f64,
    last_ins_id: i64,
}

/// Centralised computation of Motor-specific metrics.
#[derive(Debug, Default)]
pub struct MotorMetricComputer {
    /// Key: `(job_name, dp_rank, series_label)`.
    dp_state: HashMap<(String, i64, String), DpState>,
    pd_ratio_smoothed: Option<f64>,
    planner: Option<CapacityPlanner>,
    planner_config: Option<PlannerConfig>,
    last_planner_ts: Option<f64>,
    planner_output: BTreeMap<String, f64>,
    kv_info_missing_warned: bool,
}

impl MotorMetricComputer {
    /// Create a computer with empty state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// DP-level metrics: correct cumulative counters and inject TPS gauges.
    pub fn compute_pre_aggregation(&mut self, collects: &mut Collects, now: f64) {
        let rate_defs = rate_defs_by_source();
        for (ins_id, instance) in collects.iter_mut() {
            if instance.job_name.is_empty() {
                continue;
            }
            let job_name = instance.job_name.clone();
            for (ep_id, endpoint) in instance.endpoints.iter_mut() {
                let mut injected: Vec<Metric> = Vec::new();
                for metric in endpoint.metrics.iter_mut() {
                    if !CUMULATIVE_COUNTERS.contains(&metric.name.as_str()) {
                        continue;
                    }
                    let mut tps_total = 0.0;
                    for index in 0..metric.label.len() {
                        let series = metric.label[index].clone();
                        let raw_counter = metric.value.get(index).copied().unwrap_or(0.0);
                        let (effective, tps) = self.compute_effective_and_rate(
                            &job_name,
                            *ep_id,
                            &series,
                            raw_counter,
                            *ins_id,
                            now,
                        );
                        if index < metric.value.len() {
                            metric.value[index] = effective;
                        }
                        tps_total += tps;
                    }
                    if let Some(definition) = rate_defs.get(metric.name.as_str()) {
                        injected.push(Metric {
                            name: definition.name.to_string(),
                            help: definition.help.to_string(),
                            metric_type: MetricType::Gauge,
                            label: vec![definition.name.to_string()],
                            value: vec![tps_total],
                        });
                    }
                }
                endpoint.metrics.extend(injected);
            }
        }
    }

    /// Service-level metrics: append worker counts, PD ratios and the cached
    /// CapacityPlanner signals to `aggregate`.
    pub fn compute_post_aggregation(
        &mut self,
        aggregate: &mut Vec<Metric>,
        collects: &Collects,
        deploy_config: &CoordinatorDeployConfig,
        metrics_config: Option<&PrometheusMetricsConfig>,
    ) {
        self.emit_planner_metrics(aggregate);
        for definition in MOTOR_COMPUTED_METRICS
            .iter()
            .filter(|definition| definition.phase == ComputePhase::PostAggregation)
        {
            match definition.compute_type {
                ComputeType::WorkerCount => {
                    Self::compute_worker_counts(aggregate, collects, deploy_config, definition);
                }
                ComputeType::PdRatio => {
                    self.compute_pd_ratio(aggregate, collects, definition, metrics_config);
                }
                ComputeType::CounterRate => {}
            }
        }
    }

    /// Feed one collection-cycle snapshot into the `CapacityPlanner`.
    pub fn update_planner(
        &mut self,
        collects: &Collects,
        metrics_config: &PrometheusMetricsConfig,
        now: f64,
    ) {
        let planner_config = planner_config_from(&metrics_config.capacity_planning);
        let rebuild =
            self.planner.is_none() || self.planner_config.as_ref() != Some(&planner_config);
        if rebuild {
            self.planner = Some(CapacityPlanner::new(planner_config.clone()));
            self.planner_config = Some(planner_config);
            self.last_planner_ts = None;
            self.planner_output.clear();
            self.pd_ratio_smoothed = None;
        }

        let dt = match self.last_planner_ts {
            None => 0.0,
            Some(last) => (now - last).max(0.0),
        };
        self.last_planner_ts = Some(now);

        let snapshot = build_snapshot(collects, dt);
        if let Some(planner) = self.planner.as_mut() {
            planner.update(&snapshot);
            self.planner_output = planner.compute();
        }
        self.warn_if_kv_info_missing(&snapshot);
    }

    /// Role utilization from the latest planner output (role view).
    #[must_use]
    pub fn compute_role_utilization(&self, _collects: &Collects, role: &str) -> Vec<Metric> {
        let wanted = format!("{role}_utilization");
        for (key, name, help_text) in PLANNER_GAUGE_METRICS {
            if *key == wanted.as_str() {
                if let Some(value) = self.planner_output.get(*key) {
                    return vec![Metric {
                        name: (*name).to_string(),
                        help: (*help_text).to_string(),
                        metric_type: MetricType::Gauge,
                        label: vec![(*name).to_string()],
                        value: vec![*value],
                    }];
                }
            }
        }
        Vec::new()
    }

    fn compute_effective_and_rate(
        &mut self,
        job_name: &str,
        dp_rank: i64,
        series: &str,
        raw_counter: f64,
        ins_id: i64,
        now: f64,
    ) -> (f64, f64) {
        let key = (job_name.to_string(), dp_rank, series.to_string());
        let Some(state) = self.dp_state.get_mut(&key) else {
            self.dp_state.insert(
                key,
                DpState {
                    baseline: 0.0,
                    last_effective: raw_counter,
                    last_raw: raw_counter,
                    last_ts: now,
                    last_ins_id: ins_id,
                },
            );
            return (raw_counter, 0.0);
        };

        let restart = ins_id != state.last_ins_id || raw_counter < state.last_raw * 0.9;
        if restart {
            state.baseline = state.last_effective;
            state.last_ins_id = ins_id;
        }

        let effective = raw_counter + state.baseline;
        let dt = now - state.last_ts;
        let tps = if dt > 0.0 {
            (effective - state.last_effective) / dt
        } else {
            0.0
        };
        state.last_effective = effective;
        state.last_raw = raw_counter;
        state.last_ts = now;
        (effective, tps.max(0.0))
    }

    fn compute_worker_counts(
        aggregate: &mut Vec<Metric>,
        collects: &Collects,
        deploy_config: &CoordinatorDeployConfig,
        definition: &ComputedMetricDef,
    ) {
        let available_p = role_count(collects, PDRole::Prefill.as_str());
        let available_d = role_count(collects, PDRole::Decode.as_str());
        let p_num = deploy_config.p_instances_num;
        let d_num = deploy_config.d_instances_num;

        let value = match definition.name {
            "motor:active_prefill_workers" => available_p as f64,
            "motor:active_decode_workers" => available_d as f64,
            "motor:inactive_prefill_workers" => (p_num - available_p) as f64,
            "motor:inactive_decode_workers" => (d_num - available_d) as f64,
            _ => return,
        };
        aggregate.push(Metric {
            name: definition.name.to_string(),
            help: definition.help.to_string(),
            metric_type: MetricType::Gauge,
            label: vec![definition.name.to_string()],
            value: vec![value],
        });
    }

    fn emit_planner_metrics(&self, aggregate: &mut Vec<Metric>) {
        for (key, name, help_text) in PLANNER_GAUGE_METRICS {
            if let Some(value) = self.planner_output.get(*key) {
                aggregate.push(Metric {
                    name: (*name).to_string(),
                    help: (*help_text).to_string(),
                    metric_type: MetricType::Gauge,
                    label: vec![(*name).to_string()],
                    value: vec![*value],
                });
            }
        }
        let mut labels = Vec::new();
        let mut values = Vec::new();
        for role in ["prefill", "decode"] {
            let key = format!("capacity_calibrated_{role}");
            if let Some(value) = self.planner_output.get(&key) {
                labels.push(format!(
                    "{}{{role=\"{role}\"}}",
                    CAPACITY_CALIBRATED_METRIC.0
                ));
                values.push(*value);
            }
        }
        if !labels.is_empty() {
            aggregate.push(Metric {
                name: CAPACITY_CALIBRATED_METRIC.0.to_string(),
                help: CAPACITY_CALIBRATED_METRIC.1.to_string(),
                metric_type: MetricType::Gauge,
                label: labels,
                value: values,
            });
        }
    }

    fn compute_pd_ratio(
        &mut self,
        aggregate: &mut Vec<Metric>,
        collects: &Collects,
        definition: &ComputedMetricDef,
        metrics_config: Option<&PrometheusMetricsConfig>,
    ) {
        let active_p = role_count(collects, PDRole::Prefill.as_str());
        let active_d = role_count(collects, PDRole::Decode.as_str());
        let current = active_p as f64 / active_d.max(1) as f64;

        let value = if definition.name == "motor:pd_ratio_current" {
            current
        } else {
            let target = self
                .planner_output
                .get("pd_ratio_required_raw")
                .copied()
                .unwrap_or(current);
            let planning = metrics_config.map(|config| &config.capacity_planning);
            let ratio_min = planning.map(|config| config.pd_ratio_min).unwrap_or(0.05);
            let ratio_max = planning.map(|config| config.pd_ratio_max).unwrap_or(20.0);
            let alpha = planning
                .map(|config| config.pd_ratio_smooth_alpha)
                .unwrap_or(0.3);
            let target = target.min(ratio_max).max(ratio_min);
            let smoothed = match self.pd_ratio_smoothed {
                None => target,
                Some(previous) => previous + alpha * (target - previous),
            };
            self.pd_ratio_smoothed = Some(smoothed);
            smoothed
        };

        aggregate.push(Metric {
            name: definition.name.to_string(),
            help: definition.help.to_string(),
            metric_type: MetricType::Gauge,
            label: vec![definition.name.to_string()],
            value: vec![value],
        });
    }

    fn warn_if_kv_info_missing(&mut self, snapshot: &PlannerSnapshot) {
        let Some(decode) = snapshot.decode.as_ref() else {
            return;
        };
        if decode.kv_tokens_per_instance_decode > 0.0 {
            self.kv_info_missing_warned = false;
            return;
        }
        // The Python reference logs once through `motor.common.logger`; the
        // crate has no logger binding, so the observable one-shot flag is kept
        // for the wiring layer (p17) to emit the message.
        self.kv_info_missing_warned = true;
    }

    /// Latest planner output (read-only view for wiring/tests).
    #[must_use]
    pub fn planner_output(&self) -> &BTreeMap<String, f64> {
        &self.planner_output
    }
}

fn planner_config_from(config: &CapacityPlanningConfig) -> PlannerConfig {
    PlannerConfig {
        target_utilization: config.target_utilization,
        kv_target_utilization: config.kv_target_utilization,
        ema_alpha: config.ema_alpha,
        capacity_decay: config.capacity_decay,
        prefill_tps_capacity_prior: config.prefill_tps_capacity_prior,
        decode_tps_capacity_prior: config.decode_tps_capacity_prior,
        capacity_window_cycles: config.capacity_window_cycles,
    }
}

fn role_count(collects: &Collects, role: &str) -> i64 {
    collects
        .values()
        .filter(|instance| instance.role == role)
        .count() as i64
}

fn rate_defs_by_source() -> HashMap<&'static str, &'static ComputedMetricDef> {
    let mut map = HashMap::new();
    for definition in MOTOR_COMPUTED_METRICS {
        if definition.compute_type == ComputeType::CounterRate {
            for source in definition.source_counters {
                map.insert(*source, definition);
            }
        }
    }
    map
}

/// Inherited counter names (for inactive-aggregate coordination).
#[must_use]
pub fn get_inherited_metric_names() -> Vec<String> {
    CUMULATIVE_COUNTERS
        .iter()
        .map(|name| (*name).to_string())
        .collect()
}

// ---------------------------------------------------------------------------
// Planner snapshot construction
// ---------------------------------------------------------------------------

const ROLE_COUNTERS: [(&str, &str, &str); 2] = [
    (
        "prefill",
        "vllm:prompt_tokens_total",
        "motor:prompt_tokens_per_second",
    ),
    (
        "decode",
        "vllm:generation_tokens_total",
        "motor:generation_tokens_per_second",
    ),
];

fn num_gpu_blocks_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r#"num_gpu_blocks="(\d+)""#).expect("regex"))
}

fn block_size_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r#"block_size="(\d+)""#).expect("regex"))
}

/// Parse `num_gpu_blocks × block_size` from a `cache_config_info` label.
#[must_use]
pub fn parse_kv_tokens_per_instance(label: &str) -> f64 {
    let Some(blocks) = num_gpu_blocks_regex().captures(label) else {
        return 0.0;
    };
    let Some(block_size) = block_size_regex().captures(label) else {
        return 0.0;
    };
    let blocks = blocks
        .get(1)
        .and_then(|capture| capture.as_str().parse::<i64>().ok())
        .unwrap_or(0);
    let block_size = block_size
        .get(1)
        .and_then(|capture| capture.as_str().parse::<i64>().ok())
        .unwrap_or(0);
    (blocks * block_size) as f64
}

#[derive(Debug, Default)]
struct RoleAccumulator {
    instances: i64,
    instance_tps: Vec<f64>,
    request_success_total: f64,
    tokens_total: f64,
    prefill_time_sum: f64,
    queue_time_sum: f64,
    queue_time_count: f64,
    decode_time_sum: f64,
    decode_time_count: f64,
    kv_tokens_per_instance_decode: f64,
}

/// Aggregate the collects counters into a [`PlannerSnapshot`].
#[must_use]
pub fn build_snapshot(collects: &Collects, dt: f64) -> PlannerSnapshot {
    let mut accumulators: BTreeMap<&'static str, RoleAccumulator> = BTreeMap::new();
    for instance in collects.values() {
        let Some((role, tokens_name, tps_name)) = ROLE_COUNTERS
            .iter()
            .find(|(role, _, _)| *role == instance.role)
            .copied()
        else {
            continue;
        };
        let accumulator = accumulators.entry(role).or_default();
        accumulate_instance(accumulator, instance, role, tokens_name, tps_name);
    }

    PlannerSnapshot {
        dt,
        prefill: accumulators.get("prefill").map(role_snapshot),
        decode: accumulators.get("decode").map(role_snapshot),
    }
}

fn accumulate_instance(
    accumulator: &mut RoleAccumulator,
    instance: &InstanceCollect,
    role: &str,
    tokens_name: &str,
    tps_name: &str,
) {
    accumulator.instances += 1;
    let mut instance_tps = 0.0;
    for endpoint in instance.endpoints.values() {
        let metrics = &endpoint.metrics;
        accumulator.request_success_total +=
            counter_sum(metrics, "vllm:request_success_total").unwrap_or(0.0);
        accumulator.tokens_total += counter_sum(metrics, tokens_name).unwrap_or(0.0);
        instance_tps += counter_sum(metrics, tps_name).unwrap_or(0.0);
        if role == PDRole::Prefill.as_str() {
            accumulator.prefill_time_sum +=
                histogram_row_sum(metrics, "vllm:request_prefill_time_seconds_sum");
        } else {
            accumulator.queue_time_sum +=
                histogram_row_sum(metrics, "vllm:request_queue_time_seconds_sum");
            accumulator.queue_time_count +=
                histogram_row_sum(metrics, "vllm:request_queue_time_seconds_count");
            accumulator.decode_time_sum +=
                histogram_row_sum(metrics, "vllm:request_decode_time_seconds_sum");
            accumulator.decode_time_count +=
                histogram_row_sum(metrics, "vllm:request_decode_time_seconds_count");
            let kv_tokens = parse_cache_config_info(metrics);
            if kv_tokens > 0.0 {
                let current = accumulator.kv_tokens_per_instance_decode;
                accumulator.kv_tokens_per_instance_decode = if current <= 0.0 {
                    kv_tokens
                } else {
                    current.min(kv_tokens)
                };
            }
        }
    }
    accumulator.instance_tps.push(instance_tps);
}

fn role_snapshot(accumulator: &RoleAccumulator) -> RoleSnapshot {
    RoleSnapshot {
        active_instances: accumulator.instances,
        instance_tps: accumulator.instance_tps.clone(),
        request_success_total: accumulator.request_success_total,
        tokens_total: accumulator.tokens_total,
        prefill_time_sum: accumulator.prefill_time_sum,
        queue_time_sum: accumulator.queue_time_sum,
        queue_time_count: accumulator.queue_time_count,
        decode_time_sum: accumulator.decode_time_sum,
        decode_time_count: accumulator.decode_time_count,
        kv_tokens_per_instance_decode: accumulator.kv_tokens_per_instance_decode,
    }
}

fn parse_cache_config_info(metrics: &[Metric]) -> f64 {
    let Some(cache_info) = find_metric(metrics, "vllm:cache_config_info") else {
        return 0.0;
    };
    for label in &cache_info.label {
        let kv_tokens = parse_kv_tokens_per_instance(label);
        if kv_tokens > 0.0 {
            return kv_tokens;
        }
    }
    0.0
}

fn counter_sum(metrics: &[Metric], name: &str) -> Option<f64> {
    metrics
        .iter()
        .find(|metric| metric.name == name)
        .map(|metric| metric.value.iter().sum())
}

fn find_metric<'a>(metrics: &'a [Metric], name: &str) -> Option<&'a Metric> {
    metrics.iter().find(|metric| metric.name == name)
}

fn label_base(label: &str) -> &str {
    label.split_once('{').map_or(label, |(base, _)| base)
}

fn histogram_base_name(row_name: &str) -> Option<&str> {
    row_name
        .strip_suffix("_sum")
        .or_else(|| row_name.strip_suffix("_count"))
}

fn histogram_row_sum(metrics: &[Metric], row_name: &str) -> f64 {
    let Some(base_name) = histogram_base_name(row_name) else {
        return 0.0;
    };
    let Some(histogram) = find_metric(metrics, base_name) else {
        return 0.0;
    };
    histogram
        .label
        .iter()
        .enumerate()
        .filter(|(_, label)| label_base(label) == row_name)
        .map(|(index, _)| histogram.value.get(index).copied().unwrap_or(0.0))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collects::Collects;
    use crate::collects::EndpointCollect;

    fn metric(name: &str, metric_type: MetricType, labels: &[&str], values: &[f64]) -> Metric {
        Metric {
            name: name.to_string(),
            help: String::new(),
            metric_type,
            label: labels.iter().map(|item| (*item).to_string()).collect(),
            value: values.to_vec(),
        }
    }

    fn collects_with_counter(values: &[f64]) -> Collects {
        let mut collects = Collects::new();
        collects.insert(
            1,
            InstanceCollect {
                role: "decode".to_string(),
                job_name: "job".to_string(),
                endpoints: BTreeMap::from([(
                    0,
                    EndpointCollect {
                        metrics: vec![metric(
                            "vllm:generation_tokens_total",
                            MetricType::Counter,
                            &["vllm:generation_tokens_total{a=\"1\"}"],
                            values,
                        )],
                        ..EndpointCollect::default()
                    },
                )]),
                ..InstanceCollect::default()
            },
        );
        collects
    }

    #[test]
    fn counter_correction_carries_the_baseline_across_restarts() {
        let mut computer = MotorMetricComputer::new();
        let mut collects = collects_with_counter(&[100.0]);
        computer.compute_pre_aggregation(&mut collects, 0.0);
        let mut collects = collects_with_counter(&[150.0]);
        computer.compute_pre_aggregation(&mut collects, 1.0);
        let endpoint = &collects[&1].endpoints[&0];
        let counter = &endpoint.metrics[0];
        assert_eq!(counter.value, vec![150.0]);
        let tps = endpoint
            .metrics
            .iter()
            .find(|metric| metric.name == "motor:generation_tokens_per_second")
            .expect("tps");
        assert_eq!(tps.value, vec![50.0]);
    }

    #[test]
    fn restart_adds_the_previous_effective_value_to_the_baseline() {
        let mut computer = MotorMetricComputer::new();
        let mut collects = collects_with_counter(&[100.0]);
        computer.compute_pre_aggregation(&mut collects, 0.0);
        let mut restarted = Collects::new();
        restarted.insert(
            2,
            InstanceCollect {
                role: "decode".to_string(),
                job_name: "job".to_string(),
                endpoints: BTreeMap::from([(
                    0,
                    EndpointCollect {
                        metrics: vec![metric(
                            "vllm:generation_tokens_total",
                            MetricType::Counter,
                            &["vllm:generation_tokens_total{a=\"1\"}"],
                            &[10.0],
                        )],
                        ..EndpointCollect::default()
                    },
                )]),
                ..InstanceCollect::default()
            },
        );
        computer.compute_pre_aggregation(&mut restarted, 1.0);
        assert_eq!(restarted[&2].endpoints[&0].metrics[0].value, vec![110.0]);
    }

    #[test]
    fn snapshot_sums_role_counters() {
        let collects = collects_with_counter(&[100.0]);
        let snapshot = build_snapshot(&collects, 1.0);
        let decode = snapshot.decode.expect("decode");
        assert_eq!(decode.active_instances, 1);
        assert_eq!(decode.tokens_total, 100.0);
        assert!(snapshot.prefill.is_none());
    }

    #[test]
    fn kv_tokens_are_blocks_times_block_size() {
        assert_eq!(
            parse_kv_tokens_per_instance(
                r#"vllm:cache_config_info{num_gpu_blocks="8",block_size="16"}"#
            ),
            128.0
        );
        assert_eq!(parse_kv_tokens_per_instance("vllm:cache_config_info"), 0.0);
    }
}

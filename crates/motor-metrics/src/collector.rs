// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `/metrics` views and collector state (`metrics_collector.py`).
//!
//! The network side (instance discovery, engine scrape, KV-store HTTP fetch)
//! stays behind the p17 wiring: callers feed a completed [`Collects`] snapshot
//! through [`MetricsCollector::apply_collect_cycle`] and render views with
//! [`MetricsCollector::get_metrics`].

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use motor_config::coordinator::{CoordinatorDeployConfig, PrometheusMetricsConfig};
use motor_types::{Metric, MetricType};
use serde_json::Value;

use crate::aggregation::SemanticAggregationEngine;
use crate::collects::Collects;
use crate::computer::{get_inherited_metric_names, MotorMetricComputer};
use crate::metric::{AggregationContext, MOTOR_ENDPOINT_STATE_HELP, MOTOR_ENDPOINT_STATE_METRIC};
use crate::prometheus::{
    emit_metric_groups, empty_family_base_label, filter_motor_only_metrics, format_opentelemetry,
    format_prometheus, inject_labels, metric_value_str, parse_metric_text, prepend_dim_labels,
    sum_metric_values, MetricGroup, ParseError,
};
use crate::registry;

/// Prometheus text format.
pub const METRICS_FORMAT_PROMETHEUS: &str = "prometheus";
/// OpenTelemetry JSON format.
pub const METRICS_FORMAT_OPENTELEMETRY: &str = "opentelemetry";

/// Standby coordinator body.
pub const STANDBY_METRICS_TEXT: &str = "# coordinator standby; metrics are served by the master\n";

const KV_USAGE_METRIC_NAME: &str = "vllm:kv_cache_usage_perc";
const MOTOR_KV_USAGE_STAT: &str = "kv_usage";
const REQUESTS_RUNNING_METRIC_NAME: &str = "vllm:num_requests_running";
const REQUESTS_WAITING_METRIC_NAME: &str = "vllm:num_requests_waiting";
const MOTOR_RUNNING_STAT: &str = "running";
const MOTOR_WAITING_STAT: &str = "waiting";
const KV_HIT_TOKENS_METRIC_NAME: &str = "vllm:prefix_cache_hits_total";
const KV_EXTERNAL_HIT_TOKENS_METRIC_NAME: &str = "vllm:external_prefix_cache_hits_total";
const KV_INPUT_TOKENS_METRIC_NAME: &str = "vllm:prefix_cache_queries_total";
const MOTOR_KV_HIT_TOKENS_STAT: &str = "kv_hit_tokens";
const MOTOR_KV_INPUT_TOKENS_STAT: &str = "kv_input_tokens";
const MOTOR_KV_HIT_RATE_STAT: &str = "kv_hit_rate";
/// KV hit-rate window (5 minutes).
pub const KV_HIT_WINDOW_SECONDS: f64 = 300.0;

/// Optional scheduler-metrics provider (SchedulerServer SHM reader).
pub type SchedMetricsProvider = Box<dyn Fn() -> Vec<Metric> + Send + Sync>;

/// `(timestamp, hit_tokens, input_tokens)` KV hit-rate sample.
type KvHitSample = (f64, f64, f64);
/// `(instance_id, endpoint_id)` → samples inside the window.
type KvHitWindow = HashMap<(i64, i64), Vec<KvHitSample>>;

/// Views that do not append the endpoint-level `motor:` extras.
const EXTRA_METRIC_EXCLUDED_VIEWS: [&str; 4] = ["instance", "role", "dp", "node"];

/// Master probe port (the p11 role-SHM probe is injected by the wiring layer).
pub trait MasterProbe: Send + Sync {
    /// Whether this coordinator is the master.
    fn is_master(&self) -> bool;
}

/// Always-master probe (standby disabled).
#[derive(Debug, Clone, Copy, Default)]
pub struct AlwaysMaster;

impl MasterProbe for AlwaysMaster {
    fn is_master(&self) -> bool {
        true
    }
}

/// Requested output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricsFormat {
    /// Prometheus text.
    Prometheus,
    /// OpenTelemetry JSON.
    OpenTelemetry,
}

/// Rendered metrics response.
#[derive(Debug, Clone, PartialEq)]
pub enum MetricsResponse {
    /// Prometheus text.
    Text(String),
    /// OpenTelemetry JSON-compatible document.
    Json(Value),
}

#[derive(Debug, Clone)]
enum ViewCache {
    Instance(String),
    Role(BTreeMap<String, String>),
    Other(String),
}

/// Collector state for one coordinator process.
pub struct MetricsCollector {
    prometheus_config: PrometheusMetricsConfig,
    deploy_config: CoordinatorDeployConfig,
    enable_master_standby: bool,
    master_probe: Arc<dyn MasterProbe>,
    clock: Arc<dyn Fn() -> f64 + Send + Sync>,

    inactive_instance_metrics_aggregate: BTreeMap<String, Vec<Metric>>,
    instance_metrics_cached: BTreeMap<i64, Vec<Metric>>,
    last_collects: Collects,
    kv_hit_window: KvHitWindow,

    collects_version: u64,
    caches: BTreeMap<&'static str, ViewCache>,
    cache_version: Option<u64>,
    kv_store_metrics_text: String,

    aggregation_engine: SemanticAggregationEngine,
    motor_computer: MotorMetricComputer,

    sched_metrics_provider: Option<SchedMetricsProvider>,
}

impl std::fmt::Debug for MetricsCollector {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MetricsCollector")
            .field("collects_version", &self.collects_version)
            .field("instances", &self.last_collects.len())
            .finish_non_exhaustive()
    }
}

impl Default for MetricsCollector {
    fn default() -> Self {
        Self::new(
            PrometheusMetricsConfig::default(),
            CoordinatorDeployConfig::default(),
        )
    }
}

impl MetricsCollector {
    /// Create a collector.
    #[must_use]
    pub fn new(
        prometheus_config: PrometheusMetricsConfig,
        deploy_config: CoordinatorDeployConfig,
    ) -> Self {
        Self {
            prometheus_config,
            deploy_config,
            enable_master_standby: false,
            master_probe: Arc::new(AlwaysMaster),
            clock: Arc::new(default_clock),
            inactive_instance_metrics_aggregate: BTreeMap::new(),
            instance_metrics_cached: BTreeMap::new(),
            last_collects: Collects::new(),
            kv_hit_window: HashMap::new(),
            collects_version: 0,
            caches: BTreeMap::new(),
            cache_version: None,
            kv_store_metrics_text: String::new(),
            aggregation_engine: SemanticAggregationEngine::new(),
            motor_computer: MotorMetricComputer::new(),
            sched_metrics_provider: None,
        }
    }

    /// Replace the configuration.
    pub fn update_config(
        &mut self,
        prometheus_config: PrometheusMetricsConfig,
        deploy_config: CoordinatorDeployConfig,
        enable_master_standby: bool,
    ) {
        self.prometheus_config = prometheus_config;
        self.deploy_config = deploy_config;
        self.enable_master_standby = enable_master_standby;
    }

    /// Inject the master probe (role-SHM in production).
    pub fn set_master_probe(&mut self, probe: Arc<dyn MasterProbe>) {
        self.master_probe = probe;
    }

    /// Inject the scheduler-metrics provider (SchedulerServer SHM reader).
    pub fn set_sched_metrics_provider(&mut self, provider: Option<SchedMetricsProvider>) {
        self.sched_metrics_provider = provider;
    }

    /// Inject a deterministic clock (tests / replay).
    pub fn set_clock(&mut self, clock: Arc<dyn Fn() -> f64 + Send + Sync>) {
        self.clock = clock;
    }

    /// Publish the filtered KV-store pool text.
    pub fn set_kv_store_metrics_text(&mut self, text: String) {
        self.kv_store_metrics_text = text;
    }

    /// Replace the last collect snapshot without running the pipeline.
    pub fn set_last_collects(&mut self, collects: Collects) {
        self.last_collects = collects;
        self.collects_version += 1;
    }

    /// Run one collection cycle over an already-fetched snapshot: parse every
    /// `metrics_str`, correct counters, feed the planner and publish the data.
    ///
    /// # Errors
    /// Returns [`ParseError`] when a structural HELP/TYPE failure occurs; the
    /// previous snapshot is kept.
    pub fn apply_collect_cycle(
        &mut self,
        mut collects: Collects,
        now: f64,
    ) -> Result<(), ParseError> {
        self.parse_collects(&mut collects)?;
        self.motor_computer
            .compute_pre_aggregation(&mut collects, now);
        self.motor_computer
            .update_planner(&collects, &self.prometheus_config, now);
        self.last_collects = collects;
        self.collects_version += 1;
        Ok(())
    }

    /// Parse every endpoint's `metrics_str` into metric families.
    ///
    /// # Errors
    /// Returns [`ParseError`] when the HELP/TYPE layout is broken.
    pub fn parse_collects(&self, collects: &mut Collects) -> Result<(), ParseError> {
        for instance in collects.values_mut() {
            if instance.endpoints.is_empty() {
                return Err(ParseError::Help);
            }
            for endpoint in instance.endpoints.values_mut() {
                let Some(text) = endpoint.metrics_str.as_deref() else {
                    return Err(ParseError::Help);
                };
                if text.is_empty() {
                    return Err(ParseError::Help);
                }
                endpoint.metrics = parse_metric_text(text)?;
            }
        }
        Ok(())
    }

    /// Unified metrics retrieval with type and format selection.
    ///
    /// # Errors
    /// Returns an error string for an unsupported format or a provider/parse
    /// failure surfaced by a view.
    pub fn get_metrics(
        &mut self,
        metrics_type: &str,
        role: Option<&str>,
        format: &str,
    ) -> Result<MetricsResponse, String> {
        let normalized_format = normalize_metrics_format(format)?;
        let now = (self.clock)();
        if !self.should_serve_metrics() {
            return Ok(match normalized_format {
                MetricsFormat::OpenTelemetry => MetricsResponse::Json(format_opentelemetry("")),
                MetricsFormat::Prometheus => {
                    MetricsResponse::Text(STANDBY_METRICS_TEXT.to_string())
                }
            });
        }
        let mut metrics = self.get_prometheus_metrics(metrics_type, role, now);

        let mut extra_metrics: Vec<Metric> = Vec::new();
        if !EXTRA_METRIC_EXCLUDED_VIEWS.contains(&metrics_type) {
            if let Some(provider) = &self.sched_metrics_provider {
                extra_metrics.extend(provider());
            }
            extra_metrics.extend(self.build_kv_usage_motor_metrics());
            extra_metrics.extend(self.build_kv_hit_rate_motor_metrics(now));
            extra_metrics.extend(self.build_running_waiting_motor_metrics());
            if !extra_metrics.is_empty() {
                let extra_text = format_prometheus(&merge_same_name_metrics(extra_metrics));
                if !extra_text.is_empty() {
                    if metrics.is_empty() {
                        metrics = extra_text;
                    } else {
                        metrics.push('\n');
                        metrics.push_str(&extra_text);
                    }
                }
            }
        }
        if metrics_type == "motor" {
            metrics = filter_motor_only_metrics(&metrics);
        }
        Ok(match normalized_format {
            MetricsFormat::Prometheus => MetricsResponse::Text(metrics),
            MetricsFormat::OpenTelemetry => MetricsResponse::Json(format_opentelemetry(&metrics)),
        })
    }

    fn should_serve_metrics(&self) -> bool {
        if !self.enable_master_standby {
            return true;
        }
        self.master_probe.is_master()
    }

    // ------------------------------------------------------------------
    // Endpoint-level `motor:endpoint_state` extras
    // ------------------------------------------------------------------

    fn build_kv_usage_motor_metrics(&self) -> Vec<Metric> {
        let mut labels = Vec::new();
        let mut values = Vec::new();
        for (ins_id, instance) in &self.last_collects {
            for (ep_id, endpoint) in &instance.endpoints {
                for metric in &endpoint.metrics {
                    if metric.name != KV_USAGE_METRIC_NAME || metric.value.is_empty() {
                        continue;
                    }
                    let usage = metric
                        .value
                        .iter()
                        .copied()
                        .fold(f64::NEG_INFINITY, f64::max);
                    labels.push(format!(
                        "{MOTOR_ENDPOINT_STATE_METRIC}{{instance_id=\"{ins_id}\",endpoint_id=\"{ep_id}\",role=\"{}\",stat=\"{MOTOR_KV_USAGE_STAT}\"}}",
                        instance.role
                    ));
                    values.push(usage);
                }
            }
        }
        if labels.is_empty() {
            return Vec::new();
        }
        vec![Metric {
            name: MOTOR_ENDPOINT_STATE_METRIC.to_string(),
            help: MOTOR_ENDPOINT_STATE_HELP.to_string(),
            metric_type: MetricType::Gauge,
            label: labels,
            value: values,
        }]
    }

    fn build_running_waiting_motor_metrics(&self) -> Vec<Metric> {
        let mut labels = Vec::new();
        let mut values = Vec::new();
        for (ins_id, instance) in &self.last_collects {
            for (ep_id, endpoint) in &instance.endpoints {
                let running = sum_metric_values(&endpoint.metrics, REQUESTS_RUNNING_METRIC_NAME);
                let waiting = sum_metric_values(&endpoint.metrics, REQUESTS_WAITING_METRIC_NAME);
                if running.is_none() && waiting.is_none() {
                    continue;
                }
                let base = format!(
                    "instance_id=\"{ins_id}\",endpoint_id=\"{ep_id}\",role=\"{}\"",
                    instance.role
                );
                if let Some(running) = running {
                    labels.push(format!(
                        "{MOTOR_ENDPOINT_STATE_METRIC}{{{base},stat=\"{MOTOR_RUNNING_STAT}\"}}"
                    ));
                    values.push(running);
                }
                if let Some(waiting) = waiting {
                    labels.push(format!(
                        "{MOTOR_ENDPOINT_STATE_METRIC}{{{base},stat=\"{MOTOR_WAITING_STAT}\"}}"
                    ));
                    values.push(waiting);
                }
            }
        }
        if labels.is_empty() {
            return Vec::new();
        }
        vec![Metric {
            name: MOTOR_ENDPOINT_STATE_METRIC.to_string(),
            help: MOTOR_ENDPOINT_STATE_HELP.to_string(),
            metric_type: MetricType::Gauge,
            label: labels,
            value: values,
        }]
    }

    fn build_kv_hit_rate_motor_metrics(&mut self, now: f64) -> Vec<Metric> {
        let mut samples: Vec<(i64, i64, String, f64, f64)> = Vec::new();
        for (ins_id, instance) in &self.last_collects {
            if instance.role != "prefill" {
                continue;
            }
            for (ep_id, endpoint) in &instance.endpoints {
                let local_hit =
                    sum_metric_values(&endpoint.metrics, KV_HIT_TOKENS_METRIC_NAME).unwrap_or(0.0);
                let external_hit =
                    sum_metric_values(&endpoint.metrics, KV_EXTERNAL_HIT_TOKENS_METRIC_NAME)
                        .unwrap_or(0.0);
                let Some(input_tokens) =
                    sum_metric_values(&endpoint.metrics, KV_INPUT_TOKENS_METRIC_NAME)
                else {
                    continue;
                };
                samples.push((
                    *ins_id,
                    *ep_id,
                    instance.role.clone(),
                    local_hit + external_hit,
                    input_tokens,
                ));
            }
        }
        let mut labels = Vec::new();
        let mut values = Vec::new();
        for (ins_id, ep_id, role, hit_tokens, input_tokens) in samples {
            let (hit_delta, input_delta) =
                self.update_kv_hit_window((ins_id, ep_id), now, hit_tokens, input_tokens);
            let hit_rate = if input_delta > 0.0 {
                hit_delta / input_delta
            } else {
                0.0
            };
            let base = format!("instance_id=\"{ins_id}\",endpoint_id=\"{ep_id}\",role=\"{role}\"");
            labels.push(format!(
                "{MOTOR_ENDPOINT_STATE_METRIC}{{{base},stat=\"{MOTOR_KV_HIT_TOKENS_STAT}\"}}"
            ));
            values.push(hit_delta);
            labels.push(format!(
                "{MOTOR_ENDPOINT_STATE_METRIC}{{{base},stat=\"{MOTOR_KV_INPUT_TOKENS_STAT}\"}}"
            ));
            values.push(input_delta);
            labels.push(format!(
                "{MOTOR_ENDPOINT_STATE_METRIC}{{{base},stat=\"{MOTOR_KV_HIT_RATE_STAT}\"}}"
            ));
            values.push(hit_rate);
        }
        if labels.is_empty() {
            return Vec::new();
        }
        vec![Metric {
            name: MOTOR_ENDPOINT_STATE_METRIC.to_string(),
            help: MOTOR_ENDPOINT_STATE_HELP.to_string(),
            metric_type: MetricType::Gauge,
            label: labels,
            value: values,
        }]
    }

    fn update_kv_hit_window(
        &mut self,
        key: (i64, i64),
        now: f64,
        hit_tokens: f64,
        input_tokens: f64,
    ) -> (f64, f64) {
        let cutoff = now - KV_HIT_WINDOW_SECONDS;
        let mut history = self.kv_hit_window.get(&key).cloned().unwrap_or_default();
        history.retain(|(timestamp, _, _)| *timestamp >= cutoff);
        if let Some((_, last_hit, last_input)) = history.last() {
            if hit_tokens < *last_hit || input_tokens < *last_input {
                history.clear();
            }
        }
        history.push((now, hit_tokens, input_tokens));
        self.kv_hit_window.insert(key, history.clone());
        if history.len() < 2 {
            return (0.0, 0.0);
        }
        let (_, base_hit, base_input) = history[0];
        (
            (hit_tokens - base_hit).max(0.0),
            (input_tokens - base_input).max(0.0),
        )
    }

    // ------------------------------------------------------------------
    // Views
    // ------------------------------------------------------------------

    fn get_prometheus_metrics(
        &mut self,
        metrics_type: &str,
        role: Option<&str>,
        now: f64,
    ) -> String {
        let version = self.collects_version;
        if self.cache_version != Some(version) {
            self.caches.clear();
            self.cache_version = Some(version);
        }
        if metrics_type == "instance" {
            if !self.caches.contains_key("instance") {
                let text = self.generate_instance_metrics();
                self.caches.insert("instance", ViewCache::Instance(text));
            }
            return match self.caches.get("instance") {
                Some(ViewCache::Instance(text)) => text.clone(),
                _ => String::new(),
            };
        }
        if metrics_type == "role" {
            if !self.caches.contains_key("role") {
                let text = self.generate_role_metrics(now);
                self.caches.insert("role", ViewCache::Role(text));
            }
            let Some(ViewCache::Role(by_role)) = self.caches.get("role") else {
                return String::new();
            };
            if let Some(role) = role {
                return by_role.get(role).cloned().unwrap_or_default();
            }
            let parts: Vec<&str> = by_role
                .values()
                .map(|text| text.trim_end_matches('\n'))
                .filter(|text| !text.is_empty())
                .collect();
            return if parts.is_empty() {
                String::new()
            } else {
                format!("{}\n", parts.join("\n"))
            };
        }
        if metrics_type == "dp" {
            if !self.caches.contains_key("dp") {
                let text = self.generate_dp_metrics();
                self.caches.insert("dp", ViewCache::Other(text));
            }
            return match self.caches.get("dp") {
                Some(ViewCache::Other(text)) => text.clone(),
                _ => String::new(),
            };
        }
        if metrics_type == "node" {
            if !self.caches.contains_key("node") {
                let text = self.generate_node_metrics();
                self.caches.insert("node", ViewCache::Other(text));
            }
            return match self.caches.get("node") {
                Some(ViewCache::Other(text)) => text.clone(),
                _ => String::new(),
            };
        }
        if !self.caches.contains_key("full") {
            let text = self.generate_full_metrics(now);
            self.caches.insert("full", ViewCache::Other(text));
        }
        let mut metrics = match self.caches.get("full") {
            Some(ViewCache::Other(text)) => text.clone(),
            _ => String::new(),
        };
        if !self.kv_store_metrics_text.is_empty() {
            if !metrics.is_empty() && !metrics.ends_with('\n') {
                metrics.push('\n');
            }
            metrics.push_str(&self.kv_store_metrics_text);
        }
        metrics
    }

    fn aggregate_collects_by_instance(&self) -> BTreeMap<i64, Vec<Metric>> {
        let mut instance_metrics = BTreeMap::new();
        let context = AggregationContext::instance();
        for (ins_id, instance) in &self.last_collects {
            let aggr_input: Vec<Vec<Metric>> = instance
                .endpoints
                .values()
                .map(|endpoint| endpoint.metrics.clone())
                .collect();
            if aggr_input.is_empty() {
                continue;
            }
            instance_metrics.insert(
                ins_id.to_owned(),
                self.aggregate_metrics(&aggr_input, &context),
            );
        }
        instance_metrics
    }

    fn generate_instance_metrics(&self) -> String {
        let instance_metrics = self.aggregate_collects_by_instance();
        if instance_metrics.is_empty() {
            return String::new();
        }
        let mut all_metrics: Vec<Metric> = Vec::new();
        for (ins_id, metrics_list) in instance_metrics {
            let role = self
                .last_collects
                .get(&ins_id)
                .map(|instance| instance.role.as_str())
                .unwrap_or("unknown");
            for metric in metrics_list {
                all_metrics.push(inject_labels(
                    &metric,
                    &[("instance_id", &ins_id.to_string()), ("role", role)],
                ));
            }
        }
        format_prometheus(&all_metrics)
    }

    fn generate_role_metrics(&mut self, now: f64) -> BTreeMap<String, String> {
        let instance_metrics = self.aggregate_collects_by_instance();
        let mut role_groups: BTreeMap<String, Vec<Vec<Metric>>> = BTreeMap::new();
        for (ins_id, metrics_list) in instance_metrics {
            let role = self
                .last_collects
                .get(&ins_id)
                .map(|instance| instance.role.clone())
                .unwrap_or_else(|| "unknown".to_string());
            role_groups.entry(role).or_default().push(metrics_list);
        }

        let context = AggregationContext::role();
        let mut result: BTreeMap<String, String> = BTreeMap::new();
        for (role, mut metrics_lists) in role_groups {
            if let Some(inactive) = self.inactive_instance_metrics_aggregate.get(&role) {
                metrics_lists.push(inactive.clone());
            }
            let aggregated = self
                .aggregation_engine
                .post_process(self.aggregate_metrics(&metrics_lists, &context));
            if !aggregated.is_empty() {
                let labeled: Vec<Metric> = aggregated
                    .iter()
                    .map(|metric| inject_labels(metric, &[("role", &role)]))
                    .collect();
                result.insert(role, format_prometheus(&labeled));
            }
        }
        let roles: Vec<String> = result.keys().cloned().collect();
        for role in roles {
            let utilization = self
                .motor_computer
                .compute_role_utilization(&self.last_collects, &role);
            if !utilization.is_empty() {
                let labeled: Vec<Metric> = utilization
                    .iter()
                    .map(|metric| inject_labels(metric, &[("role", &role)]))
                    .collect();
                if let Some(existing) = result.get_mut(&role) {
                    existing.push_str(&format_prometheus(&labeled));
                }
            }
        }
        let _ = now;
        result
    }

    fn generate_dp_metrics(&self) -> String {
        let mut name_to_meta: BTreeMap<String, MetricGroup<(i64, i64)>> = BTreeMap::new();
        for (instance_id, instance) in &self.last_collects {
            let role = instance.role.as_str();
            let model_name = instance.model_name.as_str();
            for (ep_id, endpoint) in &instance.endpoints {
                let pod_ip = endpoint.pod_ip.as_str();
                let dim_labels = format!(
                    "dp_rank=\"{ep_id}\",role=\"{role}\",instance_id=\"{instance_id}\",pod_ip=\"{pod_ip}\""
                );
                for metric in &endpoint.metrics {
                    let meta =
                        name_to_meta
                            .entry(metric.name.clone())
                            .or_insert_with(|| MetricGroup {
                                help: metric.help.clone(),
                                metric_type: metric.metric_type,
                                lines: Vec::new(),
                            });
                    if metric.label.is_empty() || metric.value.is_empty() {
                        let base = empty_family_base_label(&metric.name, model_name);
                        let new_label = prepend_dim_labels(&base, &dim_labels);
                        meta.lines.push((
                            (*instance_id, *ep_id),
                            format!("{new_label} {}", metric_value_str(0.0)),
                        ));
                        continue;
                    }
                    for (index, label_str) in metric.label.iter().enumerate() {
                        let new_label = prepend_dim_labels(label_str, &dim_labels);
                        meta.lines.push((
                            (*instance_id, *ep_id),
                            format!(
                                "{new_label} {}",
                                metric_value_str(metric.value.get(index).copied().unwrap_or(0.0))
                            ),
                        ));
                    }
                }
            }
        }
        emit_metric_groups(&name_to_meta)
    }

    fn generate_node_metrics(&self) -> String {
        let mut key_to_lists: BTreeMap<(String, String), Vec<Vec<Metric>>> = BTreeMap::new();
        let mut key_to_model: BTreeMap<(String, String), String> = BTreeMap::new();
        for instance in self.last_collects.values() {
            let role = instance.role.clone();
            let model_name = instance.model_name.clone();
            for endpoint in instance.endpoints.values() {
                let pod_ip = endpoint.pod_ip.clone();
                if pod_ip.is_empty() {
                    continue;
                }
                let key = (pod_ip, role.clone());
                key_to_lists
                    .entry(key.clone())
                    .or_default()
                    .push(endpoint.metrics.clone());
                key_to_model
                    .entry(key)
                    .or_insert_with(|| model_name.clone());
            }
        }
        let context = AggregationContext::node();
        let mut name_to_meta: BTreeMap<String, MetricGroup<(String, String)>> = BTreeMap::new();
        for ((pod_ip, role), metrics_lists) in key_to_lists {
            let aggregate = self.aggregate_metrics(&metrics_lists, &context);
            let dim_labels = format!("pod_ip=\"{pod_ip}\",role=\"{role}\"");
            let model_name = key_to_model
                .get(&(pod_ip.clone(), role.clone()))
                .cloned()
                .unwrap_or_default();
            for metric in aggregate {
                let meta = name_to_meta
                    .entry(metric.name.clone())
                    .or_insert_with(|| MetricGroup {
                        help: metric.help.clone(),
                        metric_type: metric.metric_type,
                        lines: Vec::new(),
                    });
                if metric.label.is_empty() || metric.value.is_empty() {
                    let base = empty_family_base_label(&metric.name, &model_name);
                    let new_label = prepend_dim_labels(&base, &dim_labels);
                    meta.lines.push((
                        (pod_ip.clone(), role.clone()),
                        format!("{new_label} {}", metric_value_str(0.0)),
                    ));
                    continue;
                }
                for (index, label_str) in metric.label.iter().enumerate() {
                    let new_label = prepend_dim_labels(label_str, &dim_labels);
                    meta.lines.push((
                        (pod_ip.clone(), role.clone()),
                        format!(
                            "{new_label} {}",
                            metric_value_str(metric.value.get(index).copied().unwrap_or(0.0))
                        ),
                    ));
                }
            }
        }
        emit_metric_groups(&name_to_meta)
    }

    fn generate_full_metrics(&mut self, _now: f64) -> String {
        let instance_metrics = self.aggregate_collects_by_instance();
        if instance_metrics.is_empty() {
            return String::new();
        }
        self.instance_metrics_cached = instance_metrics;
        let instance_roles: BTreeMap<i64, String> = self
            .last_collects
            .iter()
            .map(|(ins_id, instance)| (*ins_id, instance.role.clone()))
            .collect();
        let instance_engine_types: BTreeMap<i64, String> = self
            .last_collects
            .iter()
            .map(|(ins_id, instance)| (*ins_id, instance.engine_type.clone()))
            .collect();
        let aggregate = self.aggregation_engine.post_process(
            self.aggregate_metrics_all_instance(&instance_roles, &instance_engine_types),
        );
        let mut aggregate = aggregate;
        self.motor_computer.compute_post_aggregation(
            &mut aggregate,
            &self.last_collects,
            &self.deploy_config,
            Some(&self.prometheus_config),
        );
        format_prometheus(&aggregate)
    }

    fn aggregate_metrics_all_instance(
        &self,
        instance_roles: &BTreeMap<i64, String>,
        instance_engine_types: &BTreeMap<i64, String>,
    ) -> Vec<Metric> {
        if self.instance_metrics_cached.is_empty() {
            return Vec::new();
        }
        let mut aggr_input: Vec<Vec<Metric>> = Vec::new();
        for (ins_id, metrics) in &self.instance_metrics_cached {
            let single: Vec<Metric> = metrics
                .iter()
                .map(|metric| {
                    if self.last_collects.contains_key(ins_id) {
                        metric.clone()
                    } else {
                        copy_metric_zero_gauge(metric)
                    }
                })
                .collect();
            aggr_input.push(single);
        }
        let mut inactive: Vec<Metric> = Vec::new();
        for role_metrics in self.inactive_instance_metrics_aggregate.values() {
            inactive.extend(role_metrics.iter().cloned());
        }
        aggr_input.push(inactive);

        let mut ins_ids: Vec<i64> = self.instance_metrics_cached.keys().copied().collect();
        ins_ids.push(-1);
        let context = AggregationContext::service(
            ins_ids,
            instance_roles.clone(),
            instance_engine_types.clone(),
        );
        self.aggregate_metrics(&aggr_input, &context)
    }

    fn aggregate_metrics(
        &self,
        metrics_list: &[Vec<Metric>],
        context: &AggregationContext,
    ) -> Vec<Metric> {
        let ins_ids = context.ins_ids.as_deref();
        let mut aggr_input: BTreeMap<String, Vec<(i64, Metric)>> = BTreeMap::new();
        let mut name_order: Vec<String> = Vec::new();
        for (index, metrics) in metrics_list.iter().enumerate() {
            let ins_id = ins_ids
                .and_then(|ids| ids.get(index).copied())
                .unwrap_or(-1);
            for metric in metrics {
                if !aggr_input.contains_key(&metric.name) {
                    name_order.push(metric.name.clone());
                }
                aggr_input
                    .entry(metric.name.clone())
                    .or_default()
                    .push((ins_id, metric.clone()));
            }
        }

        let mut result = Vec::new();
        for name in name_order {
            let mut entries = aggr_input.remove(&name).unwrap_or_default();
            if context.scope == crate::metric::AggregationScope::Service {
                if let Some(roles) = &context.instance_roles {
                    if name == "vllm:time_to_first_token_seconds" {
                        let engine_types =
                            context.instance_engine_types.clone().unwrap_or_default();
                        entries.retain(|(ins_id, _)| {
                            *ins_id == -1
                                || roles.get(ins_id).is_some_and(|role| {
                                    matches!(role.as_str(), "decode" | "union" | "both" | "hybrid")
                                })
                                || (roles.get(ins_id).map(String::as_str) == Some("prefill")
                                    && engine_types
                                        .get(ins_id)
                                        .map(|engine| engine.trim().to_lowercase())
                                        .as_deref()
                                        == Some("vllm"))
                        });
                        if entries.is_empty() {
                            continue;
                        }
                    } else if let Some(role_scope) = registry::get_effective_role_scope(&name) {
                        entries.retain(|(ins_id, _)| {
                            *ins_id == -1
                                || roles.get(ins_id).map(String::as_str) == Some(role_scope)
                                || (role_scope == "decode"
                                    && roles.get(ins_id).is_some_and(|role| {
                                        matches!(role.as_str(), "union" | "both" | "hybrid")
                                    }))
                        });
                        if entries.is_empty() {
                            continue;
                        }
                    }
                }
            }
            let metric_list: Vec<Metric> = entries.into_iter().map(|(_, metric)| metric).collect();
            result.push(self.aggregation_engine.aggregate(&name, &metric_list));
        }
        result
    }
}

fn copy_metric_zero_gauge(metric: &Metric) -> Metric {
    if metric.metric_type != MetricType::Gauge {
        return metric.clone();
    }
    let mut zeroed = metric.copy_metric();
    zeroed.value = vec![0.0; zeroed.value.len()];
    zeroed
}

fn merge_same_name_metrics(metrics_list: Vec<Metric>) -> Vec<Metric> {
    let mut merged: BTreeMap<String, Metric> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for item in metrics_list {
        match merged.get_mut(&item.name) {
            None => {
                order.push(item.name.clone());
                merged.insert(item.name.clone(), item);
            }
            Some(target) => {
                target.label.extend(item.label);
                target.value.extend(item.value);
            }
        }
    }
    order
        .into_iter()
        .filter_map(|name| merged.remove(&name))
        .collect()
}

/// Normalize `metrics_format` (`_normalize_metrics_format`).
///
/// # Errors
/// Returns an error string for an unsupported format.
pub fn normalize_metrics_format(format: &str) -> Result<MetricsFormat, String> {
    let normalized = format.trim().to_lowercase();
    match normalized.as_str() {
        "" | "prom" | METRICS_FORMAT_PROMETHEUS => Ok(MetricsFormat::Prometheus),
        "otel" | METRICS_FORMAT_OPENTELEMETRY => Ok(MetricsFormat::OpenTelemetry),
        _ => Err(format!("Unsupported metrics format: {format}")),
    }
}

/// Clear the cached aggregate for instances that left the available pool.
pub fn clear_inactive_metrics(
    collector: &mut MetricsCollector,
    unavailable: &[(i64, String)],
) -> BTreeMap<String, Vec<Metric>> {
    clear_inactive_metrics_impl(collector, unavailable);
    collector.inactive_instance_metrics_aggregate.clone()
}

fn clear_inactive_metrics_impl(collector: &mut MetricsCollector, unavailable: &[(i64, String)]) {
    let inherited = get_inherited_metric_names();
    let clearing: Vec<(i64, String)> = unavailable
        .iter()
        .filter(|(ins_id, _)| collector.instance_metrics_cached.contains_key(ins_id))
        .cloned()
        .collect();
    if clearing.is_empty() {
        return;
    }

    let mut role_groups: BTreeMap<String, Vec<Vec<Metric>>> = BTreeMap::new();
    for (ins_id, role) in &clearing {
        let Some(metrics) = collector.instance_metrics_cached.get(ins_id) else {
            continue;
        };
        let single: Vec<Metric> = metrics
            .iter()
            .map(|metric| {
                if inherited.contains(&metric.name) {
                    let mut copy = metric.copy_metric();
                    copy.value = vec![0.0; copy.value.len()];
                    copy
                } else {
                    copy_metric_zero_gauge(metric)
                }
            })
            .collect();
        role_groups.entry(role.clone()).or_default().push(single);
    }

    for (role, metric_lists) in role_groups {
        let mut aggr_input = metric_lists;
        if let Some(existing) = collector.inactive_instance_metrics_aggregate.get(&role) {
            aggr_input.push(existing.clone());
        }
        let aggregate = collector
            .aggregation_engine
            .aggregate_metrics_with_default_context(&aggr_input);
        collector
            .inactive_instance_metrics_aggregate
            .insert(role, aggregate);
    }
    for (ins_id, _) in clearing {
        collector.instance_metrics_cached.remove(&ins_id);
    }
}

fn default_clock() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

impl SemanticAggregationEngine {
    fn aggregate_metrics_with_default_context(&self, metrics_list: &[Vec<Metric>]) -> Vec<Metric> {
        let mut name_order: Vec<String> = Vec::new();
        let mut grouped: BTreeMap<String, Vec<Metric>> = BTreeMap::new();
        for metrics in metrics_list {
            for metric in metrics {
                if !grouped.contains_key(&metric.name) {
                    name_order.push(metric.name.clone());
                }
                grouped
                    .entry(metric.name.clone())
                    .or_default()
                    .push(metric.clone());
            }
        }
        name_order
            .into_iter()
            .filter_map(|name| {
                let list = grouped.remove(&name)?;
                Some(self.aggregate(&name, &list))
            })
            .collect()
    }
}

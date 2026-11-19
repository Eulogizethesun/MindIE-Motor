// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Metric semantic taxonomy and registry (`metric_registry.py`).
//!
//! Unknown metrics fall back to Prometheus-type defaults (gauge→sum,
//! counter→sum, histogram→merge).

/// Semantic category — drives the aggregation strategy and post-processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricSemantic {
    /// Sum across sources.
    Counter,
    /// Sum across sources.
    StateGauge,
    /// Sum across sources.
    QueueGauge,
    /// Sum across sources.
    ThroughputCounter,
    /// Sum across sources.
    RatioNumerator,
    /// Sum across sources.
    RatioDenominator,
    /// Max across sources.
    HotspotResourceGauge,
    /// Max across sources.
    OccupancyMetric,
    /// Mean across sources.
    ResourceUtilizationGauge,
    /// Mean across sources.
    CacheMetric,
    /// Passthrough (pick first).
    MetadataGauge,
    /// Histogram merge + quantile post-processing.
    HistogramLatency,
    /// Histogram merge + quantile post-processing.
    SlaMetric,
}

impl MetricSemantic {
    /// Semantic wire name (`MetricSemantic.value`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Counter => "counter",
            Self::StateGauge => "state_gauge",
            Self::QueueGauge => "queue_gauge",
            Self::ThroughputCounter => "throughput_counter",
            Self::RatioNumerator => "ratio_numerator",
            Self::RatioDenominator => "ratio_denominator",
            Self::HotspotResourceGauge => "hotspot_resource_gauge",
            Self::OccupancyMetric => "occupancy_metric",
            Self::ResourceUtilizationGauge => "resource_utilization_gauge",
            Self::CacheMetric => "cache_metric",
            Self::MetadataGauge => "metadata_gauge",
            Self::HistogramLatency => "histogram_latency",
            Self::SlaMetric => "sla_metric",
        }
    }

    /// Whether histograms with this semantic get quantile post-processing.
    #[must_use]
    pub const fn emits_quantiles(self) -> bool {
        matches!(self, Self::HistogramLatency | Self::SlaMetric)
    }
}

/// Configuration binding a metric name to its semantic, role scope and
/// post-processing hints.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricSemanticConfig {
    /// Semantic category.
    pub semantic: MetricSemantic,
    /// SERVICE-scope only: `"prefill"`, `"decode"`, or `None`.
    pub role_scope: Option<&'static str>,
    /// Quantile metadata (`{"quantiles": [...]}` in Python).
    pub quantiles: Option<&'static [f64]>,
}

impl MetricSemanticConfig {
    const fn new(semantic: MetricSemantic) -> Self {
        Self {
            semantic,
            role_scope: None,
            quantiles: None,
        }
    }

    const fn quantiles(
        semantic: MetricSemantic,
        role_scope: Option<&'static str>,
        quantiles: &'static [f64],
    ) -> Self {
        Self {
            semantic,
            role_scope,
            quantiles: Some(quantiles),
        }
    }
}

/// Derived ratio metric: `name = numerator_total / denominator_total`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RatioPair {
    /// Output metric name.
    pub name: &'static str,
    /// HELP text.
    pub help: &'static str,
    /// Numerator family.
    pub numerator: &'static str,
    /// Denominator family.
    pub denominator: &'static str,
}

const DEFAULT_QUANTILES: &[f64] = &[0.5, 0.95, 0.99];

/// The 2025-era vLLM / process / coordinator registry (`_VLLM_METRIC_REGISTRY`).
pub static REGISTRY: &[(&str, MetricSemanticConfig)] = &[
    (
        "vllm:time_to_first_token_seconds",
        MetricSemanticConfig::quantiles(
            MetricSemantic::SlaMetric,
            Some("decode"),
            DEFAULT_QUANTILES,
        ),
    ),
    (
        "vllm:time_per_output_token_seconds",
        MetricSemanticConfig::quantiles(
            MetricSemantic::SlaMetric,
            Some("decode"),
            DEFAULT_QUANTILES,
        ),
    ),
    (
        "vllm:e2e_request_latency_seconds",
        MetricSemanticConfig::quantiles(
            MetricSemantic::HistogramLatency,
            Some("decode"),
            DEFAULT_QUANTILES,
        ),
    ),
    (
        "vllm:request_queue_time_seconds",
        MetricSemanticConfig::quantiles(MetricSemantic::HistogramLatency, None, DEFAULT_QUANTILES),
    ),
    (
        "vllm:request_prefill_time_seconds",
        MetricSemanticConfig::quantiles(
            MetricSemantic::HistogramLatency,
            Some("prefill"),
            DEFAULT_QUANTILES,
        ),
    ),
    (
        "vllm:request_decode_time_seconds",
        MetricSemanticConfig::new(MetricSemantic::HistogramLatency),
    ),
    (
        "vllm:request_params_n",
        MetricSemanticConfig::new(MetricSemantic::HistogramLatency),
    ),
    (
        "vllm:request_params_max_tokens",
        MetricSemanticConfig::new(MetricSemantic::HistogramLatency),
    ),
    (
        "vllm:num_requests_waiting",
        MetricSemanticConfig::new(MetricSemantic::QueueGauge),
    ),
    (
        "vllm:num_requests_running",
        MetricSemanticConfig::new(MetricSemantic::StateGauge),
    ),
    (
        "vllm:num_requests_swapped",
        MetricSemanticConfig::new(MetricSemantic::StateGauge),
    ),
    (
        "vllm:kv_cache_usage_perc",
        MetricSemanticConfig::new(MetricSemantic::CacheMetric),
    ),
    (
        "vllm:gpu_cache_usage_perc",
        MetricSemanticConfig::new(MetricSemantic::CacheMetric),
    ),
    (
        "vllm:cpu_cache_usage_perc",
        MetricSemanticConfig::new(MetricSemantic::CacheMetric),
    ),
    (
        "vllm:prefix_cache_queries_total",
        MetricSemanticConfig::new(MetricSemantic::RatioDenominator),
    ),
    (
        "vllm:prefix_cache_hits_total",
        MetricSemanticConfig::new(MetricSemantic::RatioNumerator),
    ),
    (
        "vllm:gpu_prefix_cache_queries_total",
        MetricSemanticConfig::new(MetricSemantic::RatioDenominator),
    ),
    (
        "vllm:gpu_prefix_cache_hits_total",
        MetricSemanticConfig::new(MetricSemantic::RatioNumerator),
    ),
    (
        "vllm:prompt_tokens_total",
        MetricSemanticConfig::new(MetricSemantic::ThroughputCounter),
    ),
    (
        "vllm:generation_tokens_total",
        MetricSemanticConfig::new(MetricSemantic::ThroughputCounter),
    ),
    (
        "vllm:new_tokens_total",
        MetricSemanticConfig::new(MetricSemantic::ThroughputCounter),
    ),
    (
        "vllm:request_success_total",
        MetricSemanticConfig::new(MetricSemantic::Counter),
    ),
    (
        "vllm:num_preemptions_total",
        MetricSemanticConfig::new(MetricSemantic::Counter),
    ),
    (
        "vllm:num_requests_running_max",
        MetricSemanticConfig::new(MetricSemantic::HotspotResourceGauge),
    ),
    (
        "vllm:kv_cache_usage_perc_max",
        MetricSemanticConfig::new(MetricSemantic::HotspotResourceGauge),
    ),
    (
        "process_virtual_memory_bytes",
        MetricSemanticConfig::new(MetricSemantic::ResourceUtilizationGauge),
    ),
    (
        "process_resident_memory_bytes",
        MetricSemanticConfig::new(MetricSemantic::ResourceUtilizationGauge),
    ),
    (
        "process_open_fds",
        MetricSemanticConfig::new(MetricSemantic::StateGauge),
    ),
    (
        "process_max_fds",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "process_cpu_seconds_total",
        MetricSemanticConfig::new(MetricSemantic::Counter),
    ),
    (
        "process_start_time_seconds",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "python_info",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "python_gc_objects_collected_total",
        MetricSemanticConfig::new(MetricSemantic::Counter),
    ),
    (
        "python_gc_objects_uncollectable_total",
        MetricSemanticConfig::new(MetricSemantic::Counter),
    ),
    (
        "python_gc_collections_total",
        MetricSemanticConfig::new(MetricSemantic::Counter),
    ),
    (
        "motor:active_prefill_workers",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:active_decode_workers",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:inactive_prefill_workers",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:inactive_decode_workers",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:prompt_tokens_per_second",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:generation_tokens_per_second",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:request_rate",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:prefill_utilization",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:decode_utilization",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:prefill_replicas_required",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:decode_replicas_required",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:prefill_capacity_tps",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:decode_capacity_tps",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:prefill_demand_tps",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:decode_demand_tps",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:kv_demand_tokens",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:capacity_calibrated",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:pd_ratio_current",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
    (
        "motor:pd_ratio_suggested",
        MetricSemanticConfig::new(MetricSemantic::MetadataGauge),
    ),
];

/// Ratio pairs derived during post-processing (`_RATIO_PAIRS`).
pub static RATIO_PAIRS: &[RatioPair] = &[RatioPair {
    name: "vllm:prefix_cache_hit_rate",
    help: "Prefix cache hit rate (cached tokens / queried tokens).",
    numerator: "vllm:prefix_cache_hits_total",
    denominator: "vllm:prefix_cache_queries_total",
}];

/// `_CREATED_SUFFIX`.
pub const CREATED_SUFFIX: &str = "_created";

/// Look up semantic config; returns `None` for unknown metrics (the engine
/// falls back by Prometheus type). `*_created` timestamps are metadata gauges.
#[must_use]
pub fn get_semantic(metric_name: &str) -> Option<MetricSemanticConfig> {
    if metric_name.ends_with(CREATED_SUFFIX) {
        return Some(MetricSemanticConfig::new(MetricSemantic::MetadataGauge));
    }
    REGISTRY
        .iter()
        .find(|(name, _)| *name == metric_name)
        .map(|(_, config)| config.clone())
}

/// Configured role scope for a metric, if any.
#[must_use]
pub fn get_effective_role_scope(metric_name: &str) -> Option<&'static str> {
    get_semantic(metric_name).and_then(|config| config.role_scope)
}

/// Whether the family is a `*_created` timestamp gauge.
#[must_use]
pub fn is_created_metric(metric_name: &str) -> bool {
    metric_name.ends_with(CREATED_SUFFIX)
}

/// Registered ratio pairs.
#[must_use]
pub fn get_ratio_pairs() -> &'static [RatioPair] {
    RATIO_PAIRS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn created_metrics_are_metadata_gauges() {
        let config = get_semantic("vllm:request_success_total_created").expect("created");
        assert_eq!(config.semantic, MetricSemantic::MetadataGauge);
        assert!(is_created_metric("x_created"));
        assert!(!is_created_metric("x"));
    }

    #[test]
    fn role_scope_is_looked_up_from_the_table() {
        assert_eq!(
            get_effective_role_scope("vllm:time_to_first_token_seconds"),
            Some("decode")
        );
        assert_eq!(
            get_effective_role_scope("vllm:request_prefill_time_seconds"),
            Some("prefill")
        );
        assert_eq!(
            get_effective_role_scope("vllm:request_queue_time_seconds"),
            None
        );
        assert_eq!(get_effective_role_scope("unknown:metric"), None);
    }

    #[test]
    fn unknown_metric_has_no_semantic() {
        assert!(get_semantic("not_a_metric").is_none());
        assert_eq!(get_ratio_pairs().len(), 1);
    }
}

// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Semantic-aware aggregation and post-processing (`aggregation_engine.py`).
//!
//! `SemanticAggregationEngine::aggregate` replaces the hardcoded name check in
//! `MetricsCollector._aggregate_single_metric`; `post_process` adds quantile
//! computation, `_created` dropping and ratio derivation.

use std::collections::HashMap;

use crate::metric::{Metric, MetricType};
use crate::registry::{self, MetricSemantic};

/// Default quantiles when a histogram carries no metadata.
pub const DEFAULT_QUANTILES: [f64; 3] = [0.5, 0.95, 0.99];

/// Semantic-aware metric aggregation and post-processing.
#[derive(Debug, Clone, Copy, Default)]
pub struct SemanticAggregationEngine;

impl SemanticAggregationEngine {
    /// Create an engine.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Aggregate a list of same-name metrics using the semantic strategy.
    #[must_use]
    pub fn aggregate(&self, metric_name: &str, metric_list: &[Metric]) -> Metric {
        let Some(first) = metric_list.first() else {
            return Metric::default();
        };
        let config = registry::get_semantic(metric_name);

        let Some(config) = config else {
            // Unknown metric — fall back by Prometheus type.
            if first.metric_type == MetricType::Histogram {
                return Self::aggregate_histogram_merge(metric_list);
            }
            return Self::aggregate_reduce(metric_list, ReduceOp::Sum, 0.0);
        };

        match config.semantic {
            MetricSemantic::ResourceUtilizationGauge | MetricSemantic::CacheMetric => {
                Self::mean_from_reduce(metric_list)
            }
            semantic if semantic.emits_quantiles() => Self::aggregate_histogram_merge(metric_list),
            MetricSemantic::MetadataGauge => first.copy_metric(),
            MetricSemantic::Counter
            | MetricSemantic::StateGauge
            | MetricSemantic::QueueGauge
            | MetricSemantic::ThroughputCounter
            | MetricSemantic::RatioNumerator
            | MetricSemantic::RatioDenominator => {
                Self::aggregate_reduce(metric_list, ReduceOp::Sum, 0.0)
            }
            MetricSemantic::HotspotResourceGauge | MetricSemantic::OccupancyMetric => {
                Self::aggregate_reduce(metric_list, ReduceOp::Max, f64::NEG_INFINITY)
            }
            // Fallback by Prometheus type:
            _ if first.metric_type == MetricType::Histogram => {
                Self::aggregate_histogram_merge(metric_list)
            }
            _ => Self::aggregate_reduce(metric_list, ReduceOp::Sum, 0.0),
        }
    }

    /// Generic label-wise reduction (sum, max, …), preserving first-seen
    /// label order like the Python dict.
    #[must_use]
    pub fn aggregate_reduce(metric_list: &[Metric], op: ReduceOp, initial: f64) -> Metric {
        let first = &metric_list[0];
        let mut order: Vec<String> = Vec::new();
        let mut values: HashMap<String, f64> = HashMap::new();
        for metric in metric_list {
            for (index, label) in metric.label.iter().enumerate() {
                let value = metric.value.get(index).copied().unwrap_or(0.0);
                match values.get_mut(label) {
                    Some(current) => *current = op.apply(*current, value),
                    None => {
                        order.push(label.clone());
                        values.insert(label.clone(), op.apply(initial, value));
                    }
                }
            }
        }
        let value = order
            .iter()
            .map(|label| values.get(label).copied().unwrap_or(0.0))
            .collect();
        Metric {
            name: first.name.clone(),
            help: first.help.clone(),
            metric_type: first.metric_type,
            label: order,
            value,
        }
    }

    /// Arithmetic mean: sum all then divide by count.
    #[must_use]
    pub fn mean_from_reduce(metric_list: &[Metric]) -> Metric {
        let mut result = Self::aggregate_reduce(metric_list, ReduceOp::Sum, 0.0);
        let count = metric_list.len() as f64;
        if metric_list.len() > 1 {
            for value in &mut result.value {
                *value /= count;
            }
        }
        result
    }

    /// Merge histogram buckets by summing per-`le` counts, counts and sums.
    #[must_use]
    pub fn aggregate_histogram_merge(metric_list: &[Metric]) -> Metric {
        let first = &metric_list[0];
        let mut buckets: HashMap<String, f64> = HashMap::new();
        let mut counts: HashMap<String, f64> = HashMap::new();
        let mut sums: HashMap<String, f64> = HashMap::new();
        let mut bucket_order: Vec<String> = Vec::new();
        let mut count_order: Vec<String> = Vec::new();
        let mut sum_order: Vec<String> = Vec::new();

        for metric in metric_list {
            for (index, label) in metric.label.iter().enumerate() {
                let value = metric.value.get(index).copied().unwrap_or(0.0);
                if label.contains("_bucket{") {
                    *buckets.entry(label.clone()).or_insert(0.0) += value;
                    if !bucket_order.iter().any(|item| item == label) {
                        bucket_order.push(label.clone());
                    }
                } else if label.contains("_count{") || label.ends_with("_count") {
                    *counts.entry(label.clone()).or_insert(0.0) += value;
                    if !count_order.iter().any(|item| item == label) {
                        count_order.push(label.clone());
                    }
                } else if label.contains("_sum{") || label.ends_with("_sum") {
                    *sums.entry(label.clone()).or_insert(0.0) += value;
                    if !sum_order.iter().any(|item| item == label) {
                        sum_order.push(label.clone());
                    }
                }
            }
        }

        bucket_order.sort_by(|left, right| {
            bucket_le_value(left)
                .partial_cmp(&bucket_le_value(right))
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let mut labels = bucket_order;
        labels.extend(count_order);
        labels.extend(sum_order);
        let values = labels
            .iter()
            .map(|label| {
                buckets
                    .get(label)
                    .or_else(|| counts.get(label))
                    .or_else(|| sums.get(label))
                    .copied()
                    .unwrap_or(0.0)
            })
            .collect();
        Metric {
            name: first.name.clone(),
            help: first.help.clone(),
            metric_type: first.metric_type,
            label: labels,
            value: values,
        }
    }

    /// Post-process aggregated metrics:
    ///
    /// 1. drop `_created` timestamp gauges;
    /// 2. compute quantile gauges and the mean from histogram families;
    /// 3. derive ratio metrics (e.g. cache hit rate).
    #[must_use]
    pub fn post_process(&self, aggregate: Vec<Metric>) -> Vec<Metric> {
        let mut result: Vec<Metric> = Vec::new();
        let mut metric_map: HashMap<String, Metric> = HashMap::new();

        for metric in aggregate {
            if registry::is_created_metric(&metric.name) {
                continue;
            }
            let config = registry::get_semantic(&metric.name);
            if let Some(config) = config {
                if config.semantic.emits_quantiles() {
                    let quantiles = config.quantiles.unwrap_or(&DEFAULT_QUANTILES);
                    let derived = self.compute_histogram_quantiles(&metric, quantiles);
                    metric_map.insert(metric.name.clone(), metric.clone());
                    result.push(metric);
                    result.extend(derived);
                    continue;
                }
            }
            metric_map.insert(metric.name.clone(), metric.clone());
            result.push(metric);
        }

        for pair in registry::get_ratio_pairs() {
            if let Some(ratio) = derive_ratio(pair, &metric_map) {
                result.push(ratio);
            }
        }

        result
    }

    /// Extract the non-suffix label group key for a histogram label.
    #[must_use]
    pub fn histogram_label_group_key(label: &str, metric_name: &str) -> String {
        let mut rest = label.get(metric_name.len()..).unwrap_or("").to_string();
        for suffix in ["_bucket", "_count", "_sum"] {
            if let Some(stripped) = rest.strip_prefix(suffix) {
                rest = stripped.to_string();
                break;
            }
        }
        rest = strip_le_label(&rest);
        rest = rest.trim().replace("{}", "");
        rest = rest.replace(",}", "}");
        rest.replace("{,", "{")
    }

    /// Parse a histogram metric into per-label-set bucket lists keyed by the
    /// non-`le` label group.
    #[must_use]
    pub fn parse_histogram_buckets(metric: &Metric) -> Option<Vec<Vec<(f64, f64)>>> {
        if metric.metric_type != MetricType::Histogram {
            return None;
        }

        let mut order: Vec<String> = Vec::new();
        let mut groups: HashMap<String, Vec<(f64, f64)>> = HashMap::new();
        for (index, label) in metric.label.iter().enumerate() {
            if !label.contains("_bucket") {
                continue;
            }
            let Some(le_str) = find_le_label(label) else {
                continue;
            };
            let upper = if le_str == "+Inf" {
                f64::INFINITY
            } else {
                match le_str.parse::<f64>() {
                    Ok(value) => value,
                    Err(_) => continue,
                }
            };
            let key = Self::histogram_label_group_key(label, &metric.name);
            if !groups.contains_key(&key) {
                order.push(key.clone());
            }
            groups
                .entry(key)
                .or_default()
                .push((upper, metric.value.get(index).copied().unwrap_or(0.0)));
        }

        if groups.is_empty() {
            return None;
        }
        let mut result = Vec::with_capacity(order.len());
        for key in order {
            let mut buckets = groups.remove(&key).unwrap_or_default();
            buckets.sort_by(|left, right| {
                left.0
                    .partial_cmp(&right.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            result.push(buckets);
        }
        Some(result)
    }

    /// Prometheus `histogram_quantile`: linear interpolation from bucket counts.
    #[must_use]
    pub fn histogram_quantile(q: f64, buckets: &[(f64, f64)]) -> f64 {
        if buckets.is_empty() || !(0.0..=1.0).contains(&q) {
            return f64::NAN;
        }
        let total = buckets[buckets.len() - 1].1;
        if total <= 0.0 {
            return f64::NAN;
        }

        let target = q * total;
        let mut prev_bound = 0.0;
        let mut prev_count = 0.0;
        for (upper, cumulative) in buckets {
            if *cumulative < target {
                prev_bound = *upper;
                prev_count = *cumulative;
                continue;
            }
            if upper.is_infinite() {
                return prev_bound;
            }
            if *cumulative == prev_count {
                return *upper;
            }
            let fraction = (target - prev_count) / (*cumulative - prev_count);
            return prev_bound + fraction * (*upper - prev_bound);
        }
        f64::NAN
    }

    /// Compute quantile and mean gauges from a merged histogram.
    #[must_use]
    pub fn compute_histogram_quantiles(&self, metric: &Metric, quantiles: &[f64]) -> Vec<Metric> {
        let Some(buckets_by_base) = Self::parse_histogram_buckets(metric) else {
            return Vec::new();
        };
        // Bucket groups and their base labels are recovered together so the
        // Python `dict` key (the group label) stays available.
        let base_labels = histogram_group_labels(metric);
        let mut sum_by_group: HashMap<String, f64> = HashMap::new();
        let mut count_by_group: HashMap<String, f64> = HashMap::new();
        for (index, label) in metric.label.iter().enumerate() {
            let key = Self::histogram_label_group_key(label, &metric.name);
            if label.contains("_sum") {
                sum_by_group.insert(key, metric.value.get(index).copied().unwrap_or(0.0));
            } else if label.contains("_count") {
                count_by_group.insert(key, metric.value.get(index).copied().unwrap_or(0.0));
            }
        }

        let mut result: Vec<Metric> = Vec::new();
        for (position, buckets) in buckets_by_base.iter().enumerate() {
            let base_label = base_labels.get(position).cloned().unwrap_or_default();
            let total_sum = sum_by_group.get(&base_label).copied().unwrap_or(0.0);
            let total_count = count_by_group.get(&base_label).copied().unwrap_or(0.0);
            let mean_val = if total_count > 0.0 {
                total_sum / total_count
            } else {
                f64::NAN
            };
            let mean_name = format!("{}_mean", metric.name);
            let mean_label = if base_label.contains('{') {
                format!("{mean_name}{base_label}")
            } else {
                mean_name.clone()
            };
            result.push(Metric {
                name: mean_name,
                help: format!("Computed mean from {}", metric.name),
                metric_type: MetricType::Gauge,
                label: vec![mean_label],
                value: vec![mean_val],
            });
            for q in quantiles {
                let q_value = Self::histogram_quantile(*q, buckets);
                let q_name = format!("{}_p{}", metric.name, (q * 100.0) as i64);
                let q_label = if base_label.contains('{') {
                    format!(
                        "{q_name}{}",
                        base_label.replace('{', &format!("{{quantile=\"{q}\","))
                    )
                } else {
                    format!("{q_name}{{quantile=\"{q}\"}}")
                };
                result.push(Metric {
                    name: q_name,
                    help: format!(
                        "Computed p{} quantile from {}",
                        (q * 100.0) as i64,
                        metric.name
                    ),
                    metric_type: MetricType::Gauge,
                    label: vec![q_label],
                    value: vec![q_value],
                });
            }
        }
        result
    }
}

/// Reduction operation for [`SemanticAggregationEngine::aggregate_reduce`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReduceOp {
    /// `a + b`.
    Sum,
    /// `max(a, b)`.
    Max,
}

impl ReduceOp {
    /// Apply the operation.
    #[must_use]
    pub fn apply(self, left: f64, right: f64) -> f64 {
        match self {
            Self::Sum => left + right,
            Self::Max => {
                if left > right {
                    left
                } else {
                    right
                }
            }
        }
    }
}

/// Derive `numerator / denominator`, clamped to `[0, 1]`.
#[must_use]
pub fn derive_ratio(
    pair: &registry::RatioPair,
    metric_map: &HashMap<String, Metric>,
) -> Option<Metric> {
    let numerator = metric_map.get(pair.numerator)?;
    let denominator = metric_map.get(pair.denominator)?;
    let numerator_total: f64 = numerator.value.iter().sum();
    let denominator_total: f64 = denominator.value.iter().sum();
    let ratio = if denominator_total == 0.0 {
        0.0
    } else {
        (numerator_total / denominator_total).min(1.0)
    };
    Some(Metric {
        name: pair.name.to_string(),
        help: pair.help.to_string(),
        metric_type: MetricType::Gauge,
        label: vec![pair.name.to_string()],
        value: vec![ratio],
    })
}

/// `_BUCKET_LE_RE` equivalent: value of an `le="…"` label, `+Inf` → infinity.
fn bucket_le_value(label: &str) -> f64 {
    match find_le_label(label) {
        // `std` parses both "+Inf" and finite bucket bounds.
        Some(text) => text.parse::<f64>().unwrap_or(f64::INFINITY),
        None => f64::INFINITY,
    }
}

/// Extract the raw `le="…"` value from a label row.
#[must_use]
pub fn find_le_label(label: &str) -> Option<&str> {
    let start = label.find("le=\"")? + 4;
    let rest = &label[start..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

/// Mirror of `re.sub(r'\ble="[^"]*",?\s*', "", rest)`.
fn strip_le_label(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(position) = rest.find("le=\"") {
        // `\b` before `le`: the preceding character must not be a word char.
        let boundary_ok = position == 0
            || !rest[..position]
                .chars()
                .next_back()
                .is_some_and(|ch| ch.is_alphanumeric() || ch == '_');
        if !boundary_ok {
            output.push_str(&rest[..position + 3]);
            rest = &rest[position + 3..];
            continue;
        }
        output.push_str(&rest[..position]);
        let after = &rest[position + 4..];
        let Some(end) = after.find('"') else {
            output.push_str(&rest[position..]);
            return output;
        };
        let mut cursor = position + 4 + end + 1;
        if rest[cursor..].starts_with(',') {
            cursor += 1;
        }
        while rest[cursor..].starts_with([' ', '\t', '\n', '\r']) {
            cursor += 1;
        }
        rest = &rest[cursor..];
    }
    output.push_str(rest);
    output
}

/// Base label per histogram bucket group, in the same order as
/// [`SemanticAggregationEngine::parse_histogram_buckets`].
fn histogram_group_labels(metric: &Metric) -> Vec<String> {
    let mut order: Vec<String> = Vec::new();
    for label in &metric.label {
        if !label.contains("_bucket") {
            continue;
        }
        if find_le_label(label).is_none() {
            continue;
        }
        let key = SemanticAggregationEngine::histogram_label_group_key(label, &metric.name);
        if !order.iter().any(|item| item == &key) {
            order.push(key);
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gauge(name: &str, labels: &[&str], values: &[f64]) -> Metric {
        Metric {
            name: name.to_string(),
            help: String::new(),
            metric_type: MetricType::Gauge,
            label: labels.iter().map(|item| (*item).to_string()).collect(),
            value: values.to_vec(),
        }
    }

    #[test]
    fn sum_reduce_keeps_first_seen_label_order() {
        let engine = SemanticAggregationEngine::new();
        let merged = engine.aggregate(
            "vllm:pending",
            &[
                gauge("vllm:pending", &["a", "b"], &[1.0, 2.0]),
                gauge("vllm:pending", &["b", "c"], &[3.0, 4.0]),
            ],
        );
        assert_eq!(merged.label, vec!["a", "b", "c"]);
        assert_eq!(merged.value, vec![1.0, 5.0, 4.0]);
    }

    #[test]
    fn histogram_merge_sorts_inf_last_and_keeps_count_sum() {
        let histogram = Metric {
            name: "h".to_string(),
            help: "h".to_string(),
            metric_type: MetricType::Histogram,
            label: vec![
                "h_bucket{le=\"+Inf\"}".to_string(),
                "h_bucket{le=\"1\"}".to_string(),
                "h_count".to_string(),
                "h_sum".to_string(),
            ],
            value: vec![4.0, 1.0, 4.0, 9.0],
        };
        let merged = SemanticAggregationEngine::aggregate_histogram_merge(&[histogram]);
        assert_eq!(
            merged.label,
            vec![
                "h_bucket{le=\"1\"}",
                "h_bucket{le=\"+Inf\"}",
                "h_count",
                "h_sum"
            ]
        );
        assert_eq!(merged.value, vec![1.0, 4.0, 4.0, 9.0]);
    }

    #[test]
    fn quantiles_are_nan_when_empty_and_interpolate_otherwise() {
        assert!(SemanticAggregationEngine::histogram_quantile(0.5, &[]).is_nan());
        assert!(SemanticAggregationEngine::histogram_quantile(
            0.5,
            &[(1.0, 0.0), (f64::INFINITY, 0.0)]
        )
        .is_nan());
        let buckets = [(1.0, 2.0), (2.0, 4.0), (f64::INFINITY, 4.0)];
        assert!((SemanticAggregationEngine::histogram_quantile(0.5, &buckets) - 1.0).abs() < 1e-12);
        assert!((SemanticAggregationEngine::histogram_quantile(1.0, &buckets) - 2.0).abs() < 1e-12);
    }

    #[test]
    fn ratio_is_clamped_to_one() {
        let pair = registry::RatioPair {
            name: "rate",
            help: "rate",
            numerator: "num",
            denominator: "den",
        };
        let mut map = HashMap::new();
        map.insert("num".to_string(), gauge("num", &["num"], &[6.0]));
        map.insert("den".to_string(), gauge("den", &["den"], &[4.0]));
        let ratio = derive_ratio(&pair, &map).expect("ratio");
        assert_eq!(ratio.value, vec![1.0]);
        assert!(derive_ratio(
            &pair,
            &HashMap::from([("num".to_string(), gauge("num", &["num"], &[6.0]))])
        )
        .is_none());
    }
}

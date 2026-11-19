// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Prometheus text parsing / rendering (`metrics_collector.py`).
//!
//! The float renderer mirrors CPython's `str(float)`: shortest round-trip
//! digits, fixed notation for `-4 <= exp10 < 16`, otherwise scientific
//! notation with a signed exponent of at least two digits.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use motor_types::{Metric, MetricType};
use regex::Regex;
use serde_json::{Map, Value};

use crate::hpa::get_hpa_alias;

/// Structural parse failure (bad HELP/TYPE layout).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// The HELP line was malformed.
    Help,
    /// The TYPE line was malformed or named an unknown type.
    Type,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Help => formatter.write_str("parse metric help failed"),
            Self::Type => formatter.write_str("parse metric type failed"),
        }
    }
}

impl std::error::Error for ParseError {}

fn engine_label_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r#"engine="\d+","#).expect("regex"))
}

fn prom_sample_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r"^([a-zA-Z_:][a-zA-Z0-9_:]*)(?:\{(.*)\})?\s+(\S+)$").expect("regex")
    })
}

pub(crate) fn prom_label_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(r#"([a-zA-Z_][a-zA-Z0-9_]*)="((?:\\.|[^"\\])*)""#).expect("regex")
    })
}

/// Keep only metric families whose name starts with `motor:`.
#[must_use]
pub fn filter_motor_only_metrics(metrics_text: &str) -> String {
    if metrics_text.is_empty() {
        return String::new();
    }
    let mut out = Vec::new();
    let mut keep_family = false;
    for line in metrics_text.lines() {
        let stripped = line.trim_start();
        if stripped.starts_with("# HELP ") || stripped.starts_with("# TYPE ") {
            let parts: Vec<&str> = stripped.split_whitespace().collect();
            let name = parts.get(2).copied().unwrap_or("");
            keep_family = name.starts_with("motor:");
        }
        if keep_family {
            out.push(line);
        }
    }
    out.join("\n")
}

/// Parse Prometheus text into metric families.
///
/// # Errors
/// Returns [`ParseError`] on a structural HELP/TYPE failure; malformed sample
/// lines are skipped per-line (the Python per-line resilience).
pub fn parse_metric_text(metrics_str: &str) -> Result<Vec<Metric>, ParseError> {
    let lines: Vec<&str> = metrics_str
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return Ok(Vec::new());
    }

    let mut metric_array = Vec::new();
    let mut index = 0;
    let count = lines.len();
    while index < count {
        let mut metric = Metric::default();
        if !parse_metric_help(&mut metric, lines[index]) {
            return Err(ParseError::Help);
        }
        index += 1;
        if index >= count || !parse_metric_type(&mut metric, lines[index]) {
            return Err(ParseError::Type);
        }
        index += 1;
        let mut sample_total = 0usize;
        while index < count && !lines[index].starts_with('#') {
            sample_total += 1;
            parse_metric_body_block(&mut metric, lines[index]);
            index += 1;
        }
        if metric.value.is_empty() && sample_total != 0 {
            // Every sample line failed: drop the family.
            continue;
        }
        // An empty family with `sample_total == 0` is HELP/TYPE only
        // (idle / just-started) and is kept.
        metric_array.push(metric);
    }
    Ok(metric_array)
}

/// Parse the `# HELP` line.
pub fn parse_metric_help(metric: &mut Metric, line: &str) -> bool {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() >= 4 && parts[0] == "#" && parts[1] == "HELP" {
        metric.name = parts[2].to_string();
        metric.help = parts[3..].join(" ");
        return true;
    }
    false
}

/// Parse the `# TYPE` line (exactly four whitespace-separated tokens).
pub fn parse_metric_type(metric: &mut Metric, line: &str) -> bool {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() == 4 && parts[0] == "#" && parts[1] == "TYPE" {
        match MetricType::from_string(parts[3]) {
            Some(metric_type) => {
                metric.metric_type = metric_type;
                return true;
            }
            None => return false,
        }
    }
    false
}

/// Parse one sample line; returns whether it was accepted.
pub fn parse_metric_body_block(metric: &mut Metric, line: &str) -> bool {
    // The value is the last whitespace-separated token; `rsplit_once` keeps
    // label values that contain spaces (e.g. `name="prepare input"`).
    let Some((label_part, value_part)) = line.rsplit_once(char::is_whitespace) else {
        return false;
    };
    let Ok(value) = value_part.trim().parse::<f64>() else {
        return false;
    };
    if value < 0.0 && metric.metric_type != MetricType::Gauge {
        return false;
    }
    let label = engine_label_regex().replace_all(label_part, "");
    metric.label.push(label.into_owned());
    metric.value.push(value);
    true
}

/// CPython `str(float)`.
#[must_use]
pub fn python_float_str(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_string();
    }
    if value == f64::INFINITY {
        return "inf".to_string();
    }
    if value == f64::NEG_INFINITY {
        return "-inf".to_string();
    }
    let debug = format!("{value:?}");
    let Some((mantissa, exponent)) = debug.split_once('e') else {
        return debug;
    };
    let (sign, digits) = match exponent.strip_prefix('-') {
        Some(digits) => ("-", digits.to_string()),
        None => ("+", exponent.to_string()),
    };
    let padded = if digits.len() < 2 {
        format!("0{digits}")
    } else {
        digits
    };
    format!("{mantissa}e{sign}{padded}")
}

/// Render one metric value (`_metric_value_str`).
#[must_use]
pub fn metric_value_str(value: f64) -> String {
    if value.is_nan() {
        return "Nan".to_string();
    }
    if value == f64::INFINITY {
        return "+Inf".to_string();
    }
    if value == f64::NEG_INFINITY {
        return "-Inf".to_string();
    }
    python_float_str(value)
}

/// Metrics whose Python values are `int` (worker counts) and therefore render
/// without a `.0` suffix. Every other computed value is a `float` in the
/// reference implementation; parsed samples are always floats.
pub static INTEGER_RENDERED_METRICS: &[&str] = &[
    "motor:active_prefill_workers",
    "motor:active_decode_workers",
    "motor:inactive_prefill_workers",
    "motor:inactive_decode_workers",
];

/// Render one sample value, preserving the reference's int/float distinction.
#[must_use]
pub fn format_family_value(name: &str, value: f64) -> String {
    if INTEGER_RENDERED_METRICS.contains(&name)
        && value.is_finite()
        && value.fract() == 0.0
        && value.abs() < 9_007_199_254_740_992.0
    {
        return format!("{}", value as i64);
    }
    metric_value_str(value)
}

/// Render one metric family's sample lines.
#[must_use]
pub fn format_metric_samples(item: &Metric) -> Vec<String> {
    if item.label.is_empty() || item.value.is_empty() {
        return vec![format!("{} 0", item.name)];
    }
    item.label
        .iter()
        .enumerate()
        .map(|(index, label)| {
            format!(
                "{label} {}",
                format_family_value(&item.name, item.value.get(index).copied().unwrap_or(0.0))
            )
        })
        .collect()
}

/// Render a metric list as Prometheus text, including HPA aliases.
#[must_use]
pub fn format_prometheus(aggregate: &[Metric]) -> String {
    let mut lines: Vec<String> = Vec::new();
    for item in aggregate {
        lines.push(format!("# HELP {} {}", item.name, item.help));
        lines.push(format!(
            "# TYPE {} {}",
            item.name,
            item.metric_type.as_str()
        ));
        let sample_lines = format_metric_samples(item);
        lines.extend(sample_lines.iter().cloned());
        if let Some(alias) = get_hpa_alias(&item.name) {
            lines.push(format!("# HELP {alias} {} (HPA alias)", item.help));
            lines.push(format!("# TYPE {alias} {}", item.metric_type.as_str()));
            for sample in &sample_lines {
                lines.push(format!("{alias}{}", &sample[item.name.len()..]));
            }
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// Inject labels into every sample row of a metric.
#[must_use]
pub fn inject_labels(metric: &Metric, labels: &[(&str, &str)]) -> Metric {
    let extra = labels
        .iter()
        .map(|(key, value)| format!("{key}=\"{value}\""))
        .collect::<Vec<_>>()
        .join(",");
    let mut result = metric.copy_metric();
    result.label = metric
        .label
        .iter()
        .map(|label| {
            if let Some(position) = label.find('{') {
                let mut injected = label.clone();
                injected.insert_str(position + 1, &format!("{extra},"));
                injected
            } else {
                format!("{label}{{{extra}}}")
            }
        })
        .collect();
    result
}

/// Escape a label value for the Prometheus text exposition format.
#[must_use]
pub fn escape_prometheus_label_value(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('"', "\\\"")
}

/// Base label for an empty (HELP/TYPE-only) family.
#[must_use]
pub fn empty_family_base_label(name: &str, model_name: &str) -> String {
    if model_name.is_empty() {
        name.to_string()
    } else {
        format!(
            "{name}{{model_name=\"{}\"}}",
            escape_prometheus_label_value(model_name)
        )
    }
}

/// Prepend dimension labels to a sample row (dimension labels come first).
#[must_use]
pub fn prepend_dim_labels(label_str: &str, dim_labels: &str) -> String {
    let Some(position) = label_str.find('{') else {
        return format!("{label_str}{{{dim_labels}}}");
    };
    let (name_part, rest) = label_str.split_at(position);
    let rest = &rest[1..];
    if rest == "}" {
        format!("{name_part}{{{dim_labels}}}")
    } else {
        format!("{name_part}{{{dim_labels},{rest}")
    }
}

/// One family's accumulated sample lines, keyed by a deterministic sort key.
#[derive(Debug, Default)]
pub struct MetricGroup<K: Ord> {
    /// HELP text.
    pub help: String,
    /// TYPE.
    pub metric_type: MetricType,
    /// `(sort key, rendered line)` pairs.
    pub lines: Vec<(K, String)>,
}

/// Render families in name order, lines in key order; empty families expose `0`.
#[must_use]
pub fn emit_metric_groups<K: Ord + Clone>(
    name_to_meta: &BTreeMap<String, MetricGroup<K>>,
) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    for (name, meta) in name_to_meta {
        out_lines.push(format!("# HELP {} {}", name, meta.help));
        out_lines.push(format!("# TYPE {} {}", name, meta.metric_type.as_str()));
        if meta.lines.is_empty() {
            out_lines.push(format!("{name} 0"));
        } else {
            let mut lines = meta.lines.clone();
            lines.sort_by(|left, right| left.0.cmp(&right.0));
            out_lines.extend(lines.into_iter().map(|(_, line)| line));
        }
    }
    if out_lines.is_empty() {
        return String::new();
    }
    let mut text = out_lines.join("\n");
    text.push('\n');
    text
}

/// Convert Prometheus text into the OpenTelemetry JSON shape.
#[must_use]
pub fn format_opentelemetry(prometheus_text: &str) -> Value {
    let mut metrics: BTreeMap<String, Value> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut current_metric = String::new();

    for raw_line in prometheus_text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("# HELP ") {
            let parts: Vec<&str> = rest.splitn(2, char::is_whitespace).collect();
            if parts.len() < 2 {
                continue;
            }
            let name = parts[0];
            current_metric = name.to_string();
            match metrics.get_mut(name) {
                None => {
                    let mut map = Map::new();
                    map.insert("name".to_string(), Value::String(name.to_string()));
                    map.insert(
                        "description".to_string(),
                        Value::String(parts[1].to_string()),
                    );
                    map.insert("unit".to_string(), Value::String(String::new()));
                    map.insert("type".to_string(), Value::String(String::new()));
                    map.insert("dataPoints".to_string(), Value::Array(Vec::new()));
                    metrics.insert(name.to_string(), Value::Object(map));
                    order.push(name.to_string());
                }
                Some(existing) => {
                    if existing
                        .get("description")
                        .and_then(Value::as_str)
                        .is_none_or(str::is_empty)
                    {
                        if let Some(object) = existing.as_object_mut() {
                            object.insert(
                                "description".to_string(),
                                Value::String(parts[1].to_string()),
                            );
                        }
                    }
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("# TYPE ") {
            let parts: Vec<&str> = rest.splitn(2, char::is_whitespace).collect();
            if parts.len() != 2 {
                continue;
            }
            let name = parts[0];
            current_metric = name.to_string();
            match metrics.get_mut(name) {
                None => {
                    let mut map = Map::new();
                    map.insert("name".to_string(), Value::String(name.to_string()));
                    map.insert("description".to_string(), Value::String(String::new()));
                    map.insert("unit".to_string(), Value::String(String::new()));
                    map.insert("type".to_string(), Value::String(parts[1].to_string()));
                    map.insert("dataPoints".to_string(), Value::Array(Vec::new()));
                    metrics.insert(name.to_string(), Value::Object(map));
                    order.push(name.to_string());
                }
                Some(existing) => {
                    if let Some(object) = existing.as_object_mut() {
                        object.insert("type".to_string(), Value::String(parts[1].to_string()));
                    }
                }
            }
            continue;
        }
        let Some(captures) = prom_sample_regex().captures(line) else {
            continue;
        };
        let sample_name = captures
            .get(1)
            .map(|capture| capture.as_str())
            .unwrap_or("");
        let label_text = captures.get(2).map(|capture| capture.as_str());
        let value = captures
            .get(3)
            .map(|capture| capture.as_str())
            .unwrap_or("");
        let metric_name = if current_metric.is_empty() {
            sample_name
        } else {
            current_metric.as_str()
        };
        if !metrics.contains_key(metric_name) {
            let mut map = Map::new();
            map.insert("name".to_string(), Value::String(metric_name.to_string()));
            map.insert("description".to_string(), Value::String(String::new()));
            map.insert("unit".to_string(), Value::String(String::new()));
            map.insert("type".to_string(), Value::String(String::new()));
            map.insert("dataPoints".to_string(), Value::Array(Vec::new()));
            metrics.insert(metric_name.to_string(), Value::Object(map));
            order.push(metric_name.to_string());
        }
        let mut point = Map::new();
        point.insert(
            "sampleName".to_string(),
            Value::String(sample_name.to_string()),
        );
        point.insert(
            "attributes".to_string(),
            Value::Array(parse_prometheus_labels(label_text)),
        );
        point.insert("asDouble".to_string(), Value::String(value.to_string()));
        if let Some(metric) = metrics.get_mut(metric_name) {
            if let Some(data_points) = metric.get_mut("dataPoints").and_then(Value::as_array_mut) {
                data_points.push(Value::Object(point));
            }
        }
    }

    let metrics_json = order
        .iter()
        .filter_map(|name| metrics.get(name).cloned())
        .collect::<Vec<_>>();
    let mut scope = Map::new();
    scope.insert(
        "name".to_string(),
        Value::String("motor.coordinator.metrics".to_string()),
    );
    let mut scope_entry = Map::new();
    scope_entry.insert("scope".to_string(), Value::Object(scope));
    scope_entry.insert("metrics".to_string(), Value::Array(metrics_json));
    let mut resource_entry = Map::new();
    resource_entry.insert(
        "resource".to_string(),
        serde_json::json!({"attributes": []}),
    );
    resource_entry.insert(
        "scopeMetrics".to_string(),
        Value::Array(vec![Value::Object(scope_entry)]),
    );
    serde_json::json!({
        "resourceMetrics": [Value::Object(resource_entry)],
    })
}

fn parse_prometheus_labels(label_text: Option<&str>) -> Vec<Value> {
    let Some(label_text) = label_text else {
        return Vec::new();
    };
    prom_label_regex()
        .captures_iter(label_text)
        .map(|captures| {
            let key = captures
                .get(1)
                .map(|capture| capture.as_str())
                .unwrap_or("");
            let value = captures
                .get(2)
                .map(|capture| capture.as_str())
                .unwrap_or("");
            serde_json::json!({"key": key, "value": {"stringValue": value}})
        })
        .collect()
}

/// Sum every label value of the metric named `name` (`_sum_metric_values`).
#[must_use]
pub fn sum_metric_values<'a, I>(metrics: I, name: &str) -> Option<f64>
where
    I: IntoIterator<Item = &'a Metric>,
{
    let mut total: Option<f64> = None;
    for metric in metrics {
        if metric.name != name || metric.value.is_empty() {
            continue;
        }
        let sum: f64 = metric.value.iter().sum();
        total = Some(total.unwrap_or(0.0) + sum);
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_float_matches_cpython_notation() {
        let cases = [
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (0.1, "0.1"),
            (1.0 / 3.0, "0.3333333333333333"),
            (1e-5, "1e-05"),
            (1e-4, "0.0001"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1.2345e20, "1.2345e+20"),
        ];
        for (value, expected) in cases {
            assert_eq!(python_float_str(value), expected, "value={value}");
        }
    }

    #[test]
    fn metric_values_map_non_finite_to_prometheus_text() {
        assert_eq!(metric_value_str(f64::NAN), "Nan");
        assert_eq!(metric_value_str(f64::INFINITY), "+Inf");
        assert_eq!(metric_value_str(f64::NEG_INFINITY), "-Inf");
    }

    #[test]
    fn parse_help_type_and_samples() {
        let text = "# HELP h help text\n# TYPE h gauge\nh{a=\"1\"} 2.5\nh{a=\"2\"} -3\n\n";
        let metrics = parse_metric_text(text).expect("parse");
        assert_eq!(metrics.len(), 1);
        assert_eq!(metrics[0].name, "h");
        assert_eq!(metrics[0].help, "help text");
        assert_eq!(metrics[0].metric_type, MetricType::Gauge);
        assert_eq!(metrics[0].label, vec!["h{a=\"1\"}", "h{a=\"2\"}"]);
        assert_eq!(metrics[0].value, vec![2.5, -3.0]);
    }

    #[test]
    fn negative_non_gauge_samples_are_dropped() {
        let text = "# HELP c c\n# TYPE c counter\nc 1\nc -1\nc 3\n";
        let metrics = parse_metric_text(text).expect("parse");
        assert_eq!(metrics[0].value, vec![1.0, 3.0]);
    }

    #[test]
    fn empty_family_is_kept_and_rendered_as_zero() {
        let text = "# HELP idle i\n# TYPE idle gauge\n";
        let metrics = parse_metric_text(text).expect("parse");
        assert_eq!(metrics.len(), 1);
        assert_eq!(format_metric_samples(&metrics[0]), vec!["idle 0"]);
    }

    #[test]
    fn label_injection_and_dim_prepending() {
        let metric = Metric {
            name: "m".to_string(),
            help: String::new(),
            metric_type: MetricType::Gauge,
            label: vec![
                "m{le=\"1\"}".to_string(),
                "m".to_string(),
                "m{}".to_string(),
            ],
            value: vec![1.0, 2.0, 3.0],
        };
        let injected = inject_labels(&metric, &[("instance_id", "3"), ("role", "decode")]);
        assert_eq!(
            injected.label[0],
            "m{instance_id=\"3\",role=\"decode\",le=\"1\"}"
        );
        assert_eq!(injected.label[1], "m{instance_id=\"3\",role=\"decode\"}");
        assert_eq!(injected.label[2], "m{instance_id=\"3\",role=\"decode\",}");
        assert_eq!(
            prepend_dim_labels("m{a=\"1\"}", "dp_rank=\"0\""),
            "m{dp_rank=\"0\",a=\"1\"}"
        );
        assert_eq!(prepend_dim_labels("m", "dp_rank=\"0\""), "m{dp_rank=\"0\"}");
        assert_eq!(
            prepend_dim_labels("m{}", "dp_rank=\"0\""),
            "m{dp_rank=\"0\"}"
        );
    }

    #[test]
    fn hpa_alias_is_emitted_next_to_the_canonical_family() {
        let metric = Metric {
            name: "motor:request_rate".to_string(),
            help: "rate".to_string(),
            metric_type: MetricType::Gauge,
            label: vec!["motor:request_rate".to_string()],
            value: vec![2.0],
        };
        let text = format_prometheus(&[metric]);
        assert!(text.contains("# HELP motor_request_rate rate (HPA alias)"));
        assert!(text.contains("motor_request_rate 2.0"));
    }
}

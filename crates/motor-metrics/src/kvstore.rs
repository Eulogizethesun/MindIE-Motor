// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! KV store pool metric synthesis (`metrics_collector.py`).
//!
//! The KV store (Mooncake Master or memcache) exposes raw counters; `/metrics`
//! publishes labeled `kv_store_*` summary families (size / ratio / keys /
//! eviction) plus selected passthrough families under `motor:memcache_` or
//! `motor:mooncake_`.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex::Regex;

use crate::prometheus::{prom_label_regex, python_float_str};

/// Bytes per GB (`1024**3`).
pub const BYTES_PER_GB: f64 = 1_073_741_824.0;

/// KV store family prefix.
pub const KVSTORE_PREFIX: &str = "kv_store_";

/// Mooncake summary prefix.
pub const MOONCAKE_PREFIX: &str = "motor:mooncake_";

/// Raw Mooncake Master families aggregated into the summary.
pub static KVSTORE_METRIC_ALLOWLIST: &[&str] = &[
    "master_allocated_bytes",
    "master_total_capacity_bytes",
    "master_allocated_file_size_bytes",
    "master_total_file_capacity_bytes",
    "master_key_count",
    "master_successful_evictions_total",
    "master_attempted_evictions_total",
];

/// Mooncake passthrough names (absent metrics are simply not emitted).
pub static MOONCAKE_PASSTHROUGH_NAMES: &[&str] = &[
    "master_active_clients",
    "master_put_start_discarded_staging_size",
    "master_evicted_key_count",
    "master_evicted_size_bytes",
    "mem_cache_hit_nums_",
    "file_cache_hit_nums_",
    "valid_get_nums_",
    "total_get_nums_",
];

fn family_help(name: &str) -> Option<&'static str> {
    match name {
        "kv_store_size" => Some("KV store size in GB (layer=cpu|ssd|all, stat=usage|total)"),
        "kv_store_ratio" => Some("KV store used ratio 0-1 (layer=cpu|ssd|all, stat=usage_rate)"),
        "kv_store_keys" => Some("KV store number of stored keys"),
        "kv_store_eviction" => Some("KV store eviction counters (stat=success|attempts)"),
        _ => None,
    }
}

/// Dispatch to the right parser based on the configured backend.
#[must_use]
pub fn filter_kvstore_metrics(raw: &str, backend: &str) -> String {
    if raw.trim().is_empty() {
        return String::new();
    }
    if backend == "memcache" {
        return filter_memcache_metrics(raw);
    }
    filter_mooncake_metrics(raw)
}

/// Emit `<prefix>*` Prometheus text from pre-parsed backend values.
///
/// The eight positional arguments mirror the reference
/// `_emit_kv_store_prometheus` signature verbatim.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn emit_kv_store_prometheus(
    cpu_usage: f64,
    cpu_total: f64,
    ssd_usage: f64,
    ssd_total: f64,
    keys: f64,
    eviction_success: f64,
    eviction_attempts: f64,
    prefix: &str,
) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut emitted_help: Vec<String> = Vec::new();
    emit_layer_size(
        &mut out,
        &mut emitted_help,
        "cpu",
        cpu_usage,
        cpu_total,
        prefix,
    );
    emit_layer_size(
        &mut out,
        &mut emitted_help,
        "ssd",
        ssd_usage,
        ssd_total,
        prefix,
    );
    emit_layer_size(
        &mut out,
        &mut emitted_help,
        "all",
        cpu_usage + ssd_usage,
        cpu_total + ssd_total,
        prefix,
    );
    emit_layer_rate(
        &mut out,
        &mut emitted_help,
        "cpu",
        cpu_usage,
        cpu_total,
        prefix,
    );
    emit_layer_rate(
        &mut out,
        &mut emitted_help,
        "ssd",
        ssd_usage,
        ssd_total,
        prefix,
    );
    emit_layer_rate(
        &mut out,
        &mut emitted_help,
        "all",
        cpu_usage + ssd_usage,
        cpu_total + ssd_total,
        prefix,
    );
    emit_labeled(
        &mut out,
        &mut emitted_help,
        "kv_store_keys",
        keys,
        prefix,
        &[],
    );
    emit_labeled(
        &mut out,
        &mut emitted_help,
        "kv_store_eviction",
        eviction_success,
        prefix,
        &[("stat", "success")],
    );
    emit_labeled(
        &mut out,
        &mut emitted_help,
        "kv_store_eviction",
        eviction_attempts,
        prefix,
        &[("stat", "attempts")],
    );
    if out.is_empty() {
        return String::new();
    }
    let mut text = out.join("\n");
    text.push('\n');
    text
}

fn emit_labeled(
    lines: &mut Vec<String>,
    emitted_help: &mut Vec<String>,
    name: &str,
    value: f64,
    prefix: &str,
    labels: &[(&str, &str)],
) {
    if value < 0.0 {
        return;
    }
    let Some(help_text) = family_help(name) else {
        return;
    };
    let output_name = format!("{prefix}{}", &name[KVSTORE_PREFIX.len()..]);
    if !emitted_help.iter().any(|item| item == &output_name) {
        lines.push(format!("# HELP {output_name} {help_text}"));
        lines.push(format!("# TYPE {output_name} gauge"));
        emitted_help.push(output_name.clone());
    }
    if labels.is_empty() {
        lines.push(format!("{output_name} {}", python_float_str(value)));
    } else {
        let mut sorted = labels.to_vec();
        sorted.sort_by_key(|(key, _)| *key);
        let label_str = sorted
            .iter()
            .map(|(key, label_value)| format!("{key}=\"{label_value}\""))
            .collect::<Vec<_>>()
            .join(",");
        lines.push(format!(
            "{output_name}{{{label_str}}} {}",
            python_float_str(value)
        ));
    }
}

fn emit_layer_size(
    lines: &mut Vec<String>,
    emitted_help: &mut Vec<String>,
    layer: &str,
    usage_bytes: f64,
    total_bytes: f64,
    prefix: &str,
) {
    emit_labeled(
        lines,
        emitted_help,
        "kv_store_size",
        usage_bytes / BYTES_PER_GB,
        prefix,
        &[("layer", layer), ("stat", "usage")],
    );
    emit_labeled(
        lines,
        emitted_help,
        "kv_store_size",
        total_bytes / BYTES_PER_GB,
        prefix,
        &[("layer", layer), ("stat", "total")],
    );
}

fn emit_layer_rate(
    lines: &mut Vec<String>,
    emitted_help: &mut Vec<String>,
    layer: &str,
    usage_bytes: f64,
    total_bytes: f64,
    prefix: &str,
) {
    let usage_rate = if total_bytes > 0.0 {
        usage_bytes / total_bytes
    } else {
        0.0
    };
    emit_labeled(
        lines,
        emitted_help,
        "kv_store_ratio",
        usage_rate,
        prefix,
        &[("layer", layer), ("stat", "usage_rate")],
    );
}

fn labels_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r"\{(.+)\}").expect("regex"))
}

fn sample_value_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        Regex::new(
            r"^([a-zA-Z_:][a-zA-Z0-9_:]*)(?:\{.*\})?\s+([+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?)",
        )
        .expect("regex")
    })
}

fn failures_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| Regex::new(r"^master_.+_failures_total$").expect("regex"))
}

fn filter_memcache_metrics(raw: &str) -> String {
    let mut pass_through: Vec<String> = Vec::new();
    let mut usage: BTreeMap<String, f64> = BTreeMap::new();
    let mut total: BTreeMap<String, f64> = BTreeMap::new();
    let mut keys = 0.0;
    let mut evictions = 0.0;

    for line in raw.lines() {
        let stripped = line.trim();
        if stripped.starts_with("# ") && stripped.contains("memcache_") {
            pass_through.push(stripped.replace("memcache_", "motor:memcache_"));
            continue;
        }
        if stripped.is_empty() || stripped.starts_with('#') {
            continue;
        }
        let Some(sample) = sample_value_regex().captures(stripped) else {
            continue;
        };
        let name = sample.get(1).map(|capture| capture.as_str()).unwrap_or("");
        let value = sample
            .get(2)
            .and_then(|capture| capture.as_str().parse::<f64>().ok())
            .unwrap_or(0.0);
        let labels: BTreeMap<String, String> = labels_regex()
            .captures(stripped)
            .map(|captures| {
                let text = captures
                    .get(1)
                    .map(|capture| capture.as_str())
                    .unwrap_or("");
                prom_label_regex()
                    .captures_iter(text)
                    .map(|capture| {
                        (
                            capture
                                .get(1)
                                .map(|item| item.as_str())
                                .unwrap_or("")
                                .to_string(),
                            capture
                                .get(2)
                                .map(|item| item.as_str())
                                .unwrap_or("")
                                .to_string(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();

        match name {
            "memcache_total_capacity_bytes" => {
                let medium = labels.get("medium").map_or("dram", String::as_str);
                *total.entry(medium.to_string()).or_insert(0.0) += value;
            }
            "memcache_allocated_bytes" => {
                let medium = labels.get("medium").map_or("dram", String::as_str);
                *usage.entry(medium.to_string()).or_insert(0.0) += value;
            }
            "memcache_stored_keys" => keys += value,
            "memcache_evict_operations_total" => evictions += value,
            _ => {}
        }

        let new_name = name.replacen("memcache_", "motor:memcache_", 1);
        pass_through.push(stripped.replacen(name, &new_name, 1));
    }

    let mut out = emit_kv_store_prometheus(
        usage.get("dram").copied().unwrap_or(0.0),
        total.get("dram").copied().unwrap_or(0.0),
        0.0,
        0.0,
        keys,
        evictions,
        0.0,
        KVSTORE_PREFIX,
    );
    if !pass_through.is_empty() {
        out.push('\n');
        out.push_str(&pass_through.join("\n"));
        out.push('\n');
    }
    out
}

fn mooncake_passthrough_name(name: &str) -> Option<String> {
    if !MOONCAKE_PASSTHROUGH_NAMES.contains(&name) && !failures_regex().is_match(name) {
        return None;
    }
    let short = if name == "master_evicted_key_count" {
        "evicted_keys".to_string()
    } else {
        name.strip_prefix("master_")
            .unwrap_or(name)
            .trim_end_matches('_')
            .to_string()
    };
    Some(format!("{MOONCAKE_PREFIX}{short}"))
}

fn filter_mooncake_metrics(raw: &str) -> String {
    let mut values: BTreeMap<String, f64> = BTreeMap::new();
    let mut pass_through: Vec<String> = Vec::new();
    for line in raw.lines() {
        let stripped = line.trim();
        if stripped.is_empty() {
            continue;
        }
        if stripped.starts_with('#') {
            let parts: Vec<&str> = stripped.splitn(4, char::is_whitespace).collect();
            if parts.len() >= 3 && (parts[1] == "HELP" || parts[1] == "TYPE") {
                if let Some(new_name) = mooncake_passthrough_name(parts[2]) {
                    let mut rebuilt = parts.clone();
                    rebuilt[2] = &new_name;
                    pass_through.push(rebuilt.join(" "));
                }
            }
            continue;
        }
        let Some(sample) = sample_value_regex().captures(stripped) else {
            continue;
        };
        let old = sample.get(1).map(|capture| capture.as_str()).unwrap_or("");
        if let Some(new_name) = mooncake_passthrough_name(old) {
            pass_through.push(format!("{new_name}{}", &stripped[old.len()..]));
            continue;
        }
        if !KVSTORE_METRIC_ALLOWLIST.contains(&old) {
            continue;
        }
        let value = sample
            .get(2)
            .and_then(|capture| capture.as_str().parse::<f64>().ok())
            .unwrap_or(0.0);
        *values.entry(old.to_string()).or_insert(0.0) += value;
    }

    let get = |name: &str| values.get(name).copied().unwrap_or(0.0);
    let mut summary = emit_kv_store_prometheus(
        get("master_allocated_bytes"),
        get("master_total_capacity_bytes"),
        get("master_allocated_file_size_bytes"),
        get("master_total_file_capacity_bytes"),
        get("master_key_count"),
        get("master_successful_evictions_total"),
        get("master_attempted_evictions_total"),
        MOONCAKE_PREFIX,
    );
    if !pass_through.is_empty() {
        summary.push('\n');
        summary.push_str(&pass_through.join("\n"));
        summary.push('\n');
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memcache_summary_uses_dram_labels_and_renames_passthrough() {
        let raw = "# HELP memcache_stored_keys stored\n# TYPE memcache_stored_keys gauge\n\
                   memcache_total_capacity_bytes{medium=\"dram\"} 1073741824\n\
                   memcache_allocated_bytes{medium=\"dram\"} 536870912\n\
                   memcache_stored_keys 3\n\
                   memcache_evict_operations_total 4\n";
        let out = filter_kvstore_metrics(raw, "memcache");
        assert!(out.contains("kv_store_keys 3.0"));
        assert!(out.contains("kv_store_eviction{stat=\"success\"} 4.0"));
        assert!(out.contains("kv_store_size{layer=\"cpu\",stat=\"total\"} 1.0"));
        assert!(out.contains("kv_store_ratio{layer=\"cpu\",stat=\"usage_rate\"} 0.5"));
        assert!(out.contains("# HELP motor:memcache_stored_keys stored"));
    }

    #[test]
    fn mooncake_summary_and_failures_passthrough() {
        let raw = "master_allocated_bytes 1073741824\n\
                   master_total_capacity_bytes 2147483648\n\
                   master_key_count 7\n\
                   master_evicted_key_count 2\n\
                   master_get_failures_total 5\n";
        let out = filter_kvstore_metrics(raw, "mooncake");
        assert!(out.contains("# HELP motor:mooncake_size KV store size in GB"));
        assert!(out.contains("motor:mooncake_size{layer=\"cpu\",stat=\"usage\"} 1.0"));
        assert!(out.contains("motor:mooncake_keys 7.0"));
        assert!(out.contains("motor:mooncake_evicted_keys 2"));
        assert!(out.contains("motor:mooncake_get_failures_total 5"));
    }

    #[test]
    fn negative_values_are_not_emitted() {
        let out = emit_kv_store_prometheus(-1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, KVSTORE_PREFIX);
        assert!(!out.contains("kv_store_size{layer=\"cpu\",stat=\"usage\"}"));
    }
}

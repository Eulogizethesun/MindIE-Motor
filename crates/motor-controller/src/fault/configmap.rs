// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! ConfigMap parsing for the fault-evidence layer (p9).
//!
//! Mirrors `motor/controller/fault_tolerance/k8s/configmap_parser.py`. Two key
//! generations are accepted: the old `huawei.com/Ascend910-*` names and the new
//! `huawei.com/npu-*` names, and the new one wins when both are present
//! (`_resolve_device_list_key` order). DeviceList values may be a native JSON
//! array or a JSON-encoded string; comma-separated NPU name lists are skipped
//! without a parse attempt.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::types::{
    map_fault_level, map_fault_type, FaultInfo, HardwareFaultType, OriginFaultLevel,
};

/// Keys that make a ConfigMap "device evidence" shaped.
pub const EXPECTED_KEYS: [&str; 3] = ["DeviceInfoCfg", "SwitchInfoCfg", "ManuallySeparateNPU"];

/// Default device fault code when the ConfigMap value cannot be parsed.
pub const DEFAULT_DEVICE_FAULT_CODE: i64 = 0x1001;
/// Default switch fault code when the fault key cannot be parsed.
pub const DEFAULT_SWITCH_FAULT_CODE: i64 = 0x2001;

/// Parse a ConfigMap JSON value; empty/invalid input yields `None`.
#[must_use]
pub fn parse_json_string(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str(trimmed).ok()
}

/// True when the data carries at least one expected configuration key.
#[must_use]
pub fn is_configmap_valid(data: &BTreeMap<String, String>) -> bool {
    EXPECTED_KEYS.iter().any(|key| data.contains_key(*key))
}

/// Parse a hex code the way Python's `int(text, 16)` does (optional sign and
/// optional `0x` prefix).
fn parse_hex(raw: &str) -> Option<i64> {
    let text = raw.trim();
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let digits = unsigned
        .strip_prefix("0x")
        .or_else(|| unsigned.strip_prefix("0X"))
        .unwrap_or(unsigned);
    if digits.is_empty() {
        return None;
    }
    let value = i64::from_str_radix(digits, 16).ok()?;
    Some(if negative { -value } else { value })
}

/// Parse a device fault code (hex, possibly comma-separated; first valid wins).
#[must_use]
pub fn parse_device_fault_code(raw: &str) -> i64 {
    for code in raw.split(',') {
        let code = code.trim();
        if code.is_empty() {
            continue;
        }
        if let Some(parsed) = parse_hex(code) {
            return parsed;
        }
    }
    DEFAULT_DEVICE_FAULT_CODE
}

/// Normalize a fault-level string to an [`OriginFaultLevel`] spelling.
#[must_use]
pub fn normalize_fault_level_string(raw: &str) -> &'static str {
    if raw.is_empty() {
        return OriginFaultLevel::NotHandleFault.as_str();
    }
    match raw {
        "NotHandle" => OriginFaultLevel::NotHandleFault.as_str(),
        "Separate" => OriginFaultLevel::SeparateNpu.as_str(),
        _ => OriginFaultLevel::parse(raw).as_str(),
    }
}

/// Normalize a DeviceList field value to a list of entries.
///
/// Native arrays are returned as-is; JSON-encoded array strings are parsed.
/// Any other string (e.g. `"Ascend910-0,Ascend910-1"`) yields an empty list
/// without a failed-parse side effect.
#[must_use]
pub fn normalize_device_list_value(value: &Value) -> Vec<Value> {
    match value {
        Value::Array(entries) => entries.clone(),
        Value::String(raw) => {
            let trimmed = raw.trim();
            if !(trimmed.starts_with('[') || trimmed.starts_with('{')) {
                return Vec::new();
            }
            match parse_json_string(trimmed) {
                Some(Value::Array(entries)) => entries,
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// Return the first candidate key's non-empty normalized entry list.
#[must_use]
pub fn resolve_device_list_key(
    device_list: &Map<String, Value>,
    candidates: &[&str],
) -> Vec<Value> {
    for key in candidates {
        let Some(raw) = device_list.get(*key) else {
            continue;
        };
        if !is_truthy(raw) {
            continue;
        }
        let normalized = normalize_device_list_value(raw);
        if !normalized.is_empty() {
            return normalized;
        }
    }
    Vec::new()
}

fn parse_digits(raw: &str) -> i64 {
    if raw.is_empty() || !raw.chars().all(|character| character.is_ascii_digit()) {
        return 0;
    }
    raw.parse::<i64>().unwrap_or(0)
}

fn process_single_device_fault(entry: &Value) -> Option<FaultInfo> {
    let entry = entry.as_object()?;
    let fault_type = entry
        .get("fault_type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let npu_name = match entry.get("npu_name") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        _ => return None,
    };
    let fault_level = entry
        .get("fault_level")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let fault_code_raw = entry
        .get("fault_code")
        .and_then(|value| match value {
            Value::String(text) => Some(text.as_str()),
            _ => None,
        })
        .unwrap_or_default();
    let fault_code = parse_device_fault_code(fault_code_raw);
    let origin = OriginFaultLevel::parse(normalize_fault_level_string(fault_level));
    Some(FaultInfo::hardware(
        map_fault_type(fault_type),
        &npu_name,
        fault_code,
        origin,
    ))
}

/// Parse `DeviceInfoCfg` and return the hardware fault list.
#[must_use]
pub fn process_device_info(json_text: &str) -> Vec<FaultInfo> {
    let Some(document) = parse_json_string(json_text) else {
        return Vec::new();
    };
    let device_info = document
        .get("DeviceInfo")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let device_list = device_info
        .get("DeviceList")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let mut faults = Vec::new();
    for entry in resolve_device_list_key(
        &device_list,
        &["huawei.com/npu-Fault", "huawei.com/Ascend910-Fault"],
    ) {
        if let Some(fault) = process_single_device_fault(&entry) {
            faults.push(fault);
        }
    }
    for entry in resolve_device_list_key(
        &device_list,
        &[
            "huawei.com/npu-NetworkUnhealthy",
            "huawei.com/Ascend910-NetworkUnhealthy",
        ],
    ) {
        if let Some(fault) = process_single_device_fault(&entry) {
            faults.push(fault);
        }
    }
    faults
}

/// Parse a switch fault key into `(fault_code, switch_chip_id, switch_port_id)`.
///
/// Old form: `[0x2001,info]_1_2`; new form (MindCluster 26.0.0+): `0x2001_1_2`.
#[must_use]
pub fn parse_switch_fault_key(fault_key: &str) -> (i64, i64, i64) {
    let mut fault_code = DEFAULT_SWITCH_FAULT_CODE;

    let parts: Vec<&str> = fault_key.split('_').collect();
    if parts.len() < 3 {
        return (fault_code, 0, 0);
    }
    let code_part = parts[0];
    let chip_id = parse_digits(parts[1]);
    let port_id = parse_digits(parts[2]);

    if !code_part.starts_with('[') {
        if let Some(parsed) = parse_hex(code_part) {
            return (parsed, chip_id, port_id);
        }
    }
    if code_part.starts_with('[') && code_part.ends_with(']') {
        let inner = &code_part[1..code_part.len() - 1];
        let code_info = inner.split(',').next().unwrap_or_default().trim();
        fault_code = parse_hex(code_info).unwrap_or(DEFAULT_SWITCH_FAULT_CODE);
    }
    (fault_code, chip_id, port_id)
}

fn create_switch_fault_info(origin: OriginFaultLevel, fault_code: i64) -> FaultInfo {
    FaultInfo::hardware(HardwareFaultType::NodeUnhealthy, "", fault_code, origin)
}

/// Parse `SwitchInfoCfg` and return the hardware fault list.
#[must_use]
pub fn process_switch_info(json_text: &str) -> Vec<FaultInfo> {
    let Some(document) = parse_json_string(json_text) else {
        return Vec::new();
    };
    let Some(map) = document
        .get("FaultTimeAndLevelMap")
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let mut faults = Vec::new();
    for (fault_key, entry) in map {
        let level = entry
            .get("fault_level")
            .and_then(Value::as_str)
            .unwrap_or("NotHandle");
        let (fault_code, _, _) = parse_switch_fault_key(fault_key);
        let origin = OriginFaultLevel::parse(normalize_fault_level_string(level));
        faults.push(create_switch_fault_info(origin, fault_code));
    }
    faults
}

/// Parse `ManuallySeparateNPU` into NPU rank ids (`<prefix>-<number>` names).
#[must_use]
pub fn process_manually_separate_npu(raw: &str) -> Vec<i64> {
    let mut ranks = Vec::new();
    for name in raw.split(',') {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let Some((_, suffix)) = name.rsplit_once('-') else {
            continue;
        };
        if let Ok(rank) = suffix.parse::<i64>() {
            ranks.push(rank);
        }
    }
    ranks
}

/// Parse all fault evidence carried by one ConfigMap data map.
///
/// `ManuallySeparateNPU` is parsed for its side effect (logged) but is not a
/// fault, matching `ResourceMonitor._process_configmap_data`.
#[must_use]
pub fn process_configmap_data(data: &BTreeMap<String, String>) -> Vec<FaultInfo> {
    if !is_configmap_valid(data) {
        return Vec::new();
    }
    let mut faults = Vec::new();
    if let Some(config) = data.get("DeviceInfoCfg") {
        if !config.is_empty() {
            faults.extend(process_device_info(config));
        }
    }
    if let Some(config) = data.get("SwitchInfoCfg") {
        if !config.is_empty() {
            faults.extend(process_switch_info(config));
        }
    }
    if let Some(raw) = data.get("ManuallySeparateNPU") {
        let _ranks = process_manually_separate_npu(raw);
    }
    faults
}

/// Mapping helper kept next to the parser so `origin -> level` is visible here.
#[must_use]
pub fn fault_level_for(origin: OriginFaultLevel) -> super::types::FaultLevel {
    map_fault_level(origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fault_code_parsing_prefers_the_first_valid_hex_code() {
        assert_eq!(parse_device_fault_code("0x1001"), 0x1001);
        assert_eq!(parse_device_fault_code("8F180E00,110001024"), 0x8F180E00);
        assert_eq!(
            parse_device_fault_code("not_hex,also_bad"),
            DEFAULT_DEVICE_FAULT_CODE
        );
        assert_eq!(parse_device_fault_code(""), DEFAULT_DEVICE_FAULT_CODE);
    }

    #[test]
    fn switch_key_parsing_covers_both_generations() {
        assert_eq!(parse_switch_fault_key("[0x2001,info]_1_2"), (0x2001, 1, 2));
        assert_eq!(parse_switch_fault_key("0x2001_1_2"), (0x2001, 1, 2));
        assert_eq!(parse_switch_fault_key("not_hex_1_2"), (0x2001, 0, 1));
        assert_eq!(parse_switch_fault_key("nounderscores"), (0x2001, 0, 0));
    }

    #[test]
    fn comma_separated_device_list_string_is_skipped() {
        assert!(
            normalize_device_list_value(&Value::String("Ascend910-0,Ascend910-1".into()))
                .is_empty()
        );
    }

    #[test]
    fn manually_separate_parses_both_prefixes() {
        assert_eq!(
            process_manually_separate_npu("Ascend910-0,npu-3,Ascend910-7"),
            vec![0, 3, 7]
        );
        assert!(process_manually_separate_npu("InvalidName").is_empty());
    }

    #[test]
    fn fault_level_for_matches_static_mapping() {
        assert_eq!(fault_level_for(OriginFaultLevel::PreSeparateNpu).value(), 6);
        assert_eq!(fault_level_for(OriginFaultLevel::NotHandleFault).value(), 1);
    }

    #[test]
    fn configmap_without_expected_keys_yields_no_faults() {
        let mut data = BTreeMap::new();
        data.insert("OtherKey".to_string(), "value".to_string());
        assert!(!is_configmap_valid(&data));
        assert!(process_configmap_data(&data).is_empty());
    }
}

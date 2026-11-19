// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Small conversions shared by the scheduler client/server adapters.
//!
//! The Python control plane hands `msgspec` maps to and from the domain
//! models (`model_dump(mode="json")` / `model_validate`). The Rust adapter
//! keeps the same data: msgpack [`MsgValue`] on the wire and
//! [`serde_json::Value`] for the frozen model structs.
//!
//! Field order inside a msgpack map is not significant to `msgspec` (it
//! decodes maps by key), so the JSON bridge may reorder keys. Scalars keep
//! their JSON shape: integers stay unsigned when non-negative, floats stay
//! `f64`, and `null` becomes `MsgValue::Nil`.

use motor_protocol::MsgValue;
use serde_json::Value as JsonValue;

/// Borrow one map entry.
#[must_use]
pub fn map_get<'a>(value: &'a MsgValue, key: &str) -> Option<&'a MsgValue> {
    value
        .as_map()?
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, entry)| entry)
}

/// Borrow a string scalar.
#[must_use]
pub fn as_str(value: &MsgValue) -> Option<&str> {
    match value {
        MsgValue::Str(text) => Some(text),
        _ => None,
    }
}

/// Convert a domain model serialized through `serde_json` into a wire map.
#[must_use]
pub fn json_to_msgvalue(value: &JsonValue) -> MsgValue {
    match value {
        JsonValue::Null => MsgValue::Nil,
        JsonValue::Bool(flag) => MsgValue::Bool(*flag),
        JsonValue::Number(number) => {
            if let Some(unsigned) = number.as_u64() {
                MsgValue::UInt(unsigned)
            } else if let Some(signed) = number.as_i64() {
                MsgValue::Int(signed)
            } else {
                MsgValue::F64(number.as_f64().unwrap_or_default())
            }
        }
        JsonValue::String(text) => MsgValue::Str(text.clone()),
        JsonValue::Array(items) => MsgValue::Array(items.iter().map(json_to_msgvalue).collect()),
        JsonValue::Object(entries) => MsgValue::Map(
            entries
                .iter()
                .map(|(key, item)| (key.clone(), json_to_msgvalue(item)))
                .collect(),
        ),
    }
}

/// Convert a wire value back into JSON, or `None` when it cannot be a JSON
/// document (binary payloads or out-of-range integers).
#[must_use]
pub fn msgvalue_to_json(value: &MsgValue) -> Option<JsonValue> {
    match value {
        MsgValue::Nil => Some(JsonValue::Null),
        MsgValue::Bool(flag) => Some(JsonValue::Bool(*flag)),
        MsgValue::Int(number) => Some(JsonValue::Number((*number).into())),
        MsgValue::UInt(number) => Some(JsonValue::Number((*number).into())),
        MsgValue::F64(number) => serde_json::Number::from_f64(*number).map(JsonValue::Number),
        MsgValue::Str(text) => Some(JsonValue::String(text.clone())),
        MsgValue::Bin(_) => None,
        MsgValue::Array(items) => items
            .iter()
            .map(msgvalue_to_json)
            .collect::<Option<Vec<_>>>()
            .map(JsonValue::Array),
        MsgValue::Map(entries) => {
            let mut object = serde_json::Map::with_capacity(entries.len());
            for (key, item) in entries {
                object.insert(key.clone(), msgvalue_to_json(item)?);
            }
            Some(JsonValue::Object(object))
        }
    }
}

/// Python `int(...)` over a wire scalar.
///
/// Accepts both integer families, booleans (`int(True) == 1`), finite floats
/// (truncated toward zero) and numeric strings.
#[must_use]
pub fn msg_int(value: &MsgValue) -> Option<i64> {
    match value {
        MsgValue::Int(number) => Some(*number),
        MsgValue::UInt(number) => i64::try_from(*number).ok(),
        MsgValue::Bool(flag) => Some(i64::from(*flag)),
        MsgValue::F64(number) if number.is_finite() => Some(number.trunc() as i64),
        MsgValue::Str(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Python `float(...)` over a wire scalar.
#[must_use]
pub fn msg_float(value: &MsgValue) -> Option<f64> {
    match value {
        MsgValue::Int(number) => Some(*number as f64),
        MsgValue::UInt(number) => Some(*number as f64),
        MsgValue::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        MsgValue::F64(number) => Some(*number),
        MsgValue::Str(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Python `str(...)` over a wire scalar.
///
/// `msgspec` payloads carry strings in practice; the numeric/boolean forms are
/// included because the Python reference calls `str()` on whatever it found.
#[must_use]
pub fn python_str(value: &MsgValue) -> String {
    match value {
        MsgValue::Nil => "None".to_string(),
        MsgValue::Bool(flag) => {
            if *flag {
                "True".to_string()
            } else {
                "False".to_string()
            }
        }
        MsgValue::Int(number) => number.to_string(),
        MsgValue::UInt(number) => number.to_string(),
        MsgValue::F64(number) => number.to_string(),
        MsgValue::Str(text) => text.clone(),
        MsgValue::Bin(bytes) => format!("{bytes:?}"),
        MsgValue::Array(_) | MsgValue::Map(_) => String::new(),
    }
}

/// Python truthiness of a wire value.
#[must_use]
pub fn python_truthy(value: &MsgValue) -> bool {
    match value {
        MsgValue::Nil => false,
        MsgValue::Bool(flag) => *flag,
        MsgValue::Int(number) => *number != 0,
        MsgValue::UInt(number) => *number != 0,
        MsgValue::F64(number) => *number != 0.0,
        MsgValue::Str(text) => !text.is_empty(),
        MsgValue::Bin(bytes) => !bytes.is_empty(),
        MsgValue::Array(items) => !items.is_empty(),
        MsgValue::Map(entries) => !entries.is_empty(),
    }
}

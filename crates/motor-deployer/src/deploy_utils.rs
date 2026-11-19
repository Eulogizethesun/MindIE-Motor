// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Shared helpers for the deployer generators, mirroring Python value
//! semantics (`bool`/truthiness, `repr`, `str`, insertion-ordered JSON).
//!
//! The reference (`examples/deployer/lib/utils.py` and the generators) builds
//! error messages with `{value!r}` and branches on truthiness. Reproducing
//! those two behaviours exactly keeps both the emitted manifests and the
//! negative-test messages byte-identical.

use crate::json::JsonValue;
use crate::yaml::YamlValue;

/// Python truthiness for the JSON subset (`None`, `False`, `0`, `""`, `[]`
/// and `{}` are falsy; everything else is truthy).
pub fn is_truthy(value: &JsonValue) -> bool {
    match value {
        JsonValue::Null => false,
        JsonValue::Bool(flag) => *flag,
        JsonValue::Int(number) => *number != 0,
        JsonValue::Float(number) => *number != 0.0,
        JsonValue::Str(text) => !text.is_empty(),
        JsonValue::Array(items) => !items.is_empty(),
        JsonValue::Object(items) => !items.is_empty(),
    }
}

/// Python `int(value)` for the JSON subset; `None` when the reference would
/// raise `TypeError`/`ValueError`.
pub fn python_int(value: &JsonValue) -> Option<i64> {
    match value {
        JsonValue::Int(number) => Some(*number),
        JsonValue::Bool(flag) => Some(i64::from(*flag)),
        JsonValue::Float(number) if number.is_finite() => Some(*number as i64),
        JsonValue::Str(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Python `value in (True, 1)` — `True`, `1` and `1.0` match.
pub fn is_true_or_one(value: &JsonValue) -> bool {
    match value {
        JsonValue::Bool(flag) => *flag,
        JsonValue::Int(number) => *number == 1,
        JsonValue::Float(number) => *number == 1.0,
        _ => false,
    }
}

/// Python `str(value)` for the JSON subset.
pub fn python_str(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "None".to_string(),
        JsonValue::Bool(true) => "True".to_string(),
        JsonValue::Bool(false) => "False".to_string(),
        JsonValue::Int(number) => number.to_string(),
        JsonValue::Float(number) => python_float(*number),
        JsonValue::Str(text) => text.clone(),
        other => py_repr(other),
    }
}

/// Python `repr(value)` for the JSON subset (`dict`/`list` layouts and
/// single-quoted strings).
pub fn py_repr(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "None".to_string(),
        JsonValue::Bool(true) => "True".to_string(),
        JsonValue::Bool(false) => "False".to_string(),
        JsonValue::Int(number) => number.to_string(),
        JsonValue::Float(number) => python_float(*number),
        JsonValue::Str(text) => python_str_repr(text),
        JsonValue::Array(items) => {
            let rendered: Vec<String> = items.iter().map(py_repr).collect();
            format!("[{}]", rendered.join(", "))
        }
        JsonValue::Object(items) => {
            let rendered: Vec<String> = items
                .iter()
                .map(|(key, item)| format!("{}: {}", python_str_repr(key), py_repr(item)))
                .collect();
            format!("{{{}}}", rendered.join(", "))
        }
    }
}

/// CPython always renders floats with a decimal point or exponent.
fn python_float(number: f64) -> String {
    if number.is_nan() {
        return "nan".to_string();
    }
    if number.is_infinite() {
        return if number > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    let text = format!("{}", number);
    if !text.contains('.') && !text.contains('e') && !text.contains('E') {
        format!("{text}.0")
    } else {
        text
    }
}

/// Python string repr: single quotes unless the text contains a single quote
/// and no double quote; backslashes and non-printable characters escaped.
fn python_str_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\'' if quote == '\'' => out.push_str("\\'"),
            '"' if quote == '"' => out.push_str("\\\""),
            control if (control as u32) < 0x20 || control as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", control as u32));
            }
            other => out.push(other),
        }
    }
    out.push(quote);
    out
}

/// Convert a JSON value into the YAML value tree (Python `dict` semantics:
/// insertion order preserved at every level).
pub fn json_to_yaml(value: &JsonValue) -> YamlValue {
    match value {
        JsonValue::Null => YamlValue::Null,
        JsonValue::Bool(flag) => YamlValue::Bool(*flag),
        JsonValue::Int(number) => YamlValue::Int(*number),
        JsonValue::Float(number) => YamlValue::Float(*number),
        JsonValue::Str(text) => YamlValue::Str(text.clone()),
        JsonValue::Array(items) => YamlValue::Seq(items.iter().map(json_to_yaml).collect()),
        JsonValue::Object(items) => YamlValue::Map(
            items
                .iter()
                .map(|(key, value)| (key.clone(), json_to_yaml(value)))
                .collect(),
        ),
    }
}

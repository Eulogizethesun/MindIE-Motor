// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Insertion-ordered JSON value mirroring the Python reference semantics.
//!
//! `serde_json::Value` stores objects in a `BTreeMap`, which silently reorders
//! keys. The deployer reference (`examples/deployer/config_tool/vllm_to_motor.py`)
//! depends on Python `dict` insertion order for both unknown keys and nested
//! JSON blobs, so the port needs an ordered map. Deserialization goes through
//! `serde_json`'s `MapAccess`, which yields keys in document order.

use std::fmt;

use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    pub fn object() -> Self {
        JsonValue::Object(Vec::new())
    }

    pub fn as_object(&self) -> Option<&Vec<(String, JsonValue)>> {
        match self {
            JsonValue::Object(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_object_mut(&mut self) -> Option<&mut Vec<(String, JsonValue)>> {
        match self {
            JsonValue::Object(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&Vec<JsonValue>> {
        match self {
            JsonValue::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_array_mut(&mut self) -> Option<&mut Vec<JsonValue>> {
        match self {
            JsonValue::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::Str(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            JsonValue::Int(value) => Some(*value),
            JsonValue::Float(value) if value.fract() == 0.0 => Some(*value as i64),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JsonValue::Int(value) => Some(*value as f64),
            JsonValue::Float(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JsonValue::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, JsonValue::Null)
    }

    pub fn is_object(&self) -> bool {
        matches!(self, JsonValue::Object(_))
    }

    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        self.as_object().and_then(|items| {
            items
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value)
        })
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut JsonValue> {
        self.as_object_mut().and_then(|items| {
            items
                .iter_mut()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value)
        })
    }

    /// Python `mapping[key] = value`: replaces in place, otherwise appends.
    pub fn set(&mut self, key: &str, value: JsonValue) {
        if let JsonValue::Object(items) = self {
            if let Some((_, slot)) = items.iter_mut().find(|(name, _)| name == key) {
                *slot = value;
            } else {
                items.push((key.to_string(), value));
            }
            return;
        }
        *self = JsonValue::Object(vec![(key.to_string(), value)]);
    }

    pub fn remove(&mut self, key: &str) -> Option<JsonValue> {
        if let JsonValue::Object(items) = self {
            if let Some(index) = items.iter().position(|(name, _)| name == key) {
                return Some(items.remove(index).1);
            }
        }
        None
    }

    pub fn keys(&self) -> Vec<String> {
        self.as_object()
            .map(|items| items.iter().map(|(name, _)| name.clone()).collect())
            .unwrap_or_default()
    }

    pub fn parse(text: &str) -> Result<JsonValue, serde_json::Error> {
        serde_json::from_str(text)
    }

    /// CPython `json.dumps(value, indent=2, ensure_ascii=False)` equivalent.
    pub fn to_pretty(&self) -> String {
        self.to_pretty_n(2)
    }

    /// CPython `json.dumps(value, indent=N, ensure_ascii=False)` equivalent.
    #[must_use]
    pub fn to_pretty_n(&self, spaces: usize) -> String {
        let mut out = String::new();
        write_pretty_n(self, 0, spaces, &mut out);
        out
    }

    /// CPython `json.dumps(value, ensure_ascii=False, separators=(",", ":"))`
    /// equivalent (used for nested `launch_args` blobs).
    pub fn to_compact(&self) -> String {
        let mut out = String::new();
        write_compact(self, &mut out);
        out
    }
}

fn write_compact(value: &JsonValue, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(true) => out.push_str("true"),
        JsonValue::Bool(false) => out.push_str("false"),
        JsonValue::Int(number) => out.push_str(&number.to_string()),
        JsonValue::Float(number) => out.push_str(&format_float(*number)),
        JsonValue::Str(text) => write_json_string(text, out),
        JsonValue::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_compact(item, out);
            }
            out.push(']');
        }
        JsonValue::Object(items) => {
            out.push('{');
            for (index, (key, item)) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json_string(key, out);
                out.push(':');
                write_compact(item, out);
            }
            out.push('}');
        }
    }
}

fn write_indent_n(level: usize, spaces: usize, out: &mut String) {
    for _ in 0..level * spaces {
        out.push(' ');
    }
}

fn write_pretty_n(value: &JsonValue, level: usize, spaces: usize, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(true) => out.push_str("true"),
        JsonValue::Bool(false) => out.push_str("false"),
        JsonValue::Int(number) => out.push_str(&number.to_string()),
        JsonValue::Float(number) => out.push_str(&format_float(*number)),
        JsonValue::Str(text) => write_json_string(text, out),
        JsonValue::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push_str("[\n");
            for (index, item) in items.iter().enumerate() {
                write_indent_n(level + 1, spaces, out);
                write_pretty_n(item, level + 1, spaces, out);
                if index + 1 != items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            write_indent_n(level, spaces, out);
            out.push(']');
        }
        JsonValue::Object(items) => {
            if items.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push_str("{\n");
            for (index, (key, item)) in items.iter().enumerate() {
                write_indent_n(level + 1, spaces, out);
                write_json_string(key, out);
                out.push_str(": ");
                write_pretty_n(item, level + 1, spaces, out);
                if index + 1 != items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            write_indent_n(level, spaces, out);
            out.push('}');
        }
    }
}

/// CPython prints integral floats with a `.0` suffix; keep that shape.
fn format_float(number: f64) -> String {
    if number.is_finite() && number.fract() == 0.0 && number.abs() < 1e16 {
        return format!("{:.1}", number);
    }
    let text = format!("{}", number);
    if text == "inf" {
        "Infinity".to_string()
    } else if text == "-inf" {
        "-Infinity".to_string()
    } else if text == "NaN" {
        "NaN".to_string()
    } else {
        text
    }
}

fn write_json_string(text: &str, out: &mut String) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            control if (control as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", control as u32));
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

impl std::str::FromStr for JsonValue {
    type Err = serde_json::Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        JsonValue::parse(text)
    }
}

impl fmt::Display for JsonValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_pretty())
    }
}

struct JsonVisitor;

impl<'de> Visitor<'de> for JsonVisitor {
    type Value = JsonValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(JsonValue::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(JsonValue::Int(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        if value <= i64::MAX as u64 {
            Ok(JsonValue::Int(value as i64))
        } else {
            Ok(JsonValue::Float(value as f64))
        }
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
        Ok(JsonValue::Float(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
        Ok(JsonValue::Str(value.to_string()))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
        Ok(JsonValue::Str(value))
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(JsonValue::Null)
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(JsonValue::Null)
    }

    fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        Deserialize::deserialize(deserializer)
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut items = Vec::new();
        while let Some(item) = sequence.next_element()? {
            items.push(item);
        }
        Ok(JsonValue::Array(items))
    }

    fn visit_map<A>(self, mut mapping: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut items = Vec::new();
        while let Some((key, value)) = mapping.next_entry::<String, JsonValue>()? {
            items.push((key, value));
        }
        Ok(JsonValue::Object(items))
    }
}

impl<'de> Deserialize<'de> for JsonValue {
    fn deserialize<D>(deserializer: D) -> Result<JsonValue, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(JsonVisitor)
    }
}

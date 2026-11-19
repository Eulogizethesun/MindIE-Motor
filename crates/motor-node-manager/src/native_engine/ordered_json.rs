// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Order-preserving JSON for native engine configuration.
//!
//! Python's `engine_config` is a `dict`, so the native engine argv order is the
//! *insertion* order of `user_config.json` (normalized `-` → `_`) plus the keys
//! Motor appends. `serde_json::Map` sorts keys, which would silently reorder
//! argv, so this module keeps an ordered object representation and mirrors
//! `json.dumps` (Python default separators, `ensure_ascii=True`) for the
//! `kv_transfer_config` / `model_loader_extra_config` string arguments.

use std::fmt::Write as _;

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Number;

/// JSON value whose object entries keep document order.
#[derive(Debug, Clone, PartialEq)]
pub enum OrderedJson {
    /// `null`
    Null,
    /// `true` / `false`
    Bool(bool),
    /// Number (integer or float, original JSON representation type).
    Number(Number),
    /// String.
    String(String),
    /// Array.
    Array(Vec<OrderedJson>),
    /// Object as ordered `(key, value)` pairs.
    Object(Vec<(String, OrderedJson)>),
}

impl<'de> Deserialize<'de> for OrderedJson {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct OrderedVisitor;

        impl<'de> Visitor<'de> for OrderedVisitor {
            type Value = OrderedJson;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("any JSON value")
            }

            fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
                Ok(OrderedJson::Bool(value))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
                Ok(OrderedJson::Number(Number::from(value)))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
                Ok(OrderedJson::Number(Number::from(value)))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Number::from_f64(value)
                    .map(OrderedJson::Number)
                    .ok_or_else(|| E::custom("JSON number is not finite"))
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                Ok(OrderedJson::String(value.to_string()))
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
                Ok(OrderedJson::String(value))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(OrderedJson::Null)
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(OrderedJson::Null)
            }

            fn visit_some<D2>(self, deserializer: D2) -> Result<Self::Value, D2::Error>
            where
                D2: Deserializer<'de>,
            {
                Deserialize::deserialize(deserializer)
            }

            fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element()? {
                    values.push(value);
                }
                Ok(OrderedJson::Array(values))
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut entries = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, OrderedJson>()? {
                    entries.push((key, value));
                }
                Ok(OrderedJson::Object(entries))
            }
        }

        deserializer.deserialize_any(OrderedVisitor)
    }
}

impl OrderedJson {
    /// Build an empty object.
    #[must_use]
    pub fn empty_object() -> Self {
        Self::Object(Vec::new())
    }

    /// Build an object from ordered entries.
    #[must_use]
    pub fn object(entries: Vec<(String, OrderedJson)>) -> Self {
        Self::Object(entries)
    }

    /// Object entries, or `None` for other value kinds.
    #[must_use]
    pub fn as_object(&self) -> Option<&[(String, OrderedJson)]> {
        match self {
            Self::Object(entries) => Some(entries),
            _ => None,
        }
    }

    /// Mutable object entries, or `None` for other value kinds.
    pub fn as_object_mut(&mut self) -> Option<&mut Vec<(String, OrderedJson)>> {
        match self {
            Self::Object(entries) => Some(entries),
            _ => None,
        }
    }

    /// Array values, or `None` for other value kinds.
    #[must_use]
    pub fn as_array(&self) -> Option<&[OrderedJson]> {
        match self {
            Self::Array(values) => Some(values),
            _ => None,
        }
    }

    /// Immutable array values.
    pub fn as_array_mut(&mut self) -> Option<&mut Vec<OrderedJson>> {
        match self {
            Self::Array(values) => Some(values),
            _ => None,
        }
    }

    /// String value.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    /// Boolean value.
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// Integer value (floats are not coerced).
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Number(number) => number.as_i64(),
            _ => None,
        }
    }

    /// Python truthiness of the value.
    #[must_use]
    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(value) => *value,
            Self::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
            Self::String(value) => !value.is_empty(),
            Self::Array(values) => !values.is_empty(),
            Self::Object(entries) => !entries.is_empty(),
        }
    }

    /// Look up one object entry.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Self> {
        self.as_object()
            .and_then(|entries| entries.iter().find(|(name, _)| name == key))
            .map(|(_, value)| value)
    }

    /// Mutable look up one object entry.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Self> {
        self.as_object_mut()
            .and_then(|entries| entries.iter_mut().find(|(name, _)| name == key))
            .map(|(_, value)| value)
    }

    /// Whether the object contains `key`.
    #[must_use]
    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// Assign `key`, replacing in place (position preserved) or appending.
    ///
    /// Python `dict[key] = value` semantics. Returns `false` when `self` is not
    /// an object.
    pub fn insert(&mut self, key: impl Into<String>, value: Self) -> bool {
        let key = key.into();
        let Some(entries) = self.as_object_mut() else {
            return false;
        };
        if let Some((_, existing)) = entries.iter_mut().find(|(name, _)| *name == key) {
            *existing = value;
            return true;
        }
        entries.push((key, value));
        true
    }

    /// Assign only when `key` is absent (Python `dict.setdefault`).
    pub fn setdefault(&mut self, key: impl Into<String>, value: Self) -> bool {
        let key = key.into();
        let Some(entries) = self.as_object_mut() else {
            return false;
        };
        if entries.iter().any(|(name, _)| *name == key) {
            return true;
        }
        entries.push((key, value));
        true
    }

    /// Remove and return `key` (Python `dict.pop`).
    pub fn remove(&mut self, key: &str) -> Option<Self> {
        let entries = self.as_object_mut()?;
        let index = entries.iter().position(|(name, _)| name == key)?;
        Some(entries.remove(index).1)
    }

    /// Recursively replace `-` with `_` in object keys (Python `normalize_keys`).
    ///
    /// Duplicate normalized keys keep the first position and the last value,
    /// matching Python dict assignment.
    #[must_use]
    pub fn normalized(self) -> Self {
        match self {
            Self::Array(values) => Self::Array(values.into_iter().map(Self::normalized).collect()),
            Self::Object(entries) => {
                let mut normalized: Vec<(String, Self)> = Vec::with_capacity(entries.len());
                for (key, value) in entries {
                    let key = key.replace('-', "_");
                    let value = value.normalized();
                    if let Some((_, existing)) =
                        normalized.iter_mut().find(|(name, _)| *name == key)
                    {
                        *existing = value;
                    } else {
                        normalized.push((key, value));
                    }
                }
                Self::Object(normalized)
            }
            other => other,
        }
    }

    /// Convert to a plain `serde_json::Value` (object order intentionally lost).
    #[must_use]
    pub fn to_plain(&self) -> serde_json::Value {
        match self {
            Self::Null => serde_json::Value::Null,
            Self::Bool(value) => serde_json::Value::Bool(*value),
            Self::Number(number) => serde_json::Value::Number(number.clone()),
            Self::String(value) => serde_json::Value::String(value.clone()),
            Self::Array(values) => {
                serde_json::Value::Array(values.iter().map(Self::to_plain).collect())
            }
            Self::Object(entries) => {
                let mut map = serde_json::Map::new();
                for (key, value) in entries {
                    map.insert(key.clone(), value.to_plain());
                }
                serde_json::Value::Object(map)
            }
        }
    }

    /// Build from a plain value (object order is the `serde_json` map order).
    #[must_use]
    pub fn from_plain(value: &serde_json::Value) -> Self {
        match value {
            serde_json::Value::Null => Self::Null,
            serde_json::Value::Bool(flag) => Self::Bool(*flag),
            serde_json::Value::Number(number) => Self::Number(number.clone()),
            serde_json::Value::String(text) => Self::String(text.clone()),
            serde_json::Value::Array(values) => {
                Self::Array(values.iter().map(Self::from_plain).collect())
            }
            serde_json::Value::Object(map) => Self::Object(
                map.iter()
                    .map(|(key, value)| (key.clone(), Self::from_plain(value)))
                    .collect(),
            ),
        }
    }

    /// Python `str(value)` for scalar values (lists/objects fall back to `dumps`).
    #[must_use]
    pub fn py_str(&self) -> String {
        match self {
            Self::Null => "None".to_string(),
            Self::Bool(true) => "True".to_string(),
            Self::Bool(false) => "False".to_string(),
            Self::Number(number) => python_number(number),
            Self::String(value) => value.clone(),
            other => other.dumps(),
        }
    }

    /// Python `json.dumps(value)` with default separators and `ensure_ascii=True`.
    #[must_use]
    pub fn dumps(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out);
        out
    }

    /// Python `json.dumps(value, indent=indent)` (indent >= 1).
    ///
    /// With `indent`, Python keeps `", "` for separators except that items are
    /// newline-separated, and empty containers stay on one line (`[]`, `{}`).
    #[must_use]
    pub fn dumps_indent(&self, indent: usize) -> String {
        let mut out = String::new();
        self.write_json_indent(&mut out, indent, 0);
        out
    }

    fn write_json_indent(&self, out: &mut String, indent: usize, depth: usize) {
        match self {
            Self::Array(values) if values.is_empty() => out.push_str("[]"),
            Self::Object(entries) if entries.is_empty() => out.push_str("{}"),
            Self::Array(values) => {
                out.push('[');
                for (index, value) in values.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push('\n');
                    push_indent(out, indent, depth + 1);
                    value.write_json_indent(out, indent, depth + 1);
                }
                out.push('\n');
                push_indent(out, indent, depth);
                out.push(']');
            }
            Self::Object(entries) => {
                out.push('{');
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push('\n');
                    push_indent(out, indent, depth + 1);
                    out.push_str(&escape_python(key));
                    out.push_str(": ");
                    value.write_json_indent(out, indent, depth + 1);
                }
                out.push('\n');
                push_indent(out, indent, depth);
                out.push('}');
            }
            other => other.write_json(out),
        }
    }

    fn write_json(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(true) => out.push_str("true"),
            Self::Bool(false) => out.push_str("false"),
            Self::Number(number) => out.push_str(&python_number(number)),
            Self::String(value) => out.push_str(&escape_python(value)),
            Self::Array(values) => {
                out.push('[');
                for (index, value) in values.iter().enumerate() {
                    if index > 0 {
                        out.push_str(", ");
                    }
                    value.write_json(out);
                }
                out.push(']');
            }
            Self::Object(entries) => {
                out.push('{');
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(&escape_python(key));
                    out.push_str(": ");
                    value.write_json(out);
                }
                out.push('}');
            }
        }
    }
}

fn push_indent(out: &mut String, indent: usize, depth: usize) {
    for _ in 0..indent.saturating_mul(depth) {
        out.push(' ');
    }
}

fn python_number(number: &Number) -> String {
    if number.is_i64() || number.is_u64() {
        return number.to_string();
    }
    match number.as_f64() {
        Some(value) => python_float(value),
        None => number.to_string(),
    }
}

/// Python `repr(float)` for the value ranges that occur in engine configs.
fn python_float(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e16 {
        return format!("{value:.1}");
    }
    let rendered = value.to_string();
    if let Some((mantissa, exponent)) = rendered.split_once('e') {
        if !exponent.starts_with('-') && !exponent.starts_with('+') {
            return format!("{mantissa}e+{exponent}");
        }
    }
    rendered
}

fn escape_python(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            character if (character as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", character as u32);
            }
            character if (character as u32) < 0x7f => out.push(character),
            character => {
                let code = character as u32;
                if code <= 0xffff {
                    let _ = write!(out, "\\u{code:04x}");
                } else {
                    let adjusted = code - 0x1_0000;
                    let high = 0xd800 + (adjusted >> 10);
                    let low = 0xdc00 + (adjusted & 0x03ff);
                    let _ = write!(out, "\\u{high:04x}\\u{low:04x}");
                }
            }
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::OrderedJson;

    fn parse(text: &str) -> OrderedJson {
        serde_json::from_str(text).expect("ordered json")
    }

    #[test]
    fn objects_keep_document_order() {
        let value = parse(r#"{"b": 1, "a": 2, "c": {"z": 3, "y": 4}}"#);
        assert_eq!(value.dumps(), r#"{"b": 1, "a": 2, "c": {"z": 3, "y": 4}}"#);
    }

    #[test]
    fn insert_preserves_the_existing_position() {
        let mut value = parse(r#"{"b": 1, "a": 2}"#);
        value.insert("b", OrderedJson::Bool(true));
        value.insert("c", OrderedJson::String("x".to_string()));
        assert_eq!(value.dumps(), r#"{"b": true, "a": 2, "c": "x"}"#);
    }

    #[test]
    fn normalization_replaces_dashes_and_collapses_duplicates() {
        let value = parse(r#"{"a-b": 1, "a_b": 2, "n": {"x-y": 3}}"#).normalized();
        assert_eq!(value.dumps(), r#"{"a_b": 2, "n": {"x_y": 3}}"#);
    }

    #[test]
    fn python_strings_and_floats_are_rendered_like_python() {
        assert_eq!(OrderedJson::String("a\"b".to_string()).dumps(), r#""a\"b""#);
        // Python `json.dumps` defaults to `ensure_ascii=True`.
        let escaped = format!("\"\\u{:04x}\"", 0x4e2d_u32);
        assert_eq!(OrderedJson::String("\u{4e2d}".to_string()).dumps(), escaped);
        assert_eq!(parse("1.0").py_str(), "1.0");
        assert_eq!(parse("0.9").py_str(), "0.9");
        assert_eq!(parse("3").py_str(), "3");
        assert_eq!(OrderedJson::Bool(true).py_str(), "True");
        assert_eq!(OrderedJson::Null.py_str(), "None");
    }

    #[test]
    fn truthiness_matches_python() {
        assert!(!parse("{}").is_truthy());
        assert!(!parse("[]").is_truthy());
        assert!(!parse(r#""""#).is_truthy());
        assert!(!parse("0").is_truthy());
        assert!(parse("0.1").is_truthy());
        assert!(parse(r#"{"a": 1}"#).is_truthy());
    }
}

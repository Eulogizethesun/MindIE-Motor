// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Order-preserving JSON value.
//!
//! Every request/response body in this crate is a Python `dict`: the router
//! mutates it in place and re-encodes it for the client. `serde_json::Map`
//! sorts keys, which would reorder SSE chunks and prefill bodies relative to
//! `msgspec.json.encode` / `json.dumps`, so bodies are represented as ordered
//! `(key, value)` pairs with Python `dict` assignment semantics:
//!
//! * [`OrderedValue::insert`] replaces an existing key in place (position kept)
//!   and appends a new key;
//! * [`OrderedValue::remove`] is `dict.pop`;
//! * serialization walks the pairs in document order with compact separators
//!   (`,`, `:`), matching the reference encoder.

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Number;

/// JSON value whose object entries keep document order.
#[derive(Debug, Clone, PartialEq)]
pub enum OrderedValue {
    /// `null`.
    Null,
    /// `true` / `false`.
    Bool(bool),
    /// Number (integer or float, original representation type).
    Number(Number),
    /// String.
    String(String),
    /// Array.
    Array(Vec<OrderedValue>),
    /// Object as ordered `(key, value)` pairs.
    Object(Vec<(String, OrderedValue)>),
}

impl Serialize for OrderedValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Number(number) => number.serialize(serializer),
            Self::String(value) => serializer.serialize_str(value),
            Self::Array(values) => values.serialize(serializer),
            Self::Object(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (key, value) in entries {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for OrderedValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OrderedVisitor;

        impl<'de> Visitor<'de> for OrderedVisitor {
            type Value = OrderedValue;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("any JSON value")
            }

            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(OrderedValue::Bool(value))
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(OrderedValue::Number(Number::from(value)))
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(OrderedValue::Number(Number::from(value)))
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                Number::from_f64(value)
                    .map(OrderedValue::Number)
                    .ok_or_else(|| E::custom("JSON number is not finite"))
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(OrderedValue::String(value.to_string()))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(OrderedValue::String(value))
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(OrderedValue::Null)
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(OrderedValue::Null)
            }

            fn visit_some<D2: Deserializer<'de>>(
                self,
                deserializer: D2,
            ) -> Result<Self::Value, D2::Error> {
                Deserialize::deserialize(deserializer)
            }

            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element()? {
                    values.push(value);
                }
                Ok(OrderedValue::Array(values))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, OrderedValue>()? {
                    entries.push((key, value));
                }
                Ok(OrderedValue::Object(entries))
            }
        }

        deserializer.deserialize_any(OrderedVisitor)
    }
}

impl OrderedValue {
    /// Parse a JSON document from bytes.
    ///
    /// # Errors
    ///
    /// Returns the `serde_json` error when the input is not valid JSON.
    pub fn from_slice(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }

    /// Parse a JSON document from a string.
    ///
    /// # Errors
    ///
    /// Returns the `serde_json` error when the input is not valid JSON.
    pub fn parse_str(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }

    /// Encode with compact separators (`,` / `:`), preserving key order.
    ///
    /// # Panics
    ///
    /// Serialization of this value cannot fail for well-formed values; the
    /// `expect` documents that invariant.
    #[must_use]
    pub fn to_compact_string(&self) -> String {
        serde_json::to_string(self).expect("ordered JSON value serializes")
    }

    /// Build an empty object.
    #[must_use]
    pub fn empty_object() -> Self {
        Self::Object(Vec::new())
    }

    /// Build an object from ordered entries.
    #[must_use]
    pub fn object(entries: Vec<(String, OrderedValue)>) -> Self {
        Self::Object(entries)
    }

    /// Object entries, or `None` for non-object values.
    #[must_use]
    pub fn as_object(&self) -> Option<&[(String, OrderedValue)]> {
        match self {
            Self::Object(entries) => Some(entries),
            _ => None,
        }
    }

    /// Mutable object entries, or `None` for non-object values.
    pub fn as_object_mut(&mut self) -> Option<&mut Vec<(String, OrderedValue)>> {
        match self {
            Self::Object(entries) => Some(entries),
            _ => None,
        }
    }

    /// Array values, or `None` for non-array values.
    #[must_use]
    pub fn as_array(&self) -> Option<&[OrderedValue]> {
        match self {
            Self::Array(values) => Some(values),
            _ => None,
        }
    }

    /// Mutable array values, or `None` for non-array values.
    pub fn as_array_mut(&mut self) -> Option<&mut Vec<OrderedValue>> {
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

    /// Integer value (floats are not coerced; booleans are not integers).
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Number(number) => number.as_i64(),
            _ => None,
        }
    }

    /// Float value (integers are accepted, booleans are not).
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(number) => number.as_f64(),
            _ => None,
        }
    }

    /// Whether the value is `null`.
    #[must_use]
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    /// Python truthiness.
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

    /// Mutable look-up of one object entry.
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
    /// Returns `false` when `self` is not an object.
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

    /// Remove and return `key` (Python `dict.pop`).
    pub fn remove(&mut self, key: &str) -> Option<Self> {
        let entries = self.as_object_mut()?;
        let index = entries.iter().position(|(name, _)| name == key)?;
        Some(entries.remove(index).1)
    }
}

impl From<bool> for OrderedValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i32> for OrderedValue {
    fn from(value: i32) -> Self {
        Self::Number(Number::from(value))
    }
}

impl From<i64> for OrderedValue {
    fn from(value: i64) -> Self {
        Self::Number(Number::from(value))
    }
}

impl From<u16> for OrderedValue {
    fn from(value: u16) -> Self {
        Self::Number(Number::from(value))
    }
}

impl From<f64> for OrderedValue {
    fn from(value: f64) -> Self {
        Number::from_f64(value).map_or(Self::Null, Self::Number)
    }
}

impl From<&str> for OrderedValue {
    fn from(value: &str) -> Self {
        Self::String(value.to_string())
    }
}

impl From<String> for OrderedValue {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<Vec<OrderedValue>> for OrderedValue {
    fn from(value: Vec<OrderedValue>) -> Self {
        Self::Array(value)
    }
}

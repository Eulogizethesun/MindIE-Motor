// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! ETCD persistence port, from `motor/common/etcd/*.py`.
//!
//! The wire transport is a trait (`EtcdTransport`). [`HttpEtcdTransport`]
//! speaks the etcd v3 JSON gateway (`/v3/kv/*`, `/v3/lease/*`) through
//! [`crate::http`]; the state machine — namespaced keys, CPython-repr
//! checksums, lease locks, prefix persistence and `_data_version` — is
//! independent of the transport and is exercised with an in-memory transport
//! in the integration tests.
//!
//! The checksum is the frozen rollback contract: Python computes
//! `sha256(str(list(data.items())) + str(version) + str(timestamp))`. The
//! `str()` of a list of tuples uses CPython `repr`, so this module carries an
//! exact `repr` for JSON values (single quotes, `True`/`False`/`None`,
//! shortest round-trip floats with Python's fixed/scientific switch).

use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use base64::Engine;

use crate::http::{HttpError, SafeHttpsClient, StreamTransport};
use crate::key_encryption::sha256_hex;
use crate::standby::LeaseClient;

/// Python `UTF8_ENCODING`.
pub const UTF8_ENCODING: &str = "utf-8";
/// Lock key prefix (`locks.Lock.lock_prefix`).
pub const LOCK_PREFIX: &str = "/locks/";
/// Default lock TTL.
pub const DEFAULT_LOCK_TTL: i64 = 30;
/// Dedicated `LeaseKeepAlive` timeout (`_lease_keepalive_timeout = 3`).
pub const LEASE_KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(3);

/// Ordered JSON value. Object order is preserved because the checksum uses
/// `list(dict.items())`.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    /// `null`
    Null,
    /// `true` / `false`
    Bool(bool),
    /// Integer; the canonical decimal literal (CPython `str(int)`).
    Int(String),
    /// Float (`json.loads` produces `float` for `1.5`, `1e3`, …).
    Float(f64),
    /// String.
    Str(String),
    /// Array.
    Array(Vec<Json>),
    /// Object preserving insertion order.
    Object(Vec<(String, Json)>),
}

/// JSON parse failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonError(pub String);

impl fmt::Display for JsonError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for JsonError {}

struct Parser<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            position: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.position += 1;
        Some(byte)
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.position += 1;
        }
    }

    fn expect(&mut self, expected: u8) -> Result<(), JsonError> {
        if self.bump() == Some(expected) {
            Ok(())
        } else {
            Err(JsonError(format!(
                "expected '{}' at byte {}",
                char::from(expected),
                self.position
            )))
        }
    }

    fn parse_value(&mut self) -> Result<Json, JsonError> {
        self.skip_whitespace();
        match self.peek() {
            Some(b'n') => {
                self.expect_literal("null")?;
                Ok(Json::Null)
            }
            Some(b't') => {
                self.expect_literal("true")?;
                Ok(Json::Bool(true))
            }
            Some(b'f') => {
                self.expect_literal("false")?;
                Ok(Json::Bool(false))
            }
            Some(b'"') => Ok(Json::Str(self.parse_string()?)),
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_object(),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            Some(other) => Err(JsonError(format!(
                "unexpected byte '{}' at {}",
                char::from(other),
                self.position
            ))),
            None => Err(JsonError("unexpected end of input".to_string())),
        }
    }

    fn expect_literal(&mut self, literal: &str) -> Result<(), JsonError> {
        if self.bytes[self.position..].starts_with(literal.as_bytes()) {
            self.position += literal.len();
            Ok(())
        } else {
            Err(JsonError(format!(
                "invalid literal at byte {}",
                self.position
            )))
        }
    }

    fn parse_string(&mut self) -> Result<String, JsonError> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return Err(JsonError("unterminated string".to_string())),
                Some(b'"') => return Ok(out),
                Some(b'\\') => match self.bump() {
                    Some(b'"') => out.push('"'),
                    Some(b'\\') => out.push('\\'),
                    Some(b'/') => out.push('/'),
                    Some(b'b') => out.push('\u{0008}'),
                    Some(b'f') => out.push('\u{000c}'),
                    Some(b'n') => out.push('\n'),
                    Some(b'r') => out.push('\r'),
                    Some(b't') => out.push('\t'),
                    Some(b'u') => {
                        let first = self.parse_hex4()?;
                        let character = if (0xD800..=0xDBFF).contains(&first) {
                            self.expect(b'\\')?;
                            self.expect(b'u')?;
                            let second = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&second) {
                                return Err(JsonError("invalid surrogate pair".to_string()));
                            }
                            let code = 0x10000
                                + ((u32::from(first) - 0xD800) << 10)
                                + (u32::from(second) - 0xDC00);
                            char::from_u32(code)
                                .ok_or_else(|| JsonError("invalid code point".to_string()))?
                        } else {
                            char::from_u32(u32::from(first))
                                .ok_or_else(|| JsonError("invalid code point".to_string()))?
                        };
                        out.push(character);
                    }
                    other => {
                        return Err(JsonError(format!("invalid escape {other:?}")));
                    }
                },
                Some(byte) if byte < 0x20 => {
                    return Err(JsonError("control character in string".to_string()));
                }
                Some(byte) => {
                    // Re-decode the UTF-8 sequence starting at this byte.
                    let start = self.position - 1;
                    let width = utf8_width(byte);
                    let end = start + width;
                    if end > self.bytes.len() {
                        return Err(JsonError("truncated utf-8".to_string()));
                    }
                    let text = std::str::from_utf8(&self.bytes[start..end])
                        .map_err(|error| JsonError(error.to_string()))?;
                    out.push_str(text);
                    self.position = end;
                }
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, JsonError> {
        let mut value = 0u16;
        for _ in 0..4 {
            let byte = self
                .bump()
                .ok_or_else(|| JsonError("truncated \\u escape".to_string()))?;
            let digit = char::from(byte)
                .to_digit(16)
                .ok_or_else(|| JsonError("invalid \\u escape".to_string()))?;
            value = value * 16 + u16::try_from(digit).unwrap_or(0);
        }
        Ok(value)
    }

    fn parse_array(&mut self) -> Result<Json, JsonError> {
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.bump();
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_whitespace();
            match self.bump() {
                Some(b',') => continue,
                Some(b']') => return Ok(Json::Array(items)),
                _ => return Err(JsonError("expected ',' or ']'".to_string())),
            }
        }
    }

    fn parse_object(&mut self) -> Result<Json, JsonError> {
        self.expect(b'{')?;
        let mut entries: Vec<(String, Json)> = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.bump();
            return Ok(Json::Object(entries));
        }
        loop {
            self.skip_whitespace();
            let key = self.parse_string()?;
            self.skip_whitespace();
            self.expect(b':')?;
            let value = self.parse_value()?;
            // CPython keeps the first insertion position and the last value.
            if let Some(existing) = entries.iter_mut().find(|(name, _)| *name == key) {
                existing.1 = value;
            } else {
                entries.push((key, value));
            }
            self.skip_whitespace();
            match self.bump() {
                Some(b',') => continue,
                Some(b'}') => return Ok(Json::Object(entries)),
                _ => return Err(JsonError("expected ',' or '}'".to_string())),
            }
        }
    }

    fn parse_number(&mut self) -> Result<Json, JsonError> {
        let start = self.position;
        if self.peek() == Some(b'-') {
            self.position += 1;
        }
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.position += 1;
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.position += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.position += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.position += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.position += 1;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.position += 1;
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.position])
            .map_err(|error| JsonError(error.to_string()))?;
        if is_float {
            let value = text
                .parse::<f64>()
                .map_err(|error| JsonError(format!("invalid number {text}: {error}")))?;
            Ok(Json::Float(value))
        } else {
            let negative = text.starts_with('-');
            let digits = text.trim_start_matches('-').trim_start_matches('0');
            let normalized = if digits.is_empty() {
                "0".to_string()
            } else if negative {
                format!("-{digits}")
            } else {
                digits.to_string()
            };
            Ok(Json::Int(normalized))
        }
    }
}

fn utf8_width(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >> 5 == 0b110 {
        2
    } else if first >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

impl Json {
    /// Parse one JSON value (CPython `json.loads` semantics for our types).
    ///
    /// # Errors
    /// Returns [`JsonError`] on malformed input or trailing data.
    pub fn parse(text: &str) -> Result<Self, JsonError> {
        let mut parser = Parser::new(text);
        let value = parser.parse_value()?;
        parser.skip_whitespace();
        if parser.position != parser.bytes.len() {
            return Err(JsonError(format!(
                "trailing data at byte {}",
                parser.position
            )));
        }
        Ok(value)
    }

    /// Object entry lookup.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Self::Object(entries) => entries
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// String payload.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(text) => Some(text),
            _ => None,
        }
    }

    /// Integer payload when it fits in `i64`.
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(text) => text.parse().ok(),
            _ => None,
        }
    }

    /// Boolean payload (`true`/`1`/`false`/`0`, case-insensitive).
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(flag) => Some(*flag),
            Self::Str(text) => match text.trim().to_ascii_lowercase().as_str() {
                "true" | "1" => Some(true),
                "false" | "0" => Some(false),
                _ => None,
            },
            _ => None,
        }
    }

    /// Object entries.
    #[must_use]
    pub fn as_object(&self) -> Option<&[(String, Json)]> {
        match self {
            Self::Object(entries) => Some(entries),
            _ => None,
        }
    }
}

/// CPython `repr()` of a float (`float.__repr__`).
#[must_use]
pub fn python_float_repr(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_string();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "-inf".to_string()
        } else {
            "inf".to_string()
        };
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0".to_string()
        } else {
            "0.0".to_string()
        };
    }
    let negative = value < 0.0;
    let magnitude = value.abs();
    // Rust's Display prints the shortest round-tripping decimal in fixed
    // notation; Python switches to scientific notation based on the decimal
    // exponent (decpt <= -4 || decpt > 16).
    let text = format!("{magnitude}");
    let (integer_part, fraction_part) = match text.split_once('.') {
        Some((integer, fraction)) => (integer.to_string(), fraction.to_string()),
        None => (text, String::new()),
    };
    let combined = format!("{integer_part}{fraction_part}");
    let first_nonzero = combined
        .bytes()
        .position(|byte| byte != b'0')
        .unwrap_or(combined.len());
    if first_nonzero == combined.len() {
        return "0.0".to_string();
    }
    let digits = combined[first_nonzero..].trim_end_matches('0').to_string();
    let decpt = integer_part.len() as i64 - first_nonzero as i64;
    let mut body = if decpt <= -4 || decpt > 16 {
        let exponent = decpt - 1;
        let mantissa = if digits.len() > 1 {
            format!("{}.{}", &digits[..1], &digits[1..])
        } else {
            digits.clone()
        };
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{mantissa}e{sign}{:02}", exponent.abs())
    } else if decpt <= 0 {
        let zeros = "0".repeat((-decpt) as usize);
        format!("0.{zeros}{digits}")
    } else if decpt as usize >= digits.len() {
        let zeros = "0".repeat(decpt as usize - digits.len());
        format!("{digits}{zeros}.0")
    } else {
        let split = decpt as usize;
        format!("{}.{}", &digits[..split], &digits[split..])
    };
    if negative {
        body.insert(0, '-');
    }
    body
}

fn char_is_printable(character: char) -> bool {
    if character == ' ' {
        return true;
    }
    if character.is_control() {
        return false;
    }
    // Approximate CPython `str.isprintable`: Cc/Cf/Cs/Co/Cn/Zl/Zp/Zs are not
    // printable. The etcd payloads are ASCII/CJK in practice; control
    // characters are handled above, and the remaining private-use/surrogate
    // ranges are escaped explicitly.
    !matches!(
        character as u32,
        0x0080..=0x009F | 0x00AD | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064
            | 0xFEFF | 0xE000..=0xF8FF | 0xFFF9..=0xFFFB
    )
}

/// CPython `repr(str)`.
fn python_repr_str(value: &str) -> String {
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for character in value.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if character == quote => {
                out.push('\\');
                out.push(character);
            }
            character if character.is_ascii() && !character.is_control() => out.push(character),
            character if !character.is_ascii() && char_is_printable(character) => {
                out.push(character)
            }
            character => {
                let code = character as u32;
                if code <= 0xFF {
                    out.push_str(&format!("\\x{code:02x}"));
                } else if code <= 0xFFFF {
                    out.push_str(&format!("\\u{code:04x}"));
                } else {
                    out.push_str(&format!("\\U{code:08x}"));
                }
            }
        }
    }
    out.push(quote);
    out
}

impl Json {
    /// CPython `repr(value)` for JSON values.
    #[must_use]
    pub fn python_repr(&self) -> String {
        match self {
            Self::Null => "None".to_string(),
            Self::Bool(true) => "True".to_string(),
            Self::Bool(false) => "False".to_string(),
            Self::Int(text) => text.clone(),
            Self::Float(value) => python_float_repr(*value),
            Self::Str(text) => python_repr_str(text),
            Self::Array(items) => {
                let rendered: Vec<String> = items.iter().map(Self::python_repr).collect();
                format!("[{}]", rendered.join(", "))
            }
            Self::Object(entries) => {
                let rendered: Vec<String> = entries
                    .iter()
                    .map(|(key, value)| {
                        format!("{}: {}", python_repr_str(key), value.python_repr())
                    })
                    .collect();
                format!("{{{}}}", rendered.join(", "))
            }
        }
    }

    /// CPython `str(list(object.items()))` for an object.
    #[must_use]
    pub fn python_items_repr(&self) -> String {
        let entries = match self {
            Self::Object(entries) => entries,
            _ => return "[]".to_string(),
        };
        let rendered: Vec<String> = entries
            .iter()
            .map(|(key, value)| format!("({}, {})", python_repr_str(key), value.python_repr()))
            .collect();
        format!("[{}]", rendered.join(", "))
    }

    /// CPython `json.dumps(value, ensure_ascii=False)`.
    #[must_use]
    pub fn to_python_json(&self) -> String {
        match self {
            Self::Null => "null".to_string(),
            Self::Bool(true) => "true".to_string(),
            Self::Bool(false) => "false".to_string(),
            Self::Int(text) => text.clone(),
            Self::Float(value) if value.is_nan() => "NaN".to_string(),
            Self::Float(value) if value.is_infinite() && value.is_sign_negative() => {
                "-Infinity".to_string()
            }
            Self::Float(value) if value.is_infinite() => "Infinity".to_string(),
            Self::Float(value) => python_float_repr(*value),
            Self::Str(text) => python_json_str(text),
            Self::Array(items) => {
                let rendered: Vec<String> = items.iter().map(Self::to_python_json).collect();
                format!("[{}]", rendered.join(", "))
            }
            Self::Object(entries) => {
                let rendered: Vec<String> = entries
                    .iter()
                    .map(|(key, value)| {
                        format!("{}: {}", python_json_str(key), value.to_python_json())
                    })
                    .collect();
                format!("{{{}}}", rendered.join(", "))
            }
        }
    }
}

fn python_json_str(value: &str) -> String {
    let mut out = String::from("\"");
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000c}' => out.push_str("\\f"),
            character if u32::from(character) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => out.push(character),
        }
    }
    out.push('"');
    out
}

/// CPython `PersistentState.calculate_checksum`.
#[must_use]
pub fn calculate_checksum(data: &Json, version: i64, timestamp: f64) -> String {
    let payload = format!(
        "{}{}{}",
        data.python_items_repr(),
        version,
        python_float_repr(timestamp)
    );
    sha256_hex(payload.as_bytes())
}

/// `PersistentState` (version + timestamp + checksum).
#[derive(Debug, Clone, PartialEq)]
pub struct PersistentState {
    /// Persisted data (object).
    pub data: Json,
    /// Monotonic version.
    pub version: i64,
    /// Creation timestamp (`time.time()`).
    pub timestamp: f64,
    /// Stored checksum.
    pub checksum: String,
}

impl PersistentState {
    /// Build a state and compute its checksum.
    #[must_use]
    pub fn new(data: Json, version: i64, timestamp: f64) -> Self {
        let checksum = calculate_checksum(&data, version, timestamp);
        Self {
            data,
            version,
            timestamp,
            checksum,
        }
    }

    /// Recompute the checksum from the data, version and timestamp.
    #[must_use]
    pub fn calculate_checksum(&self) -> String {
        calculate_checksum(&self.data, self.version, self.timestamp)
    }

    /// `is_valid`: stored checksum equals the recomputed one.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.checksum == self.calculate_checksum()
    }
}

/// Python `get_key_with_namespace_and_job_name`.
#[must_use]
pub fn key_with_namespace_and_job_name(namespace: &str, job_name: &str, key: &str) -> String {
    let prefix = format!("{namespace}/{job_name}/");
    if key.starts_with(&prefix) {
        key.to_string()
    } else {
        format!("{namespace}/{job_name}{key}")
    }
}

/// Python `_prefix_range_end` (increments the last non-`0xFF` byte in place).
#[must_use]
pub fn prefix_range_end(prefix: &str) -> Vec<u8> {
    let mut bytes = prefix.as_bytes().to_vec();
    for index in (0..bytes.len()).rev() {
        if bytes[index] < 0xFF {
            bytes[index] += 1;
            break;
        }
    }
    bytes
}

/// One key/value pair returned by a range request.
pub type KvPair = (Vec<u8>, Vec<u8>);

/// ETCD transport seam. Errors are transport error text.
pub trait EtcdTransport: Send {
    /// `KV.Put`.
    ///
    /// # Errors
    /// Transport failure text.
    fn put(&mut self, key: &[u8], value: &[u8], lease: Option<i64>) -> Result<(), String>;
    /// `KV.Range` (a zero/negative `limit` means "no limit").
    ///
    /// # Errors
    /// Transport failure text.
    fn range(
        &mut self,
        key: &[u8],
        range_end: Option<&[u8]>,
        limit: i64,
    ) -> Result<Vec<KvPair>, String>;
    /// `KV.DeleteRange`, returning the deleted count.
    ///
    /// # Errors
    /// Transport failure text.
    fn delete_range(&mut self, key: &[u8], range_end: Option<&[u8]>) -> Result<i64, String>;
    /// `KV.Txn` compare-create + put; returns `succeeded`.
    ///
    /// # Errors
    /// Transport failure text.
    fn txn_create(&mut self, key: &[u8], value: &[u8], lease: i64) -> Result<bool, String>;
    /// `Lease.LeaseGrant`, returning the lease id.
    ///
    /// # Errors
    /// Transport failure text.
    fn lease_grant(&mut self, ttl: i64) -> Result<i64, String>;
    /// `Lease.LeaseKeepAlive`, returning the new TTL.
    ///
    /// # Errors
    /// Transport failure text.
    fn lease_keep_alive(&mut self, lease: i64) -> Result<i64, String>;
    /// `Lease.LeaseRevoke`.
    ///
    /// # Errors
    /// Transport failure text.
    fn lease_revoke(&mut self, lease: i64) -> Result<(), String>;
}

/// ETCD client state machine (`EtcdClient`).
pub struct EtcdClient<T: EtcdTransport> {
    transport: T,
    namespace: String,
    job_name: String,
    timeout: i64,
    keepalive_timeout: Duration,
    leases: HashMap<String, i64>,
    data_version: i64,
}

impl<T: EtcdTransport> EtcdClient<T> {
    /// Build a client from a transport and the pod namespace/job name.
    #[must_use]
    pub fn new(
        transport: T,
        namespace: impl Into<String>,
        job_name: impl Into<String>,
        timeout: i64,
    ) -> Self {
        Self {
            transport,
            namespace: namespace.into(),
            job_name: job_name.into(),
            timeout,
            keepalive_timeout: LEASE_KEEPALIVE_TIMEOUT,
            leases: HashMap::new(),
            data_version: 0,
        }
    }

    /// Build a client reading `POD_NAMESPACE` / `JOB_NAME` like Python.
    #[must_use]
    pub fn from_env(transport: T, timeout: i64) -> Self {
        Self::new(
            transport,
            std::env::var("POD_NAMESPACE").unwrap_or_default(),
            std::env::var("JOB_NAME").unwrap_or_default(),
            timeout,
        )
    }

    /// Configured timeout in seconds.
    #[must_use]
    pub fn timeout(&self) -> i64 {
        self.timeout
    }

    /// Keep-alive timeout.
    #[must_use]
    pub fn keepalive_timeout(&self) -> Duration {
        self.keepalive_timeout
    }

    /// Namespaced key (`get_key_with_namespace_and_job_name`).
    #[must_use]
    pub fn namespaced_key(&self, key: &str) -> String {
        key_with_namespace_and_job_name(&self.namespace, &self.job_name, key)
    }

    /// Current `_data_version`.
    #[must_use]
    pub fn data_version(&self) -> i64 {
        self.data_version
    }

    /// Observe a persisted version (`self._data_version = max(...)`).
    pub fn observe_version(&mut self, version: i64) {
        self.data_version = self.data_version.max(version);
    }

    /// Increment and return `_data_version`.
    pub fn bump_data_version(&mut self) -> i64 {
        self.data_version += 1;
        self.data_version
    }

    /// Acquire a lease lock; `None` means it is held elsewhere or the RPC failed.
    pub fn acquire_lock(&mut self, lock_key: &str, ttl: i64) -> Option<String> {
        let lock_key = self.namespaced_key(lock_key);
        if self.leases.contains_key(&lock_key) {
            return None;
        }
        let key = format!("{LOCK_PREFIX}{lock_key}");
        let lease = self.transport.lease_grant(ttl).ok()?;
        let mut owner = [0u8; 16];
        if getrandom::getrandom(&mut owner).is_err() {
            let _ = self.transport.lease_revoke(lease);
            return None;
        }
        match self.transport.txn_create(key.as_bytes(), &owner, lease) {
            Ok(true) => {
                self.leases.insert(lock_key, lease);
                Some(hex::encode(owner))
            }
            _ => {
                let _ = self.transport.lease_revoke(lease);
                None
            }
        }
    }

    /// Renew a lock lease; on failure local tracking is dropped without revoke.
    pub fn renew_lease(&mut self, lock_key: &str) -> bool {
        let lock_key = self.namespaced_key(lock_key);
        let Some(lease) = self.leases.get(&lock_key).copied() else {
            return false;
        };
        match self.transport.lease_keep_alive(lease) {
            Ok(ttl) if ttl > 0 => true,
            _ => {
                self.leases.remove(&lock_key);
                false
            }
        }
    }

    /// Release a lock (`LeaseRevoke`).
    pub fn release_lock(&mut self, lock_key: &str) -> bool {
        let lock_key = self.namespaced_key(lock_key);
        let Some(lease) = self.leases.get(&lock_key).copied() else {
            return false;
        };
        let released = self.transport.lease_revoke(lease).is_ok();
        self.leases.remove(&lock_key);
        released
    }

    /// Store JSON (`json.dumps(data, ensure_ascii=False)`).
    pub fn put_json(&mut self, key: &str, data: &Json, lease: Option<i64>) -> bool {
        let key = self.namespaced_key(key);
        let value = data.to_python_json();
        self.transport
            .put(key.as_bytes(), value.as_bytes(), lease)
            .is_ok()
    }

    /// Store an already-serialized model payload (`model_dump_json`).
    pub fn put_json_text(&mut self, key: &str, payload: &str, lease: Option<i64>) -> bool {
        let key = self.namespaced_key(key);
        self.transport
            .put(key.as_bytes(), payload.as_bytes(), lease)
            .is_ok()
    }

    /// Store a boolean as `"true"` / `"false"`.
    pub fn set_bool(&mut self, key: &str, value: bool, lease: Option<i64>) -> bool {
        let key = self.namespaced_key(key);
        let text = if value { "true" } else { "false" };
        self.transport
            .put(key.as_bytes(), text.as_bytes(), lease)
            .is_ok()
    }

    /// Read a boolean (`true`/`1`/`false`/`0`, whitespace and case ignored).
    pub fn get_bool(&mut self, key: &str, default: Option<bool>) -> Option<bool> {
        let key = self.namespaced_key(key);
        let values = match self.transport.range(key.as_bytes(), None, 1) {
            Ok(values) => values,
            Err(_) => return default,
        };
        let Some((_, raw)) = values.first() else {
            return default;
        };
        let text = String::from_utf8_lossy(raw).trim().to_ascii_lowercase();
        match text.as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => default,
        }
    }

    /// Delete one key.
    pub fn delete_key(&mut self, key: &str) -> bool {
        let key = self.namespaced_key(key);
        self.transport.delete_range(key.as_bytes(), None).is_ok()
    }

    /// Delete every key under a prefix.
    pub fn delete_prefix(&mut self, prefix: &str) -> bool {
        let prefix = self.namespaced_key(prefix);
        self.transport
            .delete_range(prefix.as_bytes(), Some(&prefix_range_end(&prefix)))
            .is_ok()
    }

    /// Read every key under a prefix as `(relative_key, Json)`.
    pub fn get_prefix_data(&mut self, prefix: &str) -> Vec<(String, Json)> {
        let prefix = self.namespaced_key(prefix);
        let values =
            match self
                .transport
                .range(prefix.as_bytes(), Some(&prefix_range_end(&prefix)), 0)
            {
                Ok(values) => values,
                Err(_) => return Vec::new(),
            };
        let mut data = Vec::new();
        for (full_key, raw) in values {
            let full_key = String::from_utf8_lossy(&full_key).into_owned();
            let relative = if full_key.len() > prefix.len() + 1 {
                full_key[prefix.len() + 1..].to_string()
            } else {
                String::new()
            };
            match Json::parse(&String::from_utf8_lossy(&raw)) {
                Ok(value) => data.push((relative, value)),
                Err(_) => return Vec::new(),
            }
        }
        data
    }

    /// Persist a dictionary under a lock (delete-old + put-new).
    pub fn persist_data(&mut self, key_prefix: &str, data: &Json) -> bool {
        let entries = match data {
            Json::Object(entries) => entries,
            _ => return false,
        };
        let lock_key = format!("persist_{key_prefix}");
        if self.acquire_lock(&lock_key, DEFAULT_LOCK_TTL).is_none() {
            return false;
        }
        let mut success = self.delete_prefix(key_prefix);
        if success {
            for (key, value) in entries {
                let full_key = format!("{key_prefix}/{key}");
                if !self.put_json(&full_key, value, None) {
                    success = false;
                    break;
                }
            }
        }
        if !self.release_lock(&lock_key) {
            success = false;
        }
        success
    }

    /// Restore a persisted dictionary; `None` when nothing is stored.
    pub fn restore_data(&mut self, key_prefix: &str) -> Option<Vec<(String, Json)>> {
        let data = self.get_prefix_data(key_prefix);
        if data.is_empty() {
            None
        } else {
            Some(data)
        }
    }

    /// Borrow the transport (diagnostics/tests).
    #[must_use]
    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// Mutably borrow the transport (diagnostics/tests).
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }
}

impl<T: EtcdTransport> LeaseClient for EtcdClient<T> {
    fn acquire_lock(&mut self, lock_key: &str, ttl: i64) -> Result<Option<String>, String> {
        Ok(EtcdClient::acquire_lock(self, lock_key, ttl))
    }

    fn renew_lease(&mut self, lock_key: &str) -> Result<bool, String> {
        Ok(EtcdClient::renew_lease(self, lock_key))
    }

    fn release_lock(&mut self, lock_key: &str) -> Result<(), String> {
        if EtcdClient::release_lock(self, lock_key) {
            Ok(())
        } else {
            Err(format!("failed to release lock {lock_key}"))
        }
    }

    fn get_bool(&mut self, key: &str) -> Result<bool, String> {
        EtcdClient::get_bool(self, key, Some(false))
            .ok_or_else(|| format!("failed to read boolean key {key}"))
    }

    fn set_bool(&mut self, key: &str, value: bool) -> Result<(), String> {
        if EtcdClient::set_bool(self, key, value, None) {
            Ok(())
        } else {
            Err(format!("failed to write boolean key {key}"))
        }
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|error| format!("invalid base64: {error}"))
}

fn json_i64(value: &serde_json::Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

fn json_text(value: &serde_json::Value) -> Option<String> {
    value
        .as_str()
        .map(str::to_string)
        .or_else(|| value.as_i64().map(|number| number.to_string()))
}

/// etcd v3 JSON-gateway transport (`/v3/kv/*`, `/v3/lease/*`).
pub struct HttpEtcdTransport {
    client: SafeHttpsClient<StreamTransport>,
}

impl HttpEtcdTransport {
    /// Build a transport for `host:port`, with optional client TLS material.
    ///
    /// # Errors
    /// Returns a transport error when the client cannot be built.
    pub fn new(
        host: &str,
        port: i64,
        tls: Option<crate::tls::TlsMaterial>,
        timeout: Duration,
    ) -> Result<Self, String> {
        let address = crate::net::format_address(host, port);
        let client = SafeHttpsClient::new(
            &address,
            "http",
            tls,
            crate::http::ConnectionMode::Short,
            timeout,
        )
        .map_err(|error| error.to_string())?;
        Ok(Self { client })
    }

    fn post(&self, path: &str, body: &serde_json::Value) -> Result<serde_json::Value, String> {
        match self.client.post(path, body) {
            Ok(value) => Ok(value),
            Err(HttpError::Status(error)) if error.status_code == 200 => Ok(serde_json::json!({})),
            Err(error) => Err(error.to_string()),
        }
    }
}

impl EtcdTransport for HttpEtcdTransport {
    fn put(&mut self, key: &[u8], value: &[u8], lease: Option<i64>) -> Result<(), String> {
        let mut body = serde_json::json!({
            "key": base64_encode(key),
            "value": base64_encode(value),
        });
        if let Some(lease) = lease {
            body["lease"] = serde_json::Value::String(lease.to_string());
        }
        self.post("/v3/kv/put", &body).map(|_| ())
    }

    fn range(
        &mut self,
        key: &[u8],
        range_end: Option<&[u8]>,
        limit: i64,
    ) -> Result<Vec<KvPair>, String> {
        let mut body = serde_json::json!({ "key": base64_encode(key) });
        if let Some(range_end) = range_end {
            body["range_end"] = serde_json::Value::String(base64_encode(range_end));
        }
        if limit > 0 {
            body["limit"] = serde_json::Value::String(limit.to_string());
        }
        let response = self.post("/v3/kv/range", &body)?;
        let Some(items) = response.get("kvs").and_then(|value| value.as_array()) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let key = item
                .get("key")
                .and_then(|value| value.as_str())
                .ok_or_else(|| "range response missing key".to_string())?;
            let value = item
                .get("value")
                .and_then(|value| value.as_str())
                .ok_or_else(|| "range response missing value".to_string())?;
            out.push((base64_decode(key)?, base64_decode(value)?));
        }
        Ok(out)
    }

    fn delete_range(&mut self, key: &[u8], range_end: Option<&[u8]>) -> Result<i64, String> {
        let mut body = serde_json::json!({ "key": base64_encode(key) });
        if let Some(range_end) = range_end {
            body["range_end"] = serde_json::Value::String(base64_encode(range_end));
        }
        let response = self.post("/v3/kv/deleterange", &body)?;
        Ok(response.get("deleted").and_then(json_i64).unwrap_or(0))
    }

    fn txn_create(&mut self, key: &[u8], value: &[u8], lease: i64) -> Result<bool, String> {
        let body = serde_json::json!({
            "compare": [{
                "key": base64_encode(key),
                "target": "CREATE",
                "result": "EQUAL",
                "create_revision": "0",
            }],
            "success": [{
                "requestPut": {
                    "key": base64_encode(key),
                    "value": base64_encode(value),
                    "lease": lease.to_string(),
                }
            }],
            "failure": [{
                "requestRange": { "key": base64_encode(key) }
            }],
        });
        let response = self.post("/v3/kv/txn", &body)?;
        Ok(response
            .get("succeeded")
            .and_then(|value| value.as_bool())
            .unwrap_or(false))
    }

    fn lease_grant(&mut self, ttl: i64) -> Result<i64, String> {
        let body = serde_json::json!({ "TTL": ttl.to_string(), "ID": "0" });
        let response = self.post("/v3/lease/grant", &body)?;
        response
            .get("ID")
            .and_then(json_i64)
            .ok_or_else(|| "lease grant response missing ID".to_string())
    }

    fn lease_keep_alive(&mut self, lease: i64) -> Result<i64, String> {
        let body = serde_json::json!({ "ID": lease.to_string() });
        let response = self
            .client
            .execute_first_line("POST", "/v3/lease/keepalive", Some(&body))
            .map_err(|error| error.to_string())?;
        let line = response.text();
        let value: serde_json::Value = serde_json::from_str(line.trim())
            .map_err(|error| format!("invalid keepalive response: {error}"))?;
        value
            .get("result")
            .and_then(|result| result.get("TTL"))
            .and_then(json_i64)
            .ok_or_else(|| "keepalive response missing TTL".to_string())
    }

    fn lease_revoke(&mut self, lease: i64) -> Result<(), String> {
        let body = serde_json::json!({ "ID": lease.to_string() });
        self.post("/v3/lease/revoke", &body).map(|_| ())
    }
}

// Keep the JSON helpers used by the gateway in one place; `json_text` is used
// by future RPC responses (revision fields) and is exercised in tests.
#[allow(dead_code)]
fn _json_text(value: &serde_json::Value) -> Option<String> {
    json_text(value)
}

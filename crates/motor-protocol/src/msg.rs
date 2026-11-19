// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Exact msgpack encoding for the scheduler request/response structs.
//!
//! `msgspec.Struct` encodes as a map in field order and **includes** `None`
//! fields as `nil`; `skip_serializing_if` would change frame bytes and is
//! therefore forbidden here. Values are kept in insertion order to avoid the
//! BTreeMap reordering that a generic JSON map would introduce.

use rmpv::Value as RmpValue;
use std::io::Cursor;

pub use motor_types::{DEFAULT_ZERO_COPY_THRESHOLD, ZERO_COPY_REF_KEY};

/// One msgpack value interoperable with `msgspec.msgpack`.
#[derive(Debug, Clone, PartialEq)]
pub enum MsgValue {
    Nil,
    Bool(bool),
    Int(i64),
    UInt(u64),
    F64(f64),
    Str(String),
    Bin(Vec<u8>),
    Array(Vec<MsgValue>),
    /// Ordered map. Keys are always strings in the Motor wire protocol.
    Map(Vec<(String, MsgValue)>),
}

impl MsgValue {
    /// Borrow the map entries, if this is a map.
    #[must_use]
    pub fn as_map(&self) -> Option<&[(String, MsgValue)]> {
        match self {
            Self::Map(entries) => Some(entries),
            _ => None,
        }
    }

    fn map_get(&self, key: &str) -> Option<&MsgValue> {
        self.as_map()?
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(text) => Some(text),
            _ => None,
        }
    }

    fn as_ref_index(&self) -> Option<usize> {
        if let Self::Map(entries) = self {
            if entries.len() == 1 && entries[0].0 == ZERO_COPY_REF_KEY {
                return match entries[0].1 {
                    Self::UInt(index) => usize::try_from(index).ok(),
                    Self::Int(index) if index >= 0 => usize::try_from(index).ok(),
                    _ => None,
                };
            }
        }
        None
    }
}

/// Msgpack encode / decode failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MsgpackError(pub String);

impl std::fmt::Display for MsgpackError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for MsgpackError {}

fn encode_value(value: &MsgValue, out: &mut Vec<u8>) {
    match value {
        MsgValue::Nil => rmp::encode::write_nil(out).expect("writing to a Vec never fails"),
        MsgValue::Bool(flag) => {
            rmp::encode::write_bool(out, *flag).expect("writing to a Vec never fails");
        }
        MsgValue::Int(number) => {
            // msgspec uses the unsigned family for non-negative Python ints.
            if *number >= 0 {
                rmp::encode::write_uint(out, *number as u64).expect("writing to a Vec never fails");
            } else {
                rmp::encode::write_sint(out, *number).expect("writing to a Vec never fails");
            }
        }
        MsgValue::UInt(number) => {
            rmp::encode::write_uint(out, *number).expect("writing to a Vec never fails");
        }
        MsgValue::F64(number) => {
            rmp::encode::write_f64(out, *number).expect("writing to a Vec never fails");
        }
        MsgValue::Str(text) => {
            rmp::encode::write_str(out, text).expect("writing to a Vec never fails");
        }
        MsgValue::Bin(bytes) => {
            rmp::encode::write_bin(out, bytes).expect("writing to a Vec never fails");
        }
        MsgValue::Array(items) => {
            rmp::encode::write_array_len(out, u32::try_from(items.len()).unwrap_or(u32::MAX))
                .expect("writing to a Vec never fails");
            for item in items {
                encode_value(item, out);
            }
        }
        MsgValue::Map(entries) => {
            rmp::encode::write_map_len(out, u32::try_from(entries.len()).unwrap_or(u32::MAX))
                .expect("writing to a Vec never fails");
            for (key, item) in entries {
                rmp::encode::write_str(out, key).expect("writing to a Vec never fails");
                encode_value(item, out);
            }
        }
    }
}

fn convert_value(value: RmpValue) -> Result<MsgValue, MsgpackError> {
    match value {
        RmpValue::Nil => Ok(MsgValue::Nil),
        RmpValue::Boolean(flag) => Ok(MsgValue::Bool(flag)),
        RmpValue::Integer(number) => {
            if let Some(unsigned) = number.as_u64() {
                Ok(MsgValue::UInt(unsigned))
            } else if let Some(signed) = number.as_i64() {
                Ok(MsgValue::Int(signed))
            } else {
                Err(MsgpackError("integer out of range".to_string()))
            }
        }
        RmpValue::F32(number) => Ok(MsgValue::F64(f64::from(number))),
        RmpValue::F64(number) => Ok(MsgValue::F64(number)),
        RmpValue::String(text) => text
            .into_str()
            .map(MsgValue::Str)
            .ok_or_else(|| MsgpackError("invalid utf-8 string".to_string())),
        RmpValue::Binary(bytes) => Ok(MsgValue::Bin(bytes)),
        RmpValue::Array(items) => items
            .into_iter()
            .map(convert_value)
            .collect::<Result<Vec<_>, _>>()
            .map(MsgValue::Array),
        RmpValue::Map(entries) => {
            let mut out = Vec::with_capacity(entries.len());
            for (key, item) in entries {
                let key = convert_value(key)?;
                let key = match key {
                    MsgValue::Str(text) => text,
                    other => format!("{other:?}"),
                };
                out.push((key, convert_value(item)?));
            }
            Ok(MsgValue::Map(out))
        }
        RmpValue::Ext(kind, data) => Err(MsgpackError(format!(
            "unsupported msgpack extension {kind} ({} bytes)",
            data.len()
        ))),
    }
}

/// Encode a [`MsgValue`] into msgpack bytes.
#[must_use]
pub fn encode_msgvalue(value: &MsgValue) -> Vec<u8> {
    let mut out = Vec::new();
    encode_value(value, &mut out);
    out
}

/// Decode msgpack bytes into a [`MsgValue`].
///
/// # Errors
/// Returns [`MsgpackError`] for malformed input, non-UTF-8 strings or extension types.
pub fn decode_msgvalue(bytes: &[u8]) -> Result<MsgValue, MsgpackError> {
    let mut cursor = Cursor::new(bytes);
    let value = rmpv::decode::read_value(&mut cursor)
        .map_err(|err| MsgpackError(format!("msgpack decode: {err}")))?;
    if usize::try_from(cursor.position()).unwrap_or(usize::MAX) != bytes.len() {
        return Err(MsgpackError(
            "trailing bytes after msgpack value".to_string(),
        ));
    }
    convert_value(value)
}

/// Scheduler request (`zmq_protocol.SchedulerRequest`).
#[derive(Debug, Clone, PartialEq)]
pub struct SchedulerRequest {
    pub request_type: String,
    pub request_id: String,
    pub data: MsgValue,
}

/// Scheduler response (`zmq_protocol.SchedulerResponse`).
#[derive(Debug, Clone, PartialEq)]
pub struct SchedulerResponse {
    pub response_type: String,
    pub request_id: String,
    pub data: Option<MsgValue>,
    pub error: Option<String>,
}

impl SchedulerRequest {
    /// Encode the struct as a msgpack map with `request_type/request_id/data`.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        encode_msgvalue(&MsgValue::Map(vec![
            (
                "request_type".to_string(),
                MsgValue::Str(self.request_type.clone()),
            ),
            (
                "request_id".to_string(),
                MsgValue::Str(self.request_id.clone()),
            ),
            ("data".to_string(), self.data.clone()),
        ]))
    }

    /// Decode a msgpack map into a request.
    ///
    /// # Errors
    /// Returns [`MsgpackError`] when a mandatory key is missing or mistyped.
    pub fn decode(bytes: &[u8]) -> Result<Self, MsgpackError> {
        let value = decode_msgvalue(bytes)?;
        let request_type = value
            .map_get("request_type")
            .and_then(MsgValue::as_str)
            .ok_or_else(|| MsgpackError("request_type must be a string".to_string()))?
            .to_string();
        let request_id = value
            .map_get("request_id")
            .and_then(MsgValue::as_str)
            .ok_or_else(|| MsgpackError("request_id must be a string".to_string()))?
            .to_string();
        let data = value
            .map_get("data")
            .cloned()
            .ok_or_else(|| MsgpackError("data is required".to_string()))?;
        Ok(Self {
            request_type,
            request_id,
            data,
        })
    }
}

impl SchedulerResponse {
    /// Encode the struct; `data` and `error` are always present (nil when `None`).
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        encode_msgvalue(&MsgValue::Map(vec![
            (
                "response_type".to_string(),
                MsgValue::Str(self.response_type.clone()),
            ),
            (
                "request_id".to_string(),
                MsgValue::Str(self.request_id.clone()),
            ),
            (
                "data".to_string(),
                self.data.clone().unwrap_or(MsgValue::Nil),
            ),
            (
                "error".to_string(),
                self.error.clone().map_or(MsgValue::Nil, MsgValue::Str),
            ),
        ]))
    }

    /// Decode a msgpack map into a response.
    ///
    /// # Errors
    /// Returns [`MsgpackError`] when a mandatory key is missing or mistyped.
    pub fn decode(bytes: &[u8]) -> Result<Self, MsgpackError> {
        let value = decode_msgvalue(bytes)?;
        let response_type = value
            .map_get("response_type")
            .and_then(MsgValue::as_str)
            .ok_or_else(|| MsgpackError("response_type must be a string".to_string()))?
            .to_string();
        let request_id = value
            .map_get("request_id")
            .and_then(MsgValue::as_str)
            .ok_or_else(|| MsgpackError("request_id must be a string".to_string()))?
            .to_string();
        let data = match value.map_get("data") {
            Some(MsgValue::Nil) | None => None,
            Some(other) => Some(other.clone()),
        };
        let error = match value.map_get("error") {
            Some(MsgValue::Nil) | None => None,
            Some(MsgValue::Str(text)) => Some(text.clone()),
            Some(_) => return Err(MsgpackError("error must be a string or nil".to_string())),
        };
        Ok(Self {
            response_type,
            request_id,
            data,
            error,
        })
    }
}

fn replace_large_with_refs(value: &MsgValue, threshold: usize, aux: &mut Vec<Vec<u8>>) -> MsgValue {
    match value {
        MsgValue::Map(entries) => {
            if value.as_ref_index().is_some() {
                return value.clone();
            }
            let mut out = Vec::with_capacity(entries.len());
            for (key, item) in entries {
                if matches!(item, MsgValue::Map(_) | MsgValue::Array(_)) {
                    let blob = encode_msgvalue(item);
                    if blob.len() > threshold {
                        aux.push(blob);
                        out.push((
                            key.clone(),
                            MsgValue::Map(vec![(
                                ZERO_COPY_REF_KEY.to_string(),
                                MsgValue::UInt((aux.len() - 1) as u64),
                            )]),
                        ));
                    } else {
                        out.push((key.clone(), replace_large_with_refs(item, threshold, aux)));
                    }
                } else {
                    out.push((key.clone(), item.clone()));
                }
            }
            MsgValue::Map(out)
        }
        MsgValue::Array(items) => {
            let blob = encode_msgvalue(value);
            if blob.len() > threshold {
                aux.push(blob);
                return MsgValue::Map(vec![(
                    ZERO_COPY_REF_KEY.to_string(),
                    MsgValue::UInt((aux.len() - 1) as u64),
                )]);
            }
            MsgValue::Array(
                items
                    .iter()
                    .map(|item| replace_large_with_refs(item, threshold, aux))
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

fn resolve_refs(value: &MsgValue, aux: &[Vec<u8>]) -> Result<MsgValue, MsgpackError> {
    if let Some(index) = value.as_ref_index() {
        if index >= aux.len() {
            return Err(MsgpackError(format!("zero-copy ref {index} out of range")));
        }
        let decoded = decode_msgvalue(&aux[index])?;
        return resolve_refs(&decoded, aux);
    }
    match value {
        MsgValue::Map(entries) => entries
            .iter()
            .map(|(key, item)| Ok((key.clone(), resolve_refs(item, aux)?)))
            .collect::<Result<Vec<_>, MsgpackError>>()
            .map(MsgValue::Map),
        MsgValue::Array(items) => items
            .iter()
            .map(|item| resolve_refs(item, aux))
            .collect::<Result<Vec<_>, _>>()
            .map(MsgValue::Array),
        other => Ok(other.clone()),
    }
}

/// Serialize a request; returns `[main]` or `[main, aux...]` for zero-copy frames.
#[must_use]
pub fn serialize_request(request: &SchedulerRequest) -> Vec<Vec<u8>> {
    let mut aux = Vec::new();
    let data = replace_large_with_refs(&request.data, DEFAULT_ZERO_COPY_THRESHOLD, &mut aux);
    let main = SchedulerRequest {
        request_type: request.request_type.clone(),
        request_id: request.request_id.clone(),
        data,
    }
    .encode();
    let mut frames = vec![main];
    frames.extend(aux);
    frames
}

/// Deserialize a request from one or more frames.
///
/// # Errors
/// Returns [`MsgpackError`] on malformed frames or dangling zero-copy refs.
pub fn deserialize_request(frames: &[Vec<u8>]) -> Result<SchedulerRequest, MsgpackError> {
    let main = frames
        .first()
        .ok_or_else(|| MsgpackError("empty frame list".to_string()))?;
    let mut request = SchedulerRequest::decode(main)?;
    if frames.len() > 1 {
        request.data = resolve_refs(&request.data, &frames[1..])?;
    }
    Ok(request)
}

/// Serialize a response; returns `[main]` or `[main, aux...]`.
#[must_use]
pub fn serialize_response(response: &SchedulerResponse) -> Vec<Vec<u8>> {
    let mut aux = Vec::new();
    let data = response
        .data
        .as_ref()
        .map(|value| replace_large_with_refs(value, DEFAULT_ZERO_COPY_THRESHOLD, &mut aux));
    let main = SchedulerResponse {
        response_type: response.response_type.clone(),
        request_id: response.request_id.clone(),
        data,
        error: response.error.clone(),
    }
    .encode();
    let mut frames = vec![main];
    frames.extend(aux);
    frames
}

/// Deserialize a response from one or more frames.
///
/// # Errors
/// Returns [`MsgpackError`] on malformed frames or dangling zero-copy refs.
pub fn deserialize_response(frames: &[Vec<u8>]) -> Result<SchedulerResponse, MsgpackError> {
    let main = frames
        .first()
        .ok_or_else(|| MsgpackError("empty frame list".to_string()))?;
    let mut response = SchedulerResponse::decode(main)?;
    if frames.len() > 1 {
        if let Some(data) = response.data.take() {
            response.data = Some(resolve_refs(&data, &frames[1..])?);
        }
    }
    Ok(response)
}

/// Prefix frames with ROUTER/DEALER identities.
#[must_use]
pub fn pack_send_frames(prefix: &[Vec<u8>], payload: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    let mut frames = prefix.to_vec();
    frames.extend(payload);
    frames
}

/// Extract the payload from received frames.
#[must_use]
pub fn unpack_recv_payload(parts: &[Vec<u8>], payload_start: usize) -> Vec<Vec<u8>> {
    if parts.len() <= payload_start {
        return vec![Vec::new()];
    }
    parts[payload_start..].to_vec()
}

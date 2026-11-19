// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! SSE stream handling, token-id cache and client-facing response stripping.
//!
//! Ports `motor/coordinator/router/adapters/stream.py`. The router receives a
//! complete SSE frame (or a raw JSON line), may edit its JSON object, and must
//! re-emit the frame byte-for-byte except for the replaced `data:` line, so the
//! original line endings are preserved.

use crate::json::OrderedValue;

const PROMPT_TOKEN_IDS: &str = "prompt_token_ids";
const TOKEN_IDS: &str = "token_ids";
const CHOICES: &str = "choices";
const DELTA: &str = "delta";
const CONTENT: &str = "content";
const TEXT: &str = "text";

const JSON_WHITESPACE: &[u8] = b" \t\r\n";

/// Return whether `field` occurs as a JSON object key, not as text content.
#[must_use]
pub fn contains_json_field(chunk: &[u8], field: &[u8]) -> bool {
    let mut offset = 0;
    while offset + field.len() <= chunk.len() {
        let Some(relative) = chunk[offset..]
            .windows(field.len())
            .position(|window| window == field)
        else {
            return false;
        };
        let index = offset + relative;
        let mut cursor = index + field.len();
        while cursor < chunk.len() && JSON_WHITESPACE.contains(&chunk[cursor]) {
            cursor += 1;
        }
        if cursor < chunk.len() && chunk[cursor] == b':' {
            return true;
        }
        offset = index + 1;
    }
    false
}

/// Return `true` when a chunk may carry precision-sampling fields worth parsing.
#[must_use]
pub fn stream_chunk_needs_sampling_parse(chunk: &[u8]) -> bool {
    contains_json_field(chunk, format!("\"{TOKEN_IDS}\"").as_bytes())
        || contains_json_field(chunk, format!("\"{PROMPT_TOKEN_IDS}\"").as_bytes())
        || contains_json_field(chunk, b"\"logprobs\"")
}

/// Parse one SSE/data line to a JSON object; `None` if it is not JSON.
///
/// Responses emits named SSE events (`event: ...` + `data: {...}`); the router
/// receives the complete frame, so the data line is located anywhere in it.
#[must_use]
pub fn parse_stream_chunk_json(chunk: &[u8]) -> Option<OrderedValue> {
    let text = std::str::from_utf8(chunk).ok()?;
    let mut text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(data_line) = text.lines().find(|line| line.starts_with("data:")) {
        text = data_line["data:".len()..].trim_start_matches(' ');
    }
    let value = OrderedValue::parse_str(text).ok()?;
    value.as_object()?;
    Some(value)
}

/// Remove `return_token_ids`-related fields before JSON is sent to the client.
///
/// `client_return_token_ids` keeps the token-id fields (the client asked for
/// them); `stop_reason` normalisation is applied unconditionally.
pub fn strip_openai_token_id_fields_for_client(
    object: &mut OrderedValue,
    client_return_token_ids: bool,
) {
    if !client_return_token_ids {
        object.remove(PROMPT_TOKEN_IDS);
    }
    let Some(choices) = object.get_mut(CHOICES).and_then(OrderedValue::as_array_mut) else {
        return;
    };
    for choice in choices.iter_mut() {
        if choice.as_object_mut().is_none() {
            continue;
        }
        if !client_return_token_ids {
            choice.remove(TOKEN_IDS);
            choice.remove(PROMPT_TOKEN_IDS);
        }
        if choice.get("stop_reason").and_then(OrderedValue::as_str) == Some("recomputed") {
            choice.insert("stop_reason", "stop".into());
        }
    }
}

/// Re-serialize one SSE `data:` line or a raw JSON line after in-place edits.
#[must_use]
pub fn encode_stream_chunk_bytes(original_chunk: &[u8], chunk_json: &OrderedValue) -> Vec<u8> {
    let original_text = String::from_utf8_lossy(original_chunk).into_owned();
    let raw = original_text.trim();
    let payload = chunk_json.to_compact_string();
    if raw.lines().any(|line| line.starts_with("data:")) {
        // Preserve named `event:` lines and original line endings while
        // replacing only the JSON-bearing data line.
        let mut encoded: Vec<u8> = Vec::with_capacity(original_chunk.len() + payload.len());
        for line in split_lines_keepends(&original_text) {
            let body = line.trim_end_matches(['\r', '\n']);
            let ending = &line[body.len()..];
            if body.starts_with("data:") {
                encoded.extend_from_slice(b"data: ");
                encoded.extend_from_slice(payload.as_bytes());
                encoded.extend_from_slice(ending.as_bytes());
            } else {
                encoded.extend_from_slice(line.as_bytes());
            }
        }
        return encoded;
    }
    let mut line_bytes = if raw.starts_with("data: ") {
        let mut value = Vec::with_capacity(payload.len() + 6);
        value.extend_from_slice(b"data: ");
        value.extend_from_slice(payload.as_bytes());
        value
    } else {
        payload.into_bytes()
    };
    let suffix = if original_chunk.ends_with(b"\r\n\r\n") {
        &b"\r\n\r\n"[..]
    } else if original_chunk.ends_with(b"\n\n") {
        &b"\n\n"[..]
    } else if original_chunk.ends_with(b"\r\n") {
        &b"\r\n"[..]
    } else if original_chunk.ends_with(b"\n") {
        &b"\n"[..]
    } else {
        b""
    };
    line_bytes.extend_from_slice(suffix);
    line_bytes
}

/// Accumulate `return_token_ids` response fields into `request_info`.
pub fn update_token_id_cache(request_info: &mut OrderedValue, chunk_json: &OrderedValue) {
    let mut prompt_token_ids = chunk_json
        .get(PROMPT_TOKEN_IDS)
        .filter(|value| !value.is_null());
    if prompt_token_ids.is_none() {
        prompt_token_ids = chunk_json
            .get(CHOICES)
            .and_then(OrderedValue::as_array)
            .and_then(|choices| choices.first())
            .and_then(|choice| choice.get(PROMPT_TOKEN_IDS))
            .filter(|value| !value.is_null());
    }
    if let Some(ids) = prompt_token_ids.and_then(OrderedValue::as_array) {
        let empty = request_info
            .get("cached_prompt_token_ids")
            .is_none_or(OrderedValue::is_null);
        if empty {
            request_info.insert("cached_prompt_token_ids", OrderedValue::Array(ids.to_vec()));
        }
    }

    let Some(choice) = chunk_json
        .get(CHOICES)
        .and_then(OrderedValue::as_array)
        .and_then(|choices| choices.first())
    else {
        return;
    };
    if let Some(token_ids) = choice.get(TOKEN_IDS).and_then(OrderedValue::as_array) {
        match request_info.get_mut("cached_output_token_ids") {
            Some(OrderedValue::Array(cached)) => cached.extend_from_slice(token_ids),
            _ => {
                request_info.insert(
                    "cached_output_token_ids",
                    OrderedValue::Array(token_ids.to_vec()),
                );
            }
        }
    }
    // Accumulate output text: Chat API uses delta.content, Completion uses text.
    let mut chunk_text = choice.get(DELTA).and_then(|delta| delta.get(CONTENT));
    if chunk_text.is_none() {
        chunk_text = choice.get(TEXT);
    }
    if let Some(text) = chunk_text.and_then(OrderedValue::as_str) {
        if !text.is_empty() {
            match request_info.get_mut("cached_output_text_chunks") {
                Some(OrderedValue::Array(cached)) => cached.push(text.into()),
                _ => {
                    request_info.insert(
                        "cached_output_text_chunks",
                        OrderedValue::Array(vec![text.into()]),
                    );
                }
            }
        }
    }
}

/// Strip token-id fields from one stream chunk (SSE or raw JSON line).
#[must_use]
pub fn strip_stream_chunk_bytes_for_client(chunk: &[u8], client_return_token_ids: bool) -> Vec<u8> {
    let Some(mut chunk_json) = parse_stream_chunk_json(chunk) else {
        let text = String::from_utf8_lossy(chunk).into_owned();
        if text.trim().contains("[DONE]") {
            return chunk.to_vec();
        }
        return Vec::new();
    };
    strip_openai_token_id_fields_for_client(&mut chunk_json, client_return_token_ids);
    encode_stream_chunk_bytes(chunk, &chunk_json)
}

/// Strip token-id fields from a non-streaming OpenAI-style JSON body.
pub fn strip_nonstream_response_body_for_client(
    body: &mut OrderedValue,
    client_return_token_ids: bool,
) {
    strip_openai_token_id_fields_for_client(body, client_return_token_ids);
}

/// `str.splitlines(keepends=True)` for the line terminators SSE uses.
fn split_lines_keepends(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\n' => {
                index += 1;
                lines.push(&text[start..index]);
                start = index;
            }
            b'\r' => {
                index += 1;
                if index < bytes.len() && bytes[index] == b'\n' {
                    index += 1;
                }
                lines.push(&text[start..index]);
                start = index;
            }
            _ => index += 1,
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

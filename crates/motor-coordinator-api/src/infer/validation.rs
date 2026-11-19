// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Inference-request validation (`inference_server._validate_openai_request`).
//!
//! Every branch below exists because the Python ingress rejects the body
//! before routing; changing a message or a status would change the
//! client-visible contract, so the strings are copied verbatim.

use serde_json::Value;

/// One rejected request: HTTP status plus the FastAPI `detail` string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    /// HTTP status (`400` for every validation branch).
    pub status: u16,
    /// `HTTPException.detail`.
    pub detail: String,
}

impl ValidationError {
    fn bad_request(detail: impl Into<String>) -> Self {
        Self {
            status: 400,
            detail: detail.into(),
        }
    }
}

fn field<'a>(body: &'a Value, name: &str) -> Option<&'a Value> {
    body.as_object().and_then(|object| object.get(name))
}

fn is_positive_int(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.as_i64().is_some_and(|value| value > 0),
        _ => false,
    }
}

/// `_validate_positive_int_field`: drop a non-positive-integer optional field.
fn normalise_positive_int(body: &mut Value, name: &str) {
    let invalid = body
        .as_object()
        .and_then(|object| object.get(name))
        .is_some_and(|value| !is_positive_int(value));
    if invalid {
        if let Some(object) = body.as_object_mut() {
            object.remove(name);
        }
    }
}

/// Pydantic `int` (bool is not an int).
fn is_int(value: &Value) -> bool {
    matches!(value, Value::Number(number) if number.as_i64().is_some())
}

/// Pydantic `bool` in lax mode: booleans, 0/1 and the canonical strings.
fn is_bool(value: &Value) -> bool {
    match value {
        Value::Bool(_) => true,
        Value::Number(number) => number
            .as_i64()
            .is_some_and(|value| value == 0 || value == 1),
        Value::String(text) => {
            matches!(text.trim().to_ascii_lowercase().as_str(), "true" | "false")
        }
        _ => false,
    }
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(entries) => !entries.is_empty(),
    }
}

fn assistant_tool_call(message: &Value) -> bool {
    field(message, "role").and_then(Value::as_str) == Some("assistant")
        && field(message, "tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|calls| !calls.is_empty())
}

/// `_validate_message_array`: roles, content and the assistant tool-call alias.
fn validate_messages(messages: &mut Value, field_name: &str) -> Result<(), ValidationError> {
    let Some(items) = messages.as_array_mut() else {
        return Err(ValidationError::bad_request(format!(
            "Invalid {field_name} field: must be an array"
        )));
    };
    if items.is_empty() {
        return Err(ValidationError::bad_request(format!(
            "Invalid {field_name} field: must be a non-empty array"
        )));
    }
    for (index, message) in items.iter_mut().enumerate() {
        if !message.is_object() {
            return Err(ValidationError::bad_request(format!(
                "Invalid message format at index {index}: must be an object"
            )));
        }
        let role = match field(message, "role") {
            Some(role) => role.clone(),
            None => {
                return Err(ValidationError::bad_request(format!(
                    "Invalid message at index {index}: missing role"
                )));
            }
        };
        let Some(role_name) = role.as_str() else {
            return Err(ValidationError::bad_request(format!(
                "Invalid role '{role}' at index {index}: must be system, developer, user, assistant, or tool"
            )));
        };
        if !matches!(
            role_name,
            "system" | "developer" | "user" | "assistant" | "tool"
        ) {
            return Err(ValidationError::bad_request(format!(
                "Invalid role '{role_name}' at index {index}: must be system, developer, user, assistant, or tool"
            )));
        }
        if !message
            .as_object()
            .is_some_and(|object| object.contains_key("content"))
        {
            if assistant_tool_call(message) {
                message["content"] = Value::Null;
            } else {
                return Err(ValidationError::bad_request(format!(
                    "Invalid message at index {index}: missing content"
                )));
            }
        }
    }
    Ok(())
}

/// `_validate_openai_request` for the OpenAI request family.
///
/// Mutates the body exactly like the reference: invalid `max_tokens` /
/// `max_completion_tokens` are dropped, and an assistant tool-call message
/// gains `content: null`.
pub fn validate_openai_request(body: &mut Value) -> Result<(), ValidationError> {
    if field(body, "model").is_none() {
        return Err(ValidationError::bad_request(
            "Missing required field: model",
        ));
    }
    normalise_positive_int(body, "max_tokens");
    normalise_positive_int(body, "max_completion_tokens");

    if let Some(stream) = field(body, "stream") {
        if !stream.is_null() && !is_bool(stream) {
            return Err(ValidationError::bad_request("Invalid stream field."));
        }
    }
    if let Some(min_tokens) = field(body, "min_tokens") {
        if !is_int(min_tokens) {
            return Err(ValidationError::bad_request("Invalid min_tokens field."));
        }
    }

    let min_tokens = field(body, "min_tokens")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    if is_truthy(field(body, "stream_options").unwrap_or(&Value::Null))
        && !is_truthy(field(body, "stream").unwrap_or(&Value::Null))
    {
        return Err(ValidationError::bad_request(
            "Stream options can only be defined when `stream=True`.",
        ));
    }
    let has_messages = field(body, "messages").is_some();
    let max_field = if has_messages && field(body, "max_completion_tokens").is_some() {
        "max_completion_tokens"
    } else {
        "max_tokens"
    };
    if min_tokens < 0 {
        return Err(ValidationError::bad_request(
            "min_tokens must be greater than or equal to 0.",
        ));
    }
    if let Some(max_tokens) = field(body, max_field).and_then(Value::as_i64) {
        if min_tokens > max_tokens {
            return Err(ValidationError::bad_request(format!(
                "min_tokens must be less than or equal to {max_field}."
            )));
        }
    }
    if field(body, "prompt").is_none() && !has_messages {
        return Err(ValidationError::bad_request(
            "Missing required field: prompt or messages",
        ));
    }
    if has_messages {
        let messages = body
            .as_object_mut()
            .expect("object body")
            .get_mut("messages")
            .expect("messages present");
        if !messages.is_array() {
            return Err(ValidationError::bad_request(
                "Invalid messages field: must be an array",
            ));
        }
        // Empty messages are legal only for manage requests; those carry an
        // `agent_hint` the me-less ingress does not model yet.
        if messages.as_array().is_some_and(Vec::is_empty) {
            let manage_hint = field(body, "agent_hint").is_some_and(|hint| {
                field(hint, "context_management").is_some()
                    || field(hint, "session_control").is_some()
            });
            if !manage_hint {
                return Err(ValidationError::bad_request(
                    "Invalid messages field: must be a non-empty array",
                ));
            }
        } else {
            validate_messages(messages, "messages")?;
        }
    }
    Ok(())
}

/// `isinstance(value, int)` in Python: booleans are integers.
fn python_positive_int(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_i64().is_some_and(|value| value > 0),
        _ => false,
    }
}

/// `_validate_anthropic_request` (`POST /v1/messages` and
/// `POST /v1/messages/count_tokens`).
///
/// The reference validation is deliberately narrower than the OpenAI one: it
/// never normalizes the message array, so `403`-style role checks belong to the
/// engine. `require_max_tokens` is false for the count-tokens route.
pub fn validate_anthropic_request(
    body: &Value,
    require_max_tokens: bool,
) -> Result<(), ValidationError> {
    if !field(body, "model").is_some_and(is_truthy) {
        return Err(ValidationError::bad_request(
            "Missing required field: model",
        ));
    }
    let messages_ok = field(body, "messages")
        .is_some_and(|value| matches!(value, Value::Array(items) if !items.is_empty()));
    if !messages_ok {
        return Err(ValidationError::bad_request(
            "Missing required field: messages (must be a non-empty array)",
        ));
    }
    if require_max_tokens {
        match field(body, "max_tokens") {
            None | Some(Value::Null) => {
                return Err(ValidationError::bad_request(
                    "Missing required field: max_tokens",
                ))
            }
            Some(value) if !python_positive_int(value) => {
                return Err(ValidationError::bad_request(
                    "max_tokens must be a positive integer",
                ))
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// `_validate_responses_request` (`POST /v1/responses`).
///
/// `input` is either a non-empty string or a list of Responses items; typed
/// non-message items are deferred to the engine rather than re-validated as
/// Chat messages.
pub fn validate_responses_request(body: &Value) -> Result<(), ValidationError> {
    let model_ok = matches!(field(body, "model"), Some(Value::String(text)) if !text.is_empty());
    if !model_ok {
        return Err(ValidationError::bad_request(
            "Missing or invalid required field: model",
        ));
    }
    let Some(input) = field(body, "input") else {
        return Err(ValidationError::bad_request(
            "Missing required field: input",
        ));
    };
    match input {
        Value::String(text) => {
            if text.is_empty() {
                return Err(ValidationError::bad_request(
                    "Invalid input field: must not be empty",
                ));
            }
            Ok(())
        }
        Value::Array(items) => validate_responses_input_items(items),
        _ => Err(ValidationError::bad_request(
            "Invalid input field: must be a string or array",
        )),
    }
}

/// `_validate_responses_input_items`.
fn validate_responses_input_items(items: &[Value]) -> Result<(), ValidationError> {
    if items.is_empty() {
        return Err(ValidationError::bad_request(
            "Invalid input field: must be a non-empty array",
        ));
    }
    for (index, item) in items.iter().enumerate() {
        let Some(object) = item.as_object() else {
            return Err(ValidationError::bad_request(format!(
                "Invalid input item at index {index}: must be an object"
            )));
        };
        // Python `item.get("type")` collapses an absent key and JSON null.
        let item_type = object.get("type").filter(|value| !value.is_null());
        if item_type.is_none() && !object.contains_key("role") && !object.contains_key("content") {
            return Err(ValidationError::bad_request(format!(
                "Invalid input item at index {index}: missing type or message fields"
            )));
        }
        if let Some(value) = item_type {
            if value.as_str().is_none_or(str::is_empty) {
                return Err(ValidationError::bad_request(format!(
                    "Invalid input item type at index {index}: must be a non-empty string"
                )));
            }
        }
        match item_type.and_then(Value::as_str) {
            Some("message") | None => {}
            Some(_) => continue,
        }
        let role = object.get("role");
        if role.is_none() || !object.contains_key("content") {
            return Err(ValidationError::bad_request(format!(
                "Invalid Responses message at index {index}: missing role or content"
            )));
        }
        let role_ok = role.is_some_and(|value| {
            matches!(
                value.as_str(),
                Some("system" | "developer" | "user" | "assistant")
            )
        });
        if !role_ok {
            // Python formats a string role as-is (`str("tool")`) and other
            // JSON values through their Python repr; the JSON spelling is the
            // closest stable rendering here.
            let rendered = role.map_or_else(
                || "None".to_string(),
                |value| match value.as_str() {
                    Some(text) => text.to_string(),
                    None => value.to_string(),
                },
            );
            return Err(ValidationError::bad_request(format!(
                "Invalid role '{rendered}' at index {index}: must be system, developer, user, or assistant"
            )));
        }
    }
    Ok(())
}

/// `client_expects_token_ids`: the raw request carries `return_token_ids`.
#[must_use]
pub fn client_expects_token_ids(body: &Value) -> bool {
    field(body, "return_token_ids")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn valid_chat() -> Value {
        json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}]
        })
    }

    #[test]
    fn accepts_a_minimal_chat_request() {
        let mut body = valid_chat();
        assert_eq!(validate_openai_request(&mut body), Ok(()));
    }

    #[test]
    fn rejects_missing_model() {
        let mut body = json!({"messages": [{"role": "user", "content": "hi"}]});
        let error = validate_openai_request(&mut body).expect_err("model is required");
        assert_eq!(error.detail, "Missing required field: model");
    }

    #[test]
    fn drops_invalid_max_tokens_without_failing() {
        let mut body = valid_chat();
        body["max_tokens"] = json!("many");
        assert_eq!(validate_openai_request(&mut body), Ok(()));
        assert!(body.get("max_tokens").is_none());
    }

    #[test]
    fn rejects_stream_options_without_stream() {
        let mut body = valid_chat();
        body["stream_options"] = json!({"include_usage": true});
        let error = validate_openai_request(&mut body).expect_err("stream options need stream");
        assert_eq!(
            error.detail,
            "Stream options can only be defined when `stream=True`."
        );
    }

    #[test]
    fn rejects_min_tokens_above_max_tokens() {
        let mut body = valid_chat();
        body["min_tokens"] = json!(9);
        body["max_tokens"] = json!(8);
        let error = validate_openai_request(&mut body).expect_err("min > max");
        assert_eq!(
            error.detail,
            "min_tokens must be less than or equal to max_tokens."
        );
    }

    #[test]
    fn rejects_bad_message_role_and_accepts_tool_call_without_content() {
        let mut bad = valid_chat();
        bad["messages"] = json!([{"role": "nobody", "content": "x"}]);
        assert!(validate_openai_request(&mut bad).is_err());

        let mut tool_call = valid_chat();
        tool_call["messages"] =
            json!([{"role": "assistant", "tool_calls": [{"id": "1", "type": "function"}]}]);
        assert_eq!(validate_openai_request(&mut tool_call), Ok(()));
        assert_eq!(tool_call["messages"][0]["content"], Value::Null);
    }

    #[test]
    fn rejects_empty_messages_without_manage_hint() {
        let mut body = valid_chat();
        body["messages"] = json!([]);
        let error = validate_openai_request(&mut body).expect_err("empty messages");
        assert_eq!(
            error.detail,
            "Invalid messages field: must be a non-empty array"
        );
    }

    fn anthropic_body() -> Value {
        json!({
            "model": "claude-3",
            "messages": [{"role": "user", "content": "Hello"}],
            "max_tokens": 100
        })
    }

    #[test]
    fn anthropic_accepts_a_minimal_request() {
        assert_eq!(validate_anthropic_request(&anthropic_body(), true), Ok(()));
        let mut without_max = anthropic_body();
        without_max
            .as_object_mut()
            .expect("object")
            .remove("max_tokens");
        assert_eq!(validate_anthropic_request(&without_max, false), Ok(()));
    }

    #[test]
    fn anthropic_requires_model_messages_and_max_tokens() {
        let mut missing_model = anthropic_body();
        missing_model
            .as_object_mut()
            .expect("object")
            .remove("model");
        assert_eq!(
            validate_anthropic_request(&missing_model, true)
                .expect_err("model required")
                .detail,
            "Missing required field: model"
        );

        let mut empty_model = anthropic_body();
        empty_model["model"] = json!("");
        assert!(validate_anthropic_request(&empty_model, true).is_err());

        let mut missing_messages = anthropic_body();
        missing_messages
            .as_object_mut()
            .expect("object")
            .remove("messages");
        assert_eq!(
            validate_anthropic_request(&missing_messages, true)
                .expect_err("messages required")
                .detail,
            "Missing required field: messages (must be a non-empty array)"
        );

        let mut empty_messages = anthropic_body();
        empty_messages["messages"] = json!([]);
        assert!(validate_anthropic_request(&empty_messages, true).is_err());

        let mut not_a_list = anthropic_body();
        not_a_list["messages"] = json!("nope");
        assert!(validate_anthropic_request(&not_a_list, true).is_err());

        let mut missing_max = anthropic_body();
        missing_max
            .as_object_mut()
            .expect("object")
            .remove("max_tokens");
        assert_eq!(
            validate_anthropic_request(&missing_max, true)
                .expect_err("max_tokens required")
                .detail,
            "Missing required field: max_tokens"
        );
    }

    #[test]
    fn anthropic_max_tokens_must_be_a_positive_integer() {
        for value in [json!(0), json!(-1), json!("abc"), json!(1.5), json!(null)] {
            let mut body = anthropic_body();
            body["max_tokens"] = value;
            assert!(
                validate_anthropic_request(&body, true).is_err(),
                "max_tokens must be rejected"
            );
        }
    }

    #[test]
    fn responses_accepts_string_and_message_items() {
        for input in [
            json!("Hello"),
            json!([{"role": "user", "content": "Hello"}]),
            json!([{"type": "message", "role": "user", "content": "Hello"}]),
            json!([{"role": "user", "content": [{"type": "input_text", "text": "Hello"}]}]),
            json!([{"role": "developer", "content": "Be concise"}]),
            json!([{"type": "function_call_output", "call_id": "c", "output": "42"}]),
            json!([{"type": "reasoning", "id": "r", "summary": []}]),
        ] {
            let body = json!({"model": "qwen3", "input": input});
            assert_eq!(validate_responses_request(&body), Ok(()));
        }
    }

    #[test]
    fn responses_rejects_invalid_required_fields() {
        for body in [
            json!({}),
            json!({"model": "qwen3"}),
            json!({"model": "qwen3", "input": ""}),
            json!({"model": "qwen3", "input": {}}),
            json!({"model": "qwen3", "input": []}),
            json!({"model": "", "input": "Hello"}),
            json!({"model": 1, "input": "Hello"}),
        ] {
            assert!(
                validate_responses_request(&body).is_err(),
                "{body} must be rejected"
            );
        }
    }

    #[test]
    fn responses_input_item_errors_are_verbatim() {
        for (input, detail) in [
            (
                json!([1]),
                "Invalid input item at index 0: must be an object",
            ),
            (
                json!([{}]),
                "Invalid input item at index 0: missing type or message fields",
            ),
            (
                json!([{"type": 1}]),
                "Invalid input item type at index 0: must be a non-empty string",
            ),
            (
                json!([{"type": "message", "role": "user"}]),
                "Invalid Responses message at index 0: missing role or content",
            ),
            (
                json!([{"role": "tool", "content": "x"}]),
                "Invalid role 'tool' at index 0: must be system, developer, user, or assistant",
            ),
        ] {
            let body = json!({"model": "qwen3", "input": input});
            assert_eq!(
                validate_responses_request(&body)
                    .expect_err("must fail")
                    .detail,
                detail
            );
        }
    }
}

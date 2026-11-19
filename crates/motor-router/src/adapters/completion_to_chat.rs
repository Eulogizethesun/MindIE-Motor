// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Adapt vLLM OpenAI Completion responses to the Chat Completion shape.
//!
//! Ports `motor/coordinator/router/adapters/completion_to_chat.py`.

use crate::json::OrderedValue;

const PROMPT_TOKEN_IDS: &str = "prompt_token_ids";
const CHOICES: &str = "choices";
const DELTA: &str = "delta";
const TEXT: &str = "text";
const CONTENT: &str = "content";
const TOKEN_IDS: &str = "token_ids";
const MESSAGE: &str = "message";
const ROLE: &str = "role";
const LOGPROBS: &str = "logprobs";

/// Lift a choice-level `prompt_token_ids` into the response root when absent.
fn lift_prompt_token_ids_into_root(
    root: &mut OrderedValue,
    prompt_token_ids: Option<OrderedValue>,
) {
    let Some(prompt_token_ids) = prompt_token_ids.filter(|value| !value.is_null()) else {
        return;
    };
    let target_empty = root.get(PROMPT_TOKEN_IDS).is_none_or(OrderedValue::is_null);
    if target_empty {
        root.insert(PROMPT_TOKEN_IDS, prompt_token_ids);
    }
}

fn chat_completion_id(request_id: &str) -> String {
    let base = request_id.replace("cmpl-", "").replace("chatcmpl-", "");
    format!("chatcmpl-{base}")
}

/// Return whether a non-stream response has the OpenAI Completion shape.
#[must_use]
pub fn is_completion_like_body(body: &OrderedValue) -> bool {
    if body.get("object").and_then(OrderedValue::as_str) == Some("text_completion") {
        return true;
    }
    body.get(CHOICES)
        .and_then(OrderedValue::as_array)
        .and_then(|choices| choices.first())
        .is_some_and(|choice| choice.contains_key(TEXT))
}

/// Return whether a stream chunk looks like a `text_completion` object.
#[must_use]
pub fn is_completion_like_stream_chunk(chunk_json: &OrderedValue) -> bool {
    if chunk_json.get("object").and_then(OrderedValue::as_str) == Some("text_completion") {
        return true;
    }
    let Some(choice) = chunk_json
        .get(CHOICES)
        .and_then(OrderedValue::as_array)
        .and_then(|choices| choices.first())
    else {
        return false;
    };
    if choice.get(DELTA).is_some_and(OrderedValue::is_truthy) {
        return false;
    }
    choice.contains_key(TEXT)
}

/// Rewrite `choices[0].logprobs` (Completion shape) into Chat `content[]` shape.
fn map_completion_logprobs_to_chat_content(choice: &mut OrderedValue) {
    let Some(logprobs) = choice.get(LOGPROBS) else {
        return;
    };
    let Some(token_logprobs) = logprobs
        .get("token_logprobs")
        .and_then(OrderedValue::as_array)
    else {
        return;
    };
    if token_logprobs.is_empty() {
        return;
    }
    let top_logprobs = logprobs
        .get("top_logprobs")
        .and_then(OrderedValue::as_array)
        .unwrap_or(&[]);
    let mut content: Vec<OrderedValue> = Vec::with_capacity(token_logprobs.len());
    for (index, float_logprob) in token_logprobs.iter().enumerate() {
        let Some(logprob) = float_logprob.as_f64() else {
            continue;
        };
        let mut entry = OrderedValue::object(vec![("logprob".to_string(), logprob.into())]);
        if let Some(OrderedValue::Object(sub_entries)) = top_logprobs.get(index) {
            let mut sub: Vec<OrderedValue> = Vec::with_capacity(sub_entries.len());
            for (token, value) in sub_entries {
                let Some(top_logprob) = value.as_f64() else {
                    continue;
                };
                sub.push(OrderedValue::object(vec![
                    ("token".to_string(), token.as_str().into()),
                    ("logprob".to_string(), top_logprob.into()),
                ]));
            }
            if !sub.is_empty() {
                entry.insert("top_logprobs", OrderedValue::Array(sub));
            }
        }
        content.push(entry);
    }
    if content.is_empty() {
        choice.remove(LOGPROBS);
    } else {
        choice.insert(
            LOGPROBS,
            OrderedValue::object(vec![("content".to_string(), OrderedValue::Array(content))]),
        );
    }
}

fn pop_non_null(object: &mut OrderedValue, key: &str) -> Option<OrderedValue> {
    object.remove(key).filter(|value| !value.is_null())
}

/// Mutate `chunk_json` in place: Completion stream chunk → `chat.completion.chunk`.
pub fn adapt_completion_stream_chunk_to_chat(
    chunk_json: &mut OrderedValue,
    request_id: &str,
    stream_state: &mut OrderedValue,
) {
    chunk_json.insert("object", "chat.completion.chunk".into());
    chunk_json.insert("id", chat_completion_id(request_id).into());

    let lifted_prompt_token_ids = {
        let Some(choices) = chunk_json
            .get_mut(CHOICES)
            .and_then(OrderedValue::as_array_mut)
        else {
            return;
        };
        let Some(choice) = choices.first_mut() else {
            return;
        };
        if choice.as_object_mut().is_none() {
            return;
        }
        let index = choice.get("index").cloned().unwrap_or_else(|| 0.into());
        let text = pop_non_null(choice, TEXT).filter(OrderedValue::is_truthy);
        let finish_reason = pop_non_null(choice, "finish_reason");
        let stop_reason = pop_non_null(choice, "stop_reason");
        // Map Completion logprobs into Chat content[] so precision-sampling can
        // still cache topk (and so the client still sees structured logprobs).
        map_completion_logprobs_to_chat_content(choice);
        let remapped_logprobs = pop_non_null(choice, LOGPROBS);
        let lifted_prompt_token_ids = choice.remove(PROMPT_TOKEN_IDS);

        let mut delta = OrderedValue::empty_object();
        let role_sent = stream_state
            .get("stream_role_sent")
            .is_some_and(OrderedValue::is_truthy);
        if !role_sent {
            delta.insert(ROLE, "assistant".into());
            stream_state.insert("stream_role_sent", true.into());
        }
        if let Some(text) = text {
            delta.insert(CONTENT, text);
        }

        choice.as_object_mut().expect("checked object").clear();
        choice.insert("index", index);
        choice.insert(DELTA, delta);
        if let Some(finish_reason) = finish_reason {
            choice.insert("finish_reason", finish_reason);
        }
        if let Some(stop_reason) = stop_reason {
            choice.insert("stop_reason", stop_reason);
        }
        if let Some(remapped_logprobs) = remapped_logprobs {
            choice.insert(LOGPROBS, remapped_logprobs);
        }
        lifted_prompt_token_ids
    };
    lift_prompt_token_ids_into_root(chunk_json, lifted_prompt_token_ids);
}

/// Mutate `body` in place: `text_completion` → `chat.completion`.
pub fn adapt_completion_nonstream_to_chat(body: &mut OrderedValue, request_id: &str) {
    body.insert("object", "chat.completion".into());
    body.insert("id", chat_completion_id(request_id).into());

    let lifted_prompt_token_ids = {
        let Some(choices) = body.get_mut(CHOICES).and_then(OrderedValue::as_array_mut) else {
            return;
        };
        let Some(choice) = choices.first_mut() else {
            return;
        };
        if choice.as_object_mut().is_none() {
            return;
        }
        let text = pop_non_null(choice, TEXT)
            .filter(OrderedValue::is_truthy)
            .unwrap_or_else(|| String::new().into());
        let finish_reason = pop_non_null(choice, "finish_reason");
        let stop_reason = pop_non_null(choice, "stop_reason");
        let token_ids = pop_non_null(choice, TOKEN_IDS);
        map_completion_logprobs_to_chat_content(choice);
        let remapped_logprobs = pop_non_null(choice, LOGPROBS);
        choice.remove("prompt_logprobs");
        let lifted_prompt_token_ids = choice.remove(PROMPT_TOKEN_IDS);

        choice.as_object_mut().expect("checked object").clear();
        choice.insert("index", 0.into());
        choice.insert(
            MESSAGE,
            OrderedValue::object(vec![
                (ROLE.to_string(), "assistant".into()),
                (CONTENT.to_string(), text),
            ]),
        );
        if let Some(finish_reason) = finish_reason {
            choice.insert("finish_reason", finish_reason);
        }
        if let Some(stop_reason) = stop_reason {
            choice.insert("stop_reason", stop_reason);
        }
        if let Some(token_ids) = token_ids {
            choice.insert(TOKEN_IDS, token_ids);
        }
        if let Some(remapped_logprobs) = remapped_logprobs {
            choice.insert(LOGPROBS, remapped_logprobs);
        }
        lifted_prompt_token_ids
    };
    lift_prompt_token_ids_into_root(body, lifted_prompt_token_ids);
}

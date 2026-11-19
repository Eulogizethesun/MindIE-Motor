// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `TokenizerManager` decision logic and chat-template preprocessing
//! (`scheduler/policy/kv_cache_affinity.py`, `scheduler/policy/utils.py`).
//!
//! Model loading (`transformers.AutoTokenizer`, vLLM's DeepseekV4 tokenizer,
//! retry cooldowns, `config.json` detection) is I/O and stays outside this
//! crate: [`TokenizerPort`](crate::block_offset_translator::TokenizerPort)
//! supplies encode / render, and p17 wires the concrete tokenizer. What lives
//! here is the frozen decision surface:
//!
//! * which kwargs each render path receives (standard vs DSV4, `tokenize`,
//!   `return_dict`, `continue_final_message`, `reasoning_effort`,
//!   `thinking`, reserved-key filtering);
//! * the hand-built DSV4 marker encoders (vLLM and SGLang variants) used when
//!   the engine tokenizer cannot render the template;
//! * OpenAI multipart content flattening and tool-argument coercion before the
//!   template render.
//!
//! Note: `serde_json::Map` is key-sorted, so object key order inside messages
//! is already normalized before a port sees it; the concrete renderer in p17
//! receives the same normalized values.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::block_offset_translator::{
    ChatTemplateOutput, TokenizerPort, DSV4_ASSISTANT_MARKER, DSV4_EOS_MARKER, DSV4_USER_MARKER,
};

const TEXT_CONTENT_PART_FIELDS: [(&str, &str); 5] = [
    ("text", "text"),
    ("input_text", "text"),
    ("output_text", "text"),
    ("refusal", "refusal"),
    ("thinking", "thinking"),
];

const RESERVED_TEMPLATE_KWARGS: [&str; 6] = [
    "tokenize",
    "return_dict",
    "conversation",
    "tools",
    "add_generation_prompt",
    "continue_final_message",
];

/// Python truthiness for JSON values.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(raw) => !raw.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// Flatten OpenAI string / multipart content to one string
/// (`content_parts_to_string`).
#[must_use]
pub fn content_parts_to_string(content: &Value) -> String {
    match content {
        Value::Null => String::new(),
        Value::String(raw) => raw.clone(),
        Value::Array(parts) => {
            let mut texts = Vec::new();
            for part in parts {
                match part {
                    Value::String(raw) => texts.push(raw.clone()),
                    Value::Object(part) => {
                        let part_type = part.get("type");
                        if let Some(extracted) = extract_text_from_content_part(part) {
                            texts.push(extracted);
                        } else if let Some(Value::String(part_type)) = part_type {
                            texts.push(format!("[Unsupported {part_type}]"));
                        }
                    }
                    other => texts.push(json_rendered_text(other)),
                }
            }
            texts.join("\n")
        }
        other => json_rendered_text(other),
    }
}

fn json_rendered_text(value: &Value) -> String {
    match value {
        Value::String(raw) => raw.clone(),
        other => other.to_string(),
    }
}

fn extract_text_from_content_part(part: &Map<String, Value>) -> Option<String> {
    let part_type = part.get("type")?.as_str()?;
    let field = TEXT_CONTENT_PART_FIELDS
        .iter()
        .find(|(part_type_key, _)| *part_type_key == part_type)
        .map(|(_, field)| *field)?;
    let mut value = part.get(field);
    if value.is_none() && field != "text" {
        value = part.get("text");
    }
    if value.is_none() && part_type == "thinking" {
        value = part.get("reasoning_content");
    }
    match value {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(raw)) => Some(raw.clone()),
        Some(other) if truthy(other) => Some(json_rendered_text(other)),
        Some(_) => Some(String::new()),
    }
}

fn exchange_tool_content(message: &mut Map<String, Value>) {
    if message.get("role").and_then(Value::as_str) != Some("tool") {
        return;
    }
    let Some(Value::Array(content)) = message.get("content") else {
        return;
    };
    let keep = content.iter().all(|item| {
        item.as_object()
            .is_none_or(|item| item.get("type").and_then(Value::as_str) == Some("text"))
    });
    if !keep {
        return;
    }
    let texts: Vec<String> = content
        .iter()
        .filter_map(Value::as_object)
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("text"))
        .map(|item| item.get("text").map(json_rendered_text).unwrap_or_default())
        .collect();
    message.insert(
        "content".to_string(),
        Value::String(if texts.is_empty() {
            String::new()
        } else {
            texts.join("\n")
        }),
    );
}

fn flatten_message_content(message: &mut Map<String, Value>) {
    if !message.contains_key("content") {
        return;
    }
    if message.get("role").and_then(Value::as_str) == Some("tool") {
        exchange_tool_content(message);
        return;
    }
    let flattened = content_parts_to_string(message.get("content").expect("checked"));
    message.insert("content".to_string(), Value::String(flattened));
}

fn exchange_arguments(message: &mut Map<String, Value>) {
    let is_empty = match message.get("tool_calls") {
        None => return,
        Some(Value::Array(tool_calls)) => tool_calls.is_empty(),
        Some(_) => return,
    };
    if is_empty {
        message.remove("tool_calls");
        return;
    }
    let Some(Value::Array(tool_calls)) = message.get_mut("tool_calls") else {
        return;
    };
    for tool_call in tool_calls {
        let Some(tool_call) = tool_call.as_object_mut() else {
            continue;
        };
        let is_function = tool_call
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("function")
            == "function";
        let Some(function) = tool_call.get_mut("function").and_then(Value::as_object_mut) else {
            continue;
        };
        if !is_function {
            continue;
        }
        match function.get("arguments") {
            None | Some(Value::Null) => {
                function.insert("arguments".to_string(), Value::Object(Map::new()));
            }
            Some(Value::String(raw)) if raw.is_empty() => {
                function.insert("arguments".to_string(), Value::Object(Map::new()));
            }
            Some(Value::Object(_) | Value::Array(_)) => {}
            Some(Value::String(raw)) => {
                // Python `json.loads` raises on malformed input; the caller's
                // template fallback then logs and returns no tokens.
                if let Ok(parsed) = serde_json::from_str::<Value>(raw) {
                    function.insert("arguments".to_string(), parsed);
                }
            }
            Some(other) if truthy(other) => {}
            Some(_) => {
                function.insert("arguments".to_string(), Value::Object(Map::new()));
            }
        }
    }
}

fn exchange_tools(tool: &mut Map<String, Value>) {
    let Some(function) = tool.get_mut("function").and_then(Value::as_object_mut) else {
        return;
    };
    for field in ["name", "description", "parameters"] {
        function.entry(field.to_string()).or_insert(Value::Null);
    }
}

fn preprocess_items(
    messages: &[Value],
    tools: Option<&[Value]>,
    process_tools: bool,
) -> (Vec<Value>, Option<Vec<Value>>) {
    let mut processed_messages = messages.to_vec();
    for message in &mut processed_messages {
        if let Some(message) = message.as_object_mut() {
            flatten_message_content(message);
            exchange_arguments(message);
        }
    }
    let processed_tools = tools.map(|tools| {
        let mut processed = tools.to_vec();
        if process_tools {
            for tool in &mut processed {
                if let Some(tool) = tool.as_object_mut() {
                    exchange_tools(tool);
                }
            }
        }
        processed
    });
    (processed_messages, processed_tools)
}

/// Normalize messages for standard Jinja chat templates.
#[must_use]
pub fn preprocess_messages_for_standard(messages: &[Value]) -> Vec<Value> {
    preprocess_items(messages, None, false).0
}

/// Normalize messages/tools for DeepSeek V4 tokenization.
#[must_use]
pub fn preprocess_messages_for_dsv4(
    messages: &[Value],
    tools: Option<&[Value]>,
) -> (Vec<Value>, Option<Vec<Value>>) {
    preprocess_items(messages, tools, true)
}

/// Normalize both messages and tools (generic preprocess path).
#[must_use]
pub fn preprocess_input(
    messages: &[Value],
    tools: Option<&[Value]>,
) -> (Vec<Value>, Option<Vec<Value>>) {
    preprocess_items(messages, tools, true)
}

fn truthy_object(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value
        .and_then(Value::as_object)
        .filter(|map| !map.is_empty())
}

/// DSV4 chat-template kwargs.
#[must_use]
pub fn build_dsv4_chat_template_kwargs(req_data: Option<&Value>) -> BTreeMap<String, Value> {
    let mut kwargs = BTreeMap::from([
        ("tokenize".to_string(), Value::Bool(true)),
        ("drop_thinking".to_string(), Value::Bool(true)),
    ]);
    let Some(req_data) = req_data.and_then(Value::as_object) else {
        return kwargs;
    };
    let reasoning_effort = req_data.get("reasoning_effort");
    if let Some(effort) = reasoning_effort.filter(|value| !value.is_null()) {
        kwargs.insert("reasoning_effort".to_string(), effort.clone());
    }
    if let Some(chat_template_kwargs) = req_data
        .get("chat_template_kwargs")
        .and_then(Value::as_object)
    {
        for (key, value) in chat_template_kwargs {
            kwargs.insert(key.clone(), value.clone());
        }
    }
    if let Some(effort) = reasoning_effort.filter(|value| !value.is_null()) {
        kwargs
            .entry("enable_thinking".to_string())
            .or_insert_with(|| Value::Bool(effort.as_str() != Some("none")));
    }
    kwargs
}

/// Standard chat-template kwargs.
#[must_use]
pub fn build_standard_chat_template_kwargs(
    req_data: Option<&Value>,
    tokenize: bool,
) -> BTreeMap<String, Value> {
    let mut kwargs = BTreeMap::from([
        ("add_generation_prompt".to_string(), Value::Bool(true)),
        ("tokenize".to_string(), Value::Bool(tokenize)),
    ]);
    if tokenize {
        kwargs.insert("return_dict".to_string(), Value::Bool(false));
    }
    let Some(req_data) = req_data.and_then(Value::as_object) else {
        return kwargs;
    };
    if let Some(Value::Bool(add_generation_prompt)) = req_data.get("add_generation_prompt") {
        kwargs.insert(
            "add_generation_prompt".to_string(),
            Value::Bool(*add_generation_prompt),
        );
    }
    if req_data.get("continue_final_message").is_some_and(truthy) {
        kwargs.insert("continue_final_message".to_string(), Value::Bool(true));
        kwargs.insert("add_generation_prompt".to_string(), Value::Bool(false));
    }
    if let Some(documents) = req_data.get("documents").filter(|value| !value.is_null()) {
        kwargs.insert("documents".to_string(), documents.clone());
    }
    if let Some(template_kwargs) = req_data
        .get("chat_template_kwargs")
        .and_then(Value::as_object)
    {
        for (key, value) in template_kwargs {
            if !RESERVED_TEMPLATE_KWARGS.contains(&key.as_str()) {
                kwargs.insert(key.clone(), value.clone());
            }
        }
    }
    let reasoning_effort = req_data.get("reasoning_effort");
    if let Some(effort) = reasoning_effort.filter(|value| !value.is_null()) {
        kwargs.insert("reasoning_effort".to_string(), effort.clone());
        kwargs
            .entry("enable_thinking".to_string())
            .or_insert_with(|| Value::Bool(effort.as_str() != Some("none")));
    }
    if let Some(thinking) = truthy_object(req_data.get("thinking")) {
        if !kwargs.contains_key("enable_thinking") {
            match thinking.get("type").and_then(Value::as_str) {
                Some("enabled") => {
                    kwargs.insert("enable_thinking".to_string(), Value::Bool(true));
                }
                Some("disabled") => {
                    kwargs.insert("enable_thinking".to_string(), Value::Bool(false));
                }
                _ => {}
            }
        }
    }
    kwargs
}

fn message_role(message: &Value) -> Option<&str> {
    message.as_object()?.get("role")?.as_str()
}

fn message_content(message: &Value) -> String {
    message
        .as_object()
        .and_then(|message| message.get("content"))
        .map(|content| match content {
            Value::Null => String::new(),
            Value::String(raw) => raw.clone(),
            other if truthy(other) => json_rendered_text(other),
            _ => String::new(),
        })
        .unwrap_or_default()
}

fn encode_dsv4_messages_vllm(messages: &[Value]) -> String {
    let mut parts = Vec::new();
    for message in messages {
        let Some(role) = message_role(message) else {
            continue;
        };
        let content = message_content(message);
        match role {
            "user" | "system" | "developer" => {
                parts.push(format!("{DSV4_USER_MARKER}{content}"));
            }
            "assistant" => {
                parts.push(format!("{DSV4_ASSISTANT_MARKER}{content}{DSV4_EOS_MARKER}"));
            }
            "tool" => {
                parts.push(format!("{DSV4_USER_MARKER}{content}"));
            }
            _ => {}
        }
    }
    let last_is_assistant = messages
        .last()
        .and_then(|message| message.as_object())
        .and_then(|message| message.get("role"))
        .and_then(Value::as_str)
        == Some("assistant");
    if messages.is_empty() || !last_is_assistant {
        parts.push(DSV4_ASSISTANT_MARKER.to_string());
    }
    parts.concat()
}

fn encode_dsv4_messages_sglang(messages: &[Value]) -> String {
    let normalized: Vec<&Value> = messages
        .iter()
        .filter(|message| message.is_object())
        .collect();
    let mut parts = vec!["<｜begin▁of▁sentence｜>".to_string()];
    let generation_close = format!("{DSV4_ASSISTANT_MARKER}</think>");
    for (index, message) in normalized.iter().enumerate() {
        let role = message_role(message).unwrap_or_default();
        let content = message_content(message);
        let next_role = normalized
            .get(index + 1)
            .and_then(|next| message_role(next));
        match role {
            "system" => parts.push(content),
            "user" | "developer" | "tool" => {
                parts.push(format!("{DSV4_USER_MARKER}{content}"));
                if next_role.is_none() || matches!(next_role, Some("assistant" | "latest_reminder"))
                {
                    parts.push(generation_close.clone());
                }
            }
            "assistant" => parts.push(format!("{content}{DSV4_EOS_MARKER}")),
            _ => {}
        }
    }
    if normalized.is_empty() {
        parts.push(generation_close);
    }
    parts.concat()
}

/// Frozen `TokenizerManager` configuration (model loading is external).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenizerConfig {
    /// Model path; empty disables tokenization.
    pub model_path: String,
    /// Engine family (`vllm` / `sglang`).
    pub engine_type: String,
    /// `OPENAI_STANDARD`; anything other than `STANDARD` uses the preprocess
    /// render path.
    pub openai_standard: String,
    /// Detected DeepSeek V4 model.
    pub is_dsv4: bool,
    /// vLLM `DeepseekV4Tokenizer` was loaded (enables the native render path).
    pub vllm_dsv4_tokenizer: bool,
}

impl Default for TokenizerConfig {
    fn default() -> Self {
        Self {
            model_path: String::new(),
            engine_type: "vllm".to_string(),
            openai_standard: "STANDARD".to_string(),
            is_dsv4: false,
            vllm_dsv4_tokenizer: false,
        }
    }
}

/// Pure decision layer of the shared `TokenizerManager`.
#[derive(Debug, Clone)]
pub struct TokenizerManager {
    config: TokenizerConfig,
    warned_marker_fallback: bool,
}

impl TokenizerManager {
    /// New manager with the supplied frozen config.
    #[must_use]
    pub fn new(config: TokenizerConfig) -> Self {
        Self {
            config,
            warned_marker_fallback: false,
        }
    }

    /// Whether the hand-built DSV4 marker fallback has been used at least once.
    #[must_use]
    pub fn warned_marker_fallback(&self) -> bool {
        self.warned_marker_fallback
    }

    fn is_sglang(&self) -> bool {
        self.config.engine_type.trim().to_lowercase() == "sglang"
    }

    fn tokenizer_available(&self, tokenizer: Option<&dyn TokenizerPort>) -> bool {
        // The port is the already-loaded tokenizer; `model_path` gating belongs
        // to the loader (p17).
        tokenizer.is_some()
    }

    /// Encode a plain prompt (empty when no tokenizer is available).
    #[must_use]
    pub fn encode(&self, prompt: &str, tokenizer: Option<&dyn TokenizerPort>) -> Vec<i64> {
        if !self.tokenizer_available(tokenizer) {
            return Vec::new();
        }
        tokenizer
            .and_then(|tokenizer| tokenizer.encode(prompt, true))
            .unwrap_or_default()
    }

    /// Apply the chat template; returns empty tokens on any failure
    /// (Python `apply_chat_template` contract).
    pub fn apply_chat_template(
        &mut self,
        messages: &[Value],
        tools: Option<&[Value]>,
        req_data: Option<&Value>,
        tokenizer: Option<&dyn TokenizerPort>,
    ) -> Vec<i64> {
        if !self.tokenizer_available(tokenizer) {
            return Vec::new();
        }
        let Some(tokenizer) = tokenizer else {
            return Vec::new();
        };
        if self.config.is_dsv4 {
            return self.apply_dsv4(messages, tools, req_data, tokenizer);
        }
        match self.apply_standard(messages, tools, req_data, tokenizer) {
            Some(ids) => ids,
            None => self.fallback_encode(messages, tools, req_data, tokenizer),
        }
    }

    fn apply_dsv4(
        &mut self,
        messages: &[Value],
        tools: Option<&[Value]>,
        req_data: Option<&Value>,
        tokenizer: &dyn TokenizerPort,
    ) -> Vec<i64> {
        let (messages, tools) = preprocess_messages_for_dsv4(messages, tools);
        if self.config.vllm_dsv4_tokenizer && !self.is_sglang() {
            let kwargs = build_dsv4_chat_template_kwargs(req_data);
            return match tokenizer.apply_chat_template(&messages, tools.as_deref(), true, &kwargs) {
                Some(ChatTemplateOutput::Ids(ids)) => ids,
                Some(ChatTemplateOutput::Text(text)) => {
                    tokenizer.encode(&text, false).unwrap_or_default()
                }
                // Python propagates the render failure to the outer handler,
                // which returns `[]` for DSV4 (no marker fallback).
                None => Vec::new(),
            };
        }
        self.warned_marker_fallback = true;
        self.encode_dsv4_markers(&messages, tokenizer)
    }

    fn encode_dsv4_markers(&self, messages: &[Value], tokenizer: &dyn TokenizerPort) -> Vec<i64> {
        let prompt = if self.is_sglang() {
            encode_dsv4_messages_sglang(messages)
        } else {
            encode_dsv4_messages_vllm(messages)
        };
        tokenizer.encode(&prompt, false).unwrap_or_default()
    }

    fn apply_standard(
        &self,
        messages: &[Value],
        tools: Option<&[Value]>,
        req_data: Option<&Value>,
        tokenizer: &dyn TokenizerPort,
    ) -> Option<Vec<i64>> {
        if self.config.openai_standard != "STANDARD" {
            let (messages, tools) = preprocess_input(messages, tools);
            let kwargs = build_standard_chat_template_kwargs(req_data, false);
            return match tokenizer.apply_chat_template(
                &messages,
                tools.as_deref(),
                false,
                &kwargs,
            )? {
                ChatTemplateOutput::Text(prompt) => tokenizer.encode(&prompt, true),
                ChatTemplateOutput::Ids(ids) => Some(ids),
            };
        }
        let messages = preprocess_messages_for_standard(messages);
        let kwargs = build_standard_chat_template_kwargs(req_data, true);
        match tokenizer.apply_chat_template(&messages, tools, true, &kwargs)? {
            ChatTemplateOutput::Ids(ids) => Some(ids),
            ChatTemplateOutput::Text(text) => tokenizer.encode(&text, true),
        }
    }

    fn fallback_encode(
        &self,
        messages: &[Value],
        tools: Option<&[Value]>,
        req_data: Option<&Value>,
        tokenizer: &dyn TokenizerPort,
    ) -> Vec<i64> {
        if self.config.openai_standard == "STANDARD" {
            self.apply_standard(messages, tools, req_data, tokenizer)
                .unwrap_or_default()
        } else {
            let (messages, tools) = preprocess_input(messages, tools);
            let kwargs = build_standard_chat_template_kwargs(req_data, false);
            match tokenizer.apply_chat_template(&messages, tools.as_deref(), false, &kwargs) {
                Some(ChatTemplateOutput::Text(prompt)) => {
                    tokenizer.encode(&prompt, true).unwrap_or_default()
                }
                Some(ChatTemplateOutput::Ids(ids)) => ids,
                None => Vec::new(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct RecordingTokenizer {
        ids: Vec<i64>,
        template_ids: Vec<i64>,
        template_text: String,
        last_text: std::cell::RefCell<Option<String>>,
    }

    impl RecordingTokenizer {
        fn new() -> Self {
            Self {
                ids: vec![9, 8],
                template_ids: vec![1, 2, 3],
                template_text: "rendered".to_string(),
                last_text: std::cell::RefCell::new(None),
            }
        }
    }

    impl TokenizerPort for RecordingTokenizer {
        fn convert_tokens_to_ids(&self, _token: &str) -> Option<i64> {
            None
        }
        fn encode(&self, text: &str, _add_special_tokens: bool) -> Option<Vec<i64>> {
            *self.last_text.borrow_mut() = Some(text.to_string());
            Some(self.ids.clone())
        }
        fn apply_chat_template(
            &self,
            _messages: &[Value],
            _tools: Option<&[Value]>,
            tokenize: bool,
            _kwargs: &BTreeMap<String, Value>,
        ) -> Option<ChatTemplateOutput> {
            if tokenize {
                Some(ChatTemplateOutput::Ids(self.template_ids.clone()))
            } else {
                Some(ChatTemplateOutput::Text(self.template_text.clone()))
            }
        }
    }

    #[test]
    fn standard_kwargs_include_continue_final_message_and_thinking() {
        let kwargs = build_standard_chat_template_kwargs(
            Some(&json!({
                "add_generation_prompt": false,
                "continue_final_message": true,
                "reasoning_effort": "high",
                "thinking": {"type": "disabled"},
                "documents": [{"id": 1}],
                "chat_template_kwargs": {"foo": 1, "tokenize": false, "tools": []}
            })),
            true,
        );
        assert_eq!(kwargs["add_generation_prompt"], json!(false));
        assert_eq!(kwargs["continue_final_message"], json!(true));
        assert_eq!(kwargs["tokenize"], json!(true));
        assert_eq!(kwargs["return_dict"], json!(false));
        assert_eq!(kwargs["reasoning_effort"], json!("high"));
        assert_eq!(kwargs["enable_thinking"], json!(true));
        assert_eq!(kwargs["foo"], json!(1));
        assert_eq!(kwargs["documents"], json!([{"id": 1}]));
        assert!(!kwargs.contains_key("tools"));
        // Reserved template kwargs are filtered.
        assert!(!kwargs.contains_key("conversation"));
    }

    #[test]
    fn standard_kwargs_thinking_disabled_when_no_reasoning_effort() {
        let kwargs = build_standard_chat_template_kwargs(
            Some(&json!({"thinking": {"type": "disabled"}})),
            false,
        );
        assert_eq!(kwargs["enable_thinking"], json!(false));
        assert!(!kwargs.contains_key("return_dict"));
    }

    #[test]
    fn dsv4_kwargs_drop_thinking_and_merge_template_kwargs() {
        let kwargs = build_dsv4_chat_template_kwargs(Some(&json!({
            "reasoning_effort": "none",
            "chat_template_kwargs": {"foo": "bar"}
        })));
        assert_eq!(kwargs["drop_thinking"], json!(true));
        assert_eq!(kwargs["reasoning_effort"], json!("none"));
        assert_eq!(kwargs["enable_thinking"], json!(false));
        assert_eq!(kwargs["foo"], json!("bar"));
    }

    #[test]
    fn standard_render_uses_template_ids_and_preprocesses_messages() {
        let mut manager = TokenizerManager::new(TokenizerConfig::default());
        let tokenizer = RecordingTokenizer::new();
        let messages = vec![json!({
            "role": "user",
            "content": [{"type": "text", "text": "hi"}, {"type": "image_url", "image_url": {"url": "u"}}],
            "tool_calls": [{"type": "function", "function": {"name": "f", "arguments": "{\"a\":1}"}}]
        })];
        let ids = manager.apply_chat_template(&messages, None, None, Some(&tokenizer));
        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn preprocess_flattens_multipart_and_coerces_tool_arguments() {
        let messages = vec![json!({
            "role": "user",
            "content": [
                {"type": "text", "text": "hi"},
                {"type": "image_url"},
                {"type": "input_text", "text": "there"}
            ],
            "tool_calls": [{"type": "function", "function": {"name": "f", "arguments": "{\"a\":1}"}}]
        })];
        let processed = preprocess_messages_for_standard(&messages);
        assert_eq!(
            processed[0]["content"],
            json!("hi\n[Unsupported image_url]\nthere")
        );
        assert_eq!(
            processed[0]["tool_calls"][0]["function"]["arguments"],
            json!({"a": 1})
        );
        let empty_calls = vec![json!({"role": "assistant", "tool_calls": []})];
        let processed = preprocess_messages_for_standard(&empty_calls);
        assert!(processed[0].get("tool_calls").is_none());
    }

    #[test]
    fn non_standard_render_encodes_rendered_text() {
        let mut manager = TokenizerManager::new(TokenizerConfig {
            openai_standard: "LEGACY".to_string(),
            ..TokenizerConfig::default()
        });
        let tokenizer = RecordingTokenizer::new();
        let ids = manager.apply_chat_template(
            &[json!({"role": "user", "content": "hi"})],
            None,
            None,
            Some(&tokenizer),
        );
        assert_eq!(ids, vec![9, 8]);
        assert_eq!(*tokenizer.last_text.borrow(), Some("rendered".to_string()));
    }

    #[test]
    fn dsv4_fallback_builds_vllm_and_sglang_markers() {
        let mut manager = TokenizerManager::new(TokenizerConfig {
            is_dsv4: true,
            vllm_dsv4_tokenizer: false,
            ..TokenizerConfig::default()
        });
        let tokenizer = RecordingTokenizer::new();
        let messages = vec![
            json!({"role": "user", "content": "hi"}),
            json!({"role": "assistant", "content": "yo"}),
        ];
        let ids = manager.apply_chat_template(&messages, None, None, Some(&tokenizer));
        assert_eq!(ids, vec![9, 8]);
        assert_eq!(
            tokenizer.last_text.borrow().as_deref(),
            Some("<｜User｜>hi<｜Assistant｜>yo<｜end▁of▁sentence｜>")
        );
        assert!(manager.warned_marker_fallback());

        let mut sglang = TokenizerManager::new(TokenizerConfig {
            is_dsv4: true,
            engine_type: "sglang".to_string(),
            ..TokenizerConfig::default()
        });
        let tokenizer = RecordingTokenizer::new();
        let ids = sglang.apply_chat_template(
            &[json!({"role": "user", "content": "hi"})],
            None,
            None,
            Some(&tokenizer),
        );
        assert_eq!(ids, vec![9, 8]);
        assert_eq!(
            tokenizer.last_text.borrow().as_deref(),
            Some("<｜begin▁of▁sentence｜><｜User｜>hi<｜Assistant｜></think>")
        );
    }

    #[test]
    fn empty_prompt_and_missing_tokenizer_return_empty() {
        let mut manager = TokenizerManager::new(TokenizerConfig::default());
        let tokenizer = RecordingTokenizer::new();
        assert_eq!(manager.encode("", Some(&tokenizer)), vec![9, 8]);
        assert!(manager.encode("x", None).is_empty());
        assert!(manager
            .apply_chat_template(&[], None, None, None)
            .is_empty());
    }

    #[test]
    fn non_ascii_content_passes_through_marker_encoder() {
        let mut manager = TokenizerManager::new(TokenizerConfig {
            is_dsv4: true,
            ..TokenizerConfig::default()
        });
        let tokenizer = RecordingTokenizer::new();
        manager.apply_chat_template(
            &[json!({"role": "user", "content": "你好，世界"})],
            None,
            None,
            Some(&tokenizer),
        );
        assert_eq!(
            tokenizer.last_text.borrow().as_deref(),
            Some("<｜User｜>你好，世界<｜Assistant｜>")
        );
    }
}

// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test tokenizer_manager`: special tokens / chat template kwargs / empty
//! prompt / non-ASCII, ported from the frozen Python manager contract.

use std::cell::RefCell;
use std::collections::BTreeMap;

use motor_coordinator_domain::block_offset_translator::{ChatTemplateOutput, TokenizerPort};
use motor_coordinator_domain::tokenizer_manager::{
    build_dsv4_chat_template_kwargs, build_standard_chat_template_kwargs,
    preprocess_messages_for_standard, TokenizerConfig, TokenizerManager,
};
use serde_json::{json, Value};

#[derive(Default)]
struct FakeTokenizer {
    template_ids: Vec<i64>,
    template_text: String,
    encoded: Vec<Vec<i64>>,
    texts: RefCell<Vec<String>>,
    last_kwargs: RefCell<Option<BTreeMap<String, Value>>>,
}

impl FakeTokenizer {
    fn with_ids(ids: Vec<i64>) -> Self {
        Self {
            template_ids: ids,
            ..Self::default()
        }
    }
}

impl TokenizerPort for FakeTokenizer {
    fn convert_tokens_to_ids(&self, _token: &str) -> Option<i64> {
        None
    }
    fn encode(&self, text: &str, _add_special_tokens: bool) -> Option<Vec<i64>> {
        self.texts.borrow_mut().push(text.to_string());
        Some(self.encoded.last().cloned().unwrap_or_default())
    }
    fn apply_chat_template(
        &self,
        _messages: &[Value],
        _tools: Option<&[Value]>,
        tokenize: bool,
        kwargs: &BTreeMap<String, Value>,
    ) -> Option<ChatTemplateOutput> {
        *self.last_kwargs.borrow_mut() = Some(kwargs.clone());
        if tokenize {
            Some(ChatTemplateOutput::Ids(self.template_ids.clone()))
        } else {
            Some(ChatTemplateOutput::Text(self.template_text.clone()))
        }
    }
}

#[test]
fn standard_chat_template_receives_tokenize_and_generation_kwargs() {
    let mut manager = TokenizerManager::new(TokenizerConfig::default());
    let tokenizer = FakeTokenizer::with_ids(vec![11, 12, 13]);
    let ids = manager.apply_chat_template(
        &[json!({"role": "user", "content": "hi"})],
        None,
        None,
        Some(&tokenizer),
    );
    assert_eq!(ids, vec![11, 12, 13]);
    let kwargs = tokenizer.last_kwargs.borrow().clone().expect("kwargs");
    assert_eq!(kwargs["tokenize"], json!(true));
    assert_eq!(kwargs["return_dict"], json!(false));
    assert_eq!(kwargs["add_generation_prompt"], json!(true));
}

#[test]
fn chat_template_kwargs_are_frozen_for_standard_and_dsv4() {
    let standard = build_standard_chat_template_kwargs(
        Some(&json!({
            "continue_final_message": true,
            "reasoning_effort": "none",
            "chat_template_kwargs": {"foo": "bar", "tokenize": false}
        })),
        true,
    );
    assert_eq!(standard["continue_final_message"], json!(true));
    assert_eq!(standard["add_generation_prompt"], json!(false));
    assert_eq!(standard["enable_thinking"], json!(false));
    assert_eq!(standard["foo"], json!("bar"));
    assert_eq!(standard["tokenize"], json!(true));

    let dsv4 = build_dsv4_chat_template_kwargs(Some(&json!({"reasoning_effort": "high"})));
    assert_eq!(dsv4["drop_thinking"], json!(true));
    assert_eq!(dsv4["enable_thinking"], json!(true));
}

#[test]
fn dsv4_marker_fallback_emits_frozen_special_tokens() {
    let mut manager = TokenizerManager::new(TokenizerConfig {
        is_dsv4: true,
        vllm_dsv4_tokenizer: false,
        ..TokenizerConfig::default()
    });
    let tokenizer = FakeTokenizer::default();
    manager.apply_chat_template(
        &[
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "你好"}),
            json!({"role": "assistant", "content": "ok"}),
        ],
        None,
        None,
        Some(&tokenizer),
    );
    assert_eq!(
        tokenizer.texts.borrow().first().map(String::as_str),
        Some("<｜User｜>sys<｜User｜>你好<｜Assistant｜>ok<｜end▁of▁sentence｜>")
    );
    assert!(manager.warned_marker_fallback());
}

#[test]
fn empty_prompt_is_empty_and_non_ascii_survives_preprocessing() {
    let manager = TokenizerManager::new(TokenizerConfig::default());
    let tokenizer = FakeTokenizer::default();
    assert!(manager.encode("", Some(&tokenizer)).is_empty());
    let processed = preprocess_messages_for_standard(&[json!({
        "role": "user",
        "content": [{"type": "text", "text": "中文内容"}]
    })]);
    assert_eq!(processed[0]["content"], json!("中文内容"));

    let mut manager = TokenizerManager::new(TokenizerConfig {
        is_dsv4: true,
        ..TokenizerConfig::default()
    });
    let tokenizer = FakeTokenizer::default();
    manager.apply_chat_template(
        &[json!({"role": "user", "content": "非ASCII"})],
        None,
        None,
        Some(&tokenizer),
    );
    assert_eq!(
        tokenizer.texts.borrow().first().map(String::as_str),
        Some("<｜User｜>非ASCII<｜Assistant｜>")
    );
}

#[test]
fn missing_tokenizer_returns_no_tokens() {
    let mut manager = TokenizerManager::new(TokenizerConfig::default());
    assert!(manager
        .apply_chat_template(&[json!({"role": "user"})], None, None, None)
        .is_empty());
    assert!(manager.encode("prompt", None).is_empty());
}

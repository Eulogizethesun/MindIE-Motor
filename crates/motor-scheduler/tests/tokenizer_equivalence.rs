// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p13: tokenizer decision equivalence (`p13-tokenizer-equivalence`).
//!
//! `fixtures/p13/tokenizer_equivalence.json` freezes the frozen Python
//! reference's preprocessing output, chat-template kwargs, DeepSeek V4 marker
//! strings (special tokens and non-ASCII content) and the unsupported
//! `trust_remote_code` contract.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;

use motor_coordinator_domain::block_offset_translator::{
    ChatTemplateOutput, TokenizerPort, DSV4_ASSISTANT_MARKER, DSV4_EOS_MARKER, DSV4_USER_MARKER,
};
use motor_coordinator_domain::tokenizer_manager::{
    build_dsv4_chat_template_kwargs, build_standard_chat_template_kwargs, preprocess_input,
    preprocess_messages_for_dsv4, preprocess_messages_for_standard, TokenizerConfig,
    TokenizerManager,
};
use motor_scheduler::policy::tokenizer::{
    ensure_supported_trust_remote_code, TokenizerSupportError, TRUST_REMOTE_CODE_UNSUPPORTED,
};
use serde_json::{Map, Value};

fn fixture() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/p13/tokenizer_equivalence.json");
    let text = std::fs::read_to_string(&path).expect("read tokenizer fixture");
    serde_json::from_str(&text).expect("parse tokenizer fixture")
}

fn kwargs_value(kwargs: BTreeMap<String, Value>) -> Value {
    Value::Object(Map::from_iter(kwargs))
}

#[test]
fn preprocessing_matches_the_reference() {
    let fixture = fixture();
    let preprocess = &fixture["preprocess"];
    let messages = preprocess["messages"].as_array().expect("messages").clone();
    let tools = preprocess["tools"].as_array().expect("tools").clone();

    assert_eq!(
        Value::Array(preprocess_messages_for_standard(&messages)),
        preprocess["standard_messages"]
    );
    let (dsv4_messages, dsv4_tools) = preprocess_messages_for_dsv4(&messages, Some(&tools));
    assert_eq!(Value::Array(dsv4_messages), preprocess["dsv4_messages"]);
    assert_eq!(
        Value::Array(dsv4_tools.expect("tools")),
        preprocess["dsv4_tools"]
    );
    let (input_messages, input_tools) = preprocess_input(&messages, Some(&tools));
    assert_eq!(
        Value::Array(input_messages),
        preprocess["preprocess_input_messages"]
    );
    assert_eq!(
        Value::Array(input_tools.expect("tools")),
        preprocess["preprocess_input_tools"]
    );
}

#[test]
fn chat_template_kwargs_match_the_reference() {
    let fixture = fixture();
    for case in fixture["kwargs"].as_array().expect("kwargs") {
        let req_data_value = &case["req_data"];
        let req_data = if req_data_value.is_null() {
            None
        } else {
            Some(req_data_value)
        };
        assert_eq!(
            kwargs_value(build_standard_chat_template_kwargs(req_data, true)),
            case["standard_tokenize"]
        );
        assert_eq!(
            kwargs_value(build_standard_chat_template_kwargs(req_data, false)),
            case["standard_no_tokenize"]
        );
        assert_eq!(
            kwargs_value(build_dsv4_chat_template_kwargs(req_data)),
            case["dsv4"]
        );
    }
}

struct RecordingTokenizer {
    last_text: RefCell<Option<String>>,
}

impl TokenizerPort for RecordingTokenizer {
    fn convert_tokens_to_ids(&self, _token: &str) -> Option<i64> {
        None
    }

    fn encode(&self, text: &str, _add_special_tokens: bool) -> Option<Vec<i64>> {
        *self.last_text.borrow_mut() = Some(text.to_string());
        Some(text.chars().map(|ch| i64::from(u32::from(ch))).collect())
    }

    fn apply_chat_template(
        &self,
        _messages: &[Value],
        _tools: Option<&[Value]>,
        _tokenize: bool,
        _kwargs: &BTreeMap<String, Value>,
    ) -> Option<ChatTemplateOutput> {
        None
    }
}

#[test]
fn dsv4_markers_include_special_tokens_and_non_ascii() {
    let fixture = fixture();
    for case in fixture["dsv4_markers"].as_array().expect("markers") {
        let messages = case["messages"].as_array().expect("messages").clone();
        let tools = case["tools"].as_array().cloned();
        let mut manager = TokenizerManager::new(TokenizerConfig {
            is_dsv4: true,
            vllm_dsv4_tokenizer: false,
            engine_type: case["engine_type"].as_str().expect("engine").to_string(),
            ..TokenizerConfig::default()
        });
        let recorder = RecordingTokenizer {
            last_text: RefCell::new(None),
        };
        let ids = manager.apply_chat_template(&messages, tools.as_deref(), None, Some(&recorder));
        assert_eq!(
            Value::Array(ids.iter().map(|id| Value::from(*id)).collect()),
            case["expected_ids"],
            "ids {case}"
        );
        assert_eq!(
            recorder.last_text.borrow().as_deref(),
            case["expected_text"].as_str(),
            "text {case}"
        );
    }
    let special = &fixture["special_tokens"];
    assert_eq!(special["user"], DSV4_USER_MARKER);
    assert_eq!(special["assistant"], DSV4_ASSISTANT_MARKER);
    assert_eq!(special["eos"], DSV4_EOS_MARKER);
}

#[test]
fn trust_remote_code_fails_closed_with_documented_error() {
    let fixture = fixture();
    let contract = &fixture["trust_remote_code"];
    assert!(contract["unsupported"].as_bool().expect("unsupported"));
    assert_eq!(
        contract["error"].as_str().expect("error"),
        TRUST_REMOTE_CODE_UNSUPPORTED
    );
    let error = ensure_supported_trust_remote_code(true).expect_err("must reject");
    assert_eq!(error, TokenizerSupportError::UnsupportedTrustRemoteCode);
    assert_eq!(error.to_string(), TRUST_REMOTE_CODE_UNSUPPORTED);
    assert_eq!(ensure_supported_trust_remote_code(false), Ok(()));
}

// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Shell-script half of the `vllm_to_motor.py` reference: POSIX `shlex`
//! tokenization, `export` extraction and the vLLM command pre-processing.
//!
//! The reference imports Python's `shlex`; this port reproduces `posix=True`
//! behaviour (quotes removed, backslash escapes, whitespace splits) rather than
//! shell expansion.

use regex::Regex;
use std::collections::BTreeMap;

use super::{MANUAL_FILL_PARALLEL_FIELD, SKIP_ENV_KEYS, SKIP_PARALLEL_CLI_KEYS, SKIP_RUNTIME_KEYS};
use crate::json::JsonValue;

type Config = JsonValue;

/// Python `shlex.split(text, posix=True)` for the subset used by deploy scripts.
pub fn shlex_split(text: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut chars = text.chars().peekable();
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Normal,
        Single,
        Double,
    }
    let mut state = State::Normal;

    while let Some(character) = chars.next() {
        match state {
            State::Normal => {
                if character.is_whitespace() {
                    if started {
                        tokens.push(std::mem::take(&mut current));
                        started = false;
                    }
                } else if character == '\'' {
                    state = State::Single;
                    started = true;
                } else if character == '"' {
                    state = State::Double;
                    started = true;
                } else if character == '\\' {
                    match chars.next() {
                        Some(next) => {
                            if next != '\n' {
                                current.push(next);
                                started = true;
                            } else {
                                started = true;
                            }
                        }
                        None => return Err("No escaped character".to_string()),
                    }
                } else {
                    current.push(character);
                    started = true;
                }
            }
            State::Single => {
                if character == '\'' {
                    state = State::Normal;
                } else {
                    current.push(character);
                }
            }
            State::Double => {
                if character == '"' {
                    state = State::Normal;
                } else if character == '\\' {
                    match chars.peek().copied() {
                        Some(next) if next == '"' || next == '\\' => {
                            chars.next();
                            current.push(next);
                        }
                        Some(_) => current.push(character),
                        None => current.push(character),
                    }
                } else {
                    current.push(character);
                }
            }
        }
    }

    if state != State::Normal {
        return Err("No closing quotation".to_string());
    }
    if started {
        tokens.push(current);
    }
    Ok(tokens)
}

fn strip_comment(line: &str) -> &str {
    match line.split_once('#') {
        Some((head, _)) => head,
        None => line,
    }
}

/// Keep only the `vllm serve ...` portion of a shell script.
pub fn extract_vllm_command_text(text: &str) -> String {
    let command = Regex::new(r"\bvllm\s+serve\b").expect("valid vllm serve matcher");
    let mut chunks: Vec<&str> = Vec::new();
    let mut started = false;
    for line in text.lines() {
        let stripped = strip_comment(line).trim();
        if stripped.is_empty() {
            continue;
        }
        if command.is_match(stripped) {
            started = true;
        }
        if started {
            chunks.push(stripped);
        }
    }
    if chunks.is_empty() {
        return text.to_string();
    }
    chunks.join("\n")
}

pub fn normalize_script_text(text: &str) -> String {
    let continuation = Regex::new(r"\\\s*\r?\n").expect("valid continuation matcher");
    let trailing = Regex::new(r"(?m)\s*\\\s*$").expect("valid trailing matcher");
    let collapsed = continuation.replace_all(text, " ");
    let collapsed = trailing.replace_all(&collapsed, "");
    let mut lines = Vec::new();
    for line in collapsed.lines() {
        let stripped = strip_comment(line).trim();
        if !stripped.is_empty() {
            lines.push(stripped);
        }
    }
    lines.join(" ")
}

pub fn fold_multiline_quoted_json_flags(text: &str) -> String {
    let pattern =
        Regex::new(r"(?s)(--[\w-]+)\s*'\s*(\{.*?\})\s*'").expect("valid json flag matcher");
    pattern
        .replace_all(text, |captures: &regex::Captures<'_>| {
            let flag = &captures[1];
            let compact = captures[2].split_whitespace().collect::<Vec<_>>().join(" ");
            format!("{} '{}'", flag, compact)
        })
        .into_owned()
}

pub fn neutralize_shell_vars_for_parse(text: &str) -> String {
    let braced = Regex::new(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}").expect("valid braced var matcher");
    let replaced = braced.replace_all(text, |captures: &regex::Captures<'_>| {
        let name = &captures[1];
        if name.chars().all(|c| c.is_ascii_digit()) {
            captures[0].to_string()
        } else if name == "MODEL_PATH" {
            "/placeholder/model".to_string()
        } else {
            "placeholder".to_string()
        }
    });
    let bare = Regex::new(r"\$([A-Za-z_][A-Za-z0-9_]*)").expect("valid bare var matcher");
    bare.replace_all(&replaced, |captures: &regex::Captures<'_>| {
        let name = &captures[1];
        if name.chars().all(|c| c.is_ascii_digit()) {
            captures[0].to_string()
        } else {
            "placeholder".to_string()
        }
    })
    .into_owned()
}

pub fn substitute_shell_vars(text: &str, variables: &BTreeMap<String, String>) -> String {
    let pattern = Regex::new(r"\$(\d+)|\$\{(\d+)\}").expect("valid numbered var matcher");
    pattern
        .replace_all(text, |captures: &regex::Captures<'_>| {
            let name = captures
                .get(1)
                .or_else(|| captures.get(2))
                .map(|item| item.as_str())
                .unwrap_or("");
            match variables.get(name) {
                Some(value) => value.clone(),
                None => captures[0].to_string(),
            }
        })
        .into_owned()
}

pub fn prepare_command_text_for_parse(text: &str) -> String {
    let normalized = normalize_script_text(text);
    let folded = fold_multiline_quoted_json_flags(&normalized);
    neutralize_shell_vars_for_parse(&folded)
}

fn expand_inline_assignments(tokens: Vec<String>) -> Vec<String> {
    let mut expanded = Vec::new();
    for token in tokens {
        if let Some(rest) = token.strip_prefix("--") {
            if let Some((key, value)) = rest.split_once('=') {
                expanded.push(format!("--{}", key));
                expanded.push(value.to_string());
                continue;
            }
        }
        expanded.push(token);
    }
    expanded
}

pub fn script_to_cli_tokens(
    text: &str,
    variables: &BTreeMap<String, String>,
) -> Result<Vec<String>, String> {
    let command_text = extract_vllm_command_text(text);
    let normalized = prepare_command_text_for_parse(&command_text);
    let substituted = substitute_shell_vars(&normalized, variables);
    let mut tokens = shlex_split(&substituted)?;
    if tokens.first().map(|item| item.as_str()) == Some("vllm") {
        tokens.remove(0);
    }
    if tokens.first().map(|item| item.as_str()) == Some("serve") {
        tokens.remove(0);
    }
    Ok(expand_inline_assignments(tokens))
}

fn parse_python_int(raw: &str) -> Option<i64> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let (sign, digits) = match text.as_bytes()[0] {
        b'-' => (-1i64, &text[1..]),
        b'+' => (1i64, &text[1..]),
        _ => (1i64, text),
    };
    if digits.is_empty() {
        return None;
    }
    let mut value: i64 = 0;
    let mut previous_underscore = true;
    for character in digits.chars() {
        if character == '_' {
            if previous_underscore {
                return None;
            }
            previous_underscore = true;
            continue;
        }
        previous_underscore = false;
        let digit = character.to_digit(10)? as i64;
        value = value.checked_mul(10)?.checked_add(digit)?;
    }
    if previous_underscore {
        return None;
    }
    Some(sign * value)
}

pub fn try_parse_json_text(raw: &str) -> Option<JsonValue> {
    let text = raw.trim();
    if text.is_empty() || !(text.starts_with('{') || text.starts_with('[')) {
        return None;
    }
    let text = text.replace("\\\"", "\"");
    JsonValue::parse(&text).ok()
}

/// Coerce a CLI token value the way `_coerce` does.
pub fn coerce(raw: &str) -> JsonValue {
    let lowered = raw.to_lowercase();
    if lowered == "true" {
        return JsonValue::Bool(true);
    }
    if lowered == "false" {
        return JsonValue::Bool(false);
    }
    if let Some(parsed) = try_parse_json_text(raw) {
        return parsed;
    }
    if let Some(number) = parse_python_int(raw) {
        return JsonValue::Int(number);
    }
    if let Ok(number) = raw.trim().parse::<f64>() {
        return JsonValue::Float(number);
    }
    JsonValue::Str(raw.to_string())
}

pub fn set_config(config: &mut Config, key: &str, value: JsonValue) {
    if !key.contains('.') {
        config.set(key, value);
        return;
    }
    let mut parts = key.split('.').collect::<Vec<_>>();
    let last = parts.pop().unwrap_or(key).replace('-', "_");
    let mut node = config;
    for part in parts {
        let name = part.replace('-', "_");
        let current = node.get(&name).cloned();
        if !current.map(|item| item.is_object()).unwrap_or(false) {
            node.set(&name, JsonValue::object());
        }
        node = node.get_mut(&name).expect("config node exists");
    }
    node.set(&last, value);
}

pub fn cli_to_config(tokens: &[String]) -> Config {
    let mut config = JsonValue::object();
    let mut index = 0;
    while index < tokens.len() {
        let head = &tokens[index];
        index += 1;
        if !head.starts_with("--") {
            if config.get("model").is_none() {
                config.set("model", JsonValue::Str(head.clone()));
            }
            continue;
        }
        let key = &head[2..];
        if index < tokens.len() && !tokens[index].starts_with("--") {
            let value = &tokens[index];
            set_config(&mut config, key, coerce(value));
            index += 1;
        } else {
            set_config(&mut config, key, JsonValue::Bool(true));
        }
    }
    config
}

pub fn is_skip_key(cli_key: &str, include_parallel: bool) -> bool {
    let normalized = cli_key.replace('-', "_");
    if SKIP_RUNTIME_KEYS.iter().any(|item| *item == normalized) {
        return true;
    }
    if !include_parallel
        && SKIP_PARALLEL_CLI_KEYS
            .iter()
            .any(|item| *item == normalized)
    {
        return true;
    }
    false
}

fn unquote_shell_value(raw: &str) -> String {
    let chars = raw.chars().collect::<Vec<_>>();
    if chars.len() >= 2
        && chars[0] == chars[chars.len() - 1]
        && (chars[0] == '"' || chars[0] == '\'')
    {
        return chars[1..chars.len() - 1].iter().collect();
    }
    raw.to_string()
}

fn coerce_env_value(raw: &str) -> JsonValue {
    let lowered = raw.to_lowercase();
    if lowered == "true" || lowered == "false" {
        return JsonValue::Str(lowered);
    }
    let digits_only = !raw.is_empty() && raw.chars().all(|c| c.is_ascii_digit());
    let negative =
        raw.starts_with('-') && raw.len() > 1 && raw[1..].chars().all(|c| c.is_ascii_digit());
    if digits_only || negative {
        if let Ok(number) = raw.parse::<i64>() {
            return JsonValue::Int(number);
        }
    }
    JsonValue::Str(raw.to_string())
}

fn value_has_shell_var_ref(raw: &str) -> bool {
    let pattern = Regex::new(r"\$(?:\{[^}]+\}|[A-Za-z_][A-Za-z0-9_]*|\d+)").expect("valid var ref");
    pattern.is_match(raw)
}

/// Parse `export KEY=VALUE` lines that appear before `vllm serve`.
pub fn parse_script_exports(text: &str) -> Config {
    let serve = Regex::new(r"\bvllm\s+serve\b").expect("valid serve matcher");
    let local = Regex::new(r"(?i)^(nic_name|local_ip)=").expect("valid local matcher");
    let export =
        Regex::new(r"^export\s+([A-Za-z_][A-Za-z0-9_]*)=(.*)$").expect("valid export matcher");
    let mut exports = JsonValue::object();
    for line in text.lines() {
        let stripped = strip_comment(line).trim();
        if stripped.is_empty() {
            continue;
        }
        if serve.is_match(stripped) {
            break;
        }
        if local.is_match(stripped) {
            continue;
        }
        let captures = match export.captures(stripped) {
            Some(captures) => captures,
            None => continue,
        };
        let key = captures[1].to_string();
        let raw_value = captures[2].trim();
        if SKIP_ENV_KEYS.iter().any(|item| *item == key) || value_has_shell_var_ref(raw_value) {
            continue;
        }
        let value = coerce_env_value(&unquote_shell_value(raw_value));
        exports.set(&key, value);
    }
    exports
}

/// Placeholder parallel fields used by the separate-scenario fallback.
pub fn apply_parallel_manual_fill_placeholders(user_config: &mut JsonValue) {
    let deploy = user_config
        .get_mut("motor_deploy_config")
        .expect("motor_deploy_config present");
    for key in [
        "single_p_instance_pod_num",
        "single_d_instance_pod_num",
        "p_pod_npu_num",
        "d_pod_npu_num",
    ] {
        deploy.set(key, JsonValue::Str(MANUAL_FILL_PARALLEL_FIELD.to_string()));
    }
    for role_key in ["motor_engine_prefill_config", "motor_engine_decode_config"] {
        if let Some(engine) = user_config
            .get_mut(role_key)
            .and_then(|role| role.get_mut("engine_config"))
        {
            for key in [
                "data_parallel_size",
                "tensor_parallel_size",
                "pipeline_parallel_size",
                "data_parallel_rpc_port",
            ] {
                engine.set(key, JsonValue::Str(MANUAL_FILL_PARALLEL_FIELD.to_string()));
            }
        }
    }
}

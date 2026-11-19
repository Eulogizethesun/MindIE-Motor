// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Translate `CacheControl.msg_offset` and `ContextEdit.start/end` from
//! message-level indices into PagedAttention block coordinates
//! (`domain/block_offset_translator.py`).
//!
//! Tokenization is I/O + model-dependent, so it is a [`TokenizerPort`]. The
//! calculator algorithms are otherwise pure and model-family specific:
//!
//! * [`messages_table_standard`] / [`tools_table_standard`] — chat-marker
//!   counting (`<|im_start|>` and friends) plus 1+N tool renders;
//! * [`messages_table_dsv4`] / [`tools_table_dsv4`] — DeepSeek V4 marker scan
//!   and a single full render + reverse `{` scan.
//!
//! Every helper fails open (`None`) exactly where Python does; callers then
//! leave the server-side offsets unset.

use serde_json::Value;

use crate::agent_hint::{AgentHintInfo, CacheControl, ContextEdit};

/// DSV4 user/developer/tool marker.
pub const DSV4_USER_MARKER: &str = "<｜User｜>";
/// DSV4 assistant marker.
pub const DSV4_ASSISTANT_MARKER: &str = "<｜Assistant｜>";
/// DSV4 end-of-sentence marker.
pub const DSV4_EOS_MARKER: &str = "<｜end▁of▁sentence｜>";
/// Chat markers tried by the standard calculator, in order.
pub const CHAT_MARKER_CANDIDATES: [&str; 4] =
    ["<|im_start|>", "<|begin_of_text|>", "<|user|>", "<|sep|>"];

/// Output of a chat-template render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatTemplateOutput {
    /// `tokenize=True` result.
    Ids(Vec<i64>),
    /// `tokenize=False` result.
    Text(String),
}

/// Tokenizer operations used by the offset translator and the tokenizer
/// manager. `None` models the Python exception / unavailable-tokenizer path.
pub trait TokenizerPort {
    /// Single-token id for `token`.
    fn convert_tokens_to_ids(&self, token: &str) -> Option<i64>;
    /// Unknown-token id (default: none).
    fn unk_token_id(&self) -> Option<i64> {
        None
    }
    /// Encode text.
    fn encode(&self, text: &str, add_special_tokens: bool) -> Option<Vec<i64>>;
    /// Decode ids.
    fn decode(&self, _ids: &[i64]) -> Option<String> {
        None
    }
    /// Render a chat template (`add_generation_prompt` is always true here).
    fn apply_chat_template(
        &self,
        _messages: &[Value],
        _tools: Option<&[Value]>,
        _tokenize: bool,
        _kwargs: &std::collections::BTreeMap<String, Value>,
    ) -> Option<ChatTemplateOutput> {
        None
    }
    /// Whether this is vLLM's DeepSeek V4 tokenizer wrapper.
    fn is_dsv4(&self) -> bool {
        false
    }
}

fn try_get_token_id(tokenizer: &dyn TokenizerPort, token: &str) -> Option<i64> {
    let token_id = tokenizer.convert_tokens_to_ids(token)?;
    if tokenizer.unk_token_id() == Some(token_id) {
        return None;
    }
    let encoded = tokenizer.encode(token, false)?;
    (encoded == [token_id]).then_some(token_id)
}

fn template_ids(
    tokenizer: &dyn TokenizerPort,
    messages: &[Value],
    tools: Option<&[Value]>,
) -> Option<Vec<i64>> {
    let kwargs = std::collections::BTreeMap::from([
        ("add_generation_prompt".to_string(), Value::Bool(true)),
        ("tokenize".to_string(), Value::Bool(true)),
        ("return_dict".to_string(), Value::Bool(false)),
    ]);
    match tokenizer.apply_chat_template(messages, tools, true, &kwargs)? {
        ChatTemplateOutput::Ids(ids) if !ids.is_empty() => Some(ids),
        _ => None,
    }
}

fn template_text(
    tokenizer: &dyn TokenizerPort,
    messages: &[Value],
    tools: Option<&[Value]>,
) -> Option<String> {
    let kwargs = std::collections::BTreeMap::from([
        ("add_generation_prompt".to_string(), Value::Bool(true)),
        ("tokenize".to_string(), Value::Bool(false)),
        ("return_dict".to_string(), Value::Bool(false)),
    ]);
    match tokenizer.apply_chat_template(messages, tools, false, &kwargs)? {
        ChatTemplateOutput::Text(text) if !text.is_empty() => Some(text),
        _ => None,
    }
}

/// DSV4 message offset table (marker-scan fast path).
#[must_use]
pub fn messages_table_dsv4(
    messages: &[Value],
    tools: Option<&[Value]>,
    tokenizer: &dyn TokenizerPort,
) -> Option<Vec<i64>> {
    if messages.is_empty() {
        return None;
    }
    let eos_id = try_get_token_id(tokenizer, DSV4_EOS_MARKER)?;
    let user_id = try_get_token_id(tokenizer, DSV4_USER_MARKER)?;
    let assistant_id = try_get_token_id(tokenizer, DSV4_ASSISTANT_MARKER)?;
    let ids = template_ids(tokenizer, messages, tools)?;
    let user_positions: Vec<usize> = ids
        .iter()
        .enumerate()
        .filter(|(_, id)| **id == user_id)
        .map(|(index, _)| index)
        .collect();
    let assistant_positions: Vec<usize> = ids
        .iter()
        .enumerate()
        .filter(|(_, id)| **id == assistant_id)
        .map(|(index, _)| index)
        .collect();
    let eos_positions: Vec<usize> = ids
        .iter()
        .enumerate()
        .filter(|(_, id)| **id == eos_id)
        .map(|(index, _)| index)
        .collect();

    let starts_with_system = messages
        .first()
        .and_then(Value::as_object)
        .and_then(|message| message.get("role"))
        .and_then(Value::as_str)
        == Some("system");
    let mut result = Vec::with_capacity(messages.len());
    let mut user_index = usize::from(starts_with_system);
    let mut assistant_index = 0_usize;
    let mut eos_consumed = 0_usize;
    for (index, message) in messages.iter().enumerate() {
        let role = message.as_object()?.get("role")?.as_str()?;
        if index == 0 && starts_with_system {
            result.push(*user_positions.first()? as i64);
        } else if matches!(role, "user" | "developer" | "tool") {
            let mut consumed = false;
            if let Some(assistant_position) = assistant_positions.get(assistant_index) {
                let next_user = user_positions.get(user_index + 1);
                if next_user.is_none_or(|next_user| assistant_position < next_user) {
                    result.push(*assistant_position as i64);
                    assistant_index += 1;
                    consumed = true;
                }
            }
            if !consumed {
                if let Some(position) = user_positions.get(user_index + 1) {
                    result.push(*position as i64);
                    consumed = true;
                }
            }
            if !consumed {
                return None;
            }
            user_index += 1;
        } else if role == "assistant" {
            let position = *eos_positions.get(eos_consumed)?;
            result.push(position as i64 + 1);
            eos_consumed += 1;
        } else {
            return None;
        }
    }
    (result.len() == messages.len()).then_some(result)
}

/// DSV4 tools offset table (single render + `name` marker + reverse `{` scan).
#[must_use]
pub fn tools_table_dsv4(
    messages: &[Value],
    tools: &[Value],
    tokenizer: &dyn TokenizerPort,
) -> Option<Vec<i64>> {
    if tools.is_empty() {
        return None;
    }
    let ids = template_ids(tokenizer, messages, Some(tools))?;
    let full = tokenizer.decode(&ids)?;
    if full.is_empty() {
        return None;
    }
    let mut char_positions: Vec<usize> = Vec::with_capacity(tools.len());
    for tool in tools {
        let function = tool.as_object()?.get("function")?.as_object()?;
        let name = function.get("name")?.as_str()?;
        if name.is_empty() {
            return None;
        }
        let search_from = char_positions.last().copied().unwrap_or(0);
        let name_marker = format!("\"name\": \"{name}\"");
        let name_index = full[search_from..].find(&name_marker)? + search_from;
        let object_open = full[search_from..name_index].rfind('{')? + search_from;
        char_positions.push(object_open);
    }
    let end = match full.find(DSV4_USER_MARKER) {
        Some(position) if position > *char_positions.last()? => position,
        _ => full.len(),
    };
    char_positions.push(end);
    let mut token_positions = Vec::with_capacity(char_positions.len());
    for position in char_positions {
        token_positions.push(tokenizer.encode(&full[..position], false)?.len() as i64);
    }
    token_positions
        .windows(2)
        .all(|pair| pair[0] <= pair[1])
        .then_some(token_positions)
}

/// Standard chat-marker message offset table.
#[must_use]
pub fn messages_table_standard(
    messages: &[Value],
    tools: Option<&[Value]>,
    tokenizer: &dyn TokenizerPort,
) -> Option<Vec<i64>> {
    if messages.is_empty() {
        return None;
    }
    let marker = CHAT_MARKER_CANDIDATES
        .iter()
        .find_map(|marker| try_get_token_id(tokenizer, marker))?;
    let ids = template_ids(tokenizer, messages, tools)?;
    let starts: Vec<usize> = ids
        .iter()
        .enumerate()
        .filter(|(_, id)| **id == marker)
        .map(|(index, _)| index)
        .collect();
    if starts.len() == messages.len() + 1 {
        return Some(
            starts
                .iter()
                .skip(1)
                .map(|index| *index as i64)
                .collect::<Vec<_>>(),
        );
    }
    if starts.len() == messages.len() {
        let mut table = Vec::with_capacity(starts.len());
        for index in 0..messages.len() {
            table.push(starts.get(index + 1).copied().unwrap_or(ids.len()) as i64);
        }
        return Some(table);
    }
    None
}

/// Standard tools offset table (1+N renders + `<tools>` closer).
#[must_use]
pub fn tools_table_standard(
    messages: &[Value],
    tools: &[Value],
    tokenizer: &dyn TokenizerPort,
) -> Option<Vec<i64>> {
    if tools.is_empty() {
        return None;
    }
    let full = template_text(tokenizer, messages, Some(tools))?;
    let mut char_positions = Vec::with_capacity(tools.len());
    for tool in tools {
        let single = template_text(tokenizer, messages, Some(std::slice::from_ref(tool)))?;
        let tool_name = tool
            .as_object()?
            .get("function")?
            .as_object()?
            .get("name")?
            .as_str()?;
        if tool_name.is_empty() {
            return None;
        }
        let name_marker = format!("\"name\": \"{tool_name}\"");
        single.find(&name_marker)?;
        let search_from = char_positions.last().copied().unwrap_or(0);
        let candidate_prefix = "{\"type\": \"function\"";
        let mut cursor = full[search_from..]
            .find(candidate_prefix)
            .map(|index| index + search_from);
        let mut found = None;
        while let Some(candidate) = cursor {
            let Some(name_index) = full[candidate..].find("\"name\":") else {
                break;
            };
            let name_index = name_index + candidate;
            let Some(quote_start) = full[name_index + "\"name\":".len()..].find('"') else {
                break;
            };
            let name_start = name_index + "\"name\":".len() + quote_start + 1;
            let Some(name_end) = full[name_start..].find('"').map(|end| end + name_start) else {
                break;
            };
            if &full[name_start..name_end] == tool_name {
                found = Some(candidate);
                break;
            }
            cursor = full[candidate + 1..]
                .find(candidate_prefix)
                .map(|index| index + candidate + 1);
        }
        let character_position = match found {
            Some(position) => position,
            None => {
                let name_index = full[search_from..].find(&name_marker)? + search_from;
                full[search_from..name_index].rfind('{')? + search_from
            }
        };
        char_positions.push(character_position);
    }
    let last = *char_positions.last()?;
    let mut end = full.len();
    for closer in ["</tools>", "</tools_section>"] {
        if let Some(position) = full.rfind(closer) {
            if position > last {
                end = position;
                break;
            }
        }
    }
    char_positions.push(end);
    let mut token_positions = Vec::with_capacity(char_positions.len());
    for position in char_positions {
        token_positions.push(tokenizer.encode(&full[..position], false)?.len() as i64);
    }
    token_positions
        .windows(2)
        .all(|pair| pair[0] <= pair[1])
        .then_some(token_positions)
}

/// Align an absolute token offset to a block index.
///
/// `negative` shrinks to full blocks (start rounds up, end rounds down);
/// `positive` and unknown policies truncate to the containing block. Invalid
/// `block_size` fails open to block 0.
#[must_use]
pub fn align_block_for_op(
    token_idx: i64,
    block_size: i64,
    align_policy: &str,
    boundary: &str,
) -> i64 {
    if block_size <= 0 {
        return 0;
    }
    let block = token_idx / block_size;
    let intra = token_idx % block_size;
    if align_policy != "negative" {
        return block;
    }
    let aligned = match boundary {
        "start" => block + i64::from(intra != 0),
        "end" => block - i64::from(intra != block_size - 1),
        _ => block,
    };
    aligned.max(0)
}

/// `(block_index, intra_block_offset, token_index)`.
pub type BlockOffset = (i64, i64, i64);

fn prefix_diff_block_offset(
    message_count: usize,
    msg_index: i64,
    block_size: i64,
    messages_table: Option<&[i64]>,
) -> Option<BlockOffset> {
    if msg_index < 0 || msg_index as usize >= message_count {
        return None;
    }
    let table = messages_table?;
    let token_idx = *table.get(msg_index as usize)?;
    if token_idx <= 0 {
        return None;
    }
    Some((token_idx / block_size, token_idx % block_size, token_idx))
}

fn edit_offset(
    message_count: usize,
    msg_index: i64,
    block_size: i64,
    messages_table: Option<&[i64]>,
    boundary: &str,
) -> Option<BlockOffset> {
    let (_, intra, token_idx) =
        prefix_diff_block_offset(message_count, msg_index, block_size, messages_table)?;
    let aligned = align_block_for_op(token_idx, block_size, "positive", boundary);
    Some((aligned, intra, token_idx))
}

/// Compute the cache-control block coordinate.
#[must_use]
pub fn compute_block_offset(
    message_count: usize,
    msg_offset: Option<i64>,
    block_size: i64,
    messages_table: Option<&[i64]>,
) -> Option<BlockOffset> {
    if block_size <= 0 || message_count == 0 {
        return None;
    }
    let table = messages_table?;
    let effective = msg_offset? - 1;
    if effective < 0 || effective as usize >= table.len() {
        return None;
    }
    let token_idx = table[effective as usize];
    if token_idx == 0 {
        return None;
    }
    Some((token_idx / block_size, token_idx % block_size, token_idx))
}

/// Compute start/end block coordinates for one context edit.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn compute_edit_block_offset(
    edit_type: &str,
    message_count: usize,
    tool_count: usize,
    start: Option<i64>,
    end: Option<i64>,
    block_size: i64,
    target: &str,
    messages_table: Option<&[i64]>,
    tools_table: Option<&[i64]>,
) -> (Option<BlockOffset>, Option<BlockOffset>) {
    if block_size <= 0 {
        return (None, None);
    }
    if target == "session" {
        return (None, None);
    }
    if target == "tools" {
        if tool_count == 0 {
            return (None, None);
        }
        let Some(table) = tools_table.filter(|table| table.len() == tool_count + 1) else {
            return (None, None);
        };
        let effective_start = start.unwrap_or(0).clamp(0, tool_count as i64);
        let effective_end = end.unwrap_or(tool_count as i64).clamp(0, tool_count as i64);
        let start_token = table[effective_start as usize];
        let block_start = if effective_start == 0 {
            (
                start_token / block_size,
                start_token % block_size,
                start_token,
            )
        } else {
            (
                align_block_for_op(start_token, block_size, edit_type, "start"),
                start_token % block_size,
                start_token,
            )
        };
        let end_token = table[effective_end as usize];
        let block_end = (
            align_block_for_op(end_token, block_size, edit_type, "end"),
            end_token % block_size,
            end_token,
        );
        return if effective_start == effective_end {
            (Some(block_start), None)
        } else {
            (Some(block_start), Some(block_end))
        };
    }
    if !matches!(edit_type, "offload" | "prefetch" | "evict") {
        return (None, None);
    }
    if message_count == 0 {
        return (None, None);
    }
    let effective_start = start
        .unwrap_or(0)
        .clamp(0, message_count.saturating_sub(1) as i64);
    let effective_end = end
        .unwrap_or(message_count as i64)
        .clamp(0, message_count as i64);
    let block_start = if effective_start == 0 {
        Some((0, 0, 0))
    } else {
        edit_offset(
            message_count,
            effective_start - 1,
            block_size,
            messages_table,
            "start",
        )
    };
    let block_end = edit_offset(
        message_count,
        effective_end - 1,
        block_size,
        messages_table,
        "end",
    );
    (block_start, block_end)
}

fn ensure_agent_hint(req_data: &mut Value) -> Option<&mut serde_json::Map<String, Value>> {
    let root = req_data.as_object_mut()?;
    if !root.get("agent_hint").is_some_and(Value::is_object) {
        root.insert("agent_hint".to_string(), Value::Object(Default::default()));
    }
    root.get_mut("agent_hint").and_then(Value::as_object_mut)
}

fn edit_fields(edit: &ContextEdit) -> Value {
    serde_json::json!({
        "type": edit.edit_type,
        "target": edit.target,
        "start": edit.start,
        "end": edit.end,
    })
}

fn write_edit_coordinates(
    req_data: &mut Value,
    index: usize,
    edit: &ContextEdit,
    start: Option<BlockOffset>,
    end: Option<BlockOffset>,
) {
    let Some(agent_hint) = ensure_agent_hint(req_data) else {
        return;
    };
    let Some(context_management) = agent_hint
        .get_mut("context_management")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    let Some(Value::Array(edits)) = context_management.get_mut("edits") else {
        return;
    };
    let Some(Value::Object(entry)) = edits.get_mut(index) else {
        return;
    };
    if let Some((block, intra, token)) = start {
        entry.insert("block_start".to_string(), serde_json::json!(block));
        entry.insert("block_intra_start".to_string(), serde_json::json!(intra));
        entry.insert("start_token".to_string(), serde_json::json!(token));
    }
    if let Some((block, intra, token)) = end {
        entry.insert("block_end".to_string(), serde_json::json!(block));
        entry.insert("block_intra_end".to_string(), serde_json::json!(intra));
        entry.insert("end_token".to_string(), serde_json::json!(token));
    }
    let _ = edit;
}

/// Fill server-side block coordinates on the parsed hint and the outbound
/// request body.
pub fn attach_block_offsets(
    hint: &mut AgentHintInfo,
    req_data: &mut Value,
    messages: &[Value],
    tools: Option<&[Value]>,
    tokenizer: &dyn TokenizerPort,
    block_size: i64,
) {
    if hint.session_id.is_none() && hint.cache_control.is_none() {
        return;
    }
    let manage_request = hint
        .context_management
        .as_ref()
        .is_some_and(|management| management.manage_request);
    if !manage_request && hint.cache_control.is_none() {
        return;
    }

    let has_edits = hint
        .context_management
        .as_ref()
        .is_some_and(|management| !management.edits.is_empty());
    let mut is_target_session = false;
    if has_edits {
        if let Some(management) = hint.context_management.as_ref() {
            if let Some(agent_hint) = ensure_agent_hint(req_data) {
                let context_management = agent_hint
                    .entry("context_management".to_string())
                    .or_insert_with(|| Value::Object(Default::default()));
                if !context_management.is_object() {
                    *context_management = Value::Object(Default::default());
                }
                let rebuild = !matches!(
                    context_management.get("edits"),
                    Some(Value::Array(edits)) if edits.len() == management.edits.len()
                );
                if rebuild {
                    let edits: Vec<Value> = management.edits.iter().map(edit_fields).collect();
                    if let Some(map) = context_management.as_object_mut() {
                        map.insert("edits".to_string(), Value::Array(edits));
                    }
                }
            }
            is_target_session = management.edits.iter().any(|edit| edit.target == "session");
        }
    }

    let tables_needed = !(is_target_session && hint.cache_control.is_none());
    let mut processed_messages: Vec<Value> = Vec::new();
    let mut processed_tools: Option<Vec<Value>> = None;
    let (messages_table, tools_table) = if tables_needed {
        let (messages, tools) = if tokenizer.is_dsv4() {
            crate::tokenizer_manager::preprocess_messages_for_dsv4(messages, tools)
        } else {
            (messages.to_vec(), tools.map(<[Value]>::to_vec))
        };
        processed_messages = messages;
        processed_tools = tools;
        let messages_table = if tokenizer.is_dsv4() {
            messages_table_dsv4(&processed_messages, processed_tools.as_deref(), tokenizer)
        } else {
            messages_table_standard(&processed_messages, processed_tools.as_deref(), tokenizer)
        };
        let tools_table = processed_tools.as_deref().and_then(|tools| {
            if tokenizer.is_dsv4() {
                tools_table_dsv4(&processed_messages, tools, tokenizer)
            } else {
                tools_table_standard(&processed_messages, tools, tokenizer)
            }
        });
        (messages_table, tools_table)
    } else {
        (None, None)
    };
    let effective_message_count = if tables_needed {
        processed_messages.len()
    } else {
        messages.len()
    };

    if let Some(cache_control) = hint.cache_control.as_mut() {
        if let Some((block, intra, token)) = compute_block_offset(
            effective_message_count,
            cache_control.msg_offset,
            block_size,
            messages_table.as_deref(),
        ) {
            apply_cache_coordinates(cache_control, req_data, block, intra, token);
        }
    }

    if let Some(management) = hint.context_management.as_mut() {
        if management.edits.is_empty() {
            return;
        }
        for (index, edit) in management.edits.iter_mut().enumerate() {
            if edit.target == "session" {
                let end = effective_message_count as i64;
                edit.start = Some(0);
                edit.end = Some(end);
                if let Some(agent_hint) = ensure_agent_hint(req_data) {
                    if let Some(Value::Array(edits)) = agent_hint
                        .get_mut("context_management")
                        .and_then(|value| value.get_mut("edits"))
                    {
                        if let Some(Value::Object(entry)) = edits.get_mut(index) {
                            entry.insert("start".to_string(), serde_json::json!(0));
                            entry.insert("end".to_string(), serde_json::json!(end));
                        }
                    }
                }
                continue;
            }
            let (block_start, block_end) = compute_edit_block_offset(
                &edit.edit_type,
                effective_message_count,
                processed_tools.as_deref().map_or(0, <[Value]>::len),
                edit.start,
                edit.end,
                block_size,
                &edit.target,
                messages_table.as_deref(),
                tools_table.as_deref(),
            );
            if let Some((block, intra, token)) = block_start {
                edit.block_start = Some(block);
                edit.block_intra_start = Some(intra);
                edit.start_token = Some(token);
            }
            if let Some((block, intra, token)) = block_end {
                edit.block_end = Some(block);
                edit.block_intra_end = Some(intra);
                edit.end_token = Some(token);
            }
            write_edit_coordinates(req_data, index, edit, block_start, block_end);
        }
    }
}

fn apply_cache_coordinates(
    cache_control: &mut CacheControl,
    req_data: &mut Value,
    block: i64,
    intra: i64,
    token: i64,
) {
    cache_control.block_offset = Some(block);
    cache_control.intra_block_offset = Some(intra);
    cache_control.token_offset = Some(token);
    if let Some(agent_hint) = ensure_agent_hint(req_data) {
        let cache = agent_hint
            .entry("cache_control".to_string())
            .or_insert_with(|| Value::Object(Default::default()));
        if !cache.is_object() {
            *cache = Value::Object(Default::default());
        }
        cache["block_offset"] = serde_json::json!(block);
        cache["intra_block_offset"] = serde_json::json!(intra);
        cache["token_offset"] = serde_json::json!(token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct MarkerTokenizer;

    impl TokenizerPort for MarkerTokenizer {
        fn convert_tokens_to_ids(&self, token: &str) -> Option<i64> {
            (token == "<|im_start|>").then_some(7)
        }
        fn unk_token_id(&self) -> Option<i64> {
            Some(-1)
        }
        fn encode(&self, text: &str, _add_special_tokens: bool) -> Option<Vec<i64>> {
            if text == "<|im_start|>" {
                return Some(vec![7]);
            }
            Some((0..text.len() as i64).collect())
        }
        fn apply_chat_template(
            &self,
            _messages: &[Value],
            _tools: Option<&[Value]>,
            tokenize: bool,
            _kwargs: &std::collections::BTreeMap<String, Value>,
        ) -> Option<ChatTemplateOutput> {
            if tokenize {
                Some(ChatTemplateOutput::Ids(vec![7, 11, 12, 7, 21, 7, 31]))
            } else {
                Some(ChatTemplateOutput::Text("prefix".to_string()))
            }
        }
    }

    struct Dsv4Tokenizer;

    impl TokenizerPort for Dsv4Tokenizer {
        fn convert_tokens_to_ids(&self, token: &str) -> Option<i64> {
            match token {
                DSV4_USER_MARKER => Some(1),
                DSV4_ASSISTANT_MARKER => Some(2),
                DSV4_EOS_MARKER => Some(3),
                _ => None,
            }
        }
        fn unk_token_id(&self) -> Option<i64> {
            Some(-1)
        }
        fn encode(&self, text: &str, _add_special_tokens: bool) -> Option<Vec<i64>> {
            match text {
                DSV4_USER_MARKER => Some(vec![1]),
                DSV4_ASSISTANT_MARKER => Some(vec![2]),
                DSV4_EOS_MARKER => Some(vec![3]),
                _ => Some((0..text.len() as i64).collect()),
            }
        }
        fn apply_chat_template(
            &self,
            _messages: &[Value],
            _tools: Option<&[Value]>,
            tokenize: bool,
            _kwargs: &std::collections::BTreeMap<String, Value>,
        ) -> Option<ChatTemplateOutput> {
            if tokenize {
                Some(ChatTemplateOutput::Ids(vec![1, 10, 2, 20, 3, 1, 30]))
            } else {
                Some(ChatTemplateOutput::Text(String::new()))
            }
        }
        fn is_dsv4(&self) -> bool {
            true
        }
    }

    #[test]
    fn alignment_policies_match_the_frozen_matrix() {
        assert_eq!(align_block_for_op(9, 8, "positive", "start"), 1);
        assert_eq!(align_block_for_op(9, 8, "negative", "start"), 2);
        assert_eq!(align_block_for_op(9, 8, "negative", "end"), 0);
        assert_eq!(align_block_for_op(7, 8, "negative", "end"), 0);
        assert_eq!(align_block_for_op(9, 8, "unknown", "start"), 1);
        assert_eq!(align_block_for_op(9, 0, "positive", "start"), 0);
    }

    #[test]
    fn cache_control_block_offset_is_one_based() {
        let result = compute_block_offset(2, Some(2), 8, Some(&[5, 17]));
        assert_eq!(result, Some((2, 1, 17)));
        assert_eq!(compute_block_offset(1, None, 8, Some(&[5])), None);
        assert_eq!(compute_block_offset(1, Some(1), 0, Some(&[5])), None);
        assert_eq!(compute_block_offset(1, Some(1), 8, Some(&[0])), None);
    }

    #[test]
    fn message_edit_uses_full_range_sentinels() {
        let result = compute_edit_block_offset(
            "offload",
            3,
            0,
            None,
            Some(2),
            8,
            "messages",
            Some(&[5, 17, 25]),
            None,
        );
        assert_eq!(result, (Some((0, 0, 0)), Some((2, 1, 17))));
        let empty = compute_edit_block_offset(
            "offload",
            1,
            0,
            None,
            Some(1),
            8,
            "messages",
            Some(&[5]),
            None,
        );
        // eff_end - 1 == 0 -> token 5 -> (0, 5, 5)
        assert_eq!(empty, (Some((0, 0, 0)), Some((0, 5, 5))));
    }

    #[test]
    fn tools_edit_supports_negative_alignment() {
        let result = compute_edit_block_offset(
            "evict",
            1,
            2,
            Some(1),
            Some(2),
            8,
            "tools",
            None,
            Some(&[3, 16, 23]),
        );
        assert_eq!(result, (Some((2, 0, 16)), Some((2, 7, 23))));
        assert_eq!(
            compute_edit_block_offset("offload", 1, 0, Some(0), Some(1), 8, "tools", None, None),
            (None, None)
        );
    }

    #[test]
    fn session_and_unknown_edit_types_return_no_coordinates() {
        assert_eq!(
            compute_edit_block_offset(
                "offload",
                1,
                0,
                Some(1),
                Some(2),
                8,
                "session",
                Some(&[5]),
                None
            ),
            (None, None)
        );
        for edit_type in ["unknown", "compact"] {
            assert_eq!(
                compute_edit_block_offset(
                    edit_type,
                    1,
                    0,
                    Some(0),
                    Some(1),
                    8,
                    "messages",
                    Some(&[5]),
                    None
                ),
                (None, None)
            );
        }
        assert_eq!(
            compute_edit_block_offset(
                "offload",
                1,
                0,
                Some(0),
                Some(1),
                -1,
                "messages",
                Some(&[5]),
                None
            ),
            (None, None)
        );
    }

    #[test]
    fn standard_marker_tables() {
        let messages = vec![json!({"role": "user"}), json!({}), json!({})];
        assert_eq!(
            messages_table_standard(&messages, None, &MarkerTokenizer),
            Some(vec![3, 5, 7])
        );
        let no_marker = NoMarkerTokenizer;
        assert_eq!(
            messages_table_standard(&[json!({})], None, &no_marker),
            None
        );
    }

    struct NoMarkerTokenizer;

    impl TokenizerPort for NoMarkerTokenizer {
        fn convert_tokens_to_ids(&self, _token: &str) -> Option<i64> {
            Some(-1)
        }
        fn unk_token_id(&self) -> Option<i64> {
            Some(-1)
        }
        fn encode(&self, _text: &str, _add_special_tokens: bool) -> Option<Vec<i64>> {
            Some(Vec::new())
        }
    }

    #[test]
    fn dsv4_message_table_follows_markers() {
        let messages = vec![json!({"role": "user"}), json!({"role": "assistant"})];
        assert_eq!(
            messages_table_dsv4(&messages, None, &Dsv4Tokenizer),
            Some(vec![2, 5])
        );
        assert_eq!(
            tools_table_dsv4(
                &[json!({})],
                &[json!({"function": {"name": "tool"}})],
                &Dsv4Tokenizer
            ),
            None
        );
    }

    #[test]
    fn attach_writes_model_and_request_coordinates() {
        let mut hint = crate::agent_hint::parse_agent_hint(
            &json!({
                "messages": [{"role": "user"}, {"role": "assistant"}],
                "agent_hint": {
                    "session_id": "s",
                    "cache_control": {"msg_offset": 2},
                    "context_management": {
                        "manage_request": true,
                        "edits": [{"type": "offload", "start": 1, "end": 2, "target": "messages"}]
                    }
                }
            }),
            None,
            None,
        );
        let mut req_data = json!({
            "agent_hint": {
                "cache_control": {"msg_offset": 2},
                "context_management": {"edits": [{"type": "offload", "start": 1, "end": 2}]}
            }
        });
        let messages = vec![json!({"role": "user"}), json!({"role": "assistant"})];
        attach_block_offsets(
            &mut hint,
            &mut req_data,
            &messages,
            None,
            &MarkerTokenizer,
            8,
        );
        let cache = hint.cache_control.expect("cache");
        assert_eq!(cache.token_offset, Some(5));
        assert_eq!(cache.block_offset, Some(0));
        let edit = &hint.context_management.expect("cm").edits[0];
        assert_eq!(edit.start_token, Some(3));
        assert_eq!(edit.end_token, Some(5));
        assert_eq!(
            req_data["agent_hint"]["cache_control"]["token_offset"],
            json!(5)
        );
        assert_eq!(
            req_data["agent_hint"]["context_management"]["edits"][0]["end_token"],
            json!(5)
        );
    }

    #[test]
    fn attach_skips_non_management_requests() {
        let mut hint = crate::agent_hint::AgentHintInfo {
            session_id: Some("s".to_string()),
            context_management: Some(crate::agent_hint::ContextManagement {
                manage_request: false,
                edits: vec![ContextEdit {
                    edit_type: "offload".to_string(),
                    start: Some(0),
                    end: Some(1),
                    target: "session".to_string(),
                    block_start: None,
                    block_intra_start: None,
                    start_token: None,
                    block_end: None,
                    block_intra_end: None,
                    end_token: None,
                }],
            }),
            ..crate::agent_hint::AgentHintInfo::default()
        };
        let mut req_data = json!({});
        attach_block_offsets(
            &mut hint,
            &mut req_data,
            &[json!({})],
            None,
            &MarkerTokenizer,
            8,
        );
        assert_eq!(
            hint.context_management.expect("cm").edits[0].block_start,
            None
        );
    }
}

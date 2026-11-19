// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! KV-cache affinity policy (`scheduler/policy/kv_cache_affinity.py`).
//!
//! Two ranking modes:
//!
//! * **unified** (default) — every reported endpoint is scored by
//!   `prefill_load_scale * max(0, isl - overlap_credit * matched) + load_weight *
//!   workload`; the lowest scores win. `load_weight == 0` degenerates to pure
//!   prefix affinity.
//! * **load_gated** — keep the `load_gate_topn` least-loaded endpoints, then rank
//!   those by longest cached prefix. Affinity can never escape the least-loaded
//!   set.
//!
//! A prompt shorter than one KV block can never hit a cached prefix, so the
//! conductor round-trip is skipped and the ranking runs against an all-zero match
//! map (identical result, no network call).
//!
//! The conductor query and tokenization are ports. `trust_remote_code` is not
//! supported by the Rust tokenizer path and fails closed (see
//! [`crate::policy::tokenizer`]).

use std::collections::BTreeMap;

use motor_coordinator_domain::block_offset_translator::TokenizerPort;
use motor_coordinator_domain::instance_provider::InstanceProvider;
use motor_coordinator_domain::tokenizer_manager::TokenizerManager;
use motor_coordinator_domain::workload_calculator::calculate_committed_workload;
use motor_types::{Endpoint, Instance, PDRole, Workload};
use serde_json::{Map, Value};

use crate::policy::base::{SchedulingPolicy, Selection};
use crate::policy::load_balance::{LoadBalancePolicy, DEFAULT_ENDPOINT_INSTANCE_SCORE_WEIGHT};
use crate::policy::request::{AffinityDebugRecord, PolicyRequest, TieBreaker, TierHit};
use crate::policy::view::{conductor_instance_id, endpoints_for_policy};

/// Unified mode name.
pub const KV_AFFINITY_MODE_UNIFIED: &str = "unified";
/// Load-gated mode name.
pub const KV_AFFINITY_MODE_LOAD_GATED: &str = "load_gated";
/// Endpoints kept by load-gated mode when `load_gate_topn` is unset (`0`).
pub const DEFAULT_LOAD_GATE_TOPN: usize = 2;

/// Conductor match payload for one engine DP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConductorMatch {
    /// A plain matched-token count.
    Tokens(i64),
    /// Tiered block counts; `matched_tokens` is the fallback when blocks are absent.
    Tiers {
        /// Exclusive NPU blocks.
        npu_blocks: Option<i64>,
        /// Exclusive CPU blocks.
        cpu_blocks: Option<i64>,
        /// Exclusive Disk blocks.
        disk_blocks: Option<i64>,
        /// Absolute NPU coverage (blocks).
        npu_end: Option<i64>,
        /// Absolute CPU coverage (blocks).
        cpu_end: Option<i64>,
        /// Absolute Disk coverage (blocks).
        disk_end: Option<i64>,
        /// Conductor-reported matched tokens.
        matched_tokens: i64,
    },
}

impl ConductorMatch {
    /// Parse the conductor's `DP` payload (integer or object form).
    #[must_use]
    pub fn from_json(value: &Value) -> Self {
        match value {
            Value::Object(map) => Self::Tiers {
                npu_blocks: int_field(map, "npu_blocks"),
                cpu_blocks: int_field(map, "cpu_blocks"),
                disk_blocks: int_field(map, "disk_blocks"),
                npu_end: int_field(map, "npu_end"),
                cpu_end: int_field(map, "cpu_end"),
                disk_end: int_field(map, "disk_end"),
                matched_tokens: int_field(map, "matched_tokens").unwrap_or(0),
            },
            other => Self::Tokens(other.as_i64().unwrap_or(0)),
        }
    }

    /// Default zero match.
    #[must_use]
    pub const fn zero() -> Self {
        Self::Tokens(0)
    }
}

fn int_field(map: &Map<String, Value>, key: &str) -> Option<i64> {
    map.get(key).and_then(Value::as_i64)
}

/// Per-instance conductor payload (`{"DP": {...}}`).
pub type ConductorInstance = BTreeMap<String, ConductorMatch>;

/// Tenant map: conductor instance id -> DP map.
pub type ConductorTenant = BTreeMap<String, ConductorInstance>;

/// Conductor prefix-index port.
pub trait ConductorPort {
    /// Query the cached-prefix index for `instances` and `token_ids`.
    ///
    /// `None` means the result is unusable (no tenant data), which makes the
    /// caller fall back to load balance.
    fn query(&self, instances: &[Instance], token_ids: &[i64]) -> Option<ConductorTenant>;
}

/// Affinity ranking parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct AffinityParams {
    /// `unified` (default) or `load_gated`; unknown values behave like unified.
    pub mode: String,
    /// Cached-prefix prefill discount (default `1.0`).
    pub overlap_credit: f64,
    /// Weight of the discounted prefill cost (default `1.0`).
    pub prefill_load_scale: f64,
    /// Weight of the live workload in the unified score (default `1.0`).
    pub load_weight: f64,
    /// Least-loaded endpoints kept by load-gated mode (`0` -> 2).
    pub load_gate_topn: usize,
    /// Exclusive NPU block weight.
    pub w_npu: f64,
    /// Exclusive CPU block weight.
    pub w_cpu: f64,
    /// Exclusive Disk block weight.
    pub w_disk: f64,
    /// Minimum strict hit rate required to keep affinity routing (`0` disables).
    pub hit_rate_threshold: f64,
    /// Maximum number of ranked candidates (at least 1).
    pub top_k: usize,
    /// Configured KV block size (`0` disables the sub-block fast path).
    pub block_size: i64,
}

impl Default for AffinityParams {
    fn default() -> Self {
        Self {
            mode: KV_AFFINITY_MODE_UNIFIED.to_string(),
            overlap_credit: 1.0,
            prefill_load_scale: 1.0,
            load_weight: 1.0,
            load_gate_topn: 0,
            w_npu: 1.0,
            w_cpu: 1.0,
            w_disk: 0.0,
            hit_rate_threshold: 0.0,
            top_k: 1,
            block_size: 0,
        }
    }
}

/// One ranked endpoint with its affinity score.
#[derive(Debug, Clone, PartialEq)]
pub struct AffinityCandidate {
    /// Owning instance.
    pub instance: Instance,
    /// Selected endpoint.
    pub endpoint: Endpoint,
    /// Unified cost (lower is better) or live load in load-gated mode.
    pub score: f64,
}

/// One endpoint's raw scoring tuple before ranking.
#[derive(Debug, Clone, PartialEq)]
struct RawCandidate {
    load_cost: f64,
    matched_tokens: i64,
    prefill_cost: f64,
    instance: Instance,
    endpoint: Endpoint,
    tier_hit: Option<TierHit>,
}

/// Weighted matched tokens for one DP match.
#[must_use]
pub fn weighted_matched_tokens(
    matched: &ConductorMatch,
    block_size: i64,
    w_npu: f64,
    w_cpu: f64,
    w_disk: f64,
) -> i64 {
    match matched {
        ConductorMatch::Tokens(tokens) => *tokens,
        ConductorMatch::Tiers {
            npu_blocks,
            cpu_blocks,
            disk_blocks,
            matched_tokens,
            ..
        } => {
            if (npu_blocks.is_some() || cpu_blocks.is_some() || disk_blocks.is_some())
                && block_size > 0
            {
                let effective = npu_blocks.unwrap_or(0) as f64 * w_npu
                    + cpu_blocks.unwrap_or(0) as f64 * w_cpu
                    + disk_blocks.unwrap_or(0) as f64 * w_disk;
                return (effective * block_size as f64).round_ties_even() as i64;
            }
            *matched_tokens
        }
    }
}

/// HBM / CPU / Disk hit tokens for the scheduled log.
#[must_use]
pub fn tier_hit_tokens(matched: &ConductorMatch, block_size: i64) -> Option<TierHit> {
    let ConductorMatch::Tiers {
        npu_blocks,
        cpu_blocks,
        disk_blocks,
        npu_end,
        cpu_end,
        disk_end,
        ..
    } = matched
    else {
        return None;
    };
    if block_size <= 0 {
        return None;
    }
    if npu_end.is_some() || cpu_end.is_some() || disk_end.is_some() {
        return Some(TierHit {
            hbm: npu_end.unwrap_or(0) * block_size,
            cpu: cpu_end.unwrap_or(0) * block_size,
            disk: disk_end.unwrap_or(0) * block_size,
        });
    }
    if npu_blocks.is_none() && cpu_blocks.is_none() && disk_blocks.is_none() {
        return None;
    }
    Some(TierHit {
        hbm: npu_blocks.unwrap_or(0) * block_size,
        cpu: cpu_blocks.unwrap_or(0) * block_size,
        disk: disk_blocks.unwrap_or(0) * block_size,
    })
}

/// Conductor payload for one endpoint, plus the folded engine-DP rank.
///
/// With a single routable endpoint the conductor's per-engine-DP keys are folded
/// onto it; the winning rank is returned so an SGLang prefill can be pinned. The
/// BTreeMap key order differs from the Python dict's insertion order, so the
/// caller must not rely on tie-breaking between equal maximal DP counts.
#[must_use]
pub fn matched_raw_for_endpoint(
    dp_map: &ConductorInstance,
    endpoint_id: i64,
    fold_engine_dps: bool,
) -> (ConductorMatch, Option<i64>) {
    let key = endpoint_id.to_string();
    if !fold_engine_dps {
        return (
            dp_map
                .get(&key)
                .cloned()
                .unwrap_or_else(ConductorMatch::zero),
            None,
        );
    }
    let mut best_raw = dp_map
        .get(&key)
        .cloned()
        .unwrap_or_else(ConductorMatch::zero);
    let mut best_tokens = weighted_matched_tokens(&best_raw, 1, 1.0, 1.0, 1.0);
    let mut best_rank = (best_tokens > 0).then_some(endpoint_id);
    for (rank_key, raw) in dp_map {
        let tokens = weighted_matched_tokens(raw, 1, 1.0, 1.0, 1.0);
        if tokens > best_tokens {
            best_tokens = tokens;
            best_raw = raw.clone();
            best_rank = rank_key.parse::<i64>().ok();
        }
    }
    if best_tokens <= 0 {
        best_rank = None;
    }
    (best_raw, best_rank)
}

/// `gemini`-style text-only scheduling view of a Responses request.
///
/// Mirrors `responses_scheduling_messages`: returns `None` when an input item
/// cannot be reproduced safely by the text scheduler.
#[must_use]
pub fn responses_scheduling_messages(request: &Value) -> Option<Vec<Value>> {
    let request = request.as_object()?;
    let mut messages = Vec::new();
    if let Some(Value::String(instructions)) = request.get("instructions") {
        if !instructions.is_empty() {
            messages.push(serde_json::json!({"role": "system", "content": instructions}));
        }
    }
    match request.get("input") {
        Some(Value::String(input)) => {
            messages.push(serde_json::json!({"role": "user", "content": input}));
            Some(messages)
        }
        Some(Value::Array(items)) if !items.is_empty() => {
            for item in items {
                let item = item.as_object()?;
                let role = item.get("role")?.as_str()?;
                if !matches!(role, "system" | "developer" | "user" | "assistant") {
                    return None;
                }
                let content = responses_text_content(item.get("content"))?;
                let normalized_role = if role == "developer" { "system" } else { role };
                messages.push(serde_json::json!({"role": normalized_role, "content": content}));
            }
            Some(messages)
        }
        _ => None,
    }
}

fn responses_text_content(content: Option<&Value>) -> Option<Value> {
    match content {
        Some(Value::String(text)) if !text.is_empty() => Some(Value::String(text.clone())),
        Some(Value::Array(parts)) if !parts.is_empty() => {
            let mut texts = Vec::new();
            for part in parts {
                let part = part.as_object()?;
                let part_type = part.get("type")?.as_str()?;
                if !matches!(part_type, "input_text" | "output_text") {
                    return None;
                }
                let text = part.get("text")?.as_str()?;
                if text.is_empty() {
                    return None;
                }
                texts.push(serde_json::json!({"type": "text", "text": text}));
            }
            Some(Value::Array(texts))
        }
        _ => None,
    }
}

/// Tokenize the prompt once and cache it on `request`.
///
/// Engine-produced ids take precedence over cached ids; otherwise the chat
/// template is applied to `messages` (including a Responses request's scheduling
/// view), an integer `prompt` array is copied, or a string `prompt` is encoded.
#[must_use]
pub fn ensure_token_ids(
    request: &mut PolicyRequest,
    tokenizer: &mut TokenizerManager,
    tokenizer_port: Option<&dyn TokenizerPort>,
) -> Vec<i64> {
    if let Some(ids) = request.engine_token_ids.clone() {
        return ids;
    }
    if let Some(ids) = request.token_ids.clone() {
        return ids;
    }
    let is_responses = request.effective_entry_api() == "v1/responses";
    let req_data = std::mem::take(&mut request.req_data);
    let messages = req_data
        .get("messages")
        .filter(|value| !value.is_null())
        .cloned()
        .or_else(|| {
            if is_responses {
                responses_scheduling_messages(&req_data).map(Value::Array)
            } else {
                None
            }
        });
    let tools = req_data
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let encoded: Vec<i64> = if let Some(Value::Array(messages)) = messages.as_ref() {
        tokenizer.apply_chat_template(
            messages,
            if tools.is_empty() {
                None
            } else {
                Some(tools.as_slice())
            },
            Some(&req_data),
            tokenizer_port,
        )
    } else if let Some(Value::String(prompt)) = req_data.get("prompt") {
        tokenizer.encode(prompt, tokenizer_port)
    } else if let Some(Value::Array(prompt)) = req_data.get("prompt") {
        prompt
            .iter()
            .map(Value::as_i64)
            .collect::<Option<Vec<i64>>>()
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    request.req_data = req_data;
    request.token_ids = Some(encoded.clone());
    encoded
}

/// Prefill workload added by an affinity allocation (unhit prefix only).
///
/// Uses the cached affinity debug record; `prefill_cost` wins when present,
/// otherwise `max(0, isl - overlap_credit * matched)`. The clamp itself is the
/// domain implementation [`calculate_committed_workload`].
#[must_use]
pub fn unhit_prefill_workload(
    request: &PolicyRequest,
    instance_id: i64,
    endpoint_id: i64,
    overlap_credit: f64,
) -> Option<Workload> {
    let record = request.affinity_debug.get(&(instance_id, endpoint_id))?;
    let unhit = match record.prefill_cost {
        Some(cost) => cost.max(0.0),
        None => {
            let isl = request
                .token_ids
                .as_ref()
                .filter(|ids| !ids.is_empty())
                .map_or(0.0, |ids| ids.len() as f64);
            (isl - overlap_credit * record.matched_tokens as f64).max(0.0)
        }
    };
    Some(calculate_committed_workload(PDRole::Prefill, unhit, 0.0))
}

fn collect_load_candidates(
    instances: &[Instance],
    tenant: &ConductorTenant,
    isl: i64,
    params: &AffinityParams,
    routed_dp_ranks: &mut BTreeMap<(i64, i64), i64>,
) -> (Vec<RawCandidate>, bool) {
    let mut candidates = Vec::new();
    let mut any_instance = false;
    for instance in instances {
        let instance_data = tenant.get(&conductor_instance_id(instance));
        if instance_data.is_some() {
            any_instance = true;
        }
        let empty = ConductorInstance::new();
        let dp_map = instance_data.unwrap_or(&empty);
        let endpoints = endpoints_for_policy(instance);
        let fold_engine_dps = endpoints.len() == 1;
        for endpoint in endpoints {
            let (matched_raw, folded_rank) =
                matched_raw_for_endpoint(dp_map, endpoint.id, fold_engine_dps);
            let matched = weighted_matched_tokens(
                &matched_raw,
                params.block_size,
                params.w_npu,
                params.w_cpu,
                params.w_disk,
            );
            let matched_tokens = if isl > 0 { matched.min(isl) } else { 0 };
            if fold_engine_dps && matched_tokens > 0 {
                if let Some(rank) = folded_rank {
                    routed_dp_ranks.insert((instance.id, endpoint.id), rank);
                }
            }
            let prefill_cost =
                (isl as f64 - params.overlap_credit * matched_tokens as f64).max(0.0);
            let load_cost = endpoint.workload.calculate_workload_score();
            let tier_hit = tier_hit_tokens(&matched_raw, params.block_size);
            candidates.push(RawCandidate {
                load_cost,
                matched_tokens,
                prefill_cost,
                instance: instance.clone(),
                endpoint,
                tier_hit,
            });
        }
    }
    (candidates, any_instance)
}

/// Strict hit-rate gate.
///
/// `threshold <= 0` disables the gate. Otherwise the best matched-token count
/// must be strictly greater than `threshold * isl`; equal or lower values fall
/// back to load balance. A threshold of `1.0` therefore always declines.
#[must_use]
pub fn hit_rate_below_threshold_tokens(matched_tokens: &[i64], isl: i64, threshold: f64) -> bool {
    if threshold <= 0.0 {
        return false;
    }
    if isl <= 0 || matched_tokens.is_empty() {
        return true;
    }
    let max_matched = matched_tokens.iter().copied().max().unwrap_or(0);
    max_matched as f64 / isl as f64 <= threshold
}

fn hit_rate_below_threshold(raw: &[RawCandidate], isl: i64, threshold: f64) -> bool {
    let matched: Vec<i64> = raw
        .iter()
        .map(|candidate| candidate.matched_tokens)
        .collect();
    hit_rate_below_threshold_tokens(&matched, isl, threshold)
}

fn stash_affinity_debug(request: &mut PolicyRequest, raw: &[RawCandidate], with_prefill: bool) {
    request.affinity_debug = raw
        .iter()
        .map(|candidate| {
            (
                (candidate.instance.id, candidate.endpoint.id),
                AffinityDebugRecord {
                    matched_tokens: candidate.matched_tokens,
                    load_cost: candidate.load_cost,
                    prefill_cost: with_prefill.then_some(candidate.prefill_cost),
                    tier_hit: candidate.tier_hit,
                },
            )
        })
        .collect();
}

fn select_with_load(
    instances: &[Instance],
    tenant: &ConductorTenant,
    isl: i64,
    params: &AffinityParams,
    request: &mut PolicyRequest,
    tie_breaker: &mut dyn TieBreaker,
) -> Option<Vec<AffinityCandidate>> {
    let mut routed = BTreeMap::new();
    let (raw, any_instance) = collect_load_candidates(instances, tenant, isl, params, &mut routed);
    request.routed_dp_ranks = (!routed.is_empty()).then_some(routed);
    if !any_instance || raw.is_empty() {
        return None;
    }
    if hit_rate_below_threshold(&raw, isl, params.hit_rate_threshold) {
        request.routed_dp_ranks = None;
        return Some(Vec::new());
    }
    let mut ranked: Vec<(f64, f64, usize)> = raw
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            (
                params.prefill_load_scale * candidate.prefill_cost
                    + params.load_weight * candidate.load_cost,
                tie_breaker.next(),
                index,
            )
        })
        .collect();
    ranked.sort_by(|left, right| {
        left.0
            .total_cmp(&right.0)
            .then_with(|| left.1.total_cmp(&right.1))
    });
    stash_affinity_debug(request, &raw, true);
    Some(
        ranked
            .into_iter()
            .take(params.top_k.max(1))
            .map(|(score, _, index)| AffinityCandidate {
                instance: raw[index].instance.clone(),
                endpoint: raw[index].endpoint.clone(),
                score,
            })
            .collect(),
    )
}

fn select_load_gated(
    instances: &[Instance],
    tenant: &ConductorTenant,
    isl: i64,
    params: &AffinityParams,
    request: &mut PolicyRequest,
    tie_breaker: &mut dyn TieBreaker,
) -> Option<Vec<AffinityCandidate>> {
    let mut routed = BTreeMap::new();
    let (raw, any_instance) = collect_load_candidates(instances, tenant, isl, params, &mut routed);
    request.routed_dp_ranks = (!routed.is_empty()).then_some(routed);
    if !any_instance || raw.is_empty() {
        return None;
    }
    if hit_rate_below_threshold(&raw, isl, params.hit_rate_threshold) {
        request.routed_dp_ranks = None;
        return Some(Vec::new());
    }
    let topn = if params.load_gate_topn > 0 {
        params.load_gate_topn
    } else {
        DEFAULT_LOAD_GATE_TOPN
    };
    let mut by_load: Vec<(f64, f64, usize)> = raw
        .iter()
        .enumerate()
        .map(|(index, candidate)| (candidate.load_cost, tie_breaker.next(), index))
        .collect();
    by_load.sort_by(|left, right| {
        left.0
            .total_cmp(&right.0)
            .then_with(|| left.1.total_cmp(&right.1))
    });
    let mut gated: Vec<(f64, f64, usize)> = by_load
        .into_iter()
        .take(topn)
        .map(|(_, _, index)| {
            (
                -(raw[index].matched_tokens as f64),
                raw[index].load_cost,
                index,
            )
        })
        .collect();
    gated.sort_by(|left, right| {
        left.0
            .total_cmp(&right.0)
            .then_with(|| left.1.total_cmp(&right.1))
    });
    stash_affinity_debug(request, &raw, false);
    Some(
        gated
            .into_iter()
            .take(params.top_k.max(1))
            .map(|(_, _, index)| AffinityCandidate {
                instance: raw[index].instance.clone(),
                endpoint: raw[index].endpoint.clone(),
                score: raw[index].load_cost,
            })
            .collect(),
    )
}

/// Rank prefill candidates by KV-cache prefix affinity, best first.
///
/// Returns `None` when the conductor result is unusable (fall back to load
/// balance), an empty vector when affinity declines the request
/// (`hit_rate_threshold`), or the ranked candidates.
#[must_use]
pub fn select_endpoint_candidates_from_list(
    instances: &[Instance],
    request: &mut PolicyRequest,
    params: &AffinityParams,
    conductor: Option<&dyn ConductorPort>,
    tokenizer: &mut TokenizerManager,
    tokenizer_port: Option<&dyn TokenizerPort>,
    tie_breaker: &mut dyn TieBreaker,
) -> Option<Vec<AffinityCandidate>> {
    let encoded_ids = ensure_token_ids(request, tokenizer, tokenizer_port);
    let tenant: ConductorTenant =
        if params.block_size > 0 && (encoded_ids.len() as i64) < params.block_size {
            instances
                .iter()
                .map(|instance| (conductor_instance_id(instance), ConductorInstance::new()))
                .collect()
        } else {
            conductor?.query(instances, &encoded_ids)?
        };
    let isl = encoded_ids.len() as i64;
    if params.mode == KV_AFFINITY_MODE_LOAD_GATED {
        select_load_gated(instances, &tenant, isl, params, request, tie_breaker)
    } else {
        select_with_load(instances, &tenant, isl, params, request, tie_breaker)
    }
}

/// Single-result convenience wrapper over [`select_endpoint_candidates_from_list`].
#[must_use]
pub fn select_endpoint_from_list(
    instances: &[Instance],
    request: &mut PolicyRequest,
    params: &AffinityParams,
    conductor: Option<&dyn ConductorPort>,
    tokenizer: &mut TokenizerManager,
    tokenizer_port: Option<&dyn TokenizerPort>,
    tie_breaker: &mut dyn TieBreaker,
) -> Option<Selection> {
    let mut wrapped = params.clone();
    wrapped.top_k = 1;
    let ranked = select_endpoint_candidates_from_list(
        instances,
        request,
        &wrapped,
        conductor,
        tokenizer,
        tokenizer_port,
        tie_breaker,
    )?;
    ranked
        .into_iter()
        .next()
        .map(|candidate| (candidate.instance, candidate.endpoint))
}

/// KV-cache affinity policy.
///
/// The provider-backed path uses the default affinity parameters; callers that
/// need explicit parameters (the worker fast path) call the free functions.
/// Affinity never selects an instance on its own (Python's `_select_instance`
/// returns `None`), so the provider is accepted only for constructor symmetry
/// with the other policies and is not retained.
pub struct KvCacheAffinityPolicy {
    conductor: Option<Box<dyn ConductorPort>>,
    tokenizer_port: Option<Box<dyn TokenizerPort>>,
    tokenizer: TokenizerManager,
    params: AffinityParams,
}

impl KvCacheAffinityPolicy {
    /// Build a policy without ports; affinity always falls back to load balance.
    #[must_use]
    pub fn new(_provider: Box<dyn InstanceProvider>) -> Self {
        Self::with_ports(_provider, None, None, AffinityParams::default())
    }

    /// Build a policy with the conductor and tokenizer ports.
    #[must_use]
    pub fn with_ports(
        _provider: Box<dyn InstanceProvider>,
        conductor: Option<Box<dyn ConductorPort>>,
        tokenizer_port: Option<Box<dyn TokenizerPort>>,
        params: AffinityParams,
    ) -> Self {
        Self {
            conductor,
            tokenizer_port,
            tokenizer: TokenizerManager::new(Default::default()),
            params,
        }
    }
}

impl SchedulingPolicy for KvCacheAffinityPolicy {
    fn select_instance(&mut self, _role: Option<PDRole>) -> Option<Instance> {
        None
    }

    fn select_endpoint(&mut self, _instance: &Instance) -> Option<Endpoint> {
        None
    }

    fn select_from_list(
        &mut self,
        instances: &[Instance],
        role: Option<PDRole>,
        request: Option<&mut PolicyRequest>,
    ) -> Option<Selection> {
        if role == Some(PDRole::Prefill) {
            if let Some(request) = request {
                let params = self.params.clone();
                let mut tie_breaker = crate::policy::request::default_tie_breaker();
                if let Some(selected) = select_endpoint_from_list(
                    instances,
                    request,
                    &params,
                    self.conductor.as_deref(),
                    &mut self.tokenizer,
                    self.tokenizer_port.as_deref(),
                    &mut tie_breaker,
                ) {
                    return Some(selected);
                }
            }
        }
        let mut tie_breaker = crate::policy::request::default_tie_breaker();
        LoadBalancePolicy::select_endpoint_from_list(
            instances,
            DEFAULT_ENDPOINT_INSTANCE_SCORE_WEIGHT,
            &mut tie_breaker,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::request::SeededTieBreaker;
    use crate::policy::test_support::sample_instance;
    use motor_coordinator_domain::tokenizer_manager::TokenizerConfig;

    fn tenant_for(instance_id: i64, dp: ConductorInstance) -> ConductorTenant {
        BTreeMap::from([(format!("vllm-prefill-{instance_id}"), dp)])
    }

    #[test]
    fn weighted_tokens_use_tier_blocks_then_matched_tokens() {
        let matched = ConductorMatch::Tiers {
            npu_blocks: Some(2),
            cpu_blocks: Some(1),
            disk_blocks: None,
            npu_end: None,
            cpu_end: None,
            disk_end: None,
            matched_tokens: 99,
        };
        assert_eq!(weighted_matched_tokens(&matched, 16, 1.0, 0.5, 0.0), 40);
        assert_eq!(weighted_matched_tokens(&matched, 0, 1.0, 0.5, 0.0), 99);
        assert_eq!(
            weighted_matched_tokens(&ConductorMatch::Tokens(7), 16, 1.0, 1.0, 1.0),
            7
        );
        // Banker's rounding: 2.5 -> 2.
        let half = ConductorMatch::Tiers {
            npu_blocks: Some(5),
            cpu_blocks: None,
            disk_blocks: None,
            npu_end: None,
            cpu_end: None,
            disk_end: None,
            matched_tokens: 0,
        };
        assert_eq!(weighted_matched_tokens(&half, 1, 0.5, 1.0, 1.0), 2);
    }

    #[test]
    fn tier_hits_prefer_absolute_coverage() {
        let matched = ConductorMatch::Tiers {
            npu_blocks: Some(1),
            cpu_blocks: Some(0),
            disk_blocks: Some(0),
            npu_end: Some(3),
            cpu_end: Some(2),
            disk_end: None,
            matched_tokens: 0,
        };
        assert_eq!(
            tier_hit_tokens(&matched, 16),
            Some(TierHit {
                hbm: 48,
                cpu: 32,
                disk: 0
            })
        );
        assert_eq!(tier_hit_tokens(&ConductorMatch::Tokens(5), 16), None);
    }

    #[test]
    fn folded_engine_dps_pin_the_winning_rank() {
        let dp = ConductorInstance::from([
            ("0".to_string(), ConductorMatch::Tokens(3)),
            ("1".to_string(), ConductorMatch::Tokens(9)),
            ("2".to_string(), ConductorMatch::Tokens(4)),
        ]);
        let (raw, rank) = matched_raw_for_endpoint(&dp, 0, true);
        assert_eq!(raw, ConductorMatch::Tokens(9));
        assert_eq!(rank, Some(1));
        let (raw, rank) = matched_raw_for_endpoint(&dp, 0, false);
        assert_eq!(raw, ConductorMatch::Tokens(3));
        assert_eq!(rank, None);
    }

    #[test]
    fn unified_selection_prefers_cached_prefix_but_keeps_load_awareness() {
        let instances = vec![
            sample_instance(1, &[10.0], 0.0),
            sample_instance(2, &[0.0], 0.0),
        ];
        let tenant = tenant_for(
            1,
            ConductorInstance::from([("0".to_string(), ConductorMatch::Tokens(8))]),
        );
        let mut request = PolicyRequest::new("r", serde_json::json!({"prompt": vec![0; 10]}));
        request.token_ids = Some(vec![1; 10]);
        let params = AffinityParams {
            block_size: 0,
            top_k: 2,
            ..AffinityParams::default()
        };
        let mut tie_breaker = SeededTieBreaker::new(1);
        let ranked = select_endpoint_candidates_from_list(
            &instances,
            &mut request,
            &params,
            Some(&StaticConductor(tenant)),
            &mut TokenizerManager::new(TokenizerConfig::default()),
            None,
            &mut tie_breaker,
        )
        .expect("ranked");
        // Instance 1: prefill 2 + load 10 = 12; instance 2: prefill 10 + load 0 = 10.
        assert_eq!((ranked[0].instance.id, ranked[0].endpoint.id), (2, 0));
        assert_eq!(ranked.len(), 2);
    }

    #[test]
    fn hit_rate_threshold_equality_declines() {
        let instances = vec![sample_instance(1, &[0.0], 0.0)];
        let tenant = tenant_for(
            1,
            ConductorInstance::from([("0".to_string(), ConductorMatch::Tokens(5))]),
        );
        let params = AffinityParams {
            hit_rate_threshold: 0.5,
            ..AffinityParams::default()
        };
        let mut tie_breaker = SeededTieBreaker::new(1);
        let mut request = PolicyRequest::new("r", serde_json::json!({}));
        request.token_ids = Some(vec![1; 10]);
        let ranked = select_endpoint_candidates_from_list(
            &instances,
            &mut request,
            &params,
            Some(&StaticConductor(tenant)),
            &mut TokenizerManager::new(TokenizerConfig::default()),
            None,
            &mut tie_breaker,
        )
        .expect("declined");
        assert!(ranked.is_empty());
        // threshold=1 can never be satisfied.
        let params = AffinityParams {
            hit_rate_threshold: 1.0,
            ..AffinityParams::default()
        };
        let mut request = PolicyRequest::new("r", serde_json::json!({}));
        request.token_ids = Some(vec![1; 10]);
        let ranked = select_endpoint_candidates_from_list(
            &instances,
            &mut request,
            &params,
            Some(&StaticConductor(tenant_for(
                1,
                ConductorInstance::from([("0".to_string(), ConductorMatch::Tokens(10))]),
            ))),
            &mut TokenizerManager::new(TokenizerConfig::default()),
            None,
            &mut tie_breaker,
        )
        .expect("declined");
        assert!(ranked.is_empty());
    }

    #[test]
    fn load_gated_keeps_affinity_inside_the_least_loaded_set() {
        let instances = vec![
            sample_instance(1, &[9.0], 0.0),
            sample_instance(2, &[1.0], 0.0),
        ];
        let tenant = BTreeMap::from([
            (
                "vllm-prefill-1".to_string(),
                ConductorInstance::from([("0".to_string(), ConductorMatch::Tokens(8))]),
            ),
            (
                "vllm-prefill-2".to_string(),
                ConductorInstance::from([("0".to_string(), ConductorMatch::Tokens(0))]),
            ),
        ]);
        let params = AffinityParams {
            mode: KV_AFFINITY_MODE_LOAD_GATED.to_string(),
            load_gate_topn: 1,
            ..AffinityParams::default()
        };
        let mut request = PolicyRequest::new("r", serde_json::json!({}));
        request.token_ids = Some(vec![1; 10]);
        let mut tie_breaker = SeededTieBreaker::new(1);
        let ranked = select_endpoint_candidates_from_list(
            &instances,
            &mut request,
            &params,
            Some(&StaticConductor(tenant)),
            &mut TokenizerManager::new(TokenizerConfig::default()),
            None,
            &mut tie_breaker,
        )
        .expect("ranked");
        assert_eq!((ranked[0].instance.id, ranked[0].endpoint.id), (2, 0));
        assert_eq!(ranked[0].score, 1.0);
    }

    #[test]
    fn unhit_workload_uses_prefill_cost_then_overlap_credit() {
        let mut request = PolicyRequest::new("r", serde_json::json!({}));
        request.token_ids = Some(vec![1; 10]);
        request.affinity_debug.insert(
            (1, 0),
            AffinityDebugRecord {
                matched_tokens: 4,
                load_cost: 0.0,
                prefill_cost: Some(3.0),
                tier_hit: None,
            },
        );
        request.affinity_debug.insert(
            (2, 0),
            AffinityDebugRecord {
                matched_tokens: 4,
                load_cost: 0.0,
                prefill_cost: None,
                tier_hit: None,
            },
        );
        let with_cost = unhit_prefill_workload(&request, 1, 0, 1.0).expect("cost");
        assert_eq!(with_cost.active_tokens, 3.0);
        let overlap = unhit_prefill_workload(&request, 2, 0, 0.5).expect("overlap");
        assert_eq!(overlap.active_tokens, 8.0);
        assert!(unhit_prefill_workload(&request, 3, 0, 1.0).is_none());
    }

    #[test]
    fn responses_view_rejects_unsupported_items() {
        let request = serde_json::json!({
            "instructions": "be nice",
            "input": [{"role": "user", "content": "hi"}]
        });
        let messages = responses_scheduling_messages(&request).expect("messages");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], "system");
        let unsupported = serde_json::json!({
            "input": [{"role": "user", "content": [{"type": "image_url"}]}]
        });
        assert!(responses_scheduling_messages(&unsupported).is_none());
        assert!(responses_scheduling_messages(&serde_json::json!({"input": []})).is_none());
    }

    struct StaticConductor(ConductorTenant);

    impl ConductorPort for StaticConductor {
        fn query(&self, _instances: &[Instance], _token_ids: &[i64]) -> Option<ConductorTenant> {
            Some(self.0.clone())
        }
    }

    #[test]
    fn sub_block_prompt_skips_the_conductor() {
        struct PanickingConductor;
        impl ConductorPort for PanickingConductor {
            fn query(
                &self,
                _instances: &[Instance],
                _token_ids: &[i64],
            ) -> Option<ConductorTenant> {
                panic!("conductor must not be queried for a sub-block prompt");
            }
        }
        let instances = vec![sample_instance(1, &[0.0], 0.0)];
        let params = AffinityParams {
            block_size: 16,
            ..AffinityParams::default()
        };
        let mut request = PolicyRequest::new("r", serde_json::json!({}));
        request.token_ids = Some(vec![1; 4]);
        let mut tie_breaker = SeededTieBreaker::new(1);
        let ranked = select_endpoint_candidates_from_list(
            &instances,
            &mut request,
            &params,
            Some(&PanickingConductor),
            &mut TokenizerManager::new(TokenizerConfig::default()),
            None,
            &mut tie_breaker,
        )
        .expect("ranked");
        assert_eq!((ranked[0].instance.id, ranked[0].endpoint.id), (1, 0));
    }
}

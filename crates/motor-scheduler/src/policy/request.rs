// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Request scheduling context used by the policy layer.
//!
//! The Python policies mutate `RequestInfo` in place to cache token ids, the
//! per-endpoint affinity debug record and the folded engine-DP pin. The Rust
//! [`crate::motor_types`] `RequestInfo` is a wire DTO and must not grow hidden
//! scheduling state, so p13 introduces [`PolicyRequest`]: the same request body
//! plus the scheduling caches a policy may fill.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// HBM / CPU / Disk hit token counts reported for the scheduled log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TierHit {
    /// HBM-resident hit tokens.
    pub hbm: i64,
    /// CPU-resident hit tokens.
    pub cpu: i64,
    /// Disk-resident hit tokens.
    pub disk: i64,
}

/// One endpoint's affinity debug record.
///
/// Python stores `(matched_tokens, load_cost, prefill_cost_or_None, tier_hit)`.
#[derive(Debug, Clone, PartialEq)]
pub struct AffinityDebugRecord {
    /// Tier-weighted matched prefix tokens, capped at the prompt length.
    pub matched_tokens: i64,
    /// Live endpoint workload (SHM-reported).
    pub load_cost: f64,
    /// Affinity-discounted prefill cost; only set by unified mode.
    pub prefill_cost: Option<f64>,
    /// Exclusive hit tokens per media tier, when the conductor reports blocks.
    pub tier_hit: Option<TierHit>,
}

/// Scheduling context of one request.
#[derive(Debug, Clone, PartialEq)]
pub struct PolicyRequest {
    /// Request id (log correlation only).
    pub req_id: String,
    /// OpenAI request body (`messages` / `prompt` / `tools` / ...).
    pub req_data: Value,
    /// Token ids cached from a previous policy call.
    pub token_ids: Option<Vec<i64>>,
    /// Token ids already produced by the engine client (takes precedence).
    pub engine_token_ids: Option<Vec<i64>>,
    /// `RequestInfo.api` (fallback path).
    pub api: String,
    /// `RequestInfo.entry_api`.
    pub entry_api: String,
    /// Per-endpoint affinity debug, keyed by `(instance_id, endpoint_id)`.
    pub affinity_debug: BTreeMap<(i64, i64), AffinityDebugRecord>,
    /// Folded engine-DP rank pin, keyed by `(instance_id, endpoint_id)`.
    pub routed_dp_ranks: Option<BTreeMap<(i64, i64), i64>>,
}

impl PolicyRequest {
    /// Build a request context from a body; no token ids are cached yet.
    #[must_use]
    pub fn new(req_id: impl Into<String>, req_data: Value) -> Self {
        Self {
            req_id: req_id.into(),
            req_data,
            token_ids: None,
            engine_token_ids: None,
            api: String::new(),
            entry_api: String::new(),
            affinity_debug: BTreeMap::new(),
            routed_dp_ranks: None,
        }
    }

    /// Path used for client-contract checks; falls back to `api`.
    #[must_use]
    pub fn effective_entry_api(&self) -> &str {
        if self.entry_api.is_empty() {
            &self.api
        } else {
            &self.entry_api
        }
    }
}

/// Uniformly distributed `[0, 1)` tie-breaker.
///
/// Python breaks equal-score ties with `random.random()` so equal-load requests
/// spread across nodes. A replay fixture must not depend on the draw, so the
/// recorded cases are generated with unique scores; the tie-breaker only decides
/// genuinely indistinguishable candidates at runtime.
pub trait TieBreaker {
    /// Next draw in `[0, 1)`.
    fn next(&mut self) -> f64;
}

/// Deterministic xorshift64* generator implementing [`TieBreaker`].
#[derive(Debug, Clone)]
pub struct SeededTieBreaker {
    state: u64,
}

impl SeededTieBreaker {
    /// Build a generator; a zero seed is remapped so the sequence never sticks.
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }
}

impl TieBreaker for SeededTieBreaker {
    fn next(&mut self) -> f64 {
        let mut state = self.state;
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        self.state = state;
        let mixed = state.wrapping_mul(0x2545_F491_4F6C_DD1D);
        // 53 random bits -> [0, 1), matching the precision of random.random().
        (mixed >> 11) as f64 / ((1_u64 << 53) as f64)
    }
}

/// Process-wide default tie-breaker seeded from the clock.
#[must_use]
pub fn default_tie_breaker() -> SeededTieBreaker {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    SeededTieBreaker::new(nanos ^ u64::from(std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn effective_entry_api_falls_back_to_api() {
        let mut request = PolicyRequest::new("r", json!({}));
        request.api = "/v1/chat/completions".to_string();
        assert_eq!(request.effective_entry_api(), "/v1/chat/completions");
        request.entry_api = "/v1/responses".to_string();
        assert_eq!(request.effective_entry_api(), "/v1/responses");
    }

    #[test]
    fn seeded_tie_breaker_is_in_unit_interval_and_reproducible() {
        let mut left = SeededTieBreaker::new(7);
        let mut right = SeededTieBreaker::new(7);
        for _ in 0..1000 {
            let value = left.next();
            assert!((0.0..1.0).contains(&value));
            assert_eq!(value, right.next());
        }
    }
}

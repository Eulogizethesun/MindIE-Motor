// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Dynamic long/short sequence-bucket policy
//! (`scheduler/policy/dynamic_bucket.py`).
//!
//! Decode requests are split into a short and a long bucket. Bucket assignment
//! is deterministic `(instance_id, endpoint_id)` order, and the selector chooses
//! the target bucket from a sigmoid fusion of the prompt length and the current
//! per-bucket load; when the favoured bucket is empty the other bucket is used.
//!
//! The worker owns the selector instance; the policy only re-exports the pure
//! selection helpers. Tokenisation is a port: [`request_token_length`] caches the
//! encoded ids on the [`PolicyRequest`] exactly like `get_request_token_length`.

use motor_coordinator_domain::block_offset_translator::TokenizerPort;
use motor_coordinator_domain::instance_provider::InstanceProvider;
use motor_coordinator_domain::tokenizer_manager::TokenizerManager;
use motor_types::{Endpoint, Instance, PDRole, Workload};
use serde_json::Value;

use crate::policy::base::{SchedulingPolicy, Selection};
use crate::policy::load_balance::LoadBalancePolicy;
use crate::policy::request::PolicyRequest;
use crate::policy::view::endpoints_for_policy;

/// Selector configuration / validation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DynamicBucketError {
    /// `load_scale` must be positive.
    NonPositiveLoadScale,
    /// `short_bucket_median <= 0` or `long_bucket_median <= bucket_border`.
    InvalidLengths,
    /// A configured bucket count is negative.
    NegativeCounts,
}

impl std::fmt::Display for DynamicBucketError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NonPositiveLoadScale => write!(formatter, "load_scale must be positive"),
            Self::InvalidLengths => {
                write!(formatter, "invalid dynamic bucket length settings")
            }
            Self::NegativeCounts => {
                write!(formatter, "dynamic bucket counts must be non-negative")
            }
        }
    }
}

impl std::error::Error for DynamicBucketError {}

/// Endpoint assigned to one of the dynamic sequence-length buckets.
#[derive(Debug, Clone, PartialEq)]
pub struct BucketEndpoint {
    /// Owning instance.
    pub instance: Instance,
    /// Endpoint selected for the bucket.
    pub endpoint: Endpoint,
    /// `0` = short bucket, `1` = long bucket.
    pub bucket: u8,
}

/// Choose the short or long bucket from request length and bucket load.
#[derive(Debug, Clone, PartialEq)]
pub struct DynamicBucketSelector {
    /// Sequence-length split between the buckets.
    pub bucket_border: i64,
    /// Median length of the short bucket.
    pub short_bucket_median: i64,
    /// Median length of the long bucket.
    pub long_bucket_median: i64,
    /// Configured short bucket count (`0` = auto).
    pub short_bucket_count: i64,
    /// Configured long bucket count (`0` = auto).
    pub long_bucket_count: i64,
    /// Current average short-bucket load.
    pub short_bucket_load: f64,
    /// Current average long-bucket load.
    pub long_bucket_load: f64,
    /// Length affinity slope.
    pub length_scale: f64,
    /// Load affinity slope.
    pub load_scale: f64,
    /// Short-bucket load threshold.
    pub short_load_threshold: f64,
    /// Long-bucket load threshold.
    pub long_load_threshold: f64,
    /// Long bucket size in tokens.
    pub long_bucket_size: i64,
    /// Short bucket size in tokens.
    pub short_bucket_size: i64,
    long_length_scale: f64,
    short_length_scale: f64,
}

impl DynamicBucketSelector {
    /// Build a selector with the frozen Python defaults.
    ///
    /// # Errors
    ///
    /// Returns the same three validation failures as the Python constructor.
    pub fn new(
        short_bucket_median: i64,
        long_bucket_median: i64,
        bucket_border: i64,
        length_scale: f64,
        load_scale: f64,
        short_bucket_count: i64,
        long_bucket_count: i64,
    ) -> Result<Self, DynamicBucketError> {
        if load_scale <= 0.0 {
            return Err(DynamicBucketError::NonPositiveLoadScale);
        }
        if short_bucket_median <= 0 || long_bucket_median <= bucket_border {
            return Err(DynamicBucketError::InvalidLengths);
        }
        if short_bucket_count < 0 || long_bucket_count < 0 {
            return Err(DynamicBucketError::NegativeCounts);
        }
        let long_bucket_size = long_bucket_median - bucket_border;
        let short_bucket_size = short_bucket_median;
        Ok(Self {
            bucket_border,
            short_bucket_median,
            long_bucket_median,
            short_bucket_count,
            long_bucket_count,
            short_bucket_load: 0.0,
            long_bucket_load: 0.0,
            length_scale,
            load_scale,
            short_load_threshold: 1.0,
            long_load_threshold: 1.0 / load_scale,
            long_bucket_size,
            short_bucket_size,
            long_length_scale: length_scale / long_bucket_size as f64,
            short_length_scale: length_scale / short_bucket_size as f64,
        })
    }

    /// Default selector (`16K / 96K / 32K`, scales `1.0 / 4.0`, auto counts).
    ///
    /// # Errors
    ///
    /// Defaults are valid; the result is always `Ok`.
    pub fn default_selector() -> Result<Self, DynamicBucketError> {
        Self::new(16 * 1024, 96 * 1024, 32 * 1024, 1.0, 4.0, 0, 0)
    }

    /// `1 / (1 + exp(x))` without overflow for large positive `x`.
    #[must_use]
    pub fn sigmoid_affinity(x: f64) -> f64 {
        if x >= 0.0 {
            let exp_neg_x = (-x).exp();
            exp_neg_x / (1.0 + exp_neg_x)
        } else {
            1.0 / (1.0 + x.exp())
        }
    }

    fn length_affinity(&self, distance: i64, bucket_size: i64, length_scale: f64) -> f64 {
        Self::sigmoid_affinity(length_scale * (distance as f64 - bucket_size as f64))
    }

    fn load_affinity(&self, load_rate: f64, load_threshold: f64) -> f64 {
        Self::sigmoid_affinity(self.load_scale * (load_rate - load_threshold))
    }

    /// Return `0` for the short bucket or `1` for the long bucket.
    #[must_use]
    pub fn select_bucket(&self, length: i64) -> u8 {
        let (mut selected_bucket, distance, bucket_size, length_scale, load_rate, load_threshold) =
            if length <= self.bucket_border {
                (
                    0_u8,
                    length,
                    self.short_bucket_size,
                    self.short_length_scale,
                    if self.short_bucket_load > 0.0 {
                        self.long_bucket_load / self.short_bucket_load
                    } else {
                        f64::INFINITY
                    },
                    self.long_load_threshold,
                )
            } else {
                (
                    1_u8,
                    length - self.bucket_border,
                    self.long_bucket_size,
                    self.long_length_scale,
                    if self.long_bucket_load > 0.0 {
                        self.short_bucket_load / self.long_bucket_load
                    } else {
                        f64::INFINITY
                    },
                    self.short_load_threshold,
                )
            };
        let length_affinity = self.length_affinity(distance, bucket_size, length_scale);
        let load_affinity = self.load_affinity(load_rate, load_threshold);
        if length_affinity + load_affinity > 1.0 {
            selected_bucket = 1 - selected_bucket;
        }
        selected_bucket
    }

    /// Update the average active-token load of both buckets.
    pub fn update_bucket_loads(&mut self, short_loads: &[f64], long_loads: &[f64]) {
        if !short_loads.is_empty() {
            self.short_bucket_load = short_loads.iter().sum::<f64>() / short_loads.len() as f64;
        }
        if !long_loads.is_empty() {
            self.long_bucket_load = long_loads.iter().sum::<f64>() / long_loads.len() as f64;
        }
    }
}

/// Dynamic-bucket policy (worker-owned selector; falls back to load balance).
pub struct DynamicBucketPolicy {
    provider: Box<dyn InstanceProvider>,
}

impl DynamicBucketPolicy {
    /// Build a policy backed by `provider`.
    #[must_use]
    pub fn new(provider: Box<dyn InstanceProvider>) -> Self {
        Self { provider }
    }

    /// Assign deterministically ordered endpoints to the configured bucket ratio.
    #[must_use]
    pub fn build_bucket_endpoints(
        instances: &[Instance],
        configured_short_count: i64,
        configured_long_count: i64,
    ) -> Vec<BucketEndpoint> {
        let mut pairs: Vec<(Instance, Endpoint)> = Vec::new();
        for instance in instances {
            for endpoint in endpoints_for_policy(instance) {
                pairs.push((instance.clone(), endpoint));
            }
        }
        pairs.sort_by(|left, right| {
            left.0
                .id
                .cmp(&right.0.id)
                .then_with(|| left.1.id.cmp(&right.1.id))
        });
        if pairs.is_empty() {
            return Vec::new();
        }
        let short_count = Self::resolve_short_bucket_count(
            pairs.len(),
            configured_short_count,
            configured_long_count,
        );
        pairs
            .into_iter()
            .enumerate()
            .map(|(index, (instance, endpoint))| BucketEndpoint {
                instance,
                endpoint,
                bucket: u8::from(index >= short_count),
            })
            .collect()
    }

    /// Resolve a non-empty short/long split whenever at least two endpoints exist.
    #[must_use]
    pub fn resolve_short_bucket_count(
        total_count: usize,
        configured_short_count: i64,
        configured_long_count: i64,
    ) -> usize {
        if total_count <= 1 {
            return total_count;
        }
        let total = total_count as i64;
        let configured_short = if configured_short_count <= 0 && configured_long_count <= 0 {
            (total / 2).max(1)
        } else if configured_short_count > 0 && configured_long_count > 0 {
            let configured_total = (configured_short_count + configured_long_count) as f64;
            let scaled = total as f64 * configured_short_count as f64 / configured_total;
            scaled.round_ties_even() as i64
        } else if configured_short_count > 0 {
            configured_short_count
        } else {
            total - configured_long_count
        };
        configured_short.clamp(1, total - 1) as usize
    }

    /// Pick the lowest active-token endpoint within one bucket.
    #[must_use]
    pub fn select_lightest(candidates: &[BucketEndpoint], bucket: u8) -> Option<BucketEndpoint> {
        candidates
            .iter()
            .filter(|candidate| candidate.bucket == bucket)
            .min_by(|left, right| {
                left.endpoint
                    .workload
                    .active_tokens
                    .total_cmp(&right.endpoint.workload.active_tokens)
                    .then_with(|| left.instance.id.cmp(&right.instance.id))
                    .then_with(|| left.endpoint.id.cmp(&right.endpoint.id))
            })
            .cloned()
    }

    /// Select one endpoint for `req_length` using `selector`'s bucket model.
    #[must_use]
    pub fn select_endpoint_from_list(
        instances: &[Instance],
        req_length: i64,
        selector: &mut DynamicBucketSelector,
    ) -> Option<Selection> {
        Self::select_endpoint_from_list_filtered(instances, req_length, selector, None)
    }

    /// Selection with circuit-open instances excluded before bucket assignment.
    ///
    /// The worker already filters blocked instances from its candidate list; the
    /// explicit predicate keeps the authority path identical and makes the
    /// process-level circuit breaker part of the decision.
    #[must_use]
    pub fn select_endpoint_from_list_filtered(
        instances: &[Instance],
        req_length: i64,
        selector: &mut DynamicBucketSelector,
        is_blocked: Option<&dyn Fn(i64) -> bool>,
    ) -> Option<Selection> {
        let candidates: Vec<BucketEndpoint> = {
            let kept: Vec<Instance> = instances
                .iter()
                .filter(|instance| !is_blocked.is_some_and(|blocked| blocked(instance.id)))
                .cloned()
                .collect();
            Self::build_bucket_endpoints(
                &kept,
                selector.short_bucket_count,
                selector.long_bucket_count,
            )
        };
        if candidates.is_empty() {
            return None;
        }
        let short_loads: Vec<f64> = candidates
            .iter()
            .filter(|candidate| candidate.bucket == 0)
            .map(|candidate| candidate.endpoint.workload.active_tokens)
            .collect();
        let long_loads: Vec<f64> = candidates
            .iter()
            .filter(|candidate| candidate.bucket == 1)
            .map(|candidate| candidate.endpoint.workload.active_tokens)
            .collect();
        selector.update_bucket_loads(&short_loads, &long_loads);
        let target_bucket = selector.select_bucket(req_length);
        let selected = Self::select_lightest(&candidates, target_bucket)
            .or_else(|| Self::select_lightest(&candidates, 1 - target_bucket))?;
        Some((selected.instance, selected.endpoint))
    }
}

impl SchedulingPolicy for DynamicBucketPolicy {
    fn select_instance(&mut self, role: Option<PDRole>) -> Option<Instance> {
        let instances: Vec<Instance> = self
            .provider
            .get_available_instances(role)
            .into_values()
            .collect();
        LoadBalancePolicy::select_instance_from_list(&instances, 0)
    }

    fn select_endpoint(&mut self, instance: &Instance) -> Option<Endpoint> {
        LoadBalancePolicy::select_endpoint_from_instance(instance)
    }

    fn select_from_list(
        &mut self,
        instances: &[Instance],
        role: Option<PDRole>,
        request: Option<&mut PolicyRequest>,
    ) -> Option<Selection> {
        let _ = (role, request);
        let mut tie_breaker = crate::policy::request::default_tie_breaker();
        LoadBalancePolicy::select_endpoint_from_list(
            instances,
            crate::policy::load_balance::DEFAULT_ENDPOINT_INSTANCE_SCORE_WEIGHT,
            &mut tie_breaker,
        )
    }
}

/// Account a dynamic-bucket request by its tokenized prompt length.
#[must_use]
pub fn make_dynamic_bucket_allocation_workload(token_length: Option<usize>) -> Workload {
    match token_length {
        Some(length) => Workload {
            active_tokens: length as f64,
        },
        None => Workload::default(),
    }
}

/// Truthiness of a JSON value used by the request body.
fn is_token_id_sequence(value: &Value) -> Option<Vec<i64>> {
    let Value::Array(items) = value else {
        return None;
    };
    items
        .iter()
        .map(Value::as_i64)
        .collect::<Option<Vec<i64>>>()
}

/// Return the tokenized prompt length and cache the ids on `request`.
///
/// Mirrors `get_request_token_length`:
/// 1. a non-empty cached `token_ids` wins;
/// 2. `messages` go through the chat template;
/// 3. an integer `prompt` array is used verbatim;
/// 4. a string `prompt` is encoded;
/// 5. any failure yields `None` so the caller accounts zero workload.
pub fn request_token_length(
    request: &mut PolicyRequest,
    tokenizer: &mut TokenizerManager,
    tokenizer_port: Option<&dyn TokenizerPort>,
) -> Option<usize> {
    if let Some(ids) = request.token_ids.as_ref().filter(|ids| !ids.is_empty()) {
        return Some(ids.len());
    }
    let req_data = request.req_data.clone();
    let messages = req_data.get("messages").filter(|value| !value.is_null());
    let tools = req_data.get("tools").filter(|value| !value.is_null());
    let encoded: Vec<i64> = if let Some(messages_value) = messages {
        match messages_value {
            Value::Array(messages) => tokenizer.apply_chat_template(
                messages,
                tools.and_then(Value::as_array).map(Vec::as_slice),
                Some(&req_data),
                tokenizer_port,
            ),
            // Python passes the value straight to the template renderer, which
            // raises for a non-list and is caught into the `None` return.
            _ => Vec::new(),
        }
    } else {
        match req_data.get("prompt") {
            Some(prompt @ Value::Array(_)) => is_token_id_sequence(prompt).unwrap_or_default(),
            Some(Value::String(prompt)) => tokenizer
                .encode(prompt, tokenizer_port)
                .into_iter()
                .collect(),
            _ => Vec::new(),
        }
    };
    if encoded.is_empty() {
        return None;
    }
    let length = encoded.len();
    request.token_ids = Some(encoded);
    Some(length)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::test_support::sample_instance;
    use motor_coordinator_domain::block_offset_translator::ChatTemplateOutput;
    use motor_coordinator_domain::tokenizer_manager::TokenizerConfig;
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn selector_validation_matches_reference_messages() {
        assert_eq!(
            DynamicBucketSelector::new(1024, 4096, 2048, 1.0, 0.0, 0, 0).expect_err("load scale"),
            DynamicBucketError::NonPositiveLoadScale
        );
        assert_eq!(
            DynamicBucketSelector::new(0, 4096, 2048, 1.0, 4.0, 0, 0).expect_err("short median"),
            DynamicBucketError::InvalidLengths
        );
        assert_eq!(
            DynamicBucketSelector::new(1024, 2048, 2048, 1.0, 4.0, 0, 0).expect_err("long median"),
            DynamicBucketError::InvalidLengths
        );
        assert_eq!(
            DynamicBucketSelector::new(1024, 4096, 2048, 1.0, 4.0, -1, 0).expect_err("count"),
            DynamicBucketError::NegativeCounts
        );
    }

    #[test]
    fn sigmoid_is_stable_for_extreme_inputs() {
        assert!(DynamicBucketSelector::sigmoid_affinity(1000.0) < 1e-300);
        assert!((DynamicBucketSelector::sigmoid_affinity(0.0) - 0.5).abs() < 1e-12);
        assert!((DynamicBucketSelector::sigmoid_affinity(-1000.0) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn bucket_split_is_deterministic_and_bounded() {
        let instances = vec![
            sample_instance(2, &[1.0, 2.0], 0.0),
            sample_instance(1, &[3.0], 0.0),
        ];
        let buckets = DynamicBucketPolicy::build_bucket_endpoints(&instances, 0, 0);
        assert_eq!(buckets.len(), 3);
        assert_eq!(
            buckets
                .iter()
                .map(|bucket| (bucket.instance.id, bucket.endpoint.id, bucket.bucket))
                .collect::<Vec<_>>(),
            vec![(1, 0, 0), (2, 0, 1), (2, 1, 1)]
        );
        assert_eq!(DynamicBucketPolicy::resolve_short_bucket_count(3, 1, 1), 2);
        assert_eq!(DynamicBucketPolicy::resolve_short_bucket_count(4, 1, 1), 2);
        assert_eq!(DynamicBucketPolicy::resolve_short_bucket_count(3, 5, 0), 2);
        assert_eq!(DynamicBucketPolicy::resolve_short_bucket_count(3, 0, 5), 1);
        assert_eq!(DynamicBucketPolicy::resolve_short_bucket_count(1, 0, 0), 1);
    }

    #[test]
    fn selection_falls_back_to_the_other_bucket() {
        let instances = vec![
            sample_instance(1, &[7.0], 0.0),
            sample_instance(2, &[1.0], 0.0),
        ];
        let mut selector =
            DynamicBucketSelector::new(1024, 4096, 2048, 1.0, 4.0, 1, 0).expect("selector");
        let selected =
            DynamicBucketPolicy::select_endpoint_from_list(&instances, 10, &mut selector)
                .expect("selected");
        // length affinity (~0.73) + load affinity (~0.39) > 1 flips the short
        // selection to the long bucket, which holds instance 2.
        assert_eq!((selected.0.id, selected.1.id), (2, 0));
        assert_eq!(selector.short_bucket_load, 7.0);
        assert_eq!(selector.long_bucket_load, 1.0);
    }

    struct FakeTokenizer;

    impl TokenizerPort for FakeTokenizer {
        fn convert_tokens_to_ids(&self, _token: &str) -> Option<i64> {
            None
        }

        fn encode(&self, text: &str, _add_special_tokens: bool) -> Option<Vec<i64>> {
            Some(text.chars().map(|ch| i64::from(u32::from(ch))).collect())
        }

        fn apply_chat_template(
            &self,
            messages: &[Value],
            _tools: Option<&[Value]>,
            _tokenize: bool,
            _kwargs: &BTreeMap<String, Value>,
        ) -> Option<ChatTemplateOutput> {
            Some(ChatTemplateOutput::Ids(vec![0; messages.len() + 2]))
        }
    }

    #[test]
    fn request_token_length_prefers_cache_then_template_then_prompt() {
        let tokenizer = FakeTokenizer;
        let mut manager = TokenizerManager::new(TokenizerConfig::default());
        let mut cached = PolicyRequest::new("a", json!({}));
        cached.token_ids = Some(vec![1, 2, 3]);
        assert_eq!(
            request_token_length(&mut cached, &mut manager, Some(&tokenizer)),
            Some(3)
        );
        let mut chat = PolicyRequest::new("b", json!({"messages": [{"role": "user"}]}));
        assert_eq!(
            request_token_length(&mut chat, &mut manager, Some(&tokenizer)),
            Some(3)
        );
        let mut prompt = PolicyRequest::new("c", json!({"prompt": "你好"}));
        assert_eq!(
            request_token_length(&mut prompt, &mut manager, Some(&tokenizer)),
            Some(2)
        );
        let mut ids = PolicyRequest::new("d", json!({"prompt": [4, 5, 6, 7]}));
        assert_eq!(
            request_token_length(&mut ids, &mut manager, Some(&tokenizer)),
            Some(4)
        );
        let mut none = PolicyRequest::new("e", json!({}));
        assert_eq!(
            request_token_length(&mut none, &mut manager, Some(&tokenizer)),
            None
        );
    }
}

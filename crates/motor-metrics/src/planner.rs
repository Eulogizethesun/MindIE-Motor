// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! HPA capacity planner (demand-side windowed statistics).
//!
//! Ported from `motor/coordinator/metrics/capacity_planner.py` (frozen
//! reference `bed3374c`). The demand side differentiates per-role counters into
//! arrival-rate (λ) and average-length (L̄) samples over snapshot intervals,
//! smoothed with an EMA. The supply side calibrates per-role capacity online:
//! `C_p` from `Δtokens/Δprefill_time_sum`, `C_d` from per-instance TPS peaks
//! with a slow decay. `compute()` derives the required replica counts under a
//! dual throughput + KV constraint and reports per-role utilization.

use std::collections::{BTreeMap, VecDeque};

/// Configuration for the capacity planner (`PlannerConfig`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlannerConfig {
    /// Target utilization for the throughput constraint.
    pub target_utilization: f64,
    /// Target utilization for the KV constraint.
    pub kv_target_utilization: f64,
    /// EMA coefficient.
    pub ema_alpha: f64,
    /// Per-sample decode capacity decay.
    pub capacity_decay: f64,
    /// Prefill capacity prior.
    pub prefill_tps_capacity_prior: f64,
    /// Decode capacity prior.
    pub decode_tps_capacity_prior: f64,
    /// Decode peak window length.
    pub capacity_window_cycles: i64,
}

impl Default for PlannerConfig {
    fn default() -> Self {
        Self {
            target_utilization: 0.8,
            kv_target_utilization: 0.9,
            ema_alpha: 0.85,
            capacity_decay: 0.005,
            prefill_tps_capacity_prior: 0.0,
            decode_tps_capacity_prior: 0.0,
            capacity_window_cycles: 200,
        }
    }
}

impl PlannerConfig {
    /// Build a validated configuration (`PlannerConfig.__post_init__`).
    ///
    /// # Errors
    /// Returns the same messages as the Python `ValueError` branches.
    pub fn try_new(
        target_utilization: f64,
        kv_target_utilization: f64,
        ema_alpha: f64,
        capacity_decay: f64,
        prefill_tps_capacity_prior: f64,
        decode_tps_capacity_prior: f64,
        capacity_window_cycles: i64,
    ) -> Result<Self, String> {
        if !(target_utilization > 0.0 && target_utilization <= 1.0) {
            return Err(format!(
                "target_utilization must be in (0, 1], got {target_utilization}"
            ));
        }
        if !(kv_target_utilization > 0.0 && kv_target_utilization <= 1.0) {
            return Err(format!(
                "kv_target_utilization must be in (0, 1], got {kv_target_utilization}"
            ));
        }
        if !(ema_alpha > 0.0 && ema_alpha <= 1.0) {
            return Err(format!("ema_alpha must be in (0, 1], got {ema_alpha}"));
        }
        if !(0.0..1.0).contains(&capacity_decay) {
            return Err(format!(
                "capacity_decay must be in [0, 1), got {capacity_decay}"
            ));
        }
        if prefill_tps_capacity_prior < 0.0 {
            return Err(format!(
                "prefill_tps_capacity_prior must be >= 0, got {prefill_tps_capacity_prior}"
            ));
        }
        if decode_tps_capacity_prior < 0.0 {
            return Err(format!(
                "decode_tps_capacity_prior must be >= 0, got {decode_tps_capacity_prior}"
            ));
        }
        if capacity_window_cycles < 1 {
            return Err(format!(
                "capacity_window_cycles must be >= 1, got {capacity_window_cycles}"
            ));
        }
        Ok(Self {
            target_utilization,
            kv_target_utilization,
            ema_alpha,
            capacity_decay,
            prefill_tps_capacity_prior,
            decode_tps_capacity_prior,
            capacity_window_cycles,
        })
    }
}

/// Role-level counter and metadata snapshot for one planning interval.
#[derive(Debug, Clone, PartialEq)]
pub struct RoleSnapshot {
    /// Number of active instances.
    pub active_instances: i64,
    /// Prompt (P) / generation (D) TPS per instance.
    pub instance_tps: Vec<f64>,
    /// Role-level request-success counter sum (baseline corrected).
    pub request_success_total: f64,
    /// Role-level token counter sum.
    pub tokens_total: f64,
    /// Prefill time counter sum (P only).
    pub prefill_time_sum: f64,
    /// Queue time counter sum (D only).
    pub queue_time_sum: f64,
    /// Queue time sample count (D only).
    pub queue_time_count: f64,
    /// Decode time counter sum (D only).
    pub decode_time_sum: f64,
    /// Decode time sample count (D only).
    pub decode_time_count: f64,
    /// `num_gpu_blocks × block_size` (D only; 0 = unknown).
    pub kv_tokens_per_instance_decode: f64,
}

impl RoleSnapshot {
    /// Snapshot with only the mandatory fields set (Python defaults for the
    /// remaining counters are `0.0`).
    #[must_use]
    pub fn new(
        active_instances: i64,
        instance_tps: Vec<f64>,
        request_success_total: f64,
        tokens_total: f64,
    ) -> Self {
        Self {
            active_instances,
            instance_tps,
            request_success_total,
            tokens_total,
            prefill_time_sum: 0.0,
            queue_time_sum: 0.0,
            queue_time_count: 0.0,
            decode_time_sum: 0.0,
            decode_time_count: 0.0,
            kv_tokens_per_instance_decode: 0.0,
        }
    }
}

/// One planning-interval input: wall-clock delta plus per-role counters.
#[derive(Debug, Clone, PartialEq)]
pub struct PlannerSnapshot {
    /// Seconds since the previous snapshot.
    pub dt: f64,
    /// Prefill counters, if the role reported.
    pub prefill: Option<RoleSnapshot>,
    /// Decode counters, if the role reported.
    pub decode: Option<RoleSnapshot>,
}

/// Exponential moving average where the first sample is the initial value.
#[derive(Debug, Clone)]
struct Ema {
    alpha: f64,
    value: Option<f64>,
}

impl Ema {
    fn new(alpha: f64) -> Self {
        Self { alpha, value: None }
    }

    fn update(&mut self, sample: f64) {
        match self.value {
            None => self.value = Some(sample),
            Some(value) => self.value = Some(value + self.alpha * (sample - value)),
        }
    }
}

/// Per-role demand-side state: last counter values plus EMAs for λ and L̄.
#[derive(Debug, Clone)]
struct DemandTracker {
    seen: bool,
    last_req: Option<f64>,
    last_tokens: Option<f64>,
    lambda_ema: Ema,
    length_ema: Ema,
}

impl DemandTracker {
    fn new(alpha: f64) -> Self {
        Self {
            seen: false,
            last_req: None,
            last_tokens: None,
            lambda_ema: Ema::new(alpha),
            length_ema: Ema::new(alpha),
        }
    }

    fn update(&mut self, snapshot: &RoleSnapshot, dt: f64) {
        let mut lambda_sample = None;
        let mut length_sample = None;
        if let (Some(last_req), Some(last_tokens)) = (self.last_req, self.last_tokens) {
            if dt > 0.0 {
                let (lambda, length) = Self::rate_and_mean(
                    snapshot.request_success_total - last_req,
                    snapshot.tokens_total - last_tokens,
                    dt,
                );
                lambda_sample = lambda;
                length_sample = length;
            }
        }
        self.seen = true;
        self.last_req = Some(snapshot.request_success_total);
        self.last_tokens = Some(snapshot.tokens_total);
        if let Some(sample) = lambda_sample {
            self.lambda_ema.update(sample);
        }
        if let Some(sample) = length_sample {
            self.length_ema.update(sample);
        }
    }

    fn rate_and_mean(req_delta: f64, token_delta: f64, dt: f64) -> (Option<f64>, Option<f64>) {
        let lambda = if req_delta > 0.0 {
            Some(req_delta / dt)
        } else {
            None
        };
        let length = if req_delta > 0.0 && token_delta > 0.0 {
            Some(token_delta / req_delta)
        } else {
            None
        };
        (lambda, length)
    }

    fn demand_tps(&self) -> Option<f64> {
        if !self.seen {
            return None;
        }
        match (self.lambda_ema.value, self.length_ema.value) {
            (Some(lambda), Some(length)) => Some(lambda * length),
            _ => Some(0.0),
        }
    }

    fn arrival_rate(&self) -> f64 {
        self.lambda_ema.value.unwrap_or(0.0)
    }

    fn mean_length(&self) -> f64 {
        self.length_ema.value.unwrap_or(0.0)
    }
}

/// Per-role supply-side capacity estimate with online calibration.
#[derive(Debug, Clone)]
struct CapacityEstimator {
    is_prefill: bool,
    decay: f64,
    prior: f64,
    has_prior: bool,
    seen: bool,
    calibrated: bool,
    ema: Ema,
    peak: f64,
    samples: VecDeque<f64>,
    window_cycles: usize,
    last_tokens: Option<f64>,
    last_prefill_time: Option<f64>,
}

impl CapacityEstimator {
    fn new(alpha: f64, decay: f64, prior: f64, window_cycles: usize, is_prefill: bool) -> Self {
        let has_prior = prior > 0.0;
        let mut ema = Ema::new(alpha);
        if has_prior {
            ema.update(prior);
        }
        Self {
            is_prefill,
            decay,
            prior,
            has_prior,
            seen: false,
            calibrated: has_prior,
            ema,
            peak: prior,
            samples: VecDeque::with_capacity(window_cycles.max(1)),
            window_cycles: window_cycles.max(1),
            last_tokens: None,
            last_prefill_time: None,
        }
    }

    fn update(&mut self, snapshot: &RoleSnapshot) {
        self.seen = true;
        if self.is_prefill {
            self.update_prefill(snapshot);
        } else {
            self.update_decode(snapshot);
        }
    }

    fn update_prefill(&mut self, snapshot: &RoleSnapshot) {
        let mut sample = None;
        if let (Some(last_tokens), Some(last_prefill_time)) =
            (self.last_tokens, self.last_prefill_time)
        {
            let token_delta = snapshot.tokens_total - last_tokens;
            let time_delta = snapshot.prefill_time_sum - last_prefill_time;
            if token_delta > 0.0 && time_delta > 0.0 {
                sample = Some(token_delta / time_delta);
            }
        }
        self.last_tokens = Some(snapshot.tokens_total);
        self.last_prefill_time = Some(snapshot.prefill_time_sum);
        if let Some(sample) = sample {
            self.ema.update(sample);
            self.calibrated = true;
        }
    }

    fn update_decode(&mut self, snapshot: &RoleSnapshot) {
        let Some(sample) = snapshot.instance_tps.iter().copied().reduce(f64::max) else {
            return;
        };
        if sample > 0.0 {
            self.calibrated = true;
        }
        self.samples.push_back(sample);
        while self.samples.len() > self.window_cycles {
            self.samples.pop_front();
        }
        if sample > self.peak {
            self.peak = sample;
        } else {
            let floor = self.samples.iter().copied().fold(self.prior, f64::max);
            self.peak = (self.peak * (1.0 - self.decay)).max(floor);
        }
    }

    fn capacity_tps(&self) -> Option<f64> {
        if !self.seen && !self.has_prior {
            return None;
        }
        if self.is_prefill {
            Some(self.ema.value.unwrap_or(0.0))
        } else {
            Some(self.peak)
        }
    }

    fn calibrated(&self) -> Option<f64> {
        if !self.seen && !self.has_prior {
            return None;
        }
        Some(if self.calibrated { 1.0 } else { 0.0 })
    }
}

/// Decode-side per-request KV wait time `W_kv = mean queue + mean decode time`.
#[derive(Debug, Clone)]
struct KvWaitTracker {
    ema: Ema,
    last_queue_sum: Option<f64>,
    last_queue_count: Option<f64>,
    last_decode_sum: Option<f64>,
    last_decode_count: Option<f64>,
    mean_queue: f64,
    mean_decode: f64,
}

impl KvWaitTracker {
    fn new(alpha: f64) -> Self {
        Self {
            ema: Ema::new(alpha),
            last_queue_sum: None,
            last_queue_count: None,
            last_decode_sum: None,
            last_decode_count: None,
            mean_queue: 0.0,
            mean_decode: 0.0,
        }
    }

    fn update(&mut self, snapshot: &RoleSnapshot) {
        let mut sampled = false;
        if let (Some(sum), Some(count)) = (self.last_queue_sum, self.last_queue_count) {
            if let Some(mean) = Self::component_sample(
                snapshot.queue_time_sum - sum,
                snapshot.queue_time_count - count,
            ) {
                self.mean_queue = mean;
                sampled = true;
            }
        }
        if let (Some(sum), Some(count)) = (self.last_decode_sum, self.last_decode_count) {
            if let Some(mean) = Self::component_sample(
                snapshot.decode_time_sum - sum,
                snapshot.decode_time_count - count,
            ) {
                self.mean_decode = mean;
                sampled = true;
            }
        }
        self.last_queue_sum = Some(snapshot.queue_time_sum);
        self.last_queue_count = Some(snapshot.queue_time_count);
        self.last_decode_sum = Some(snapshot.decode_time_sum);
        self.last_decode_count = Some(snapshot.decode_time_count);
        if sampled {
            self.ema.update(self.mean_queue + self.mean_decode);
        }
    }

    fn component_sample(sum_delta: f64, count_delta: f64) -> Option<f64> {
        if sum_delta > 0.0 && count_delta > 0.0 {
            Some(sum_delta / count_delta)
        } else {
            None
        }
    }

    fn wait_seconds(&self) -> Option<f64> {
        self.ema.value
    }
}

/// HPA capacity planner fed by periodic counter snapshots.
#[derive(Debug, Clone)]
pub struct CapacityPlanner {
    config: PlannerConfig,
    prefill_tracker: DemandTracker,
    decode_tracker: DemandTracker,
    prefill_capacity: CapacityEstimator,
    decode_capacity: CapacityEstimator,
    prefill_instances: i64,
    decode_instances: i64,
    decode_kv_tokens_per_instance: f64,
    kv_wait: KvWaitTracker,
}

impl CapacityPlanner {
    /// Build a planner from a validated configuration.
    #[must_use]
    pub fn new(config: PlannerConfig) -> Self {
        let window = usize::try_from(config.capacity_window_cycles.max(1)).unwrap_or(1);
        Self {
            prefill_tracker: DemandTracker::new(config.ema_alpha),
            decode_tracker: DemandTracker::new(config.ema_alpha),
            prefill_capacity: CapacityEstimator::new(
                config.ema_alpha,
                config.capacity_decay,
                config.prefill_tps_capacity_prior,
                window,
                true,
            ),
            decode_capacity: CapacityEstimator::new(
                config.ema_alpha,
                config.capacity_decay,
                config.decode_tps_capacity_prior,
                window,
                false,
            ),
            prefill_instances: 0,
            decode_instances: 0,
            decode_kv_tokens_per_instance: 0.0,
            kv_wait: KvWaitTracker::new(config.ema_alpha),
            config,
        }
    }

    /// Consume one planning-interval snapshot for the prefill/decode roles.
    ///
    /// A role absent from the snapshot resets its active-instance count to 0 so
    /// utilization is not emitted against a stale N.
    pub fn update(&mut self, snapshot: &PlannerSnapshot) {
        match &snapshot.prefill {
            Some(prefill) => {
                self.prefill_tracker.update(prefill, snapshot.dt);
                self.prefill_capacity.update(prefill);
                self.prefill_instances = prefill.active_instances;
            }
            None => self.prefill_instances = 0,
        }
        match &snapshot.decode {
            Some(decode) => {
                self.decode_tracker.update(decode, snapshot.dt);
                self.decode_capacity.update(decode);
                self.decode_instances = decode.active_instances;
                // Sticky K: static per instance; a cycle without
                // cache_config_info must not drop the last known value.
                if decode.kv_tokens_per_instance_decode > 0.0 {
                    self.decode_kv_tokens_per_instance = decode.kv_tokens_per_instance_decode;
                }
                self.kv_wait.update(decode);
            }
            None => self.decode_instances = 0,
        }
    }

    /// Compute the demand-side, supply-side and replica-derivation outputs.
    #[must_use]
    pub fn compute(&self) -> BTreeMap<String, f64> {
        let mut out = BTreeMap::new();
        let prefill_demand = self.prefill_tracker.demand_tps();
        if let Some(demand) = prefill_demand {
            out.insert("prefill_demand_tps".to_string(), demand);
        }
        let decode_demand = self.decode_tracker.demand_tps();
        if let Some(demand) = decode_demand {
            out.insert("decode_demand_tps".to_string(), demand);
        }
        let prefill_capacity = self.prefill_capacity.capacity_tps();
        if let Some(capacity) = prefill_capacity {
            out.insert("prefill_capacity_tps".to_string(), capacity);
            out.insert(
                "capacity_calibrated_prefill".to_string(),
                self.prefill_capacity.calibrated().unwrap_or(0.0),
            );
        }
        let decode_capacity = self.decode_capacity.capacity_tps();
        if let Some(capacity) = decode_capacity {
            out.insert("decode_capacity_tps".to_string(), capacity);
            out.insert(
                "capacity_calibrated_decode".to_string(),
                self.decode_capacity.calibrated().unwrap_or(0.0),
            );
        }

        let prefill_required = self.required_by_throughput(prefill_demand, prefill_capacity);
        let decode_required_tp = self.required_by_throughput(decode_demand, decode_capacity);
        let mut decode_required_kv = 0i64;
        if self.decode_kv_tokens_per_instance > 0.0 {
            let kv_demand = self.kv_demand_tokens();
            out.insert("kv_demand_tokens".to_string(), kv_demand);
            decode_required_kv = (kv_demand
                / (self.decode_kv_tokens_per_instance * self.config.kv_target_utilization))
                .ceil() as i64;
        }
        let decode_required = decode_required_tp.max(decode_required_kv);
        out.insert(
            "prefill_replicas_required".to_string(),
            prefill_required as f64,
        );
        out.insert(
            "decode_replicas_required".to_string(),
            decode_required as f64,
        );
        // Emit the ratio only when the derivation is meaningful: both role
        // capacities calibrated and at least one decode instance required.
        if self.prefill_capacity.calibrated() == Some(1.0)
            && self.decode_capacity.calibrated() == Some(1.0)
            && decode_required >= 1
        {
            out.insert(
                "pd_ratio_required_raw".to_string(),
                prefill_required as f64 / decode_required as f64,
            );
        }

        if let Some(utilization) =
            Self::utilization(prefill_demand, prefill_capacity, self.prefill_instances)
        {
            out.insert("prefill_utilization".to_string(), utilization);
        }
        if let Some(utilization) =
            Self::utilization(decode_demand, decode_capacity, self.decode_instances)
        {
            out.insert("decode_utilization".to_string(), utilization);
        }
        out
    }

    fn required_by_throughput(&self, demand: Option<f64>, capacity: Option<f64>) -> i64 {
        let (Some(demand), Some(capacity)) = (demand, capacity) else {
            return 0;
        };
        if capacity <= 0.0 {
            return 0;
        }
        (demand / (capacity * self.config.target_utilization)).ceil() as i64
    }

    fn kv_demand_tokens(&self) -> f64 {
        let wait_kv = self.kv_wait.wait_seconds().unwrap_or(0.0);
        let mean_total_length =
            self.prefill_tracker.mean_length() + self.decode_tracker.mean_length();
        self.decode_tracker.arrival_rate() * wait_kv * mean_total_length
    }

    fn utilization(
        demand: Option<f64>,
        capacity: Option<f64>,
        active_instances: i64,
    ) -> Option<f64> {
        let (Some(demand), Some(capacity)) = (demand, capacity) else {
            return None;
        };
        if capacity <= 0.0 || active_instances <= 0 {
            return None;
        }
        Some(demand / (active_instances as f64 * capacity))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_rejects_out_of_range_values() {
        assert!(PlannerConfig::try_new(0.0, 0.9, 0.85, 0.005, 0.0, 0.0, 200).is_err());
        assert!(PlannerConfig::try_new(1.0, 0.9, 0.85, 0.005, 0.0, 0.0, 200).is_ok());
        assert!(PlannerConfig::try_new(0.8, 0.9, 0.0, 0.005, 0.0, 0.0, 200).is_err());
        assert!(PlannerConfig::try_new(0.8, 0.9, 0.85, 1.0, 0.0, 0.0, 200).is_err());
        assert!(PlannerConfig::try_new(0.8, 0.9, 0.85, 0.005, -1.0, 0.0, 200).is_err());
        assert!(PlannerConfig::try_new(0.8, 0.9, 0.85, 0.005, 0.0, 0.0, 0).is_err());
    }

    #[test]
    fn demand_holds_on_zero_deltas_and_reports_zero_before_first_sample() {
        let mut planner = CapacityPlanner::new(PlannerConfig::default());
        let mut prefill = RoleSnapshot::new(1, vec![], 0.0, 0.0);
        planner.update(&PlannerSnapshot {
            dt: 0.0,
            prefill: Some(prefill.clone()),
            decode: None,
        });
        let output = planner.compute();
        assert_eq!(output.get("prefill_demand_tps"), Some(&0.0));
        assert_eq!(output.get("prefill_replicas_required"), Some(&0.0));
        assert!(!output.contains_key("prefill_utilization"));

        prefill.request_success_total = 10.0;
        prefill.tokens_total = 100.0;
        planner.update(&PlannerSnapshot {
            dt: 2.0,
            prefill: Some(prefill),
            decode: None,
        });
        let output = planner.compute();
        assert_eq!(output.get("prefill_demand_tps"), Some(&50.0));
        assert_eq!(output.get("prefill_instances"), None);
    }

    #[test]
    fn decode_capacity_uses_peak_with_floor() {
        let config = PlannerConfig {
            decode_tps_capacity_prior: 5.0,
            capacity_window_cycles: 1,
            ..PlannerConfig::default()
        };
        let mut planner = CapacityPlanner::new(config);
        planner.update(&PlannerSnapshot {
            dt: 1.0,
            prefill: None,
            decode: Some(RoleSnapshot::new(1, vec![10.0], 0.0, 0.0)),
        });
        assert_eq!(
            planner.compute().get("decode_capacity_tps").copied(),
            Some(10.0)
        );
        planner.update(&PlannerSnapshot {
            dt: 1.0,
            prefill: None,
            decode: Some(RoleSnapshot::new(1, vec![1.0], 0.0, 0.0)),
        });
        let capacity = planner.compute()["decode_capacity_tps"];
        assert!(capacity > 5.0 && capacity < 10.0);
    }

    #[test]
    fn zero_tps_is_recorded_but_not_calibration() {
        let mut planner = CapacityPlanner::new(PlannerConfig::default());
        planner.update(&PlannerSnapshot {
            dt: 1.0,
            prefill: None,
            decode: Some(RoleSnapshot::new(1, vec![0.0], 0.0, 0.0)),
        });
        let output = planner.compute();
        assert_eq!(output.get("capacity_calibrated_decode"), Some(&0.0));
        assert_eq!(output.get("decode_capacity_tps"), Some(&0.0));
    }
}

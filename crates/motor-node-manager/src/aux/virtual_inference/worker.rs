// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! vLLM virtual-inference worker state machine
//! (`virtual_inference/worker.py`).
//!
//! Abnormal state degrades runtime only; it never kills the engine. The
//! frozen decisions are: warmup uses a 180 s timeout and one failure marks the
//! endpoint abnormal; periodic probing skips the failure count whenever AI
//! Cube usage is unavailable or requests are already waiting for capacity;
//! the probe interval stretches to 20 s while AI Cube usage is at least 80 %.

use super::spec::{SpecError, VirtualInferenceSpec};

/// Warmup uses a fixed 180 s timeout.
pub const VIRTUAL_WARMUP_TIMEOUT_SEC: f64 = 180.0;
/// AI Cube sampling window.
pub const AI_CUBE_SAMPLE_WINDOW_SEC: f64 = 5.0;
/// AI Cube peak that stretches the probe interval.
pub const AI_CUBE_HIGH_LOAD_THRESHOLD: i64 = 80;
/// Default periodic probe interval.
pub const VIRTUAL_LOOP_INTERVAL_SEC: u64 = 5;
/// Probe interval while AI Cube usage is at the high-load threshold.
pub const VIRTUAL_HIGH_LOAD_INTERVAL_SEC: u64 = 20;
/// Maximum AI Cube readings per sampling window.
pub const AI_CUBE_MAX_CHECK_COUNT: usize = 4;

/// Outcome of [`VirtualInferenceState::start`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartOutcome {
    /// Threads should be started.
    Started,
    /// The spec disabled virtual inference.
    Disabled,
    /// The worker already started (or already failed to start).
    AlreadyStarted,
    /// The worker was stopped and cannot be restarted.
    Stopped,
    /// The current HDK does not support AI Cube sampling.
    UnsupportedRuntime,
}

/// Outcome of the one-shot warmup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarmupOutcome {
    /// The warmup request succeeded (or was already done).
    Completed,
    /// The warmup request failed; the endpoint is abnormal.
    FailedAbnormal,
}

/// One AI Cube sampling result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiCubeSample {
    /// Peak usage in percent.
    pub max_usage: i64,
    /// Whether any reading succeeded inside the window.
    pub available: bool,
}

impl AiCubeSample {
    /// Sample with no successful reading.
    pub const UNAVAILABLE: Self = Self {
        max_usage: 0,
        available: false,
    };
}

/// Why the failure count was skipped for one cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// AI Cube usage is unavailable, so a failed probe proves nothing.
    AiCubeUnavailable,
    /// The capacity-waiting metric is unavailable.
    CapacityUnavailable,
    /// Requests are already waiting for capacity.
    CapacityWaiting,
}

/// Decisions produced by one periodic probe cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CycleDecision {
    /// New probe interval when it changed.
    pub interval_changed: Option<u64>,
    /// New consecutive failure count when it was incremented.
    pub failure_incremented: Option<u32>,
    /// The endpoint was marked abnormal on this cycle.
    pub marked_abnormal: bool,
    /// A non-zero failure count was reset to zero.
    pub reset_failures: bool,
    /// Failure counting was skipped for this reason.
    pub skipped: Option<SkipReason>,
}

/// Virtual-inference worker state.
#[derive(Debug, Clone, PartialEq)]
pub struct VirtualInferenceState {
    spec: VirtualInferenceSpec,
    is_abnormal: bool,
    failure_count: u32,
    started: bool,
    stopped: bool,
    runtime_supported: Option<bool>,
    warmup_done: bool,
    sim_sleep_secs: u64,
}

impl VirtualInferenceState {
    /// Create the state for one target.
    ///
    /// # Errors
    /// [`SpecError`] when the timeout is not positive or the engine is not vLLM.
    pub fn new(spec: VirtualInferenceSpec) -> Result<Self, SpecError> {
        spec.validate()?;
        spec.validate_engine()?;
        Ok(Self {
            spec,
            is_abnormal: false,
            failure_count: 0,
            started: false,
            stopped: false,
            runtime_supported: None,
            warmup_done: false,
            sim_sleep_secs: VIRTUAL_LOOP_INTERVAL_SEC,
        })
    }

    /// The target spec.
    #[must_use]
    pub fn spec(&self) -> &VirtualInferenceSpec {
        &self.spec
    }

    /// Whether the endpoint is marked abnormal.
    #[must_use]
    pub fn is_abnormal(&self) -> bool {
        self.is_abnormal
    }

    /// Consecutive failure count.
    #[must_use]
    pub fn failure_count(&self) -> u32 {
        self.failure_count
    }

    /// Current periodic probe interval in seconds.
    #[must_use]
    pub fn sim_sleep_secs(&self) -> u64 {
        self.sim_sleep_secs
    }

    /// Mark the endpoint abnormal.
    pub fn set_abnormal_status(&mut self) {
        self.is_abnormal = true;
    }

    /// Clear the abnormal flag.
    pub fn reset_abnormal_status(&mut self) {
        self.is_abnormal = false;
    }

    /// Idempotently start the worker; one-shot (a stop or a failed start
    /// cannot be retried on this instance).
    pub fn start(&mut self, runtime_supported: bool) -> StartOutcome {
        if self.stopped {
            return StartOutcome::Stopped;
        }
        if self.started {
            return StartOutcome::AlreadyStarted;
        }
        self.started = true;
        self.runtime_supported = Some(runtime_supported);
        if !self.spec.enabled {
            return StartOutcome::Disabled;
        }
        if !runtime_supported {
            return StartOutcome::UnsupportedRuntime;
        }
        StartOutcome::Started
    }

    /// Stop the worker; idempotent and one-shot.
    pub fn stop(&mut self) {
        self.stopped = true;
    }

    /// Run the one-shot warmup.
    pub fn warmup(&mut self, request_ok: bool) -> WarmupOutcome {
        if self.warmup_done {
            return WarmupOutcome::Completed;
        }
        self.warmup_done = true;
        if request_ok {
            return WarmupOutcome::Completed;
        }
        self.set_abnormal_status();
        WarmupOutcome::FailedAbnormal
    }

    /// Whether the warmup already ran.
    #[must_use]
    pub fn warmup_done(&self) -> bool {
        self.warmup_done
    }

    /// Whether AI Cube sampling was reported as supported at start.
    #[must_use]
    pub fn runtime_supported(&self) -> Option<bool> {
        self.runtime_supported
    }

    /// Apply one periodic probe cycle.
    pub fn on_cycle(
        &mut self,
        sample: AiCubeSample,
        request_ok: bool,
        capacity_waiting: Option<f64>,
    ) -> CycleDecision {
        let mut decision = CycleDecision {
            interval_changed: None,
            failure_incremented: None,
            marked_abnormal: false,
            reset_failures: false,
            skipped: None,
        };

        if sample.available {
            if sample.max_usage >= AI_CUBE_HIGH_LOAD_THRESHOLD
                && self.sim_sleep_secs != VIRTUAL_HIGH_LOAD_INTERVAL_SEC
            {
                self.sim_sleep_secs = VIRTUAL_HIGH_LOAD_INTERVAL_SEC;
                decision.interval_changed = Some(VIRTUAL_HIGH_LOAD_INTERVAL_SEC);
            } else if sample.max_usage < self.spec.npu_usage_threshold
                && self.sim_sleep_secs != VIRTUAL_LOOP_INTERVAL_SEC
            {
                self.sim_sleep_secs = VIRTUAL_LOOP_INTERVAL_SEC;
                decision.interval_changed = Some(VIRTUAL_LOOP_INTERVAL_SEC);
            }
        }

        if sample.available && sample.max_usage < self.spec.npu_usage_threshold && !request_ok {
            match capacity_waiting {
                None => decision.skipped = Some(SkipReason::CapacityUnavailable),
                Some(waiting) if waiting > 0.0 => {
                    decision.skipped = Some(SkipReason::CapacityWaiting);
                }
                Some(_) => {
                    self.failure_count += 1;
                    decision.failure_incremented = Some(self.failure_count);
                    if self.failure_count >= self.spec.max_failure_count {
                        self.set_abnormal_status();
                        decision.marked_abnormal = true;
                    }
                }
            }
        } else if !request_ok && !sample.available {
            decision.skipped = Some(SkipReason::AiCubeUnavailable);
        } else if (request_ok
            || (sample.available && sample.max_usage >= self.spec.npu_usage_threshold))
            && self.failure_count > 0
        {
            self.failure_count = 0;
            decision.reset_failures = true;
        }
        decision
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aux::virtual_inference::spec::VirtualInferenceSpec;
    use motor_types::DispatchProfile;
    use motor_types::PDRole;

    fn make_state(max_failures: u32, threshold: i64) -> VirtualInferenceState {
        let spec = VirtualInferenceSpec {
            instance_id: 1,
            endpoint_id: 0,
            host: "127.0.0.1".to_string(),
            port: 8000,
            role: PDRole::Decode,
            engine_type: "vllm".to_string(),
            model_name: "model".to_string(),
            dispatch_profile: DispatchProfile::Trigger,
            tls_config: None,
            enabled: true,
            npu_usage_threshold: threshold,
            max_failure_count: max_failures,
            request_timeout_seconds: 5.0,
        };
        VirtualInferenceState::new(spec).expect("valid spec")
    }

    fn sample(usage: i64, available: bool) -> AiCubeSample {
        AiCubeSample {
            max_usage: usage,
            available,
        }
    }

    #[test]
    fn start_is_one_shot_and_respects_enabled_and_runtime() {
        let mut state = make_state(3, 50);
        assert_eq!(state.start(true), StartOutcome::Started);
        assert_eq!(state.start(true), StartOutcome::AlreadyStarted);
        state.stop();
        assert_eq!(state.start(true), StartOutcome::Stopped);

        let mut disabled = state_with(|spec| spec.enabled = false);
        assert_eq!(disabled.start(true), StartOutcome::Disabled);
        assert_eq!(disabled.start(true), StartOutcome::AlreadyStarted);

        let mut unsupported = make_state(3, 50);
        assert_eq!(unsupported.start(false), StartOutcome::UnsupportedRuntime);
        assert_eq!(unsupported.runtime_supported(), Some(false));
    }

    fn state_with(configure: impl FnOnce(&mut VirtualInferenceSpec)) -> VirtualInferenceState {
        let mut spec = VirtualInferenceSpec {
            instance_id: 1,
            endpoint_id: 0,
            host: "127.0.0.1".to_string(),
            port: 8000,
            role: PDRole::Decode,
            engine_type: "vllm".to_string(),
            model_name: "model".to_string(),
            dispatch_profile: DispatchProfile::Trigger,
            tls_config: None,
            enabled: true,
            npu_usage_threshold: 50,
            max_failure_count: 3,
            request_timeout_seconds: 5.0,
        };
        configure(&mut spec);
        VirtualInferenceState::new(spec).expect("valid spec")
    }

    #[test]
    fn failed_warmup_marks_abnormal_once() {
        let mut state = make_state(3, 50);
        assert_eq!(state.warmup(false), WarmupOutcome::FailedAbnormal);
        assert!(state.is_abnormal());
        assert!(state.warmup_done());
        assert_eq!(state.warmup(true), WarmupOutcome::Completed);
        assert!(state.is_abnormal());
    }

    #[test]
    fn high_load_stretches_interval_and_low_usage_restores_it() {
        let mut state = make_state(3, 50);
        let decision = state.on_cycle(sample(80, true), true, None);
        assert_eq!(decision.interval_changed, Some(20));
        assert_eq!(state.sim_sleep_secs(), 20);
        let decision = state.on_cycle(sample(10, true), true, None);
        assert_eq!(decision.interval_changed, Some(5));
        assert_eq!(state.sim_sleep_secs(), 5);
        // High load also counts as success, even when the probe failed.
        let decision = state.on_cycle(sample(80, true), false, None);
        assert_eq!(decision.interval_changed, Some(20));
        assert!(decision.failure_incremented.is_none());
        assert!(!decision.marked_abnormal);
    }

    #[test]
    fn failed_probe_below_threshold_counts_until_abnormal() {
        let mut state = make_state(2, 50);
        let decision = state.on_cycle(sample(10, true), false, Some(0.0));
        assert_eq!(decision.failure_incremented, Some(1));
        assert!(!decision.marked_abnormal);
        let decision = state.on_cycle(sample(10, true), false, Some(0.0));
        assert_eq!(decision.failure_incremented, Some(2));
        assert!(decision.marked_abnormal);
        assert!(state.is_abnormal());
    }

    #[test]
    fn failure_count_is_skipped_when_usage_unavailable_or_capacity_waiting() {
        let mut state = make_state(3, 50);
        let decision = state.on_cycle(AiCubeSample::UNAVAILABLE, false, None);
        assert_eq!(decision.skipped, Some(SkipReason::AiCubeUnavailable));
        assert_eq!(state.failure_count(), 0);

        let decision = state.on_cycle(sample(10, true), false, None);
        assert_eq!(decision.skipped, Some(SkipReason::CapacityUnavailable));
        assert_eq!(state.failure_count(), 0);

        let decision = state.on_cycle(sample(10, true), false, Some(2.0));
        assert_eq!(decision.skipped, Some(SkipReason::CapacityWaiting));
        assert_eq!(state.failure_count(), 0);
    }

    #[test]
    fn success_or_high_usage_resets_a_previous_failure_count() {
        let mut state = make_state(3, 50);
        state.on_cycle(sample(10, true), false, Some(0.0));
        assert_eq!(state.failure_count(), 1);
        let decision = state.on_cycle(sample(10, true), true, None);
        assert!(decision.reset_failures);
        assert_eq!(state.failure_count(), 0);

        state.on_cycle(sample(10, true), false, Some(0.0));
        assert_eq!(state.failure_count(), 1);
        let decision = state.on_cycle(sample(90, true), false, None);
        assert!(decision.reset_failures);
        assert_eq!(state.failure_count(), 0);
    }
}

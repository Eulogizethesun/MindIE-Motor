// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Engine fault-tolerance manager
//! (`motor/node_manager/core/engine_ft_manager.py`).
//!
//! Engine HTTP polling and Controller reporting sit behind [`EngineFtProbe`]
//! and [`FaultSink`]. The state machine owns the frozen semantics: sustained
//! HTTP 404 classifies an engine as FT-API unsupported until a re-probe,
//! "currently scaling" 503s are tolerated for a grace window, poll failures
//! become a DEAD report only after the configured threshold, reports are
//! deduplicated by status signature and Controller rejections cool down
//! without marking the status delivered.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use motor_config::node_manager::NodeManagerConfig;
use motor_types::Endpoint;
use serde_json::{json, Map, Value};

use crate::daemon::EngineFtPort;

/// Engine FT status path on the engine business port.
pub const FT_STATUS_PATH: &str = "/v1/fault_tolerance/status";
/// Engine FT apply path on the engine business port.
pub const FT_APPLY_PATH: &str = "/v1/fault_tolerance/apply";
/// Default engine FT request timeout (`ENGINE_FT_TIMEOUT`).
pub const ENGINE_FT_TIMEOUT_SEC: f64 = 5.0;
/// Maximum accepted guard lease while a scale-down transaction is active.
pub const MAX_GUARD_LEASE_SEC: f64 = 300.0;
/// Cooldown before retrying a Controller-rejected unchanged status.
pub const REPORT_REJECT_BACKOFF_SEC: f64 = 60.0;
/// Grace window for vLLM "currently scaling" 503 answers.
pub const SCALING_BUSY_GRACE_SEC: f64 = 30.0;
/// Marker in the vLLM ScalingMiddleware 503 body.
pub const SCALING_BUSY_MARKER: &str = "currently scaling";

/// Engine health status reported by `GET /v1/fault_tolerance/status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineStatus {
    /// Engine reports healthy.
    Healthy,
    /// Engine reports its process died.
    Dead,
    /// Engine reports an unhealthy state.
    Unhealthy,
    /// A name this NodeManager does not know.
    Unknown(String),
}

impl EngineStatus {
    /// Parse the wire status name.
    #[must_use]
    pub fn parse(name: &str) -> Self {
        match name {
            "healthy" => Self::Healthy,
            "dead" => Self::Dead,
            "unhealthy" => Self::Unhealthy,
            other => Self::Unknown(other.to_string()),
        }
    }

    /// Controller `engine_status` integer (`None` for unknown names).
    #[must_use]
    pub const fn controller_code(&self) -> Option<i64> {
        match self {
            Self::Healthy => Some(0),
            Self::Dead => Some(1),
            Self::Unhealthy => Some(2),
            Self::Unknown(_) => None,
        }
    }

    /// Wire status name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Healthy => "healthy",
            Self::Dead => "dead",
            Self::Unhealthy => "unhealthy",
            Self::Unknown(name) => name,
        }
    }
}

/// Fields that define a meaningful FT status transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusSignature {
    /// Raw status name.
    pub status: String,
    /// Engine fault text.
    pub fault_info: Option<String>,
    /// FT state machine name.
    pub ft_state: Option<String>,
    /// Last processed FT request id.
    pub last_ft_request_id: Option<String>,
    /// Last FT error.
    pub ft_error: Option<String>,
    /// Attention mask carried by the engine response.
    pub mask: Option<Vec<i64>>,
}

/// One `engines[]` entry of the FT status response.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineFtEntry {
    /// DP rank this entry belongs to.
    pub id: i64,
    /// Parsed status name.
    pub status: EngineStatus,
    /// Original entry object, passed through in `additional_info`.
    pub raw: Value,
}

impl EngineFtEntry {
    /// Parse one entry from the response object.
    ///
    /// # Errors
    /// Returns a description when the required `id` or `status` fields are
    /// missing or have the wrong type.
    pub fn from_value(value: &Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .ok_or_else(|| format!("engine entry is not an object: {value}"))?;
        let id = object
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| format!("engine entry has no integer id: {value}"))?;
        let status = object
            .get("status")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("engine entry of endpoint {id} has no valid status"))?;
        Ok(Self {
            id,
            status: EngineStatus::parse(status),
            raw: value.clone(),
        })
    }

    /// Select this endpoint's entry from a full FT status response.
    ///
    /// # Errors
    /// Returns a description when `engines` is absent/empty or has no entry
    /// for `endpoint_id`.
    pub fn from_status_response(value: &Value, endpoint_id: i64) -> Result<Self, String> {
        let engines = value
            .get("engines")
            .and_then(Value::as_array)
            .filter(|entries| !entries.is_empty())
            .ok_or_else(|| format!("engine {endpoint_id} FT status contains no engines"))?;
        for entry in engines {
            if entry.get("id").and_then(Value::as_i64) == Some(endpoint_id) {
                return Self::from_value(entry);
            }
        }
        Err(format!(
            "engine {endpoint_id} FT status has no matching rank"
        ))
    }

    /// Signature used for report deduplication.
    #[must_use]
    pub fn signature(&self) -> StatusSignature {
        let object = self.raw.as_object();
        let field = |name: &str| {
            object
                .and_then(|map| map.get(name))
                .and_then(Value::as_str)
                .map(ToString::to_string)
        };
        let mask = object
            .and_then(|map| map.get("mask"))
            .and_then(Value::as_array)
            .map(|values| values.iter().filter_map(Value::as_i64).collect());
        StatusSignature {
            status: self.status.as_str().to_string(),
            fault_info: field("fault_info"),
            ft_state: field("ft_state"),
            last_ft_request_id: field("last_ft_request_id"),
            ft_error: field("ft_error"),
            mask,
        }
    }
}

/// Probe failure classes that drive the polling state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FtProbeError {
    /// The engine image does not implement the optional FT status API (HTTP 404).
    Unsupported,
    /// Non-404 HTTP status; the body text is used for the scaling-busy marker.
    HttpStatus {
        /// HTTP status code.
        code: u16,
        /// Response text.
        message: String,
    },
    /// Connection/transport failure.
    Transport(String),
}

impl FtProbeError {
    /// Whether this is a vLLM Elastic EP scale commit in progress.
    #[must_use]
    pub fn is_scaling_busy(&self) -> bool {
        match self {
            Self::HttpStatus { code, message } => {
                *code == 503 && message.to_lowercase().contains(SCALING_BUSY_MARKER)
            }
            _ => false,
        }
    }

    /// Human readable text used in diagnostics.
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::Unsupported => "engine FT status API unsupported (HTTP 404)".to_string(),
            Self::HttpStatus { code, message } => format!("HTTP {code}: {message}"),
            Self::Transport(message) => message.clone(),
        }
    }
}

/// Engine HTTP port.
pub trait EngineFtProbe {
    /// Query one endpoint's FT status entry.
    ///
    /// # Errors
    /// [`FtProbeError`] when the engine is unreachable or answers abnormally.
    fn query(
        &mut self,
        endpoint: &Endpoint,
        timeout: Duration,
    ) -> Result<EngineFtEntry, FtProbeError>;

    /// Submit one FT instruction; success is the engine's HTTP 202 acknowledgement.
    ///
    /// # Errors
    /// Returns a description when the engine rejects the instruction.
    fn apply(
        &mut self,
        endpoint: &Endpoint,
        instruction: &str,
        params: &Map<String, Value>,
        request_id: &str,
        timeout: Duration,
    ) -> Result<(), String>;
}

/// Controller fault-reporting port.
pub trait FaultSink {
    /// Report one software fault; `true` only when the Controller accepted it.
    fn report_software_fault(&mut self, payload: &Value) -> bool;
}

/// Guard callback port (the daemon owns the suicide freeze).
pub trait FtGuard: Send {
    /// Acquire or renew the local guard.
    ///
    /// # Errors
    /// Returns a description when another transaction owns the guard.
    fn guard(&mut self, request_id: &str, lease_seconds: f64) -> Result<(), String>;
}

/// Finalize callback port (the daemon owns retirement commit).
pub trait FtFinalize: Send {
    /// Commit or abort the transaction that owns the guard.
    ///
    /// # Errors
    /// Returns a description for a stale request id or unmanaged ranks.
    fn finalize(
        &mut self,
        request_id: &str,
        retired_endpoint_ids: &[i64],
        commit: bool,
        dp_master_rank: Option<i64>,
    ) -> Result<(), String>;
}

/// Fault-tolerance knobs resolved from `NodeManagerConfig`.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineFtConfig {
    /// Polling is enabled solely by the role's normalized FT capability.
    pub enabled: bool,
    /// Interval between poll rounds.
    pub poll_interval_sec: f64,
    /// Per-engine request timeout.
    pub poll_timeout_sec: f64,
    /// Consecutive poll failures before an unreachable engine is reported DEAD.
    pub max_poll_failures: u32,
    /// Consecutive HTTP 404 answers before the FT API is classified unsupported.
    pub max_consecutive_404: u32,
    /// Re-probe interval for an FT-API-unsupported engine.
    pub unsupported_reprobe_interval_sec: f64,
    /// Whether the Controller asked this NodeManager to recover via Elastic EP.
    pub enable_dp_scale_up: bool,
    /// Pod IP used in fault reports.
    pub pod_ip: String,
    /// NodeManager port used in fault reports.
    pub node_manager_port: i64,
}

impl EngineFtConfig {
    /// Resolve the polling configuration from a NodeManager config snapshot.
    #[must_use]
    pub fn from_node_manager_config(config: &NodeManagerConfig) -> Self {
        let ft = &config.fault_tolerance_config;
        Self {
            enabled: config.basic_config.ft_capability.enabled,
            poll_interval_sec: ft.poll_interval_sec,
            poll_timeout_sec: ft.poll_timeout_sec,
            max_poll_failures: u32::try_from(ft.max_poll_failures).unwrap_or(u32::MAX),
            max_consecutive_404: u32::try_from(ft.max_consecutive_404).unwrap_or(u32::MAX),
            unsupported_reprobe_interval_sec: ft.unsupported_reprobe_interval_sec,
            enable_dp_scale_up: ft.enable_dp_scale_up,
            pod_ip: config.api_config.pod_ip.clone().unwrap_or_default(),
            node_manager_port: config.api_config.node_manager_port,
        }
    }

    fn poll_timeout(&self) -> Duration {
        Duration::from_secs_f64(self.poll_timeout_sec.max(0.0))
    }

    fn reprobe_interval(&self) -> Duration {
        Duration::from_secs_f64(self.unsupported_reprobe_interval_sec.max(0.0))
    }
}

/// Ports the applied scale-down instruction is resolved against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplyPorts {
    /// Base DP store port (`parallel_config.dp_master_port`).
    pub dp_store_port: i64,
    /// Coordination store port, forwarded only when enabled.
    pub coord_store_port: Option<i64>,
}

/// Outcome of one `poll_endpoint` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollOutcome {
    /// The endpoint is retired.
    Retired,
    /// The FT API was classified unsupported and the re-probe timer has not elapsed.
    UnsupportedSkipped,
    /// A sustained 404 was counted but the endpoint is still considered supported.
    UnsupportedCounted(u32),
    /// The endpoint became FT-API unsupported.
    UnsupportedClassified,
    /// A "currently scaling" 503 was suppressed inside the grace window.
    ScalingBusy,
    /// The poll failed and the failure count stayed below the threshold.
    FailureCounted(u32),
    /// The engine was reported DEAD after the poll-failure threshold.
    UnreachableReported,
    /// The engine answered; the status was processed.
    StatusProcessed(StatusOutcome),
    /// The engine answered with a malformed payload.
    Malformed(String),
}

/// Outcome of processing one engine status entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusOutcome {
    /// The engine is healthy (deduplicated).
    Healthy,
    /// The same signature was already delivered.
    Duplicate,
    /// An unchanged rejected status is cooling down.
    RejectionBackoff,
    /// A status name Motor does not know.
    UnknownStatus,
    /// A new fault was delivered to the Controller.
    Reported,
    /// The Controller rejected the report; the status is not deduplicated.
    ReportRejected,
}

/// Result of one `update_config` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateAction {
    /// Polling stayed disabled.
    Unchanged,
    /// Polling was enabled.
    Started,
    /// Polling was disabled.
    Stopped,
    /// Polling targets changed and polling restarts.
    Restarted,
}

/// Engine FT manager state owner.
#[derive(Debug)]
pub struct EngineFtManager {
    config: EngineFtConfig,
    endpoints: Vec<Endpoint>,
    retired: BTreeSet<i64>,
    unsupported: BTreeSet<i64>,
    consecutive_404: BTreeMap<i64, u32>,
    unsupported_since: BTreeMap<i64, Instant>,
    known: BTreeMap<i64, StatusSignature>,
    failures: BTreeMap<i64, u32>,
    scaling_since: BTreeMap<i64, Instant>,
    rejected: BTreeMap<i64, (StatusSignature, Instant)>,
    instance_id: Option<i64>,
    active_dp_master_rank: i64,
}

impl EngineFtManager {
    /// Create a manager from a resolved configuration.
    #[must_use]
    pub fn new(config: EngineFtConfig) -> Self {
        Self {
            config,
            endpoints: Vec::new(),
            retired: BTreeSet::new(),
            unsupported: BTreeSet::new(),
            consecutive_404: BTreeMap::new(),
            unsupported_since: BTreeMap::new(),
            known: BTreeMap::new(),
            failures: BTreeMap::new(),
            scaling_since: BTreeMap::new(),
            rejected: BTreeMap::new(),
            instance_id: None,
            active_dp_master_rank: 0,
        }
    }

    /// Whether polling is enabled.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    /// Current poll interval.
    #[must_use]
    pub fn poll_interval_sec(&self) -> f64 {
        self.config.poll_interval_sec
    }

    /// Poll timeout used for engine requests.
    #[must_use]
    pub fn poll_timeout(&self) -> Duration {
        self.config.poll_timeout()
    }

    /// The current active DP master rank (virtual-inference target).
    #[must_use]
    pub fn active_dp_master_rank(&self) -> i64 {
        self.active_dp_master_rank
    }

    /// Register the endpoints to poll and the instance identity.
    pub fn start(&mut self, endpoints: &[Endpoint], instance_id: Option<i64>) {
        self.endpoints = endpoints.to_vec();
        if instance_id.is_some() {
            self.instance_id = instance_id;
        }
    }

    /// Stopping only clears runtime affordances (no threads in this port).
    pub fn stop(&mut self) {
        self.known.clear();
        self.failures.clear();
        self.scaling_since.clear();
    }

    /// Apply a new config and endpoint set.
    pub fn update_config(
        &mut self,
        config: EngineFtConfig,
        endpoints: &[Endpoint],
    ) -> UpdateAction {
        let old_enabled = self.config.enabled;
        let old_endpoint_ids: BTreeSet<i64> =
            self.endpoints.iter().map(|endpoint| endpoint.id).collect();
        self.config = config;
        self.endpoints = endpoints.to_vec();
        self.clear_unsupported_endpoints();
        let new_endpoint_ids: BTreeSet<i64> =
            self.endpoints.iter().map(|endpoint| endpoint.id).collect();
        if self.config.enabled != old_enabled {
            if self.config.enabled {
                return UpdateAction::Started;
            }
            return UpdateAction::Stopped;
        }
        if self.config.enabled && old_endpoint_ids != new_endpoint_ids {
            return UpdateAction::Restarted;
        }
        UpdateAction::Unchanged
    }

    /// Endpoints currently polled.
    #[must_use]
    pub fn endpoints(&self) -> &[Endpoint] {
        &self.endpoints
    }

    /// Stop polling ranks committed as retired by a scale-down transaction.
    pub fn retire_endpoints(&mut self, endpoint_ids: &[i64]) {
        for endpoint_id in endpoint_ids {
            self.retired.insert(*endpoint_id);
            self.known.remove(endpoint_id);
            self.failures.remove(endpoint_id);
            self.scaling_since.remove(endpoint_id);
        }
    }

    /// Validate ranks before the daemon commits retirement to any subsystem.
    ///
    /// # Errors
    /// Returns a description when a rank is not managed by this NodeManager.
    pub fn validate_retire_endpoints(&self, endpoint_ids: &[i64]) -> Result<(), String> {
        let mut managed: BTreeSet<i64> =
            self.endpoints.iter().map(|endpoint| endpoint.id).collect();
        managed.extend(self.retired.iter().copied());
        let missing: Vec<i64> = endpoint_ids
            .iter()
            .copied()
            .filter(|endpoint_id| !managed.contains(endpoint_id))
            .collect();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "cannot retire unmanaged FT endpoint ids: {}",
                format_ranks(&missing)
            ))
        }
    }

    /// Clear retirement state when a new engine topology is pulled.
    pub fn reset_retired_endpoints(&mut self) {
        self.retired.clear();
    }

    /// Clear FT-API-unsupported classifications and their probe state.
    pub fn clear_unsupported_endpoints(&mut self) {
        self.unsupported.clear();
        self.consecutive_404.clear();
        self.unsupported_since.clear();
    }

    /// Suspend polling state across an engine relaunch.
    pub fn pause(&mut self) {
        // The polling loop is an execution concern; in-memory state is kept so
        // the loop can resume where it stopped.
    }

    /// Reset per-endpoint poll state after the engines were relaunched.
    pub fn resume(&mut self) {
        self.known.clear();
        self.failures.clear();
        self.scaling_since.clear();
        self.rejected.clear();
        self.clear_unsupported_endpoints();
    }

    /// Select managed, non-retired ranks.
    ///
    /// # Errors
    /// Returns a description for an empty list, duplicate ranks or unmanaged ids.
    pub fn select_endpoints(&self, endpoint_ids: &[i64]) -> Result<Vec<Endpoint>, String> {
        if endpoint_ids.is_empty() {
            return Err("endpoint_ids must be a non-empty list of unique DP ranks".to_string());
        }
        let unique: BTreeSet<i64> = endpoint_ids.iter().copied().collect();
        if unique.len() != endpoint_ids.len() {
            return Err("endpoint_ids must be a non-empty list of unique DP ranks".to_string());
        }
        let managed: BTreeMap<i64, Endpoint> = self
            .endpoints
            .iter()
            .filter(|endpoint| !self.retired.contains(&endpoint.id))
            .map(|endpoint| (endpoint.id, endpoint.clone()))
            .collect();
        let missing: Vec<i64> = endpoint_ids
            .iter()
            .copied()
            .filter(|endpoint_id| !managed.contains_key(endpoint_id))
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "endpoint_ids are not managed by this NodeManager: {}",
                format_ranks(&missing)
            ));
        }
        Ok(endpoint_ids
            .iter()
            .filter_map(|endpoint_id| managed.get(endpoint_id).cloned())
            .collect())
    }

    /// Refresh selected ranks and return the unified FT snapshot.
    ///
    /// Transport failures are reported as `unknown`; only an engine response
    /// declaring `dead` is authoritative evidence for irreversible removal.
    pub fn query<P: EngineFtProbe, S: FaultSink>(
        &mut self,
        endpoint_ids: &[i64],
        probe: &mut P,
        sink: &mut S,
        now: Instant,
    ) -> Result<BTreeMap<i64, Value>, String> {
        let endpoints = self.select_endpoints(endpoint_ids)?;
        let timeout = self.config.poll_timeout();
        let mut snapshot = BTreeMap::new();
        for endpoint in endpoints {
            match probe.query(&endpoint, timeout) {
                Ok(entry) => {
                    self.process_engine_status(endpoint.id, &entry, sink, now);
                    snapshot.insert(endpoint.id, entry.raw);
                }
                Err(error) => {
                    snapshot.insert(
                        endpoint.id,
                        json!({
                            "id": endpoint.id,
                            "status": "unknown",
                            "fault_info": error.text(),
                            "source": "poll_error",
                        }),
                    );
                }
            }
        }
        Ok(snapshot)
    }

    /// Submit one FT instruction after NodeManager resolves the DP store port.
    ///
    /// # Errors
    /// Returns a description for an unsupported instruction, invalid ranks,
    /// invalid `dp_master_rank` or an engine apply failure.
    pub fn apply<P: EngineFtProbe>(
        &mut self,
        endpoint_ids: &[i64],
        instruction: &str,
        params: &Map<String, Value>,
        request_id: &str,
        ports: ApplyPorts,
        probe: &mut P,
    ) -> Result<(), String> {
        if instruction != "retry" && instruction != "scale_down" {
            return Err(format!("unsupported engine FT instruction: {instruction}"));
        }
        let endpoints = self.select_endpoints(endpoint_ids)?;
        let mut engine_params = params.clone();
        if instruction == "scale_down" {
            let dp_master_rank = match engine_params.remove("dp_master_rank") {
                None => 0,
                Some(value) => value
                    .as_i64()
                    .filter(|rank| *rank >= 0)
                    .ok_or_else(|| "dp_master_rank must be a non-negative integer".to_string())?,
            };
            let resolved = ports.dp_store_port + dp_master_rank;
            if resolved > 65535 {
                return Err(format!(
                    "resolved dp_store_port exceeds 65535: base={}, dp_master_rank={dp_master_rank}",
                    ports.dp_store_port
                ));
            }
            engine_params.insert("dp_store_port".to_string(), json!(resolved));
            if let Some(port) = ports.coord_store_port {
                engine_params
                    .entry("coord_store_port".to_string())
                    .or_insert_with(|| json!(port));
            }
        }
        let timeout = self.config.poll_timeout();
        for endpoint in endpoints {
            probe.apply(&endpoint, instruction, &engine_params, request_id, timeout)?;
        }
        Ok(())
    }

    /// Acquire or renew the local suicide guard for one transaction.
    ///
    /// # Errors
    /// Returns a description for an invalid request id/lease or a guard conflict.
    pub fn guard<G: FtGuard>(
        &mut self,
        request_id: &str,
        freeze_seconds: f64,
        guard: &mut G,
    ) -> Result<(), String> {
        if request_id.is_empty() {
            return Err("guard request_id must be a non-empty string".to_string());
        }
        if !freeze_seconds.is_finite()
            || freeze_seconds <= 0.0
            || freeze_seconds > MAX_GUARD_LEASE_SEC
        {
            return Err("guard lease_sec must be in range (0, 300]".to_string());
        }
        guard.guard(request_id, freeze_seconds)
    }

    /// Commit or abort the transaction that owns the guard.
    ///
    /// # Errors
    /// Returns a description for an invalid request id or finalize failures.
    pub fn finalize<F: FtFinalize>(
        &mut self,
        request_id: &str,
        retired_endpoint_ids: &[i64],
        commit: bool,
        dp_master_rank: Option<i64>,
        finalize: &mut F,
    ) -> Result<(), String> {
        if request_id.is_empty() {
            return Err("finalize request_id must be a non-empty string".to_string());
        }
        finalize.finalize(request_id, retired_endpoint_ids, commit, dp_master_rank)
    }

    /// Poll every managed, non-retired, non-headless endpoint once.
    pub fn poll_round<P: EngineFtProbe, S: FaultSink>(
        &mut self,
        probe: &mut P,
        sink: &mut S,
        now: Instant,
    ) -> Vec<(i64, PollOutcome)> {
        let endpoints: Vec<Endpoint> = self
            .endpoints
            .iter()
            .filter(|endpoint| !self.retired.contains(&endpoint.id) && !endpoint.headless)
            .cloned()
            .collect();
        endpoints
            .into_iter()
            .map(|endpoint| {
                let outcome = self.poll_endpoint(&endpoint, probe, sink, now);
                (endpoint.id, outcome)
            })
            .collect()
    }

    /// Poll one engine and report it DEAD after the configured threshold.
    pub fn poll_endpoint<P: EngineFtProbe, S: FaultSink>(
        &mut self,
        endpoint: &Endpoint,
        probe: &mut P,
        sink: &mut S,
        now: Instant,
    ) -> PollOutcome {
        let endpoint_id = endpoint.id;
        if self.retired.contains(&endpoint_id) {
            return PollOutcome::Retired;
        }
        if self.unsupported.contains(&endpoint_id) {
            let last_probe = self
                .unsupported_since
                .get(&endpoint_id)
                .copied()
                .unwrap_or(now);
            if now.saturating_duration_since(last_probe) < self.config.reprobe_interval() {
                return PollOutcome::UnsupportedSkipped;
            }
        }
        let timeout = self.config.poll_timeout();
        match probe.query(endpoint, timeout) {
            Ok(entry) => {
                self.consecutive_404.remove(&endpoint_id);
                self.unsupported.remove(&endpoint_id);
                self.unsupported_since.remove(&endpoint_id);
                self.failures.insert(endpoint_id, 0);
                self.scaling_since.remove(&endpoint_id);
                let outcome = self.process_engine_status(endpoint_id, &entry, sink, now);
                PollOutcome::StatusProcessed(outcome)
            }
            Err(FtProbeError::Unsupported) => {
                let count = self.consecutive_404.get(&endpoint_id).copied().unwrap_or(0) + 1;
                self.consecutive_404.insert(endpoint_id, count);
                if self.unsupported.contains(&endpoint_id) {
                    self.unsupported_since.insert(endpoint_id, now);
                    PollOutcome::UnsupportedSkipped
                } else if count >= self.config.max_consecutive_404 {
                    self.unsupported.insert(endpoint_id);
                    self.unsupported_since.insert(endpoint_id, now);
                    self.failures.remove(&endpoint_id);
                    PollOutcome::UnsupportedClassified
                } else {
                    PollOutcome::UnsupportedCounted(count)
                }
            }
            Err(error) => {
                if self.config.enable_dp_scale_up && error.is_scaling_busy() {
                    let since = *self.scaling_since.entry(endpoint_id).or_insert(now);
                    let grace = Duration::from_secs_f64(SCALING_BUSY_GRACE_SEC);
                    if now.saturating_duration_since(since) < grace {
                        return PollOutcome::ScalingBusy;
                    }
                }
                self.record_poll_failure(endpoint, sink, now)
            }
        }
    }

    fn record_poll_failure<S: FaultSink>(
        &mut self,
        endpoint: &Endpoint,
        sink: &mut S,
        now: Instant,
    ) -> PollOutcome {
        let failures = self.failures.get(&endpoint.id).copied().unwrap_or(0) + 1;
        self.failures.insert(endpoint.id, failures);
        if failures >= self.config.max_poll_failures {
            return self.report_unreachable_dead(endpoint, failures, sink, now);
        }
        PollOutcome::FailureCounted(failures)
    }

    fn report_unreachable_dead<S: FaultSink>(
        &mut self,
        endpoint: &Endpoint,
        failures: u32,
        sink: &mut S,
        now: Instant,
    ) -> PollOutcome {
        if self.retired.contains(&endpoint.id) {
            return PollOutcome::Retired;
        }
        let signature = dead_signature();
        if self.known.get(&endpoint.id) == Some(&signature) {
            return PollOutcome::StatusProcessed(StatusOutcome::Duplicate);
        }
        if self.rejection_backoff_active(endpoint.id, &signature, now) {
            return PollOutcome::StatusProcessed(StatusOutcome::RejectionBackoff);
        }
        let payload = json!({
            "exception_type": "EngineDeadError",
            "exception_message": format!("Engine unreachable after {failures} consecutive polls"),
            "engine_id": endpoint.id,
            "engine_status": 1,
        });
        if self.send_fault(sink, payload) {
            self.known.insert(endpoint.id, signature);
            self.rejected.remove(&endpoint.id);
            PollOutcome::UnreachableReported
        } else {
            self.record_rejection(endpoint.id, signature, now);
            PollOutcome::StatusProcessed(StatusOutcome::ReportRejected)
        }
    }

    /// Report one entry when it is non-healthy and new.
    pub fn process_engine_status<S: FaultSink>(
        &mut self,
        endpoint_id: i64,
        entry: &EngineFtEntry,
        sink: &mut S,
        now: Instant,
    ) -> StatusOutcome {
        if self.retired.contains(&endpoint_id) {
            return StatusOutcome::Duplicate;
        }
        if entry.id != endpoint_id {
            return StatusOutcome::UnknownStatus;
        }
        let signature = entry.signature();
        if entry.status == EngineStatus::Healthy {
            self.known.insert(endpoint_id, signature);
            self.rejected.remove(&endpoint_id);
            return StatusOutcome::Healthy;
        }
        if self.known.get(&endpoint_id) == Some(&signature) {
            return StatusOutcome::Duplicate;
        }
        if self.rejection_backoff_active(endpoint_id, &signature, now) {
            return StatusOutcome::RejectionBackoff;
        }
        let Some(engine_status) = entry.status.controller_code() else {
            return StatusOutcome::UnknownStatus;
        };
        let object = entry.raw.as_object();
        let text = |name: &str| {
            object
                .and_then(|map| map.get(name))
                .and_then(Value::as_str)
                .map(ToString::to_string)
        };
        let fault_info = text("fault_info").unwrap_or_default();
        let (exception_type, exception_message) = match &entry.status {
            EngineStatus::Unhealthy if !fault_info.is_empty() => (
                fault_info.clone(),
                format!("Engine unhealthy: {fault_info}"),
            ),
            EngineStatus::Dead => (
                "EngineDeadError".to_string(),
                "Engine process died".to_string(),
            ),
            _ => (
                "EngineUnhealthyError".to_string(),
                "Engine unhealthy".to_string(),
            ),
        };
        let payload = json!({
            "exception_type": exception_type,
            "exception_message": exception_message,
            "engine_id": endpoint_id,
            "engine_status": engine_status,
            "additional_info": {
                "engine_ft_status": entry.raw,
                "ft_state": text("ft_state"),
                "last_ft_request_id": text("last_ft_request_id"),
                "ft_error": text("ft_error"),
                "mask": object.and_then(|map| map.get("mask")).cloned().unwrap_or(Value::Null),
            },
        });
        if self.send_fault(sink, payload) {
            self.known.insert(endpoint_id, signature);
            self.rejected.remove(&endpoint_id);
            StatusOutcome::Reported
        } else {
            self.record_rejection(endpoint_id, signature, now);
            StatusOutcome::ReportRejected
        }
    }

    fn rejection_backoff_active(
        &self,
        endpoint_id: i64,
        signature: &StatusSignature,
        now: Instant,
    ) -> bool {
        self.rejected
            .get(&endpoint_id)
            .is_some_and(|(rejected, until)| rejected == signature && now < *until)
    }

    fn record_rejection(&mut self, endpoint_id: i64, signature: StatusSignature, now: Instant) {
        let until = now + Duration::from_secs_f64(REPORT_REJECT_BACKOFF_SEC);
        self.rejected.insert(endpoint_id, (signature, until));
    }

    fn send_fault<S: FaultSink>(&self, sink: &mut S, mut payload: Value) -> bool {
        let Some(instance_id) = self.instance_id else {
            return false;
        };
        let Some(object) = payload.as_object_mut() else {
            return false;
        };
        object.insert("pod_ip".to_string(), json!(self.config.pod_ip));
        object.insert(
            "node_manager_port".to_string(),
            json!(self.config.node_manager_port.to_string()),
        );
        object.insert("instance_id".to_string(), json!(instance_id));
        sink.report_software_fault(&payload)
    }
}

impl EngineFtPort for EngineFtManager {
    fn retire_endpoints(&mut self, endpoint_ids: &[i64]) {
        EngineFtManager::retire_endpoints(self, endpoint_ids);
    }

    fn promote_virtual_inference_target(&mut self, dp_master_rank: i64) {
        self.active_dp_master_rank = dp_master_rank;
    }
}

fn dead_signature() -> StatusSignature {
    StatusSignature {
        status: "dead".to_string(),
        fault_info: None,
        ft_state: None,
        last_ft_request_id: None,
        ft_error: None,
        mask: None,
    }
}

fn format_ranks(ranks: &[i64]) -> String {
    ranks
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(id: i64) -> Endpoint {
        Endpoint {
            id,
            ip: "127.0.0.1".to_string(),
            business_port: "8000".to_string(),
            bootstrap_port: None,
            kv_events_port: None,
            kv_replay_port: None,
            status: Default::default(),
            device_infos: Vec::new(),
            hb_timestamp: 0.0,
            workload: Default::default(),
            headless: false,
            engine_rank: None,
        }
    }

    fn config() -> EngineFtConfig {
        EngineFtConfig {
            enabled: true,
            poll_interval_sec: 1.0,
            poll_timeout_sec: 5.0,
            max_poll_failures: 3,
            max_consecutive_404: 2,
            unsupported_reprobe_interval_sec: 60.0,
            enable_dp_scale_up: false,
            pod_ip: "10.0.0.1".to_string(),
            node_manager_port: 1026,
        }
    }

    struct Probe {
        result: Result<EngineFtEntry, FtProbeError>,
        applied: Vec<(String, Map<String, Value>)>,
    }

    impl EngineFtProbe for Probe {
        fn query(
            &mut self,
            _endpoint: &Endpoint,
            _timeout: Duration,
        ) -> Result<EngineFtEntry, FtProbeError> {
            self.result.clone()
        }

        fn apply(
            &mut self,
            _endpoint: &Endpoint,
            instruction: &str,
            params: &Map<String, Value>,
            _request_id: &str,
            _timeout: Duration,
        ) -> Result<(), String> {
            self.applied.push((instruction.to_string(), params.clone()));
            Ok(())
        }
    }

    struct Sink {
        accepted: bool,
        payloads: Vec<Value>,
    }

    impl FaultSink for Sink {
        fn report_software_fault(&mut self, payload: &Value) -> bool {
            self.payloads.push(payload.clone());
            self.accepted
        }
    }

    fn healthy() -> EngineFtEntry {
        EngineFtEntry {
            id: 1,
            status: EngineStatus::Healthy,
            raw: json!({"id": 1, "status": "healthy"}),
        }
    }

    fn unhealthy() -> EngineFtEntry {
        EngineFtEntry {
            id: 1,
            status: EngineStatus::Unhealthy,
            raw: json!({
                "id": 1,
                "status": "unhealthy",
                "fault_info": "npu error",
                "ft_state": "recovering",
                "mask": [0, 1],
            }),
        }
    }

    #[test]
    fn status_signature_includes_ft_transition_fields() {
        let first = unhealthy();
        let mut second = unhealthy();
        second.raw["ft_state"] = json!("failed");
        assert_ne!(first.signature(), second.signature());
    }

    #[test]
    fn fault_report_maps_unhealthy_and_dead() {
        let mut manager = EngineFtManager::new(config());
        manager.start(&[endpoint(1)], Some(7));
        let mut sink = Sink {
            accepted: true,
            payloads: Vec::new(),
        };
        let now = Instant::now();
        assert_eq!(
            manager.process_engine_status(1, &unhealthy(), &mut sink, now),
            StatusOutcome::Reported
        );
        let payload = &sink.payloads[0];
        assert_eq!(payload["exception_type"], "npu error");
        assert_eq!(payload["exception_message"], "Engine unhealthy: npu error");
        assert_eq!(payload["engine_status"], 2);
        assert_eq!(payload["pod_ip"], "10.0.0.1");
        assert_eq!(payload["node_manager_port"], "1026");
        assert_eq!(payload["instance_id"], 7);
        assert_eq!(payload["additional_info"]["ft_state"], "recovering");
    }

    #[test]
    fn healthy_and_duplicate_statuses_are_not_reported() {
        let mut manager = EngineFtManager::new(config());
        manager.start(&[endpoint(1)], Some(7));
        let mut sink = Sink {
            accepted: true,
            payloads: Vec::new(),
        };
        let now = Instant::now();
        assert_eq!(
            manager.process_engine_status(1, &healthy(), &mut sink, now),
            StatusOutcome::Healthy
        );
        assert_eq!(
            manager.process_engine_status(1, &unhealthy(), &mut sink, now),
            StatusOutcome::Reported
        );
        assert_eq!(
            manager.process_engine_status(1, &unhealthy(), &mut sink, now),
            StatusOutcome::Duplicate
        );
        assert_eq!(sink.payloads.len(), 1);
    }

    #[test]
    fn rejected_report_is_retried_after_backoff_not_deduplicated() {
        let mut manager = EngineFtManager::new(config());
        manager.start(&[endpoint(1)], Some(7));
        let mut sink = Sink {
            accepted: false,
            payloads: Vec::new(),
        };
        let now = Instant::now();
        assert_eq!(
            manager.process_engine_status(1, &unhealthy(), &mut sink, now),
            StatusOutcome::ReportRejected
        );
        assert_eq!(
            manager.process_engine_status(1, &unhealthy(), &mut sink, now),
            StatusOutcome::RejectionBackoff
        );
        sink.accepted = true;
        let later = now + Duration::from_secs_f64(REPORT_REJECT_BACKOFF_SEC + 1.0);
        assert_eq!(
            manager.process_engine_status(1, &unhealthy(), &mut sink, later),
            StatusOutcome::Reported
        );
    }

    #[test]
    fn unreachable_engine_is_reported_dead_after_threshold() {
        let mut manager = EngineFtManager::new(config());
        manager.start(&[endpoint(1)], Some(7));
        let mut probe = Probe {
            result: Err(FtProbeError::Transport("connection refused".to_string())),
            applied: Vec::new(),
        };
        let mut sink = Sink {
            accepted: true,
            payloads: Vec::new(),
        };
        let now = Instant::now();
        assert_eq!(
            manager.poll_endpoint(&endpoint(1), &mut probe, &mut sink, now),
            PollOutcome::FailureCounted(1)
        );
        assert_eq!(
            manager.poll_endpoint(&endpoint(1), &mut probe, &mut sink, now),
            PollOutcome::FailureCounted(2)
        );
        assert_eq!(
            manager.poll_endpoint(&endpoint(1), &mut probe, &mut sink, now),
            PollOutcome::UnreachableReported
        );
        assert_eq!(sink.payloads[0]["exception_type"], "EngineDeadError");
        assert_eq!(
            sink.payloads[0]["additional_info"],
            Value::Null,
            "unreachable reports carry no additional_info"
        );
    }

    #[test]
    fn sustained_404_classifies_unsupported_and_reprobes_after_interval() {
        let mut manager = EngineFtManager::new(config());
        manager.start(&[endpoint(1)], Some(7));
        let mut probe = Probe {
            result: Err(FtProbeError::Unsupported),
            applied: Vec::new(),
        };
        let mut sink = Sink {
            accepted: true,
            payloads: Vec::new(),
        };
        let now = Instant::now();
        assert_eq!(
            manager.poll_endpoint(&endpoint(1), &mut probe, &mut sink, now),
            PollOutcome::UnsupportedCounted(1)
        );
        assert_eq!(
            manager.poll_endpoint(&endpoint(1), &mut probe, &mut sink, now),
            PollOutcome::UnsupportedClassified
        );
        assert_eq!(
            manager.poll_endpoint(&endpoint(1), &mut probe, &mut sink, now),
            PollOutcome::UnsupportedSkipped
        );
        let later = now + Duration::from_secs(61);
        assert_eq!(
            manager.poll_endpoint(&endpoint(1), &mut probe, &mut sink, later),
            PollOutcome::UnsupportedSkipped
        );
    }

    #[test]
    fn scaling_busy_503_is_suppressed_only_with_elastic_scale_up() {
        let mut cfg = config();
        cfg.enable_dp_scale_up = true;
        let mut manager = EngineFtManager::new(cfg);
        manager.start(&[endpoint(1)], Some(7));
        let mut probe = Probe {
            result: Err(FtProbeError::HttpStatus {
                code: 503,
                message: "engine is currently scaling".to_string(),
            }),
            applied: Vec::new(),
        };
        let mut sink = Sink {
            accepted: true,
            payloads: Vec::new(),
        };
        let now = Instant::now();
        assert_eq!(
            manager.poll_endpoint(&endpoint(1), &mut probe, &mut sink, now),
            PollOutcome::ScalingBusy
        );
        let later = now + Duration::from_secs_f64(SCALING_BUSY_GRACE_SEC + 1.0);
        assert_eq!(
            manager.poll_endpoint(&endpoint(1), &mut probe, &mut sink, later),
            PollOutcome::FailureCounted(1)
        );
    }

    #[test]
    fn apply_resolves_dp_store_port_and_rejects_overflow() {
        let mut manager = EngineFtManager::new(config());
        manager.start(&[endpoint(1)], Some(7));
        let mut probe = Probe {
            result: Ok(healthy()),
            applied: Vec::new(),
        };
        let params = json!({"dp_master_rank": 2, "dp_master_ip": "10.0.0.2"})
            .as_object()
            .cloned()
            .unwrap();
        manager
            .apply(
                &[1],
                "scale_down",
                &params,
                "req-1",
                ApplyPorts {
                    dp_store_port: 6000,
                    coord_store_port: Some(7000),
                },
                &mut probe,
            )
            .expect("apply");
        let (instruction, sent) = &probe.applied[0];
        assert_eq!(instruction, "scale_down");
        assert_eq!(sent["dp_store_port"], 6002);
        assert_eq!(sent["coord_store_port"], 7000);
        assert!(sent.get("dp_master_rank").is_none());

        let overflow = json!({"dp_master_rank": 1000})
            .as_object()
            .cloned()
            .unwrap();
        let error = manager
            .apply(
                &[1],
                "scale_down",
                &overflow,
                "req-2",
                ApplyPorts {
                    dp_store_port: 65000,
                    coord_store_port: None,
                },
                &mut probe,
            )
            .expect_err("overflow");
        assert!(error.contains("exceeds 65535"));
        let bad_rank = json!({"dp_master_rank": -1}).as_object().cloned().unwrap();
        assert!(manager
            .apply(
                &[1],
                "scale_down",
                &bad_rank,
                "req-3",
                ApplyPorts {
                    dp_store_port: 6000,
                    coord_store_port: None,
                },
                &mut probe
            )
            .is_err());
        assert!(manager
            .apply(
                &[1],
                "restart",
                &Map::new(),
                "req-4",
                ApplyPorts {
                    dp_store_port: 6000,
                    coord_store_port: None,
                },
                &mut probe
            )
            .is_err());
    }

    #[test]
    fn select_endpoints_rejects_duplicates_and_retired_ranks() {
        let mut manager = EngineFtManager::new(config());
        manager.start(&[endpoint(1), endpoint(2)], Some(7));
        assert!(manager.select_endpoints(&[]).is_err());
        assert!(manager.select_endpoints(&[1, 1]).is_err());
        assert!(manager.select_endpoints(&[9]).is_err());
        manager.retire_endpoints(&[2]);
        assert!(manager.select_endpoints(&[2]).is_err());
        assert!(manager.select_endpoints(&[1, 2]).is_err());
    }

    #[test]
    fn guard_and_finalize_validate_public_ranges() {
        struct Guard {
            calls: Vec<(String, f64)>,
        }
        impl FtGuard for Guard {
            fn guard(&mut self, request_id: &str, lease_seconds: f64) -> Result<(), String> {
                self.calls.push((request_id.to_string(), lease_seconds));
                Ok(())
            }
        }
        struct Finalize {
            calls: Vec<(String, Vec<i64>, bool, Option<i64>)>,
        }
        impl FtFinalize for Finalize {
            fn finalize(
                &mut self,
                request_id: &str,
                retired: &[i64],
                commit: bool,
                rank: Option<i64>,
            ) -> Result<(), String> {
                self.calls
                    .push((request_id.to_string(), retired.to_vec(), commit, rank));
                Ok(())
            }
        }
        let mut manager = EngineFtManager::new(config());
        let mut guard = Guard { calls: Vec::new() };
        manager.guard("req-1", 300.0, &mut guard).expect("guard");
        assert!(manager.guard("", 10.0, &mut guard).is_err());
        assert!(manager.guard("req-1", 0.0, &mut guard).is_err());
        assert!(manager.guard("req-1", 300.1, &mut guard).is_err());
        let mut finalize = Finalize { calls: Vec::new() };
        manager
            .finalize("req-1", &[2, 3], true, Some(1), &mut finalize)
            .expect("finalize");
        assert_eq!(
            finalize.calls[0],
            ("req-1".to_string(), vec![2, 3], true, Some(1))
        );
        assert!(manager
            .finalize("", &[], false, None, &mut finalize)
            .is_err());
    }
}

// ---------------------------------------------------------------------------
// Production ports (p7 batch 2)
// ---------------------------------------------------------------------------

/// Production engine FT probe over the engine HTTP API.
#[derive(Debug, Default, Clone, Copy)]
pub struct HttpEngineFtProbe;

fn probe_client(
    endpoint: &Endpoint,
    timeout: Duration,
) -> Result<motor_api_client::EngineFtClient, FtProbeError> {
    let port = endpoint.business_port.parse::<i64>().map_err(|_| {
        FtProbeError::Transport(format!(
            "invalid business_port {:?} for endpoint {}",
            endpoint.business_port, endpoint.id
        ))
    })?;
    let address = motor_rt::net::format_address(&endpoint.ip, port);
    let transport = motor_api_client::ApiTransport::for_address(&address, None, timeout)
        .map_err(|error| FtProbeError::Transport(error.to_string()))?;
    Ok(motor_api_client::EngineFtClient::new(
        transport,
        endpoint.id,
    ))
}

fn map_probe_error(error: motor_api_client::FtError) -> FtProbeError {
    match error {
        motor_api_client::FtError::Unsupported(_) => FtProbeError::Unsupported,
        motor_api_client::FtError::Api(motor_api_client::ApiError::Status(status)) => {
            FtProbeError::HttpStatus {
                code: status.status_code,
                message: status.message,
            }
        }
        other => FtProbeError::Transport(other.to_string()),
    }
}

impl EngineFtProbe for HttpEngineFtProbe {
    fn query(
        &mut self,
        endpoint: &Endpoint,
        timeout: Duration,
    ) -> Result<EngineFtEntry, FtProbeError> {
        let client = probe_client(endpoint, timeout)?;
        let value = client.entry().map_err(map_probe_error)?;
        EngineFtEntry::from_value(&value).map_err(FtProbeError::Transport)
    }

    fn apply(
        &mut self,
        endpoint: &Endpoint,
        instruction: &str,
        params: &Map<String, Value>,
        request_id: &str,
        timeout: Duration,
    ) -> Result<(), String> {
        let client = probe_client(endpoint, timeout).map_err(|error| error.text())?;
        let params = Value::Object(params.clone());
        client
            .apply(instruction, Some(&params), request_id)
            .map(|_| ())
            .map_err(|error| match error {
                motor_api_client::FtError::Unsupported(_) => {
                    "engine FT apply API unsupported (HTTP 404)".to_string()
                }
                other => other.to_string(),
            })
    }
}

/// Guard callback backed by the daemon's suicide arbiter.
pub struct DaemonGuard<'a> {
    /// Daemon that owns the transaction guard.
    pub daemon: &'a mut crate::daemon::Daemon,
}

impl FtGuard for DaemonGuard<'_> {
    fn guard(&mut self, request_id: &str, lease_seconds: f64) -> Result<(), String> {
        self.daemon
            .guard_engine_ft_transaction(request_id, lease_seconds, Instant::now())
            .map_err(|error| error.to_string())
    }
}

impl<T: crate::controller_client::ControllerTransport> FaultSink
    for crate::controller_client::ControllerClient<T>
{
    fn report_software_fault(&mut self, payload: &Value) -> bool {
        crate::controller_client::ControllerClient::report_software_fault(self, payload)
    }
}

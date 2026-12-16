// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Live scheduler instance source for the inference role (PLAN §p18).
//!
//! The reference inference worker keeps its view through
//! `SchedulerConnectionManager` → `AsyncSchedulerClient`: a DEALER transport
//! batches `get_available_instances`, and the cache it fills backs router
//! selection. This module ports the **snapshot** half of that client: a pull
//! loop refreshes a [`SchedulerSnapshot`] that implements [`SchedulingPort`],
//! so [`crate::infer::service::InferenceService`] sees the same instance list
//! the reference client exposes.
//!
//! The push half (SUB `instance_change` deltas and circuit-breaker events) is
//! still p18 batch B; until it lands the block set is maintained by
//! [`SchedulerSnapshot::apply_circuit_breaker`], which is the same state the
//! SUB listener will drive. Pull-only means a circuit-breaker change becomes
//! visible on the next refresh, never never.

use std::collections::BTreeMap;
use std::process;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use motor_api_client::{ApiTransport, ConductorClient, DEFAULT_TENANT_ID};
use motor_coordinator_domain::scheduling::role_from_str;
use motor_coordinator_domain::tokenizer_manager::TokenizerManager;
use motor_protocol::{MsgValue, SchedulerResponse};
use motor_scheduler::policy::kv_cache_affinity::{
    select_endpoint_candidates_from_list, unhit_prefill_workload, AffinityCandidate,
    AffinityParams, ConductorInstance, ConductorMatch, ConductorPort, ConductorTenant,
};
use motor_scheduler::policy::load_balance::LoadBalancePolicy;
use motor_scheduler::policy::request::{default_tie_breaker, PolicyRequest, TieBreaker};
use motor_scheduler::runtime::kv_usage::{KvUsageCache, KvUsageShmReader};
use motor_scheduler::runtime::scheduler_client::{
    build_circuit_breaker_report, build_get_available_instances, response_is_success,
    RequestIdGenerator, SchedulerTransport,
};
use motor_scheduler::runtime::wire;
use motor_scheduler::runtime::workload_shm::{
    CasOutcome, SharedLedger, SlotKey, FLAG_BLOCKED, FLAG_VALID,
};
use motor_types::{Instance, PDRole};

use crate::infer::service::SchedulingPort;
use crate::infer::topology::{Allocation, SchedulerView};

/// Attempts at a CAS commit before the allocator gives up on this request.
const MAX_CAS_ALLOCATE_ATTEMPTS: usize = 16;

/// Instance-pressure weight (`DEFAULT_ENDPOINT_INSTANCE_SCORE_WEIGHT`).
const ENDPOINT_INSTANCE_SCORE_WEIGHT: f64 = 0.05;

/// One kv-conductor `/query` target (`scheduler_config.kv_conductor_config`).
#[derive(Debug, Clone)]
pub struct ConductorTarget {
    /// `conductor_service` host (`http_server_port` supplies the port).
    pub host: String,
    /// `http_server_port`.
    pub port: i64,
    /// `query_encoding`: `msgpack` (default) or `json`.
    pub query_encoding: String,
    /// `block_size` (tokens per KV block).
    pub block_size: i64,
    /// Per-query HTTP timeout (Python uses 3 s).
    pub timeout: Duration,
}

/// Live conductor port: one blocking query per prefill selection.
///
/// The transport is opened per query (Python `SafeHTTPSClient` short mode).
/// This type is plain data, so it is safe to share through [`SchedulerSnapshot`].
#[derive(Debug, Clone)]
pub struct LiveConductor {
    target: ConductorTarget,
}

impl LiveConductor {
    /// Wrap one conductor target.
    #[must_use]
    pub fn new(target: ConductorTarget) -> Self {
        Self { target }
    }
}

/// Convert the conductor response `{tenant: {instance: {"DP": {...}}}}` into
/// the policy's tenant map (instance id -> DP rank -> match).
///
/// Missing tenant data is `None` (the policy then falls back to load balance).
#[must_use]
pub fn conductor_tenant_from_payload(payload: &serde_json::Value) -> Option<ConductorTenant> {
    let tenant = payload.get(DEFAULT_TENANT_ID)?.as_object()?;
    let mut out = ConductorTenant::new();
    for (instance_key, instance_value) in tenant {
        let Some(dp) = instance_value
            .get("DP")
            .and_then(serde_json::Value::as_object)
        else {
            continue;
        };
        let mut inner = ConductorInstance::new();
        for (rank, matched) in dp {
            inner.insert(rank.clone(), ConductorMatch::from_json(matched));
        }
        out.insert(instance_key.clone(), inner);
    }
    Some(out)
}

impl ConductorPort for LiveConductor {
    fn query(&self, instances: &[Instance], token_ids: &[i64]) -> Option<ConductorTenant> {
        if token_ids.is_empty() {
            return None;
        }
        let model = instances.first()?.model_name.clone();
        let payload = if self.target.query_encoding.eq_ignore_ascii_case("json") {
            let address = motor_rt::net::format_address(&self.target.host, self.target.port);
            let transport = ApiTransport::for_address(&address, None, self.target.timeout).ok()?;
            let body = serde_json::json!({
                "model": model,
                "block_size": self.target.block_size,
                "token_ids": token_ids,
            });
            transport.post_json("/query", &body).ok()?
        } else {
            let client = ConductorClient::for_address(
                &self.target.host,
                self.target.port,
                None,
                self.target.timeout,
            )
            .ok()?;
            let block_size = u64::try_from(self.target.block_size).ok()?;
            client
                .query(&model, block_size, token_ids, None)
                .ok()?
                .payload
        };
        conductor_tenant_from_payload(&payload)
    }
}

/// KV-cache-affinity runtime installed by the daemon when
/// `prefill_scheduler_type = kv_cache_affinity`.
#[derive(Debug, Clone)]
pub struct AffinityRuntime {
    /// Ranking tunables (`scheduler_config.kv_affinity` + conductor block size).
    pub params: AffinityParams,
    /// Conductor query target; `None` when `conductor_service` is empty
    /// (selection falls back to load balance).
    pub conductor: Option<LiveConductor>,
}

/// One `decode_available_instances` payload: instances plus the shared-memory
/// names the scheduler advertises with them.
#[derive(Debug, Clone)]
pub struct AvailableInstances {
    /// Instance snapshots.
    pub instances: Vec<Instance>,
    /// Workload ledger name (`workload_shm_name`).
    pub workload_shm_name: Option<String>,
    /// KV-usage snapshot name (`kv_usage_shm_name`).
    pub kv_usage_shm_name: Option<String>,
}

/// Decode the full `get_available_instances` success payload.
///
/// # Errors
///
/// Returns the scheduler-reported error or a payload decoding failure.
pub fn decode_available_instances_full(
    response: &SchedulerResponse,
) -> Result<AvailableInstances, String> {
    if !response_is_success(response) {
        return Err(response
            .error
            .clone()
            .unwrap_or_else(|| format!("scheduler response type {:?}", response.response_type)));
    }
    let Some(data) = response.data.as_ref() else {
        return Err("scheduler response carries no data".to_string());
    };
    let Some(MsgValue::Array(items)) = wire::map_get(data, "instances") else {
        return Err("scheduler response has no instances array".to_string());
    };
    let mut instances = Vec::with_capacity(items.len());
    for item in items {
        let Some(json) = wire::msgvalue_to_json(item) else {
            return Err("instance payload is not JSON-compatible".to_string());
        };
        let instance: Instance = serde_json::from_value(json)
            .map_err(|error| format!("invalid instance payload: {error}"))?;
        instances.push(instance);
    }
    let shm_name = |key: &str| {
        wire::map_get(data, key)
            .and_then(wire::as_str)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    };
    Ok(AvailableInstances {
        instances,
        workload_shm_name: shm_name("workload_shm_name"),
        kv_usage_shm_name: shm_name("kv_usage_shm_name"),
    })
}

/// Decode the `get_available_instances` success payload into instances.
///
/// The scheduler answers `{"instances": [<Instance>, ...], ...}`; the shared
/// memory names are consumed by [`decode_available_instances_full`].
///
/// # Errors
///
/// Returns the scheduler-reported error, or the decode failure when a payload
/// is not an `Instance` document.
pub fn decode_available_instances(response: &SchedulerResponse) -> Result<Vec<Instance>, String> {
    Ok(decode_available_instances_full(response)?.instances)
}

/// One circuit-breaker outcome the pull loop forwards to the scheduler.
#[derive(Debug, Clone, Copy)]
pub struct ReportCommand {
    /// Instance whose attempt finished.
    pub instance_id: i64,
    /// `true` for `success`, `false` for `failure`.
    pub success: bool,
}

/// Shared instance snapshot behind [`SchedulingPort`].
///
/// Reads clone the view, matching the reference's lock-free read of the
/// instance cache: a selection sees one coherent snapshot, never a half-applied
/// refresh. The attached workload ledger is shared by every inference worker
/// thread; `cas_add` / `cas_sub_floor0` are atomic, so concurrent requests
/// commit against the same live counters the controller publishes.
pub struct SchedulerSnapshot {
    view: RwLock<SchedulerView>,
    workload: RwLock<Option<Arc<SharedLedger>>>,
    workload_name: Mutex<Option<String>>,
    kv_usage: Arc<KvUsageCache>,
    kv_name: Mutex<Option<String>>,
    reports: Mutex<Option<Sender<ReportCommand>>>,
    endpoint_instance_score_weight: Mutex<f64>,
    affinity: RwLock<Option<AffinityRuntime>>,
}

impl Default for SchedulerSnapshot {
    fn default() -> Self {
        Self {
            view: RwLock::new(SchedulerView::default()),
            workload: RwLock::new(None),
            workload_name: Mutex::new(None),
            kv_usage: Arc::new(KvUsageCache::default()),
            kv_name: Mutex::new(None),
            reports: Mutex::new(None),
            endpoint_instance_score_weight: Mutex::new(ENDPOINT_INSTANCE_SCORE_WEIGHT),
            affinity: RwLock::new(None),
        }
    }
}

impl std::fmt::Debug for SchedulerSnapshot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SchedulerSnapshot")
            .field("instances", &self.view().instances().len())
            .field(
                "workload_attached",
                &self.workload.read().is_ok_and(|guard| guard.is_some()),
            )
            .finish()
    }
}

impl SchedulerSnapshot {
    /// Empty snapshot (the state before the first successful pull).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Current view; cheap clone of the cached list.
    #[must_use]
    pub fn snapshot(&self) -> SchedulerView {
        self.read().clone()
    }

    /// Replace the instance list, preserving the circuit-breaker block set.
    ///
    /// Returns the number of instances now visible.
    pub fn apply_instances(&self, instances: Vec<Instance>) -> usize {
        let count = instances.len();
        let mut guard = self.write();
        let blocked = guard.blocked().clone();
        *guard = SchedulerView::with_blocked(instances, blocked);
        count
    }

    /// Apply one `get_available_instances` response.
    ///
    /// # Errors
    ///
    /// Propagates [`decode_available_instances`]; a rejected response leaves
    /// the previous snapshot untouched.
    pub fn apply_response(&self, response: &SchedulerResponse) -> Result<usize, String> {
        let available = decode_available_instances_full(response)?;
        let count = self.apply_instances(available.instances);
        self.attach_shm(available.workload_shm_name, available.kv_usage_shm_name);
        Ok(count)
    }

    /// Register the pull-loop report channel.
    pub fn set_report_sender(&self, sender: Sender<ReportCommand>) {
        *self
            .reports
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sender);
    }

    /// Use `scheduler_config.endpoint_instance_score_weight` for scoring.
    pub fn set_endpoint_instance_score_weight(&self, weight: f64) {
        *self
            .endpoint_instance_score_weight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = if weight.is_nan() {
            ENDPOINT_INSTANCE_SCORE_WEIGHT
        } else {
            weight.max(0.0)
        };
    }

    /// Install the prefill KV-cache-affinity runtime.
    ///
    /// Called once at role startup when `prefill_scheduler_type` is
    /// `kv_cache_affinity`; without it every selection stays load-balanced.
    pub fn set_kv_affinity(&self, runtime: AffinityRuntime) {
        *self
            .affinity
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(runtime);
    }

    fn affinity(&self) -> Option<AffinityRuntime> {
        self.affinity
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Attach the shared-memory segments advertised by the scheduler.
    fn attach_shm(&self, workload: Option<String>, kv_usage: Option<String>) {
        if let Some(name) = workload {
            let mut current = self
                .workload_name
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if current.as_deref() != Some(name.as_str()) {
                match SharedLedger::attach(&name) {
                    Ok(ledger) => {
                        *self
                            .workload
                            .write()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some(Arc::new(ledger));
                        *current = Some(name.clone());
                        eprintln!("motor-coordinator: inference workload shm attached {name}");
                    }
                    Err(error) => {
                        eprintln!("motor-coordinator: workload shm attach {name} failed: {error}")
                    }
                }
            }
        }
        if let Some(name) = kv_usage {
            let mut current = self
                .kv_name
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if current.as_deref() != Some(name.as_str()) {
                let mut reader = KvUsageShmReader::new(&name);
                match reader.attach() {
                    Ok(()) => {
                        self.kv_usage.set_reader(Some(Box::new(reader)));
                        *current = Some(name.clone());
                        eprintln!("motor-coordinator: inference kv usage shm attached {name}");
                    }
                    Err(error) => {
                        eprintln!("motor-coordinator: kv usage shm attach {name} failed: {error}")
                    }
                }
            }
        }
    }

    /// Apply one circuit-breaker event (`open`/`closed`).
    ///
    /// # Errors
    ///
    /// Rejects a state other than `open`/`closed`.
    pub fn apply_circuit_breaker(&self, instance_id: i64, state: &str) -> Result<bool, String> {
        let blocked = match state {
            "open" => true,
            "closed" => false,
            other => return Err(format!("unknown circuit-breaker state {other:?}")),
        };
        let mut guard = self.write();
        let instances = guard.instances().to_vec();
        let mut set = guard.blocked().clone();
        if blocked {
            set.insert(instance_id);
        } else {
            set.remove(&instance_id);
        }
        *guard = SchedulerView::with_blocked(instances, set);
        Ok(blocked)
    }

    /// Endpoint-first selection plus workload-SHM CAS commit.
    ///
    /// The candidate list is re-scored from the live ledger on every CAS
    /// retry: a concurrent allocation that moved a slot (`Changed`) only
    /// reranks the candidates, while a blocked/missing slot drops the pair and
    /// tries the next ones.
    pub fn allocate_live(
        &self,
        role: PDRole,
        committed: f64,
        excluded: &std::collections::BTreeSet<(i64, i64)>,
    ) -> Option<Allocation> {
        let view = self.view();
        let ledger = self
            .workload
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(ledger) = ledger else {
            return self.allocate_snapshot_only(&view, role, committed, excluded);
        };
        let entries = ledger.entries();
        if entries.is_empty() {
            return self.allocate_snapshot_only(&view, role, committed, excluded);
        }
        let mut live: BTreeMap<(i64, i64), (f64, u16)> = BTreeMap::new();
        let mut blocked_pairs = std::collections::BTreeSet::new();
        let mut instance_sum: BTreeMap<i64, f64> = BTreeMap::new();
        for entry in &entries {
            if entry.flags & FLAG_VALID == 0 {
                continue;
            }
            let key = (i64::from(entry.instance_id), i64::from(entry.endpoint_id));
            if entry.flags & FLAG_BLOCKED != 0 {
                blocked_pairs.insert(key);
            }
            live.insert(key, (entry.active_tokens, entry.generation));
            *instance_sum.entry(key.0).or_default() += entry.active_tokens;
        }
        let mut excluded = excluded.clone();
        let mut tie = default_tie_breaker();
        for _attempt in 0..MAX_CAS_ALLOCATE_ATTEMPTS {
            let candidates = self.score_candidates(
                &view,
                role,
                &live,
                &blocked_pairs,
                &excluded,
                &instance_sum,
                &mut tie,
            );
            let Some((instance, endpoint)) = candidates.into_iter().next() else {
                return None;
            };
            let key = (instance.id, endpoint.id);
            let Some((tokens, generation)) = live.get(&key).copied() else {
                excluded.insert(key);
                continue;
            };
            let (Ok(instance_id), Ok(endpoint_id)) = (i32::try_from(key.0), i32::try_from(key.1))
            else {
                excluded.insert(key);
                continue;
            };
            match ledger.cas_add(
                SlotKey::new(instance_id, endpoint_id, generation),
                tokens,
                committed,
            ) {
                CasOutcome::Applied { active_tokens } => {
                    eprintln!(
                        "motor-coordinator: infer allocate instance={} endpoint={} committed={committed} tokens={active_tokens}",
                        key.0, key.1
                    );
                    return Some(Allocation {
                        instance,
                        endpoint,
                        committed,
                        slot: Some((instance_id, endpoint_id, generation)),
                    });
                }
                CasOutcome::Changed { current } => {
                    live.insert(key, (current, generation));
                }
                CasOutcome::Blocked { .. } => {
                    blocked_pairs.insert(key);
                    excluded.insert(key);
                }
                CasOutcome::SlotInvalid { .. } => {
                    excluded.insert(key);
                }
                CasOutcome::BadArgument => return None,
            }
        }
        None
    }

    /// Prefill KV-cache-affinity selection.
    ///
    /// Ranks `(instance, endpoint)` pairs through the conductor's cached-prefix
    /// index, then commits the best pair to the workload ledger. `None` means
    /// affinity is unusable for this request (no conductor result, low hit
    /// rate, no eligible pair) and the caller must fall back to load balance;
    /// affinity never fails a request.
    fn allocate_affinity(
        &self,
        runtime: &AffinityRuntime,
        committed: f64,
        excluded: &std::collections::BTreeSet<(i64, i64)>,
        token_ids: &[i64],
    ) -> Option<Allocation> {
        if token_ids.is_empty() {
            return None;
        }
        let view = self.view();
        let instances: Vec<Instance> = view
            .instances()
            .iter()
            .filter(|instance| role_from_str(instance.role.trim()) == Some(PDRole::Prefill))
            .filter(|instance| !view.blocked().contains(&instance.id))
            .cloned()
            .collect();
        if instances.is_empty() {
            return None;
        }
        let mut request = PolicyRequest::new(String::new(), serde_json::Value::Null);
        request.engine_token_ids = Some(token_ids.to_vec());
        let mut tokenizer = TokenizerManager::new(Default::default());
        let mut tie = default_tie_breaker();
        let ranked = select_endpoint_candidates_from_list(
            &instances,
            &mut request,
            &runtime.params,
            runtime
                .conductor
                .as_ref()
                .map(|conductor| conductor as &dyn ConductorPort),
            &mut tokenizer,
            None,
            &mut tie,
        )?;
        if ranked.is_empty() {
            return None;
        }
        let ledger = self
            .workload
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(ledger) = ledger else {
            return self.pick_ranked_without_ledger(
                &ranked,
                &request,
                excluded,
                committed,
                runtime.params.overlap_credit,
            );
        };
        let entries = ledger.entries();
        if entries.is_empty() {
            return self.pick_ranked_without_ledger(
                &ranked,
                &request,
                excluded,
                committed,
                runtime.params.overlap_credit,
            );
        }
        let mut live: BTreeMap<(i64, i64), (f64, u16)> = BTreeMap::new();
        let mut blocked_pairs = std::collections::BTreeSet::new();
        for entry in &entries {
            if entry.flags & FLAG_VALID == 0 {
                continue;
            }
            let key = (i64::from(entry.instance_id), i64::from(entry.endpoint_id));
            if entry.flags & FLAG_BLOCKED != 0 {
                blocked_pairs.insert(key);
            }
            live.insert(key, (entry.active_tokens, entry.generation));
        }
        if live.is_empty() {
            return self.pick_ranked_without_ledger(
                &ranked,
                &request,
                excluded,
                committed,
                runtime.params.overlap_credit,
            );
        }
        let mut excluded = excluded.clone();
        let mut attempts = 0_usize;
        for candidate in ranked {
            let key = (candidate.instance.id, candidate.endpoint.id);
            if excluded.contains(&key) || blocked_pairs.contains(&key) {
                continue;
            }
            let Some((mut expected, generation)) = live.get(&key).copied() else {
                continue;
            };
            let commit = affinity_committed(&request, key, &runtime.params, committed);
            while attempts < MAX_CAS_ALLOCATE_ATTEMPTS {
                attempts += 1;
                let (Ok(instance_id), Ok(endpoint_id)) =
                    (i32::try_from(key.0), i32::try_from(key.1))
                else {
                    excluded.insert(key);
                    break;
                };
                match ledger.cas_add(
                    SlotKey::new(instance_id, endpoint_id, generation),
                    expected,
                    commit,
                ) {
                    CasOutcome::Applied { active_tokens } => {
                        eprintln!(
                            "motor-coordinator: infer allocate instance={} endpoint={} committed={commit} tokens={active_tokens}",
                            key.0, key.1
                        );
                        return Some(Allocation {
                            instance: candidate.instance,
                            endpoint: candidate.endpoint,
                            committed: commit,
                            slot: Some((instance_id, endpoint_id, generation)),
                        });
                    }
                    CasOutcome::Changed { current } => {
                        expected = current;
                        live.insert(key, (current, generation));
                    }
                    CasOutcome::Blocked { .. } => {
                        blocked_pairs.insert(key);
                        excluded.insert(key);
                        break;
                    }
                    CasOutcome::SlotInvalid { .. } => {
                        excluded.insert(key);
                        break;
                    }
                    CasOutcome::BadArgument => return None,
                }
            }
        }
        None
    }

    /// Affinity choice when no workload ledger backs the selection.
    fn pick_ranked_without_ledger(
        &self,
        ranked: &[AffinityCandidate],
        request: &PolicyRequest,
        excluded: &std::collections::BTreeSet<(i64, i64)>,
        committed: f64,
        overlap_credit: f64,
    ) -> Option<Allocation> {
        ranked
            .iter()
            .find(|candidate| !excluded.contains(&(candidate.instance.id, candidate.endpoint.id)))
            .map(|candidate| {
                let key = (candidate.instance.id, candidate.endpoint.id);
                let committed = affinity_committed_overlap(request, key, overlap_credit, committed);
                Allocation {
                    instance: candidate.instance.clone(),
                    endpoint: candidate.endpoint.clone(),
                    committed,
                    slot: None,
                }
            })
    }

    /// Snapshot-only fallback used when no workload ledger is attached.
    fn allocate_snapshot_only(
        &self,
        view: &SchedulerView,
        role: PDRole,
        committed: f64,
        excluded: &std::collections::BTreeSet<(i64, i64)>,
    ) -> Option<Allocation> {
        let instance = view.pick_instance(role)?;
        let endpoint = crate::infer::topology::pick_endpoint(instance)?;
        if excluded.contains(&(instance.id, endpoint.id)) {
            return None;
        }
        Some(Allocation {
            instance: instance.clone(),
            endpoint: endpoint.clone(),
            committed,
            slot: None,
        })
    }

    fn score_candidates(
        &self,
        view: &SchedulerView,
        role: PDRole,
        live: &BTreeMap<(i64, i64), (f64, u16)>,
        blocked_pairs: &std::collections::BTreeSet<(i64, i64)>,
        excluded: &std::collections::BTreeSet<(i64, i64)>,
        instance_sum: &BTreeMap<i64, f64>,
        tie: &mut dyn TieBreaker,
    ) -> Vec<(Instance, motor_types::Endpoint)> {
        let weight = *self
            .endpoint_instance_score_weight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut scored: Vec<(f64, f64, Instance, motor_types::Endpoint)> = Vec::new();
        for instance in view.instances() {
            if motor_coordinator_domain::scheduling::role_from_str(instance.role.trim())
                != Some(role)
            {
                continue;
            }
            if view.blocked().contains(&instance.id) {
                continue;
            }
            let instance_score = instance_sum
                .get(&instance.id)
                .copied()
                .unwrap_or_else(|| instance.gathered_workload.calculate_workload_score());
            for endpoint in instance.endpoints.values().flat_map(|by_id| by_id.values()) {
                let key = (instance.id, endpoint.id);
                if excluded.contains(&key) || blocked_pairs.contains(&key) {
                    continue;
                }
                let endpoint_score = live
                    .get(&key)
                    .map(|(tokens, _)| *tokens)
                    .unwrap_or_else(|| endpoint.workload.calculate_workload_score());
                let mut score = LoadBalancePolicy::calculate_endpoint_score(
                    instance,
                    endpoint,
                    weight,
                    Some(endpoint_score),
                    Some(instance_score),
                );
                if role == PDRole::Decode {
                    let usage = self
                        .kv_usage
                        .get_endpoint_kv_cache_usage(instance.id, endpoint.id);
                    score = LoadBalancePolicy::apply_kv_usage_penalty(
                        score,
                        instance,
                        usage,
                        Some(instance_score),
                    );
                }
                scored.push((score, tie.next(), instance.clone(), endpoint.clone()));
            }
        }
        scored.sort_by(|left, right| {
            left.0
                .total_cmp(&right.0)
                .then_with(|| left.1.total_cmp(&right.1))
        });
        scored
            .into_iter()
            .map(|(_, _, instance, endpoint)| (instance, endpoint))
            .collect()
    }

    fn read(&self) -> RwLockReadGuard<'_, SchedulerView> {
        self.view
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, SchedulerView> {
        self.view
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Commit for one affinity-selected pair: the uncached (`unhit`) prefix only.
///
/// Falls back to the caller's byte-length estimate when the ranking did not
/// leave an affinity debug record for the pair.
fn affinity_committed(
    request: &PolicyRequest,
    key: (i64, i64),
    params: &AffinityParams,
    committed: f64,
) -> f64 {
    affinity_committed_overlap(request, key, params.overlap_credit, committed)
}

fn affinity_committed_overlap(
    request: &PolicyRequest,
    key: (i64, i64),
    overlap_credit: f64,
    committed: f64,
) -> f64 {
    unhit_prefill_workload(request, key.0, key.1, overlap_credit)
        .map_or(committed, |workload| workload.active_tokens)
}

impl SchedulingPort for SchedulerSnapshot {
    fn view(&self) -> SchedulerView {
        self.snapshot()
    }

    fn allocate(
        &self,
        role: PDRole,
        committed: f64,
        excluded: &std::collections::BTreeSet<(i64, i64)>,
    ) -> Option<Allocation> {
        self.allocate_live(role, committed, excluded)
    }

    fn prefill_affinity_enabled(&self) -> bool {
        self.affinity().is_some()
    }

    fn allocate_with_token_ids(
        &self,
        role: PDRole,
        committed: f64,
        excluded: &std::collections::BTreeSet<(i64, i64)>,
        token_ids: Option<&[i64]>,
    ) -> Option<Allocation> {
        if role == PDRole::Prefill {
            if let (Some(runtime), Some(token_ids)) = (self.affinity(), token_ids) {
                if let Some(allocation) =
                    self.allocate_affinity(&runtime, committed, excluded, token_ids)
                {
                    return Some(allocation);
                }
            }
        }
        self.allocate_live(role, committed, excluded)
    }

    fn release(&self, allocation: &Allocation) {
        let Some((instance_id, endpoint_id, generation)) = allocation.slot else {
            return;
        };
        let ledger = self
            .workload
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(ledger) = ledger else {
            return;
        };
        match ledger.cas_sub_floor0(
            SlotKey::new(instance_id, endpoint_id, generation),
            allocation.committed,
        ) {
            CasOutcome::Applied { active_tokens } => eprintln!(
                "motor-coordinator: infer release instance={instance_id} endpoint={endpoint_id} committed={} tokens={active_tokens}",
                allocation.committed
            ),
            other => eprintln!(
                "motor-coordinator: infer release instance={instance_id} endpoint={endpoint_id} failed: {other:?}"
            ),
        }
    }

    fn report_circuit_breaker(&self, instance_id: i64, success: bool) {
        let sender = self
            .reports
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(sender) = sender {
            let _ = sender.send(ReportCommand {
                instance_id,
                success,
            });
        }
    }
}

/// Connection knobs for the pull loop.
///
/// Defaults are `SchedulerProcessConfig` (`scheduler_client.py`): 5 s request
/// timeout and a 5 s refresh interval.
#[derive(Debug, Clone)]
pub struct SchedulerLinkConfig {
    /// Scheduler frontend DEALER address (`ipc://.../scheduler_frontend`).
    pub scheduler_address: String,
    /// Per-request timeout.
    pub timeout: Duration,
    /// Delay between refreshes (also the reconnect cadence).
    pub refresh_interval: Duration,
}

impl SchedulerLinkConfig {
    /// Defaults over one address.
    #[must_use]
    pub fn new(scheduler_address: impl Into<String>) -> Self {
        Self {
            scheduler_address: scheduler_address.into(),
            timeout: Duration::from_secs(5),
            refresh_interval: Duration::from_secs(5),
        }
    }
}

/// Background pull loop that keeps a [`SchedulerSnapshot`] fresh.
///
/// The role starts it before serving; dropping the worker stops the thread. A
/// scheduler that is not up yet is retried once per refresh interval, so the
/// inference role starts (and answers `503`) exactly like the reference, which
/// retries the connection in the background.
#[derive(Debug)]
pub struct SchedulerWorker {
    stop: Option<Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl SchedulerWorker {
    /// Start the pull loop.
    ///
    /// # Errors
    ///
    /// Returns the thread-spawn failure.
    pub fn spawn(
        snapshot: Arc<SchedulerSnapshot>,
        config: SchedulerLinkConfig,
    ) -> Result<Self, String> {
        let (stop, receiver) = mpsc::channel();
        let (reports, report_receiver) = mpsc::channel();
        snapshot.set_report_sender(reports);
        let handle = thread::Builder::new()
            .name("motor-coordinator-infer-scheduler".to_string())
            .spawn(move || run_pull_loop(&snapshot, &config, &receiver, &report_receiver))
            .map_err(|error| format!("spawn scheduler snapshot worker: {error}"))?;
        Ok(Self {
            stop: Some(stop),
            handle: Some(handle),
        })
    }

    /// Ask the loop to stop and wait for it. Idempotent.
    pub fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    /// Whether the loop thread is still owned.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.handle.is_some()
    }
}

impl Drop for SchedulerWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

/// How long the loop sleeps between report drains.
const REPORT_TICK: Duration = Duration::from_millis(50);

fn run_pull_loop(
    snapshot: &SchedulerSnapshot,
    config: &SchedulerLinkConfig,
    stop: &Receiver<()>,
    reports: &Receiver<ReportCommand>,
) {
    let mut ids = RequestIdGenerator::new(format!("motor-coordinator-infer-{}", process::id()));
    let mut transport: Option<SchedulerTransport> = None;
    let mut last_count: Option<usize> = None;
    let mut last_refresh: Option<Instant> = None;
    loop {
        // Circuit-breaker reports ride the same DEALER transport as the
        // snapshot pulls; a dead transport drops them, exactly like the
        // reference's best-effort `report_cb_event`.
        while let Ok(report) = reports.try_recv() {
            if let Some(client) = transport.as_ref() {
                let request = build_circuit_breaker_report(
                    ids.next_id(),
                    report.instance_id,
                    if report.success { "success" } else { "failure" },
                );
                let _ = client.send_request_result(&request);
            }
        }
        let refresh_due = last_refresh.is_none_or(|at| at.elapsed() >= config.refresh_interval);
        if refresh_due {
            last_refresh = Some(Instant::now());
            if transport.is_none() {
                match SchedulerTransport::connect(&config.scheduler_address, config.timeout) {
                    Ok(connected) => {
                        eprintln!(
                            "motor-coordinator: scheduler client connected to {}",
                            config.scheduler_address
                        );
                        transport = Some(connected);
                    }
                    Err(error) => {
                        eprintln!("motor-coordinator: scheduler connect failed: {error}");
                    }
                }
            }
            if let Some(client) = transport.as_ref() {
                let request = build_get_available_instances(ids.next_id(), None);
                let result = client.send_request_result(&request);
                match result.response.as_ref() {
                    Some(response) => match snapshot.apply_response(response) {
                        Ok(count) => {
                            if last_count != Some(count) {
                                eprintln!(
                                    "motor-coordinator: scheduler snapshot now has {count} instance(s)"
                                );
                                last_count = Some(count);
                            }
                        }
                        Err(error) => {
                            eprintln!("motor-coordinator: scheduler snapshot rejected: {error}");
                        }
                    },
                    None => {
                        eprintln!(
                            "motor-coordinator: scheduler request failed: {:?} {}",
                            result.failure_reason,
                            result.error.as_deref().unwrap_or_default()
                        );
                        // Drop the transport so the next tick reconnects.
                        transport = None;
                        last_count = None;
                    }
                }
            }
        }
        match stop.recv_timeout(REPORT_TICK) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::time::Instant;

    use motor_scheduler::bindings::FrontendRouter;
    use motor_scheduler::runtime::zmq_protocol::SchedulerSerializer;
    use motor_types::{InsStatus, Workload};

    fn instance(id: i64, role: &str) -> Instance {
        Instance {
            job_name: format!("job-{id}"),
            model_name: "model".to_string(),
            engine_type: Some("vllm".to_string()),
            dispatch_capabilities: Vec::new(),
            ft_capability: Default::default(),
            id,
            role: role.to_string(),
            status: InsStatus::Active,
            parallel_config: None,
            enable_multi_endpoints: true,
            node_managers: Vec::new(),
            endpoints: BTreeMap::new(),
            gathered_workload: Workload::default(),
        }
    }

    fn success_response(ids: &[i64]) -> SchedulerResponse {
        let instances = ids
            .iter()
            .map(|id| {
                wire::json_to_msgvalue(
                    &serde_json::to_value(instance(*id, "decode")).expect("serialize instance"),
                )
            })
            .collect();
        SchedulerResponse {
            response_type: "success".to_string(),
            request_id: "r1".to_string(),
            data: Some(MsgValue::Map(vec![(
                "instances".to_string(),
                MsgValue::Array(instances),
            )])),
            error: None,
        }
    }

    #[test]
    fn decode_reads_the_success_payload() {
        let instances = decode_available_instances(&success_response(&[3, 5])).expect("decode");
        assert_eq!(
            instances.iter().map(|inst| inst.id).collect::<Vec<_>>(),
            vec![3, 5]
        );
        assert_eq!(instances[0].role, "decode");
        assert_eq!(instances[0].endpoints.len(), 0);
    }

    #[test]
    fn decode_rejects_error_and_malformed_payloads() {
        let error = SchedulerResponse {
            response_type: "error".to_string(),
            request_id: "r1".to_string(),
            data: None,
            error: Some("boom".to_string()),
        };
        assert_eq!(
            decode_available_instances(&error).unwrap_err(),
            "boom".to_string()
        );
        let no_instances = SchedulerResponse {
            response_type: "success".to_string(),
            request_id: "r1".to_string(),
            data: Some(MsgValue::Map(vec![])),
            error: None,
        };
        assert_eq!(
            decode_available_instances(&no_instances).unwrap_err(),
            "scheduler response has no instances array".to_string()
        );
        let undecodable = SchedulerResponse {
            response_type: "success".to_string(),
            request_id: "r1".to_string(),
            data: Some(MsgValue::Map(vec![(
                "instances".to_string(),
                MsgValue::Array(vec![MsgValue::Str("not-an-instance".to_string())]),
            )])),
            error: None,
        };
        assert!(decode_available_instances(&undecodable)
            .unwrap_err()
            .starts_with("invalid instance payload"));
    }

    #[test]
    fn refresh_keeps_the_circuit_breaker_block_set() {
        let snapshot = SchedulerSnapshot::new();
        assert_eq!(snapshot.apply_response(&success_response(&[1, 2])), Ok(2));
        assert_eq!(snapshot.apply_circuit_breaker(2, "open"), Ok(true));
        assert!(snapshot.view().blocked().contains(&2));
        // A later refresh replaces the instance list but not the block set.
        assert_eq!(
            snapshot.apply_response(&success_response(&[1, 2, 3])),
            Ok(3)
        );
        assert!(snapshot.view().blocked().contains(&2));
        assert_eq!(snapshot.view().instances().len(), 3);
        assert_eq!(snapshot.apply_circuit_breaker(2, "closed"), Ok(false));
        assert!(snapshot.view().blocked().is_empty());
        assert_eq!(
            snapshot.apply_circuit_breaker(1, "half-open").unwrap_err(),
            "unknown circuit-breaker state \"half-open\"".to_string()
        );
    }

    #[test]
    fn rejected_response_leaves_the_snapshot_untouched() {
        let snapshot = SchedulerSnapshot::new();
        snapshot
            .apply_response(&success_response(&[4]))
            .expect("seed");
        let error = SchedulerResponse {
            response_type: "error".to_string(),
            request_id: "r2".to_string(),
            data: None,
            error: Some("scheduler overloaded".to_string()),
        };
        assert!(snapshot.apply_response(&error).is_err());
        assert_eq!(snapshot.view().instances().len(), 1);
    }

    #[test]
    fn pull_loop_fills_the_snapshot_over_the_dealer_transport() {
        // The fake scheduler is an external system double: it answers exactly
        // one `get_available_instances` and echoes the request id.
        let frontend = FrontendRouter::bind("tcp://127.0.0.1:0").expect("bind frontend");
        let address = frontend.endpoint().to_string();
        let server = thread::spawn(move || {
            let serializer = SchedulerSerializer::default();
            let inbound = frontend
                .recv_timeout(Duration::from_secs(10))
                .expect("one scheduler request");
            let request = serializer
                .deserialize_request(&inbound.frames)
                .expect("decodable request");
            let mut response = success_response(&[7, 9]);
            response.request_id = request.request_id;
            let frames = serializer.serialize_response(&response);
            frontend.send(&inbound.client_id, frames).expect("send");
            frontend.shutdown();
        });

        let snapshot = Arc::new(SchedulerSnapshot::new());
        let worker = SchedulerWorker::spawn(
            Arc::clone(&snapshot),
            SchedulerLinkConfig {
                scheduler_address: address,
                timeout: Duration::from_millis(500),
                refresh_interval: Duration::from_millis(50),
            },
        )
        .expect("spawn worker");
        assert!(worker.is_running());

        let deadline = Instant::now() + Duration::from_secs(10);
        while snapshot.view().instances().is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let view = snapshot.view();
        assert_eq!(
            view.instances()
                .iter()
                .map(|inst| inst.id)
                .collect::<Vec<_>>(),
            vec![7, 9]
        );
        drop(worker);
        server.join().expect("fake scheduler thread");
    }

    #[test]
    fn conductor_payload_is_unwrapped_to_the_dp_rank_map() {
        let payload = serde_json::json!({
            "default": {
                "vllm-prefill-401": {"DP": {"1": 4, "2": 0}},
                "vllm-prefill-402": {"DP": {"1": {"matched_tokens": 2, "npu_blocks": 3}}},
            }
        });
        let tenant = conductor_tenant_from_payload(&payload).expect("tenant data");
        assert_eq!(tenant.len(), 2);
        assert_eq!(tenant["vllm-prefill-401"]["1"], ConductorMatch::Tokens(4));
        assert_eq!(tenant["vllm-prefill-401"]["2"], ConductorMatch::Tokens(0));
        assert!(matches!(
            tenant["vllm-prefill-402"]["1"],
            ConductorMatch::Tiers {
                matched_tokens: 2,
                npu_blocks: Some(3),
                ..
            }
        ));
    }

    #[test]
    fn conductor_payload_without_tenant_falls_back() {
        assert!(conductor_tenant_from_payload(&serde_json::json!({})).is_none());
        assert!(conductor_tenant_from_payload(&serde_json::json!({"other": {}})).is_none());
    }
}

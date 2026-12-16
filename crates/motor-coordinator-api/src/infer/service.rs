// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Inference-role HTTP service (PLAN §p18: `motor-coordinator --role infer`).
//!
//! This is the ingress half of the inference worker: route table, request
//! validation, availability gate, router-class selection and the non-streaming
//! engine leg. The scheduler *control plane* is behind [`SchedulingPort`] and
//! the engine leg behind [`EngineTransport`], so both halves are exercised by
//! the `infer_ingress` test without a live daemon.
//!
//! Selection reuses the p15 port ([`motor_router::dispatch::select_router_class`])
//! so the chosen class is the same one the Python reference chooses. Engine
//! request bodies and the client-facing response shaping reuse p14/p15 ports;
//! the error matrix reuses [`motor_router::upstream_error`].

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use motor_coordinator_domain::agent_session_status::{
    AgentSessionRecord, AgentSessionStateMachine, AgentSessionTransition,
};
use motor_coordinator_domain::request_manager::RequestIdGenerator;
use motor_coordinator_domain::scheduling::{readiness_from_instances, InstanceReadiness};
use motor_router::adapters::completion_to_chat::{
    adapt_completion_nonstream_to_chat, is_completion_like_body,
};
use motor_router::adapters::pd_protocol::{
    Adapter, EngineEndpointMetadata, EngineRequest, LegContext, PrefillMetadata,
};
use motor_router::adapters::stream::{
    strip_nonstream_response_body_for_client, strip_stream_chunk_bytes_for_client,
};
use motor_router::dispatch::{select_router_class, RouterClass, Topology};
use motor_router::json::OrderedValue;
use motor_router::strategies::unified_pd::{ensure_trigger_metaserver, trigger_metaserver_url};
use motor_router::upstream_error::{
    render_transport_error, render_upstream_error, RenderedResponse, TransportError, TransportKind,
    UpstreamHttpError,
};
use motor_types::{Endpoint, PDRole};
use serde_json::{Map, Value};

use crate::api_surface::{INFERENCE_AGENT_STATUS_ROUTES, INFERENCE_ROUTES};
use crate::http::{Request, Response, ServerResponse, StreamingResponse};
use crate::infer::engine::{EngineResponse, EngineStream, EngineTransport, EngineTransportError};
use crate::infer::metaserver::{TriggerRegistry, TriggerRequest};
use crate::infer::topology::{endpoint_address, pick_endpoint, Allocation, SchedulerView};
use crate::infer::validation::{
    client_expects_token_ids, validate_anthropic_request, validate_openai_request,
    validate_responses_request,
};

/// Instance capability that selects Trigger-mode P/D coordination.
pub const TRIGGER_CAPABILITY: &str = "concurrent_engine_sync";
/// Instance capability that selects the handoff P/D coordination.
pub const HANDOFF_CAPABILITY: &str = "prefill_handoff_decode";

/// Settings frozen from `CoordinatorConfig`.
#[derive(Debug, Clone)]
pub struct InferenceSettings {
    /// `aigw` model metadata (`None` when the deployment configured none).
    pub model: Option<Map<String, Value>>,
    /// `deploy_config.hybrid_instances_num is not None`.
    pub hybrid_deploy: bool,
    /// `scheduler_config.enable_pd_separation_fallback_to_hybrid` (default true).
    pub fallback_enabled: bool,
    /// `exception_config.infer_timeout`.
    pub infer_timeout: Duration,
    /// Advertised metaserver callback host (`POD_IP` or `coordinator_api_host`).
    pub metaserver_host: String,
    /// `worker_metaserver_base_port + worker_index`; `None` disables the sidecar.
    pub worker_metaserver_port: Option<i64>,
    /// Service start timestamp (`created` in `/v1/models`).
    pub created: i64,
    /// `agent_status_config.enabled`: registers `POST|GET /agent-status`.
    pub agent_status_enabled: bool,
    /// `agent_status_config.session_ttl_s`.
    pub agent_status_session_ttl_s: i64,
    /// `agent_status_config.max_sessions`.
    pub agent_status_max_sessions: usize,
    /// `exception_config.max_retry`: retryable attempts after the first one.
    pub max_retry: usize,
    /// `DEFAULT_ENDPOINT_INSTANCE_SCORE_WEIGHT` for endpoint-first scoring.
    pub endpoint_instance_score_weight: f64,
}

impl Default for InferenceSettings {
    fn default() -> Self {
        Self {
            model: None,
            hybrid_deploy: false,
            fallback_enabled: true,
            infer_timeout: Duration::from_secs(600),
            metaserver_host: "127.0.0.1".to_string(),
            worker_metaserver_port: None,
            created: 0,
            agent_status_enabled: false,
            agent_status_session_ttl_s: 3600,
            agent_status_max_sessions: 65536,
            max_retry: 5,
            endpoint_instance_score_weight: 0.05,
        }
    }
}

/// Fresh scheduler snapshot provider (`SchedulerClient` in the reference).
pub trait SchedulingPort: Send + Sync {
    /// Locally cached instances plus the circuit-breaker block set.
    fn view(&self) -> SchedulerView;

    /// Select and commit one `(instance, endpoint)` for `role`.
    ///
    /// The default keeps the pre-ledger snapshot behaviour: least-loaded
    /// instance with a rotating tie-break and a random endpoint. The live
    /// scheduler source overrides it with endpoint scoring plus a workload-SHM
    /// CAS commit; `excluded` drops pairs this request already attempted.
    fn allocate(
        &self,
        role: PDRole,
        committed: f64,
        excluded: &std::collections::BTreeSet<(i64, i64)>,
    ) -> Option<Allocation> {
        let view = self.view();
        let instance = view.pick_instance(role)?;
        let endpoint = pick_endpoint(instance)
            .filter(|endpoint| !excluded.contains(&(instance.id, endpoint.id)))?;
        Some(Allocation {
            instance: instance.clone(),
            endpoint: endpoint.clone(),
            committed,
            slot: None,
        })
    }

    /// Whether prefill selection ranks candidates with KV-cache affinity.
    ///
    /// Only the live scheduler source installed with
    /// `prefill_scheduler_type = kv_cache_affinity` returns `true`; the
    /// inference role tokenizes the prompt through the engine only then.
    fn prefill_affinity_enabled(&self) -> bool {
        false
    }

    /// [`Self::allocate`] with the request's engine token ids.
    ///
    /// The scheduler-side affinity ranking needs the prompt token ids the
    /// engine would see; sources without affinity ignore them.
    fn allocate_with_token_ids(
        &self,
        role: PDRole,
        committed: f64,
        excluded: &std::collections::BTreeSet<(i64, i64)>,
        token_ids: Option<&[i64]>,
    ) -> Option<Allocation> {
        let _ = token_ids;
        self.allocate(role, committed, excluded)
    }

    /// Release the workload committed by [`Self::allocate`].
    fn release(&self, _allocation: &Allocation) {}

    /// `report_cb_event`: relay one attempt outcome to the scheduler.
    fn report_circuit_breaker(&self, _instance_id: i64, _success: bool) {}
}

/// Inference ingress service.
pub struct InferenceService {
    settings: InferenceSettings,
    scheduler: Arc<dyn SchedulingPort>,
    engine: Arc<dyn EngineTransport>,
    ids: Mutex<RequestIdGenerator>,
    agent_status: Mutex<AgentSessionStateMachine>,
    triggers: Arc<TriggerRegistry>,
}

impl InferenceService {
    /// Build the service from its three collaborators.
    #[must_use]
    pub fn new(
        settings: InferenceSettings,
        scheduler: Arc<dyn SchedulingPort>,
        engine: Arc<dyn EngineTransport>,
    ) -> Self {
        let agent_status = Mutex::new(AgentSessionStateMachine::new(
            settings.agent_status_session_ttl_s,
            settings.agent_status_max_sessions,
        ));
        Self {
            settings,
            scheduler,
            engine,
            ids: Mutex::new(RequestIdGenerator::default()),
            agent_status,
            triggers: Arc::new(TriggerRegistry::new()),
        }
    }

    /// Share the trigger registry with the metaserver sidecar.
    #[must_use]
    pub fn with_trigger_registry(mut self, triggers: Arc<TriggerRegistry>) -> Self {
        self.triggers = triggers;
        self
    }

    /// Route one request (the binary calls this from its HTTP loop).
    #[must_use]
    pub fn handle(&self, request: &Request) -> Response {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/v1/models") => self.list_models(),
            ("POST", "/v1/chat/completions" | "/v1/completions") => self.handle_openai(request),
            ("POST", "/v1/responses") => self.handle_responses(request),
            ("POST", "/v1/messages") => self.handle_anthropic(request, true),
            ("POST", "/v1/messages/count_tokens") => self.handle_anthropic(request, false),
            ("GET" | "POST", "/agent-status") if self.settings.agent_status_enabled => {
                self.handle_agent_status(request)
            }
            (method, path) => {
                let agent_routes: &[crate::api_surface::Route] =
                    if self.settings.agent_status_enabled {
                        INFERENCE_AGENT_STATUS_ROUTES
                    } else {
                        &[]
                    };
                let known = INFERENCE_ROUTES
                    .iter()
                    .chain(agent_routes.iter())
                    .any(|route| route.path == path);
                if known {
                    Response::detail(405, format!("Method Not Allowed: {method} {path}"))
                } else {
                    Response::detail(404, "Not Found")
                }
            }
        }
    }

    /// Route one request and allow a streaming response.
    ///
    /// Non-streaming requests take exactly the [`Self::handle`] path, so their
    /// bytes are unchanged. Only an OpenAI request with `"stream": true` on a
    /// single-endpoint hybrid/union instance is relayed as SSE.
    #[must_use]
    pub fn handle_server(&self, request: &Request) -> ServerResponse {
        match self.try_streaming(request) {
            Some(streaming) => streaming,
            None => self.handle(request).into(),
        }
    }

    /// Streaming leg, when the request qualifies; `None` falls back to the
    /// regular JSON path (validation errors included).
    fn try_streaming(&self, request: &Request) -> Option<ServerResponse> {
        if request.method != "POST" {
            return None;
        }
        if !matches!(
            request.path.as_str(),
            "/v1/chat/completions" | "/v1/completions"
        ) {
            return None;
        }
        let mut body = match request.json_body() {
            Ok(Value::Object(map)) => Value::Object(map),
            _ => return None,
        };
        if body.get("stream").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        // Keep the reference validation mutations (dropped bad limits,
        // assistant tool-call `content: null`) identical to the JSON path.
        if validate_openai_request(&mut body).is_err() {
            return None;
        }
        let view = self.scheduler.view();
        let topology = view.topology(self.settings.hybrid_deploy, self.settings.fallback_enabled);
        if !self.available(&view, &topology) {
            return None;
        }
        match select_router_class(&topology) {
            Ok(selection) => match selection.class {
                RouterClass::PdHybrid => {
                    Some(self.dispatch_hybrid_streaming(&view, &topology, &request.path, &body))
                }
                // Handoff P/D streams from the decode leg. Trigger P/D still
                // uses the JSON path (its decode leg owns the SSE relay).
                RouterClass::UnifiedPd
                    if self.trigger_cluster(&view) == TriggerCluster::Handoff =>
                {
                    Some(self.dispatch_handoff_streaming(&view, &request.path, &body))
                }
                RouterClass::UnifiedPd => None,
            },
            Err(_) => None,
        }
    }

    #[must_use]
    pub fn list_models(&self) -> Response {
        let Some(model) = self.settings.model.as_ref() else {
            return Response::detail(
                503,
                "AIGW model configuration is not available. Please configure aigw in user_config.json.",
            );
        };
        let view = self.scheduler.view();
        let mut data = model.clone();
        data.insert(
            "p_instances_num".to_string(),
            Value::from(view.role_instances(PDRole::Prefill).len()),
        );
        data.insert(
            "d_instances_num".to_string(),
            Value::from(view.role_instances(PDRole::Decode).len()),
        );
        data.insert("created".to_string(), Value::from(self.settings.created));
        Response::json(
            200,
            &serde_json::json!({"object": "list", "data": [Value::Object(data)]}),
        )
    }

    fn handle_openai(&self, request: &Request) -> Response {
        let mut body = match request.json_body() {
            Ok(Value::Object(map)) => Value::Object(map),
            Ok(_) => {
                return Response::detail(500, "request body must be a JSON object");
            }
            Err(error) => return Response::detail(500, error),
        };
        if let Err(error) = validate_openai_request(&mut body) {
            return Response::detail(error.status, error.detail);
        }
        self.dispatch(request, &body)
    }

    /// `POST /v1/responses`: native Responses validation, then the shared
    /// router-class dispatch with the original API path.
    fn handle_responses(&self, request: &Request) -> Response {
        let body = match request.json_body() {
            Ok(Value::Object(map)) => Value::Object(map),
            Ok(_) => {
                return Response::detail(500, "request body must be a JSON object");
            }
            // `_handle_responses_request` maps malformed JSON to 400.
            Err(_) => return Response::detail(400, "Invalid JSON format"),
        };
        if let Err(error) = validate_responses_request(&body) {
            return Response::detail(error.status, error.detail);
        }
        self.dispatch(request, &body)
    }

    /// `POST /v1/messages` (`require_max_tokens`) and
    /// `POST /v1/messages/count_tokens` (no `max_tokens` requirement).
    fn handle_anthropic(&self, request: &Request, require_max_tokens: bool) -> Response {
        let body = match request.json_body() {
            Ok(Value::Object(map)) => Value::Object(map),
            Ok(_) => {
                return Response::detail(500, "request body must be a JSON object");
            }
            Err(error) => return Response::detail(500, error),
        };
        if let Err(error) = validate_anthropic_request(&body, require_max_tokens) {
            return Response::detail(error.status, error.detail);
        }
        self.dispatch(request, &body)
    }

    /// Availability gate, router-class selection and dispatch for one validated
    /// request body (`handle_request` after `__create_request_info`).
    fn dispatch(&self, request: &Request, body: &Value) -> Response {
        let view = self.scheduler.view();
        let topology = view.topology(self.settings.hybrid_deploy, self.settings.fallback_enabled);
        if !self.available(&view, &topology) {
            return Response::detail(503, "Service is not available");
        }
        let req_id = self.next_request_id();
        let api = request.path.clone();
        match select_router_class(&topology) {
            Ok(selection) => match selection.class {
                RouterClass::UnifiedPd => self.dispatch_unified(&view, &req_id, &api, body),
                RouterClass::PdHybrid => {
                    self.dispatch_hybrid(&view, &topology, &req_id, &api, body)
                }
            },
            Err(error) => Response::detail(503, error.detail),
        }
    }

    /// `POST|GET /agent-status` when `agent_status_config.enabled` is on.
    fn handle_agent_status(&self, request: &Request) -> Response {
        match request.method.as_str() {
            "POST" => self.agent_status_report(request),
            "GET" => self.agent_status_query(request),
            method => Response::detail(
                405,
                format!("Method Not Allowed: {method} {}", request.path),
            ),
        }
    }

    /// `_handle_agent_status_report`: structural errors are 400, field-level
    /// malformations are 200 with `applied=false` (never fails the sender).
    fn agent_status_report(&self, request: &Request) -> Response {
        let body = match request.json_body() {
            Ok(Value::Object(map)) => Value::Object(map),
            Ok(_) => return Response::detail(400, "Request body must be a JSON object"),
            Err(error) => return Response::detail(400, error),
        };
        let (Some(session), Some(status)) = (
            body.get("session").and_then(Value::as_object),
            body.get("agent_status").and_then(Value::as_object),
        ) else {
            return Response::detail(
                400,
                "Both 'session' and 'agent_status' must be JSON objects",
            );
        };
        let Some(session_id) = session
            .get("session_id")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        else {
            return Response::detail(400, "session.session_id is required");
        };
        // `get("epoch") is None` covers both an absent key and JSON null; a
        // malformed value is coerced to 0 exactly like `max(0, int(raw))`.
        let epoch = session
            .get("epoch")
            .filter(|value| !value.is_null())
            .map(python_epoch_value);
        let Some(hint) = parse_agent_status(status) else {
            return ordered_json_response(
                200,
                vec![
                    ("status", OrderedValue::String("ok".to_string())),
                    ("applied", OrderedValue::Bool(false)),
                    (
                        "reason",
                        OrderedValue::String("invalid_agent_status".to_string()),
                    ),
                ],
            );
        };
        let now_ms = current_time_ms();
        let transition = self
            .agent_status
            .lock()
            .expect("agent-status machine lock")
            .apply(
                session_id,
                &hint.state,
                hint.reason.as_deref(),
                hint.tools,
                hint.state_since_ms,
                epoch,
                now_ms,
            );
        agent_status_report_response(&transition)
    }

    /// `_handle_agent_status_query`: one session record, 404 when absent.
    fn agent_status_query(&self, request: &Request) -> Response {
        let Some(session_id) = request
            .query
            .get("session_id")
            .filter(|value| !value.is_empty())
        else {
            return Response::detail(400, "session_id query parameter is required");
        };
        let record = self
            .agent_status
            .lock()
            .expect("agent-status machine lock")
            .get(session_id, current_time_ms());
        match record {
            Some(record) => agent_status_record_response(&record),
            None => Response::detail(
                404,
                format!("No agent status record for session_id={session_id}"),
            ),
        }
    }

    /// `_is_available`: a decode-only pool is available only with co-location.
    fn available(&self, view: &SchedulerView, topology: &Topology) -> bool {
        let readiness = readiness_from_instances(view.instances().iter());
        if readiness == InstanceReadiness::OnlyDecode {
            return self.settings.fallback_enabled
                && motor_router::dispatch::has_decode_colocation_candidate(topology);
        }
        readiness.is_run(false)
    }

    fn dispatch_hybrid(
        &self,
        view: &SchedulerView,
        topology: &Topology,
        req_id: &str,
        api: &str,
        body: &Value,
    ) -> Response {
        let Some(role) = view.resolve_hybrid_role(topology, self.settings.fallback_enabled) else {
            return Response::detail(503, "No available instance for hybrid scheduling");
        };
        let Ok(payload) = serde_json::to_vec(body) else {
            return Response::detail(500, "failed to encode the engine request body");
        };
        let committed = committed_workload(role, body);
        let affinity_token_ids = self.prefill_affinity_token_ids(view, role, body);
        let mut excluded = std::collections::BTreeSet::new();
        let mut last = None;
        for _attempt in 0..=self.settings.max_retry {
            let Some(allocation) = self.scheduler.allocate_with_token_ids(
                role,
                committed,
                &excluded,
                affinity_token_ids.as_deref(),
            ) else {
                return last.unwrap_or_else(|| {
                    Response::detail(503, "No available instance for hybrid scheduling")
                });
            };
            excluded.insert((allocation.instance.id, allocation.endpoint.id));
            let result = self.engine.post(
                &endpoint_address(&allocation.endpoint),
                api,
                payload.clone(),
                self.settings.infer_timeout,
            );
            self.scheduler.release(&allocation);
            match result {
                Ok(response) if (200..300).contains(&response.status) => {
                    self.scheduler
                        .report_circuit_breaker(allocation.instance.id, true);
                    let mut parsed = match OrderedValue::from_slice(&response.body) {
                        Ok(value) => value,
                        Err(error) => {
                            return Response::detail(500, format!("invalid json response: {error}"))
                        }
                    };
                    if api.contains("chat") && is_completion_like_body(&parsed) {
                        adapt_completion_nonstream_to_chat(&mut parsed, req_id);
                    }
                    strip_nonstream_response_body_for_client(
                        &mut parsed,
                        client_expects_token_ids(body),
                    );
                    return json_response(200, &parsed);
                }
                Ok(response) if retryable_status(response.status) => {
                    self.scheduler
                        .report_circuit_breaker(allocation.instance.id, false);
                    last = Some(upstream_error_response(response));
                }
                Ok(response) => {
                    // A 4xx is deterministic for this request: retrying another
                    // engine cannot change the client outcome.
                    self.scheduler
                        .report_circuit_breaker(allocation.instance.id, true);
                    return upstream_error_response(response);
                }
                Err(error) => {
                    self.scheduler
                        .report_circuit_breaker(allocation.instance.id, false);
                    last = Some(transport_error_response(error));
                }
            }
        }
        last.unwrap_or_else(|| Response::detail(503, "No available instance for hybrid scheduling"))
    }

    fn dispatch_unified(
        &self,
        view: &SchedulerView,
        req_id: &str,
        api: &str,
        body: &Value,
    ) -> Response {
        match self.trigger_cluster(view) {
            TriggerCluster::Mixed => Response::detail(
                503,
                "Mixed vLLM handoff and layerwise/trigger P/D instances are not supported",
            ),
            TriggerCluster::Trigger => self.dispatch_trigger(view, req_id, api, body),
            TriggerCluster::Handoff => self.dispatch_handoff(view, req_id, api, body),
        }
    }

    /// Native handoff P/D (`unified_pd.py` `_run_handoff_completion_batch`):
    /// the prefill leg finishes with `max_tokens=1` and returns a KV handoff
    /// ticket; the decode leg replays the original request with that ticket.
    fn dispatch_handoff(
        &self,
        view: &SchedulerView,
        req_id: &str,
        api: &str,
        body: &Value,
    ) -> Response {
        let prefill = match self.prefill_leg(view, req_id, api, body) {
            Ok(prefill) => prefill,
            Err(response) => return response,
        };
        // The prefill ticket is fixed once the P leg completed; a retry only
        // re-allocates the decode pair and replays the same ticket.
        let mut excluded = BTreeSet::new();
        let mut last = None;
        for _attempt in 0..=self.settings.max_retry {
            let decode = match self.decode_leg(&prefill, req_id, api, body, &excluded) {
                Ok(decode) => decode,
                Err(response) => return last.unwrap_or(response),
            };
            let instance_id = decode.allocation.instance.id;
            excluded.insert((instance_id, decode.allocation.endpoint.id));
            let result = self.engine.post(
                &decode.address,
                &decode.request.api,
                decode.request.body.to_compact_string().into_bytes(),
                self.settings.infer_timeout,
            );
            self.scheduler.release(&decode.allocation);
            match result {
                Ok(response) if (200..300).contains(&response.status) => {
                    self.scheduler.report_circuit_breaker(instance_id, true);
                    let mut parsed = match OrderedValue::from_slice(&response.body) {
                        Ok(value) => value,
                        Err(error) => {
                            return Response::detail(500, format!("invalid json response: {error}"))
                        }
                    };
                    for field in prefill.adapter.internal_response_fields() {
                        parsed.remove(field);
                    }
                    if api.contains("chat") && is_completion_like_body(&parsed) {
                        adapt_completion_nonstream_to_chat(&mut parsed, req_id);
                    }
                    strip_nonstream_response_body_for_client(
                        &mut parsed,
                        client_expects_token_ids(body),
                    );
                    return json_response(200, &parsed);
                }
                Ok(response) if retryable_status(response.status) => {
                    self.scheduler.report_circuit_breaker(instance_id, false);
                    last = Some(upstream_error_response(response));
                }
                Ok(response) => {
                    // A 4xx is deterministic for this request: retrying another
                    // engine cannot change the client outcome.
                    self.scheduler.report_circuit_breaker(instance_id, true);
                    return upstream_error_response(response);
                }
                Err(error) => {
                    self.scheduler.report_circuit_breaker(instance_id, false);
                    last = Some(transport_error_response(error));
                }
            }
        }
        last.unwrap_or_else(|| Response::detail(503, "No available instance for role decode"))
    }

    /// Streaming handoff: the prefill leg stays synchronous (it only produces
    /// the ticket); the decode leg is relayed as SSE.
    fn dispatch_handoff_streaming(
        &self,
        view: &SchedulerView,
        api: &str,
        body: &Value,
    ) -> ServerResponse {
        let req_id = self.next_request_id();
        let prefill = match self.prefill_leg(view, &req_id, api, body) {
            Ok(prefill) => prefill,
            Err(response) => return response.into(),
        };
        let keep_token_ids = client_expects_token_ids(body);
        let mut excluded = BTreeSet::new();
        let mut last = None;
        for _attempt in 0..=self.settings.max_retry {
            let decode = match self.decode_leg(&prefill, &req_id, api, body, &excluded) {
                Ok(decode) => decode,
                Err(response) => return last.unwrap_or(response).into(),
            };
            let instance_id = decode.allocation.instance.id;
            excluded.insert((instance_id, decode.allocation.endpoint.id));
            let stream = match self.engine.post_stream(
                &decode.address,
                &decode.request.api,
                decode.request.body.to_compact_string().into_bytes(),
                self.settings.infer_timeout,
            ) {
                Ok(stream) => stream,
                Err(error) => {
                    self.scheduler.report_circuit_breaker(instance_id, false);
                    self.scheduler.release(&decode.allocation);
                    last = Some(transport_error_response(error));
                    continue;
                }
            };
            if !(200..300).contains(&stream.status) {
                let retryable = retryable_status(stream.status);
                self.scheduler
                    .report_circuit_breaker(instance_id, !retryable);
                self.scheduler.release(&decode.allocation);
                let EngineStream {
                    status,
                    headers,
                    body,
                } = stream;
                let mut collected = Vec::new();
                let _ = body
                    .take(MAX_UPSTREAM_ERROR_BODY)
                    .read_to_end(&mut collected);
                let response = upstream_error_response(EngineResponse {
                    status,
                    headers,
                    body: collected,
                });
                if retryable {
                    last = Some(response);
                    continue;
                }
                return response.into();
            }
            self.scheduler.report_circuit_breaker(instance_id, true);
            let EngineStream { body, .. } = stream;
            let scheduler = Arc::clone(&self.scheduler);
            let allocation = decode.allocation;
            return ServerResponse::Streaming(StreamingResponse::new(
                200,
                "text/event-stream",
                Box::new(move |writer: &mut dyn Write| {
                    let reader = SseTransformReader::new(body, keep_token_ids);
                    let result = relay_engine_body(Box::new(reader), writer);
                    // Every path (success, upstream error, client disconnect)
                    // ends here, so the decode ledger commit is released once.
                    scheduler.release(&allocation);
                    result
                }),
            ));
        }
        last.unwrap_or_else(|| Response::detail(503, "No available instance for role decode"))
            .into()
    }

    /// Prefill leg: allocate a prefill instance, force a one-token synchronous
    /// generation and keep the ticket for the decode leg.
    ///
    /// The allocation uses the configured prefill policy (KV-cache affinity
    /// when enabled) and commits to the shared workload ledger. Retryable
    /// failures release the pair, report the circuit breaker and re-allocate
    /// another one; each attempt produces its own ticket.
    fn prefill_leg(
        &self,
        view: &SchedulerView,
        req_id: &str,
        api: &str,
        body: &Value,
    ) -> Result<HandoffPrefill, Response> {
        let committed = committed_workload(PDRole::Prefill, body);
        // Tokenization runs once: every retry ranks the same prompt.
        let token_ids = self.prefill_affinity_token_ids(view, PDRole::Prefill, body);
        let mut excluded = BTreeSet::new();
        let mut last = None;
        for _attempt in 0..=self.settings.max_retry {
            let Some(allocation) = self.scheduler.allocate_with_token_ids(
                PDRole::Prefill,
                committed,
                &excluded,
                token_ids.as_deref(),
            ) else {
                return Err(last.unwrap_or_else(|| {
                    Response::detail(503, "No available instance for role prefill")
                }));
            };
            excluded.insert((allocation.instance.id, allocation.endpoint.id));
            let result = self.prefill_attempt(&allocation, req_id, api, body);
            // The P leg is finished with the ticket; release before the decode
            // leg commits its own allocation.
            self.scheduler.release(&allocation);
            match result {
                Ok(prefill) => {
                    self.scheduler
                        .report_circuit_breaker(allocation.instance.id, true);
                    return Ok(prefill);
                }
                Err(LegAttempt::Retry(response)) => {
                    self.scheduler
                        .report_circuit_breaker(allocation.instance.id, false);
                    last = Some(response);
                }
                Err(LegAttempt::Fatal(response)) => {
                    self.scheduler
                        .report_circuit_breaker(allocation.instance.id, true);
                    return Err(response);
                }
            }
        }
        Err(last.unwrap_or_else(|| Response::detail(503, "No available instance for role prefill")))
    }

    /// One prefill attempt against an allocated `(instance, endpoint)` pair.
    fn prefill_attempt(
        &self,
        allocation: &Allocation,
        req_id: &str,
        api: &str,
        body: &Value,
    ) -> Result<HandoffPrefill, LegAttempt> {
        let instance = &allocation.instance;
        let Some(adapter) = instance
            .engine_type
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .and_then(|engine| Adapter::from_engine_type(&engine))
        else {
            return Err(LegAttempt::Fatal(Response::detail(
                500,
                format!(
                    "Unsupported native engine type for P/D coordination: {:?}",
                    instance.engine_type
                ),
            )));
        };
        let ordered = OrderedValue::parse_str(
            &serde_json::to_string(body).expect("a JSON value always serializes"),
        )
        .map_err(|error| {
            LegAttempt::Fatal(Response::detail(
                500,
                format!("failed to encode the engine request: {error}"),
            ))
        })?;
        let context = LegContext {
            engine_request_id: req_id.to_string(),
            pair_id: req_id.to_string(),
            attempt_seq: 1,
            api: api.trim_start_matches('/').to_string(),
            endpoint: engine_endpoint_metadata(&allocation.endpoint),
            peer_endpoint: None,
        };
        let request = adapter
            .build_prefill_request(&ordered, &context)
            .map_err(|error| LegAttempt::Fatal(Response::detail(502, error.to_string())))?;
        let response = self
            .engine
            .post(
                &endpoint_address(&allocation.endpoint),
                &request.api,
                request.body.to_compact_string().into_bytes(),
                self.settings.infer_timeout,
            )
            .map_err(|error| LegAttempt::Retry(transport_error_response(error)))?;
        if !(200..300).contains(&response.status) {
            let retryable = retryable_status(response.status);
            let response = upstream_error_response(response);
            return Err(if retryable {
                LegAttempt::Retry(response)
            } else {
                LegAttempt::Fatal(response)
            });
        }
        let parsed = OrderedValue::from_slice(&response.body).map_err(|error| {
            LegAttempt::Fatal(Response::detail(
                500,
                format!("invalid json response: {error}"),
            ))
        })?;
        let metadata = adapter
            .parse_prefill_response(&parsed)
            .map_err(|error| LegAttempt::Fatal(Response::detail(502, error.to_string())))?;
        Ok(HandoffPrefill {
            adapter,
            request: ordered,
            metadata,
            endpoint: context.endpoint,
        })
    }

    /// Decode leg: allocate a decode instance after prefill finished and build
    /// the request carrying the handoff ticket.
    ///
    /// The caller releases [`HandoffDecode::allocation`] once the response (or
    /// stream) is done. Retries call this again with the same prefill ticket
    /// and an `excluded` set holding the pairs already attempted.
    fn decode_leg(
        &self,
        prefill: &HandoffPrefill,
        req_id: &str,
        api: &str,
        body: &Value,
        excluded: &BTreeSet<(i64, i64)>,
    ) -> Result<HandoffDecode, Response> {
        let committed = committed_workload(PDRole::Decode, body);
        let Some(allocation) = self.scheduler.allocate(PDRole::Decode, committed, excluded) else {
            return Err(Response::detail(
                503,
                "No available instance for role decode",
            ));
        };
        let context = LegContext {
            engine_request_id: req_id.to_string(),
            pair_id: req_id.to_string(),
            attempt_seq: 1,
            api: api.trim_start_matches('/').to_string(),
            endpoint: engine_endpoint_metadata(&allocation.endpoint),
            peer_endpoint: Some(prefill.endpoint.clone()),
        };
        let request = match prefill.adapter.build_decode_request(
            &prefill.request,
            &context,
            Some(&prefill.metadata),
        ) {
            Ok(request) => request,
            Err(error) => {
                // No engine request was sent; the ledger commit must not leak.
                self.scheduler.release(&allocation);
                return Err(Response::detail(502, error.to_string()));
            }
        };
        Ok(HandoffDecode {
            address: endpoint_address(&allocation.endpoint),
            allocation,
            request,
        })
    }

    /// `_detect_vllm_trigger_cluster` over the unblocked vLLM instances.
    fn trigger_cluster(&self, view: &SchedulerView) -> TriggerCluster {
        let mut plans: BTreeSet<&'static str> = BTreeSet::new();
        for role in [PDRole::Prefill, PDRole::Decode] {
            for instance in view.role_instances(role) {
                if view.blocked().contains(&instance.id) {
                    continue;
                }
                let engine = instance
                    .engine_type
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase();
                if engine != "vllm" {
                    continue;
                }
                if instance
                    .dispatch_capabilities
                    .iter()
                    .any(|capability| capability == TRIGGER_CAPABILITY)
                {
                    plans.insert(TRIGGER_CAPABILITY);
                } else {
                    plans.insert(HANDOFF_CAPABILITY);
                }
            }
        }
        if plans.is_empty() {
            return TriggerCluster::Handoff;
        }
        if plans.len() > 1 {
            return TriggerCluster::Mixed;
        }
        if plans.contains(TRIGGER_CAPABILITY) {
            TriggerCluster::Trigger
        } else {
            TriggerCluster::Handoff
        }
    }

    fn dispatch_trigger(
        &self,
        _view: &SchedulerView,
        req_id: &str,
        api: &str,
        body: &Value,
    ) -> Response {
        let port = match ensure_trigger_metaserver(self.settings.worker_metaserver_port) {
            Ok(port) => port,
            Err(detail) => return Response::detail(503, detail),
        };
        let metaserver_url = match trigger_metaserver_url(&self.settings.metaserver_host, port, 1) {
            Ok(url) => url,
            Err(detail) => return Response::detail(503, detail),
        };
        let ordered = match OrderedValue::parse_str(
            &serde_json::to_string(body).expect("a JSON value always serializes"),
        ) {
            Ok(value) => value,
            Err(error) => {
                return Response::detail(
                    500,
                    format!("failed to encode the engine request: {error}"),
                );
            }
        };
        // The decode engine calls back into the sidecar while this POST is in
        // flight; register before sending so the callback can find the attempt.
        self.triggers.insert(TriggerRequest::new(
            req_id.to_string(),
            ordered.clone(),
            api.to_string(),
        ));
        let committed = committed_workload(PDRole::Decode, body);
        let mut excluded = BTreeSet::new();
        let mut last = None;
        for _attempt in 0..=self.settings.max_retry {
            let Some(allocation) = self
                .scheduler
                .allocate(PDRole::Decode, committed, &excluded)
            else {
                self.triggers.mark_done(req_id);
                return last.unwrap_or_else(|| {
                    Response::detail(
                        503,
                        "Trigger P/D requires a decode instance; cluster detection and allocated \
                         instance capabilities are inconsistent",
                    )
                });
            };
            excluded.insert((allocation.instance.id, allocation.endpoint.id));
            let Some(adapter) = Adapter::from_engine_type(
                allocation
                    .instance
                    .engine_type
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase()
                    .as_str(),
            ) else {
                self.scheduler.release(&allocation);
                self.triggers.mark_done(req_id);
                return Response::detail(
                    500,
                    format!(
                        "Unsupported native engine type for P/D coordination: {:?}",
                        allocation.instance.engine_type
                    ),
                );
            };
            let context = LegContext {
                engine_request_id: req_id.to_string(),
                pair_id: req_id.to_string(),
                attempt_seq: 1,
                api: api.trim_start_matches('/').to_string(),
                endpoint: engine_endpoint_metadata(&allocation.endpoint),
                peer_endpoint: None,
            };
            let request =
                match adapter.build_trigger_decode_request(&ordered, &context, &metaserver_url) {
                    Ok(request) => request,
                    Err(error) => {
                        self.scheduler.release(&allocation);
                        self.triggers.mark_done(req_id);
                        return Response::detail(500, error.to_string());
                    }
                };
            let instance_id = allocation.instance.id;
            let result = self.engine.post(
                &endpoint_address(&allocation.endpoint),
                &request.api,
                request.body.to_compact_string().into_bytes(),
                self.settings.infer_timeout,
            );
            self.scheduler.release(&allocation);
            match result {
                Ok(response) if (200..300).contains(&response.status) => {
                    self.scheduler.report_circuit_breaker(instance_id, true);
                    self.triggers.mark_done(req_id);
                    let mut parsed = match OrderedValue::from_slice(&response.body) {
                        Ok(value) => value,
                        Err(error) => {
                            return Response::detail(500, format!("invalid json response: {error}"))
                        }
                    };
                    for field in adapter.internal_response_fields() {
                        parsed.remove(field);
                    }
                    if api.contains("chat") && is_completion_like_body(&parsed) {
                        adapt_completion_nonstream_to_chat(&mut parsed, req_id);
                    }
                    strip_nonstream_response_body_for_client(
                        &mut parsed,
                        client_expects_token_ids(body),
                    );
                    return json_response(200, &parsed);
                }
                Ok(response) if retryable_status(response.status) => {
                    self.scheduler.report_circuit_breaker(instance_id, false);
                    last = Some(upstream_error_response(response));
                }
                Ok(response) => {
                    self.scheduler.report_circuit_breaker(instance_id, true);
                    self.triggers.mark_done(req_id);
                    return upstream_error_response(response);
                }
                Err(error) => {
                    self.scheduler.report_circuit_breaker(instance_id, false);
                    last = Some(transport_error_response(error));
                }
            }
        }
        self.triggers.mark_done(req_id);
        last.unwrap_or_else(|| Response::detail(503, "No available instance for role decode"))
    }

    /// Streaming variant of [`Self::dispatch_hybrid`].
    ///
    /// The upstream head is read before anything is sent downstream: a
    /// transport failure or a non-2xx status still goes through the existing
    /// JSON error matrix. On 2xx the body is relayed chunk by chunk and each
    /// chunk is flushed immediately.
    fn dispatch_hybrid_streaming(
        &self,
        view: &SchedulerView,
        topology: &Topology,
        api: &str,
        body: &Value,
    ) -> ServerResponse {
        let Some(role) = view.resolve_hybrid_role(topology, self.settings.fallback_enabled) else {
            return Response::detail(503, "No available instance for hybrid scheduling").into();
        };
        let Ok(payload) = serde_json::to_vec(body) else {
            return Response::detail(500, "failed to encode the engine request body").into();
        };
        let committed = committed_workload(role, body);
        let affinity_token_ids = self.prefill_affinity_token_ids(view, role, body);
        let excluded = std::collections::BTreeSet::new();
        let Some(allocation) = self.scheduler.allocate_with_token_ids(
            role,
            committed,
            &excluded,
            affinity_token_ids.as_deref(),
        ) else {
            return Response::detail(503, "No available instance for hybrid scheduling").into();
        };
        let stream = match self.engine.post_stream(
            &endpoint_address(&allocation.endpoint),
            api,
            payload,
            self.settings.infer_timeout,
        ) {
            Ok(stream) => stream,
            Err(error) => {
                self.scheduler
                    .report_circuit_breaker(allocation.instance.id, false);
                self.scheduler.release(&allocation);
                return transport_error_response(error).into();
            }
        };
        if !(200..300).contains(&stream.status) {
            self.scheduler
                .report_circuit_breaker(allocation.instance.id, false);
            self.scheduler.release(&allocation);
            let EngineStream {
                status,
                headers,
                body,
            } = stream;
            let mut collected = Vec::new();
            let _ = body
                .take(MAX_UPSTREAM_ERROR_BODY)
                .read_to_end(&mut collected);
            return upstream_error_response(EngineResponse {
                status,
                headers,
                body: collected,
            })
            .into();
        }
        self.scheduler
            .report_circuit_breaker(allocation.instance.id, true);
        let keep_token_ids = client_expects_token_ids(body);
        let EngineStream { body, .. } = stream;
        let scheduler = Arc::clone(&self.scheduler);
        ServerResponse::Streaming(StreamingResponse::new(
            200,
            "text/event-stream",
            Box::new(move |writer: &mut dyn Write| {
                let reader = SseTransformReader::new(body, keep_token_ids);
                let result = relay_engine_body(Box::new(reader), writer);
                // Every path (success, upstream error, client disconnect) ends
                // here, so the ledger commit is always released exactly once.
                scheduler.release(&allocation);
                result
            }),
        ))
    }

    /// Engine prompt token ids for prefill KV-cache-affinity ranking.
    ///
    /// Tokenization goes through the engine's own `/tokenize` endpoint so the
    /// ids the conductor matches are the ids the selected engine will prefill
    /// (a real tokenizer path, not a placeholder hash). Any failure returns
    /// `None`; affinity then falls back to load balance and the request still
    /// runs.
    fn prefill_affinity_token_ids(
        &self,
        view: &SchedulerView,
        role: PDRole,
        body: &Value,
    ) -> Option<Vec<i64>> {
        if role != PDRole::Prefill || !self.scheduler.prefill_affinity_enabled() {
            return None;
        }
        let payload = tokenize_request_payload(body)?;
        let address = affinity_tokenizer_address(view)?;
        let response = self
            .engine
            .post(
                &address,
                "/tokenize",
                payload.to_string().into_bytes(),
                AFFINITY_TOKENIZE_TIMEOUT,
            )
            .ok()?;
        if !(200..300).contains(&response.status) {
            return None;
        }
        let parsed: Value = serde_json::from_slice(&response.body).ok()?;
        let tokens = parsed
            .get("tokens")
            .or_else(|| parsed.get("token_ids"))?
            .as_array()?;
        let ids: Vec<i64> = tokens
            .iter()
            .map(Value::as_i64)
            .collect::<Option<Vec<i64>>>()?;
        (!ids.is_empty()).then_some(ids)
    }

    fn next_request_id(&self) -> String {
        let now_us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| i64::try_from(elapsed.as_micros()).unwrap_or(i64::MAX))
            .unwrap_or_default();
        let mut generator = self.ids.lock().expect("request-id generator lock");
        generator.generate(now_us, &request_suffix())
    }
}

/// `calculate_demand_workload` for the roles the hybrid path can pick.
///
/// The reference prefill/union branch falls back to `req_len / 4 * 0.0345 +
/// 120.0745` when no tokenizer ids are cached and the decode branch uses
/// `req_len` itself. `req_len` is the serialized request length; both formulas
/// are the frozen legacy heuristics, so the workload-SHM ledger commits the
/// same magnitude the Python worker would.
fn committed_workload(role: PDRole, body: &Value) -> f64 {
    let request_len = serde_json::to_vec(body).map_or(0, |raw| raw.len()) as f64;
    match role {
        PDRole::Encode => 0.0,
        PDRole::Prefill | PDRole::Union => request_len / 4.0 * 0.0345 + 120.0745,
        PDRole::Decode => request_len,
    }
}

/// Per-request timeout for the affinity `/tokenize` call (Python uses 3 s).
const AFFINITY_TOKENIZE_TIMEOUT: Duration = Duration::from_secs(3);

/// `/tokenize` body for one inference request.
///
/// Chat requests go through the engine's chat template (`messages`), matching
/// what the engine later prefills; completion requests send the prompt. An
/// unsupported shape returns `None` (affinity falls back to load balance).
fn tokenize_request_payload(body: &Value) -> Option<Value> {
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        if !messages.is_empty() {
            return Some(serde_json::json!({
                "model": model,
                "messages": messages,
                "add_generation_prompt": true,
            }));
        }
    }
    match body.get("prompt") {
        Some(Value::String(prompt)) => Some(serde_json::json!({"model": model, "prompt": prompt})),
        Some(Value::Array(ids)) => {
            let ids: Vec<i64> = ids
                .iter()
                .map(Value::as_i64)
                .collect::<Option<Vec<i64>>>()?;
            Some(serde_json::json!({"model": model, "prompt": ids}))
        }
        _ => None,
    }
}

/// Engine that tokenizes for the affinity query.
///
/// Every engine of the deployment shares one tokenizer, so any unblocked
/// prefill (or union) endpoint can answer `/tokenize` before the conductor
/// query and the final selection happen.
fn affinity_tokenizer_address(view: &SchedulerView) -> Option<String> {
    for role in [PDRole::Prefill, PDRole::Union] {
        for instance in view.role_instances(role) {
            if view.blocked().contains(&instance.id) {
                continue;
            }
            if let Some(endpoint) = instance
                .endpoints
                .values()
                .flat_map(|by_id| by_id.values())
                .min_by_key(|endpoint| endpoint.id)
            {
                return Some(endpoint_address(endpoint));
            }
        }
    }
    None
}

/// Whether one engine status is worth another attempt on a different pair.
fn retryable_status(status: u16) -> bool {
    status >= 500 || status == 429
}

/// One validated `agent_status` event (`AgentStatusHint.model_validate`).
struct AgentStatusEvent {
    /// Canonical state after the deprecated alias mapping.
    state: String,
    /// Optional state reason.
    reason: Option<String>,
    /// Tools awaited while paused, already `model_dump(exclude_none=True)`.
    tools: Vec<Value>,
    /// Client-reported entry timestamp (unix ms).
    state_since_ms: Option<i64>,
}

/// Parse the `agent_status` object; `None` is the reference's `ValidationError`
/// path (the caller answers 200 with `applied=false`).
fn parse_agent_status(object: &Map<String, Value>) -> Option<AgentStatusEvent> {
    let raw_state = object.get("state")?;
    // Pydantic coerces `str(value)` before the membership check, so only a
    // string can ever be a canonical state.
    let state = raw_state.as_str()?;
    let state = match state {
        "tool" | "suspend" => "pause",
        other => other,
    };
    if !matches!(state, "pause" | "resume" | "running" | "finalize") {
        return None;
    }
    let reason = match object.get("reason") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return None,
    };
    let state_since_ms = match object.get("state_since_ms") {
        None | Some(Value::Null) => None,
        Some(value) => finite_int_value(value),
    };
    let tools = match object.get("tools") {
        None => Vec::new(),
        Some(Value::Array(items)) => {
            let mut tools = Vec::with_capacity(items.len());
            for item in items {
                tools.push(agent_status_tool(item)?);
            }
            tools
        }
        Some(_) => return None,
    };
    Some(AgentStatusEvent {
        state: state.to_string(),
        reason,
        tools,
        state_since_ms,
    })
}

/// `AgentStatusTool.model_dump(exclude_none=True)` for one list item.
fn agent_status_tool(item: &Value) -> Option<Value> {
    let object = item.as_object()?;
    let mut tool = Map::new();
    for field in ["name", "call_id", "child_session_id"] {
        match object.get(field) {
            None | Some(Value::Null) => {}
            Some(Value::String(text)) => {
                tool.insert(field.to_string(), Value::String(text.clone()));
            }
            Some(_) => return None,
        }
    }
    Some(Value::Object(tool))
}

/// `_finite_int(value, ...)`: tolerant int conversion, `None` on failure.
fn finite_int_value(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => number.as_i64().or_else(|| {
            number
                .as_f64()
                .filter(|value| value.is_finite())
                .map(|value| value as i64)
        }),
        Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// `max(0, int(raw_epoch))` with conversion failures mapped to 0.
fn python_epoch_value(value: &Value) -> i64 {
    finite_int_value(value).unwrap_or_default().max(0)
}

fn current_time_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}

/// A `Response` whose JSON body keeps the reference `dict` insertion order.
fn ordered_json_response(status: u16, entries: Vec<(&str, OrderedValue)>) -> Response {
    let body = OrderedValue::object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    );
    Response {
        status,
        headers: Vec::new(),
        content_type: "application/json".to_string(),
        body: body.to_compact_string().into_bytes(),
    }
}

fn ordered_opt_string(value: Option<&str>) -> OrderedValue {
    value.map_or(OrderedValue::Null, |text| {
        OrderedValue::String(text.to_string())
    })
}

/// `_handle_agent_status_report` success body: status, applied, reason, state,
/// previous_state.
fn agent_status_report_response(transition: &AgentSessionTransition) -> Response {
    ordered_json_response(
        200,
        vec![
            ("status", OrderedValue::String("ok".to_string())),
            ("applied", OrderedValue::Bool(transition.applied)),
            (
                "reason",
                OrderedValue::String(transition.reason.as_str().to_string()),
            ),
            ("state", OrderedValue::String(transition.state.clone())),
            (
                "previous_state",
                ordered_opt_string(transition.previous_state.as_deref()),
            ),
        ],
    )
}

/// `AgentSessionRecord.to_dict()` in the reference field order.
fn agent_status_record_response(record: &AgentSessionRecord) -> Response {
    let tools = OrderedValue::Array(
        record
            .tools
            .iter()
            .map(ordered_tool)
            .collect::<Vec<OrderedValue>>(),
    );
    ordered_json_response(
        200,
        vec![
            ("state", OrderedValue::String(record.state.clone())),
            ("reason", ordered_opt_string(record.reason.as_deref())),
            ("tools", tools),
            (
                "state_since_ms",
                record.state_since_ms.map_or(OrderedValue::Null, |value| {
                    OrderedValue::Number(value.into())
                }),
            ),
            ("epoch", OrderedValue::Number(record.epoch.into())),
            (
                "finalized_epoch",
                record.finalized_epoch.map_or(OrderedValue::Null, |value| {
                    OrderedValue::Number(value.into())
                }),
            ),
            (
                "updated_at_ms",
                OrderedValue::Number(record.updated_at_ms.into()),
            ),
            (
                "transition_count",
                OrderedValue::Number(record.transition_count.into()),
            ),
        ],
    )
}

/// One stored tool record in `AgentStatusTool` field order.
fn ordered_tool(tool: &Value) -> OrderedValue {
    let Some(object) = tool.as_object() else {
        return OrderedValue::Null;
    };
    let mut entries = Vec::new();
    for field in ["name", "call_id", "child_session_id"] {
        if let Some(Value::String(text)) = object.get(field) {
            entries.push((field.to_string(), OrderedValue::String(text.clone())));
        }
    }
    OrderedValue::Object(entries)
}

/// One completed handoff prefill leg.
struct HandoffPrefill {
    /// Adapter for both legs (the decode instance must use the same engine).
    adapter: Adapter,
    /// Client body as an ordered JSON value (the decode leg rebuilds from it).
    request: OrderedValue,
    /// KV handoff ticket and usage returned by the prefill engine.
    metadata: PrefillMetadata,
    /// Prefill endpoint metadata (SGLang decode needs the peer address).
    endpoint: EngineEndpointMetadata,
}

/// One allocated decode leg ready for its engine POST.
struct HandoffDecode {
    /// Address of the allocated decode endpoint.
    address: String,
    /// Ledger commit the caller releases once the attempt finishes.
    allocation: Allocation,
    /// Request carrying the prefill handoff ticket.
    request: EngineRequest,
}

/// Outcome of one handoff leg attempt.
enum LegAttempt {
    /// Transient failure: another `(instance, endpoint)` pair may succeed.
    Retry(Response),
    /// Deterministic failure: return the response unchanged.
    Fatal(Response),
}

/// Engine endpoint description used by the PD leg builders.
fn engine_endpoint_metadata(endpoint: &Endpoint) -> EngineEndpointMetadata {
    EngineEndpointMetadata {
        host: endpoint.ip.clone(),
        bootstrap_port: endpoint.bootstrap_port.map(i64::from),
    }
}

/// Outcome of `_detect_vllm_trigger_cluster`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TriggerCluster {
    Trigger,
    Handoff,
    Mixed,
}

fn request_suffix() -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or_default();
    let mut hash = nanos.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ sequence.wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ u64::from(std::process::id());
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    hash ^= hash >> 33;
    format!("{:08x}", hash & 0xFFFF_FFFF)
}

pub(crate) fn json_response(status: u16, body: &OrderedValue) -> Response {
    Response {
        status,
        headers: Vec::new(),
        content_type: "application/json".to_string(),
        body: body.to_compact_string().into_bytes(),
    }
}

fn rendered_response(rendered: RenderedResponse) -> Response {
    let mut headers = Vec::new();
    let mut content_type = "application/json".to_string();
    for (name, value) in rendered.headers {
        if name.eq_ignore_ascii_case("content-type") {
            content_type = value;
        } else {
            headers.push((name, value));
        }
    }
    Response {
        status: rendered.status_code,
        headers,
        content_type,
        body: rendered.body,
    }
}

/// Upper bound for buffering a non-2xx upstream body into the JSON error
/// matrix (error payloads are small; this only guards a misbehaving engine).
const MAX_UPSTREAM_ERROR_BODY: u64 = 1024 * 1024;

/// SSE reader that applies the reference's per-frame client transforms.
///
/// The Python inference worker parses every `data:` frame, strips the
/// token-id fields and re-encodes it before it reaches the client
/// (`strip_stream_chunk_bytes_for_client`). Relaying raw bytes skips that work
/// and also leaks `token_ids`/`prompt_token_ids` to clients that did not ask
/// for them, so the streaming leg goes through the same transform here.
struct SseTransformReader {
    inner: Box<dyn Read + Send>,
    pending: Vec<u8>,
    output: Vec<u8>,
    output_pos: usize,
    client_return_token_ids: bool,
    eof: bool,
}

impl SseTransformReader {
    fn new(inner: Box<dyn Read + Send>, client_return_token_ids: bool) -> Self {
        Self {
            inner,
            pending: Vec::new(),
            output: Vec::new(),
            output_pos: 0,
            client_return_token_ids,
            eof: false,
        }
    }

    /// Byte offset just past the first SSE frame delimiter (`\n\n` or
    /// `\r\n\r\n`), if the buffer already holds a complete frame.
    fn frame_end(buffer: &[u8]) -> Option<usize> {
        let lf = buffer
            .windows(2)
            .position(|pair| pair == b"\n\n")
            .map(|p| p + 2);
        let crlf = buffer
            .windows(4)
            .position(|pair| pair == b"\r\n\r\n")
            .map(|p| p + 4);
        match (lf, crlf) {
            (Some(left), Some(right)) => Some(left.min(right)),
            (Some(end), None) | (None, Some(end)) => Some(end),
            (None, None) => None,
        }
    }

    fn transform_frame(&mut self, frame: &[u8]) {
        let transformed = strip_stream_chunk_bytes_for_client(frame, self.client_return_token_ids);
        self.output.extend_from_slice(&transformed);
    }
}

impl Read for SseTransformReader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.output_pos < self.output.len() {
                let available = self.output.len() - self.output_pos;
                let count = available.min(buffer.len());
                buffer[..count]
                    .copy_from_slice(&self.output[self.output_pos..self.output_pos + count]);
                self.output_pos += count;
                if self.output_pos == self.output.len() {
                    self.output.clear();
                    self.output_pos = 0;
                }
                return Ok(count);
            }
            if self.eof {
                return Ok(0);
            }
            if let Some(end) = Self::frame_end(&self.pending) {
                let frame: Vec<u8> = self.pending.drain(..end).collect();
                self.transform_frame(&frame);
                continue;
            }
            let mut chunk = [0u8; 8192];
            let read = self.inner.read(&mut chunk)?;
            if read == 0 {
                self.eof = true;
                if !self.pending.is_empty() {
                    let frame = std::mem::take(&mut self.pending);
                    self.transform_frame(&frame);
                }
                continue;
            }
            self.pending.extend_from_slice(&chunk[..read]);
        }
    }
}

/// Forward each upstream read to the downstream writer and flush it at once.
///
/// A failed write means the client is gone: returning drops the upstream body
/// reader, which closes the engine connection. Upstream compute is not
/// cancelled (best effort, per the streaming contract).
fn relay_engine_body(
    mut body: Box<dyn Read + Send>,
    writer: &mut dyn Write,
) -> std::io::Result<()> {
    let mut buffer = [0u8; 8192];
    loop {
        match body.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => {
                writer.write_all(&buffer[..read])?;
                writer.flush()?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}

pub(crate) fn upstream_error_response(response: EngineResponse) -> Response {
    let error = UpstreamHttpError::from_response(
        response.status,
        response
            .headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str())),
        response.body,
        "non-stream",
        false,
    );
    rendered_response(render_upstream_error(&error))
}

fn transport_error_response(error: EngineTransportError) -> Response {
    let kind = match &error {
        EngineTransportError::Timeout(_) => TransportKind::ReadTimeout,
        EngineTransportError::Connect(_) => TransportKind::ConnectError,
        EngineTransportError::Protocol(_) => TransportKind::RemoteProtocolError,
    };
    rendered_response(render_transport_error(&TransportError {
        kind,
        message: error.message().to_string(),
    }))
}

/// Convenience: wrap a fixed instance list as a [`SchedulingPort`].
#[derive(Debug, Clone, Default)]
pub struct StaticScheduler {
    view: SchedulerView,
}

impl StaticScheduler {
    /// Port over a fixed snapshot.
    #[must_use]
    pub fn new(view: SchedulerView) -> Self {
        Self { view }
    }
}

impl SchedulingPort for StaticScheduler {
    fn view(&self) -> SchedulerView {
        self.view.clone()
    }
}

#[cfg(test)]
mod sse_transform_tests {
    use super::*;

    /// Reader that hands out its bytes in fixed-size pieces, so frame
    /// boundaries fall across reads.
    struct Chunked {
        data: Vec<u8>,
        position: usize,
        step: usize,
    }

    impl Chunked {
        fn new(data: &[u8], step: usize) -> Self {
            Self {
                data: data.to_vec(),
                position: 0,
                step,
            }
        }
    }

    impl Read for Chunked {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let remaining = self.data.len() - self.position;
            let count = remaining.min(self.step).min(buffer.len());
            buffer[..count].copy_from_slice(&self.data[self.position..self.position + count]);
            self.position += count;
            Ok(count)
        }
    }

    fn collect(reader: &mut impl Read) -> Vec<u8> {
        let mut out = Vec::new();
        reader.read_to_end(&mut out).expect("read");
        out
    }

    fn data_lines(raw: &[u8]) -> Vec<String> {
        String::from_utf8_lossy(raw)
            .lines()
            .filter(|line| line.starts_with("data:"))
            .map(|line| line["data:".len()..].trim().to_string())
            .collect()
    }

    const FRAME: &str =
        "data: {\"choices\":[{\"index\":0,\"token_ids\":[7,8],\"delta\":{\"content\":\"a\"}}]}\n\n";

    #[test]
    fn strips_token_ids_from_frames_split_across_reads() {
        let mut input = String::from(FRAME);
        input.push_str("data: [DONE]\n\n");
        let mut reader =
            SseTransformReader::new(Box::new(Chunked::new(input.as_bytes(), 5)), false);
        let lines = data_lines(&collect(&mut reader));
        assert_eq!(lines.len(), 2);
        let chunk: Value = serde_json::from_str(&lines[0]).expect("json frame");
        assert!(chunk["choices"][0].get("token_ids").is_none());
        assert_eq!(chunk["choices"][0]["delta"]["content"], "a");
        assert_eq!(lines[1], "[DONE]");
    }

    #[test]
    fn keeps_token_ids_when_the_client_asked_for_them() {
        let mut reader = SseTransformReader::new(Box::new(Chunked::new(FRAME.as_bytes(), 7)), true);
        let lines = data_lines(&collect(&mut reader));
        let chunk: Value = serde_json::from_str(&lines[0]).expect("json frame");
        assert_eq!(chunk["choices"][0]["token_ids"][1], 8);
    }

    #[test]
    fn transforms_a_trailing_frame_without_a_delimiter() {
        let input = "data: {\"choices\":[{\"index\":0,\"token_ids\":[1],\"delta\":{}}]}";
        let mut reader =
            SseTransformReader::new(Box::new(Chunked::new(input.as_bytes(), 4)), false);
        let lines = data_lines(&collect(&mut reader));
        let chunk: Value = serde_json::from_str(&lines[0]).expect("json frame");
        assert!(chunk["choices"][0].get("token_ids").is_none());
    }
}

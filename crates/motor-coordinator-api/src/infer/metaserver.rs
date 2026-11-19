// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Dedicated per-worker metaserver sidecar (`InferenceServer.create_metaserver_app`).
//!
//! p18 registered only the inference app and left `POST|GET /v1/metaserver` as
//! `501` placeholders on the inference plane. p21 closes the route commitment
//! with the real layout of the frozen reference:
//!
//! * `POST /v1/metaserver` — Decode's layerwise callback, served on
//!   `worker_metaserver_base_port + worker_index` by a *separate* app (no API
//!   key, no infer TLS, `lifespan=off`, no `/v1/models`);
//! * `GET /v1/metaserver` — the metahod is not allowed on the sidecar either,
//!   so FastAPI answers `405 {"detail":"Method Not Allowed"}` with `allow: POST`.
//!
//! Validation reuses [`motor_router::metaserver::validate_callback`]; this
//! module owns the HTTP shell, the request registry and the prefill forward
//! leg (`UnifiedPDRouter.handle_metaserver_request`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use motor_router::adapters::pd_protocol::{Adapter, EngineEndpointMetadata, LegContext};
use motor_router::dispatch_session::AttemptState;
use motor_router::json::OrderedValue;
use motor_router::metaserver::{
    validate_callback, CallbackDecision, MetaserverCallback, RenderPlanView, TriggerAttemptView,
};
use motor_types::PDRole;

use crate::http::{Request, Response};
use crate::infer::engine::{EngineTransport, EngineTransportError};
use crate::infer::service::{json_response, upstream_error_response, SchedulingPort};
use crate::infer::topology::{endpoint_address, first_endpoint};

/// Upper bound on retained trigger requests.
///
/// The reference deletes a `RequestInfo` when the client request tears down.
/// The Rust inference role keeps the entry so a late callback still sees the
/// attempt's terminal state (409) instead of an unknown id (404); the FIFO cap
/// keeps that from growing without bound in a long-lived worker.
const MAX_RETAINED_TRIGGER_REQUESTS: usize = 4096;

/// Server-side state of one trigger attempt, guarded by the request mutex so a
/// callback and the decode dispatch cannot race on the prefill flags.
#[derive(Debug)]
pub struct TriggerAttemptState {
    /// `AttemptContext.attempt_seq`.
    pub attempt_seq: u32,
    /// Resolved render plan, when the trigger split prompts.
    pub render_plan: Option<RenderPlanView>,
    /// `req_info.is_cancelled`.
    pub cancelled: bool,
    /// Attempt lifecycle state.
    pub state: AttemptState,
    /// A decode resource was allocated before the decode leg was sent.
    pub has_decode_resource: bool,
    /// `AttemptContext.trigger_prompt(...).prefill_completed`.
    pub prompt_prefill_completed: BTreeMap<Option<i64>, bool>,
    /// `AttemptContext.trigger_prompt(...).prefill_dispatched`.
    pub prompt_prefill_dispatched: BTreeMap<Option<i64>, bool>,
}

impl TriggerAttemptState {
    fn new() -> Self {
        Self {
            attempt_seq: 1,
            render_plan: None,
            cancelled: false,
            state: AttemptState::Active,
            has_decode_resource: true,
            prompt_prefill_completed: BTreeMap::new(),
            prompt_prefill_dispatched: BTreeMap::new(),
        }
    }

    fn snapshot(&self) -> TriggerAttemptView {
        TriggerAttemptView {
            attempt_seq: self.attempt_seq,
            render_plan: self.render_plan.clone(),
            cancelled: self.cancelled,
            state: self.state,
            has_decode_resource: self.has_decode_resource,
            prompt_prefill_completed: self.prompt_prefill_completed.clone(),
            prompt_prefill_dispatched: self.prompt_prefill_dispatched.clone(),
        }
    }
}

/// One in-flight trigger request visible to the metaserver callback.
#[derive(Debug)]
pub struct TriggerRequest {
    /// Root request id (`parse_token_only_request_id` root).
    pub request_id: String,
    /// Original client request body, already ordered for the engine leg.
    pub body: OrderedValue,
    /// Original client API path (`v1/chat/completions`, ...).
    pub api: String,
    /// Attempt state shared with the callback.
    pub state: Mutex<TriggerAttemptState>,
}

impl TriggerRequest {
    /// Register a freshly dispatched trigger request.
    #[must_use]
    pub fn new(request_id: impl Into<String>, body: OrderedValue, api: impl Into<String>) -> Self {
        Self {
            request_id: request_id.into(),
            body,
            api: api.into(),
            state: Mutex::new(TriggerAttemptState::new()),
        }
    }
}

/// Bounded request-id → trigger request table shared by the infer role and the
/// sidecar listener.
#[derive(Debug, Default)]
pub struct TriggerRegistry {
    entries: Mutex<Vec<(String, Arc<TriggerRequest>)>>,
}

impl TriggerRegistry {
    /// Empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert (or replace) one request; the oldest entry is evicted at the cap.
    pub fn insert(&self, request: TriggerRequest) -> Arc<TriggerRequest> {
        let request_id = request.request_id.clone();
        let entry = Arc::new(request);
        let mut entries = self.entries.lock().expect("trigger registry lock");
        if let Some(position) = entries.iter().position(|(id, _)| *id == request_id) {
            entries.remove(position);
        }
        while entries.len() >= MAX_RETAINED_TRIGGER_REQUESTS {
            entries.remove(0);
        }
        entries.push((request_id, Arc::clone(&entry)));
        entry
    }

    /// Look up one request id.
    #[must_use]
    pub fn get(&self, request_id: &str) -> Option<Arc<TriggerRequest>> {
        self.entries
            .lock()
            .expect("trigger registry lock")
            .iter()
            .find(|(id, _)| id == request_id)
            .map(|(_, entry)| Arc::clone(entry))
    }

    /// Mark an attempt terminal after its decode leg returned.
    pub fn mark_done(&self, request_id: &str) {
        if let Some(entry) = self.get(request_id) {
            entry.state.lock().expect("trigger state lock").state = AttemptState::Done;
        }
    }
}

/// Metaserver sidecar request handler.
pub struct MetaserverService {
    triggers: Arc<TriggerRegistry>,
    scheduler: Arc<dyn SchedulingPort>,
    engine: Arc<dyn EngineTransport>,
    infer_timeout: Duration,
}

impl MetaserverService {
    /// Build the sidecar from the same collaborators the infer role uses.
    #[must_use]
    pub fn new(
        triggers: Arc<TriggerRegistry>,
        scheduler: Arc<dyn SchedulingPort>,
        engine: Arc<dyn EngineTransport>,
        infer_timeout: Duration,
    ) -> Self {
        Self {
            triggers,
            scheduler,
            engine,
            infer_timeout,
        }
    }

    /// Route one sidecar request: only `POST /v1/metaserver` exists.
    #[must_use]
    pub fn handle(&self, request: &Request) -> Response {
        if request.path != "/v1/metaserver" {
            return Response::detail(404, "Not Found");
        }
        if request.method != "POST" {
            // Starlette's `Method Not Allowed` route answers registered paths
            // with the wrong method; `allow` carries the declared verb.
            return Response::detail(405, "Method Not Allowed").with_header("allow", "POST");
        }
        self.handle_callback(request)
    }

    /// `dispatch.handle_metaserver_request` + the UnifiedPDRouter forward leg.
    fn handle_callback(&self, request: &Request) -> Response {
        let parsed = std::str::from_utf8(&request.body)
            .ok()
            .and_then(|text| OrderedValue::parse_str(text).ok());
        let request_id = parsed.as_ref().and_then(callback_request_id);
        let entry = request_id
            .as_deref()
            .and_then(|request_id| self.triggers.get(request_id));
        let attempt_query = request.query.get("attempt").map(String::as_str);

        let Some(entry) = entry else {
            // The reference checks JSON/request_id before the request lookup.
            let callback = MetaserverCallback {
                body: parsed.as_ref(),
                attempt_query,
                request_found: false,
                trigger_attempt: None,
            };
            return match validate_callback(&callback) {
                Ok(_) => Response::json(200, &serde_json::json!({})),
                Err(error) => Response::detail(error.status, error.detail),
            };
        };

        let mut state = entry.state.lock().expect("trigger state lock");
        let view = state.snapshot();
        let callback = MetaserverCallback {
            body: parsed.as_ref(),
            attempt_query,
            request_found: true,
            trigger_attempt: Some(&view),
        };
        match validate_callback(&callback) {
            Ok(CallbackDecision::IdempotentSuccess) => Response::json(200, &serde_json::json!({})),
            Ok(CallbackDecision::Forward { prompt_index }) => {
                self.forward(&entry, &mut state, prompt_index, parsed.as_ref())
            }
            Err(error) => Response::detail(error.status, error.detail),
        }
    }

    /// Forward one callback to a scheduled Prefill instance.
    ///
    /// The attempt stays locked for the whole leg: the reference holds
    /// `prompt_state.lock` across dispatch so a concurrent duplicate callback
    /// cannot send the same prompt twice.
    fn forward(
        &self,
        entry: &TriggerRequest,
        state: &mut TriggerAttemptState,
        prompt_index: Option<i64>,
        callback_body: Option<&OrderedValue>,
    ) -> Response {
        state.prompt_prefill_dispatched.insert(prompt_index, true);

        let view = self.scheduler.view();
        let Some(instance) = view.pick_instance(PDRole::Prefill) else {
            state.prompt_prefill_dispatched.insert(prompt_index, false);
            return Response::detail(503, "No available instance for role prefill");
        };
        let engine_type = instance
            .engine_type
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let Some(adapter) = Adapter::from_engine_type(&engine_type) else {
            state.prompt_prefill_dispatched.insert(prompt_index, false);
            return Response::detail(
                500,
                format!("Unsupported native engine type for P/D coordination: {engine_type:?}"),
            );
        };
        if adapter != Adapter::Vllm {
            state.prompt_prefill_dispatched.insert(prompt_index, false);
            return Response::detail(500, "Trigger metaserver requires vLLM");
        }
        let Some(endpoint) = first_endpoint(instance) else {
            state.prompt_prefill_dispatched.insert(prompt_index, false);
            return Response::detail(503, "No available instance for role prefill");
        };
        let Some(callback_body) = callback_body else {
            state.prompt_prefill_dispatched.insert(prompt_index, false);
            return Response::detail(400, "Invalid JSON format");
        };

        let engine_request_id = state
            .render_plan
            .as_ref()
            .and_then(|plan| {
                usize::try_from(prompt_index?)
                    .ok()
                    .and_then(|index| plan.prompt_engine_request_ids.get(index))
            })
            .cloned()
            .unwrap_or_else(|| entry.request_id.clone());
        let context = LegContext {
            engine_request_id,
            pair_id: entry.request_id.clone(),
            attempt_seq: i64::from(state.attempt_seq),
            api: entry.api.trim_start_matches('/').to_string(),
            endpoint: EngineEndpointMetadata {
                host: endpoint.ip.clone(),
                bootstrap_port: endpoint.bootstrap_port.map(i64::from),
            },
            peer_endpoint: None,
        };
        let request =
            match adapter.build_trigger_prefill_request(&entry.body, &context, callback_body) {
                Ok(request) => request,
                Err(error) => {
                    state.prompt_prefill_dispatched.insert(prompt_index, false);
                    return Response::detail(500, error.to_string());
                }
            };
        let response = match self.engine.post(
            &endpoint_address(endpoint),
            &request.api,
            request.body.to_compact_string().into_bytes(),
            self.infer_timeout,
        ) {
            Ok(response) => response,
            Err(error) => {
                state.prompt_prefill_dispatched.insert(prompt_index, false);
                return transport_failure(error);
            }
        };
        if !(200..300).contains(&response.status) {
            state.prompt_prefill_dispatched.insert(prompt_index, false);
            return upstream_error_response(response);
        }
        let parsed = match OrderedValue::from_slice(&response.body) {
            Ok(parsed) => parsed,
            Err(error) => {
                state.prompt_prefill_dispatched.insert(prompt_index, false);
                return Response::detail(500, format!("invalid json response: {error}"));
            }
        };
        state.prompt_prefill_completed.insert(prompt_index, true);
        state.prompt_prefill_dispatched.insert(prompt_index, true);
        json_response(200, &parsed)
    }
}

/// Connection-level engine failure (the reference's exception handler turns it
/// into `500 {"detail": <message>}` on this endpoint).
fn transport_failure(error: EngineTransportError) -> Response {
    Response::detail(500, error.message())
}

/// `trim_vllm_engine_request_id(str(body.get("request_id") or ""))` root id.
fn callback_request_id(body: &OrderedValue) -> Option<String> {
    let entries = body.as_object()?;
    let raw = entries
        .iter()
        .find(|(key, _)| key == "request_id")
        .map(|(_, value)| value);
    let engine_request_id = motor_router::adapters::pd_protocol::trim_vllm_engine_request_id(
        &python_string_or_empty(raw),
    );
    let (request_id, _, _, _) =
        motor_router::token_only::parse_token_only_request_id(&engine_request_id);
    if request_id.is_empty() {
        None
    } else {
        Some(request_id)
    }
}

/// Python `str(value or "")`.
fn python_string_or_empty(value: Option<&OrderedValue>) -> String {
    match value {
        None => String::new(),
        Some(value) if !value.is_truthy() => String::new(),
        Some(OrderedValue::String(text)) => text.clone(),
        Some(OrderedValue::Number(number)) => number.to_string(),
        Some(OrderedValue::Bool(boolean)) => {
            if *boolean {
                "True".to_string()
            } else {
                String::new()
            }
        }
        Some(_) => String::new(),
    }
}

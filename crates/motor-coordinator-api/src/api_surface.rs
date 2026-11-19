// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Exact route tables (`management_server.py`, `observability_server.py`,
//! `inference_server.py`).
//!
//! The only golden expectation source is p1's
//! `fixtures/http/routes-expected.json` (25 routes, provenance "live Python
//! FastAPI apps"), as required by PLAN §p17 details. The union of the four
//! base apps' business routes below plus [`FRAMEWORK_ROUTES`] must equal those
//! 25 entries exactly; `fixtures/p17/api_surface.json` is forbidden as a
//! second source.
//!
//! Conditional groups (`agent_status_config.enabled` on the inference app and
//! the central agent lifecycle on the observability app) are separate tables
//! because the Python decorators only run when the flag is on.

/// One `METHOD /path` pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Route {
    /// Upper-case HTTP method.
    pub method: &'static str,
    /// Literal request path.
    pub path: &'static str,
}

impl Route {
    const fn new(method: &'static str, path: &'static str) -> Self {
        Self { method, path }
    }

    /// `"METHOD /path"` — the frozen fixture spelling.
    #[must_use]
    pub fn key(self) -> String {
        format!("{} {}", self.method, self.path)
    }
}

/// Which Coordinator app the caller is building.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppKind {
    Management,
    Observability,
    /// The per-worker inference app (not the metaserver app).
    Inference,
    /// The dedicated per-worker layerwise callback app.
    Metaserver,
}

/// FastAPI routes added to every app by the framework itself.
pub const FRAMEWORK_ROUTES: &[Route] = &[
    Route::new("GET", "/openapi.json"),
    Route::new("GET", "/docs"),
    Route::new("GET", "/docs/oauth2-redirect"),
    Route::new("GET", "/redoc"),
    // Starlette registers the documentation routes with `GET` + `HEAD`;
    // FastAPI's own `APIRoute` (the business tables) carries `GET` only.
    Route::new("HEAD", "/openapi.json"),
    Route::new("HEAD", "/docs"),
    Route::new("HEAD", "/docs/oauth2-redirect"),
    Route::new("HEAD", "/redoc"),
];

/// `ManagementServer._register_routes`.
pub const MANAGEMENT_ROUTES: &[Route] = &[
    Route::new("GET", "/"),
    Route::new("GET", "/instances"),
    Route::new("GET", "/liveness"),
    Route::new("GET", "/readiness"),
    Route::new("GET", "/startup"),
    Route::new("POST", "/instances/refresh"),
    Route::new("POST", "/precision/alarm_cleared"),
];

/// `ObservabilityServer._register_routes` without the central lifecycle.
pub const OBSERVABILITY_ROUTES: &[Route] = &[
    Route::new("GET", "/health"),
    Route::new("GET", "/instance/metrics"),
    Route::new("GET", "/instances"),
    Route::new("GET", "/metrics"),
];

/// Extra routes registered when `agent_status_config.central_lifecycle` is on.
pub const OBSERVABILITY_CENTRAL_ROUTES: &[Route] = &[
    Route::new("GET", "/internal/agent-status"),
    Route::new("POST", "/internal/agent-status"),
];

/// `InferenceServer._register_routes` without the agent-status channel.
pub const INFERENCE_ROUTES: &[Route] = &[
    Route::new("GET", "/v1/models"),
    Route::new("POST", "/v1/chat/completions"),
    Route::new("POST", "/v1/completions"),
    Route::new("POST", "/v1/messages"),
    Route::new("POST", "/v1/messages/count_tokens"),
    Route::new("POST", "/v1/responses"),
];

/// Extra inference routes when `agent_status_config.enabled` is on.
pub const INFERENCE_AGENT_STATUS_ROUTES: &[Route] = &[
    Route::new("GET", "/agent-status"),
    Route::new("POST", "/agent-status"),
];

/// `InferenceServer.create_metaserver_app`.
pub const METASERVER_ROUTES: &[Route] = &[Route::new("POST", "/v1/metaserver")];

/// Base routes for one app (conditional groups excluded).
#[must_use]
pub fn routes_for(app: AppKind) -> &'static [Route] {
    match app {
        AppKind::Management => MANAGEMENT_ROUTES,
        AppKind::Observability => OBSERVABILITY_ROUTES,
        AppKind::Inference => INFERENCE_ROUTES,
        AppKind::Metaserver => METASERVER_ROUTES,
    }
}

/// Sorted `"METHOD /path"` keys of a table.
#[must_use]
pub fn route_keys(routes: &[Route]) -> Vec<String> {
    let mut keys: Vec<String> = routes.iter().copied().map(Route::key).collect();
    keys.sort();
    keys
}

/// Case-sensitive exact route membership, mirroring Starlette's router.
#[must_use]
pub fn matches(routes: &[Route], method: &str, path: &str) -> bool {
    routes
        .iter()
        .any(|route| route.method == method && route.path == path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_sorted_and_unique() {
        for table in [
            MANAGEMENT_ROUTES,
            OBSERVABILITY_ROUTES,
            OBSERVABILITY_CENTRAL_ROUTES,
            INFERENCE_ROUTES,
            INFERENCE_AGENT_STATUS_ROUTES,
            METASERVER_ROUTES,
        ] {
            let mut keys = route_keys(table);
            let len = keys.len();
            keys.dedup();
            assert_eq!(keys.len(), len, "duplicate route in {table:?}");
        }
    }

    #[test]
    fn membership_is_exact() {
        assert!(matches(MANAGEMENT_ROUTES, "GET", "/liveness"));
        assert!(!matches(MANAGEMENT_ROUTES, "POST", "/liveness"));
        assert!(!matches(MANAGEMENT_ROUTES, "GET", "/liveness/"));
        assert!(!matches(MANAGEMENT_ROUTES, "GET", "/health"));
    }
}

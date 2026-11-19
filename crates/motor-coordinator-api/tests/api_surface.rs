// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! p17: the Rust route tables equal the p1 FastAPI reflection exactly.
//!
//! The **only** golden expectation source is `fixtures/http/routes-expected.json`
//! (p1, 25 routes, `provenance=live Python FastAPI apps`, PLAN §p17 details).
//! `fixtures/p17/api_surface.json` is forbidden as a second source.
//!
//! The test derives the expectation instead of inlining it:
//!
//! * the union of the four base apps' business routes plus
//!   [`FRAMEWORK_ROUTES`] must equal the 25 p1 entries (set equality — one
//!   extra or one missing route fails);
//! * per app the business routes and the framework routes are disjoint and the
//!   framework set is exactly [`FRAMEWORK_ROUTES`];
//! * the conditional agent-status groups are the expected two-route channels
//!   and are disjoint from the base union (they are not part of the 25).

use std::collections::BTreeSet;

use motor_coordinator_api::api_surface::{
    route_keys, routes_for, AppKind, FRAMEWORK_ROUTES, INFERENCE_AGENT_STATUS_ROUTES,
    OBSERVABILITY_CENTRAL_ROUTES,
};

const P1_FIXTURE: &str = "../../fixtures/http/routes-expected.json";

fn p1_routes() -> BTreeSet<String> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(P1_FIXTURE);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let value: serde_json::Value = serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("parse {}: {error}", path.display()));
    value["routes"]
        .as_array()
        .unwrap_or_else(|| panic!("{} has no routes array", path.display()))
        .iter()
        .map(|entry| {
            entry
                .as_str()
                .unwrap_or_else(|| panic!("route entry is not a string: {entry}"))
                .to_string()
        })
        .collect()
}

fn keys(routes: &[motor_coordinator_api::Route]) -> BTreeSet<String> {
    route_keys(routes).into_iter().collect()
}

fn framework() -> BTreeSet<String> {
    keys(FRAMEWORK_ROUTES)
}

const BASE_APPS: [AppKind; 4] = [
    AppKind::Management,
    AppKind::Observability,
    AppKind::Inference,
    AppKind::Metaserver,
];

fn base_union() -> BTreeSet<String> {
    BASE_APPS
        .iter()
        .flat_map(|app| route_keys(routes_for(*app)))
        .collect()
}

#[test]
fn base_union_plus_framework_equals_the_p1_routes() {
    let expected = p1_routes();
    assert_eq!(expected.len(), 25, "p1 freezes 25 routes");

    let business = base_union();
    let framework = framework();
    assert!(
        business.is_disjoint(&framework),
        "framework routes must not be business routes"
    );
    let union: BTreeSet<String> = business.union(&framework).cloned().collect();
    assert_eq!(
        union, expected,
        "route set diverged from the p1 FastAPI reflection"
    );
}

#[test]
fn every_app_partitions_business_and_framework_routes() {
    let framework = framework();
    for app in BASE_APPS {
        let business = keys(routes_for(app));
        assert!(
            business.is_disjoint(&framework),
            "{app:?}: business routes overlap the framework set"
        );
    }
    // The framework set is exactly the FastAPI default eight; no business
    // route may be reclassified as framework to hide a divergence.
    assert_eq!(framework.len(), 8);
}

#[test]
fn conditional_agent_groups_are_disjoint_from_the_base_union() {
    let business = base_union();
    let expected = p1_routes();
    let framework = framework();

    let inference = keys(INFERENCE_AGENT_STATUS_ROUTES);
    assert_eq!(inference.len(), 2, "two /agent-status routes");
    assert!(inference.contains("GET /agent-status"));
    assert!(inference.contains("POST /agent-status"));
    assert!(inference.is_disjoint(&business));
    assert!(inference.is_disjoint(&framework));
    assert!(inference.is_disjoint(&expected));

    let central = keys(OBSERVABILITY_CENTRAL_ROUTES);
    assert_eq!(central.len(), 2, "two /internal/agent-status routes");
    assert!(central.contains("GET /internal/agent-status"));
    assert!(central.contains("POST /internal/agent-status"));
    assert!(central.is_disjoint(&business));
    assert!(central.is_disjoint(&framework));
    assert!(central.is_disjoint(&expected));
}

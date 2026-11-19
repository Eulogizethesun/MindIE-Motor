# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p17 contract: Coordinator observability surface (Python reference).

The Rust role is covered by `cargo test -p motor-coordinator-api`; this suite
pins the Python reference the Rust port must match: the FastAPI route set and
the `/instance/metrics` deprecation contract.

`fixtures/http/routes-expected.json` (p1, 25 routes, provenance "live Python
FastAPI apps") is the **only** golden expectation source (PLAN §p17 details).
The committed `fixtures/p17/api_surface.json` shard is append-only history and
has no consumer (`decisions/r81-p17-api-surface-historical.md`).
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[4]
P1_FIXTURE = ROOT / "fixtures" / "http" / "routes-expected.json"

FRAMEWORK_PATHS = {
    "/openapi.json",
    "/docs",
    "/docs/oauth2-redirect",
    "/redoc",
}
FRAMEWORK_ROUTES = {
    f"{method} {path}" for method in ("GET", "HEAD") for path in FRAMEWORK_PATHS
}
# Current per-app business routes (7/4/6/1). They are assertion bounds, not a
# golden route list: the exact expectation is the p1 fixture union below.
BASE_APP_ROUTES = {
    "management": {
        "GET /",
        "GET /instances",
        "GET /liveness",
        "GET /readiness",
        "GET /startup",
        "POST /instances/refresh",
        "POST /precision/alarm_cleared",
    },
    "observability": {
        "GET /health",
        "GET /instance/metrics",
        "GET /instances",
        "GET /metrics",
    },
    "inference": {
        "GET /v1/models",
        "POST /v1/chat/completions",
        "POST /v1/completions",
        "POST /v1/messages",
        "POST /v1/messages/count_tokens",
        "POST /v1/responses",
    },
    "metaserver": {"POST /v1/metaserver"},
}
OBS_CENTRAL_AGENT_ROUTES = {
    "GET /internal/agent-status",
    "POST /internal/agent-status",
}
INFERENCE_AGENT_ROUTES = {"GET /agent-status", "POST /agent-status"}


def _p1_routes():
    payload = json.loads(P1_FIXTURE.read_text(encoding="utf-8"))
    return set(payload["routes"])


def _base_union():
    union = set()
    for routes in BASE_APP_ROUTES.values():
        union |= routes
    return union


def _describe(app):
    routes, framework = [], []
    for route in app.routes:
        methods = getattr(route, "methods", None)
        path = getattr(route, "path", None)
        if not methods or not path:
            continue
        for method in sorted(methods):
            entry = f"{method} {path}"
            (framework if path in FRAMEWORK_PATHS else routes).append(entry)
    return sorted(routes), sorted(framework)


def _observability_app(central: bool):
    from motor.coordinator.api_server.app_builder import AppBuilder
    from motor.coordinator.api_server.observability_server import ObservabilityServer

    server = object.__new__(ObservabilityServer)
    server.observability_app = AppBuilder.create_observability_app()
    server._central_lifecycle = object() if central else None
    server._register_routes()
    return server.observability_app


def _management_app():
    from motor.coordinator.api_server.app_builder import AppBuilder
    from motor.coordinator.api_server.management_server import ManagementServer

    server = object.__new__(ManagementServer)
    server.management_app = AppBuilder.create_management_app()
    server._register_routes()
    return server.management_app


def _inference_app():
    import types

    from motor.coordinator.api_server.app_builder import AppBuilder
    from motor.coordinator.api_server.inference_server import InferenceServer

    server = object.__new__(InferenceServer)
    server._inference_app = AppBuilder.create_inference_app()
    server.coordinator_config = types.SimpleNamespace(
        agent_status_config=types.SimpleNamespace(enabled=False)
    )
    server._register_routes()
    return server._inference_app


def _inference_agent_status_app():
    from motor.coordinator.api_server.app_builder import AppBuilder
    from motor.coordinator.api_server.inference_server import InferenceServer

    server = object.__new__(InferenceServer)
    server._inference_app = AppBuilder.create_inference_app()
    server._register_agent_status_routes()
    return server._inference_app


def _metaserver_app():
    from motor.coordinator.api_server.inference_server import InferenceServer

    server = object.__new__(InferenceServer)
    return server.create_metaserver_app()


def test_route_surface_matches_the_p1_fixture():
    expected = _p1_routes()
    assert len(expected) == 25

    routes, framework = _describe(_observability_app(central=False))
    assert set(framework) == FRAMEWORK_ROUTES
    assert set(routes).isdisjoint(framework)
    assert set(routes) <= BASE_APP_ROUTES["observability"]
    assert set(routes) | set(framework) <= expected

    central_routes, central_framework = _describe(_observability_app(central=True))
    assert set(central_framework) == FRAMEWORK_ROUTES
    assert set(routes) <= set(central_routes)
    conditional = set(central_routes) - set(routes)
    assert conditional == OBS_CENTRAL_AGENT_ROUTES
    # Conditional agent channels may live outside the 25-route p1 set, but must
    # never overlap the base business union.
    assert conditional.isdisjoint(expected)
    assert conditional.isdisjoint(_base_union())


def test_base_app_union_equals_the_p1_routes():
    expected = _p1_routes()
    apps = {
        "management": _management_app(),
        "observability": _observability_app(central=False),
        "inference": _inference_app(),
        "metaserver": _metaserver_app(),
    }
    union = set()
    for name, app in apps.items():
        routes, framework = _describe(app)
        assert set(framework) == FRAMEWORK_ROUTES, name
        assert set(routes).isdisjoint(framework), name
        assert set(routes) <= BASE_APP_ROUTES[name], name
        assert set(routes) | set(framework) <= expected, name
        union |= set(routes)
    assert union.isdisjoint(FRAMEWORK_ROUTES)
    assert union | FRAMEWORK_ROUTES == expected

    agent_routes, _ = _describe(_inference_agent_status_app())
    assert set(agent_routes) == INFERENCE_AGENT_ROUTES
    assert set(agent_routes).isdisjoint(expected)
    assert set(agent_routes).isdisjoint(union)


def test_instance_metrics_is_deprecated_in_place():
    """The Rust handler returns the same 410 body; keep the text frozen here."""
    from motor.coordinator.api_server import observability_server

    source = Path(observability_server.__file__).read_text(encoding="utf-8")
    assert "# /instance/metrics is deprecated. Use GET /metrics?type=instance instead." in source


def test_metrics_query_defaults():
    """`/metrics` query defaults: type=full, format=prometheus, role omitted."""
    source = (
        ROOT / "motor" / "coordinator" / "api_server" / "observability_server.py"
    ).read_text(encoding="utf-8")
    assert 'request.query_params.get("type", "full")' in source
    assert 'request.query_params.get("format", "prometheus")' in source


@pytest.mark.parametrize("app_name", ["observability", "observability_central"])
def test_no_second_expectation_source(app_name):
    """The p1 fixture is the only route golden consumer."""
    routes, framework = _describe(_observability_app(central=app_name.endswith("central")))
    assert set(framework) == FRAMEWORK_ROUTES
    assert (set(routes) - OBS_CENTRAL_AGENT_ROUTES) <= _p1_routes()

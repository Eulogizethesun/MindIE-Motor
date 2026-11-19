# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p17 contract: Coordinator management surface and readiness policy.

Pins the Python reference the Rust role must match:
* the FastAPI route set, structurally against
  `fixtures/http/routes-expected.json` (p1, 25 routes) as the only golden
  expectation source (PLAN §p17 details);
* the readiness decision matrix: P-only readiness, D-only gated by the hybrid
  fallback policy, master/standby isolation, heartbeat staleness and orphaned
  Mgmt;
* the 503 detail strings consumed by Kubernetes.
"""

from __future__ import annotations

import asyncio
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
P1_FIXTURE = ROOT / "fixtures" / "http" / "routes-expected.json"

FRAMEWORK_PATHS = {"/openapi.json", "/docs", "/docs/oauth2-redirect", "/redoc"}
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


def _management_app():
    from motor.coordinator.api_server.app_builder import AppBuilder
    from motor.coordinator.api_server.management_server import ManagementServer

    server = object.__new__(ManagementServer)
    server.management_app = AppBuilder.create_management_app()
    server._register_routes()
    return server.management_app


def _observability_app(central: bool):
    from motor.coordinator.api_server.app_builder import AppBuilder
    from motor.coordinator.api_server.observability_server import ObservabilityServer

    server = object.__new__(ObservabilityServer)
    server.observability_app = AppBuilder.create_observability_app()
    server._central_lifecycle = object() if central else None
    server._register_routes()
    return server.observability_app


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
    routes, framework = _describe(_management_app())
    assert set(framework) == FRAMEWORK_ROUTES
    assert set(routes).isdisjoint(framework)
    assert set(routes) <= BASE_APP_ROUTES["management"]
    assert set(routes) | set(framework) <= expected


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


def test_conditional_agent_groups_are_disjoint_from_the_base_union():
    expected = _p1_routes()
    base_union = _base_union()

    obs_base_routes, _ = _describe(_observability_app(central=False))
    obs_central_routes, _ = _describe(_observability_app(central=True))
    obs_conditional = set(obs_central_routes) - set(obs_base_routes)
    assert obs_conditional == OBS_CENTRAL_AGENT_ROUTES
    assert obs_conditional.isdisjoint(expected)
    assert obs_conditional.isdisjoint(base_union)

    agent_routes, _ = _describe(_inference_agent_status_app())
    assert set(agent_routes) == INFERENCE_AGENT_ROUTES
    assert set(agent_routes).isdisjoint(expected)
    assert set(agent_routes).isdisjoint(base_union)


def test_no_second_expectation_source():
    """The p1 fixture is the only route golden consumer."""
    routes, framework = _describe(_management_app())
    assert set(framework) == FRAMEWORK_ROUTES
    assert set(routes) <= _p1_routes()


class _Daemon:
    def __init__(self, **kwargs):
        self.result = kwargs

    def read_role_and_heartbeat(self):
        from motor.coordinator.domain.probe import RoleHeartbeatResult

        return RoleHeartbeatResult(**self.result)


class _Instances:
    """Minimal InstanceManager stand-in for the readiness probe."""

    def __init__(self, readiness, decode=()):
        from motor.common.resources.instance import PDRole
        from motor.coordinator.domain.scheduling import InstanceReadiness

        self._readiness = InstanceReadiness(readiness)
        self._decode = list(decode)
        self._pd_role = PDRole.ROLE_D

    def get_required_instances_status(self):
        return self._readiness

    def get_available_instances(self, role):
        return {instance.id: instance for instance in self._decode} if role == self._pd_role else {}


def _decode_instance(engine_type="vllm", capabilities=("decode_colocation",)):
    import types

    return types.SimpleNamespace(
        id=1,
        role="decode",
        engine_type=engine_type,
        dispatch_capabilities=list(capabilities),
    )


def _probe(daemon, instances, master_standby=False, allow_decode_only=False):
    from motor.coordinator.domain.probe import ReadinessProbe

    return ReadinessProbe(
        daemon,
        instances,
        enable_master_standby=master_standby,
        allow_decode_only=allow_decode_only,
    )


def test_p_only_topology_is_ready_in_standalone_mode():
    out = asyncio.run(
        _probe(_Daemon(is_master=False, heartbeat_stale=False, orphaned=False),
               _Instances("required_met")).check()
    )
    assert out.result.value == "ok_standby"
    assert out.is_ready is True


def test_no_instances_is_not_ready():
    out = asyncio.run(
        _probe(_Daemon(is_master=False, heartbeat_stale=False, orphaned=False),
               _Instances("none")).check()
    )
    assert out.is_ready is False


def test_decode_only_requires_the_hybrid_fallback_policy():
    daemon = _Daemon(is_master=False, heartbeat_stale=False, orphaned=False)
    decode = [_decode_instance()]
    strict = asyncio.run(
        _probe(daemon, _Instances("only_decode", decode), allow_decode_only=False).check()
    )
    assert strict.is_ready is False
    fallback = asyncio.run(
        _probe(daemon, _Instances("only_decode", decode), allow_decode_only=True).check()
    )
    assert fallback.is_ready is True


def test_master_standby_and_isolation():
    master = asyncio.run(
        _probe(_Daemon(is_master=True, heartbeat_stale=False, orphaned=False),
               _Instances("required_met"), master_standby=True).check()
    )
    assert master.result.value == "ok_master" and master.is_ready is True
    standby = asyncio.run(
        _probe(_Daemon(is_master=False, heartbeat_stale=False, orphaned=False),
               _Instances("required_met"), master_standby=True).check()
    )
    assert standby.result.value == "not_master" and standby.is_ready is False
    isolated = asyncio.run(
        _probe(_Daemon(is_master=False, heartbeat_stale=False, orphaned=False, isolated=True),
               _Instances("required_met"), master_standby=True).check()
    )
    assert isolated.result.value == "not_master" and isolated.is_ready is False


def test_heartbeat_and_orphan_are_not_ready():
    stale = asyncio.run(
        _probe(_Daemon(is_master=False, heartbeat_stale=True, orphaned=False),
               _Instances("required_met")).check()
    )
    assert stale.result.value == "heartbeat_stale" and stale.is_ready is False
    orphaned = asyncio.run(
        _probe(_Daemon(is_master=False, heartbeat_stale=False, orphaned=True),
               _Instances("required_met")).check()
    )
    assert orphaned.result.value == "daemon_exited" and orphaned.is_ready is False


def test_readiness_503_details_are_frozen():
    from motor.coordinator.api_server.management_server import _READINESS_503
    from motor.coordinator.domain.probe import ReadinessResult

    assert _READINESS_503[ReadinessResult.DAEMON_EXITED] == (
        "Coordinator daemon has exited; not ready"
    )
    assert _READINESS_503[ReadinessResult.HEARTBEAT_STALE] == (
        "Coordinator daemon heartbeat stale; not ready"
    )
    assert _READINESS_503[ReadinessResult.NOT_MASTER] == "Coordinator is not master"

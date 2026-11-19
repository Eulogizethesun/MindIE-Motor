#!/usr/bin/env python3
# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""Generate the p17 API-surface fixture from the frozen Python reference.

Dev-only (A10/A12): reflects the FastAPI applications registered by
`ManagementServer`, `ObservabilityServer` and `InferenceServer` from the working
tree (byte-identical to tag `python-reference` `bed3374c`). The server
constructors are bypassed with `object.__new__` because only route
registration runs; every handler body (and the dependencies it captures) is
never executed.

    python -I scripts/gen_p17_api_surface.py --out fixtures/p17/api_surface.json
"""

from __future__ import annotations

import argparse
import json
import sys
import types
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
COMMIT = "bed3374ca0bd41b06dba99381a52d90cb5b7c62e"

FRAMEWORK_PATHS = frozenset({"/openapi.json", "/docs", "/docs/oauth2-redirect", "/redoc"})


def _describe(app) -> dict[str, list[str]]:
    """Split a FastAPI app's reflection into business and framework routes."""
    routes: list[str] = []
    framework: list[str] = []
    for route in app.routes:
        methods = getattr(route, "methods", None)
        path = getattr(route, "path", None)
        if not methods or not path:
            continue
        for method in sorted(methods):
            entry = f"{method} {path}"
            if path in FRAMEWORK_PATHS:
                framework.append(entry)
            else:
                routes.append(entry)
    return {
        "routes": sorted(routes),
        "framework_routes": sorted(framework),
        "reflection": sorted(routes + framework),
    }


def build() -> dict:
    sys.path.insert(0, str(ROOT))

    from motor.coordinator.api_server.app_builder import AppBuilder
    from motor.coordinator.api_server.inference_server import InferenceServer
    from motor.coordinator.api_server.management_server import ManagementServer
    from motor.coordinator.api_server.observability_server import ObservabilityServer

    applications = {}

    management = object.__new__(ManagementServer)
    management.management_app = AppBuilder.create_management_app()
    management._register_routes()
    applications["management"] = _describe(management.management_app)

    observability = object.__new__(ObservabilityServer)
    observability.observability_app = AppBuilder.create_observability_app()
    observability._central_lifecycle = None
    observability._register_routes()
    applications["observability"] = _describe(observability.observability_app)

    observability_central = object.__new__(ObservabilityServer)
    observability_central.observability_app = AppBuilder.create_observability_app()
    observability_central._central_lifecycle = object()
    observability_central._register_routes()
    applications["observability_central"] = _describe(
        observability_central.observability_app
    )

    inference = object.__new__(InferenceServer)
    inference._inference_app = AppBuilder.create_inference_app()
    inference.coordinator_config = types.SimpleNamespace(
        agent_status_config=types.SimpleNamespace(enabled=False)
    )
    inference._register_routes()
    applications["inference"] = _describe(inference._inference_app)

    inference_agent_status = object.__new__(InferenceServer)
    inference_agent_status._inference_app = AppBuilder.create_inference_app()
    inference_agent_status._register_agent_status_routes()
    applications["inference_agent_status"] = _describe(
        inference_agent_status._inference_app
    )

    metaserver = object.__new__(InferenceServer)
    metaserver_app = metaserver.create_metaserver_app()
    applications["metaserver"] = _describe(metaserver_app)

    return {
        "schema": 1,
        "commit": COMMIT,
        "generated_by": "scripts/gen_p17_api_surface.py",
        "applications": applications,
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", default="fixtures/p17/api_surface.json")
    args = parser.parse_args()
    payload = build()
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    text = json.dumps(payload, indent=2, sort_keys=True, ensure_ascii=False) + "\n"
    out.write_text(text, encoding="utf-8", newline="\n")
    total = sum(len(item["routes"]) for item in payload["applications"].values())
    print(f"wrote {out} ({len(payload['applications'])} apps, {total} business routes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

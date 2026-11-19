# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""HTTP route-set collection from the frozen Python FastAPI reflection.

Dev-only (`scripts/parity.sh --area http --dump-only`).  The route set is the
union of the three Coordinator planes plus the per-worker metaserver app.
Collection imports the real servers, so it must run on a POSIX execution
surface (the scheduler stack imports ``fcntl``).

    python3 tools/parity/collect_http.py --out out/parity/http/routes.json
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def _routes_of(app) -> set[str]:
    routes: set[str] = set()
    for route in app.routes:
        methods = getattr(route, "methods", None)
        path = getattr(route, "path", None)
        if not path:
            continue
        if not methods:
            continue
        for method in methods:
            routes.add(f"{method.upper()} {path}")
    return routes


def collect_routes() -> list[str]:
    """Return the sorted ``METHOD /path`` set of the Python reference apps."""
    if str(ROOT) not in sys.path:
        sys.path.insert(0, str(ROOT))
    if str(ROOT / "motor") not in sys.path:
        sys.path.insert(0, str(ROOT / "motor"))

    from motor.config.coordinator import CoordinatorConfig
    from motor.coordinator.api_server.inference_server import InferenceServer
    from motor.coordinator.api_server.management_server import ManagementServer
    from motor.coordinator.api_server.observability_server import ObservabilityServer
    from motor.coordinator.domain.request_manager import RequestManager

    config = CoordinatorConfig()
    routes: set[str] = set()

    management = ManagementServer(config)
    routes |= _routes_of(management.management_app)

    observability = ObservabilityServer(config)
    routes |= _routes_of(observability.observability_app)

    inference = InferenceServer(config, request_manager=RequestManager(config))
    routes |= _routes_of(inference.app)
    routes |= _routes_of(inference.create_metaserver_app())

    return sorted(routes)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Collect the Python HTTP route set")
    parser.add_argument("--out", required=True, help="output JSON path")
    args = parser.parse_args(argv)
    routes = collect_routes()
    target = Path(args.out)
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps({"routes": routes}, indent=2) + "\n", encoding="utf-8", newline="\n")
    print(f"[OK] collected {len(routes)} routes into {target}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

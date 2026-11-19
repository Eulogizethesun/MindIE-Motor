# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p21 route-probe peer: the same seven requests against one execution surface.

Invoked by ``scripts/p21_route_probe.sh`` only.

* ``reference`` — imports the *frozen* tree (``git archive python-reference``)
  and answers through the FastAPI apps with the collaborator the real lifespan
  injects (request manager + scheduler client);
* ``rust`` — speaks raw HTTP to the Rust infer role and its metaserver sidecar.

Each mode writes ``{"cases": [...]}`` with status, content-type, ``allow`` and
the exact response body, so the shell can compare bytes.

The request bodies are the deterministic validation branches of each route
(they answer before any scheduler/engine call), which is what makes a
byte-for-byte comparison meaningful across two runtimes.
"""

from __future__ import annotations

import argparse
import json
import sys
import urllib.error
import urllib.request
from pathlib import Path
from types import SimpleNamespace

# One case per p18-b1..b7 route commitment. Order defines `closed/N`.
CASES: list[dict[str, object]] = [
    {
        "id": "responses-missing-model",
        "app": "infer",
        "commitment": "POST /v1/responses",
        "method": "POST",
        "path": "/v1/responses",
        "body": {"model": ""},
    },
    {
        "id": "messages-missing-messages",
        "app": "infer",
        "commitment": "POST /v1/messages",
        "method": "POST",
        "path": "/v1/messages",
        "body": {"model": "m"},
    },
    {
        "id": "count-tokens-missing-messages",
        "app": "infer",
        "commitment": "POST /v1/messages/count_tokens",
        "method": "POST",
        "path": "/v1/messages/count_tokens",
        "body": {"model": "m", "messages": []},
    },
    {
        "id": "metaserver-empty-json",
        "app": "meta",
        "commitment": "POST /v1/metaserver",
        "method": "POST",
        "path": "/v1/metaserver",
        "body": {},
    },
    {
        "id": "metaserver-wrong-method",
        "app": "meta",
        "commitment": "GET /v1/metaserver",
        "method": "GET",
        "path": "/v1/metaserver",
        "body": None,
    },
    {
        "id": "agent-status-missing-session",
        "app": "infer",
        "commitment": "GET /agent-status",
        "method": "GET",
        "path": "/agent-status",
        "body": None,
    },
    {
        "id": "agent-status-structural",
        "app": "infer",
        "commitment": "POST /agent-status",
        "method": "POST",
        "path": "/agent-status",
        "body": {"session": {}},
    },
]


def _record(status: int, headers: dict[str, str], body: bytes) -> dict[str, object]:
    return {
        "status": status,
        "content_type": headers.get("content-type"),
        "allow": headers.get("allow"),
        "body": body.decode("utf-8", "surrogateescape"),
        "body_size": len(body),
    }


def run_reference(tree: Path) -> list[dict[str, object]]:
    """Answer every case through the frozen FastAPI apps."""
    tree = tree.resolve()
    sys.path.insert(0, str(tree))
    from fastapi.testclient import TestClient  # noqa: PLC0415 — after sys.path

    from motor.config.coordinator import CoordinatorConfig  # noqa: PLC0415
    from motor.coordinator.api_server.inference_server import InferenceServer  # noqa: PLC0415
    from motor.coordinator.domain.request_manager import RequestManager  # noqa: PLC0415

    source = Path(sys.modules["motor"].__file__).resolve()
    if tree not in source.parents:
        raise SystemExit(f"reference import resolved outside the frozen tree: {source}")

    config = CoordinatorConfig()
    config.agent_status_config.enabled = True
    request_manager = RequestManager(config)
    server = InferenceServer(config, request_manager=request_manager)
    # The lifespan injects both; `TestClient` does not run it.
    server.app.state.request_manager = request_manager
    server._scheduler_connection.get_client = lambda: SimpleNamespace()  # noqa: SLF001

    clients = {
        "infer": TestClient(server.app),
        "meta": TestClient(server.create_metaserver_app()),
    }
    results: list[dict[str, object]] = []
    for case in CASES:
        client = clients[str(case["app"])]
        kwargs = {}
        if case["body"] is not None:
            kwargs["json"] = case["body"]
        response = client.request(str(case["method"]), str(case["path"]), **kwargs)
        headers = {key.lower(): value for key, value in response.headers.items()}
        results.append(
            {
                "id": case["id"],
                "commitment": case["commitment"],
                **_record(response.status_code, headers, response.content),
            }
        )
    return results


def run_rust(infer_url: str, metaserver_url: str) -> list[dict[str, object]]:
    """Speak the same requests to the Rust role over plain HTTP."""
    bases = {"infer": infer_url.rstrip("/"), "meta": metaserver_url.rstrip("/")}
    results: list[dict[str, object]] = []
    for case in CASES:
        base = bases[str(case["app"])]
        data = None
        headers = {}
        if case["body"] is not None:
            data = json.dumps(case["body"]).encode()
            headers["Content-Type"] = "application/json"
        request = urllib.request.Request(
            f"{base}{case['path']}",
            data=data,
            headers=headers,
            method=str(case["method"]),
        )
        try:
            with urllib.request.urlopen(request, timeout=10) as response:
                status = response.status
                response_headers = {
                    key.lower(): value for key, value in response.headers.items()
                }
                body = response.read()
        except urllib.error.HTTPError as error:
            status = error.code
            response_headers = {
                key.lower(): value for key, value in error.headers.items()
            }
            body = error.read()
        results.append(
            {
                "id": case["id"],
                "commitment": case["commitment"],
                **_record(status, response_headers, body),
            }
        )
    return results


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="p21 route-probe peer")
    parser.add_argument("mode", choices=("reference", "rust"))
    parser.add_argument("--tree", help="frozen reference tree (reference mode)")
    parser.add_argument("--infer-url", help="Rust infer base URL (rust mode)")
    parser.add_argument("--metaserver-url", help="Rust metaserver base URL (rust mode)")
    parser.add_argument("--out", required=True)
    args = parser.parse_args(argv)

    if args.mode == "reference":
        if not args.tree:
            parser.error("--tree is required for reference mode")
        cases = run_reference(Path(args.tree))
    else:
        if not args.infer_url or not args.metaserver_url:
            parser.error("--infer-url/--metaserver-url are required for rust mode")
        cases = run_rust(args.infer_url, args.metaserver_url)

    payload = {"mode": args.mode, "cases": cases}
    target = Path(args.out)
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(
        json.dumps(payload, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
        newline="\n",
    )
    print(f"[OK] {args.mode}: {len(cases)} cases -> {target}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

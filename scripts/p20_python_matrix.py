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
"""Replay the p20 exit-code matrices against the Python reference entries.

This is the rollback leg of PLAN §p20 细节: with
``MOTOR_RUNTIME_DEPLOYER=python`` the probe/prestop hook must keep the same
exit codes as the Rust binaries. The harness drives the unmodified reference
implementations as subprocesses and serves the fixture HTTP routes locally.
"""

from __future__ import annotations

import argparse
import copy
import json
import os
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

STUB_PORT = "__STUB_PORT__"
SENTINEL_DEFAULT = -9999


class StubHandler(BaseHTTPRequestHandler):
    routes: dict[tuple[str, str], tuple[int, str]] = {}

    def do_GET(self) -> None:  # noqa: N802 - BaseHTTPRequestHandler API
        self._respond("GET")

    def do_POST(self) -> None:  # noqa: N802 - BaseHTTPRequestHandler API
        self._respond("POST")

    def _respond(self, method: str) -> None:
        path = self.path.split("?", 1)[0]
        status, body = self.routes.get((method, path), (404, ""))
        payload = body.encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, _format: str, *_args) -> None:
        return


def substitute(value, port: int, sentinel: int):
    if isinstance(value, bool):
        return value
    if isinstance(value, int) and value == sentinel:
        return port
    if isinstance(value, str):
        return value.replace(STUB_PORT, str(port))
    if isinstance(value, list):
        return [substitute(item, port, sentinel) for item in value]
    if isinstance(value, dict):
        return {key: substitute(item, port, sentinel) for key, item in value.items()}
    return value


def start_stub(routes: list[dict]) -> tuple[ThreadingHTTPServer, int, dict[tuple[str, str], tuple[int, str]]]:
    mapping: dict[tuple[str, str], tuple[int, str]] = {}
    server = ThreadingHTTPServer(("127.0.0.1", 0), StubHandler)
    port = server.server_address[1]
    for route in routes:
        body = str(route.get("body", "")).replace(STUB_PORT, str(port))
        mapping[(str(route.get("method", "GET")).upper(), str(route.get("path", "/")))] = (
            int(route.get("status", 200)),
            body,
        )
    handler = type("BoundStubHandler", (StubHandler,), {"routes": mapping})
    server.RequestHandlerClass = handler  # type: ignore[assignment]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    return server, port, mapping


def python_env(case_env: dict, config_dir: Path, port: int) -> dict[str, str]:
    env = {
        "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
        "HOME": os.environ.get("HOME", "/root"),
        "LANG": "C.UTF-8",
    }
    for key, value in case_env.items():
        text = value if isinstance(value, str) else str(value)
        if text == "@config_dir":
            text = str(config_dir)
        elif text == STUB_PORT:
            text = str(port)
        env[key] = text
    return env


def run_case(kind: str, entry: Path, python_bin: str, case: dict, sentinel: int, root: Path) -> tuple[int, int]:
    config_dir = Path(tempfile.mkdtemp(prefix=f"p20-py-{kind}-"))
    routes = case.get("http") or []
    server = None
    port = 0
    if routes:
        server, port, _mapping = start_stub(routes)
    try:
        if "config" in case or case.get("config_mode") == "file":
            config = substitute(copy.deepcopy(case.get("config", {})), port, sentinel)
            mode = case.get("config_mode", "file")
            if mode == "invalid_json":
                payload = "{not json"
            elif mode == "non_object":
                payload = "[1, 2]"
            else:
                payload = json.dumps(config, indent=2) + "\n"
            if mode != "absent":
                (config_dir / "user_config.json").write_text(payload, encoding="utf-8")
        if "instance_marker" in case:
            marker = substitute(copy.deepcopy(case["instance_marker"]), port, sentinel)
            config_path = (config_dir / "user_config.json")
            if config_path.exists():
                config_path = config_path.resolve()
            marker = _replace_config_path(marker, str(config_path))
            (config_dir / "instance-ports.json").write_text(
                json.dumps(marker, indent=2) + "\n", encoding="utf-8"
            )
        env = python_env(case.get("env", {}), config_dir, port)
        if "argv" in case:
            argv = [str(token) for token in case["argv"]]
        elif kind == "probe":
            argv = [str(case.get("role", "")), str(case.get("probe_type", ""))]
        else:
            argv = ["--max-wait", "1", "--poll-interval", "1"]
        completed = subprocess.run(
            [python_bin, "-I", str(entry), *argv],
            env=env,
            cwd=str(root),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=60,
            check=False,
        )
        return int(case.get("expect_exit", 0)), completed.returncode
    finally:
        if server is not None:
            server.shutdown()
            server.server_close()


def _replace_config_path(value, config_path: str):
    if isinstance(value, str):
        return value.replace("@config_path", config_path)
    if isinstance(value, list):
        return [_replace_config_path(item, config_path) for item in value]
    if isinstance(value, dict):
        return {key: _replace_config_path(item, config_path) for key, item in value.items()}
    return value


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--kind", choices=("probe", "prestop"), required=True)
    parser.add_argument("--fixture", required=True)
    parser.add_argument("--entry", required=True)
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--root", default=".")
    args = parser.parse_args()

    root = Path(args.root).resolve()
    document = json.loads(Path(args.fixture).read_text(encoding="utf-8"))
    sentinel = int(document.get("stub_sentinel", SENTINEL_DEFAULT))
    entry = Path(args.entry)
    if not entry.is_absolute():
        entry = root / entry
    failures = 0
    for case in document.get("cases", []):
        try:
            expect, actual = run_case(args.kind, entry, args.python, case, sentinel, root)
        except Exception as exc:  # noqa: BLE001 - a harness crash is a failed row
            print(f"P20_PY_MATRIX {case.get('id', '<unnamed>')} harness_error={exc}")
            failures += 1
            continue
        status = "ok" if expect == actual else "mismatch"
        print(f"P20_PY_MATRIX {case.get('id', '<unnamed>')} expect={expect} actual={actual} {status}")
        if status != "ok":
            failures += 1
    marker = "P20_PY_%s_MATRIX" % args.kind.upper()
    if failures == 0:
        print(f"{marker}=ok")
        return 0
    print(f"{marker}=failed cases={failures}")
    return 1


if __name__ == "__main__":
    sys.exit(main())

# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""p6 NodeManager contract suite.

Two layers are asserted against the frozen Python reference:

* the A8 startup dispatcher / provenance rows for ``node-manager`` (both the
  default python runtime and the rust-only gate);
* the real ``bin/motor-node-manager`` management API: the binary is started
  with a contract config and exercised over HTTP, so the response codes and
  bodies in ``node_manager_api.py`` are the reference, not a copy.
"""

from __future__ import annotations

import json
import os
import shutil
import socket
import subprocess
import time
import urllib.error
import urllib.request
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[3]
DISPATCH = ROOT / "capabilities" / "runtime-dispatch.json"
PROVENANCE = ROOT / "out" / "runtime_provenance.json"
CONFIG_FIXTURE = ROOT / "fixtures" / "config" / "vllm__pd_hybrid__user_config.json"

import sys  # noqa: E402  (path setup must run before the project import)

if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from motor import _runtime_switch  # noqa: E402


def _find_bash() -> str:
    """Prefer a GNU bash; on Windows ``bash`` may resolve to the WSL shim."""
    candidates = []
    for key in ("MOTOR_BASH", "BASH"):
        if os.environ.get(key):
            candidates.append(os.environ[key])
    for base in (os.environ.get("ProgramFiles"), os.environ.get("ProgramFiles(x86)")):
        if base:
            candidates.append(str(Path(base) / "Git" / "bin" / "bash.exe"))
    found = shutil.which("bash")
    if found:
        candidates.append(found)
    candidates.extend(["/usr/bin/bash", "/bin/bash"])
    for candidate in candidates:
        if not candidate or not Path(candidate).exists():
            continue
        try:
            probe = subprocess.run([candidate, "--version"], capture_output=True, timeout=15)
        except (OSError, subprocess.SubprocessError):
            continue
        if b"GNU bash" in probe.stdout:
            return candidate
    pytest.fail("no GNU bash found; the startup dispatcher contract cannot be exercised")


BASH = _find_bash()
MOTOR_RUN = ROOT / "scripts" / "motor-run"


def _run_dispatcher(*args, env_extra=None):
    env = {key: value for key, value in os.environ.items() if not key.startswith("MOTOR_RUNTIME")}
    env.pop("PYTHON_BIN", None)
    if env_extra:
        env.update(env_extra)
    return subprocess.run(
        [BASH, str(MOTOR_RUN), *args],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )


def _rust_binary() -> Path:
    binary = _runtime_switch.find_binary("node-manager")
    if binary is None:
        result = subprocess.run(
            ["cargo", "build", "-p", "motor-node-manager", "--locked"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        assert result.returncode == 0, result.stderr
        binary = _runtime_switch.find_binary("node-manager")
    assert binary is not None, "motor-node-manager was not produced by cargo"
    return binary


def test_dispatch_table_entry_is_frozen():
    data = json.loads(DISPATCH.read_text(encoding="utf-8"))
    assert data["components"]["node-manager"] == {
        "python_module": "motor.node_manager.main",
        "rust_bin": "motor-node-manager",
    }


def test_print_entry_defaults_to_python():
    result = _run_dispatcher("--component", "node-manager", "--print-entry")
    assert result.returncode == 0, result.stderr
    assert "motor.node_manager.main" in result.stdout


def test_print_entry_selects_the_rust_binary():
    binary = _rust_binary()
    result = _run_dispatcher(
        "--component",
        "node-manager",
        "--print-entry",
        env_extra={
            "MOTOR_RUNTIME_NODEMANAGER": "rust",
            "MOTOR_RUNTIME_STRICT": "1",
            "MOTOR_RUNTIME_BIN_DIR": str(binary.parent),
        },
    )
    assert result.returncode == 0, result.stderr
    assert Path(result.stdout.strip()).name.startswith("motor-node-manager")


def test_provenance_component_row_matches_the_requested_runtime():
    assert PROVENANCE.is_file(), "the session fixture must have written provenance"
    row = json.loads(PROVENANCE.read_text(encoding="utf-8"))["components"]["node-manager"]
    requested = _runtime_switch.requested_runtime("node-manager")
    assert row["actual"] == requested
    assert row["degraded"] is False
    if requested == "rust":
        assert isinstance(row["binary_sha256"], str)
        assert len(row["binary_sha256"]) == 64
    else:
        assert row["binary_sha256"] is None


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def _contract_config(tmp_path: Path, port: int) -> Path:
    document = json.loads(CONFIG_FIXTURE.read_text(encoding="utf-8"))
    node_manager = document["motor_engine_union_config"].setdefault("motor_nodemanger_config", {})
    node_manager["api_config"] = {"pod_ip": "127.0.0.1", "node_manager_port": port}
    # The host cannot validate POSIX-absolute cache_root values; the contract
    # under test is the management API, not startup acceleration.
    node_manager.pop("vllm_startup_acceleration_config", None)
    document["motor_controller_config"] = {
        "api_config": {
            "controller_api_host": "127.0.0.1",
            "controller_api_dns": "127.0.0.1",
            "controller_api_port": 1,
        }
    }
    path = tmp_path / "user_config.json"
    path.write_text(json.dumps(document), encoding="utf-8")
    return path


def _request(port: int, path: str, *, body=None, timeout=10.0):
    data = None if body is None else json.dumps(body).encode("utf-8")
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=data,
        headers={"Content-Type": "application/json"},
        method="POST" if data is not None else "GET",
    )
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            return response.status, json.loads(response.read().decode("utf-8"))
    except urllib.error.HTTPError as error:
        return error.code, json.loads(error.read().decode("utf-8"))


@pytest.fixture(scope="module")
def node_manager_process(tmp_path_factory):
    binary = _rust_binary()
    port = _free_port()
    config = _contract_config(tmp_path_factory.mktemp("p6-contract"), port)
    env = dict(os.environ)
    env.update(
        {
            "USER_CONFIG_PATH": str(config),
            "ROLE": "union",
            "JOB_NAME": "job",
            "POD_IP": "127.0.0.1",
        }
    )
    process = subprocess.Popen(
        [str(binary)],
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    deadline = time.monotonic() + 15.0
    ready = False
    while time.monotonic() < deadline:
        if process.poll() is not None:
            break
        try:
            socket.create_connection(("127.0.0.1", port), timeout=0.5).close()
            ready = True
            break
        except OSError:
            time.sleep(0.1)
    if not ready:
        process.kill()
        stdout, stderr = process.communicate(timeout=10)
        pytest.fail(
            "motor-node-manager did not serve the management API: "
            f"stdout={stdout.decode(errors='replace')} stderr={stderr.decode(errors='replace')}"
        )
    yield process, port
    if process.poll() is None:
        process.kill()
    process.wait(timeout=10)


def test_readiness_reports_endpoints_not_healthy(node_manager_process):
    _, port = node_manager_process
    status, body = _request(port, "/readiness")
    assert status == 503
    assert body == {
        "detail": {
            "message": "Node manager is not ready",
            "reason": "Endpoints not healthy",
        }
    }


def test_status_and_relaxed_query(node_manager_process):
    _, port = node_manager_process
    assert _request(port, "/node-manager/status") == (200, {"status": False})
    assert _request(port, "/node-manager/status?relaxed=true") == (200, {"status": False})


def test_start_validation_returns_422(node_manager_process):
    _, port = node_manager_process
    payload = {
        "job_name": "job",
        "role": "union",
        "instance_id": 1,
        "endpoints": [],
        "master_dp_ip": "10.0.0.2",
        "ranktable": None,
        "d2d_peer_ips": None,
        "node_rank": 0,
        "extra_env": {},
    }
    status, body = _request(port, "/node-manager/start", body=payload)
    assert status == 422
    assert body == {"detail": "Start command validation failed"}


def test_invalid_start_payload_returns_400(node_manager_process):
    _, port = node_manager_process
    status, body = _request(port, "/node-manager/start", body={"endpoints": "nope"})
    assert status == 400
    assert body == {"detail": "Invalid start command payload"}


def test_engine_restart_without_a_start_returns_400(node_manager_process):
    _, port = node_manager_process
    status, body = _request(port, "/node-manager/engine-restart", body={"action": "restart"})
    assert status == 400
    assert body == {"detail": "No engine start recorded, nothing to restart"}


def test_pause_and_resume_contract(node_manager_process):
    _, port = node_manager_process
    assert _request(port, "/node-manager/pause", body={}) == (
        200,
        {
            "status": "ok",
            "message": "Endpoints set to PAUSED",
            "engine_metrics_targets": [],
        },
    )
    assert _request(port, "/node-manager/resume", body={}) == (
        200,
        {"status": "ok", "message": "Endpoints resumed to NORMAL"},
    )


def test_stop_stops_and_exits(node_manager_process):
    process, port = node_manager_process
    assert _request(port, "/node-manager/stop", body={}) == (
        200,
        {"message": "All engine processes stopped successfully."},
    )
    process.wait(timeout=15)
    assert process.poll() is not None

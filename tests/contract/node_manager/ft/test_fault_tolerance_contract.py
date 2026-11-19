# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""p7 NodeManager engine fault-tolerance contract.

The suite starts the component selected by ``MOTOR_RUNTIME_NODEMANAGER`` (the
default python runtime or the Rust binary) with a contract config and exercises
the public FT proxy endpoints. Expected status codes and bodies come from the
frozen Python API (`motor/node_manager/api_server/node_manager_api.py`).

Python mode is the p7 rollback leg; Rust mode is the phase gate. Both must
produce the same HTTP contract.
"""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[4]
CONFIG_FIXTURE = ROOT / "fixtures" / "config" / "vllm__pd_hybrid__user_config.json"
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from motor import _runtime_switch  # noqa: E402


def _runtime() -> str:
    return os.environ.get("MOTOR_RUNTIME_NODEMANAGER", "python")


def _rust_binary() -> Path:
    binary = _runtime_switch.find_binary("node-manager")
    if binary is None:
        result = subprocess.run(
            ["cargo", "build", "-p", "motor-node-manager", "--features", "aux", "--locked"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        assert result.returncode == 0, result.stderr
        binary = _runtime_switch.find_binary("node-manager")
    assert binary is not None, "motor-node-manager was not produced by cargo"
    return binary


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def _contract_config(tmp_path: Path, port: int, *, proxy: bool) -> Path:
    document = json.loads(CONFIG_FIXTURE.read_text(encoding="utf-8"))
    node_manager = document["motor_engine_union_config"].setdefault("motor_nodemanger_config", {})
    node_manager["api_config"] = {"pod_ip": "127.0.0.1", "node_manager_port": port}
    node_manager.pop("vllm_startup_acceleration_config", None)
    node_manager["fault_tolerance_config"] = {
        "enable_dp_scale_down_proxy": proxy,
        "poll_timeout_sec": 1.0,
        "enable_dp_scale_up": False,
    }
    # No endpoint is started by this suite, so the port allocator has nothing
    # to allocate; keep it strict and local.
    node_manager["port_allocator_config"] = {
        "enable": False,
        "strategy": "strict",
    }
    document["motor_controller_config"] = {
        # The Controller config is the single source of truth for the proxy
        # gate: NodeManager derives `enable_dp_scale_down_proxy` from it.
        "fault_tolerance_config": {
            "enable_fault_tolerance": proxy,
            "enable_dp_scale_down": proxy,
        },
        "api_config": {
            "controller_api_host": "127.0.0.1",
            "controller_api_dns": "127.0.0.1",
            "controller_api_port": 1,
        },
    }
    path = tmp_path / "user_config.json"
    path.write_text(json.dumps(document), encoding="utf-8")
    return path


def _start_component(tmp_path: Path, *, proxy: bool):
    port = _free_port()
    config = _contract_config(tmp_path, port, proxy=proxy)
    env = {
        key: value
        for key, value in os.environ.items()
        if not key.startswith("MOTOR_RUNTIME_")
    }
    env.update(
        {
            "USER_CONFIG_PATH": str(config),
            "ROLE": "union",
            "JOB_NAME": "job",
            "POD_IP": "127.0.0.1",
            "PYTHONPATH": str(ROOT),
        }
    )
    if _runtime() == "rust":
        argv = [str(_rust_binary())]
    else:
        argv = [sys.executable, "-m", "motor.node_manager.main"]
    process = subprocess.Popen(
        argv,
        cwd=ROOT,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    deadline = time.monotonic() + 30.0
    while time.monotonic() < deadline:
        if process.poll() is not None:
            break
        try:
            socket.create_connection(("127.0.0.1", port), timeout=0.5).close()
            return process, port
        except OSError:
            time.sleep(0.1)
    if process.poll() is None:
        process.kill()
    stdout, stderr = process.communicate(timeout=10)
    pytest.fail(
        f"node-manager ({_runtime()}) did not serve the management API: "
        f"stdout={stdout.decode(errors='replace')} stderr={stderr.decode(errors='replace')}"
    )


def _post(port: int, path: str, body):
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=json.dumps(body).encode("utf-8"),
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            return response.status, json.loads(response.read().decode("utf-8"))
    except urllib.error.HTTPError as error:
        return error.code, json.loads(error.read().decode("utf-8"))


@pytest.fixture(scope="module")
def ft_proxy(tmp_path_factory):
    process, port = _start_component(tmp_path_factory.mktemp("p7-ft"), proxy=True)
    yield port
    if process.poll() is None:
        process.kill()
    process.wait(timeout=10)


@pytest.fixture(scope="module")
def ft_disabled(tmp_path_factory):
    process, port = _start_component(tmp_path_factory.mktemp("p7-ft-off"), proxy=False)
    yield port
    if process.poll() is None:
        process.kill()
    process.wait(timeout=10)


def test_provenance_matches_the_selected_runtime() -> None:
    row = json.loads(
        (ROOT / "out" / "runtime_provenance.json").read_text(encoding="utf-8")
    )["components"]["node-manager"]
    assert row["actual"] == _runtime()
    assert row["degraded"] is False


def test_disabled_proxy_returns_404(ft_disabled) -> None:
    assert _post(ft_disabled, "/node-manager/fault-tolerance/status", {"endpoint_ids": [1]}) == (
        404,
        {"detail": "DP scale-down proxy is disabled"},
    )


def test_status_requires_a_non_empty_rank_list(ft_proxy) -> None:
    assert _post(ft_proxy, "/node-manager/fault-tolerance/status", {"endpoint_ids": []}) == (
        400,
        {"detail": "'endpoint_ids' must be a non-empty a list of integer DP ranks"},
    )
    assert _post(ft_proxy, "/node-manager/fault-tolerance/status", {"endpoint_ids": "x"}) == (
        400,
        {"detail": "'endpoint_ids' must be a non-empty a list of integer DP ranks"},
    )


def test_status_for_an_unmanaged_rank_is_502(ft_proxy) -> None:
    assert _post(ft_proxy, "/node-manager/fault-tolerance/status", {"endpoint_ids": [1]}) == (
        502,
        {"detail": "Engine FT status query failed"},
    )


def test_apply_validation(ft_proxy) -> None:
    assert _post(
        ft_proxy,
        "/node-manager/fault-tolerance/apply",
        {"endpoint_ids": [1], "instruction": "explode"},
    ) == (400, {"detail": "Unsupported FT instruction"})
    assert _post(
        ft_proxy,
        "/node-manager/fault-tolerance/apply",
        {"endpoint_ids": [1], "instruction": "retry", "params": "nope"},
    ) == (400, {"detail": "'params' must be a JSON object"})
    assert _post(
        ft_proxy,
        "/node-manager/fault-tolerance/apply",
        {"endpoint_ids": [1], "instruction": "retry", "params": {}},
    ) == (502, {"detail": "Engine FT apply failed"})


def test_guard_validation(ft_proxy) -> None:
    assert _post(
        ft_proxy,
        "/node-manager/fault-tolerance/guard",
        {"request_id": "", "lease_sec": 10.0},
    ) == (502, {"detail": "Engine FT guard failed"})
    assert _post(
        ft_proxy,
        "/node-manager/fault-tolerance/guard",
        {"request_id": "tx-1", "lease_sec": 0},
    ) == (502, {"detail": "Engine FT guard failed"})
    assert _post(
        ft_proxy,
        "/node-manager/fault-tolerance/guard",
        {"request_id": "tx-1", "lease_sec": 300.1},
    ) == (502, {"detail": "Engine FT guard failed"})


def test_guard_finalize_round_trip_and_stale_finalize(ft_proxy) -> None:
    assert _post(
        ft_proxy,
        "/node-manager/fault-tolerance/guard",
        {"request_id": "tx-2", "lease_sec": 30.0},
    ) == (200, {"status": "guarded"})
    assert _post(
        ft_proxy,
        "/node-manager/fault-tolerance/finalize",
        {"request_id": "tx-2", "retired_endpoint_ids": [], "commit": False},
    ) == (200, {"status": "aborted"})
    assert _post(
        ft_proxy,
        "/node-manager/fault-tolerance/finalize",
        {"request_id": "tx-2", "retired_endpoint_ids": [], "commit": False},
    ) == (502, {"detail": "Engine FT finalize failed"})


def test_finalize_requires_a_request_id_and_rank_on_commit(ft_proxy) -> None:
    assert _post(
        ft_proxy,
        "/node-manager/fault-tolerance/finalize",
        {"request_id": "", "retired_endpoint_ids": [], "commit": False},
    ) == (502, {"detail": "Engine FT finalize failed"})
    assert _post(
        ft_proxy,
        "/node-manager/fault-tolerance/finalize",
        {"request_id": "tx-3", "retired_endpoint_ids": [], "commit": True},
    ) == (
        400,
        {"detail": "'dp_master_rank' must be a non-negative integer when committing"},
    )


def test_kill_workers_validates_the_rank_list(ft_proxy) -> None:
    assert _post(
        ft_proxy,
        "/node-manager/fault-tolerance/kill-workers",
        {"endpoint_ids": "x"},
    ) == (
        400,
        {"detail": "'endpoint_ids' must be an empty or a list of integer DP ranks"},
    )

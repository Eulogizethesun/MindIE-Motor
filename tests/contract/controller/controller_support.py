# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Shared helpers for the p8 Controller contract suite."""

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

ROOT = Path(__file__).resolve().parents[3]
DISPATCH = ROOT / "capabilities" / "runtime-dispatch.json"
PROVENANCE = ROOT / "out" / "runtime_provenance.json"

if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from motor import _runtime_switch  # noqa: E402


def runtime() -> str:
    return os.environ.get("MOTOR_RUNTIME_CONTROLLER", "python")


def rust_binary() -> Path:
    binary = _runtime_switch.find_binary("controller")
    if binary is None:
        result = subprocess.run(
            ["cargo", "build", "-p", "motor-controller", "--locked"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        assert result.returncode == 0, result.stderr
        binary = _runtime_switch.find_binary("controller")
    assert binary is not None, "motor-controller was not produced by cargo"
    return binary


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def contract_config(
    tmp_path: Path,
    port: int,
    fault_tolerance: dict | None = None,
) -> tuple[Path, int]:
    observability_port = free_port()
    fault_tolerance_config = {
        "enable_fault_tolerance": False,
        "enable_dp_scale_down": False,
        "enable_dp_scale_up": False,
    }
    if fault_tolerance:
        fault_tolerance_config.update(fault_tolerance)
    document = {
        "motor_controller_config": {
            "api_config": {
                "controller_api_host": "127.0.0.1",
                "controller_api_dns": "127.0.0.1",
                "controller_api_port": port,
                "observability_api_port": observability_port,
            },
            "observability_config": {"observability_enable": True},
            "fault_tolerance_config": fault_tolerance_config,
            "standby_config": {"enable_master_standby": False},
            "etcd_config": {"enable_etcd_persistence": False},
            "port_allocator_config": {"enable": False},
        }
    }
    path = tmp_path / "user_config.json"
    path.write_text(json.dumps(document), encoding="utf-8")
    return path, observability_port


def start_controller(
    tmp_path: Path,
    fault_tolerance: dict | None = None,
) -> tuple[subprocess.Popen, int, int]:
    port = free_port()
    config, observability_port = contract_config(tmp_path, port, fault_tolerance)
    env = {
        key: value
        for key, value in os.environ.items()
        if not key.startswith("MOTOR_RUNTIME_")
    }
    env.update(
        {
            "USER_CONFIG_PATH": str(config),
            "CONFIG_PATH": str(config),
            "ROLE": "union",
            "JOB_NAME": "job",
            "POD_IP": "127.0.0.1",
            "PYTHONPATH": str(ROOT),
            "MOTOR_TEST_NO_INSTALL": "1",
        }
    )
    if runtime() == "rust":
        argv = [str(rust_binary()), "--config", str(config)]
    else:
        argv = [sys.executable, "-m", "motor.controller.main", "--config", str(config)]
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
            return process, port, observability_port
        except OSError:
            time.sleep(0.1)
    process.kill()
    stdout, stderr = process.communicate(timeout=10)
    raise AssertionError(
        "motor-controller did not serve the management API: "
        f"stdout={stdout.decode(errors='replace')} stderr={stderr.decode(errors='replace')}"
    )


def stop_controller(process: subprocess.Popen) -> None:
    if process.poll() is None:
        process.kill()
    process.wait(timeout=10)


def request(port: int, path: str, *, body=None, timeout=10.0):
    data = None if body is None else json.dumps(body).encode("utf-8")
    url = f"http://127.0.0.1:{port}{path}"
    req = urllib.request.Request(
        url,
        data=data,
        headers={"Content-Type": "application/json"},
        method="POST" if data is not None else "GET",
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as response:
            return response.status, json.loads(response.read().decode("utf-8"))
    except urllib.error.HTTPError as error:
        return error.code, json.loads(error.read().decode("utf-8"))


def run_dispatcher(*args, env_extra=None):
    env = {
        key: value
        for key, value in os.environ.items()
        if not key.startswith("MOTOR_RUNTIME")
    }
    env.pop("PYTHON_BIN", None)
    if env_extra:
        env.update(env_extra)
    bash = os.environ.get("MOTOR_BASH") or "bash"
    return subprocess.run(
        [bash, str(ROOT / "scripts" / "motor-run"), *args],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )


def cargo_test(target: str) -> None:
    """Run one named Rust test target; failure fails the theme."""
    env = dict(os.environ)
    env.setdefault("MOTOR_TEST_NO_INSTALL", "1")
    result = subprocess.run(
        ["cargo", "test", "-p", "motor-controller", "--locked", "--test", target],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
    )
    assert result.returncode == 0, (
        f"cargo test --test {target} failed:\n{result.stdout}\n{result.stderr}"
    )

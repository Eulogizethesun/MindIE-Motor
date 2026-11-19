# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""A8/A20 startup-dispatcher contract (frozen component/role mapping)."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
DISPATCH = ROOT / "capabilities" / "runtime-dispatch.json"
SCRIPT = ROOT / "scripts" / "motor-run"

EXPECTED = {
    "coordinator": ("motor.coordinator.main", "motor-coordinator"),
    "controller": ("motor.controller.main", "motor-controller"),
    "node-manager": ("motor.node_manager.main", "motor-node-manager"),
}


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
            probe = subprocess.run(
                [candidate, "--version"], capture_output=True, timeout=15
            )
        except (OSError, subprocess.SubprocessError):
            continue
        if b"GNU bash" in probe.stdout:
            return candidate
    pytest.fail("no GNU bash found; the startup dispatcher contract cannot be exercised")


BASH = _find_bash()


def _run(*args, env_extra=None):
    env = {key: value for key, value in os.environ.items() if not key.startswith("MOTOR_RUNTIME")}
    env.pop("PYTHON_BIN", None)
    if env_extra:
        env.update(env_extra)
    return subprocess.run(
        [BASH, str(SCRIPT), *args],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )


def test_dispatch_table_is_frozen():
    data = json.loads(DISPATCH.read_text(encoding="utf-8"))
    assert data["schema"] == 1
    assert set(data["components"]) == set(EXPECTED)
    for component, (module, binary) in EXPECTED.items():
        assert data["components"][component]["python_module"] == module
        assert data["components"][component]["rust_bin"] == binary
    assert data["coordinator_roles"] == ["daemon", "obs", "mgmt", "infer"]
    assert data["legal_runtime_values"] == ["python", "rust"]
    assert data["role_values"] == ["python", "daemon", "obs", "mgmt", "infer"]
    assert data["strict_default"] == "0"
    # p17 (A8) + p18 batch B: obs/mgmt/infer Rust roles are supervised by the
    # daemon (`role_adapter_rust`); the daemon entry names the Rust binary.
    entries = data["coordinator_role_entries"]
    assert set(entries) == set(data["coordinator_roles"])
    for role in ("obs", "mgmt", "infer"):
        assert entries[role]["python"] == "python_module"
        assert entries[role]["rust"] == "role_adapter_rust"
    assert entries["daemon"]["rust"] == "rust_bin"


def test_script_references_the_frozen_mapping():
    text = SCRIPT.read_text(encoding="utf-8")
    for module, binary in EXPECTED.values():
        assert module in text, module
        assert binary in text, binary
    for token in ("MOTOR_RUNTIME_STRICT", "MOTOR_RUNTIME_BIN_DIR", "falling back to python"):
        assert token in text, token


@pytest.mark.skipif(os.name == "nt", reason="MOTOR_RUNTIME_BIN_DIR splits on ':' (gate runs on Linux)")
def test_role_flip_stays_on_the_daemon_entry(tmp_path):
    """A8: a flipped Coordinator role never execs the component binary."""
    binary = tmp_path / "motor-coordinator"
    binary.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    binary.chmod(0o755)
    for role in ("obs", "mgmt", "infer"):
        result = _run(
            "--component",
            "coordinator",
            "--role",
            role,
            "--print-entry",
            env_extra={
                "MOTOR_RUNTIME_COORDINATOR": "rust",
                "MOTOR_RUNTIME_STRICT": "1",
                "MOTOR_RUNTIME_BIN_DIR": str(tmp_path),
            },
        )
        assert result.returncode == 0, result.stderr
        assert "motor.coordinator.main" in result.stdout, role
        assert str(binary) not in result.stdout, role


def test_print_entry_defaults_to_python():
    result = _run("--component", "coordinator", "--role", "obs", "--print-entry")
    assert result.returncode == 0, result.stderr
    assert "motor.coordinator.main" in result.stdout


def test_print_entry_for_each_component():
    for component, (module, _binary) in EXPECTED.items():
        result = _run("--component", component, "--print-entry")
        assert result.returncode == 0, result.stderr
        assert module in result.stdout, component


def test_illegal_role_exits_non_zero():
    result = _run("--component", "coordinator", "--role", "bogus", "--print-entry")
    assert result.returncode != 0


def test_illegal_component_and_role_on_non_coordinator_exit_non_zero():
    assert _run("--component", "deployer", "--print-entry").returncode != 0
    assert _run("--component", "controller", "--role", "obs", "--print-entry").returncode != 0


def test_strict_one_without_binary_is_hard_failure(tmp_path):
    # A8: an explicit MOTOR_RUNTIME_BIN_DIR is authoritative, so an empty one
    # really means "no binary" even when the repo target/ tree is built.
    result = _run(
        "--component",
        "coordinator",
        "--print-entry",
        env_extra={
            "MOTOR_RUNTIME_COORDINATOR": "rust",
            "MOTOR_RUNTIME_STRICT": "1",
            "MOTOR_RUNTIME_BIN_DIR": str(tmp_path),
        },
    )
    assert result.returncode == 1, result.stderr
    assert "was not found" in result.stderr


def test_strict_zero_without_binary_warns_and_falls_back(tmp_path):
    result = _run(
        "--component",
        "coordinator",
        "--print-entry",
        env_extra={
            "MOTOR_RUNTIME_COORDINATOR": "rust",
            "MOTOR_RUNTIME_STRICT": "0",
            "MOTOR_RUNTIME_BIN_DIR": str(tmp_path),
        },
    )
    assert result.returncode == 0, result.stderr
    assert "WARN" in result.stderr
    assert "motor.coordinator.main" in result.stdout


@pytest.mark.parametrize("value", ["golang", "Rust ", ""])
def test_illegal_runtime_value_is_rejected(value):
    result = _run(
        "--component",
        "coordinator",
        "--print-entry",
        env_extra={"MOTOR_RUNTIME": value},
    )
    # Empty string falls through to the default; the other two are illegal.
    if value.strip() == "":
        assert result.returncode == 0
    else:
        assert result.returncode != 0


def test_bash_is_available_in_the_gate_environment():
    # The dispatcher is a shell entry, so its contract includes requiring GNU bash.
    assert Path(BASH).exists()

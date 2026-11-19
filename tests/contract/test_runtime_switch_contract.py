# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""A8 runtime-switch contract (defaults, strict mode, illegal values)."""

from __future__ import annotations

import pytest

from motor import _runtime_switch

COMPONENTS = ("coordinator", "controller", "node-manager", "deployer")
ROLES = ("daemon", "obs", "mgmt", "infer")


def test_default_matrix_is_python_and_not_degraded():
    payload = _runtime_switch.matrix({})
    assert payload["schema"] == 1
    assert payload["skips"] == []
    assert set(payload["components"]) == set(COMPONENTS)
    for name, row in payload["components"].items():
        assert row["actual"] == "python", name
        assert row["degraded"] is False, name
        assert row["binary_sha256"] is None, name
    coordinator = payload["components"]["coordinator"]
    assert set(coordinator["roles"]) == set(ROLES)
    for role, row in coordinator["roles"].items():
        assert row["actual"] == "python", role
        assert row["degraded"] is False, role


def test_strict_defaults_to_zero():
    assert _runtime_switch.parse_strict(None) is False
    assert _runtime_switch.parse_strict("") is False
    assert _runtime_switch.parse_strict("0") is False
    assert _runtime_switch.parse_strict("1") is True
    with pytest.raises(_runtime_switch.RuntimeSwitchError):
        _runtime_switch.parse_strict("yes")


def test_component_override_wins_over_global():
    env = {"MOTOR_RUNTIME": "rust", "MOTOR_RUNTIME_CONTROLLER": "python"}
    assert _runtime_switch.requested_runtime("controller", env) == "python"
    assert _runtime_switch.requested_runtime("coordinator", env) == "rust"
    assert _runtime_switch.requested_runtime("coordinator", {}) == "python"


def test_illegal_runtime_value_is_rejected():
    with pytest.raises(_runtime_switch.RuntimeSwitchError):
        _runtime_switch.matrix({"MOTOR_RUNTIME": "golang"})
    with pytest.raises(_runtime_switch.RuntimeSwitchError):
        _runtime_switch.matrix({"MOTOR_RUNTIME_COORDINATOR": "golang"})


def test_strict_one_missing_binary_is_hard_failure():
    env = {
        "MOTOR_RUNTIME_COORDINATOR": "rust",
        "MOTOR_RUNTIME_STRICT": "1",
        "MOTOR_RUNTIME_BIN_DIR": "",
    }
    with pytest.raises(_runtime_switch.RuntimeUnavailableError):
        _runtime_switch.matrix(env)


def test_strict_zero_missing_binary_degrades_with_warning(caplog):
    env = {
        "MOTOR_RUNTIME_COORDINATOR": "rust",
        "MOTOR_RUNTIME_STRICT": "0",
        "MOTOR_RUNTIME_BIN_DIR": "",
    }
    with caplog.at_level("WARNING", logger="motor.runtime"):
        payload = _runtime_switch.matrix(env)
    coordinator = payload["components"]["coordinator"]
    assert coordinator["actual"] == "python"
    assert coordinator["degraded"] is True
    assert coordinator["binary_sha256"] is None
    assert any("falling back to python" in record.message for record in caplog.records)
    # A8.3/78th revision: an unset role means ROLE=python, i.e. every role row
    # stays on the Python module and is not marked degraded.
    for role, row in coordinator["roles"].items():
        assert row["actual"] == "python", role
        assert row["degraded"] is False, role


def test_role_python_means_all_python_even_with_component_rust(tmp_path):
    binary = _fake_binary(tmp_path)
    env = {
        "MOTOR_RUNTIME_COORDINATOR": "rust",
        "MOTOR_RUNTIME_STRICT": "1",
        "MOTOR_RUNTIME_COORDINATOR_ROLE": "python",
        "MOTOR_RUNTIME_BIN_DIR": str(tmp_path),
    }
    coordinator = _runtime_switch.matrix(env)["components"]["coordinator"]
    assert binary.exists()
    assert coordinator["actual"] == "python"
    for role, row in coordinator["roles"].items():
        assert row["actual"] == "python", role
        assert row["degraded"] is False, role


def test_batch_a_matrix_is_obs_only(tmp_path):
    _fake_binary(tmp_path)
    env = {
        "MOTOR_RUNTIME_COORDINATOR": "rust",
        "MOTOR_RUNTIME_STRICT": "1",
        "MOTOR_RUNTIME_COORDINATOR_ROLE": "obs",
        "MOTOR_RUNTIME_BIN_DIR": str(tmp_path),
    }
    coordinator = _runtime_switch.matrix(env)["components"]["coordinator"]
    assert coordinator["roles"]["obs"]["actual"] == "rust"
    assert coordinator["roles"]["obs"]["binary_sha256"]
    for role in ("daemon", "mgmt", "infer"):
        assert coordinator["roles"][role]["actual"] == "python", role
    assert coordinator["actual"] == "python"


def test_batch_b_matrix_is_mgmt_only(tmp_path):
    _fake_binary(tmp_path)
    env = {
        "MOTOR_RUNTIME_COORDINATOR": "rust",
        "MOTOR_RUNTIME_STRICT": "1",
        "MOTOR_RUNTIME_COORDINATOR_ROLE": "mgmt",
        "MOTOR_RUNTIME_BIN_DIR": str(tmp_path),
    }
    coordinator = _runtime_switch.matrix(env)["components"]["coordinator"]
    assert coordinator["roles"]["mgmt"]["actual"] == "rust"
    assert coordinator["roles"]["mgmt"]["binary_sha256"]
    for role in ("daemon", "obs", "infer"):
        assert coordinator["roles"][role]["actual"] == "python", role
    assert coordinator["actual"] == "python"


def test_daemon_role_takes_over_in_batch_b(tmp_path):
    _fake_binary(tmp_path)
    env = {
        "MOTOR_RUNTIME_COORDINATOR": "rust",
        "MOTOR_RUNTIME_STRICT": "1",
        "MOTOR_RUNTIME_COORDINATOR_ROLE": "daemon",
        "MOTOR_RUNTIME_BIN_DIR": str(tmp_path),
    }
    coordinator = _runtime_switch.matrix(env)["components"]["coordinator"]
    assert coordinator["roles"]["daemon"]["actual"] == "rust"
    assert coordinator["roles"]["daemon"]["binary_sha256"]
    assert coordinator["actual"] == "rust"
    for role in ("obs", "mgmt", "infer"):
        assert coordinator["roles"][role]["actual"] == "python", role


def _fake_binary(directory):
    path = directory / "motor-coordinator"
    path.write_bytes(b"#!/bin/sh\nexit 0\n")
    path.chmod(0o755)
    return path


def test_role_selector_scopes_the_rust_attempt():
    env = {
        "MOTOR_RUNTIME_COORDINATOR": "rust",
        "MOTOR_RUNTIME_COORDINATOR_ROLE": "obs",
        "MOTOR_RUNTIME_STRICT": "0",
        "MOTOR_RUNTIME_BIN_DIR": "",
    }
    rows = _runtime_switch.matrix(env)["components"]["coordinator"]["roles"]
    assert rows["obs"]["degraded"] is True
    for role in ("daemon", "mgmt", "infer"):
        assert rows[role]["degraded"] is False, role


def test_illegal_role_is_rejected():
    assert _runtime_switch.parse_role(None) == "python"
    assert _runtime_switch.parse_role("obs") == "obs"
    with pytest.raises(_runtime_switch.RuntimeSwitchError):
        _runtime_switch.parse_role("bogus")
    with pytest.raises(_runtime_switch.RuntimeSwitchError):
        _runtime_switch.matrix({"MOTOR_RUNTIME_COORDINATOR_ROLE": "bogus"})

# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""A22 effective-config snapshot contract (atomic write, argv hand-off, no re-read)."""

from __future__ import annotations

import json
import os

import pytest

from motor.coordinator.daemon.config_snapshot import (
    SNAPSHOT_SCHEMA,
    SnapshotError,
    read_snapshot,
    snapshot_payload,
    write_snapshot,
)
from motor.coordinator.daemon.role_adapter import SubprocessRoleAdapter


class FakeConfig:
    def __init__(self, value):
        self.value = value

    def to_dict(self):
        return {"api_config": {"port": self.value}, "nested": {"enabled": True}}


def test_snapshot_requires_to_dict():
    with pytest.raises(SnapshotError):
        snapshot_payload(object())


def test_write_is_atomic_and_leaves_no_temp_files(tmp_path):
    target = tmp_path / "snap.json"
    write_snapshot(FakeConfig(1), target, generated_at="2026-01-01T00:00:00Z")
    payload = read_snapshot(target)
    assert payload["schema"] == SNAPSHOT_SCHEMA
    assert payload["component"] == "coordinator"
    assert payload["config"]["api_config"]["port"] == 1
    leftovers = [path.name for path in tmp_path.iterdir() if path.name != "snap.json"]
    assert leftovers == []


def test_rewrite_is_visible_to_the_next_spawn(tmp_path):
    target = tmp_path / "snap.json"
    write_snapshot(FakeConfig(1), target)
    first = SubprocessRoleAdapter("mgmt", 10, "/bin/true", target).argv()
    write_snapshot(FakeConfig(2), target)
    second = SubprocessRoleAdapter("mgmt", 10, "/bin/true", target).argv()
    assert first == second  # same daemon-owned path
    assert read_snapshot(target)["config"]["api_config"]["port"] == 2


def test_child_receives_snapshot_via_argv_not_user_config(tmp_path, monkeypatch):
    target = tmp_path / "snap.json"
    write_snapshot(FakeConfig(7), target)
    monkeypatch.setenv("MOTOR_CONFIG_PATH", str(tmp_path / "user_config.json"))
    argv = SubprocessRoleAdapter("infer", 55, "/usr/local/bin/motor-coordinator", target).argv()
    assert argv[-2:] == ["--config", str(target)]
    joined = " ".join(argv)
    assert "user_config.json" not in joined
    assert "--daemon-pid" in argv
    assert argv[argv.index("--daemon-pid") + 1] == "55"


def test_rejects_invalid_snapshot(tmp_path):
    target = tmp_path / "snap.json"
    target.write_text(json.dumps({"schema": 999}), encoding="utf-8")
    with pytest.raises(SnapshotError):
        read_snapshot(target)
    target.write_text("[]", encoding="utf-8")
    with pytest.raises(SnapshotError):
        read_snapshot(target)


def test_snapshot_is_self_contained(tmp_path, monkeypatch):
    target = tmp_path / "snap.json"
    write_snapshot(FakeConfig(3), target)
    monkeypatch.setenv("MOTOR_CONFIG_PATH", "/does/not/exist.json")
    payload = read_snapshot(target)
    assert payload["config"]["nested"] == {"enabled": True}
    assert os.path.isfile(target)

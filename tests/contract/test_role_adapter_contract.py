# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""A8/A21/A22 role-adapter contract (argv, liveness, three-stage termination)."""

from __future__ import annotations

import subprocess

import pytest

from motor.coordinator.daemon.role_adapter import SubprocessRoleAdapter


class FakeProcess:
    """Minimal Popen stand-in with a controllable liveness."""

    def __init__(self, argv, *, alive=True, dies_on_terminate=False, env=None):
        self.argv = list(argv)
        self.env = env
        self.pid = 4242
        self._alive = alive
        self._dies_on_terminate = dies_on_terminate
        self.terminated = 0
        self.killed = 0
        self.waits: list[float | None] = []

    def poll(self):
        return None if self._alive else 0

    def wait(self, timeout=None):
        self.waits.append(timeout)
        if self._alive:
            raise subprocess.TimeoutExpired(self.argv, timeout)
        return 0

    def terminate(self):
        self.terminated += 1
        if self._dies_on_terminate:
            self._alive = False

    def kill(self):
        self.killed += 1
        self._alive = False


def _adapter(tmp_path, factory, **kwargs):
    snapshot = tmp_path / "snapshot.json"
    snapshot.write_text("{}\n", encoding="utf-8")
    return SubprocessRoleAdapter(
        "obs",
        daemon_pid=1234,
        binary="/usr/local/bin/motor-coordinator",
        config_snapshot=snapshot,
        popen_factory=factory,
        **kwargs,
    )


def test_spawn_argv_is_frozen(tmp_path):
    adapter = _adapter(tmp_path, lambda argv, env=None: FakeProcess(argv))
    assert adapter.argv() == [
        "/usr/local/bin/motor-coordinator",
        "--role",
        "obs",
        "--daemon-pid",
        "1234",
        "--config",
        str(tmp_path / "snapshot.json"),
    ]


def test_is_running_is_any_alive(tmp_path):
    adapter = _adapter(tmp_path, lambda argv, env=None: FakeProcess(argv, alive=False))
    assert adapter.start() is False
    assert adapter.is_running() is False


def test_stop_kills_when_terminate_times_out(tmp_path):
    created = []

    def factory(argv, env=None):
        process = FakeProcess(argv)
        created.append(process)
        return process

    adapter = _adapter(tmp_path, factory)
    assert adapter.start() is True
    assert adapter.is_running() is True
    adapter.stop()
    assert created[0].terminated == 1
    assert created[0].waits[0] == 10.0
    assert created[0].killed == 1
    assert adapter.is_running() is False


def test_stop_does_not_kill_a_graceful_process(tmp_path):
    created = []

    def factory(argv, env=None):
        process = FakeProcess(argv, dies_on_terminate=True)
        created.append(process)
        return process

    adapter = _adapter(tmp_path, factory)
    assert adapter.start() is True
    adapter.stop()
    assert created[0].terminated == 1
    assert created[0].killed == 0


def test_illegal_role_and_missing_snapshot_are_rejected(tmp_path):
    with pytest.raises(Exception):
        SubprocessRoleAdapter("bogus", 1, "/bin/true", tmp_path / "s.json")
    with pytest.raises(Exception):
        SubprocessRoleAdapter("obs", 1, "/bin/true", "")

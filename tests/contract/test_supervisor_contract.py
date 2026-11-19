# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""A21 supervisor contract baseline.

The Coordinator process package eagerly imports the POSIX-only scheduler stack
(``fcntl``), so these modules are loaded **by file path** instead of through
``motor.coordinator.process``.  That keeps the contract suite runnable on the
Windows host while still asserting the reference implementation, not a copy.
"""

from __future__ import annotations

import ast
import importlib.util
from pathlib import Path
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[2]
PROCESS_DIR = ROOT / "motor" / "coordinator" / "process"
SUPERVISOR = ROOT / "motor" / "coordinator" / "daemon" / "subprocess_supervisor.py"


def _load(path: Path, name: str):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


constants = _load(PROCESS_DIR / "constants.py", "_contract_process_constants")
base = _load(PROCESS_DIR / "base.py", "_contract_process_base")


def _module_literal(path: Path, name: str):
    tree = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
    for node in tree.body:
        if isinstance(node, ast.Assign):
            for target in node.targets:
                if isinstance(target, ast.Name) and target.id == name:
                    return ast.literal_eval(node.value)
    raise AssertionError(f"{name} is not a module-level literal in {path}")


class FakeProc:
    def __init__(self, *, alive=True):
        self.name = "FakeProcess"
        self.pid = 99
        self._alive = alive
        self.terminated = 0
        self.killed = 0
        self.joins: list[float | None] = []

    def is_alive(self):
        return self._alive

    def start(self):
        return None

    def terminate(self):
        self.terminated += 1

    def join(self, timeout=None):
        self.joins.append(timeout)

    def kill(self):
        self.killed += 1
        self._alive = False


class FakeManager(base.BaseProcessManager):
    def __init__(self, proc):
        super().__init__(config=None, process_name="Fake")
        self._proc = proc

    def _create_process(self, index):
        return self._proc

    def _get_process_count(self):
        return 1


def test_process_name_table_and_orders_are_frozen():
    assert constants.PROCESS_KEY_MGMT == "MgmtProcess"
    assert constants.PROCESS_KEY_OBS == "ObsProcess"
    assert constants.PROCESS_KEY_INFERENCE == "InferenceWorkers"
    assert constants.START_ORDER == [
        constants.PROCESS_KEY_MGMT,
        constants.PROCESS_KEY_OBS,
        constants.PROCESS_KEY_INFERENCE,
    ]
    assert constants.STOP_ORDER == [
        constants.PROCESS_KEY_INFERENCE,
        constants.PROCESS_KEY_OBS,
        constants.PROCESS_KEY_MGMT,
    ]


def test_supervisor_constants_are_frozen():
    assert _module_literal(SUPERVISOR, "CHECK_INTERVAL") == 2.0
    assert _module_literal(SUPERVISOR, "MAX_RESTART_PER_MINUTE") == 5
    assert _module_literal(SUPERVISOR, "RESTART_WINDOW_SECONDS") == 60.0
    assert _module_literal(PROCESS_DIR / "base.py", "TERMINATE_TIMEOUT") == 10.0


def test_is_running_is_any_alive():
    manager = SimpleNamespace(_processes=[FakeProc(alive=False), FakeProc(alive=True)])
    assert base.BaseProcessManager.is_running(manager) is True
    manager._processes = [FakeProc(alive=False), FakeProc(alive=False)]
    assert base.BaseProcessManager.is_running(manager) is False


def test_terminate_sequence_is_term_join10_kill():
    proc = FakeProc(alive=True)
    base.BaseProcessManager._terminate_process(SimpleNamespace(), proc)
    assert proc.terminated == 1
    assert proc.joins == [10.0]
    assert proc.killed == 1


def test_terminate_skips_dead_process():
    proc = FakeProc(alive=False)
    base.BaseProcessManager._terminate_process(SimpleNamespace(), proc)
    assert proc.terminated == 0
    assert proc.joins == []


def test_start_returns_false_when_process_exits_immediately():
    manager = FakeManager(FakeProc(alive=False))
    assert manager.start() is False

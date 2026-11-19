#!/usr/bin/env python3
# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""Freeze the p10 strategy matrix from the Python reference.

The generator loads ``strategy/strategy.py`` without executing the strategy
package ``__init__`` (which imports every strategy and the NodeManager HTTP
client), stubs ``InstanceManager`` with a one-instance lookup, and evaluates
``generate_strategy_map()[level](fault_code, instance_id, config)`` for the
whole cross product of:

* fault level L0-L6;
* fault codes (engine dead/unhealthy, A2 linkdown, token-reinference codes,
  unknown);
* instance role (prefill / decode / union with one or two NodeManagers /
  encode / no instance);
* hardware type (``800I_A2`` / ``800I_A3`` / empty);
* the four fault-tolerance switch combinations that change the decision.

Dev-only: never called by a gate. Output is LF-only so the recorded sha256
matches the git blob.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import pathlib
import subprocess
import sys
import types

ROOT = pathlib.Path(__file__).resolve().parent.parent
PHASE = "p10"
FIXTURE = ROOT / "fixtures" / "p10" / "strategy_matrix.json"
STRATEGY_DIR = ROOT / "motor" / "controller" / "fault_tolerance" / "strategy"

LEVELS = list(range(7))
FAULT_CODES = [0, 0x1000001, 0x1000002, 0x81078603, 0x00F1FEF5, 0x08520003, 0x12345678]
ROLE_SCENARIOS = [
    ("prefill", 1),
    ("decode", 1),
    ("union", 1),
    ("union", 2),
    ("encode", 1),
    (None, 0),
]
HARDWARE_TYPES = ["800I_A2", "800I_A3", ""]
FLAG_SETS = [
    {"enable_scale_p2d": True, "enable_token_reinference": True, "enable_engine_relaunch": True},
    {"enable_scale_p2d": False, "enable_token_reinference": True, "enable_engine_relaunch": True},
    {"enable_scale_p2d": True, "enable_token_reinference": False, "enable_engine_relaunch": True},
    {"enable_scale_p2d": True, "enable_token_reinference": True, "enable_engine_relaunch": False},
]


def git(*args: str) -> str:
    return subprocess.run(
        ["git", *args],
        cwd=ROOT,
        check=True,
        capture_output=True,
        text=True,
        encoding="utf-8",
    ).stdout


def reference_commit() -> str:
    try:
        return git("rev-parse", "python-reference^{commit}").strip()
    except (subprocess.CalledProcessError, FileNotFoundError):
        return ""


def source_sha256(relative: str) -> str:
    try:
        blob = subprocess.run(
            ["git", "show", "python-reference:" + relative],
            cwd=ROOT,
            check=True,
            capture_output=True,
        ).stdout
    except (subprocess.CalledProcessError, FileNotFoundError):
        return ""
    import hashlib

    return hashlib.sha256(blob).hexdigest()


class FakeInstance:
    """Minimal instance surface used by the strategy table."""

    def __init__(self, role: str, node_manager_count: int) -> None:
        self.role = role
        self.node_managers = [object() for _ in range(node_manager_count)]

    def get_node_managers(self) -> list:
        return list(self.node_managers)

    def get_node_managers_num(self) -> int:
        return len(self.node_managers)


def install_stubs() -> dict:
    """Load the reference strategy module without the heavy package imports."""
    sys.path.insert(0, str(ROOT))
    current = {"instance": None}

    class FakeInstanceManager:
        def get_instance(self, instance_id):  # noqa: ANN001
            del instance_id
            return current["instance"]

        def get_instance_by_job_name(self, job_name):  # noqa: ANN001
            del job_name
            return current["instance"]

        def get_instances_by_role(self, role):  # noqa: ANN001
            del role
            return []

    core_package = types.ModuleType("motor.controller.core")
    core_package.__path__ = []  # type: ignore[attr-defined]
    instance_manager_module = types.ModuleType("motor.controller.core.instance_manager")
    instance_manager_module.InstanceManager = FakeInstanceManager  # type: ignore[attr-defined]
    sys.modules["motor.controller.core"] = core_package
    sys.modules["motor.controller.core.instance_manager"] = instance_manager_module

    package_name = "motor.controller.fault_tolerance.strategy"
    package = types.ModuleType(package_name)
    package.__path__ = [str(STRATEGY_DIR)]  # type: ignore[attr-defined]
    sys.modules[package_name] = package

    def load(name: str, path: pathlib.Path):
        spec = importlib.util.spec_from_file_location(name, path)
        module = importlib.util.module_from_spec(spec)
        sys.modules[name] = module
        spec.loader.exec_module(module)
        return module

    base = load(package_name + ".base", STRATEGY_DIR / "base.py")
    package.base = base  # type: ignore[attr-defined]
    strategy = load(package_name + ".strategy", STRATEGY_DIR / "strategy.py")

    from motor.config.controller import ControllerConfig

    return {"strategy": strategy, "config": ControllerConfig, "current": current}


def config_for(config_class, flags: dict, hardware_type: str):
    config = config_class()
    config.fault_tolerance_config.enable_scale_p2d = flags["enable_scale_p2d"]
    config.fault_tolerance_config.enable_token_reinference = flags["enable_token_reinference"]
    config.fault_tolerance_config.enable_engine_relaunch = flags["enable_engine_relaunch"]
    config.hardware_type = hardware_type
    return config


def build_cases(stubs: dict) -> list[dict]:
    strategy_map = stubs["strategy"].generate_strategy_map()
    current = stubs["current"]
    cases = []
    for level in LEVELS:
        lookup = strategy_map[level]
        for role, node_manager_count in ROLE_SCENARIOS:
            current["instance"] = (
                None if role is None else FakeInstance(role, node_manager_count)
            )
            for fault_code in FAULT_CODES:
                for hardware_type in HARDWARE_TYPES:
                    for flags in FLAG_SETS:
                        config = config_for(stubs["config"], flags, hardware_type)
                        result = lookup(fault_code, 1, config)
                        cases.append(
                            {
                                "level": level,
                                "fault_code": fault_code,
                                "role": role,
                                "node_managers": node_manager_count,
                                "hardware_type": hardware_type,
                                "flags": flags,
                                "strategy": None if result is None else result.__name__,
                            }
                        )
    return cases


def render(cases: list[dict]) -> str:
    header = {
        "schema": 1,
        "phase": PHASE,
        "generator": "scripts/gen_p10_strategy_matrix.py",
        "reference": {
            "tag": "python-reference",
            "commit": reference_commit(),
            "strategy_sha256": source_sha256(
                "motor/controller/fault_tolerance/strategy/strategy.py"
            ),
            "base_sha256": source_sha256("motor/controller/fault_tolerance/strategy/base.py"),
        },
        "levels": LEVELS,
        "fault_codes": FAULT_CODES,
        "role_scenarios": [
            {"role": role, "node_managers": count} for role, count in ROLE_SCENARIOS
        ],
        "hardware_types": HARDWARE_TYPES,
        "flag_sets": FLAG_SETS,
    }
    head = json.dumps(header, ensure_ascii=False, sort_keys=True)
    body = ",\n".join(
        json.dumps(case, ensure_ascii=False, sort_keys=True) for case in cases
    )
    return head[:-1] + ',\n"cases":[\n' + body + "\n]}\n"


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="verify the checked-in fixture")
    parser.add_argument("--print", dest="emit", action="store_true", help="print the fixture")
    args = parser.parse_args(argv)

    stubs = install_stubs()
    rendered = render(build_cases(stubs))

    if args.check:
        if not FIXTURE.is_file():
            print("[FAIL] missing fixture %s" % FIXTURE, file=sys.stderr)
            return 1
        if FIXTURE.read_text(encoding="utf-8") != rendered:
            print("[FAIL] fixture drifted: %s" % FIXTURE.relative_to(ROOT), file=sys.stderr)
            return 1
        print("[OK] p10 strategy matrix matches the Python reference")
        return 0

    if args.emit:
        print(rendered, end="")
        return 0

    FIXTURE.parent.mkdir(parents=True, exist_ok=True)
    FIXTURE.write_bytes(rendered.encode("utf-8"))
    print("[OK] wrote %s (%d cases)" % (FIXTURE.relative_to(ROOT), len(rendered.splitlines()) - 2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

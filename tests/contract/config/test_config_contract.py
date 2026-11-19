# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p3 config contract: Rust and Python reject the same invalid configs with the
same category, and both accept the valid base config.

The frozen corpus lives in ``fixtures/config-golden/p3_config_golden.json``
(generated from the Python reference by ``scripts/gen_config_golden.py``). This
test re-runs the Python load here, runs the Rust CLI, and compares the three
sources: Python, Rust, and the golden.
"""

import importlib.util
import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[3]
GOLDEN = ROOT / "fixtures" / "config-golden" / "p3_config_golden.json"
GEN_SCRIPT = ROOT / "scripts" / "gen_config_golden.py"


def _load_generator():
    spec = importlib.util.spec_from_file_location("_gen_config_golden", GEN_SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _classify(message: str) -> str:
    return _load_generator().classify_message(message)


def _golden():
    return json.loads(GOLDEN.read_text(encoding="utf-8"))


def _python_load(path: Path, component: str, role: str):
    from motor.config.controller import ControllerConfig
    from motor.config.coordinator import CoordinatorConfig
    from motor.config.endpoint import DeployConfig as EngineDeployConfig
    from motor.config.node_manager import NodeManagerConfig

    os.environ["ROLE"] = role
    if component == "controller":
        return ControllerConfig.from_json(str(path))
    if component == "coordinator":
        return CoordinatorConfig.from_json(str(path))
    if component == "node_manager":
        return NodeManagerConfig.from_json(str(path))
    return EngineDeployConfig.load(str(path), role=role)


@pytest.fixture(scope="session")
def rust_bin():
    subprocess.run(
        ["cargo", "build", "-q", "-p", "motor-config", "--bin", "motor-config-dump"],
        cwd=ROOT,
        check=True,
    )
    name = "motor-config-dump.exe" if os.name == "nt" else "motor-config-dump"
    path = ROOT / "target" / "debug" / name
    assert path.is_file(), f"missing built binary {path}"
    return path


def _rust_validate(binary: Path, path: Path, component: str):
    result = subprocess.run(
        [str(binary), "--validate", str(path), "--component", component],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=False,
    )
    category = None
    for line in result.stderr.splitlines():
        if line.startswith("error-category:"):
            category = line.split(":", 1)[1].strip()
            break
    return result.returncode, category, result.stderr


@pytest.mark.parametrize("case", _golden()["negative"], ids=lambda case: case["name"])
def test_rejection_categories_agree(case, rust_bin):
    component = case["component"]
    if component == "node_manager" and os.name != "posix":
        pytest.skip("NodeManagerConfig.from_json uses POSIX uid/gid checks; gate runs on Linux")
    path = ROOT / "out" / "contract-config-negative" / f"{case['name']}.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(case["config"], indent=2, ensure_ascii=False), encoding="utf-8")

    with pytest.raises(Exception) as excinfo:  # noqa: PT011 - message is what we assert
        _python_load(path, component, "prefill")
    python_category = _classify(str(excinfo.value))

    returncode, rust_category, stderr = _rust_validate(rust_bin, path, component)
    assert returncode != 0, f"Rust accepted {case['name']}: {stderr}"
    assert python_category == case["category"], (
        f"{case['name']}: python category {python_category} != golden {case['category']}: "
        f"{excinfo.value}"
    )
    assert rust_category == case["category"], (
        f"{case['name']}: rust category {rust_category} != golden {case['category']}: {stderr}"
    )


def test_valid_config_is_accepted_by_both(rust_bin):
    config = _load_generator().base_config()
    path = ROOT / "out" / "contract-config-negative" / "valid_base.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(config, indent=2, ensure_ascii=False), encoding="utf-8")

    _python_load(path, "coordinator", "prefill")
    returncode, category, stderr = _rust_validate(rust_bin, path, "coordinator")
    assert returncode == 0, f"Rust rejected the valid base config: {category} {stderr}"

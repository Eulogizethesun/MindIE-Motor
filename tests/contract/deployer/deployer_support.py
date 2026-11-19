# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Support helpers for the p19 deployer contract suite.

Shared by ``conftest.py`` and the test modules (a sibling module, following the
``controller_support.py`` pattern, so pytest never has to import two files
named ``conftest``).
"""

from __future__ import annotations

import hashlib
import os
import shutil
import sys
from pathlib import Path
from typing import Mapping

ROOT = Path(__file__).resolve().parents[3]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

PROVENANCE_PATH = ROOT / "out" / "runtime_provenance.json"

RUNTIME_ENV = "MOTOR_RUNTIME_DEPLOYER"
STRICT_ENV = "MOTOR_RUNTIME_STRICT"
BIN_ENV = "MOTOR_DEPLOYER_BIN"
DEPLOYER_BIN_NAME = "motor-deploy"
# Windows builds carry the .exe suffix; the Linux gate (the authoritative leg)
# uses the bare name.
DEPLOYER_BIN_FILE = DEPLOYER_BIN_NAME + (".exe" if os.name == "nt" else "")
LEGAL_RUNTIMES = ("python", "rust")
# Same search order as the A8 dispatcher (capabilities/runtime-dispatch.json).
BIN_DIRS = ("/usr/local/bin", "target/release", "target/debug")

REPO_ROOT = ROOT
REFERENCE_CLI = ROOT / "examples" / "deployer" / "config_tool" / "vllm_to_motor.py"
SCRIPT_TEMPLATES = ROOT / "examples" / "deployer" / "config_tool"
CONFIG_TOOL_FIXTURE = ROOT / "fixtures" / "deploy" / "config_tool.json"
DISPATCH_PATH = ROOT / "capabilities" / "runtime-dispatch.json"


def _env(environ: Mapping[str, str] | None) -> Mapping[str, str]:
    return os.environ if environ is None else environ


def selected_runtime(environ: Mapping[str, str] | None = None) -> str:
    """Return the requested deployer runtime, rejecting illegal values."""
    raw = _env(environ).get(RUNTIME_ENV, "python")
    runtime = str(raw).strip().lower() or "python"
    if runtime not in LEGAL_RUNTIMES:
        raise ValueError(
            "%s=%r is not a legal runtime; expected one of %s"
            % (RUNTIME_ENV, raw, ", ".join(LEGAL_RUNTIMES))
        )
    return runtime


def strict_enabled(environ: Mapping[str, str] | None = None) -> bool:
    raw = str(_env(environ).get(STRICT_ENV, "0")).strip()
    if raw not in ("0", "1"):
        raise ValueError("%s=%r must be 0 or 1" % (STRICT_ENV, raw))
    return raw == "1"


def resolve_binary(environ: Mapping[str, str] | None = None) -> Path | None:
    """Locate the built ``motor-deploy`` binary, if any."""
    env = _env(environ)
    override = env.get(BIN_ENV)
    if override:
        path = Path(override)
        return path if path.is_file() else None
    for directory in BIN_DIRS:
        base = Path(directory)
        candidate = (base if base.is_absolute() else REPO_ROOT / base) / DEPLOYER_BIN_FILE
        if candidate.is_file():
            return candidate
    found = shutil.which(DEPLOYER_BIN_NAME)
    return Path(found) if found else None


def deployer_row(environ: Mapping[str, str] | None = None) -> dict:
    """The A8-shaped provenance row for the deployer component."""
    runtime = selected_runtime(environ)
    strict = strict_enabled(environ)
    if runtime == "python":
        return {"actual": "python", "degraded": False, "binary_sha256": None}
    binary = resolve_binary(environ)
    if binary is None:
        if strict:
            raise RuntimeError(
                "%s=rust with %s=1 but no %s binary was found in %s or PATH"
                % (RUNTIME_ENV, STRICT_ENV, DEPLOYER_BIN_NAME, ", ".join(BIN_DIRS))
            )
        return {"actual": "python", "degraded": True, "binary_sha256": None}
    return {
        "actual": "rust",
        "degraded": False,
        "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
    }


def deployer_argv(
    workdir: Path,
    scenario: str,
    hardware: str,
    weight: str | None,
    image: str | None,
    binary: Path | None,
) -> list[str]:
    """Build the rust-vs-python deployer invocation for one case."""
    if binary is not None:
        argv = [
            str(binary),
            "--mode",
            "general_config",
            "--deploy-scenario",
            scenario,
            "--hardware-type",
            hardware,
            "--script-dir",
            str(workdir),
            "--out-dir",
            str(workdir / "output_config"),
        ]
    else:
        argv = [
            sys.executable,
            str(REFERENCE_CLI),
            "--deploy-scenario",
            scenario,
            "--hardware-type",
            hardware,
        ]
    if weight:
        argv += ["--weight-path", weight]
    if image:
        argv += ["--image-name", image]
    return argv

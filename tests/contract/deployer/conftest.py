# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""p19 Deployer contract fixtures.

The deployer entry does **not** go through the runtime dispatcher (PLAN A16).
Its runtime is selected by ``MOTOR_RUNTIME_DEPLOYER`` (default ``python``) and
the provenance row ``components["deployer"]`` is written by this conftest
through ``motor._runtime_switch.write_provenance()`` (PLAN §p19 细节).

Strict semantics mirror A8: ``MOTOR_RUNTIME_DEPLOYER=rust`` with
``MOTOR_RUNTIME_STRICT=1`` hard-fails when no ``motor-deploy`` binary can be
found; with ``STRICT=0`` the row degrades to ``actual="python"`` and the run
continues.
"""

from __future__ import annotations

import sys

import pytest

from deployer_support import (  # noqa: E402  (sibling module; same pattern as controller_support)
    PROVENANCE_PATH,
    REPO_ROOT,
    deployer_argv,
    deployer_row,
    resolve_binary,
    selected_runtime,
)

if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from motor import _runtime_switch  # noqa: E402  (path setup must run first)


@pytest.fixture(scope="session", autouse=True)
def deployer_provenance(runtime_provenance):
    """Add the deployer row on top of the A8 matrix and persist it (PLAN §p19).

    Depends on the shared ``runtime_provenance`` fixture so the dispatcher
    matrix is written first and the deployer row can never be clobbered by it.
    """
    payload = dict(runtime_provenance)
    components = dict(payload.get("components", {}))
    components["deployer"] = deployer_row()
    payload["components"] = components
    _runtime_switch.write_provenance(PROVENANCE_PATH, payload)
    return payload


@pytest.fixture(scope="session")
def deployer_mode() -> dict:
    """The selected deployer runtime and (for ``rust``) the entry binary."""
    runtime = selected_runtime()
    binary = resolve_binary() if runtime == "rust" else None
    row = deployer_row()
    return {"runtime": runtime, "actual": row["actual"], "binary": binary, "row": row}


@pytest.fixture(scope="session")
def deployer_cli(deployer_mode):
    """Build the deployer invocation for one case (Rust binary or Python reference)."""
    binary = deployer_mode["binary"]

    def build(workdir, scenario, hardware, weight, image):
        return deployer_argv(workdir, scenario, hardware, weight, image, binary)

    return build

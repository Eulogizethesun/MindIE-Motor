# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""p19 deployer provenance / runtime-selection contract.

The deployer entry bypasses the runtime dispatcher (PLAN A16): the provenance
row ``components["deployer"]`` is owned by this suite while
``capabilities/runtime-dispatch.json`` keeps exactly the three dispatcher
components.
"""

from __future__ import annotations

import json

import pytest

from deployer_support import (
    BIN_ENV,
    DISPATCH_PATH,
    PROVENANCE_PATH,
    RUNTIME_ENV,
    STRICT_ENV,
    deployer_row,
    resolve_binary,
    selected_runtime,
)

DISPATCHER_COMPONENTS = {"coordinator", "controller", "node-manager"}


def test_written_deployer_row_matches_the_selected_runtime():
    document = json.loads(PROVENANCE_PATH.read_text(encoding="utf-8"))
    row = document["components"]["deployer"]
    assert row == deployer_row()
    assert set(row) == {"actual", "degraded", "binary_sha256"}
    assert isinstance(row["degraded"], bool)
    if row["actual"] == "rust":
        assert row["degraded"] is False
        assert row["binary_sha256"] and len(row["binary_sha256"]) == 64
    else:
        assert row["binary_sha256"] is None


def test_dispatcher_matrix_stays_three_components():
    document = json.loads(DISPATCH_PATH.read_text(encoding="utf-8"))
    assert set(document["components"]) == DISPATCHER_COMPONENTS
    assert "deployer" not in document["components"]
    assert document["legal_runtime_values"] == ["python", "rust"]


def test_default_runtime_is_python():
    assert selected_runtime({}) == "python"
    assert deployer_row({}) == {"actual": "python", "degraded": False, "binary_sha256": None}


def test_illegal_runtime_value_is_rejected():
    with pytest.raises(ValueError):
        selected_runtime({RUNTIME_ENV: "jvm"})
    with pytest.raises(ValueError):
        deployer_row({RUNTIME_ENV: "rust", STRICT_ENV: "2"})


def test_rust_without_binary_fails_closed_under_strict():
    environ = {RUNTIME_ENV: "rust", STRICT_ENV: "1", BIN_ENV: "/nonexistent/motor-deploy"}
    assert resolve_binary(environ) is None
    with pytest.raises(RuntimeError):
        deployer_row(environ)


def test_rust_without_binary_degrades_when_not_strict():
    environ = {RUNTIME_ENV: "rust", STRICT_ENV: "0", BIN_ENV: "/nonexistent/motor-deploy"}
    assert deployer_row(environ) == {
        "actual": "python",
        "degraded": True,
        "binary_sha256": None,
    }

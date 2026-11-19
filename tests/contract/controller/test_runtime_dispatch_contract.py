# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p8 contract: A8 dispatcher entry and provenance component row."""

import json
import sys
from pathlib import Path

from controller_support import (
    DISPATCH,
    PROVENANCE,
    ROOT,
    run_dispatcher,
    rust_binary,
)

if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from motor import _runtime_switch  # noqa: E402


def test_dispatch_table_entry_is_frozen():
    data = json.loads(DISPATCH.read_text(encoding="utf-8"))
    assert data["components"]["controller"] == {
        "python_module": "motor.controller.main",
        "rust_bin": "motor-controller",
    }


def test_print_entry_defaults_to_python():
    result = run_dispatcher("--component", "controller", "--print-entry")
    assert result.returncode == 0, result.stderr
    assert "motor.controller.main" in result.stdout


def test_print_entry_selects_the_rust_binary():
    binary = rust_binary()
    result = run_dispatcher(
        "--component",
        "controller",
        "--print-entry",
        env_extra={
            "MOTOR_RUNTIME_CONTROLLER": "rust",
            "MOTOR_RUNTIME_STRICT": "1",
            "MOTOR_RUNTIME_BIN_DIR": str(binary.parent),
        },
    )
    assert result.returncode == 0, result.stderr
    assert Path(result.stdout.strip()).name.startswith("motor-controller")


def test_provenance_component_row_matches_the_requested_runtime():
    assert PROVENANCE.is_file(), "the session fixture must have written provenance"
    row = json.loads(PROVENANCE.read_text(encoding="utf-8"))["components"]["controller"]
    requested = _runtime_switch.requested_runtime("controller")
    assert row["actual"] == requested
    assert row["degraded"] is False
    if requested == "rust":
        assert isinstance(row["binary_sha256"], str)
        assert len(row["binary_sha256"]) == 64
    else:
        assert row["binary_sha256"] is None

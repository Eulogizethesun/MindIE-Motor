# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""A8 provenance schema contract (`out/runtime_provenance.json`)."""

from __future__ import annotations

import json

from motor import _runtime_switch

REQUIRED_ROLES = {"daemon", "obs", "mgmt", "infer"}
REQUIRED_FIELDS = {"actual", "degraded", "binary_sha256"}


def test_written_provenance_matches_the_live_matrix(tmp_path):
    target = tmp_path / "runtime_provenance.json"
    payload = _runtime_switch.matrix({})
    _runtime_switch.write_provenance(target, payload)
    assert json.loads(target.read_text(encoding="utf-8")) == payload
    text = target.read_text(encoding="utf-8")
    assert "\r\n" not in text and text.endswith("\n")
    assert [path.name for path in tmp_path.iterdir()] == ["runtime_provenance.json"]


def test_provenance_schema_is_a8():
    payload = _runtime_switch.matrix({})
    assert payload["schema"] == 1
    assert isinstance(payload["skips"], list)
    coordinator = payload["components"]["coordinator"]
    assert REQUIRED_ROLES <= set(coordinator["roles"])
    for name, row in payload["components"].items():
        expected_fields = REQUIRED_FIELDS | {"roles"} if name == "coordinator" else REQUIRED_FIELDS
        assert set(row) == expected_fields, name
        assert row["actual"] in ("python", "rust")
        assert isinstance(row["degraded"], bool)
        assert row["binary_sha256"] is None or len(row["binary_sha256"]) == 64
    for role, row in coordinator["roles"].items():
        assert set(row) == REQUIRED_FIELDS, role
        assert row["actual"] in ("python", "rust"), role


def test_read_provenance_roundtrip(tmp_path):
    target = tmp_path / "provenance.json"
    payload = {"schema": 1, "components": {}, "skips": []}
    _runtime_switch.write_provenance(target, payload)
    assert _runtime_switch.read_provenance(target) == payload

# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p4 contract leg: the frozen checksum corpus is reproduced by Python.

The Rust `etcd_checksum_parity` test reads the same fixture; this test proves
the fixture really matches `PersistentState.calculate_checksum` of the frozen
reference tree (the oracle), not a re-implementation.
"""

from __future__ import annotations

import json
import math
from pathlib import Path

from motor.common.etcd.persistent_state import PersistentState

FIXTURES = Path(__file__).resolve().parents[3] / "fixtures" / "p4"


def test_checksum_corpus_matches_python() -> None:
    payload = json.loads((FIXTURES / "etcd_checksum_cases.json").read_text(encoding="utf-8"))
    assert len(payload["cases"]) >= 200
    for case in payload["cases"]:
        state = PersistentState(
            data=case["data"],
            version=case["version"],
            timestamp=case["timestamp"],
            checksum="",
        )
        assert str(list(case["data"].items())) == case["expected_items_repr"], case["id"]
        assert str(case["timestamp"]) == case["expected_timestamp_repr"], case["id"]
        assert state.calculate_checksum() == case["expected_checksum"], case["id"]


def test_float_repr_corpus_matches_python() -> None:
    payload = json.loads((FIXTURES / "etcd_checksum_cases.json").read_text(encoding="utf-8"))
    for case in payload["float_cases"]:
        literal = case["literal"]
        value = {"nan": math.nan, "inf": math.inf, "-inf": -math.inf}.get(
            literal, float(literal)
        )
        assert repr(value) == case["python_repr"], literal

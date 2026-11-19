# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""p1 contract suite shared fixtures.

The session fixture resolves the A8 runtime matrix once.  In strict mode a
missing Rust binary raises here, which makes the whole run non-zero -- exactly
the behaviour the phase gate asserts.
"""

from __future__ import annotations

import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from motor import _runtime_switch  # noqa: E402  (path setup must run first)

PROVENANCE_PATH = ROOT / "out" / "runtime_provenance.json"


@pytest.fixture(scope="session", autouse=True)
def runtime_provenance():
    payload = _runtime_switch.matrix()
    _runtime_switch.write_provenance(PROVENANCE_PATH, payload)
    return payload

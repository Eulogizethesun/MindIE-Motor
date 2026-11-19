# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Environment-level switch guard.

The phase gate runs this subtree with
``MOTOR_RUNTIME_COORDINATOR_ROLE=bogus`` and requires a non-zero exit.  The
first test therefore fails when the ambient role is illegal; with a legal or
unset role it passes.
"""

from __future__ import annotations

import os

import pytest

from motor import _runtime_switch


def test_ambient_role_is_legal_when_set():
    raw = os.environ.get(_runtime_switch.ROLE_ENV)
    if raw is None or raw.strip() == "":
        return
    assert _runtime_switch.parse_role(raw) in _runtime_switch.LEGAL_ROLES


def test_parse_role_rejects_unknown_values():
    with pytest.raises(_runtime_switch.RuntimeSwitchError):
        _runtime_switch.parse_role("bogus")


def test_parse_role_accepts_the_four_roles_plus_python():
    for value in _runtime_switch.LEGAL_ROLES:
        assert _runtime_switch.parse_role(value) == value

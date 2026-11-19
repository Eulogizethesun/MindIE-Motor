# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p8 contract theme: master/standby readiness rules."""

import sys

from controller_support import ROOT, cargo_test

if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))


class TestStandbyContract:
    def test_rust_standby_readiness_rules(self):
        cargo_test("api_routes")

    def test_python_standby_role_values_are_frozen(self):
        from motor.common.standby.standby_manager import StandbyRole

        assert StandbyRole.MASTER.value == "master"
        assert StandbyRole.STANDBY.value == "standby"

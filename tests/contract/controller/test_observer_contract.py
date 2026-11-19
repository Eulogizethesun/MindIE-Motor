# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p8 contract theme: Observer fan-out (numeric event contract)."""

import sys

from controller_support import ROOT, cargo_test

if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))


class TestObserverContract:
    def test_rust_observer_contract_target(self):
        cargo_test("observer_contract")

    def test_python_observer_event_values_are_frozen(self):
        from motor.controller.core.observer import ObserverEvent

        assert ObserverEvent.INSTANCE_INITIAL.value == 0
        assert ObserverEvent.INSTANCE_READY.value == 1
        assert ObserverEvent.INSTANCE_SEPARATED.value == 2
        assert ObserverEvent.INSTANCE_REMOVED.value == 3
        assert ObserverEvent.INSTANCE_PAUSED.value == 4
        assert ObserverEvent.INSTANCE_RESUMED.value == 5

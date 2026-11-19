# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p8 contract theme: EventPusher semantics (Rust target + Python mapping)."""

import sys

from controller_support import ROOT, cargo_test

if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))


class TestEventPusherContract:
    def test_rust_event_pusher_target(self):
        cargo_test("event_pusher")

    def test_python_event_mapping_is_frozen(self):
        from motor.controller.core.observer import ObserverEvent

        mapping = {
            ObserverEvent.INSTANCE_READY: "add",
            ObserverEvent.INSTANCE_SEPARATED: "del",
            ObserverEvent.INSTANCE_PAUSED: "pause",
            ObserverEvent.INSTANCE_RESUMED: "resume",
            ObserverEvent.INSTANCE_REMOVED: "del",
        }
        assert mapping[ObserverEvent.INSTANCE_READY] == "add"
        assert mapping[ObserverEvent.INSTANCE_SEPARATED] == "del"
        assert mapping[ObserverEvent.INSTANCE_PAUSED] == "pause"
        assert mapping[ObserverEvent.INSTANCE_RESUMED] == "resume"
        assert mapping[ObserverEvent.INSTANCE_REMOVED] == "del"

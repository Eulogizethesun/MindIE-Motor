# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p8 contract theme: observability API (both runtimes)."""

from controller_support import request


class TestObservabilityContract:
    def test_inventory_and_alarm_drain(self, controller_process):
        _, port, observability_port = controller_process
        status, body = request(observability_port, "/observability/inventory")
        assert status == 200
        assert body["code"] == 200
        assert "inventories" in body["data"]

        record = {
            "category": 1,
            "cleared": 0,
            "alarm_id": "0xFC001002",
            "instance_id": "3",
            "native_me_dn": "pod-1",
        }
        assert request(port, "/observability/add_alarm", body=record) == (
            200,
            {"code": 200, "message": "Success", "data": {}},
        )
        status, body = request(observability_port, "/observability/alarms?source_id=")
        assert status == 200
        assert body["data"]["total"] == 1
        assert body["data"]["alarms"][0][0]["alarmId"] == "0xFC001002"
        status, body = request(observability_port, "/observability/alarms?source_id=")
        assert status == 200
        assert body["data"]["total"] == 0

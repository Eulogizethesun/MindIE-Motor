# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p8 contract theme: heartbeat route (both runtimes)."""

from controller_support import request


class TestHeartbeatContract:
    def test_malformed_body_keeps_the_python_envelope(self, controller_process):
        _, port, _ = controller_process
        assert request(port, "/controller/heartbeat", body={"job_name": 1}) == (
            200,
            {"error": "Invalid HeartbeatMsg format"},
        )

    def test_unknown_instance_requests_reregistration(self, controller_process):
        _, port, _ = controller_process
        status, body = request(
            port,
            "/controller/heartbeat",
            body={"job_name": "job-x", "ins_id": 999, "ip": "10.9.9.9", "status": {}},
        )
        assert status == 503
        assert body == {"detail": "Service Unavailable"}

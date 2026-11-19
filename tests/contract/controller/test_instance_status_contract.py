# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p8 contract theme: instance status / check_instance (both runtimes)."""

from controller_support import request


class TestInstanceStatusContract:
    def test_check_instance_accepts_integers_only(self, controller_process):
        _, port, _ = controller_process
        assert request(port, "/controller/check_instance", body={"instance_id": True}) == (
            200,
            {"error": "Invalid instance_id"},
        )

    def test_unknown_instance_does_not_exist(self, controller_process):
        _, port, _ = controller_process
        assert request(port, "/controller/check_instance", body={"instance_id": 999}) == (
            200,
            {"exists": False},
        )

    def test_unknown_route_is_404(self, controller_process):
        _, port, _ = controller_process
        assert request(port, "/controller/not_a_route", body={}) == (
            404,
            {"detail": "Not Found"},
        )

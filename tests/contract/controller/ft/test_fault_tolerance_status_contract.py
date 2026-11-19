# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""p9: `/controller/fault_tolerance/status` evidence surface."""

from __future__ import annotations

from controller_support import request


def test_status_is_disabled_without_fault_tolerance(ft_disabled_process):
    _, port, _ = ft_disabled_process
    status, body = request(port, "/controller/fault_tolerance/status")
    assert status == 200
    assert body["code"] == 200
    assert body["data"]["phase"] == "DISABLED"
    assert body["data"]["instances"] == []


def test_status_is_disabled_before_dp_scale_down_is_enabled(ft_enabled_process):
    _, port, _ = ft_enabled_process
    status, body = request(port, "/controller/fault_tolerance/status")
    assert status == 200
    assert body["data"]["phase"] == "DISABLED"


def test_status_ignores_instance_id_while_disabled(ft_disabled_process):
    _, port, _ = ft_disabled_process
    status, body = request(port, "/controller/fault_tolerance/status?instance_id=not-an-int")
    assert status == 200
    assert body["data"]["phase"] == "DISABLED"

# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""p9: `/controller/report_software_fault` evidence intake contract."""

from __future__ import annotations

from controller_support import request


def test_report_is_a_noop_while_fault_tolerance_is_disabled(ft_disabled_process):
    _, port, _ = ft_disabled_process
    status, body = request(
        port,
        "/controller/report_software_fault",
        body={"engine_id": 1, "engine_status": 1, "pod_ip": "10.0.0.1"},
    )
    assert status == 200
    assert body["code"] == 200
    assert "not enabled" in body["message"]


def test_report_requires_engine_fields(ft_enabled_process):
    _, port, _ = ft_enabled_process
    status, body = request(
        port,
        "/controller/report_software_fault",
        body={"pod_ip": "10.0.0.1"},
    )
    assert status == 400
    assert body["detail"]["data"] == {
        "accepted": False,
        "reason": "missing engine_id or engine_status",
    }


def test_report_requires_pod_ip(ft_enabled_process):
    _, port, _ = ft_enabled_process
    status, body = request(
        port,
        "/controller/report_software_fault",
        body={"engine_id": 1, "engine_status": 1},
    )
    assert status == 400
    assert body["detail"]["data"] == {"accepted": False, "reason": "missing pod_ip"}


def test_report_rejects_non_integer_engine_fields(ft_enabled_process):
    _, port, _ = ft_enabled_process
    status, body = request(
        port,
        "/controller/report_software_fault",
        body={"engine_id": "x", "engine_status": 1, "pod_ip": "10.0.0.1"},
    )
    assert status == 400
    assert body["detail"]["data"] == {
        "accepted": False,
        "reason": "invalid engine_id or engine_status",
    }


def test_report_rejects_non_integer_instance_id(ft_enabled_process):
    _, port, _ = ft_enabled_process
    status, body = request(
        port,
        "/controller/report_software_fault",
        body={
            "engine_id": 1,
            "engine_status": 1,
            "pod_ip": "10.0.0.1",
            "instance_id": "x",
        },
    )
    assert status == 400
    assert body["detail"]["data"] == {"accepted": False, "reason": "invalid instance_id"}

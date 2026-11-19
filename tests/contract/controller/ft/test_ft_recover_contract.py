# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""p9: `/controller/fault_tolerance/recover` gate contract.

Recovery is only reachable after a DP scale-down, so both runtimes must refuse
the call with 400 while the DP scale-down/scale-up switches are off. The precise
detail text differs between the two implementations and is not part of the
contract.
"""

from __future__ import annotations

from controller_support import request


def test_recover_is_refused_while_fault_tolerance_is_disabled(ft_disabled_process):
    _, port, _ = ft_disabled_process
    status, body = request(port, "/controller/fault_tolerance/recover", body={})
    assert status == 400
    assert "detail" in body


def test_recover_is_refused_without_dp_scale_down(ft_enabled_process):
    _, port, _ = ft_enabled_process
    status, body = request(port, "/controller/fault_tolerance/recover", body={})
    assert status == 400
    assert "detail" in body

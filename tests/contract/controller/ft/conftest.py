# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""p9 Controller fault-tolerance contract: fault-evidence HTTP surface.

Every theme runs against the real Controller process (Rust or Python selected
by `MOTOR_RUNTIME_CONTROLLER`) so the p9 rollback leg can assert the same
expectations in both runtimes.
"""

from __future__ import annotations

import pytest

from controller_support import start_controller, stop_controller


@pytest.fixture(scope="module")
def ft_disabled_process(tmp_path_factory):
    process, port, observability_port = start_controller(
        tmp_path_factory.mktemp("p9-contract-disabled")
    )
    yield process, port, observability_port
    stop_controller(process)


@pytest.fixture(scope="module")
def ft_enabled_process(tmp_path_factory):
    process, port, observability_port = start_controller(
        tmp_path_factory.mktemp("p9-contract-enabled"),
        fault_tolerance={
            "enable_fault_tolerance": True,
            "enable_dp_scale_down": False,
            "enable_dp_scale_up": False,
        },
    )
    yield process, port, observability_port
    stop_controller(process)

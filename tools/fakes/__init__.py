# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""No-NPU fake stack used by the p1 contract suite.

The fakes are protocol-level: they accept and return plain JSON documents, never
Python object reprs.  Expected values in contract tests therefore stay language
neutral (A12: no white-box object dumps in corpus).
"""

from tools.fakes.conductor import FakeConductor
from tools.fakes.controller import FakeController
from tools.fakes.engine import FakeEngine

__all__ = ["FakeConductor", "FakeController", "FakeEngine"]

#!/bin/bash
# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
#
# p20-b1 probe (PLAN §p20 / A34.3f): record whether the execution plane has the
# real HCCL/NPU capability the deferred item needs. Read-only; always exits 0 so
# the probe log is a capability statement, not a gate.
#
#   bash workflow/linux-gate.sh --exec scripts/p20_hccl_probe.sh > out/r98-p20-hccl-probe.log

set -u

echo "P20_HCCL_PROBE host=$(hostname 2>/dev/null || echo unknown)"
if git rev-parse --show-toplevel >/dev/null 2>&1; then
    echo "P20_HCCL_PROBE source_head=$(git rev-parse HEAD)"
fi
for tool in npu-smi hccn_tool hccl_test all_reduce_test; do
    if command -v "${tool}" >/dev/null 2>&1; then
        echo "P20_HCCL_BIN ${tool}=present"
    else
        echo "P20_HCCL_BIN ${tool}=absent"
    fi
done
for device in /dev/davinci0 /dev/davinci_manager; do
    if [ -e "${device}" ]; then
        echo "P20_HCCL_DEVICE ${device}=present"
    else
        echo "P20_HCCL_DEVICE ${device}=absent"
    fi
done
echo "P20_HCCL_PROBE_RC=0"
exit 0

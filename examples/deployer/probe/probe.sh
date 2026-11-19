#!/bin/bash
# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

# check probe type
if [ -z "$1" ]; then
    echo "Error: Missing probe type. Please provide one of 'startup', 'readiness', or 'liveness'."
    exit 1
fi

probe_type=$1

if [ -z "$2" ]; then
    role=$ROLE
else
    role=$2
fi

# Execute probe (p20: Rust binary is the default; MOTOR_RUNTIME_DEPLOYER=python
# keeps the reference implementation available for rollback).
if [ "${MOTOR_RUNTIME_DEPLOYER:-rust}" = "python" ]; then
    exec python3 -I "${MOTOR_DEPLOYER_PY_ROOT:-/opt/motor/examples/deployer}/probe/probe.py" "$role" "$probe_type"
fi
if command -v motor-probe >/dev/null 2>&1; then
    exec motor-probe "$role" "$probe_type"
fi
probe_bin="${MOTOR_RUNTIME_BIN_DIR:-/usr/local/bin}/motor-probe"
if [ -x "$probe_bin" ]; then
    exec "$probe_bin" "$role" "$probe_type"
fi
echo "probe.sh: motor-probe was not found" >&2
exit 1

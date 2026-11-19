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
# Shell entry so `workflow/linux-gate.sh --exec scripts/p20_python_matrix.sh ...`
# can run the Python-reference matrix leg inside the gate venv.
set -uo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1
PYTHON_BIN="${MOTOR_INTEROP_PYTHON:-}"
if [ -z "${PYTHON_BIN}" ]; then
    VENV="/srv/workspace/mindie-motor-gate/venv311"
    if [ -x "${VENV}/bin/python3" ]; then
        PYTHON_BIN="${VENV}/bin/python3"
    elif command -v python3 >/dev/null 2>&1; then
        PYTHON_BIN="python3"
    else
        PYTHON_BIN="python"
    fi
fi
exec "${PYTHON_BIN}" -I scripts/p20_python_matrix.py --python "${PYTHON_BIN}" "$@"

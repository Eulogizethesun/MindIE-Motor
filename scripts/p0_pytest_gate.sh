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
# p0 pytest baseline leg on linux-gate (PLAN.md §p0 G6 / B3).
#
#   bash workflow/linux-gate.sh --exec scripts/p0_pytest_gate.sh
#
# The gate venv is operator-provided (R3 env preset); it is prepended to PATH so
# `python3`/`pytest` resolve to the same interpreter. `MOTOR_TEST_NO_INSTALL=1`
# forbids installing anything. JUnit + meta are written under out/ and fetched
# back as gate artifacts; the meta `generated_at` is checked against the tested
# commit by check_pytest_baseline.py (A12.10 freshness).

set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

VENV="/srv/workspace/mindie-motor-gate/venv311"
if [[ -d "${VENV}/bin" ]]; then
    export PATH="${VENV}/bin:${PATH}"
fi
export MOTOR_TEST_NO_INSTALL=1
unset MOTOR_RUNTIME MOTOR_RUNTIME_STRICT MOTOR_RUNTIME_COORDINATOR || true

echo "P0_PYTEST python3=$(command -v python3) pytest=$(command -v pytest)"
echo "P0_PYTEST env:MOTOR_TEST_NO_INSTALL=${MOTOR_TEST_NO_INSTALL}"

status=0

bash tests/run_tests.sh tests/config tests/common \
    --junitxml out/pytest-p0-r21.xml --meta out/pytest-p0-r21.meta.json
pytest_rc=$?
echo "P0_PYTEST_RC=${pytest_rc}"
if [[ ${pytest_rc} -ne 0 && ${status} -eq 0 ]]; then
    status=${pytest_rc}
fi

python -I scripts/check_pytest_baseline.py \
    --junit out/pytest-p0-r21.xml --platform linux --meta out/pytest-p0-r21.meta.json
baseline_rc=$?
echo "P0_BASELINE_RC=${baseline_rc}"
if [[ ${baseline_rc} -ne 0 && ${status} -eq 0 ]]; then
    status=${baseline_rc}
fi

python -I tools/parity/check_skips.py --junit out/pytest-p0-r21.xml --platform linux
skips_rc=$?
echo "P0_SKIPS_RC=${skips_rc}"
if [[ ${skips_rc} -ne 0 && ${status} -eq 0 ]]; then
    status=${skips_rc}
fi

echo "P0_PYTEST_OVERALL_RC=${status}"
exit "${status}"

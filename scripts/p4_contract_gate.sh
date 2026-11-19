#!/bin/bash
# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FITNESS FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
#
# p4 batch B contract leg (PLAN.md §p4 细节, 21st revision).
#
# Runs on the linux-gate machine through:
#   bash workflow/linux-gate.sh --exec scripts/p4_contract_gate.sh
#
# The gate venv is operator-provided; when present it is prepended to PATH so
# `python3` / `pytest` resolve to the same interpreter (`MOTOR_TEST_NO_INSTALL`
# forbids installing anything). JUnit + meta are written under out/ and are
# fetched back as gate artifacts.

set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

VENV="/srv/workspace/mindie-motor-gate/venv311"
if [[ -d "${VENV}/bin" ]]; then
    export PATH="${VENV}/bin:${PATH}"
fi
export MOTOR_RUNTIME_STRICT=1
export MOTOR_TEST_NO_INSTALL=1

echo "P4_GATE python3=$(command -v python3) pytest=$(command -v pytest)"
echo "P4_GATE env:MOTOR_RUNTIME_STRICT=${MOTOR_RUNTIME_STRICT} env:MOTOR_TEST_NO_INSTALL=${MOTOR_TEST_NO_INSTALL}"

status=0

bash tests/run_tests.sh tests/contract/common/ \
    --junitxml out/p4-contract.xml --meta out/p4-contract.meta.json
contract_rc=$?
echo "P4_CONTRACT_RC=${contract_rc}"
if [[ ${contract_rc} -ne 0 ]]; then
    status=${contract_rc}
fi

python -I scripts/check_pytest_baseline.py \
    --junit out/p4-contract.xml --platform linux --meta out/p4-contract.meta.json
baseline_rc=$?
echo "P4_BASELINE_RC=${baseline_rc}"
if [[ ${baseline_rc} -ne 0 && ${status} -eq 0 ]]; then
    status=${baseline_rc}
fi

python -I tools/parity/check_skips.py --junit out/p4-contract.xml --platform linux
skips_rc=$?
echo "P4_SKIPS_RC=${skips_rc}"
if [[ ${skips_rc} -ne 0 && ${status} -eq 0 ]]; then
    status=${skips_rc}
fi

echo "P4_CONTRACT_OVERALL_RC=${status}"
exit "${status}"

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
#
# p6 single phase gate (migrated from out/r32-p6-gate.sh, p0 fix-up).
#
#   bash workflow/linux-gate.sh --exec scripts/p6_gate.sh
#   bash scripts/p6_gate.sh --selftest
#
# One evidence entry for the phase: crate tests (argv_golden / supervisor /
# services_registry / no_residual_engine), rust-mode NodeManager contract with
# provenance, python-mode rollback, wheel member + wheel gate, and the rust
# dispatcher selection.
set -u

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

classify_entry() {
    entry="$1"
    case "$entry" in
        *motor-node-manager)
            case "$entry" in
                *motor.node_manager.main*) return 1 ;;
                *) return 0 ;;
            esac
            ;;
        *) return 1 ;;
    esac
}

if [ "${1:-}" = "--selftest" ]; then
    rc=0
    classify_entry "target/release/motor-node-manager" || rc=1
    classify_entry "python3 -m motor.node_manager.main" && rc=1
    classify_entry "target/release/motor-controller" && rc=1
    if [ "$rc" -eq 0 ]; then
        echo "[OK] p6 gate selftest: dispatcher classifier accepted rust bin and rejected python/other"
    else
        echo "[FAIL] p6 gate selftest: dispatcher classifier misclassified an entry" >&2
    fi
    echo "P6_SELFTEST_RC=${rc}"
    exit "$rc"
fi

VENV="/srv/workspace/mindie-motor-gate/venv311"
if [ -d "${VENV}/bin" ]; then
    export PATH="${VENV}/bin:${PATH}"
fi

overall=0
step() {
    name="$1"; shift
    echo "=== P6_STEP ${name} ==="
    "$@"
    rc=$?
    echo "P6_STEP_RC ${name}=${rc}"
    [ "$rc" -eq 0 ] || overall=1
    return 0
}

step crate-tests cargo test -p motor-node-manager --locked
step contract-rust bash out/r31-p6-contract.sh
step rollback-python bash out/r31-p6-rollback.sh
step wheel bash out/r31-p6-wheel.sh

echo "=== P6_STEP dispatcher-rust ==="
entry="$(MOTOR_RUNTIME_BIN_DIR="$PWD/target/release" \
    MOTOR_RUNTIME_NODEMANAGER=rust MOTOR_RUNTIME_STRICT=1 \
    bash scripts/motor-run --component node-manager --print-entry)"
entry_rc=$?
echo "P6_DISPATCH_ENTRY=${entry}"
echo "P6_DISPATCH_ENTRY_RC=${entry_rc}"
dispatch_rc=1
if [ "$entry_rc" -eq 0 ] && classify_entry "$entry"; then
    dispatch_rc=0
fi
echo "P6_DISPATCH_RC=${dispatch_rc}"
[ "$dispatch_rc" -eq 0 ] || overall=1

echo "P6_GATE_OVERALL_RC=${overall}"
exit "$overall"

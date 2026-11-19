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
# Produce every p14 gate artifact from ONE linux-gate snapshot, so the A9
# identity (source_head/snapshot_sha/snapshot_tree) agrees across the gate,
# negative control, selftest, rollback and rust_ci logs.
#
#   bash workflow/linux-gate.sh --exec scripts/p14_evidence.sh
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1
mkdir -p out

identity_lines() {
    if git log -1 --format=%s | grep -q '^rb-gate-sync '; then
        printf 'linux-gate: source_head=%s\nlinux-gate: snapshot_tree=%s snapshot_sha=%s\n' \
            "$(git rev-parse HEAD^)" "$(git rev-parse HEAD^{tree})" "$(git rev-parse HEAD)"
    fi
}

overall=0
run() {
    local name="$1" log="$2"; shift 2
    {
        identity_lines
        echo "=== P14_EVIDENCE ${name} ==="
        "$@"
    } >"${log}" 2>&1
    local rc=$?
    echo "P14_EVIDENCE_RC ${name}=${rc}"
    [ "${rc}" -eq 0 ] || overall=1
}

# Rollback producer writes its own attempt logs (each carries identity).
export P14_EVIDENCE_SNAPSHOT=1
bash scripts/p14_rollback.sh --segment 1
[ "$?" -eq 0 ] || overall=1
bash scripts/p14_rollback.sh --segment 2
[ "$?" -eq 0 ] || overall=1
bash scripts/p14_rollback.sh --main
[ "$?" -eq 0 ] || overall=1

# Gate and its artifacts (negative/closing/feature/append logs carry identity).
run gate out/r55-p14-gate.evidence.log bash scripts/p14_gate.sh
run gate-selftest out/r55-p14-gate-selftest.evidence.log bash scripts/p14_gate.sh --selftest
run rust-ci out/r55-p14-rust-ci.evidence.log bash scripts/rust_ci.sh

echo "P14_EVIDENCE_OVERALL_RC=${overall}"
exit "${overall}"

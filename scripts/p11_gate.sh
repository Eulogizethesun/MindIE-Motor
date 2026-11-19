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
# p11 single phase gate: domain / conformance targets, purity, and the two
# common closing actions (PLAN §Phases p11).
#
#   bash workflow/linux-gate.sh --exec scripts/p11_gate.sh
#   bash scripts/p11_gate.sh --selftest
#
# Closing (a) writes out/p11-closing-a.attempt<N>.log via write_not_proven.sh;
# closing (c) writes out/p11-closing-c.attempt<N>.log via check_deps_dag.sh.
# Both are registered as `p11-not-proven-check` / `p11-resolution-audit`.
set -u

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

attempt_log() {
    local prefix="$1" n=1
    while [ -e "out/${prefix}.attempt${n}.log" ]; do
        n=$((n + 1))
    done
    printf 'out/%s.attempt%d.log\n' "${prefix}" "${n}"
}

identity_lines() {
    if git log -1 --format=%s | grep -q '^rb-gate-sync '; then
        printf 'linux-gate: source_head=%s\nlinux-gate: snapshot_tree=%s snapshot_sha=%s\n' \
            "$(git rev-parse HEAD^)" "$(git rev-parse HEAD^{tree})" "$(git rev-parse HEAD)"
    fi
}

direct_edges() {
    # A20 (ii): direct motor-* edges as a set, versions/paths stripped.
    cargo tree -p motor-coordinator-domain --locked --depth 1 --prefix none 2>/dev/null \
        | grep -E '^motor-' | grep -v '^motor-coordinator-domain ' \
        | sed -E 's/ v[0-9].*$//' | sort -u
}

purity_direct_check() {
    local expected="$1" actual_file="$2"
    printf '%s\n' ${expected} | sort -u >"${actual_file}.expected"
    diff -u "${actual_file}.expected" "${actual_file}" >"${actual_file}.diff" 2>&1
}

selftest() {
    local rc=0
    echo "=== P11_SELFTEST ==="
    local tmp got
    tmp="$(mktemp -d)"
    mkdir -p "${tmp}/out"
    : > "${tmp}/out/p11-closing-a.attempt1.log"
    : > "${tmp}/out/p11-closing-a.attempt2.log"
    got="$(cd "${tmp}" && attempt_log p11-closing-a)"
    if [ "${got}" = "out/p11-closing-a.attempt3.log" ]; then
        echo "P11_SELFTEST_ATTEMPT=ok"
    else
        echo "P11_SELFTEST_ATTEMPT=failed got=${got}"
        rc=1
    fi
    if (exit 1); then
        echo "P11_SELFTEST_RC_PROPAGATION=failed"
        rc=1
    else
        echo "P11_SELFTEST_RC_PROPAGATION=ok"
    fi
    # A20: an extra direct edge must make the set comparison fail.
    printf 'motor-config\nmotor-protocol\nmotor-types\nmotor-rt\n' >"${tmp}/actual"
    if purity_direct_check "motor-config motor-protocol motor-types" "${tmp}/actual"; then
        echo "P11_SELFTEST_DIRECT_EXTRA=failed"
        rc=1
    else
        echo "P11_SELFTEST_DIRECT_EXTRA=ok"
    fi
    rm -rf "${tmp}"
    echo "P11_SELFTEST_RC=${rc}"
    return "${rc}"
}

if [ "${1:-}" = "--selftest" ]; then
    selftest
    exit $?
fi

overall=0
run_step() {
    local name="$1"; shift
    echo "=== P11_STEP ${name} ==="
    "$@"
    local rc=$?
    echo "P11_STEP_RC ${name}=${rc}"
    [ "${rc}" -eq 0 ] || overall=1
    return 0
}

run_step domain-tests cargo test -p motor-coordinator-domain --locked
run_step conformance-tests cargo test -p motor-conformance --locked \
    --test refresh_validation --test workload_calc --test agent_hint_states --test request_id_golden

echo "=== P11_STEP purity-tree ==="
PURITY_TREE="$(attempt_log p11-purity-tree)"
identity_lines >"${PURITY_TREE}"
cargo tree -p motor-coordinator-domain --locked --prefix none >>"${PURITY_TREE}" 2>&1
purity_tree_rc=$?
[ "${purity_tree_rc}" -eq 0 ] || { echo "P11_PURITY_TREE_FAIL log=${PURITY_TREE}"; overall=1; }

echo "=== P11_STEP purity-direct ==="
PURITY_DIRECT="$(attempt_log p11-purity-direct)"
EDGES_TMP="$(mktemp)"
direct_edges >"${EDGES_TMP}"
direct_rc=$?
[ "${purity_tree_rc}" -eq 0 ] || direct_rc=2
purity_direct_check "motor-config motor-protocol motor-types" "${EDGES_TMP}"
direct_check_rc=$?
identity_lines >"${PURITY_DIRECT}"
cat "${EDGES_TMP}" >>"${PURITY_DIRECT}"
if [ "${direct_rc}" -ne 0 ] || [ "${direct_check_rc}" -ne 0 ]; then
    echo "P11_PURITY_DIRECT_FAIL log=${PURITY_DIRECT}"
    cat "${EDGES_TMP}.diff" >&2 || true
    overall=1
else
    echo "P11_PURITY_DIRECT=ok log=${PURITY_DIRECT}"
fi
rm -f "${EDGES_TMP}" "${EDGES_TMP}.expected" "${EDGES_TMP}.diff"

echo "=== P11_STEP purity-forbid ==="
PURITY_FORBID="$(attempt_log p11-purity-forbid)"
identity_lines >"${PURITY_FORBID}"
grep -E '^(tokio|reqwest|hyper|zmq|openssl|rusqlite|mindie-workload-shm)( |$)|^(motor-(deployer|coordinator|controller|node-manager|scheduler|router|metrics))( |$)' \
    "${PURITY_TREE}" >>"${PURITY_FORBID}" 2>&1
forbid_hits=$?
if [ "${forbid_hits}" -ne 1 ]; then
    echo "P11_PURITY_FORBID_FAIL log=${PURITY_FORBID}"
    cat "${PURITY_FORBID}" >&2
    overall=1
else
    echo "P11_PURITY_FORBID=ok log=${PURITY_FORBID}"
fi

echo "=== P11_STEP closing-a ==="
CLOSING_A="$(attempt_log p11-closing-a)"
identity_lines >"${CLOSING_A}"
bash scripts/write_not_proven.sh --phase p11 --check >>"${CLOSING_A}" 2>&1
closing_a_rc=$?
echo "P11_CLOSING_A=${CLOSING_A} rc=${closing_a_rc}"
[ "${closing_a_rc}" -eq 0 ] || { cat "${CLOSING_A}" >&2; overall=1; }

echo "=== P11_STEP closing-c ==="
CLOSING_C="$(attempt_log p11-closing-c)"
identity_lines >"${CLOSING_C}"
bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p11 >>"${CLOSING_C}" 2>&1
closing_c_rc=$?
echo "P11_CLOSING_C=${CLOSING_C} rc=${closing_c_rc}"
[ "${closing_c_rc}" -eq 0 ] || { cat "${CLOSING_C}" >&2; overall=1; }

echo "P11_GATE_OVERALL_RC=${overall}"
exit "${overall}"

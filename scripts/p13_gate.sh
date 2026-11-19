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
# p13 single phase gate (PLAN §p13 细节, 第 55/57 轮): the five named scheduler
# policy targets, the full `cargo test -p motor-scheduler`, the fixture manifest
# refresh markers, closing (a)/(c) and the single-segment rollback drill.
#
#   bash workflow/linux-gate.sh --exec scripts/p13_gate.sh
#   bash scripts/p13_gate.sh --selftest
#   bash scripts/p13_gate.sh --rollback
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

PYTHON_BIN="${PYTHON_BIN:-python3}"
P13_BASELINE="${P13_BASELINE:-da202f74}"
P13_TARGETS="policy_replay arbitration_replay affinity_scoring dynamic_bucket tokenizer_equivalence"
P13_REVERT_COMMITS="${P13_REVERT_COMMITS:-9e66bf99}"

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

list_count() {
    grep -Ec '^[^:]+: test$' "$1" 2>/dev/null || true
}

# --- text assertions shared by the gate and the hermetic selftest -----------
list_set_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    local seen expected
    seen="$(sed -nE 's/^P13_LIST ([A-Za-z0-9_]+)=[1-9][0-9]*$/\1/p' "${log}" | sort -u | tr '\n' ' ')"
    expected="$(printf '%s\n' ${P13_TARGETS} | sort -u | tr '\n' ' ')"
    [ "${seen}" = "${expected}" ]
}

manifest_mode_ok() {
    # §p13 细节 (2): `first` is only legal before out/gate-p13.json exists.
    local log="$1" gate_exists="$2"
    [ -r "${log}" ] || return 1
    local mode
    mode="$(sed -nE 's/^P13_MANIFEST_MODE=(first|refresh)$/\1/p' "${log}" | tail -1)"
    [ -n "${mode}" ] || return 1
    if [ "${gate_exists}" = "yes" ]; then
        [ "${mode}" = "refresh" ]
    else
        [ "${mode}" = "first" ] || [ "${mode}" = "refresh" ]
    fi
}

selftest_rc_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -q '^P13_SELFTEST_RC=0$' "${log}"
}

# A9 (63rd revision): `P13_REVERT_COMMITS` stays chronological (= commits[]
# order); the drill must revert in reverse order, so the log's REVERT_OK lines
# are the reverse of the commit set.
revert_order_for() {
    printf '%s\n' $1 | tac | tr '\n' ' ' | sed 's/ *$//'
}

revert_order_ok() {
    local commits="$1" log="$2"
    [ -r "${log}" ] || return 1
    local seen
    seen="$(sed -nE 's/^REVERT_OK sha=([0-9a-f]{7,40}) revert_rc=0$/\1/p' "${log}" | tr '\n' ' ' | sed 's/ *$//')"
    [ "${seen}" = "$(revert_order_for "${commits}")" ]
}

selftest() {
    local tmp rc=0
    tmp="$(mktemp -d)"
    local good="${tmp}/list-good.log" missing="${tmp}/list-missing.log"
    local extra="${tmp}/list-extra.log"
    {
        for target in ${P13_TARGETS}; do
            printf 'P13_LIST %s=7\nP13_STEP_RC %s=0\n' "${target}" "${target}"
        done
    } >"${good}"
    {
        for target in ${P13_TARGETS}; do
            [ "${target}" = "dynamic_bucket" ] && continue
            printf 'P13_LIST %s=7\nP13_STEP_RC %s=0\n' "${target}" "${target}"
        done
    } >"${missing}"
    cp "${good}" "${extra}"
    printf 'P13_LIST scheduler_server=4\n' >>"${extra}"

    if list_set_ok "${good}"; then
        echo "P13_SELFTEST_LIST_GOOD=ok"
    else
        echo "P13_SELFTEST_LIST_GOOD=failed"
        rc=1
    fi
    if list_set_ok "${missing}"; then
        echo "P13_SELFTEST_LIST_MISSING=failed missing target accepted"
        rc=1
    else
        echo "P13_SELFTEST_LIST_MISSING=ok"
    fi
    if list_set_ok "${extra}"; then
        echo "P13_SELFTEST_LIST_EXTRA=failed extra target accepted"
        rc=1
    else
        echo "P13_SELFTEST_LIST_EXTRA=ok"
    fi

    local first="${tmp}/mode-first.log" refresh="${tmp}/mode-refresh.log"
    printf 'P13_MANIFEST_MODE=first\n' >"${first}"
    printf 'P13_MANIFEST_MODE=refresh\n' >"${refresh}"
    if manifest_mode_ok "${refresh}" yes; then
        echo "P13_SELFTEST_MODE_REFRESH=ok"
    else
        echo "P13_SELFTEST_MODE_REFRESH=failed"
        rc=1
    fi
    if manifest_mode_ok "${first}" yes; then
        echo "P13_SELFTEST_MODE_FIRST=failed first mode accepted after the gate exists"
        rc=1
    else
        echo "P13_SELFTEST_MODE_FIRST=ok"
    fi

    local selftest_red="${tmp}/selftest-red.log"
    printf 'P13_SELFTEST_RC=1\n' >"${selftest_red}"
    if selftest_rc_ok "${selftest_red}"; then
        echo "P13_SELFTEST_RED=failed nonzero selftest accepted"
        rc=1
    else
        echo "P13_SELFTEST_RED=ok"
    fi

    # A9: chronological variable, reverse-order drill log.
    local order_rev="${tmp}/order-reverse.log" order_fwd="${tmp}/order-forward.log"
    printf 'REVERT_OK sha=6f7b9e78 revert_rc=0\nREVERT_OK sha=9e66bf99 revert_rc=0\n' >"${order_rev}"
    printf 'REVERT_OK sha=9e66bf99 revert_rc=0\nREVERT_OK sha=6f7b9e78 revert_rc=0\n' >"${order_fwd}"
    if revert_order_ok "9e66bf99 6f7b9e78" "${order_rev}"; then
        echo "P13_SELFTEST_ORDER_REVERSE=ok"
    else
        echo "P13_SELFTEST_ORDER_REVERSE=failed reverse-order drill rejected"
        rc=1
    fi
    if revert_order_ok "9e66bf99 6f7b9e78" "${order_fwd}"; then
        echo "P13_SELFTEST_ORDER_FORWARD=failed forward-order drill accepted"
        rc=1
    else
        echo "P13_SELFTEST_ORDER_FORWARD=ok"
    fi

    rm -rf "${tmp}"
    echo "P13_SELFTEST_RC=${rc}"
    return "${rc}"
}

rollback_drill() {
    local log tmp rc=0 sha
    log="$(attempt_log p13-rollback)"
    tmp="$(mktemp -d)"
    {
        identity_lines
        echo "=== P13 rollback drill (single segment) ==="
        echo "P13_ROLLBACK_LOG=${log}"
        if ! git worktree add --detach "${tmp}/tree" HEAD >/dev/null 2>&1; then
            echo "P13_ROLLBACK_WORKTREE=failed"
            rc=1
        else
            for sha in $(printf '%s\n' ${P13_REVERT_COMMITS} | tac); do
                if git -C "${tmp}/tree" revert --no-edit "${sha}" >/dev/null 2>&1; then
                    echo "REVERT_OK sha=${sha} revert_rc=0"
                else
                    echo "REVERT_FAILED sha=${sha} revert_rc=1"
                    rc=1
                fi
            done
            if [ "${rc}" -eq 0 ]; then
                if ( cd "${tmp}/tree" && cargo test -p motor-scheduler --locked >/dev/null 2>&1 ); then
                    echo "P13_ROLLBACK_TESTS_RC=0"
                else
                    echo "P13_ROLLBACK_TESTS_RC=1"
                    rc=1
                fi
            fi
            git worktree remove --force "${tmp}/tree" >/dev/null 2>&1 || true
        fi
        echo "P13_ROLLBACK_RC=${rc}"
        [ "${rc}" -eq 0 ] && echo "P13_ROLLBACK_MAIN=0" || echo "P13_ROLLBACK_MAIN=1"
    } >"${log}" 2>&1
    rm -rf "${tmp}"
    cat "${log}"
    [ "${rc}" -eq 0 ] && echo "P13_ROLLBACK_MAIN=0" || echo "P13_ROLLBACK_MAIN=1"
    return "${rc}"
}

if [ "${1:-}" = "--selftest" ]; then
    selftest
    exit $?
fi
if [ "${1:-}" = "--rollback" ]; then
    rollback_drill
    exit $?
fi

overall=0
run_step() {
    local name="$1"; shift
    echo "=== P13_STEP ${name} ==="
    "$@"
    local rc=$?
    echo "P13_STEP_RC ${name}=${rc}"
    [ "${rc}" -eq 0 ] || overall=1
    return 0
}

for target in ${P13_TARGETS}; do
    list_log="$(attempt_log "p13-${target}-list")"
    cargo test -p motor-scheduler --locked --test "${target}" -- --list >"${list_log}" 2>&1
    list_rc=$?
    count="$(list_count "${list_log}")"
    if [ "${list_rc}" -eq 0 ] && [ "${count:-0}" -ge 1 ]; then
        echo "P13_LIST ${target}=${count}"
    else
        echo "P13_LIST ${target}=0"
        overall=1
    fi
    run_step "${target}" cargo test -p motor-scheduler --locked --test "${target}"
done

echo "=== P13_STEP scheduler-tests ==="
cargo test -p motor-scheduler --locked
scheduler_rc=$?
echo "P13_STEP_RC scheduler-tests=${scheduler_rc}"
if [ "${scheduler_rc}" -eq 0 ]; then
    echo "P13_SCHEDULER_TESTS_RC=0"
else
    echo "P13_SCHEDULER_TESTS_RC=1"
    overall=1
fi

echo "=== P13_STEP fixtures ==="
MODE="first"
if [ -f out/gate-p13.json ]; then
    MODE="refresh"
fi
echo "P13_BASELINE=${P13_BASELINE}"
echo "P13_MANIFEST_MODE=${MODE}"
if git merge-base --is-ancestor "${P13_BASELINE}" HEAD; then
    echo "P13_MANIFEST_ANCESTOR=ok"
else
    echo "P13_MANIFEST_ANCESTOR=failed"
    overall=1
fi
APPEND_LOG="$(attempt_log p13-manifest-append-only)"
{
    identity_lines
    "${PYTHON_BIN}" -I scripts/check_manifest_append_only.py \
        --at "${P13_BASELINE}" --path fixtures/manifests/p13.json
} >"${APPEND_LOG}" 2>&1
append_rc=$?
echo "P13_STEP_RC manifest-append-only=${append_rc}"
[ "${append_rc}" -eq 0 ] || { cat "${APPEND_LOG}" >&2; overall=1; }
appended="$(grep -Eo 'appended [0-9]+' "${APPEND_LOG}" | head -1 | awk '{print $2}')"
echo "P13_MANIFEST_APPENDED=${appended:-0}"

echo "=== P13_STEP closing-a ==="
CLOSING_A="$(attempt_log p13-closing-a)"
{
    identity_lines
    bash scripts/write_not_proven.sh --phase p13 --check
} >"${CLOSING_A}" 2>&1
closing_a_rc=$?
echo "P13_STEP_RC closing-a=${closing_a_rc}"
[ "${closing_a_rc}" -eq 0 ] || { cat "${CLOSING_A}" >&2; overall=1; }

echo "=== P13_STEP closing-c ==="
CLOSING_C="$(attempt_log p13-closing-c)"
{
    identity_lines
    bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p13
} >"${CLOSING_C}" 2>&1
closing_c_rc=$?
echo "P13_STEP_RC closing-c=${closing_c_rc}"
[ "${closing_c_rc}" -eq 0 ] || { cat "${CLOSING_C}" >&2; overall=1; }

echo "=== P13_STEP rollback ==="
ROLLBACK_LOG="$(ls -1 out/p13-rollback.attempt*.log 2>/dev/null | sort -V | tail -1)"
rollback_rc=1
if [ -n "${ROLLBACK_LOG}" ] &&
    grep -q 'REVERT_OK' "${ROLLBACK_LOG}" &&
    grep -q 'revert_rc=0' "${ROLLBACK_LOG}" &&
    grep -q '^P13_ROLLBACK_MAIN=0$' "${ROLLBACK_LOG}"; then
    rollback_rc=0
fi
if [ "${rollback_rc}" -eq 0 ]; then
    echo "P13_ROLLBACK_MAIN=0"
    echo "P13_ROLLBACK_LOG=${ROLLBACK_LOG}@sha256:$(sha256sum "${ROLLBACK_LOG}" | awk '{print $1}')"
else
    echo "P13_ROLLBACK_MAIN=missing"
    overall=1
fi
echo "P13_STEP_RC rollback=${rollback_rc}"

echo "P13_GATE_OVERALL_RC=${overall}"
exit "${overall}"

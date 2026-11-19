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
# p16 single phase gate (PLAN §Phases p16 / §Acceptance·质量门, 67th revision).
#
# This wrapper is the phase's single registered gate entry. It owns:
#   - the two fixed named targets (`prometheus_text`, `labels`) with `--list`
#     counts and execution;
#   - `cargo test -p motor-metrics --locked`;
#   - the fixture record check;
#   - closing (a) `write_not_proven.sh --phase p16 --check`;
#   - closing (c) `check_deps_dag.sh --stage resolution-audit --current-phase p16`;
#   - the single-segment rollback drill through `scripts/p16_rollback.sh` with an
#     explicitly pinned sha list (never derived from deletion history).
#
#   bash workflow/linux-gate.sh --exec scripts/p16_gate.sh
#   bash scripts/p16_gate.sh --selftest
#
# The `--selftest` entry is executed by `scripts/acceptance_selftest.sh`
# (R38-7 extended `gate-wrapper` predicate).
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

PYTHON_BIN="${PYTHON_BIN:-python3}"
P16_TARGETS="prometheus_text labels"
# 67th revision (PLAN Q): the revert set is a literal, newest first. It covers
# every p16 delivery commit (including `e53865e6`, which removed the unregistered
# wrapper). The gate must never derive it from `git log --diff-filter=...`.
P16_PINNED_COMMITS="7d5f755c 6c8f7471 803184cd 9154e756 e53865e6 43e8f858"
P16_REVERT_COMMITS="${P16_REVERT_COMMITS:-${P16_PINNED_COMMITS}}"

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
    seen="$(sed -nE 's/^P16_LIST ([A-Za-z0-9_]+)=[1-9][0-9]*$/\1/p' "${log}" | sort -u | tr '\n' ' ')"
    expected="$(printf '%s\n' ${P16_TARGETS} | sort -u | tr '\n' ' ')"
    [ "${seen}" = "${expected}" ]
}

rollback_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -q 'REVERT_OK' "${log}" &&
        grep -q 'revert_rc=0' "${log}" &&
        grep -q '^P16_ROLLBACK_MEMBER=absent$' "${log}" &&
        grep -q '^P16_ROLLBACK_CHECK_RC=0$' "${log}" &&
        grep -q '^P16_ROLLBACK_UPSTREAM_TESTS_RC=0$' "${log}" &&
        grep -q '^P16_ROLLBACK_MAIN=0$' "${log}"
}

closing_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -Eq '^P16_CLOSING_A=out/p16-closing-a\.attempt[0-9]+\.log$' "${log}" &&
        grep -Eq '^P16_CLOSING_C=out/p16-closing-c\.attempt[0-9]+\.log$' "${log}" &&
        grep -q '^P16_GATE_OVERALL_RC=0$' "${log}"
}

pinned_ok() {
    local count
    count="$(printf '%s\n' ${P16_REVERT_COMMITS} | grep -Ec '^[0-9a-f]{7,40}$' || true)"
    [ "${count}" -eq 6 ]
}

selftest() {
    local tmp rc=0
    tmp="$(mktemp -d)"
    local good="${tmp}/list-good.log" missing="${tmp}/list-missing.log"
    local extra="${tmp}/list-extra.log"
    {
        for target in ${P16_TARGETS}; do
            printf 'P16_LIST %s=2\nP16_STEP_RC %s=0\n' "${target}" "${target}"
        done
    } >"${good}"
    {
        printf 'P16_LIST prometheus_text=2\n'
    } >"${missing}"
    cp "${good}" "${extra}"
    printf 'P16_LIST session_affinity=7\n' >>"${extra}"

    if list_set_ok "${good}"; then
        echo "P16_SELFTEST_LIST_GOOD=ok"
    else
        echo "P16_SELFTEST_LIST_GOOD=failed"
        rc=1
    fi
    if list_set_ok "${missing}"; then
        echo "P16_SELFTEST_LIST_MISSING=failed missing target accepted"
        rc=1
    else
        echo "P16_SELFTEST_LIST_MISSING=ok"
    fi
    if list_set_ok "${extra}"; then
        echo "P16_SELFTEST_LIST_EXTRA=failed extra target accepted"
        rc=1
    else
        echo "P16_SELFTEST_LIST_EXTRA=ok"
    fi

    local rollback_green="${tmp}/rollback-green.log"
    local rollback_red="${tmp}/rollback-red.log"
    printf 'REVERT_OK sha=deadbee revert_rc=0\nP16_ROLLBACK_MEMBER=absent\nP16_ROLLBACK_CHECK_RC=0\nP16_ROLLBACK_UPSTREAM_TESTS_RC=0\nP16_ROLLBACK_MAIN=0\n' \
        >"${rollback_green}"
    printf 'REVERT_FAILED sha=deadbee revert_rc=1\nP16_ROLLBACK_MEMBER=present\nP16_ROLLBACK_MAIN=1\n' \
        >"${rollback_red}"
    if rollback_ok "${rollback_green}"; then
        echo "P16_SELFTEST_ROLLBACK_GREEN=ok"
    else
        echo "P16_SELFTEST_ROLLBACK_GREEN=failed"
        rc=1
    fi
    if rollback_ok "${rollback_red}"; then
        echo "P16_SELFTEST_ROLLBACK_RED=failed red rollback accepted"
        rc=1
    else
        echo "P16_SELFTEST_ROLLBACK_RED=ok"
    fi

    local closing_green="${tmp}/closing-green.log"
    local closing_red="${tmp}/closing-red.log"
    printf 'P16_CLOSING_A=out/p16-closing-a.attempt1.log\nP16_CLOSING_C=out/p16-closing-c.attempt1.log\nP16_GATE_OVERALL_RC=0\n' \
        >"${closing_green}"
    printf 'P16_CLOSING_A=out/p16-closing-a.attempt1.log\nP16_GATE_OVERALL_RC=0\n' \
        >"${closing_red}"
    if closing_ok "${closing_green}"; then
        echo "P16_SELFTEST_CLOSING_GREEN=ok"
    else
        echo "P16_SELFTEST_CLOSING_GREEN=failed"
        rc=1
    fi
    if closing_ok "${closing_red}"; then
        echo "P16_SELFTEST_CLOSING_RED=failed missing closing-(c) accepted"
        rc=1
    else
        echo "P16_SELFTEST_CLOSING_RED=ok"
    fi

    if pinned_ok; then
        echo "P16_SELFTEST_PINNED=ok"
    else
        echo "P16_SELFTEST_PINNED=failed pinned revert list is not six explicit shas"
        rc=1
    fi
    if printf '%s\n' "${P16_REVERT_COMMITS}" | grep -q 'diff-filter'; then
        echo "P16_SELFTEST_PINNED_DERIVATION=failed history derivation leaked into the list"
        rc=1
    else
        echo "P16_SELFTEST_PINNED_DERIVATION=ok"
    fi

    rm -rf "${tmp}"
    echo "P16_SELFTEST_RC=${rc}"
    return "${rc}"
}

if [ "${1:-}" = "--selftest" ]; then
    selftest
    exit $?
fi

overall=0
run_step() {
    local name="$1"; shift
    echo "=== P16_STEP ${name} ==="
    "$@"
    local rc=$?
    echo "P16_STEP_RC ${name}=${rc}"
    [ "${rc}" -eq 0 ] || overall=1
    return 0
}

echo "P16_REVERT_COMMITS=${P16_REVERT_COMMITS}"

run_step fmt cargo fmt --all -- --check
run_step clippy cargo clippy -p motor-metrics --all-targets --locked -- -D warnings

for target in ${P16_TARGETS}; do
    list_log="$(attempt_log "p16-${target}-list")"
    cargo test -p motor-metrics --locked --test "${target}" -- --list >"${list_log}" 2>&1
    list_rc=$?
    count="$(list_count "${list_log}")"
    if [ "${list_rc}" -eq 0 ] && [ "${count:-0}" -ge 1 ]; then
        echo "P16_LIST ${target}=${count}"
    else
        echo "P16_LIST ${target}=0"
        overall=1
    fi
    run_step "${target}" cargo test -p motor-metrics --locked --test "${target}"
done

run_step metrics-tests cargo test -p motor-metrics --locked

echo "=== P16_STEP record-check ==="
RECORD_LOG="$(attempt_log p16-record-check)"
{
    identity_lines
    "${PYTHON_BIN}" -I tools/parity/record.py --check
} >"${RECORD_LOG}" 2>&1
record_rc=$?
echo "P16_RECORD_CHECK=${RECORD_LOG}"
echo "P16_STEP_RC record-check=${record_rc}"
[ "${record_rc}" -eq 0 ] || { cat "${RECORD_LOG}" >&2; overall=1; }

echo "=== P16_STEP closing-a ==="
CLOSING_A="$(attempt_log p16-closing-a)"
{
    identity_lines
    bash scripts/write_not_proven.sh --phase p16 --check
} >"${CLOSING_A}" 2>&1
closing_a_rc=$?
echo "P16_CLOSING_A=${CLOSING_A}"
echo "P16_STEP_RC closing-a=${closing_a_rc}"
[ "${closing_a_rc}" -eq 0 ] || { cat "${CLOSING_A}" >&2; overall=1; }

echo "=== P16_STEP closing-c ==="
CLOSING_C="$(attempt_log p16-closing-c)"
{
    identity_lines
    bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p16
} >"${CLOSING_C}" 2>&1
closing_c_rc=$?
echo "P16_CLOSING_C=${CLOSING_C}"
echo "P16_STEP_RC closing-c=${closing_c_rc}"
[ "${closing_c_rc}" -eq 0 ] || { cat "${CLOSING_C}" >&2; overall=1; }

echo "=== P16_STEP rollback ==="
ROLLBACK_STDOUT="$(mktemp)"
P16_REVERT_COMMITS="${P16_REVERT_COMMITS}" bash scripts/p16_rollback.sh \
    >"${ROLLBACK_STDOUT}" 2>&1
rollback_rc=$?
cat "${ROLLBACK_STDOUT}"
ROLLBACK_LOG="$(grep -m1 -o 'P16_ROLLBACK_LOG=out/[^ @]*' "${ROLLBACK_STDOUT}" | cut -d= -f2)"
if [ "${rollback_rc}" -eq 0 ] && [ -n "${ROLLBACK_LOG}" ] && rollback_ok "${ROLLBACK_LOG}"; then
    echo "P16_ROLLBACK_LOG=${ROLLBACK_LOG}@sha256:$(sha256sum "${ROLLBACK_LOG}" | awk '{print $1}')"
    echo "P16_STEP_RC rollback=0"
else
    echo "P16_ROLLBACK_MAIN=missing"
    echo "P16_STEP_RC rollback=1"
    overall=1
fi
rm -f "${ROLLBACK_STDOUT}"

echo "P16_GATE_OVERALL_RC=${overall}"
exit "${overall}"

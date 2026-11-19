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
# p15 single phase gate (PLAN §p15 细节): five named targets, the Python
# contract leg, feature registration, closing (a)/(c), the segmented rollback
# artifacts and `--selftest`.
#
#   bash workflow/linux-gate.sh --exec scripts/p15_gate.sh
#   bash scripts/p15_gate.sh --selftest
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

PYTHON_BIN="${MOTOR_INTEROP_PYTHON:-python3}"
VENV="/srv/workspace/mindie-motor-gate/venv311"
if [ -x "${VENV}/bin/python3" ]; then
    export PATH="${VENV}/bin:${PATH}"
    if [ -z "${MOTOR_INTEROP_PYTHON:-}" ]; then
        PYTHON_BIN="${VENV}/bin/python3"
    fi
fi

# Five fixed named targets, no more no less (PLAN §p15 细节).
TARGETS="router_selection coordination_mode metaserver_callbacks rescheduler_plans dispatch_replay"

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

target_package() {
    case "$1" in
        dispatch_replay) echo "motor-conformance" ;;
        *) echo "motor-router" ;;
    esac
}

target_set_ok() {
    local expected actual
    expected="$(printf '%s\n' ${TARGETS} | sort)"
    actual="$(printf '%s\n' "$@" | sort)"
    [ "${expected}" = "${actual}" ]
}

list_set_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    local seen expected
    seen="$(sed -nE 's/^P15_LIST ([A-Za-z0-9_]+)=[1-9][0-9]*$/\1/p' "${log}" | sort -u | tr '\n' ' ')"
    expected="$(printf '%s\n' ${TARGETS} | sort -u | tr '\n' ' ')"
    [ "${seen}" = "${expected}" ]
}

rollback_ok() {
    local seg1="$1" seg2="$2" main="$3"
    [ -n "${seg1}" ] && [ -n "${seg2}" ] && [ -n "${main}" ] || return 1
    [ -r "${seg1}" ] && [ -r "${seg2}" ] && [ -r "${main}" ] || return 1
    grep -q 'REVERT_OK' "${seg1}" && grep -q 'revert_rc=0' "${seg1}" || return 1
    grep -q 'REVERT_OK' "${seg2}" && grep -q 'revert_rc=0' "${seg2}" || return 1
    grep -q '^P15_ROLLBACK_MAIN=0$' "${main}" || return 1
    grep -q 'P15_ROLLBACK_CHECK_RC=0' "${main}" || return 1
    grep -q 'P15_ROLLBACK_TESTS_RC=0' "${main}" || return 1
    grep -q 'P15_ROLLBACK_P15_MODULES_ABSENT=ok' "${main}" || return 1
    grep -q 'P15_ROLLBACK_P15_TARGETS_ABSENT=ok' "${main}" || return 1
    grep -q 'P15_ROLLBACK_P15_LIB_MODS_ABSENT=ok' "${main}"
}

selftest() {
    local rc=0 tmp
    echo "=== P15_SELFTEST ==="
    tmp="$(mktemp -d)"

    if target_set_ok ${TARGETS}; then
        echo "P15_SELFTEST_TARGETS_GOOD=ok"
    else
        echo "P15_SELFTEST_TARGETS_GOOD=failed"
        rc=1
    fi
    if target_set_ok router_selection coordination_mode metaserver_callbacks rescheduler_plans; then
        echo "P15_SELFTEST_TARGETS=failed missing target accepted"
        rc=1
    else
        echo "P15_SELFTEST_TARGETS=ok"
    fi
    if target_set_ok ${TARGETS} extra_target; then
        echo "P15_SELFTEST_TARGETS_EXTRA=failed extra target accepted"
        rc=1
    else
        echo "P15_SELFTEST_TARGETS_EXTRA=ok"
    fi

    {
        echo "P15_LIST router_selection=12"
        echo "P15_LIST coordination_mode=12"
        echo "P15_LIST metaserver_callbacks=13"
        echo "P15_LIST rescheduler_plans=12"
        echo "P15_LIST dispatch_replay=6"
    } >"${tmp}/lists-good.log"
    {
        echo "P15_LIST router_selection=12"
        echo "P15_LIST coordination_mode=0"
        echo "P15_LIST metaserver_callbacks=13"
        echo "P15_LIST rescheduler_plans=12"
        echo "P15_LIST dispatch_replay=6"
    } >"${tmp}/lists-zero.log"
    {
        echo "P15_LIST router_selection=12"
        echo "P15_LIST coordination_mode=12"
        echo "P15_LIST metaserver_callbacks=13"
        echo "P15_LIST rescheduler_plans=12"
    } >"${tmp}/lists-missing.log"
    if list_set_ok "${tmp}/lists-good.log"; then
        echo "P15_SELFTEST_LISTS_GOOD=ok"
    else
        echo "P15_SELFTEST_LISTS_GOOD=failed"
        rc=1
    fi
    if list_set_ok "${tmp}/lists-zero.log" || list_set_ok "${tmp}/lists-missing.log"; then
        echo "P15_SELFTEST_LISTS=failed bad marker set accepted"
        rc=1
    else
        echo "P15_SELFTEST_LISTS=ok"
    fi

    printf 'REVERT_OK sha=x revert_rc=0\n' >"${tmp}/seg-good.log"
    printf 'REVERT_OK sha=x revert_rc=1\n' >"${tmp}/seg-bad.log"
    printf 'P15_ROLLBACK_MAIN=0\nP15_ROLLBACK_CHECK_RC=0\nP15_ROLLBACK_TESTS_RC=0\nP15_ROLLBACK_P15_MODULES_ABSENT=ok\nP15_ROLLBACK_P15_TARGETS_ABSENT=ok\nP15_ROLLBACK_P15_LIB_MODS_ABSENT=ok\n' \
        >"${tmp}/main-good.log"
    printf 'P15_ROLLBACK_MAIN=0\nP15_ROLLBACK_CHECK_RC=0\nP15_ROLLBACK_TESTS_RC=1\nP15_ROLLBACK_P15_MODULES_ABSENT=ok\nP15_ROLLBACK_P15_TARGETS_ABSENT=ok\nP15_ROLLBACK_P15_LIB_MODS_ABSENT=ok\n' \
        >"${tmp}/main-bad.log"
    printf 'P15_ROLLBACK_MAIN=0\nP15_ROLLBACK_CHECK_RC=0\nP15_ROLLBACK_TESTS_RC=0\nP15_ROLLBACK_P15_MODULES_ABSENT=ok\nP15_ROLLBACK_P15_LIB_MODS_ABSENT=ok\n' \
        >"${tmp}/main-no-targets.log"
    if rollback_ok "${tmp}/seg-good.log" "${tmp}/seg-good.log" "${tmp}/main-good.log"; then
        echo "P15_SELFTEST_ROLLBACK_GOOD=ok"
    else
        echo "P15_SELFTEST_ROLLBACK_GOOD=failed"
        rc=1
    fi
    if rollback_ok "${tmp}/seg-bad.log" "${tmp}/seg-good.log" "${tmp}/main-good.log" ||
        rollback_ok "${tmp}/seg-good.log" "${tmp}/seg-good.log" "${tmp}/main-bad.log" ||
        rollback_ok "${tmp}/seg-good.log" "${tmp}/seg-good.log" "${tmp}/main-no-targets.log"; then
        echo "P15_SELFTEST_ROLLBACK=failed failing predicate accepted"
        rc=1
    else
        echo "P15_SELFTEST_ROLLBACK=ok"
    fi

    rm -rf "${tmp}"
    echo "P15_SELFTEST_RC=${rc}"
    return "${rc}"
}

if [ "${1:-}" = "--selftest" ]; then
    selftest
    exit $?
fi

overall=0
run_step() {
    local name="$1"; shift
    echo "=== P15_STEP ${name} ==="
    "$@"
    local rc=$?
    echo "P15_STEP_RC ${name}=${rc}"
    [ "${rc}" -eq 0 ] || overall=1
    return 0
}

# The shared gate target cache can retain an rlib built from a reverted tree or
# from the pre-p15 `motor-types`. Rebuild the crates this phase touches so the
# named targets never link a stale dependency.
run_step clean-affected cargo clean -p motor-types -p motor-router -p motor-conformance
run_step fmt cargo fmt --all -- --check
run_step clippy cargo clippy -p motor-router --all-targets --locked -- -D warnings
run_step crate-tests cargo test -p motor-router --locked

# --- named targets: exact set, non-empty lists, execution --------------------
seen=""
for target in ${TARGETS}; do
    seen="${seen} ${target}"
    pkg="$(target_package "${target}")"
    list_log="out/p15-${target}-list.log"
    cargo test -p "${pkg}" --locked --test "${target}" -- --list >"${list_log}" 2>&1
    list_rc=$?
    count="$(list_count "${list_log}")"
    if [ "${list_rc}" -eq 0 ] && [ "${count:-0}" -ge 1 ]; then
        echo "P15_LIST ${target}=${count}"
    else
        echo "P15_LIST ${target}=0"
        overall=1
    fi
    echo "=== P15_STEP ${target} ==="
    cargo test -p "${pkg}" --locked --test "${target}" >"out/p15-${target}.log" 2>&1
    step_rc=$?
    echo "P15_STEP_RC ${target}=${step_rc}"
    [ "${step_rc}" -eq 0 ] || overall=1
done
if target_set_ok ${seen}; then
    echo "P15_TARGETS=${TARGETS}"
else
    echo "P15_TARGETS=failed"
    overall=1
fi

# --- Python contract leg (p15 ships no coordinator binary: A8 provenance is a
# --- supporting artifact only, never a rust-only gate). ---------------------
# PLAN §p15 细节 rules out a rust-only gate; requesting `rust` under strict
# mode would fail the whole run by A8 design (`decisions/p15-contract-runtime-scope.md`).
# 76th revision: the leg is the covered superset (tests/config tests/common +
# the p15 router directory) and must carry the junit/meta pair.
echo "=== P15_STEP contract-python ==="
CONTRACT_LOG="$(attempt_log p15-contract-python)"
{
    identity_lines
    MOTOR_RUNTIME_COORDINATOR=python bash tests/run_tests.sh \
        tests/config tests/common tests/contract/coordinator/router/ \
        --junitxml out/p15-contract-python.xml --meta out/p15-contract-python.meta.json
} >"${CONTRACT_LOG}" 2>&1
contract_rc=$?
echo "P15_STEP_RC contract-python=${contract_rc}"
[ "${contract_rc}" -eq 0 ] || { cat "${CONTRACT_LOG}" >&2; overall=1; }

# The junit must prove the superset: at least one testcase from tests.config and
# one from tests.common, so a subset run cannot impersonate the covered leg.
if "${PYTHON_BIN}" -I - out/p15-contract-python.xml >out/p15-contract-superset.log 2>&1 <<'PY'
import sys
import xml.etree.ElementTree as ET

tree = ET.parse(sys.argv[1])
classes = [case.get("classname", "") for case in tree.iter("testcase")]

def covered(prefix):
    return any(name == prefix or name.startswith(prefix + ".") for name in classes)

missing = [prefix for prefix in ("tests.config", "tests.common") if not covered(prefix)]
if missing:
    print("missing suites: %s" % missing)
    raise SystemExit(1)
print("collected testcases: %d" % len(classes))
PY
then
    echo "P15_CONTRACT_PY_SUPERSET=ok"
else
    echo "P15_CONTRACT_PY_SUPERSET=failed"
    cat out/p15-contract-superset.log >&2
    overall=1
fi

if "${PYTHON_BIN}" -I scripts/check_pytest_baseline.py \
    --junit out/p15-contract-python.xml --platform linux \
    --meta out/p15-contract-python.meta.json \
    --scope tests/contract/coordinator/router/ >out/p15-contract-baseline.log 2>&1; then
    echo "P15_CONTRACT_PY_BASELINE=ok"
else
    echo "P15_CONTRACT_PY_BASELINE=failed"
    cat out/p15-contract-baseline.log >&2
    overall=1
fi
if "${PYTHON_BIN}" -I tools/parity/check_skips.py \
    --junit out/p15-contract-python.xml --platform linux >out/p15-contract-skips.log 2>&1; then
    echo "P15_CONTRACT_PY_SKIPS=ok"
else
    echo "P15_CONTRACT_PY_SKIPS=failed"
    cat out/p15-contract-skips.log >&2
    overall=1
fi

# --- fixture shard: externally registered and append-only -------------------
# 76th revision: `fixtures/p15/dispatch_replay.json` lives outside the test and
# must be registered by `fixtures/manifests/p15.json` from the phase base.
echo "=== P15_STEP manifest-append-only ==="
P15_BASE_CONST="7bc30132994f1ed2d91338a8a22fb99ee0c6290d"
APPEND_LOG="$(attempt_log p15-manifest-append-only)"
{
    identity_lines
    "${PYTHON_BIN}" -I scripts/check_manifest_append_only.py \
        --at "${P15_BASE_CONST}" --path fixtures/manifests/p15.json
} >"${APPEND_LOG}" 2>&1
append_rc=$?
echo "P15_STEP_RC manifest-append-only=${append_rc}"
[ "${append_rc}" -eq 0 ] || { cat "${APPEND_LOG}" >&2; overall=1; }
appended="$(grep -Eo 'appended [0-9]+' "${APPEND_LOG}" | head -1 | awk '{print $2}')"
echo "P15_MANIFEST_APPENDED=${appended:-0}"
run_step fixtures-record "${PYTHON_BIN}" -I tools/parity/record.py --check

# --- feature registration / closing actions ---------------------------------
run_step features bash scripts/check_deps_dag.sh --stage features --current-phase p15

echo "=== P15_STEP not-proven-check ==="
NOT_PROVEN_LOG="$(attempt_log p15-not-proven)"
identity_lines >"${NOT_PROVEN_LOG}"
bash scripts/write_not_proven.sh --phase p15 --check >>"${NOT_PROVEN_LOG}" 2>&1
np_rc=$?
echo "P15_STEP_RC not-proven-check=${np_rc}"
[ "${np_rc}" -eq 0 ] || { cat "${NOT_PROVEN_LOG}" >&2; overall=1; }

echo "=== P15_STEP resolution-audit ==="
RESOLUTION_LOG="$(attempt_log p15-resolution-audit)"
identity_lines >"${RESOLUTION_LOG}"
bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p15 >>"${RESOLUTION_LOG}" 2>&1
ra_rc=$?
echo "P15_STEP_RC resolution-audit=${ra_rc}"
[ "${ra_rc}" -eq 0 ] || { cat "${RESOLUTION_LOG}" >&2; overall=1; }

# --- rollback artifacts (produced by scripts/p15_rollback.sh) ---------------
echo "=== P15_STEP rollback ==="
SEG1_LOG="$(ls -1 out/p15-rollback-seg1.attempt*.log 2>/dev/null | sort -V | tail -1)"
SEG2_LOG="$(ls -1 out/p15-rollback-seg2.attempt*.log 2>/dev/null | sort -V | tail -1)"
MAIN_LOG="$(ls -1 out/p15-rollback-main.attempt*.log 2>/dev/null | sort -V | tail -1)"
rollback_rc=1
if rollback_ok "${SEG1_LOG}" "${SEG2_LOG}" "${MAIN_LOG}"; then
    rollback_rc=0
fi
if [ "${rollback_rc}" -eq 0 ]; then
    echo "P15_ROLLBACK_SEG1=${SEG1_LOG}@sha256:$(sha256sum "${SEG1_LOG}" | awk '{print $1}')"
    echo "P15_ROLLBACK_SEG2=${SEG2_LOG}@sha256:$(sha256sum "${SEG2_LOG}" | awk '{print $1}')"
    # Surface the canonical revert lines so the acceptance artifact itself
    # carries `REVERT_OK`/`revert_rc=0` (the per-id rollback marker shape).
    grep -h 'REVERT_OK' "${SEG1_LOG}" "${SEG2_LOG}" "${MAIN_LOG}" || true
    grep -h '^P15_ROLLBACK_MAIN=0$' "${MAIN_LOG}"
else
    echo "P15_ROLLBACK_MAIN=missing"
    overall=1
fi
echo "P15_STEP_RC rollback=${rollback_rc}"

echo "P15_GATE_OVERALL_RC=${overall}"
exit "${overall}"

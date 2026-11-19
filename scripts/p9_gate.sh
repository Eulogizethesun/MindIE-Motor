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
# p9 single phase gate (PLAN §Phases p9). Run on the linux-gate snapshot:
#
#   bash workflow/linux-gate.sh --exec scripts/p9_gate.sh
#   bash workflow/linux-gate.sh --exec scripts/p9_gate.sh --selftest
#
# Steps: k8s crate tests (named targets + `--list`) -> controller build ->
# rust-mode contract three-piece + theme checker + fresh rust provenance ->
# python rollback contract three-piece + python provenance -> feature gate ->
# closing (a)/(c). The exit code is the sum of the step rcs; every step prints
# P9_* markers.
set -u

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

VENV="/srv/workspace/mindie-motor-gate/venv311"
if [ -d "${VENV}/bin" ]; then
    export PATH="${VENV}/bin:${PATH}"
fi
export MOTOR_TEST_NO_INSTALL=1
echo "P9_ENV MOTOR_RUNTIME_CONTROLLER=rust MOTOR_RUNTIME_STRICT=1 MOTOR_TEST_NO_INSTALL=1"

if [ -z "${PYTHON_BIN:-}" ]; then
    PYTHON_BIN="$(command -v python3 || command -v python)"
fi
if [ -z "${PYTHON_BIN}" ]; then
    echo "P9_GATE no python interpreter" >&2
    exit 2
fi

GATE_START_EPOCH="$(date +%s)"
export GATE_START_EPOCH
PROVENANCE="out/runtime_provenance.json"
TARGETS="configmap_golden watch_replay fault_manager watch_transport fault_runtime_wiring"
rc_total=0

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

step() {
    local name="$1"
    shift
    echo "=== P9_STEP ${name} ==="
    "$@"
    local rc=$?
    echo "P9_STEP_RC ${name}=${rc}"
    rc_total=$((rc_total + rc))
    return 0
}

# ---------------------------------------------------------------------------
# Self-test: theme counter and provenance freshness/actual/sha predicates.
# ---------------------------------------------------------------------------
selftest() {
    local rc=0
    echo "=== P9_SELFTEST ==="
    local tmp
    tmp="$(mktemp -d)"
    "$PYTHON_BIN" - "${tmp}/good.xml" "${tmp}/thin.xml" <<'PY'
import sys

def write(path, themes, repeat=4):
    cases = "".join(
        f'<testcase classname="tests.contract.controller.ft.test_{theme}_contract" name="t{index}"/>'
        for theme in themes
        for index in range(repeat)
    )
    open(path, "w", encoding="utf-8").write(
        f'<testsuites><testsuite name="pytest">{cases}</testsuite></testsuites>'
    )

write(sys.argv[1], ["fault_tolerance_status", "software_fault", "ft_recover"])
write(sys.argv[2], ["fault_tolerance_status"])
PY
    if "$PYTHON_BIN" -I scripts/p9_check_contract_themes.py "${tmp}/good.xml" >/dev/null; then
        echo "P9_SELFTEST_THEMES_PASS=ok"
    else
        echo "P9_SELFTEST_THEMES_PASS=failed"
        rc=1
    fi
    if "$PYTHON_BIN" -I scripts/p9_check_contract_themes.py "${tmp}/thin.xml" >/dev/null 2>&1; then
        echo "P9_SELFTEST_THEMES_REJECT=failed (single theme accepted)"
        rc=1
    else
        echo "P9_SELFTEST_THEMES_REJECT=ok"
    fi

    local now
    now="$(date +%s)"
    "$PYTHON_BIN" - "${tmp}/good.json" "${tmp}/nobin.json" "${tmp}/python.json" <<'PY'
import json
import sys

def write(path, actual, sha, degraded=False):
    json.dump(
        {"components": {"controller": {"actual": actual, "degraded": degraded, "binary_sha256": sha}}},
        open(path, "w", encoding="utf-8"),
    )

write(sys.argv[1], "rust", "a" * 64)
write(sys.argv[2], "rust", "")
write(sys.argv[3], "python", None)
PY
    if "$PYTHON_BIN" -I scripts/p9_check_provenance.py "${tmp}/good.json" "$((now - 1))" controller >/dev/null; then
        echo "P9_SELFTEST_PROVENANCE_PASS=ok"
    else
        echo "P9_SELFTEST_PROVENANCE_PASS=failed"
        rc=1
    fi
    if "$PYTHON_BIN" -I scripts/p9_check_provenance.py "${tmp}/good.json" "$((now + 60))" controller >/dev/null 2>&1; then
        echo "P9_SELFTEST_PROVENANCE_STALE_REJECT=failed (stale accepted)"
        rc=1
    else
        echo "P9_SELFTEST_PROVENANCE_STALE_REJECT=ok"
    fi
    if "$PYTHON_BIN" -I scripts/p9_check_provenance.py "${tmp}/nobin.json" "$((now - 1))" controller >/dev/null 2>&1; then
        echo "P9_SELFTEST_PROVENANCE_SHA_REJECT=failed (empty binary_sha256 accepted)"
        rc=1
    else
        echo "P9_SELFTEST_PROVENANCE_SHA_REJECT=ok"
    fi
    if "$PYTHON_BIN" -I scripts/p9_check_provenance.py "${tmp}/python.json" "$((now - 1))" controller --expect python >/dev/null; then
        echo "P9_SELFTEST_PROVENANCE_PYTHON=ok"
    else
        echo "P9_SELFTEST_PROVENANCE_PYTHON=failed"
        rc=1
    fi
    if "$PYTHON_BIN" -I scripts/p9_check_provenance.py "${tmp}/good.json" "$((now - 1))" controller --expect python >/dev/null 2>&1; then
        echo "P9_SELFTEST_PROVENANCE_ACTUAL_REJECT=failed (rust row accepted as python)"
        rc=1
    else
        echo "P9_SELFTEST_PROVENANCE_ACTUAL_REJECT=ok"
    fi
    rm -rf "${tmp}"
    if [ "${rc}" -eq 0 ]; then
        echo "[OK] p9_gate selftest: theme and provenance predicates behaved as specified"
    else
        echo "[FAIL] p9_gate selftest" >&2
    fi
    echo "P9_SELFTEST_RC=${rc}"
    return "${rc}"
}

if [ "${1:-}" = "--selftest" ]; then
    selftest
    exit $?
fi

k8s_tests() {
    cargo test -p motor-controller --features k8s --locked --lib \
        --test configmap_golden --test watch_replay --test fault_manager \
        --test watch_transport --test fault_runtime_wiring
}

test_lists() {
    local target
    for target in ${TARGETS}; do
        local listing
        listing="$(cargo test -p motor-controller --features k8s --locked --test "${target}" -- --list 2>&1)" || {
            echo "P9_LIST ${target}=failed" >&2
            return 1
        }
        local count
        count="$(printf '%s\n' "${listing}" | grep -c ': test$')"
        echo "P9_LIST ${target}=${count}"
        if [ "${count}" -lt 1 ]; then
            echo "P9_LIST ${target}: no tests" >&2
            return 1
        fi
    done
}

build_controller() {
    cargo build -p motor-controller --locked &&
        ls -l "${CARGO_TARGET_DIR:-$PWD/target}/debug/motor-controller"
}

contract_common() {
    local runtime="$1" prefix="$2"
    export MOTOR_RUNTIME_CONTROLLER="${runtime}"
    if [ "${runtime}" = "rust" ]; then
        export MOTOR_RUNTIME_STRICT=1
    else
        unset MOTOR_RUNTIME_STRICT
    fi
    export MOTOR_TEST_NO_INSTALL=1
    bash tests/run_tests.sh tests/config tests/common tests/contract/controller/ft/ \
        --junitxml "out/${prefix}.xml" --meta "out/${prefix}.meta.json" || return 1
    "$PYTHON_BIN" -I scripts/check_pytest_baseline.py --junit "out/${prefix}.xml" \
        --platform linux --meta "out/${prefix}.meta.json" \
        --scope tests/contract/controller/ft/ || return 1
    "$PYTHON_BIN" -I tools/parity/check_skips.py --junit "out/${prefix}.xml" \
        --platform linux || return 1
    "$PYTHON_BIN" -I scripts/p9_check_contract_themes.py "out/${prefix}.xml"
}

contract_rust() {
    contract_common rust p9-contract-rust
}

check_provenance_rust() {
    "$PYTHON_BIN" -I scripts/p9_check_provenance.py "${PROVENANCE}" "${GATE_START_EPOCH}" controller
}

contract_python() {
    contract_common python p9-contract-python
}

check_provenance_python() {
    "$PYTHON_BIN" -I scripts/p9_check_provenance.py "${PROVENANCE}" "${GATE_START_EPOCH}" controller --expect python
}

feature_gate() {
    bash scripts/check_deps_dag.sh --stage features --current-phase p9 || return 1
    local log
    log="$(mktemp)"
    bash scripts/check_feature_gating.sh | tee "${log}" || { rm -f "${log}"; return 1; }
    if ! grep -q "\[OK\] feature gate motor-controller/k8s" "${log}"; then
        echo "P9_FEATURE_K8S=not-run" >&2
        rm -f "${log}"
        return 1
    fi
    echo "P9_FEATURE_K8S=ok"
    rm -f "${log}"
}

step k8s-tests k8s_tests
step test-lists test_lists
step build-controller build_controller
step contract-rust contract_rust
step provenance-rust check_provenance_rust
step contract-python contract_python
step provenance-python check_provenance_python
step features feature_gate

# Common closing actions (a)/(c) with their own attempt logs (R38-7).
echo "=== P9_STEP closing-a ==="
CLOSING_A="$(attempt_log p9-closing-a)"
identity_lines >"${CLOSING_A}"
bash scripts/write_not_proven.sh --phase p9 --check >>"${CLOSING_A}" 2>&1
closing_a_rc=$?
echo "P9_CLOSING_A=${CLOSING_A} rc=${closing_a_rc}"
[ "${closing_a_rc}" -eq 0 ] || { cat "${CLOSING_A}" >&2; rc_total=$((rc_total + closing_a_rc)); }

echo "=== P9_STEP closing-c ==="
CLOSING_C="$(attempt_log p9-closing-c)"
identity_lines >"${CLOSING_C}"
bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p9 >>"${CLOSING_C}" 2>&1
closing_c_rc=$?
echo "P9_CLOSING_C=${CLOSING_C} rc=${closing_c_rc}"
[ "${closing_c_rc}" -eq 0 ] || { cat "${CLOSING_C}" >&2; rc_total=$((rc_total + closing_c_rc)); }

echo "P9_GATE_OVERALL_RC=${rc_total}"
[ "${rc_total}" -eq 0 ]

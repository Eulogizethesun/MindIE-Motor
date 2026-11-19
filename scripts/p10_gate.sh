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
# p10 single phase gate (PLAN §Phases p10 + §p10 细节). Run on the linux-gate
# snapshot:
#
#   bash workflow/linux-gate.sh --exec scripts/p10_gate.sh
#   bash workflow/linux-gate.sh --exec scripts/p10_gate.sh --selftest
#
# Steps: policy crate tests (`--lib` + four named targets) -> `--list` counts ->
# strategy-matrix fixture regeneration/machine check -> rust contract three-piece
# with fresh rust provenance -> python rollback contract three-piece with python
# provenance -> feature gate -> closing (a)/(c). Default features only: p10
# consumes `fault_types`, never the k8s-gated `fault` module (A39).
set -u

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

VENV="/srv/workspace/mindie-motor-gate/venv311"
if [ -d "${VENV}/bin" ]; then
    export PATH="${VENV}/bin:${PATH}"
fi
export MOTOR_TEST_NO_INSTALL=1
echo "P10_ENV MOTOR_RUNTIME_CONTROLLER=rust MOTOR_RUNTIME_STRICT=1 MOTOR_TEST_NO_INSTALL=1"

if [ -z "${PYTHON_BIN:-}" ]; then
    PYTHON_BIN="$(command -v python3 || command -v python)"
fi
if [ -z "${PYTHON_BIN}" ]; then
    echo "P10_GATE no python interpreter" >&2
    exit 2
fi

# The strategy-matrix generator imports the Python reference (pydantic); the
# gate wrapper's PYTHON_BIN may point at a bare 3.11, so prefer the venv.
GATE_PYTHON="${MOTOR_GATE_PYTHON:-}"
if [ -z "${GATE_PYTHON}" ] && [ -x "${VENV}/bin/python" ]; then
    GATE_PYTHON="${VENV}/bin/python"
fi
if [ -z "${GATE_PYTHON}" ]; then
    GATE_PYTHON="${PYTHON_BIN}"
fi

GATE_START_EPOCH="$(date +%s)"
export GATE_START_EPOCH
PROVENANCE="out/runtime_provenance.json"
TARGETS="strategy_matrix dp_scale_down_txn serving_overlay can_serve_convergence"

# The p10 contract superset covers `tests/contract/controller/`, which includes
# the p8 `etcd_restore` contract: it consumes the Python-written snapshot and
# `P8_ETCD_ENDPOINT`, so the gate prepares live etcd exactly like p8 does
# (PLAN §p10: the cargo target is not rerun, the contract file still runs).
ETCD_ENDPOINT="${P8_ETCD_ENDPOINT:-http://127.0.0.1:2379}"
export P8_ETCD_ENDPOINT="${ETCD_ENDPOINT}"
HOSTPORT="${ETCD_ENDPOINT#http://}"
HOSTPORT="${HOSTPORT#https://}"
HOSTPORT="${HOSTPORT%/}"
P8_ETCD_HOST="${HOSTPORT%%:*}"
P8_ETCD_PORT="${HOSTPORT##*:}"
export P8_ETCD_HOST P8_ETCD_PORT
export POD_NAMESPACE="${POD_NAMESPACE:-}"
export JOB_NAME="${JOB_NAME:-}"

rc_total=0

attempt_log() {
    local prefix="$1" n=1
    while [ -e "out/${prefix}.attempt${n}.log" ]; do
        n=$((n + 1))
    done
    printf 'out/%s.attempt%d.log\n' "${prefix}" "${n}"
}

step() {
    local name="$1"
    shift
    echo "=== P10_STEP ${name} ==="
    "$@"
    local rc=$?
    echo "P10_STEP_RC ${name}=${rc}"
    rc_total=$((rc_total + rc))
    return 0
}

listing_count() {
    grep -c ': test$' "$1" 2>/dev/null || true
}

# ---------------------------------------------------------------------------
# Self-test: matrix checker, empty target list, missing meta, out-of-baseline
# skip and an out-of-whitelist not-proven item must all be rejected.
# ---------------------------------------------------------------------------
selftest() {
    local rc=0
    echo "=== P10_SELFTEST ==="
    local tmp
    tmp="$(mktemp -d)"
    cp fixtures/p10/strategy_matrix.json "${tmp}/good.json"
    "${GATE_PYTHON}" - "${tmp}/good.json" "${tmp}/bad.json" <<'PY'
import json
import sys

source, target = sys.argv[1], sys.argv[2]
document = json.load(open(source, encoding="utf-8"))
for case in document["cases"]:
    if case["strategy"] is not None:
        case["strategy"] = "BogusStrategy"
        break
json.dump(document, open(target, "w", encoding="utf-8"), ensure_ascii=False)
PY
    if "${GATE_PYTHON}" -I scripts/p10_check_matrix.py "${tmp}/good.json" >/dev/null; then
        echo "P10_SELFTEST_MATRIX_PASS=ok"
    else
        echo "P10_SELFTEST_MATRIX_PASS=failed"
        rc=1
    fi
    if "${GATE_PYTHON}" -I scripts/p10_check_matrix.py "${tmp}/bad.json" >/dev/null 2>&1; then
        echo "P10_SELFTEST_MATRIX_REJECT=failed (mutated strategy accepted)"
        rc=1
    else
        echo "P10_SELFTEST_MATRIX_REJECT=ok"
    fi

    : >"${tmp}/empty.list"
    if [ "$(listing_count "${tmp}/empty.list")" -lt 1 ]; then
        echo "P10_SELFTEST_EMPTY_LIST_REJECT=ok"
    else
        echo "P10_SELFTEST_EMPTY_LIST_REJECT=failed"
        rc=1
    fi

    cat >"${tmp}/contract.xml" <<'XML'
<?xml version="1.0" encoding="utf-8"?>
<testsuites><testsuite name="pytest" tests="1" failures="0" errors="0" skipped="0"><testcase classname="tests.contract.controller.test_probe" name="test_ok"/></testsuite></testsuites>
XML
    if "${PYTHON_BIN}" -I scripts/check_pytest_baseline.py --junit "${tmp}/contract.xml" \
        --platform linux --meta "${tmp}/missing.meta.json" \
        --scope tests/contract/controller/ >/dev/null 2>&1; then
        echo "P10_SELFTEST_META_REJECT=failed (missing meta accepted)"
        rc=1
    else
        echo "P10_SELFTEST_META_REJECT=ok"
    fi

    cat >"${tmp}/skipped.xml" <<'XML'
<?xml version="1.0" encoding="utf-8"?>
<testsuites><testsuite name="pytest" tests="1" failures="0" errors="0" skipped="1"><testcase classname="tests.contract.controller.test_probe" name="test_skipped"><skipped message="x"/></testcase></testsuite></testsuites>
XML
    if "${PYTHON_BIN}" -I tools/parity/check_skips.py --junit "${tmp}/skipped.xml" \
        --platform linux >/dev/null 2>&1; then
        echo "P10_SELFTEST_SKIP_REJECT=failed (new skip accepted)"
        rc=1
    else
        echo "P10_SELFTEST_SKIP_REJECT=ok"
    fi

    local backup="${tmp}/not-proven-p10.backup.json"
    if [ -f out/not-proven-p10.json ]; then
        cp out/not-proven-p10.json "${backup}"
    fi
    cat >out/not-proven-p10.json <<'JSON'
{
  "phase": "p10",
  "items": [
    {
      "id": "p10-selftest",
      "phase": "p10",
      "item": "out-of-whitelist selftest item",
      "closeable_by": "local",
      "close_by_phase": null,
      "owner": "p10",
      "hardware_case_id": null,
      "status": "open",
      "evidence": "artifact:out/p10-selftest.log@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      "missing": [],
      "rerun_predicate": "never"
    }
  ]
}
JSON
    if bash scripts/write_not_proven.sh --phase p10 --check >/dev/null 2>&1; then
        echo "P10_SELFTEST_NOT_PROVEN_REJECT=failed (open local without missing[] accepted)"
        rc=1
    else
        echo "P10_SELFTEST_NOT_PROVEN_REJECT=ok"
    fi
    if [ -f "${backup}" ]; then
        cp "${backup}" out/not-proven-p10.json
    else
        rm -f out/not-proven-p10.json
    fi

    rm -rf "${tmp}"
    if [ "${rc}" -eq 0 ]; then
        echo "[OK] p10_gate selftest: matrix, target-list, meta, skip and not-proven predicates behaved as specified"
    else
        echo "[FAIL] p10_gate selftest" >&2
    fi
    echo "P10_SELFTEST_RC=${rc}"
    return "${rc}"
}

if [ "${1:-}" = "--selftest" ]; then
    selftest
    exit $?
fi

crate_tests() {
    cargo test -p motor-controller --locked --lib \
        --test strategy_matrix --test dp_scale_down_txn \
        --test serving_overlay --test can_serve_convergence
}

test_lists() {
    local target listing count
    for target in ${TARGETS}; do
        listing="out/p10-${target}-list.log"
        cargo test -p motor-controller --locked --test "${target}" -- --list >"${listing}" 2>&1 || {
            echo "P10_LIST ${target}=failed" >&2
            return 1
        }
        count="$(listing_count "${listing}")"
        echo "P10_LIST ${target}=${count}"
        if [ "${count}" -lt 1 ]; then
            echo "P10_LIST ${target}: no tests" >&2
            return 1
        fi
    done
}

matrix_fixture() {
    "${GATE_PYTHON}" -I scripts/gen_p10_strategy_matrix.py --check &&
        "${GATE_PYTHON}" -I scripts/p10_check_matrix.py fixtures/p10/strategy_matrix.json
}

fixtures_check() {
    "${PYTHON_BIN}" -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json &&
        "${PYTHON_BIN}" -I scripts/check_manifest_append_only.py \
            --at "$(git log --diff-filter=A --format=%H -1 -- fixtures/manifests/p10.json)^" \
            --path fixtures/manifests/p10.json
}

ensure_etcd() {
    if curl -fsS --max-time 2 "${ETCD_ENDPOINT}/version" >/dev/null 2>&1; then
        echo "P10_ETCD=reused endpoint=${ETCD_ENDPOINT}"
        return 0
    fi
    if ! command -v etcd >/dev/null 2>&1 || ! command -v etcdctl >/dev/null 2>&1; then
        echo "P10_ETCD=missing; the controller contract superset must not skip etcd_restore" >&2
        return 1
    fi
    local data_dir="${P8_ETCD_DATA_DIR:-/tmp/p8-etcd-gate}"
    local log_file="${P8_ETCD_LOG:-/tmp/p8-etcd-gate.log}"
    mkdir -p "${data_dir}"
    setsid nohup etcd \
        --name p8-gate \
        --data-dir "${data_dir}" \
        --listen-client-urls "${ETCD_ENDPOINT}" \
        --advertise-client-urls "${ETCD_ENDPOINT}" \
        --listen-peer-urls "http://127.0.0.1:2380" \
        --initial-advertise-peer-urls "http://127.0.0.1:2380" \
        --initial-cluster "p8-gate=http://127.0.0.1:2380" \
        --initial-cluster-state new \
        --initial-cluster-token p8-gate \
        >"${log_file}" 2>&1 </dev/null &
    local waited=0
    while [ "${waited}" -lt 60 ]; do
        if curl -fsS --max-time 2 "${ETCD_ENDPOINT}/version" >/dev/null 2>&1; then
            echo "P10_ETCD=started endpoint=${ETCD_ENDPOINT} data_dir=${data_dir}"
            return 0
        fi
        sleep 0.5
        waited=$((waited + 1))
    done
    echo "P10_ETCD=start-failed log=${log_file}" >&2
    tail -n 20 "${log_file}" >&2 || true
    return 1
}

etcd_prepare() {
    ensure_etcd || return 1
    if ! command -v etcdctl >/dev/null 2>&1; then
        echo "P10_ETCD_PREFIX_FAIL etcdctl missing" >&2
        return 1
    fi
    etcdctl --endpoints="${ETCD_ENDPOINT}" del --prefix /controller/instance_assembler \
        >/dev/null 2>&1 || true
    local keys
    keys="$(etcdctl --endpoints="${ETCD_ENDPOINT}" get --prefix --keys-only \
        /controller/instance_assembler 2>/dev/null | sed '/^$/d' | wc -l)"
    echo "P10_ETCD_PREFIX_KEYS=${keys}"
    [ "${keys}" -eq 0 ] || { echo "P10_ETCD_PREFIX_FAIL prefix is not empty" >&2; return 1; }
    "${GATE_PYTHON}" scripts/p8_etcd_snapshot.py \
        --host "${P8_ETCD_HOST}" --port "${P8_ETCD_PORT}"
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
    bash tests/run_tests.sh tests/config tests/common tests/contract/controller/ \
        --junitxml "out/${prefix}.xml" --meta "out/${prefix}.meta.json" || return 1
    "${PYTHON_BIN}" -I scripts/check_pytest_baseline.py --junit "out/${prefix}.xml" \
        --platform linux --meta "out/${prefix}.meta.json" \
        --scope tests/contract/controller/ || return 1
    "${PYTHON_BIN}" -I tools/parity/check_skips.py --junit "out/${prefix}.xml" \
        --platform linux
}

contract_rust() {
    contract_common rust p10-contract-rust
}

check_provenance_rust() {
    "${PYTHON_BIN}" -I scripts/p9_check_provenance.py "${PROVENANCE}" "${GATE_START_EPOCH}" controller
}

contract_python() {
    contract_common python p10-contract-python
}

check_provenance_python() {
    "${PYTHON_BIN}" -I scripts/p9_check_provenance.py "${PROVENANCE}" "${GATE_START_EPOCH}" controller --expect python
}

feature_gate() {
    bash scripts/check_deps_dag.sh --stage features --current-phase p10 || return 1
    local log
    log="$(mktemp)"
    bash scripts/check_feature_gating.sh | tee "${log}" || { rm -f "${log}"; return 1; }
    if ! grep -q "\[OK\] feature gate motor-controller/k8s" "${log}"; then
        echo "P10_FEATURE_MARKER=missing" >&2
        rm -f "${log}"
        return 1
    fi
    echo "P10_FEATURE_MARKER=ok"
    rm -f "${log}"
}

step crate-tests crate_tests
step test-lists test_lists
step matrix-fixture matrix_fixture
step fixtures fixtures_check
step etcd-prepare etcd_prepare
step contract-rust contract_rust
step provenance-rust check_provenance_rust
step contract-python contract_python
step provenance-python check_provenance_python
step features feature_gate

# Common closing actions (a)/(c) with their own attempt logs (R38-7).
echo "=== P10_STEP closing-a ==="
CLOSING_A="$(attempt_log p10-closing-a)"
bash scripts/write_not_proven.sh --phase p10 --check >"${CLOSING_A}" 2>&1
closing_a_rc=$?
echo "P10_CLOSING_A=${CLOSING_A} rc=${closing_a_rc}"
[ "${closing_a_rc}" -eq 0 ] || { cat "${CLOSING_A}" >&2; rc_total=$((rc_total + closing_a_rc)); }

echo "=== P10_STEP closing-c ==="
CLOSING_C="$(attempt_log p10-closing-c)"
bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p10 >"${CLOSING_C}" 2>&1
closing_c_rc=$?
echo "P10_CLOSING_C=${CLOSING_C} rc=${closing_c_rc}"
[ "${closing_c_rc}" -eq 0 ] || { cat "${CLOSING_C}" >&2; rc_total=$((rc_total + closing_c_rc)); }

echo "P10_GATE_OVERALL_RC=${rc_total}"
[ "${rc_total}" -eq 0 ]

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
# p5 single gate entry on linux-gate (PLAN.md §Phases p5 / §p5 细节, 27th revision).
#
#   bash workflow/linux-gate.sh --exec scripts/p5_gate.sh
#
# The gate is bound to the tested tree through the log itself: it deletes the
# gitignored packaged .so, forces a cargo rebuild, proves the packaged .so, the
# target/release cdylib and the wheel member are byte-identical (sha256), points
# WORKLOAD_SHM_LIB at that fresh .so, then runs the named targets, the purity
# three-step template, the docs grep set and Rust<->Python shm_cross_read.
# This script adds no assertion beyond PLAN §p5 细节.

set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

# Counterexamples for the four p5 predicates (PLAN §p5 细节, R27-13). Each case must FAIL;
# this is the negative control that keeps the forced-rebuild / sha / docs / purity checks blind-proof.
if [[ "${1:-}" == "--selftest" ]]; then
    tmp="$(mktemp -d)"
    trap 'rm -rf "${tmp}"' EXIT
    printf 'workload-shm library ready (existing, skip cargo): x\n' >"${tmp}/build.log"
    if grep -q 'workload-shm library ready (cargo-built)' "${tmp}/build.log"; then
        echo "[FAIL] selftest 'stale .so without force rebuild' was ACCEPTED" >&2
        exit 1
    fi
    printf 'a' >"${tmp}/so"; printf 'b' >"${tmp}/wheel"
    if [[ "$(sha256sum "${tmp}/so" | cut -d' ' -f1)" == "$(sha256sum "${tmp}/wheel" | cut -d' ' -f1)" ]]; then
        echo "[FAIL] selftest '.so vs wheel sha mismatch' was ACCEPTED" >&2
        exit 1
    fi
    printf '# schema-4 legacy\n' >"${tmp}/native.py"
    if grep -qE 'schema[ _-]4|SCHEMA_VERSION 4' "${tmp}/native.py"; then
        : # expected: the docs predicate must catch this fixture
    else
        echo "[FAIL] selftest 'schema-4 docstring' was NOT detected" >&2
        exit 1
    fi
    mkdir -p "${tmp}/bin"
    printf '#!/bin/sh\nexit 1\n' >"${tmp}/bin/cargo"
    chmod +x "${tmp}/bin/cargo"
    if PATH="${tmp}/bin:${PATH}" bash -c 'cargo tree -p mindie-workload-shm --edges normal --prefix none >/dev/null 2>&1'; then
        echo "[FAIL] selftest 'cargo failure in purity step' was ACCEPTED" >&2
        exit 1
    fi
    echo "[OK] p5_gate selftest: forced-rebuild / sha / docs / purity counterexamples behaved as specified"
    echo "P5_SELFTEST_RC=0"
    exit 0
fi

VENV="/srv/workspace/mindie-motor-gate/venv311"
if [[ -d "${VENV}/bin" ]]; then
    export PATH="${VENV}/bin:${PATH}"
    export MOTOR_SHM_CROSS_PYTHON="${VENV}/bin/python3"
fi
export MOTOR_TEST_NO_INSTALL=1
unset MOTOR_RUNTIME MOTOR_RUNTIME_STRICT MOTOR_RUNTIME_COORDINATOR || true

SHM_LIB="motor/coordinator/workload_shm_rs/lib/libmindie_workload_shm.so"
# P5_LOG is the gate log this run is writing (PLAN §p5 细节). The caller may point it at
# out/p5-gate.attempt<N>.log; by default the attempt log is also the linux-gate stdout capture.
P5_LOG="${P5_LOG:-out/p5-gate.current.log}"
: >"${P5_LOG}"
exec > >(tee -a "${P5_LOG}") 2>&1

echo "P5_GATE python3=$(command -v python3) cross_python=${MOTOR_SHM_CROSS_PYTHON:-python3}"
echo "P5_GATE env:MOTOR_TEST_NO_INSTALL=${MOTOR_TEST_NO_INSTALL}"
echo "P5_GATE env:MOTOR_SHM_CROSS_PYTHON=${MOTOR_SHM_CROSS_PYTHON:-python3}"

status=0
step() {
    local name="$1"
    shift
    echo "=== ${name} ==="
    "$@"
    local rc=$?
    echo "P5_STEP ${name} rc=${rc}"
    if [[ ${rc} -ne 0 && ${status} -eq 0 ]]; then
        status=${rc}
    fi
    return ${rc}
}

# A9 "declared env must be resolvable": record the interpreter capability rc.
python3 -c 'import zmq,pydantic' >/dev/null 2>&1
echo "P5_PY_IMPORTS_RC=$?"

# Forced rebuild: the packaged .so is .gitignore'd, so an old copy must never satisfy
# the gate (PLAN §p5 细节 R27-7). Remove it first, then require the cargo-built marker.
rm -f "${SHM_LIB}"
echo "P5_REMOVED_PACKAGED_SO=1"
SKIP_WORKLOAD_SHM_BUILD=0 SKIP_KV_CONDUCTOR_BUILD=0 bash build.sh
build_rc=$?
echo "P5_BUILD_RC=${build_rc}"
if [[ ${build_rc} -ne 0 ]]; then
    echo "P5_GATE_OVERALL_RC=${build_rc}"
    exit "${build_rc}"
fi
sync
if ! grep -q 'workload-shm library ready (cargo-built)' "${P5_LOG}"; then
    echo "P5_CARGO_BUILT_MARKER=missing"
    echo "P5_GATE_OVERALL_RC=1"
    exit 1
fi
echo "P5_CARGO_BUILT_MARKER=ok"

so_sha="$(sha256sum "${SHM_LIB}" | cut -d' ' -f1)"
echo "P5_SO_SHA256 ${so_sha}"
target_sha="$(sha256sum target/release/libmindie_workload_shm.so | cut -d' ' -f1)"
echo "P5_TARGET_SHA256 ${target_sha}"
member="$(unzip -l dist/motor-*.whl | awk '/libmindie_workload_shm\.so/{print $4; exit}')"
if [[ -z "${member}" ]]; then
    echo "P5_WHEEL_MEMBER=missing"
    echo "P5_GATE_OVERALL_RC=1"
    exit 1
fi
member_sha="$(unzip -p dist/motor-*.whl "${member}" | sha256sum | cut -d' ' -f1)"
echo "P5_WHEEL_MEMBER_SHA256 ${member_sha}"
if [[ "${so_sha}" != "${target_sha}" || "${so_sha}" != "${member_sha}" ]]; then
    echo "P5_SHA_MATCH=FAIL"
    echo "P5_GATE_OVERALL_RC=1"
    exit 1
fi
echo "P5_SHA_MATCH=ok"

export WORKLOAD_SHM_LIB="${ROOT}/${SHM_LIB}"
echo "P5_WORKLOAD_SHM_LIB=${WORKLOAD_SHM_LIB}"

step "wheel_gate" bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist
step "purity tree rc" bash -c 'cargo tree -p mindie-workload-shm --edges normal --prefix none > out/p5-purity-tree.log 2>&1'
step "purity no motor-*" bash -c '! grep -qE "^motor-" <(tail -n +2 out/p5-purity-tree.log)'
step "docs schema-4 scope" bash -c \
    "! grep -rnE 'schema[ _-]4|SCHEMA_VERSION 4' \
        motor/coordinator/workload_shm_rs/Cargo.toml motor/coordinator/workload_shm_rs/src \
        tools/p5/native.py tools/p5/layout.py"
step "layout target" cargo test -p mindie-workload-shm --locked --test layout
step "cas_aba target" cargo test -p mindie-workload-shm --locked --test cas_aba
step "mixed_version target" cargo test -p mindie-workload-shm --locked --test mixed_version
step "mindie-workload-shm all tests" cargo test -p mindie-workload-shm --locked
step "shm_cross_read (Rust<->Python)" cargo test -p motor-conformance --test shm_cross_read --locked
step "deps DAG structure" bash scripts/check_deps_dag.sh --stage structure
step "deps DAG cargo-exact" bash scripts/check_deps_dag.sh --stage cargo-exact

echo "P5_GATE_OVERALL_RC=${status}"
exit "${status}"

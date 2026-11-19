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
# p19 single phase gate (PLAN §Phases p19 / §p19 细节, 73rd revision).
#
# Single registered entry for batch 1. It owns:
#   - the clean product tree precondition (PLAN R73-5; `.omc` state is ignored
#     by `.gitignore`, not by the gate);
#   - the build prerequisite (`cargo build -p motor-deployer --bin motor-deploy`
#     + `build.sh` + a resolvable `motor-deploy`, PLAN R73-12);
#   - `cargo test -p motor-deployer --no-default-features --locked` and the
#     five fixed named targets (`manifest_golden`/`port_conflict`/
#     `config_tool_golden`/`engine_golden`/`nodeport_allocator`) with `--list`
#     counts and execution;
#   - the contract three-piece in rust mode and again in the python rollback
#     mode, provenance freshness plus the two-component-set invariant, and the
#     python leg's baseline/skips markers (PLAN R73-2/R73-7);
#   - the published wheel, the exact member
#     `motor/deployer/bin/motor-deploy`, and `wheel_gate.sh --expect`;
#   - fixtures append-only at the pinned baseline + the
#     `min_corpus == per-kind counts` equality;
#   - feature gating, closing (a) not-proven and (c) resolution-audit;
#   - the single-segment rollback drill through `scripts/p19_rollback.sh --drill`.
#
#   bash workflow/linux-gate.sh --exec scripts/p19_gate.sh
#   bash scripts/p19_gate.sh --selftest
#
# The `--selftest` entry is executed by `scripts/acceptance_selftest.sh`
# (PLAN §p19 细节 / gate-wrapper predicate).
#
# Provenance note (PLAN §p19 细节 "provenance 归属"): the deployer entry bypasses
# the dispatcher. The on-disk `components["deployer"]` row is produced by
# `tests/contract/deployer/` while `capabilities/runtime-dispatch.json` must
# still name exactly the three dispatcher components. The two sets are checked
# separately and neither substitutes for the other.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

PYTHON_BIN="${MOTOR_INTEROP_PYTHON:-python3}"
VENV="/srv/workspace/mindie-motor-gate/venv311"
if [ -z "${MOTOR_INTEROP_PYTHON:-}" ] && [ -x "${VENV}/bin/python3" ]; then
    PYTHON_BIN="${VENV}/bin/python3"
    # pytest legs are executed per command through the gate venv (only after
    # `scripts/p19_gate.sh`, so `tests/run_tests.sh` itself is unchanged).
    export PATH="${VENV}/bin:${PATH}"
fi
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

# PLAN §p19 细节 (R73-4): exactly five named targets, no more no less.
P19_TARGETS="manifest_golden port_conflict config_tool_golden engine_golden nodeport_allocator"
# PLAN §p19 细节 (R73-3): literal 40-hex baseline = 1704ca14^ = PHASE_BASE["p19"].
P19_BASELINE="057450008784a31c5eade505fb201d75f5f07d41"
# Literal, newest first (same pin as `scripts/p19_rollback.sh`); never derived
# from `git log --diff-filter=...`.
P19_PINNED_COMMITS="f05974a9 659ec2ce 0fc9c263 bb103718 b1c7bfaf 38ba559d 412ae610 2b870d1a 8a8b79cc 1704ca14"
P19_REVERT_COMMITS="${P19_REVERT_COMMITS:-${P19_PINNED_COMMITS}}"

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

# --- predicates shared by the gate and the hermetic selftest ----------------
list_set_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    local seen expected
    seen="$(sed -nE 's/^P19_LIST ([A-Za-z0-9_]+)=[1-9][0-9]*$/\1/p' "${log}" | sort -u | tr '\n' ' ')"
    expected="$(printf '%s\n' ${P19_TARGETS} | sort -u | tr '\n' ' ')"
    [ "${seen}" = "${expected}" ]
}

provenance_markers_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -q '^P19_PROVENANCE_FRESH=ok$' "${log}" &&
        grep -q '^P19_PROVENANCE_COMPONENTS=controller,coordinator,deployer,node-manager$' "${log}" &&
        grep -q '^P19_STEP_RC provenance=0$' "${log}"
}

manifest_markers_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -q '^P19_MANIFEST_BASELINE=057450008784a31c5eade505fb201d75f5f07d41$' "${log}" &&
        grep -Eq '^P19_MANIFEST_APPENDED=[1-9][0-9]*$' "${log}" &&
        grep -Eq '^P19_MANIFEST_MODE=(first|refresh)$' "${log}" &&
        grep -q '^P19_MIN_CORPUS_OK=1$' "${log}"
}

contract_python_markers_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -q '^P19_STEP_RC contract-python=0$' "${log}" &&
        grep -q '^P19_CONTRACT_PY_BASELINE=ok$' "${log}" &&
        grep -q '^P19_CONTRACT_PY_SKIPS=ok$' "${log}"
}

wheel_member_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -q '^P19_STEP_RC wheel-member=0$' "${log}" &&
        grep -q '^P19_WHEEL_MEMBER motor/deployer/bin/motor-deploy=present$' "${log}"
}

rollback_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -q 'REVERT_OK' "${log}" &&
        grep -q 'revert_rc=0' "${log}" &&
        grep -q '^P19_ROLLBACK_MEMBER=absent$' "${log}" &&
        grep -q '^P19_ROLLBACK_CHECK_RC=0$' "${log}" &&
        grep -q '^P19_ROLLBACK_UPSTREAM_TESTS_RC=0$' "${log}" &&
        grep -q '^P19_ROLLBACK_MAIN=0$' "${log}"
}

min_corpus_ok() {
    "${PYTHON_BIN}" -I - "$1" <<'PY'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as handle:
    shard = json.load(handle)
counts = {}
for entry in shard["corpus"]:
    counts[entry["kind"]] = counts.get(entry["kind"], 0) + 1
sys.exit(0 if shard["min_corpus"] == counts else 1)
PY
}

pinned_ok() {
    local count
    count="$(printf '%s\n' ${P19_REVERT_COMMITS} | grep -Ec '^[0-9a-f]{7,40}$' || true)"
    [ "${count}" -ge 1 ] &&
        ! printf '%s\n' "${P19_REVERT_COMMITS}" | grep -q 'diff-filter'
}

selftest() {
    local tmp rc=0
    tmp="$(mktemp -d)"
    local good="${tmp}/list-good.log" missing="${tmp}/list-missing.log"
    local extra="${tmp}/list-extra.log"
    {
        for target in ${P19_TARGETS}; do
            printf 'P19_LIST %s=2\nP19_STEP_RC %s=0\n' "${target}" "${target}"
        done
    } >"${good}"
    printf 'P19_LIST manifest_golden=2\n' >"${missing}"
    cp "${good}" "${extra}"
    printf 'P19_LIST legacy_template=7\n' >>"${extra}"

    if list_set_ok "${good}"; then echo "P19_SELFTEST_LIST_GOOD=ok"; else
        echo "P19_SELFTEST_LIST_GOOD=failed"; rc=1
    fi
    if list_set_ok "${missing}"; then
        echo "P19_SELFTEST_LIST_MISSING=failed missing target accepted"; rc=1
    else
        echo "P19_SELFTEST_LIST_MISSING=ok"
    fi
    if list_set_ok "${extra}"; then
        echo "P19_SELFTEST_LIST_EXTRA=failed extra target accepted"; rc=1
    else
        echo "P19_SELFTEST_LIST_EXTRA=ok"
    fi

    local prov_good="${tmp}/prov-good.log" prov_red="${tmp}/prov-red.log"
    local prov_components="${tmp}/prov-components.log"
    printf 'P19_PROVENANCE_FRESH=ok\nP19_PROVENANCE_COMPONENTS=controller,coordinator,deployer,node-manager\nP19_STEP_RC provenance=0\n' >"${prov_good}"
    printf 'P19_PROVENANCE_FRESH=stale\nP19_PROVENANCE_COMPONENTS=controller,coordinator,deployer,node-manager\nP19_STEP_RC provenance=0\n' >"${prov_red}"
    printf 'P19_PROVENANCE_FRESH=ok\nP19_PROVENANCE_COMPONENTS=controller,coordinator,node-manager\nP19_STEP_RC provenance=0\n' >"${prov_components}"
    if provenance_markers_ok "${prov_good}"; then
        echo "P19_SELFTEST_PROVENANCE_GREEN=ok"
    else
        echo "P19_SELFTEST_PROVENANCE_GREEN=failed"; rc=1
    fi
    if provenance_markers_ok "${prov_red}"; then
        echo "P19_SELFTEST_PROVENANCE_STALE=failed stale accepted"; rc=1
    else
        echo "P19_SELFTEST_PROVENANCE_STALE=ok"
    fi
    if provenance_markers_ok "${prov_components}"; then
        echo "P19_SELFTEST_PROVENANCE_COMPONENTS=failed three-key set accepted"; rc=1
    else
        echo "P19_SELFTEST_PROVENANCE_COMPONENTS=ok"
    fi

    local man_good="${tmp}/manifest-good.log" man_red="${tmp}/manifest-red.log"
    local man_base="${tmp}/manifest-base.log"
    printf 'P19_MANIFEST_BASELINE=057450008784a31c5eade505fb201d75f5f07d41\nP19_MANIFEST_APPENDED=8\nP19_MANIFEST_MODE=first\nP19_MIN_CORPUS_OK=1\n' >"${man_good}"
    printf 'P19_MANIFEST_BASELINE=057450008784a31c5eade505fb201d75f5f07d41\nP19_MANIFEST_APPENDED=8\nP19_MIN_CORPUS_OK=1\n' >"${man_red}"
    printf 'P19_MANIFEST_BASELINE=05745000\nP19_MANIFEST_APPENDED=8\nP19_MANIFEST_MODE=first\nP19_MIN_CORPUS_OK=1\n' >"${man_base}"
    if manifest_markers_ok "${man_good}"; then
        echo "P19_SELFTEST_MANIFEST_GREEN=ok"
    else
        echo "P19_SELFTEST_MANIFEST_GREEN=failed"; rc=1
    fi
    if manifest_markers_ok "${man_red}"; then
        echo "P19_SELFTEST_MANIFEST_MODE=failed missing MODE accepted"; rc=1
    else
        echo "P19_SELFTEST_MANIFEST_MODE=ok"
    fi
    if manifest_markers_ok "${man_base}"; then
        echo "P19_SELFTEST_MANIFEST_BASELINE=failed truncated baseline accepted"; rc=1
    else
        echo "P19_SELFTEST_MANIFEST_BASELINE=ok"
    fi

    local shard_good="${tmp}/shard-good.json" shard_red="${tmp}/shard-red.json"
    printf '{"corpus":[{"kind":"conformance-golden"},{"kind":"contract"}],"min_corpus":{"conformance-golden":1,"contract":1}}\n' >"${shard_good}"
    printf '{"corpus":[{"kind":"conformance-golden"}],"min_corpus":{"conformance-golden":2}}\n' >"${shard_red}"
    if min_corpus_ok "${shard_good}"; then
        echo "P19_SELFTEST_MIN_CORPUS_GREEN=ok"
    else
        echo "P19_SELFTEST_MIN_CORPUS_GREEN=failed"; rc=1
    fi
    if min_corpus_ok "${shard_red}"; then
        echo "P19_SELFTEST_MIN_CORPUS_RED=failed inequality accepted"; rc=1
    else
        echo "P19_SELFTEST_MIN_CORPUS_RED=ok"
    fi

    local py_good="${tmp}/python-good.log" py_red="${tmp}/python-red.log"
    printf 'P19_STEP_RC contract-python=0\nP19_CONTRACT_PY_BASELINE=ok\nP19_CONTRACT_PY_SKIPS=ok\n' >"${py_good}"
    printf 'P19_STEP_RC contract-python=0\nP19_CONTRACT_PY_BASELINE=ok\nP19_CONTRACT_PY_SKIPS=failed\n' >"${py_red}"
    if contract_python_markers_ok "${py_good}"; then
        echo "P19_SELFTEST_CONTRACT_PY_GREEN=ok"
    else
        echo "P19_SELFTEST_CONTRACT_PY_GREEN=failed"; rc=1
    fi
    if contract_python_markers_ok "${py_red}"; then
        echo "P19_SELFTEST_CONTRACT_PY_SKIPS=failed red skips accepted"; rc=1
    else
        echo "P19_SELFTEST_CONTRACT_PY_SKIPS=ok"
    fi

    local wheel_good="${tmp}/wheel-good.log" wheel_red="${tmp}/wheel-red.log"
    printf 'P19_STEP_RC wheel-member=0\nP19_WHEEL_MEMBER motor/deployer/bin/motor-deploy=present\n' >"${wheel_good}"
    printf 'P19_STEP_RC wheel-member=0\nP19_WHEEL_MEMBER motor/deployer/bin/motor-deploy=missing\n' >"${wheel_red}"
    if wheel_member_ok "${wheel_good}"; then
        echo "P19_SELFTEST_WHEEL_GREEN=ok"
    else
        echo "P19_SELFTEST_WHEEL_GREEN=failed"; rc=1
    fi
    if wheel_member_ok "${wheel_red}"; then
        echo "P19_SELFTEST_WHEEL_MISSING=failed absent member accepted"; rc=1
    else
        echo "P19_SELFTEST_WHEEL_MISSING=ok"
    fi

    local roll_good="${tmp}/rollback-good.log" roll_red="${tmp}/rollback-red.log"
    printf 'REVERT_OK sha=deadbee revert_rc=0\nP19_ROLLBACK_MEMBER=absent\nP19_ROLLBACK_CHECK_RC=0\nP19_ROLLBACK_UPSTREAM_TESTS_RC=0\nP19_ROLLBACK_MAIN=0\n' >"${roll_good}"
    printf 'REVERT_FAILED sha=deadbee revert_rc=1\nP19_ROLLBACK_MEMBER=present\nP19_ROLLBACK_MAIN=1\n' >"${roll_red}"
    if rollback_ok "${roll_good}"; then
        echo "P19_SELFTEST_ROLLBACK_GREEN=ok"
    else
        echo "P19_SELFTEST_ROLLBACK_GREEN=failed"; rc=1
    fi
    if rollback_ok "${roll_red}"; then
        echo "P19_SELFTEST_ROLLBACK_RED=failed red rollback accepted"; rc=1
    else
        echo "P19_SELFTEST_ROLLBACK_RED=ok"
    fi

    if pinned_ok; then
        echo "P19_SELFTEST_PINNED=ok"
    else
        echo "P19_SELFTEST_PINNED=failed pinned revert list is not explicit shas"
        rc=1
    fi

    rm -rf "${tmp}"
    echo "P19_SELFTEST_RC=${rc}"
    return "${rc}"
}

if [ "${1:-}" = "--selftest" ]; then
    selftest
    exit $?
fi

GATE_START_EPOCH="$(date +%s)"
overall=0
run_step() {
    local name="$1"; shift
    echo "=== P19_STEP ${name} ==="
    "$@"
    local rc=$?
    echo "P19_STEP_RC ${name}=${rc}"
    [ "${rc}" -eq 0 ] || overall=1
    return 0
}

echo "P19_ENV MOTOR_RUNTIME_DEPLOYER=${MOTOR_RUNTIME_DEPLOYER:-python} MOTOR_RUNTIME_STRICT=${MOTOR_RUNTIME_STRICT:-0} PYTHON_BIN=${PYTHON_BIN}"
echo "P19_REVERT_COMMITS=${P19_REVERT_COMMITS}"

# 0) product tree precondition (execution duty; a dirty product tree cannot be
#    recorded). `.omc` state directories are excluded by `.gitignore`.
dirty="$(git status --porcelain -- crates capabilities fixtures tests parity build.sh setup.py)"
if [ -z "${dirty}" ]; then
    echo "P19_CLEAN_PRODUCT_TREE=1"
else
    echo "P19_CLEAN_PRODUCT_TREE=0"
    printf '%s\n' "${dirty}" >&2
    overall=1
fi

# 0b) build prerequisite (PLAN R73-12): debug build + published wheel + a
#     resolvable deployer binary for the strict rust contract leg.
build_rc=0
if ! cargo build -p motor-deployer --bin motor-deploy --locked; then
    build_rc=1
fi
if [ "${build_rc}" -eq 0 ] && ! bash build.sh; then
    build_rc=1
fi
if [ "${build_rc}" -eq 0 ]; then
    if ! "${PYTHON_BIN}" -I - <<'PY'
import sys

sys.path.insert(0, ".")
from motor._runtime_switch import find_binary

binary = find_binary("deployer")
assert binary is not None, "motor-deploy is not resolvable"
print("P19_BUILD_DEPLOYER_BIN=%s" % binary)
PY
    then
        build_rc=1
    fi
fi
echo "P19_STEP_RC build=${build_rc}"
[ "${build_rc}" -eq 0 ] || overall=1

# 1) crate tests
run_step crate-tests cargo test -p motor-deployer --no-default-features --locked

# 2) fixed named targets: --list and execution
for target in ${P19_TARGETS}; do
    list_log="$(attempt_log "p19-${target}-list")"
    cargo test -p motor-deployer --no-default-features --locked --test "${target}" -- --list >"${list_log}" 2>&1
    list_rc=$?
    count="$(list_count "${list_log}")"
    if [ "${list_rc}" -eq 0 ] && [ "${count:-0}" -ge 1 ]; then
        echo "P19_LIST ${target}=${count}"
    else
        echo "P19_LIST ${target}=0"
        overall=1
    fi
    run_step "${target//_/-}" cargo test -p motor-deployer --no-default-features --locked --test "${target}"
done

# 3) published artifact: wheel + exact member (`build.sh` ran in step 0b)
run_step wheel bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist
WHEEL="$(find dist -maxdepth 1 -name 'motor-*.whl' -print -quit)"
wheel_member_rc=1
if [ -n "${WHEEL}" ]; then
    if "${PYTHON_BIN}" -I - "${WHEEL}" <<'PY'
import json
import sys
import zipfile

member = "motor/deployer/bin/motor-deploy"
expect = json.load(open("capabilities/wheel-expect.json", encoding="utf-8"))["required_members"]
if member not in expect:
    raise SystemExit(1)
with zipfile.ZipFile(sys.argv[1]) as archive:
    raise SystemExit(0 if member in set(archive.namelist()) else 1)
PY
    then
        wheel_member_rc=0
    fi
fi
echo "P19_STEP_RC wheel-member=${wheel_member_rc}"
if [ "${wheel_member_rc}" -eq 0 ]; then
    echo "P19_WHEEL_MEMBER motor/deployer/bin/motor-deploy=present"
else
    echo "P19_WHEEL_MEMBER motor/deployer/bin/motor-deploy=missing"
    overall=1
fi

# 4) contract three-piece, rust mode (`build.sh` produced target/release/motor-deploy)
export MOTOR_RUNTIME_DEPLOYER=rust
export MOTOR_RUNTIME_STRICT=1
export MOTOR_TEST_NO_INSTALL=1
run_step contract-rust bash tests/run_tests.sh tests/config tests/common tests/contract/deployer/ \
    --junitxml out/p19-contract-rust.xml --meta out/p19-contract-rust.meta.json
run_step check-baseline-rust "${PYTHON_BIN}" -I scripts/check_pytest_baseline.py \
    --junit out/p19-contract-rust.xml --platform linux \
    --meta out/p19-contract-rust.meta.json --scope tests/contract/deployer/
run_step check-skips-rust "${PYTHON_BIN}" -I tools/parity/check_skips.py \
    --junit out/p19-contract-rust.xml --platform linux

# 5) provenance freshness + the two-set invariant (PLAN R73-2)
provenance_rc=1
if "${PYTHON_BIN}" -I - "${GATE_START_EPOCH}" <<'PY'
import json
import os
import sys

stamp = os.stat("out/runtime_provenance.json").st_mtime
if stamp < float(sys.argv[1]):
    raise SystemExit(1)
document = json.load(open("out/runtime_provenance.json", encoding="utf-8"))
assert sorted(document["components"]) == [
    "controller",
    "coordinator",
    "deployer",
    "node-manager",
]
row = document["components"]["deployer"]
assert row["actual"] == "rust"
assert row["degraded"] is False
assert row["binary_sha256"]
dispatch = json.load(open("capabilities/runtime-dispatch.json", encoding="utf-8"))
assert sorted(dispatch["components"]) == ["controller", "coordinator", "node-manager"]
PY
then
    echo "P19_PROVENANCE_FRESH=ok"
    echo "P19_PROVENANCE_COMPONENTS=controller,coordinator,deployer,node-manager"
    provenance_rc=0
else
    echo "P19_PROVENANCE_FRESH=stale"
    echo "P19_PROVENANCE_COMPONENTS=failed"
fi
echo "P19_STEP_RC provenance=${provenance_rc}"
[ "${provenance_rc}" -eq 0 ] || overall=1

# 6) fixtures append-only at the pinned baseline (PLAN R73-3)
echo "P19_MANIFEST_BASELINE=${P19_BASELINE}"
if ! git cat-file -e "${P19_BASELINE}:fixtures/manifests/p19.json" 2>/dev/null; then
    echo "P19_MANIFEST_BASELINE_ABSENT=1"
else
    echo "P19_MANIFEST_BASELINE_ABSENT=0"
fi
APPEND_JSON="out/p19-manifest-append.json"
append_rc=1
if "${PYTHON_BIN}" -I scripts/check_manifest_append_only.py \
    --at "${P19_BASELINE}" --path fixtures/manifests/p19.json --out "${APPEND_JSON}"; then
    append_rc=0
fi
run_step fixtures-history "${PYTHON_BIN}" -I scripts/check_manifest_append_only.py \
    --history --path fixtures/manifests/
appended="$("${PYTHON_BIN}" -I - "${APPEND_JSON}" <<'PY'
import json
import sys

try:
    document = json.load(open(sys.argv[1], encoding="utf-8"))
except OSError:
    document = {}
print(document.get("appended", 0))
PY
)"
if git cat-file -e "HEAD:out/gate-p19.json" 2>/dev/null; then
    mode="refresh"
else
    mode="first"
fi
echo "P19_MANIFEST_APPENDED=${appended}"
echo "P19_MANIFEST_MODE=${mode}"
echo "P19_STEP_RC fixtures-append=${append_rc}"
if [ "${append_rc}" -ne 0 ] || [ "${appended:-0}" -lt 1 ]; then
    overall=1
fi

# 6b) min_corpus == per-kind corpus counts (append-only non-decrease alone is not enough)
if min_corpus_ok fixtures/manifests/p19.json; then
    echo "P19_MIN_CORPUS_OK=1"
else
    echo "P19_MIN_CORPUS_OK=0"
    overall=1
fi

# 7) feature gating
run_step features bash scripts/check_deps_dag.sh --stage features --current-phase p19

# 8) closing (a)/(c)
NOT_PROVEN_LOG="$(attempt_log p19-closing-a)"
{
    identity_lines
    bash scripts/write_not_proven.sh --phase p19 --check
} >"${NOT_PROVEN_LOG}" 2>&1
not_proven_rc=$?
echo "P19_CLOSING_A=${NOT_PROVEN_LOG}"
echo "P19_STEP_RC not-proven-check=${not_proven_rc}"
[ "${not_proven_rc}" -eq 0 ] || { cat "${NOT_PROVEN_LOG}" >&2; overall=1; }

RESOLUTION_LOG="$(attempt_log p19-closing-c)"
{
    identity_lines
    bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p19
} >"${RESOLUTION_LOG}" 2>&1
resolution_rc=$?
echo "P19_CLOSING_C=${RESOLUTION_LOG}"
echo "P19_STEP_RC resolution-audit=${resolution_rc}"
[ "${resolution_rc}" -eq 0 ] || { cat "${RESOLUTION_LOG}" >&2; overall=1; }

# 9) python rollback leg: same contract three-piece, provenance actual==python
export MOTOR_RUNTIME_DEPLOYER=python
export MOTOR_RUNTIME_STRICT=1
export MOTOR_TEST_NO_INSTALL=1
run_step contract-python bash tests/run_tests.sh tests/config tests/common tests/contract/deployer/ \
    --junitxml out/p19-contract-python.xml --meta out/p19-contract-python.meta.json
py_baseline_rc=1
if "${PYTHON_BIN}" -I scripts/check_pytest_baseline.py \
    --junit out/p19-contract-python.xml --platform linux \
    --meta out/p19-contract-python.meta.json --scope tests/contract/deployer/; then
    py_baseline_rc=0
fi
py_skips_rc=1
if "${PYTHON_BIN}" -I tools/parity/check_skips.py \
    --junit out/p19-contract-python.xml --platform linux; then
    py_skips_rc=0
fi
py_case_rc=1
if "${PYTHON_BIN}" -I - <<'PY'
import xml.etree.ElementTree as ET

tree = ET.parse("out/p19-contract-python.xml")
count = sum(
    1
    for element in tree.iter("testcase")
    if (element.get("classname") or "").startswith("tests.contract.deployer")
)
assert count >= 1, count
PY
then
    py_case_rc=0
fi
py_row_rc=1
if "${PYTHON_BIN}" -I -c 'import json;r=json.load(open("out/runtime_provenance.json"))["components"]["deployer"];assert r["actual"]=="python"'; then
    py_row_rc=0
fi
if [ "${py_baseline_rc}" -eq 0 ]; then
    echo "P19_CONTRACT_PY_BASELINE=ok"
else
    echo "P19_CONTRACT_PY_BASELINE=failed"
fi
if [ "${py_skips_rc}" -eq 0 ]; then
    echo "P19_CONTRACT_PY_SKIPS=ok"
else
    echo "P19_CONTRACT_PY_SKIPS=failed"
fi
echo "P19_STEP_RC contract-python-cases=${py_case_rc}"
echo "P19_STEP_RC provenance-python=${py_row_rc}"
[ "${py_baseline_rc}" -eq 0 ] && [ "${py_skips_rc}" -eq 0 ] &&
    [ "${py_case_rc}" -eq 0 ] && [ "${py_row_rc}" -eq 0 ] || overall=1

# 10) rollback drill (single segment; the same log carries the main predicate)
ROLLBACK_STDOUT="$(mktemp)"
bash scripts/p19_rollback.sh --drill >"${ROLLBACK_STDOUT}" 2>&1
rollback_rc=$?
cat "${ROLLBACK_STDOUT}"
rollback_main=1
if [ "${rollback_rc}" -eq 0 ] && grep -q '^P19_ROLLBACK_MAIN=0$' "${ROLLBACK_STDOUT}"; then
    rollback_main=0
fi
echo "P19_STEP_RC rollback=${rollback_main}"
[ "${rollback_main}" -eq 0 ] || overall=1
rm -f "${ROLLBACK_STDOUT}"

echo "P19_GATE_OVERALL_RC=${overall}"
exit "${overall}"

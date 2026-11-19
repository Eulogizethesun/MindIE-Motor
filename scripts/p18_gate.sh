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
# p18 single phase gate (PLAN §p18 细节, 90th revision: two batches, 16 ids).
#
# Modes:
#   --batch a   batch A: process topology, REUSEPORT, role SHM writer,
#               three-stage shutdown, restart rate limit, crate-level
#               orphan_ppid, infer role provenance row and the fixture
#               manifest.  Writes out/p18-batch-a.attempt<N>.log and, only when
#               P18_GATE_OVERALL_RC=0, out/p18-batch-a-run.json.
#   --batch b   batch B: daemon takeover + four-role provenance + standalone
#               smoke + closing.  Requires the batch A run file.
#   --final     the recording run: all five named targets, crate tests,
#               standalone smoke, four-role provenance, closing, rollback and
#               batch-order binding.  out/gate-p18.json is recorded by the
#               caller once, after this mode succeeds.
#   --selftest  hermetic predicate counterexamples; run by
#               acceptance_selftest.sh and printed as P18_SELFTEST_RC.
#   --check-batch-order <run-file> [<tree-ref>]
#               standalone batch-order predicate (same markers as --batch b).
#
# The authoritative contract is PLAN §p18 细节; this wrapper implements it and
# never restates it.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1
mkdir -p out

PYTHON_BIN="${MOTOR_INTEROP_PYTHON:-python3}"
VENV="/srv/workspace/mindie-motor-gate/venv311"
if [ -z "${MOTOR_INTEROP_PYTHON:-}" ] && [ -x "${VENV}/bin/python3" ]; then
    PYTHON_BIN="${VENV}/bin/python3"
    export PATH="${VENV}/bin:${PATH}"
fi
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

P18_TARGETS="process_topology reuseport role_shm shutdown_order restart_rate_limit"
P18_TARGETS_TEXT="process_topology reuseport role_shm shutdown_order restart_rate_limit"
P18_PHASE_BASE="00fbd2ff9c12f1e0cba1929c3cd2c47613628de4"
# PLAN §p18 细节: the two delivery batches, oldest first.  The rollback drill
# reverts newest-first; the recorded segment base is the parent of each batch's
# oldest commit and is never one of the reverted shas.
P18_BATCH_A_COMMITS="cda213cc 4ba0ff49 ba607953"
P18_BATCH_B_COMMITS="7baaafcc 2cbd6ec5 1d877c86"
# `commits[]` also registers the two harness commits inside the batch-A
# CAND range (ccb4dfad = R90 contract landing, 1c15abda = rust_ci BASE).
# R58 commit-set requires every p18-owned/unattributed commit in the
# range; they ride in seg1 so rollback_segments cover commits[].
P18_SEG1_COMMITS="${P18_BATCH_A_COMMITS} ccb4dfad 1c15abda"
P18_LAST_DELIVERY="${P18_LAST_DELIVERY:-1d877c86}"
P18_RUN_FILE="out/p18-batch-a-run.json"
P18_FIXTURE="fixtures/p18/fake_endpoints.json"
P18_MANIFEST="fixtures/manifests/p18.json"
# PLAN §执行面 第 38-43 行: the product tree that commits[-1] must reproduce.
P18_PRODUCT_PATHS=(crates fixtures capabilities parity tests build.sh setup.py)

MODE=""
BATCH=""
RUN_FILE_ARG=""
TREE_REF_ARG=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --batch)
            BATCH="${2:?--batch needs a|b|final}"
            case "${BATCH}" in
                a | b) MODE="batch-${BATCH}" ;;
                final) MODE="final" ;;
                *)
                    echo "unknown --batch value: ${BATCH}" >&2
                    exit 2
                    ;;
            esac
            shift 2
            ;;
        --batch=*)
            BATCH="${1#--batch=}"
            case "${BATCH}" in
                a | b) MODE="batch-${BATCH}" ;;
                final) MODE="final" ;;
                *)
                    echo "unknown --batch value: ${BATCH}" >&2
                    exit 2
                    ;;
            esac
            shift
            ;;
        --final) MODE="final"; shift ;;
        --selftest) MODE="selftest"; shift ;;
        --check-batch-order)
            MODE="check-batch-order"
            RUN_FILE_ARG="${2:?--check-batch-order needs a run file}"
            TREE_REF_ARG="${3:-}"
            shift 2
            if [ $# -gt 0 ]; then shift; fi
            ;;        --check-batch-order=*)
            MODE="check-batch-order"
            RUN_FILE_ARG="${1#--check-batch-order=}"
            shift
            ;;
        --help | -h)
            sed -n '16,38p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done
[ -n "${MODE}" ] || MODE="final"

attempt_log() {
    local prefix="$1" n=1
    while [ -e "out/${prefix}.attempt${n}.log" ]; do
        n=$((n + 1))
    done
    printf 'out/%s.attempt%d.log\n' "${prefix}" "${n}"
}

list_count() {
    # libtest names may contain `::`, so only the `: test` suffix is stable.
    grep -Ec ': test$' "$1" 2>/dev/null || true
}

# --- identity helpers (same shape as p17/p19) -------------------------------
identity_value() {
    local field="$1" subject head tree sha
    subject="$(git log -1 --format=%s 2>/dev/null || true)"
    if printf '%s\n' "${subject}" | grep -q '^rb-gate-sync '; then
        head="$(git rev-parse HEAD^)"
        tree="$(git rev-parse HEAD^{tree})"
        sha="$(git rev-parse HEAD)"
    else
        head="$(git rev-parse HEAD)"
        tree="$(git rev-parse HEAD^{tree})"
        sha="$(git rev-parse HEAD)"
    fi
    case "${field}" in
        source_head) printf '%s\n' "${head}" ;;
        snapshot_tree) printf '%s\n' "${tree}" ;;
        snapshot_sha) printf '%s\n' "${sha}" ;;
        *) return 1 ;;
    esac
}

identity_lines() {
    printf 'linux-gate: source_head=%s\nlinux-gate: snapshot_tree=%s snapshot_sha=%s\n' \
        "$(identity_value source_head)" \
        "$(identity_value snapshot_tree)" \
        "$(identity_value snapshot_sha)"
}

identity_basis() {
    if git log -1 --format=%s 2>/dev/null | grep -q '^rb-gate-sync '; then
        printf 'snapshot\n'
    else
        printf 'direct\n'
    fi
}

product_tree_digest() {
    local ref="$1"
    git ls-tree -r "${ref}" -- "${P18_PRODUCT_PATHS[@]}" | sha256sum | awk '{print $1}'
}

run_step() {
    local name="$1"
    shift
    "$@"
    local rc=$?
    echo "P18_STEP_RC ${name}=${rc}"
    [ "${rc}" -eq 0 ] || overall=1
    return "${rc}"
}

# --- predicates shared by the gate and the hermetic selftest ----------------
list_set_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    local seen expected
    seen="$(sed -nE 's/^P18_LIST ([A-Za-z0-9_]+)=[1-9][0-9]*$/\1/p' "${log}" | sort -u | tr '\n' ' ')"
    expected="$(printf '%s\n' ${P18_TARGETS_TEXT} | sort -u | tr '\n' ' ')"
    [ "${seen}" = "${expected}" ]
}

provenance_batch_a_ok() {
    "${PYTHON_BIN}" -I - "$1" <<'PY'
import json
import sys

try:
    document = json.load(open(sys.argv[1], encoding="utf-8"))
except (OSError, ValueError):
    raise SystemExit(1)
roles = document["components"]["coordinator"]["roles"]
infer = roles["infer"]
if not (
    infer["actual"] == "rust"
    and infer["degraded"] is False
    and infer.get("binary_sha256")
):
    raise SystemExit(1)
for role in ("daemon", "obs", "mgmt"):
    if roles[role]["actual"] != "python":
        raise SystemExit(1)
PY
}

smoke_markers_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -q '^P18_SMOKE_RC=0$' "${log}" &&
        grep -Eq '^P18_SMOKE_REQS=[1-9][0-9]*$' "${log}" &&
        grep -Eq '^P18_SMOKE_ROUTES=[0-9]+$' "${log}" &&
        grep -Eq '^P18_SMOKE_PIDS=([5-9]|[1-9][0-9]+)$' "${log}" &&
        grep -Eq '^P18_SMOKE_ROLES=daemon=1,obs=1,mgmt=1,infer=[1-9][0-9]*$' "${log}" &&
        grep -q '^P18_SMOKE_EXE=motor-coordinator$' "${log}" &&
        grep -Eq '^P18_SMOKE_MODEL=\S+$' "${log}" &&
        grep -q '^P18_NO_PYTHON_COORDINATOR=1$' "${log}" &&
        grep -q '^P18_DAEMON_EXE=motor-coordinator$' "${log}" &&
        grep -Eq '^P18_INFER_501=.*$' "${log}"
}

rollback_s2_ok() {
    local main="$1" segments_csv="$2" seg sha
    [ -r "${main}" ] || return 1
    grep -q '^P18_ROLLBACK_MAIN=0$' "${main}" || return 1
    grep -Eq '^P18_ROLLBACK_HEAD=[0-9a-f]{40}$' "${main}" || return 1
    for role in daemon obs mgmt infer; do
        grep -Eq "^P18_ROLLBACK_ROLE_${role}=python$" "${main}" || return 1
    done
    IFS=',' read -r -a _segments <<< "${segments_csv}"
    [ "${#_segments[@]}" -eq 2 ] || return 1
    for sha in "${_segments[@]}"; do
        seg="${sha#*:}"
        [ -r "${seg}" ] || return 1
        grep -q '^P18_ROLLBACK_SEG[12]_CHECK_RC=0$' "${seg}" || return 1
        grep -Eq '^REVERT_OK [0-9a-f]{7,40} revert_rc=0$' "${seg}" || return 1
    done
}

# PLAN §p18 细节 反例: a segment base equal to a reverted sha, a missing
# per-commit `revert_rc=0`, a missing `P18_ROLLBACK_MAIN=0` or a
# `P18_ROLLBACK_HEAD` that differs from commits[-1] all invalidate the record.
sha_is_prefix() {
    local short="$1" full="$2"
    [ -n "${short}" ] && [ -n "${full}" ] || return 1
    case "${full}" in
        "${short}"*) return 0 ;;
        *) return 1 ;;
    esac
}

segment_log_ok() {
    local number="$1" log="$2" commits="$3" sha base
    [ -r "${log}" ] || return 1
    base="$(sed -nE "s/^P18_ROLLBACK_SEG${number}_BASE=([0-9a-f]{40})$/\1/p" "${log}" | head -n1)"
    [ -n "${base}" ] || return 1
    grep -Eq "^P18_ROLLBACK_SEG${number}_COMMITS=([0-9a-f]{7,40} )*[0-9a-f]{7,40}$" "${log}" || return 1
    grep -qx "P18_ROLLBACK_SEG${number}_CHECK_RC=0" "${log}" || return 1
    for sha in ${commits}; do
        sha_is_prefix "${sha}" "${base}" && return 1
        grep -Eq "^REVERT_OK ${sha} revert_rc=0$" "${log}" || return 1
    done
    ! grep -q '^REVERT_FAILED ' "${log}"
}

rollback_final_ok() {
    local main="$1" seg1="$2" seg2="$3" expected_head="$4" head
    segment_log_ok 1 "${seg1}" "${P18_SEG1_COMMITS}" || return 1
    segment_log_ok 2 "${seg2}" "${P18_BATCH_B_COMMITS}" || return 1
    rollback_s2_ok "${main}" "1:${seg1},2:${seg2}" || return 1
    head="$(sed -nE 's/^P18_ROLLBACK_HEAD=([0-9a-f]{40})$/\1/p' "${main}" | head -n1)"
    [ -n "${head}" ] || return 1
    sha_is_prefix "${expected_head}" "${head}" || return 1
}


min_corpus_ok() {
    "${PYTHON_BIN}" -I - "$1" <<'PY'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as handle:
    shard = json.load(handle)
counts = {}
for entry in shard["corpus"]:
    kind = entry["kind"]
    counts[kind] = counts.get(kind, 0) + 1
raise SystemExit(0 if shard.get("min_corpus") == counts else 1)
PY
}

provenance_rust_ok() {
    "${PYTHON_BIN}" -I - "$1" <<'PY'
import json
import sys

try:
    document = json.load(open(sys.argv[1], encoding="utf-8"))
except (OSError, ValueError):
    raise SystemExit(1)
coordinator = document["components"]["coordinator"]
if coordinator["actual"] != "rust":
    raise SystemExit(1)
roles = coordinator["roles"]
for role in ("daemon", "obs", "mgmt", "infer"):
    row = roles[role]
    if row["actual"] != "rust" or row["degraded"] is not False or not row.get("binary_sha256"):
        raise SystemExit(1)
if document.get("skips"):
    raise SystemExit(1)
PY
}

mtime_fresh() {
    "${PYTHON_BIN}" -I -c \
        'import os,sys;sys.exit(0 if os.stat(sys.argv[1]).st_mtime >= float(sys.argv[2]) else 1)' \
        "$1" "$2"
}

# R92 plan-audit: the smoke's method:path set and the union of the open
# registry items' `missing[]` must be equal in both directions; every item also
# needs an executable `rerun_predicate`.
not_proven_fields_ok() {
    local log="$1" registry="$2"
    "${PYTHON_BIN}" -I - "${log}" "${registry}" <<'PY'
import json
import re
import sys

try:
    text = open(sys.argv[1], encoding="utf-8", errors="replace").read()
except OSError:
    raise SystemExit(1)
listed = re.findall(r"(?m)^P18_INFER_501=(.*)$", text)
if not listed:
    raise SystemExit(1)
smoke = {entry for entry in listed[-1].split(",") if entry}
try:
    document = json.load(open(sys.argv[2], encoding="utf-8"))
except (OSError, ValueError):
    raise SystemExit(1)
items = document.get("items") or []
missing = set()
for item in items:
    if item.get("status") != "open":
        continue
    values = item.get("missing")
    rerun = item.get("rerun_predicate")
    if not isinstance(values, list) or not values:
        raise SystemExit(1)
    if not isinstance(rerun, str) or not rerun.strip():
        raise SystemExit(1)
    if any(not isinstance(value, str) or not re.fullmatch(r"[A-Z]+:/\S*", value) for value in values):
        raise SystemExit(1)
    missing.update(values)
if smoke != missing:
    raise SystemExit(1)
PY
}

# --- batch A steps ----------------------------------------------------------
role_build() {
    MOTOR_RUNTIME_BIN_DIR="${MOTOR_RUNTIME_BIN_DIR:-$PWD/target/debug}"
    export MOTOR_RUNTIME_BIN_DIR
    ROLE_BIN="${MOTOR_RUNTIME_BIN_DIR}/motor-coordinator"
    rm -f "${ROLE_BIN}"
    # cargo hardlinks target/debug/<bin> to the cached deps artifact, so a
    # no-op build can leave the old mtime in place.  Touch the crate sources so
    # the relink (and therefore the freshness assertion) is real.
    find crates/motor-coordinator-api/src -name '*.rs' -exec touch {} + 2>/dev/null || true
    run_step build cargo build -p motor-coordinator-api --bin motor-coordinator --locked
    if [ -x "${ROLE_BIN}" ]; then
        ROLE_BIN_ABS="$(cd "${MOTOR_RUNTIME_BIN_DIR}" && pwd)/motor-coordinator"
        echo "P18_ROLE_BIN=${ROLE_BIN_ABS}"
        if "${PYTHON_BIN}" -I -c \
            'import os,sys;sys.exit(0 if os.stat(sys.argv[1]).st_mtime >= float(sys.argv[2]) else 1)' \
            "${ROLE_BIN_ABS}" "${GATE_START_EPOCH}"; then
            echo "P18_ROLE_BIN_FRESH=1"
        else
            echo "P18_ROLE_BIN_FRESH=0"
            overall=1
        fi
    else
        echo "P18_ROLE_BIN=missing"
        echo "P18_ROLE_BIN_FRESH=0"
        overall=1
    fi
}

batch_targets() {
    local target list_log list_rc count
    for target in ${P18_TARGETS}; do
        list_log="out/p18-${target}-list.log"
        cargo test -p motor-coordinator-api --test "${target}" --locked -- --list \
            >"${list_log}" 2>&1
        list_rc=$?
        count="$(list_count "${list_log}")"
        count="${count:-0}"
        if [ "${list_rc}" -eq 0 ] && [ "${count}" -ge 1 ]; then
            echo "P18_LIST ${target}=${count}"
        else
            echo "P18_LIST ${target}=0"
            overall=1
        fi
        run_step "${target}" cargo test -p motor-coordinator-api --test "${target}" --locked
    done
}

crate_tests() {
    local count
    count="$(cargo test -p motor-coordinator-api --locked -- --list 2>/dev/null | list_count -)"
    count="${count:-0}"
    if [ "${count}" -ge 1 ]; then
        echo "P18_CRATE_TESTS=${count}"
    else
        echo "P18_CRATE_TESTS=0"
        overall=1
    fi
    run_step crate-tests cargo test -p motor-coordinator-api --locked
}

orphan_list() {
    local log="out/p18-orphan-ppid-list.log" count
    cargo test -p motor-coordinator-api --lib orphan_ppid --locked -- --list \
        >"${log}" 2>&1
    count="$(list_count "${log}")"
    count="${count:-0}"
    if [ "${count}" -ge 1 ]; then
        echo "P18_ORPHAN_LIST=${count}"
    else
        echo "P18_ORPHAN_LIST=0"
        overall=1
    fi
    run_step orphan-ppid cargo test -p motor-coordinator-api --lib orphan_ppid --locked
}

provenance_batch_a() {
    local rc=1
    MOTOR_RUNTIME_COORDINATOR=rust MOTOR_RUNTIME_STRICT=1 \
        MOTOR_RUNTIME_COORDINATOR_ROLE=infer MOTOR_TEST_NO_INSTALL=1 \
        PYTHONPATH="$PWD" "${PYTHON_BIN}" -c \
        'from motor import _runtime_switch as s; s.write_provenance("out/runtime_provenance.json")' \
        >out/p18-provenance-batch-a.log 2>&1
    if provenance_batch_a_ok out/runtime_provenance.json; then
        echo "P18_PROVENANCE_BATCH_A=ok"
        rc=0
    else
        echo "P18_PROVENANCE_BATCH_A=failed"
        cat out/p18-provenance-batch-a.log >&2
        overall=1
    fi
    if "${PYTHON_BIN}" -I -c \
        'import os,sys;sys.exit(0 if os.stat("out/runtime_provenance.json").st_mtime >= float(sys.argv[1]) else 1)' \
        "${GATE_START_EPOCH}"; then
        echo "P18_PROVENANCE_FRESH=ok"
    else
        echo "P18_PROVENANCE_FRESH=stale"
        overall=1
    fi
    return "${rc}"
}

fixtures_block() {
    local appended mode append_rc ancestor
    echo "P18_MANIFEST_BASELINE=${P18_PHASE_BASE}"
    if ! git cat-file -e "${P18_PHASE_BASE}:${P18_MANIFEST}" 2>/dev/null; then
        echo "P18_MANIFEST_BASELINE_ABSENT=1"
    else
        echo "P18_MANIFEST_BASELINE_ABSENT=0"
    fi
    run_step manifest-append-only "${PYTHON_BIN}" -I scripts/check_manifest_append_only.py \
        --at "${P18_PHASE_BASE}" --path "${P18_MANIFEST}" --out out/p18-manifest-append.json
    append_rc=$?
    run_step manifest-history "${PYTHON_BIN}" -I scripts/check_manifest_append_only.py \
        --history --path fixtures/manifests/
    appended="$("${PYTHON_BIN}" -I - <<'PY'
import json

try:
    document = json.load(open("out/p18-manifest-append.json", encoding="utf-8"))
except OSError:
    document = {}
print(document.get("appended", 0))
PY
)"
    appended="${appended:-0}"
    if [ -f decisions/p18-manifest-refresh.md ] &&
        grep -qx 'P18_MANIFEST_MODE=refresh' decisions/p18-manifest-refresh.md; then
        mode="refresh"
    else
        mode="first"
    fi
    echo "P18_MANIFEST_APPENDED=${appended}"
    echo "P18_MANIFEST_MODE=${mode}"
    if [ "${append_rc}" -eq 0 ]; then
        echo "P18_MANIFEST_ANCESTOR=ok"
    else
        echo "P18_MANIFEST_ANCESTOR=failed"
        overall=1
    fi
    echo "P18_FIXTURE_SHA256=$(sha256sum "${P18_FIXTURE}" | awk '{print $1}')"
    if [ "${appended}" -lt 1 ]; then
        overall=1
    fi
    if min_corpus_ok "${P18_MANIFEST}"; then
        echo "P18_MIN_CORPUS_OK=1"
    else
        echo "P18_MIN_CORPUS_OK=0"
        overall=1
    fi
}

# --- batch B: daemon takeover ------------------------------------------------
batch_b_block() {
    local smoke_output rc role_bin
    local provenance="${MOTOR_PROVENANCE_PATH:-out/runtime_provenance.json}"

    smoke_output="$(bash scripts/p18_smoke.sh 2>&1)"
    rc=$?
    printf '%s\n' "${smoke_output}"
    echo "P18_STEP_RC standalone-smoke=${rc}"
    [ "${rc}" -eq 0 ] || overall=1

    if check_batch_order "${P18_RUN_FILE}"; then
        echo "P18_STEP_RC batch-order=0"
    else
        echo "P18_STEP_RC batch-order=1"
        overall=1
    fi

    role_bin="$(printf '%s\n' "${smoke_output}" | sed -n 's/^P18_ROLE_BIN=//p' | tail -n 1)"
    if [ -n "${role_bin}" ] && [ -x "${role_bin}" ]; then
        echo "P18_ROLE_BIN=${role_bin}"
    else
        echo "P18_ROLE_BIN=missing"
        overall=1
    fi
    if [ -n "${role_bin}" ] && [ -e "${role_bin}" ] &&
        mtime_fresh "${role_bin}" "${GATE_START_EPOCH}"; then
        echo "P18_ROLE_BIN_FRESH=1"
    else
        echo "P18_ROLE_BIN_FRESH=0"
        overall=1
    fi
    if provenance_rust_ok "${provenance}"; then
        echo "P18_PROVENANCE_ROLES=daemon,obs,mgmt,infer"
    else
        echo "P18_PROVENANCE_ROLES=missing"
        overall=1
    fi
    if [ -f "${provenance}" ] && mtime_fresh "${provenance}" "${GATE_START_EPOCH}"; then
        echo "P18_PROVENANCE_FRESH=ok"
    else
        echo "P18_PROVENANCE_FRESH=stale"
        overall=1
    fi
}

# PLAN §Acceptance 三条收尾动作 (a)/(c); both logs are linux-gate artifacts.
closing_block() {
    local log rc
    log="$(attempt_log p18-closing-a)"
    {
        identity_lines
        bash scripts/write_not_proven.sh --phase p18 --check
    } >"${log}" 2>&1
    rc=$?
    echo "P18_CLOSING_A=${log}"
    echo "P18_STEP_RC not-proven-check=${rc}"
    [ "${rc}" -eq 0 ] || { cat "${log}" >&2; overall=1; }
    if [ "${rc}" -eq 0 ] && not_proven_fields_ok "${ARTIFACT}" out/not-proven-p18.json; then
        echo "P18_NOT_PROVEN_FIELDS=ok"
    else
        echo "P18_NOT_PROVEN_FIELDS=failed"
        overall=1
    fi

    log="$(attempt_log p18-closing-c)"
    {
        identity_lines
        bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p18
    } >"${log}" 2>&1
    rc=$?
    echo "P18_CLOSING_C=${log}"
    echo "P18_STEP_RC resolution-audit=${rc}"
    [ "${rc}" -eq 0 ] || { cat "${log}" >&2; overall=1; }
}

# --- final: two-segment rollback drill (§p18 回滚) --------------------------
# A revert of a delivery commit can collide with a later fix-up that touched the
# same p18 path and was already reverted above.  The resolution is deterministic
# and restricted to the p18 surface: take the reverted commit's parent side
# (stage 3) and record the decision; anything outside the whitelist stays red.
p18_rollback_path_allowed() {
    case "$1" in
        scripts/p18_gate.sh | scripts/p18_smoke.sh | scripts/record_phase_gate.sh | \
            scripts/motor-run | motor/_runtime_switch.py | \
            capabilities/runtime-dispatch.json | fixtures/MANIFEST.json | \
            fixtures/manifests/p18.json | PROGRESS.md | PLAN.md | \
            decisions/* | openspec/changes/mindie-motor-master/* | \
            crates/motor-coordinator-api/* | out/*)
            return 0
            ;;
    esac
    return 1
}

resolve_revert_conflicts() {
    local log="$1" sha="$2" unmerged="" outside="" path rewrite_ok=1
    unmerged="$(git status --porcelain | awk '/^(DD|AU|UD|UA|DU|AA|UU)/ {print $2}')"
    [ -n "${unmerged}" ] || return 1
    while IFS= read -r path; do
        [ -n "${path}" ] || continue
        if ! p18_rollback_path_allowed "${path}"; then
            outside="${outside} ${path}"
        fi
    done <<<"${unmerged}"
    if [ -n "${outside}" ]; then
        echo "CONFLICT_OUTSIDE_WHITELIST sha=${sha} paths=${outside# }" >>"${log}"
        return 1
    fi
    while IFS= read -r path; do
        [ -n "${path}" ] || continue
        if git cat-file -e ":3:${path}" 2>/dev/null; then
            git checkout --theirs -- "${path}" >/dev/null 2>&1 || rewrite_ok=0
            git add -- "${path}" >/dev/null 2>&1 || rewrite_ok=0
            echo "CONFLICT_RESOLVED sha=${sha} path=${path} strategy=theirs decision=decisions/r93-p18-final.md" \
                >>"${log}"
        elif git cat-file -e ":2:${path}" 2>/dev/null; then
            git add -- "${path}" >/dev/null 2>&1 || rewrite_ok=0
            echo "CONFLICT_RESOLVED sha=${sha} path=${path} strategy=ours decision=decisions/r93-p18-final.md" \
                >>"${log}"
        else
            git rm -q -f -- "${path}" >/dev/null 2>&1 || rewrite_ok=0
            echo "CONFLICT_RESOLVED sha=${sha} path=${path} strategy=remove decision=decisions/r93-p18-final.md" \
                >>"${log}"
        fi
    done <<<"${unmerged}"
    [ "${rewrite_ok}" -eq 1 ] || return 1
    GIT_EDITOR=true git -c user.name=p18-rollback -c user.email=p18-rollback@local \
        revert --continue >>"${log}" 2>&1
}

revert_commits() {
    local log="$1" sha rc=0
    shift
    for sha in "$@"; do
        git -c user.name=p18-rollback -c user.email=p18-rollback@local \
            revert --no-edit "${sha}" >>"${log}" 2>&1
        rc=$?
        if [ "${rc}" -ne 0 ]; then
            resolve_revert_conflicts "${log}" "${sha}"
            rc=$?
            if [ "${rc}" -ne 0 ]; then
                git revert --abort >/dev/null 2>&1 || true
                echo "REVERT_FAILED ${sha} revert_rc=${rc}" >>"${log}"
                return 1
            fi
        fi
        echo "REVERT_OK ${sha} revert_rc=0" >>"${log}"
    done
    return 0
}


rollback_segment() {
    local number="$1" commits="$2" on_disk="$3" base sha newest_first="" check_rc
    base="$(printf '%s\n' ${commits} | head -n1)"
    base="$(git rev-parse "${base}^")" || return 1
    for sha in ${commits}; do
        newest_first="${sha} ${newest_first}"
    done
    {
        identity_lines
        echo "P18_ROLLBACK_SEG${number}_BASE=${base}"
        echo "P18_ROLLBACK_SEG${number}_COMMITS=$(echo ${commits})"
    } >"${on_disk}"
    (
        cd "${ROLLBACK_WORKTREE}" || exit 1
        revert_commits "${on_disk}" ${newest_first} || exit 1
        CARGO_TARGET_DIR="${ROOT}/target" cargo check --workspace --locked >>"${on_disk}" 2>&1
        check_rc=$?
        echo "P18_ROLLBACK_SEG${number}_CHECK_RC=${check_rc}" >>"${on_disk}"
        exit "${check_rc}"
    )
}

rollback_main_predicate() {
    local on_disk rc=0
    on_disk="$1"
    {
        identity_lines
        echo "P18_ROLLBACK_HEAD=$(git rev-parse "${P18_LAST_DELIVERY}")"
    } >"${on_disk}"
    MOTOR_RUNTIME_COORDINATOR=python MOTOR_RUNTIME_COORDINATOR_ROLE=python \
        MOTOR_RUNTIME_STRICT=1 MOTOR_TEST_NO_INSTALL=1 PYTHONPATH="$PWD" \
        "${PYTHON_BIN}" -c 'from motor import _runtime_switch as s; s.write_provenance("out/runtime_provenance_rollback.json")' \
        >>"${on_disk}" 2>&1 || rc=1
    if [ "${rc}" -eq 0 ] && "${PYTHON_BIN}" -I - >>"${on_disk}" 2>&1 <<'PY'
import json

document = json.load(open("out/runtime_provenance_rollback.json", encoding="utf-8"))
coordinator = document["components"]["coordinator"]
roles = coordinator["roles"]
assert coordinator["actual"] == "python", coordinator
for role in ("daemon", "obs", "mgmt", "infer"):
    assert roles[role]["actual"] == "python", roles[role]
PY
    then
        for role in daemon obs mgmt infer; do
            echo "P18_ROLLBACK_ROLE_${role}=python" >>"${on_disk}"
        done
        echo "P18_ROLLBACK_MAIN=0" >>"${on_disk}"
    else
        echo "P18_ROLLBACK_MAIN=failed" >>"${on_disk}"
        return 1
    fi
}

rollback_block() {
    local seg1 seg2 main scratch
    seg1="$(attempt_log p18-rollback-seg1)"
    seg2="$(attempt_log p18-rollback-seg2)"
    main="$(attempt_log p18-rollback-main)"
    scratch="$(mktemp -d "${TMPDIR:-/tmp}/p18-rollback.XXXXXX")" || return 1
    if ! git worktree add --detach "${scratch}" HEAD >/dev/null 2>&1; then
        rm -rf "${scratch}"
        echo "P18_STEP_RC rollback-drill=1"
        echo "P18_ROLLBACK_MAIN=failed"
        overall=1
        return 1
    fi
    ROLLBACK_WORKTREE="${scratch}"
    # Batch B (newest) first: reverting it restores the batch A tip so the
    # batch A reverts apply without touching later non-product commits.
    rollback_segment 2 "${P18_BATCH_B_COMMITS}" "${ROOT}/${seg2}"
    local seg2_rc=$?
    rollback_segment 1 "${P18_SEG1_COMMITS}" "${ROOT}/${seg1}"
    local seg1_rc=$?
    cd "${ROOT}" || true
    git worktree remove --force "${scratch}" >/dev/null 2>&1 || rm -rf "${scratch}"
    unset ROLLBACK_WORKTREE
    rollback_main_predicate "${ROOT}/${main}" || overall=1
    if rollback_final_ok "${ROOT}/${main}" "${ROOT}/${seg1}" "${ROOT}/${seg2}" "${P18_LAST_DELIVERY}"; then
        echo "P18_STEP_RC rollback-drill=0"
    else
        echo "P18_STEP_RC rollback-drill=1"
        overall=1
    fi
    [ "${seg1_rc}" -eq 0 ] || overall=1
    [ "${seg2_rc}" -eq 0 ] || overall=1
    echo "P18_ROLLBACK_SEG1_LOG=${seg1}"
    echo "P18_ROLLBACK_SEG2_LOG=${seg2}"
    echo "P18_ROLLBACK_MAIN_LOG=${main}"
    cat "${ROOT}/${main}"
}

# --- batch-order predicate --------------------------------------------------
check_batch_order() {
    local run_file="$1" tree_ref="${2:-}" log sha source_head snapshot_tree \
        snapshot_sha product_tree tree
    if [ ! -f "${run_file}" ]; then
        echo "P18_BATCH_A_BINDING=missing-evidence"
        return 1
    fi
    log="$("${PYTHON_BIN}" -I - "${run_file}" log <<'PY'
import json
import sys
print(json.load(open(sys.argv[1], encoding="utf-8")).get("log") or "")
PY
)"
    sha="$("${PYTHON_BIN}" -I - "${run_file}" sha256 <<'PY'
import json
import sys
print(json.load(open(sys.argv[1], encoding="utf-8")).get("sha256") or "")
PY
)"
    source_head="$("${PYTHON_BIN}" -I - "${run_file}" source_head <<'PY'
import json
import sys
print(json.load(open(sys.argv[1], encoding="utf-8")).get("source_head") or "")
PY
)"
    snapshot_tree="$("${PYTHON_BIN}" -I - "${run_file}" snapshot_tree <<'PY'
import json
import sys
print(json.load(open(sys.argv[1], encoding="utf-8")).get("snapshot_tree") or "")
PY
)"
    snapshot_sha="$("${PYTHON_BIN}" -I - "${run_file}" snapshot_sha <<'PY'
import json
import sys
print(json.load(open(sys.argv[1], encoding="utf-8")).get("snapshot_sha") or "")
PY
)"
    product_tree="$("${PYTHON_BIN}" -I - "${run_file}" product_tree <<'PY'
import json
import sys
print(json.load(open(sys.argv[1], encoding="utf-8")).get("product_tree") or "")
PY
)"
    if [ -z "${log}" ] || [ ! -f "${log}" ] || [ -z "${sha}" ] ||
        [ -z "${source_head}" ] || [ -z "${snapshot_tree}" ] ||
        [ -z "${snapshot_sha}" ] || [ -z "${product_tree}" ]; then
        echo "P18_BATCH_A_BINDING=missing-evidence"
        return 1
    fi
    if [ "$(sha256sum "${log}" | awk '{print $1}')" != "${sha}" ]; then
        echo "P18_BATCH_A_BINDING=failed"
        return 1
    fi
    # R92 plan-audit GA-3: the batch A evidence must be a committed artefact,
    # not an untracked out/ file only this working tree can see.
    if ! git ls-files --error-unmatch "${log}" >/dev/null 2>&1 ||
        ! git ls-files --error-unmatch "${run_file}" >/dev/null 2>&1; then
        echo "P18_BATCH_A_BINDING=failed evidence not tracked"
        return 1
    fi
    if ! grep -qx 'P18_IDENTITY_BASIS=snapshot' "${log}" ||
        ! grep -qx 'P18_GATE_OVERALL_RC=0' "${log}"; then
        echo "P18_BATCH_A_BINDING=failed"
        return 1
    fi
    # Hard prerequisite (PLAN §p18 细节): batch A's five named targets, the
    # crate-level orphan count and the infer-row provenance must all be green.
    if ! list_set_ok "${log}"; then
        echo "P18_BATCH_A_BINDING=failed missing P18_LIST set"
        return 1
    fi
    local target
    for target in ${P18_TARGETS}; do
        if ! grep -qx "P18_STEP_RC ${target}=0" "${log}"; then
            echo "P18_BATCH_A_BINDING=failed ${target}"
            return 1
        fi
    done
    if ! grep -qx 'P18_STEP_RC crate-tests=0' "${log}" ||
        ! grep -Eq '^P18_CRATE_TESTS=[1-9][0-9]*$' "${log}" ||
        ! grep -qx 'P18_STEP_RC orphan-ppid=0' "${log}" ||
        ! grep -Eq '^P18_ORPHAN_LIST=[1-9][0-9]*$' "${log}" ||
        ! grep -qx 'P18_PROVENANCE_BATCH_A=ok' "${log}"; then
        echo "P18_BATCH_A_BINDING=failed crate/orphan/provenance"
        return 1
    fi
    if [ -z "${tree_ref}" ]; then
        if git log -1 --format=%s | grep -q '^rb-gate-sync '; then
            tree_ref="$(git rev-parse HEAD^)"
        else
            tree_ref="$(git rev-parse HEAD)"
        fi
    fi
    if ! git cat-file -e "${source_head}^{commit}" 2>/dev/null; then
        echo "P18_BATCH_A_BINDING=failed"
        return 1
    fi
    if ! git cat-file -e "${snapshot_sha}^{commit}" 2>/dev/null; then
        echo "P18_BATCH_A_BINDING=failed"
        return 1
    fi
    if ! git merge-base --is-ancestor "${source_head}" "${tree_ref}" 2>/dev/null; then
        echo "P18_BATCH_A_BINDING=failed"
        return 1
    fi
    # PLAN §执行面: the product subtree must be reproducible from the batch A
    # source head.  The snapshot tree may differ outside the product paths
    # (untracked out/*.out evidence is part of the linux-gate snapshot).
    if [ "$(product_tree_digest "${source_head}")" != "${product_tree}" ]; then
        echo "P18_BATCH_A_BINDING=failed"
        return 1
    fi
    if ! git diff --quiet "${source_head}" "${snapshot_sha}" -- \
        "${P18_PRODUCT_PATHS[@]}" 2>/dev/null; then
        echo "P18_BATCH_A_BINDING=failed"
        return 1
    fi
    echo "P18_BATCH_A_SOURCE_HEAD=${source_head}"
    echo "P18_BATCH_A_PRODUCT_TREE=${product_tree}"
    echo "P18_BATCH_A_EVIDENCE=${log}@sha256:${sha}"
    echo "P18_BATCH_A_EVIDENCE_TRACKED=1"
    # Re-emit the batch A id markers so the final record carries them even when
    # it re-runs the batch-order predicate instead of the batch A artifact.
    sed -nE 's/^(P18_LIST [A-Za-z0-9_]+=[1-9][0-9]*|P18_STEP_RC (crate-tests|orphan-ppid|process_topology|reuseport|role_shm|shutdown_order|restart_rate_limit)=0|P18_CRATE_TESTS=[1-9][0-9]*|P18_ORPHAN_LIST=[1-9][0-9]*)$/\1/p' \
        "${log}"
    echo "P18_PROVENANCE_BATCH_A=ok"
    return 0
}

# --- hermetic selftest ------------------------------------------------------
selftest() {
    local tmp rc=0
    tmp="$(mktemp -d)"

    # N1: exact-5 list set; missing / extra / zero count are rejected.
    {
        for target in ${P18_TARGETS_TEXT}; do
            printf 'P18_LIST %s=2\nP18_STEP_RC %s=0\n' "${target}" "${target}"
        done
    } >"${tmp}/list-good.log"
    grep -v 'restart_rate_limit' "${tmp}/list-good.log" >"${tmp}/list-missing.log"
    cp "${tmp}/list-good.log" "${tmp}/list-extra.log"
    printf 'P18_LIST legacy=1\n' >>"${tmp}/list-extra.log"
    sed 's/^P18_LIST reuseport=2$/P18_LIST reuseport=0/' \
        "${tmp}/list-good.log" >"${tmp}/list-zero.log"
    if list_set_ok "${tmp}/list-good.log"; then
        echo "P18_SELFTEST_LIST_GOOD=ok"
    else
        echo "P18_SELFTEST_LIST_GOOD=failed"
        rc=1
    fi
    if list_set_ok "${tmp}/list-missing.log" ||
        list_set_ok "${tmp}/list-extra.log" ||
        list_set_ok "${tmp}/list-zero.log"; then
        echo "P18_SELFTEST_LIST_BAD=failed wrong target set accepted"
        rc=1
    else
        echo "P18_SELFTEST_LIST_BAD=ok"
    fi

    # N2: four-role provenance — batch A is infer=rust and three python rows.
    "${PYTHON_BIN}" -I - "${tmp}/prov-a.json" <<'PY'
import json
import sys

def row(actual, sha):
    return {"actual": actual, "degraded": False, "binary_sha256": sha}

document = {
    "schema": 1,
    "components": {
        "coordinator": {
            "actual": "python",
            "degraded": False,
            "binary_sha256": None,
            "roles": {
                "daemon": row("python", None),
                "obs": row("python", None),
                "mgmt": row("python", None),
                "infer": row("rust", "a" * 64),
            },
        }
    },
    "skips": [],
}
json.dump(document, open(sys.argv[1], "w", encoding="utf-8"))
PY
    "${PYTHON_BIN}" -I - "${tmp}/prov-a.json" "${tmp}/prov-a-daemon.json" <<'PY'
import json
import sys

document = json.load(open(sys.argv[1], encoding="utf-8"))
document["components"]["coordinator"]["roles"]["daemon"]["actual"] = "rust"
json.dump(document, open(sys.argv[2], "w", encoding="utf-8"))
PY
    if provenance_batch_a_ok "${tmp}/prov-a.json"; then
        echo "P18_SELFTEST_PROVENANCE_BATCH_A=ok"
    else
        echo "P18_SELFTEST_PROVENANCE_BATCH_A=failed"
        rc=1
    fi
    if provenance_batch_a_ok "${tmp}/prov-a-daemon.json"; then
        echo "P18_SELFTEST_PROVENANCE_BATCH_A_DAEMON=failed daemon=rust accepted"
        rc=1
    else
        echo "P18_SELFTEST_PROVENANCE_BATCH_A_DAEMON=ok"
    fi
    if provenance_batch_a_ok "${tmp}/prov-missing.json"; then
        echo "P18_SELFTEST_PROVENANCE_BATCH_A_MISSING=failed missing file accepted"
        rc=1
    else
        echo "P18_SELFTEST_PROVENANCE_BATCH_A_MISSING=ok"
    fi

    # N3: standalone smoke marker set.
    cat >"${tmp}/smoke-good.log" <<'EOF'
P18_SMOKE_RC=0
P18_SMOKE_REQS=3
P18_SMOKE_ROUTES=9
P18_SMOKE_PIDS=5
P18_SMOKE_ROLES=daemon=1,obs=1,mgmt=1,infer=2
P18_SMOKE_EXE=motor-coordinator
P18_SMOKE_MODEL=motor-p18-fake
P18_NO_PYTHON_COORDINATOR=1
P18_DAEMON_EXE=motor-coordinator
P18_INFER_501=
EOF
    grep -v '^P18_NO_PYTHON_COORDINATOR=1$' "${tmp}/smoke-good.log" >"${tmp}/smoke-python.log"
    sed 's/^P18_SMOKE_REQS=3$/P18_SMOKE_REQS=0/' "${tmp}/smoke-good.log" >"${tmp}/smoke-zero.log"
    sed 's/^P18_SMOKE_PIDS=5$/P18_SMOKE_PIDS=4/' "${tmp}/smoke-good.log" >"${tmp}/smoke-understrength.log"
    if smoke_markers_ok "${tmp}/smoke-good.log"; then
        echo "P18_SELFTEST_SMOKE_GREEN=ok"
    else
        echo "P18_SELFTEST_SMOKE_GREEN=failed"
        rc=1
    fi
    if smoke_markers_ok "${tmp}/smoke-python.log" ||
        smoke_markers_ok "${tmp}/smoke-zero.log" ||
        smoke_markers_ok "${tmp}/smoke-understrength.log"; then
        echo "P18_SELFTEST_SMOKE_BAD=failed incomplete smoke accepted"
        rc=1
    else
        echo "P18_SELFTEST_SMOKE_BAD=ok"
    fi

    # N4: s2 rollback shape — two segment logs, main predicate and four python
    # role rows.
    printf 'P18_ROLLBACK_SEG1_CHECK_RC=0\nREVERT_OK aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa revert_rc=0\n' \
        >"${tmp}/seg1.log"
    printf 'P18_ROLLBACK_SEG2_CHECK_RC=0\nREVERT_OK bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb revert_rc=0\n' \
        >"${tmp}/seg2.log"
    cat >"${tmp}/main.log" <<EOF
P18_ROLLBACK_MAIN=0
P18_ROLLBACK_HEAD=1111111111111111111111111111111111111111
P18_ROLLBACK_ROLE_daemon=python
P18_ROLLBACK_ROLE_obs=python
P18_ROLLBACK_ROLE_mgmt=python
P18_ROLLBACK_ROLE_infer=python
EOF
    if rollback_s2_ok "${tmp}/main.log" "a:${tmp}/seg1.log,b:${tmp}/seg2.log"; then
        echo "P18_SELFTEST_ROLLBACK_S2=ok"
    else
        echo "P18_SELFTEST_ROLLBACK_S2=failed"
        rc=1
    fi
    if rollback_s2_ok "${tmp}/main.log" "a:${tmp}/seg1.log"; then
        echo "P18_SELFTEST_ROLLBACK_S1=failed single segment accepted"
        rc=1
    else
        echo "P18_SELFTEST_ROLLBACK_S1=ok"
    fi
    sed 's/^P18_ROLLBACK_ROLE_infer=python$//' "${tmp}/main.log" >"${tmp}/main-missing.log"
    if rollback_s2_ok "${tmp}/main-missing.log" "a:${tmp}/seg1.log,b:${tmp}/seg2.log"; then
        echo "P18_SELFTEST_ROLLBACK_ROLES=failed missing role row accepted"
        rc=1
    else
        echo "P18_SELFTEST_ROLLBACK_ROLES=ok"
    fi

    # N4b: the final record's per-segment predicate — base must not be a
    # reverted sha, every commit needs its own revert_rc=0, the main log must
    # carry P18_ROLLBACK_MAIN=0, and P18_ROLLBACK_HEAD must equal commits[-1].
    local head first_a
    head="dddddddddddddddddddddddddddddddddddddddd"
    {
        echo "P18_ROLLBACK_SEG1_BASE=9999999999999999999999999999999999999999"
        echo "P18_ROLLBACK_SEG1_COMMITS=$(echo ${P18_SEG1_COMMITS})"
        echo "P18_ROLLBACK_SEG1_CHECK_RC=0"
        for sha in ${P18_SEG1_COMMITS}; do
            echo "REVERT_OK ${sha} revert_rc=0"
        done
    } >"${tmp}/seg1-final.log"
    {
        echo "P18_ROLLBACK_SEG2_BASE=8888888888888888888888888888888888888888"
        echo "P18_ROLLBACK_SEG2_COMMITS=$(echo ${P18_BATCH_B_COMMITS})"
        echo "P18_ROLLBACK_SEG2_CHECK_RC=0"
        for sha in ${P18_BATCH_B_COMMITS}; do
            echo "REVERT_OK ${sha} revert_rc=0"
        done
    } >"${tmp}/seg2-final.log"
    printf 'P18_ROLLBACK_MAIN=0\nP18_ROLLBACK_HEAD=%s\nP18_ROLLBACK_ROLE_daemon=python\nP18_ROLLBACK_ROLE_obs=python\nP18_ROLLBACK_ROLE_mgmt=python\nP18_ROLLBACK_ROLE_infer=python\n' \
        "${head}" >"${tmp}/main-final.log"
    if rollback_final_ok "${tmp}/main-final.log" "${tmp}/seg1-final.log" \
        "${tmp}/seg2-final.log" "${head}"; then
        echo "P18_SELFTEST_ROLLBACK_FINAL=ok"
    else
        echo "P18_SELFTEST_ROLLBACK_FINAL=failed"
        rc=1
    fi
    sed 's/^P18_ROLLBACK_SEG1_BASE=.*$/P18_ROLLBACK_SEG1_BASE=cda213cc/' \
        "${tmp}/seg1-final.log" >"${tmp}/seg1-base-self.log"
    local first_a
    first_a="$(printf '%s\n' ${P18_SEG1_COMMITS} | head -n1)"
    grep -v "REVERT_OK ${first_a} revert_rc=0" "${tmp}/seg1-final.log" \
        >"${tmp}/seg1-missing.log"
    grep -v '^P18_ROLLBACK_MAIN=0$' "${tmp}/main-final.log" >"${tmp}/main-nomain.log"
    if rollback_final_ok "${tmp}/main-final.log" "${tmp}/seg1-base-self.log" \
        "${tmp}/seg2-final.log" "${head}" ||
        rollback_final_ok "${tmp}/main-final.log" "${tmp}/seg1-missing.log" \
            "${tmp}/seg2-final.log" "${head}" ||
        rollback_final_ok "${tmp}/main-nomain.log" "${tmp}/seg1-final.log" \
            "${tmp}/seg2-final.log" "${head}" ||
        rollback_final_ok "${tmp}/main-final.log" "${tmp}/seg1-final.log" \
            "${tmp}/seg2-final.log" "ffffffffffffffffffffffffffffffffffffffff"; then
        echo "P18_SELFTEST_ROLLBACK_FINAL_BAD=failed invalid s2 accepted"
        rc=1
    else
        echo "P18_SELFTEST_ROLLBACK_FINAL_BAD=ok"
    fi

    # N5: reviewer item — the retired placeholders must not reappear in the
    # wrapper or the fixture table.
    if grep -q '<fake-model>\|<fixed-p>\|<fixed-d>' "${P18_FIXTURE}" 2>/dev/null; then
        echo "P18_SELFTEST_PLACEHOLDERS=failed"
        rc=1
    else
        echo "P18_SELFTEST_PLACEHOLDERS=ok"
    fi

    # N6: four-role provenance — every row rust with a digest; one python row
    # or a missing digest is rejected (PLAN §p18 细节 反例).
    "${PYTHON_BIN}" -I - "${tmp}/prov-rust.json" <<'PY'
import json
import sys

row = {"actual": "rust", "degraded": False, "binary_sha256": "c" * 64}
document = {
    "schema": 1,
    "components": {
        "coordinator": {
            "actual": "rust",
            "degraded": False,
            "binary_sha256": "c" * 64,
            "roles": {role: dict(row) for role in ("daemon", "obs", "mgmt", "infer")},
        }
    },
    "skips": [],
}
json.dump(document, open(sys.argv[1], "w", encoding="utf-8"))
PY
    "${PYTHON_BIN}" -I - "${tmp}/prov-rust.json" "${tmp}/prov-rust-python.json" \
        "${tmp}/prov-rust-nodigest.json" <<'PY'
import copy
import json
import sys

source, python_path, nodigest_path = sys.argv[1:4]
document = json.load(open(source, encoding="utf-8"))
python_row = copy.deepcopy(document)
python_row["components"]["coordinator"]["roles"]["infer"]["actual"] = "python"
json.dump(python_row, open(python_path, "w", encoding="utf-8"))
nodigest_row = copy.deepcopy(document)
nodigest_row["components"]["coordinator"]["roles"]["obs"]["binary_sha256"] = None
json.dump(nodigest_row, open(nodigest_path, "w", encoding="utf-8"))
PY
    if provenance_rust_ok "${tmp}/prov-rust.json"; then
        echo "P18_SELFTEST_PROVENANCE_RUST=ok"
    else
        echo "P18_SELFTEST_PROVENANCE_RUST=failed"
        rc=1
    fi
    if provenance_rust_ok "${tmp}/prov-rust-python.json" ||
        provenance_rust_ok "${tmp}/prov-rust-nodigest.json"; then
        echo "P18_SELFTEST_PROVENANCE_RUST_BAD=failed non-rust row accepted"
        rc=1
    else
        echo "P18_SELFTEST_PROVENANCE_RUST_BAD=ok"
    fi

    # N7: freshness — a stamp older than the gate start is stale.
    touch -d '2000-01-01T00:00:00Z' "${tmp}/stale.bin" 2>/dev/null ||
        touch -t 200001010000 "${tmp}/stale.bin"
    touch "${tmp}/fresh.bin"
    if mtime_fresh "${tmp}/fresh.bin" "$(date +%s)" &&
        ! mtime_fresh "${tmp}/stale.bin" "$(date +%s)"; then
        echo "P18_SELFTEST_FRESHNESS=ok"
    else
        echo "P18_SELFTEST_FRESHNESS=failed"
        rc=1
    fi

    # N8: not-proven fields — the smoke method:path set equals the union of the
    # open items' missing[], and rerun_predicate is non-empty (R92 GA-4/AC-09).
    printf 'P18_INFER_501=POST:/v1/responses\n' >"${tmp}/np-smoke.log"
    printf 'P18_INFER_501=POST:/v1/responses,POST:/v1/extra\n' >"${tmp}/np-smoke-extra.log"
    "${PYTHON_BIN}" -I - "${tmp}/np-good.json" "${tmp}/np-nomissing.json" \
        "${tmp}/np-mismatch.json" <<'PY'
import copy
import json
import sys

good, no_missing, mismatch = sys.argv[1:4]
document = {
    "phase": "p18",
    "items": [
        {
            "id": "x",
            "phase": "p18",
            "item": "POST /v1/responses returns 501",
            "closeable_by": "phase",
            "close_by_phase": "p21",
            "owner": "p21",
            "hardware_case_id": None,
            "status": "open",
            "evidence": "command: true",
            "missing": ["POST:/v1/responses"],
            "rerun_predicate": "bash workflow/linux-gate.sh --exec scripts/p21_gate.sh",
        }
    ],
}
json.dump(document, open(good, "w", encoding="utf-8"))
without = copy.deepcopy(document)
del without["items"][0]["missing"]
json.dump(without, open(no_missing, "w", encoding="utf-8"))
wrong = copy.deepcopy(document)
wrong["items"][0]["missing"] = ["POST:/v1/other"]
json.dump(wrong, open(mismatch, "w", encoding="utf-8"))
PY
    if not_proven_fields_ok "${tmp}/np-smoke.log" "${tmp}/np-good.json" &&
        ! not_proven_fields_ok "${tmp}/np-smoke-extra.log" "${tmp}/np-good.json" &&
        ! not_proven_fields_ok "${tmp}/np-smoke.log" "${tmp}/np-nomissing.json" &&
        ! not_proven_fields_ok "${tmp}/np-smoke.log" "${tmp}/np-mismatch.json"; then
        echo "P18_SELFTEST_NOT_PROVEN_FIELDS=ok"
    else
        echo "P18_SELFTEST_NOT_PROVEN_FIELDS=failed"
        rc=1
    fi

    rm -rf "${tmp}"
    echo "P18_SELFTEST_RC=${rc}"
    return "${rc}"
}

# --- modes ------------------------------------------------------------------
GATE_START_EPOCH="$(date +%s)"
STARTED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
export MOTOR_RUNTIME_CONTROLLER=python
export MOTOR_RUNTIME_NODEMANAGER=python
export MOTOR_RUNTIME_DEPLOYER=python
export MOTOR_TEST_NO_INSTALL=1
overall=0

case "${MODE}" in
    selftest)
        selftest
        exit $?
        ;;
    check-batch-order)
        check_batch_order "${RUN_FILE_ARG}" "${TREE_REF_ARG}"
        exit $?
        ;;
    batch-a)
        rm -f "${P18_RUN_FILE}"
        ARTIFACT="$(attempt_log p18-batch-a)"
        exec 3>&1
        exec >"${ARTIFACT}" 2>&1
        identity_lines
        P18_BASIS="$(identity_basis)"
        echo "P18_IDENTITY_BASIS=${P18_BASIS}"
        [ "${P18_BASIS}" = "snapshot" ] || overall=1
        echo "P18_ENV MOTOR_RUNTIME_COORDINATOR=rust MOTOR_RUNTIME_STRICT=1 MOTOR_RUNTIME_COORDINATOR_ROLE=infer MOTOR_TEST_NO_INSTALL=1 ROLE=infer"
        role_build
        batch_targets
        crate_tests
        orphan_list
        provenance_batch_a
        fixtures_block
        batch_source_head="$(identity_value source_head)"
        batch_snapshot_tree="$(identity_value snapshot_tree)"
        batch_snapshot_sha="$(identity_value snapshot_sha)"
        batch_product_tree="$(product_tree_digest "${batch_source_head}")"
        batch_clean=0
        if [ -z "${batch_source_head}" ] || [ -z "${batch_snapshot_sha}" ] || \
            [ -z "${batch_product_tree}" ]; then
            overall=1
        fi
        if git diff --quiet "${batch_source_head}" "${batch_snapshot_sha}" -- \
            "${P18_PRODUCT_PATHS[@]}"; then
            batch_clean=1
        else
            overall=1
        fi
        echo "P18_BATCH_A_SOURCE_HEAD=${batch_source_head}"
        echo "P18_BATCH_A_PRODUCT_TREE=${batch_product_tree}"
        echo "P18_BATCH_A_PRODUCT_TREE_CLEAN=${batch_clean}"
        echo "P18_GATE_OVERALL_RC=${overall}"
        exec 1>&3 2>&3
        if [ "${overall}" -eq 0 ]; then
            sha="$(sha256sum "${ARTIFACT}" | awk '{print $1}')"
            "${PYTHON_BIN}" -I - "${P18_RUN_FILE}" "${STARTED_AT}" "${ARTIFACT}" \
                "${sha}" "${batch_source_head}" "${batch_snapshot_tree}" \
                "${batch_snapshot_sha}" "${batch_product_tree}" "${batch_clean}" <<'PY'
import json
import sys

(path, started_at, log, digest, source_head, snapshot_tree, snapshot_sha,
 product_tree, product_tree_clean) = sys.argv[1:10]
with open(path, "w", encoding="utf-8", newline="\n") as handle:
    json.dump(
        {
            "started_at": started_at,
            "log": log,
            "sha256": digest,
            "source_head": source_head,
            "snapshot_tree": snapshot_tree,
            "snapshot_sha": snapshot_sha,
            "product_tree": product_tree,
            "product_tree_clean": str(product_tree_clean),
        },
        handle,
        indent=2,
        sort_keys=True,
    )
    handle.write("\n")
PY
        fi
        cat "${ARTIFACT}"
        exit "${overall}"
        ;;
    batch-b)
        ARTIFACT="$(attempt_log p18-batch-b)"
        exec 3>&1
        exec >"${ARTIFACT}" 2>&1
        identity_lines
        P18_BASIS="$(identity_basis)"
        echo "P18_IDENTITY_BASIS=${P18_BASIS}"
        [ "${P18_BASIS}" = "snapshot" ] || overall=1
        batch_b_block
        closing_block
        echo "P18_GATE_OVERALL_RC=${overall}"
        exec 1>&3 2>&3
        cat "${ARTIFACT}"
        exit "${overall}"
        ;;
    final)
        # PLAN §p18 细节: assemble all 16 markers in one run — named targets,
        # crate tests, orphan list, fixtures manifest, daemon takeover, smoke,
        # four-role provenance, closing (a)/(c), selftest and the s2 rollback —
        # and only then let the caller record out/gate-p18.json.
        ARTIFACT="$(attempt_log p18-final)"
        exec 3>&1
        exec >"${ARTIFACT}" 2>&1
        identity_lines
        P18_BASIS="$(identity_basis)"
        echo "P18_IDENTITY_BASIS=${P18_BASIS}"
        [ "${P18_BASIS}" = "snapshot" ] || overall=1
        echo "P18_ENV MOTOR_RUNTIME_COORDINATOR=rust MOTOR_RUNTIME_STRICT=1 MOTOR_RUNTIME_COORDINATOR_ROLE=daemon MOTOR_TEST_NO_INSTALL=1 ROLE=daemon"
        selftest || overall=1
        role_build
        batch_targets
        crate_tests
        orphan_list
        fixtures_block
        batch_b_block
        closing_block
        rollback_block
        echo "P18_GATE_OVERALL_RC=${overall}"
        exec 1>&3 2>&1
        cat "${ARTIFACT}"
        exit "${overall}"
        ;;

esac

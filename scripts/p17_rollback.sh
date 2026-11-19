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
# p17 rollback producer (PLAN §p17 细节, 81st revision).
#
#   bash scripts/p17_rollback.sh --segment 1   # batch B delivery shas
#   bash scripts/p17_rollback.sh --segment 2   # batch A product + wheel fix-up
#   bash scripts/p17_rollback.sh --main
#   bash scripts/p17_rollback.sh --selftest
#
# `--segment N` reverts one delivery batch newest-first in a detached worktree
# whose base is a synthetic child of the batch tip: the base is a real 40-hex
# commit with the tip's tree but it is never equal to a reverted sha (R78-7).
# The synthetic base is a *drill* base only; the gate JSON records the real
# ancestor base (seg1 = e168f15c, seg2 = 18180b78).  Every revert prints
# `REVERT_OK <40hex> revert_rc=0` and the log lands in
# `out/p17-rollback-seg<N>.attempt<M>.log` with a leading
# `P17_ROLLBACK_SEG<N>_BASE=<40hex>` and `P17_ROLLBACK_SEG<N>_TIP_TREE=<tree>`.
#
# `--main` runs on the fully reverted tree only. It asserts the p17 surface is
# gone (crate/member/lock/named targets/contract dirs/bins), `cargo check
# --workspace --locked` and the upstream crate tests are green, and a python-mode
# run over the pre-existing `tests/config tests/common` (plus the pre-existing
# provenance contract) reports four role rows `actual=="python"`. It never
# restores or overlays the p17 contract directories (R81-8).
#
# The pinned lists are literal, newest-first. `P17_REVERT_COMMITS` overrides the
# full list for drills.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1
mkdir -p out

# Literal, newest first (PLAN §p17 细节 / R81-8). Never derive this from
# `git log --diff-filter=...`.
P17_BATCH_A_COMMITS="${P17_BATCH_A_COMMITS:-e168f15cda70f4f6d4b0265b79d79575bb90acf3 e8c064007d731d6791843038a325f75f8f689fdf}"
P17_BATCH_B_COMMITS="${P17_BATCH_B_COMMITS:-0438f5b22f767d2b18ec94bfa3a52ac1e6301ec2}"
P17_PINNED_COMMITS="${P17_BATCH_B_COMMITS} ${P17_BATCH_A_COMMITS}"
P17_REVERT_COMMITS_ENV="${P17_REVERT_COMMITS:-}"
P17_REVERT_COMMITS="${P17_REVERT_COMMITS:-${P17_PINNED_COMMITS}}"
P17_REVERT_COMMITS="${P17_REVERT_COMMITS# }"
P17_HEAD_BASE="${P17_HEAD_BASE:-}"

PYTHON_BIN="${MOTOR_INTEROP_PYTHON:-python3}"
VENV="/srv/workspace/mindie-motor-gate/venv311"
if [ -z "${MOTOR_INTEROP_PYTHON:-}" ] && [ -x "${VENV}/bin/python3" ]; then
    PYTHON_BIN="${VENV}/bin/python3"
    export PATH="${VENV}/bin:${PATH}"
fi
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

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

normalize_sha() {
    local raw="$1" full
    [ -n "${raw}" ] || return 1
    full="$(git rev-parse --verify "${raw}^{commit}" 2>/dev/null)" || return 1
    printf '%s' "${full}" | grep -Eq '^[0-9a-f]{40}$' || return 1
    printf '%s\n' "${full}"
}

normalize_commits() {
    local out="" raw full
    for raw in "$@"; do
        [ -n "${raw}" ] || continue
        full="$(normalize_sha "${raw}")" || return 1
        out="${out} ${full}"
    done
    out="${out# }"
    [ -n "${out}" ] || return 1
    printf '%s\n' "${out}"
}

synthetic_base() {
    local tip="$1" message="$2" base
    base="$(git commit-tree "${tip}^{tree}" -p "${tip}" -m "${message}" 2>/dev/null)" || return 1
    printf '%s' "${base}" | grep -Eq '^[0-9a-f]{40}$' || return 1
    printf '%s\n' "${base}"
}

base_not_reverted() {
    local base="$1" sha
    shift
    for sha in "$@"; do
        [ "${base}" = "${sha}" ] && return 1
    done
    return 0
}

revert_all() {
    local log="$1" sha rc overall=0
    shift
    for sha in "$@"; do
        [ -n "${sha}" ] || continue
        git -c user.name=p17-rollback -c user.email=p17-rollback@local \
            revert --no-edit "${sha}" >>"${log}" 2>&1
        rc=$?
        if [ "${rc}" -ne 0 ]; then
            # R52-2 deterministic resolution, restricted to p17 gate-script
            # additions. The pin-update fix-up edits scripts/p17_rollback.sh
            # after the batch commit that added it, so reverting the batch
            # commit is a delete/modify conflict on a gate-script-only path
            # (no product code). Resolve by taking the delete side and record
            # the decision; anything outside the whitelist stays a failure.
            #
            # 86th revision: fixtures/MANIFEST.json is a *registry* product
            # path whose p17 shard entry is added by the batch and repaired by
            # the R86 LF fix.  Reverting the batch must drop that shard entry;
            # resolve it deterministically from the "ours" stage, keeping every
            # other shard untouched.
            local unmerged outside="" script_paths="" manifest_paths=""
            unmerged="$(git status --porcelain | awk '/^(DD|AU|UD|UA|DU|AA|UU)/ {print $2}')"
            while IFS= read -r path; do
                [ -n "${path}" ] || continue
                case "${path}" in
                    scripts/p17_gate.sh|scripts/p17_rollback.sh|scripts/role_supervision_drill.sh)
                        script_paths="${script_paths} ${path}" ;;
                    fixtures/MANIFEST.json)
                        manifest_paths="${manifest_paths} ${path}" ;;
                    *) outside="${outside} ${path}" ;;
                esac
            done <<<"${unmerged}"
            if [ -n "${unmerged}" ] && [ -z "${outside}" ]; then
                local path resolve_ok=1
                for path in ${script_paths}; do
                    git rm -q -f "${path}" || true
                    echo "CONFLICT_RESOLVED ${path} decision=r81-p17-gate-script-only" \
                        | tee -a "${log}"
                done
                for path in ${manifest_paths}; do
                    "${PYTHON_BIN}" -I - "${path}" >>"${log}" 2>&1 <<'PY'
import json
import subprocess
import sys

path = sys.argv[1]
raw = subprocess.run(
    ["git", "show", ":2:%s" % path], capture_output=True, check=False
)
if raw.returncode != 0:
    raw = subprocess.run(
        ["git", "show", ":3:%s" % path], capture_output=True, check=False
    )
if raw.returncode != 0:
    raise SystemExit(1)
document = json.loads(raw.stdout.decode("utf-8"))
document["shards"] = [
    shard for shard in document.get("shards", [])
    if not (
        str(shard.get("phase")) == "p17"
        or str(shard.get("path")) == "manifests/p17.json"
    )
]
with open(path, "w", encoding="utf-8", newline="\n") as handle:
    handle.write(json.dumps(document, indent=2, ensure_ascii=False) + "\n")
PY
                    if [ $? -ne 0 ]; then
                        echo "CONFLICT_RESOLVE_FAILED ${path}" | tee -a "${log}"
                        resolve_ok=0
                        continue
                    fi
                    git add -- "${path}" || resolve_ok=0
                    echo "CONFLICT_RESOLVED ${path} decision=r86-p17-manifest-rollback" \
                        | tee -a "${log}"
                done
                if [ "${resolve_ok}" -eq 1 ]; then
                    GIT_EDITOR=true git -c user.name=p17-rollback \
                        -c user.email=p17-rollback@local revert --continue >>"${log}" 2>&1
                    rc=$?
                else
                    rc=1
                fi
            fi
        fi
        if [ "${rc}" -eq 0 ]; then
            echo "REVERT_OK ${sha} revert_rc=0" | tee -a "${log}"
        else
            git revert --abort >/dev/null 2>&1 || true
            echo "REVERT_FAILED ${sha} revert_rc=${rc}" | tee -a "${log}"
            overall=1
        fi
    done
    return "${overall}"
}

drop_worktree() {
    cd "${ROOT}" || true
    git worktree remove --force "$1" >/dev/null 2>&1 || rm -rf "$1"
}

surface_absent() {
    local log="$1" rc=0
    "${PYTHON_BIN}" -I - >>"${log}" 2>&1 <<'PY'
import json
import os
import subprocess
import sys

errors = []
for path in (
    "crates/motor-coordinator-api",
    "tests/contract/coordinator/obs",
    "tests/contract/coordinator/mgmt",
    "crates/motor-coordinator-api/src/bin/motor_coordinator.rs",
    "crates/motor-coordinator-api/src/bin/motor_register.rs",
):
    if os.path.exists(path):
        errors.append("surface still present: %s" % path)

proc = subprocess.run(
    ["cargo", "metadata", "--no-deps", "--format-version", "1"],
    capture_output=True, text=True, check=False,
)
if proc.returncode != 0:
    errors.append("cargo metadata failed")
else:
    document = json.loads(proc.stdout)
    names = {package.get("name") for package in document.get("packages", [])}
    if "motor-coordinator-api" in names:
        errors.append("crates/motor-coordinator-api is still a workspace member")
    targets = {
        target.get("name")
        for package in document.get("packages", [])
        for target in package.get("targets", [])
    }
    for name in (
        "api_surface", "readiness", "middleware", "precision_sampling", "register_cli",
    ):
        if name in targets:
            errors.append("named target %s is still in cargo metadata" % name)

try:
    with open("Cargo.lock", encoding="utf-8") as handle:
        lock = handle.read()
except OSError:
    lock = ""
if 'name = "motor-coordinator-api"' in lock:
    errors.append("Cargo.lock still pins motor-coordinator-api")

for line in errors:
    print("P17_ROLLBACK_SURFACE=%s" % line)
raise SystemExit(0 if not errors else 1)
PY
    rc=$?
    if [ "${rc}" -eq 0 ]; then
        echo "P17_ROLLBACK_SURFACE=absent" | tee -a "${log}"
    fi
    return "${rc}"
}

run_python_leg() {
    # Only pre-existing surfaces: tests/config + tests/common + the p1
    # provenance contract (not a p17 directory). R81-8 forbids overlaying p17.
    local log="$1" contract_rc baseline_rc skips_rc
    local junit="out/p17-rollback-python.xml" meta="out/p17-rollback-python.meta.json"
    MOTOR_RUNTIME_COORDINATOR=python MOTOR_RUNTIME_STRICT=0 \
        MOTOR_RUNTIME_COORDINATOR_ROLE=mgmt MOTOR_TEST_NO_INSTALL=1 \
        MOTOR_RUNTIME_CONTROLLER=python MOTOR_RUNTIME_NODEMANAGER=python \
        MOTOR_RUNTIME_DEPLOYER=python \
        bash tests/run_tests.sh tests/config tests/common \
        tests/contract/test_provenance_contract.py \
        --junitxml "${junit}" --meta "${meta}" >>"${log}" 2>&1
    contract_rc=$?
    echo "P17_ROLLBACK_PYTHON_CONTRACT_RC=${contract_rc}" | tee -a "${log}"
    if "${PYTHON_BIN}" -I scripts/check_pytest_baseline.py \
        --junit "${junit}" --platform linux --meta "${meta}" \
        --scope tests/config/ >>"${log}" 2>&1; then
        baseline_rc=0
        echo "P17_ROLLBACK_PYTHON_BASELINE=ok" | tee -a "${log}"
    else
        baseline_rc=1
        echo "P17_ROLLBACK_PYTHON_BASELINE=failed" | tee -a "${log}"
    fi
    if "${PYTHON_BIN}" -I tools/parity/check_skips.py \
        --junit "${junit}" --platform linux >>"${log}" 2>&1; then
        skips_rc=0
        echo "P17_ROLLBACK_PYTHON_SKIPS=ok" | tee -a "${log}"
    else
        skips_rc=1
        echo "P17_ROLLBACK_PYTHON_SKIPS=failed" | tee -a "${log}"
    fi
    [ "${contract_rc}" -eq 0 ] && [ "${baseline_rc}" -eq 0 ] && [ "${skips_rc}" -eq 0 ]
}

run_main_checks() {
    local log="$1" overall=0 surface_rc check_rc tests_rc rows_rc
    surface_absent "${log}" || overall=1
    cargo check --workspace --locked >>"${log}" 2>&1
    check_rc=$?
    echo "P17_ROLLBACK_CHECK_RC=${check_rc}" | tee -a "${log}"
    [ "${check_rc}" -eq 0 ] || overall=1
    cargo test -p motor-rt -p motor-api-client -p motor-coordinator-domain \
        -p motor-scheduler -p motor-router -p motor-metrics --locked \
        >>"${log}" 2>&1
    tests_rc=$?
    echo "P17_ROLLBACK_UPSTREAM_TESTS_RC=${tests_rc}" | tee -a "${log}"
    [ "${tests_rc}" -eq 0 ] || overall=1
    run_python_leg "${log}" || overall=1
    if "${PYTHON_BIN}" -I - <<'PY' >>"${log}" 2>&1
import json

with open("out/runtime_provenance.json", encoding="utf-8") as handle:
    coordinator = json.load(handle)["components"]["coordinator"]
roles = coordinator["roles"]
assert roles["obs"]["actual"] == "python", roles["obs"]
assert roles["mgmt"]["actual"] == "python", roles["mgmt"]
assert roles["daemon"]["actual"] == "python", roles["daemon"]
assert roles["infer"]["actual"] == "python", roles["infer"]
assert coordinator["actual"] == "python", coordinator
PY
    then
        rows_rc=0
        echo "P17_ROLLBACK_PROVENANCE_PYTHON=ok" | tee -a "${log}"
    else
        rows_rc=1
        echo "P17_ROLLBACK_PROVENANCE_PYTHON=failed" | tee -a "${log}"
    fi
    [ "${rows_rc}" -eq 0 ] || overall=1
    if [ "${overall}" -eq 0 ]; then
        echo "P17_ROLLBACK_MAIN=0" | tee -a "${log}"
    else
        echo "P17_ROLLBACK_MAIN=failed" | tee -a "${log}"
    fi
    return "${overall}"
}

segment() {
    local number="$1" commits_raw normalized tip base log work rc check_rc
    case "${number}" in
        1)
            commits_raw="${P17_REVERT_COMMITS_ENV:-${P17_BATCH_B_COMMITS}}"
            if [ -z "${commits_raw}" ]; then
                echo "[FAIL] p17 batch B is not delivered yet; update P17_BATCH_B_COMMITS (newest first)" >&2
                return 2
            fi
            ;;
        2)
            commits_raw="${P17_BATCH_A_COMMITS}"
            if [ -z "${commits_raw}" ]; then
                echo "[FAIL] p17 batch A is empty; update P17_BATCH_A_COMMITS (newest first)" >&2
                return 2
            fi
            ;;
        *)
            echo "usage: $0 --segment {1,2}" >&2
            return 2
            ;;
    esac
    normalized="$(normalize_commits ${commits_raw})" || {
        echo "[FAIL] segment ${number} is not an explicit commit list" >&2
        return 2
    }
    tip="$(printf '%s\n' ${normalized} | head -n1)"
    base="$(synthetic_base "${tip}" "p17-rollback-seg${number}-synthetic-base")" || {
        echo "[FAIL] cannot create the segment ${number} synthetic base" >&2
        return 1
    }
    if ! base_not_reverted "${base}" ${normalized}; then
        echo "[FAIL] segment ${number} base equals a reverted sha (${base})" >&2
        return 1
    fi
    log="$(attempt_log "p17-rollback-seg${number}")"
    {
        identity_lines
        echo "P17_ROLLBACK_SEG${number}_BASE=${base}"
        echo "P17_ROLLBACK_SEG${number}_TIP_TREE=$(git rev-parse "${tip}^{tree}")"
        echo "P17_ROLLBACK_SEG${number}_HEAD=$(git rev-parse HEAD)"
        echo "P17_ROLLBACK_SEG${number}_COMMITS=$(echo ${normalized})"
    } | tee "${log}"

    work="$(mktemp -d "${TMPDIR:-/tmp}/p17-rollback.XXXXXX")"
    if ! git worktree add --detach "${work}" "${base}" >/dev/null 2>&1; then
        echo "[FAIL] cannot create the segment ${number} worktree" >&2
        return 1
    fi
    cd "${work}" || return 1
    revert_all "${ROOT}/${log}" ${normalized}
    rc=$?
    cargo check --workspace --locked >>"${ROOT}/${log}" 2>&1
    check_rc=$?
    echo "P17_ROLLBACK_SEG${number}_CHECK_RC=${check_rc}" | tee -a "${ROOT}/${log}"
    [ "${rc}" -eq 0 ] && [ "${check_rc}" -eq 0 ] || rc=1
    drop_worktree "${work}"
    return "${rc}"
}

main_predicate() {
    local log commits base_commit base work rc checks_rc
    log="$(attempt_log p17-rollback-main)"
    commits="$(normalize_commits ${P17_REVERT_COMMITS})" || {
        echo "[FAIL] P17_REVERT_COMMITS must be an explicit sha list" >&2
        return 2
    }

    # The caller may already have produced the rollback tree (PLAN R78-7:
    # running in that tree is the caller's responsibility).  `P17_MAIN_IN_PLACE=1`
    # forces that mode even when the surface detection is ambiguous.
    if [ "${P17_MAIN_IN_PLACE:-0}" = "1" ] ||
        { [ ! -e "crates/motor-coordinator-api" ] && [ ! -e "tests/contract/coordinator/obs" ]; }; then
        {
            identity_lines
            echo "P17_ROLLBACK_HEAD=$(git rev-parse HEAD)"
            echo "P17_ROLLBACK_MODE=in-place"
            echo "P17_ROLLBACK_REVERT_COMMITS=$(echo ${commits})"
        } >"${log}"
        mkdir -p out
        run_main_checks "${ROOT}/${log}"
        return $?
    fi

    base_commit="${P17_HEAD_BASE:-$(git rev-parse HEAD)}"
    base="$(synthetic_base "${base_commit}" "p17-rollback-main-synthetic-base")" || {
        echo "[FAIL] cannot create the main synthetic base" >&2
        return 1
    }
    {
        identity_lines
        echo "P17_ROLLBACK_HEAD=${base_commit}"
        echo "P17_ROLLBACK_MODE=synthetic-worktree"
        echo "P17_ROLLBACK_BASE=${base}"
        echo "P17_ROLLBACK_REVERT_COMMITS=$(echo ${commits})"
    } >"${log}"

    work="$(mktemp -d "${TMPDIR:-/tmp}/p17-rollback.XXXXXX")"
    if ! git worktree add --detach "${work}" "${base}" >/dev/null 2>&1; then
        echo "[FAIL] cannot create the main rollback worktree" >&2
        return 1
    fi
    cd "${work}" || return 1
    mkdir -p out
    revert_all "${ROOT}/${log}" ${commits}
    rc=$?
    if [ "${rc}" -ne 0 ]; then
        echo "P17_ROLLBACK_MAIN=failed" | tee -a "${ROOT}/${log}"
        checks_rc=1
    else
        # R81-8: never restore/overlay the p17 contract directories.
        run_main_checks "${ROOT}/${log}"
        checks_rc=$?
    fi
    drop_worktree "${work}"
    return "${checks_rc}"
}

markers_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -q '^P17_ROLLBACK_SURFACE=absent$' "${log}" &&
        grep -q '^P17_ROLLBACK_CHECK_RC=0$' "${log}" &&
        grep -q '^P17_ROLLBACK_UPSTREAM_TESTS_RC=0$' "${log}" &&
        grep -q '^P17_ROLLBACK_PYTHON_CONTRACT_RC=0$' "${log}" &&
        grep -q '^P17_ROLLBACK_PYTHON_BASELINE=ok$' "${log}" &&
        grep -q '^P17_ROLLBACK_PYTHON_SKIPS=ok$' "${log}" &&
        grep -q '^P17_ROLLBACK_PROVENANCE_PYTHON=ok$' "${log}" &&
        grep -q '^P17_ROLLBACK_MAIN=0$' "${log}"
}

segment_markers_ok() {
    local log="$1" number="$2"
    [ -r "${log}" ] || return 1
    grep -Eq "^P17_ROLLBACK_SEG${number}_BASE=[0-9a-f]{40}$" "${log}" &&
        grep -Eq '^REVERT_OK [0-9a-f]{40} revert_rc=0$' "${log}" &&
        ! grep -q '^REVERT_FAILED ' "${log}"
}

pinned_ok() {
    local shas count unique
    shas="$(printf '%s\n' ${P17_BATCH_A_COMMITS} ${P17_BATCH_B_COMMITS})"
    count="$(printf '%s\n' "${shas}" | grep -Ec '^[0-9a-f]{40}$' || true)"
    unique="$(printf '%s\n' "${shas}" | sort -u | wc -l | tr -d ' ')"
    [ "${count}" -ge 1 ] && [ "${count}" -eq "${unique}" ] &&
        ! printf '%s\n' "${P17_PINNED_COMMITS}" | grep -q 'diff-filter'
}

selftest() {
    local tmp rc=0 sha sha2 rev base
    tmp="$(mktemp -d)"
    sha="$(printf 'x' | sha256sum | awk '{print $1}')"
    sha2="$(printf 'y' | sha256sum | awk '{print $1}')"
    rev="${sha:0:40}"
    base="${sha2:0:40}"

    printf 'P17_ROLLBACK_SEG1_BASE=%s\nREVERT_OK %s revert_rc=0\nP17_ROLLBACK_SEG1_CHECK_RC=0\n' \
        "${base}" "${rev}" >"${tmp}/seg-good.log"
    printf 'REVERT_OK %s revert_rc=1\n' "${rev}" >"${tmp}/seg-bad.log"
    if segment_markers_ok "${tmp}/seg-good.log" 1; then
        echo "P17_SELFTEST_SEGMENT_GREEN=ok"
    else
        echo "P17_SELFTEST_SEGMENT_GREEN=failed"; rc=1
    fi
    if segment_markers_ok "${tmp}/seg-bad.log" 1; then
        echo "P17_SELFTEST_SEGMENT_RED=failed red revert accepted"; rc=1
    else
        echo "P17_SELFTEST_SEGMENT_RED=ok"
    fi

    printf 'P17_ROLLBACK_SURFACE=absent\nP17_ROLLBACK_CHECK_RC=0\nP17_ROLLBACK_UPSTREAM_TESTS_RC=0\nP17_ROLLBACK_PYTHON_CONTRACT_RC=0\nP17_ROLLBACK_PYTHON_BASELINE=ok\nP17_ROLLBACK_PYTHON_SKIPS=ok\nP17_ROLLBACK_PROVENANCE_PYTHON=ok\nP17_ROLLBACK_MAIN=0\n' \
        >"${tmp}/main-good.log"
    sed 's/^P17_ROLLBACK_PYTHON_SKIPS=ok$/P17_ROLLBACK_PYTHON_SKIPS=failed/' \
        "${tmp}/main-good.log" >"${tmp}/main-skips.log"
    sed 's/^P17_ROLLBACK_PROVENANCE_PYTHON=ok$/P17_ROLLBACK_PROVENANCE_PYTHON=failed/' \
        "${tmp}/main-good.log" >"${tmp}/main-rows.log"
    sed 's/^P17_ROLLBACK_MAIN=0$/P17_ROLLBACK_MAIN=failed/' \
        "${tmp}/main-good.log" >"${tmp}/main-red.log"
    if markers_ok "${tmp}/main-good.log"; then
        echo "P17_SELFTEST_MAIN_GREEN=ok"
    else
        echo "P17_SELFTEST_MAIN_GREEN=failed"; rc=1
    fi
    if markers_ok "${tmp}/main-skips.log" ||
        markers_ok "${tmp}/main-rows.log" ||
        markers_ok "${tmp}/main-red.log"; then
        echo "P17_SELFTEST_MAIN_RED=failed red main accepted"; rc=1
    else
        echo "P17_SELFTEST_MAIN_RED=ok"
    fi

    if base_not_reverted "${rev}" "${rev}" "${base}"; then
        echo "P17_SELFTEST_BASE_SELF=failed base==reverted sha accepted"; rc=1
    else
        echo "P17_SELFTEST_BASE_SELF=ok"
    fi
    if base_not_reverted "${base}" "${rev}"; then
        echo "P17_SELFTEST_BASE_OK=ok"
    else
        echo "P17_SELFTEST_BASE_OK=failed distinct base rejected"; rc=1
    fi
    if printf '%s' "${rev:0:8}" | grep -Eq '^[0-9a-f]{40}$'; then
        echo "P17_SELFTEST_BASE_40HEX=failed truncated base accepted"; rc=1
    else
        echo "P17_SELFTEST_BASE_40HEX=ok"
    fi

    if pinned_ok; then
        echo "P17_SELFTEST_PINNED=ok"
    else
        echo "P17_SELFTEST_PINNED=failed pinned list is not explicit unique 40-hex shas"; rc=1
    fi

    rm -rf "${tmp}"
    echo "P17_ROLLBACK_SELFTEST_RC=${rc}"
    return "${rc}"
}

case "${1:-}" in
    --segment)
        segment "${2:-}" || exit $?
        ;;
    --main)
        main_predicate
        ;;
    --selftest)
        selftest
        ;;
    *)
        echo "usage: $0 --segment {1,2} | --main | --selftest" >&2
        exit 2
        ;;
esac

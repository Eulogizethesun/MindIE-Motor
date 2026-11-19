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
# p17 single phase gate (PLAN §p17 细节, 83rd revision).
#
# Modes (R81-1/R83-2):
#   --batch a   obs surface only; writes out/p17-batch-a.attempt<N>.log and,
#               only when P17_GATE_OVERALL_RC=0, out/p17-batch-a-run.json
#               (started_at/log/sha256/source_head/snapshot_tree/snapshot_sha/
#               product_tree/product_tree_clean).
#   --batch b   mgmt surface only; requires the batch A run file and runs the
#               product-tree binding below (R83-4: no wall-clock comparison,
#               no P17_BATCH_B_FIRST override, no --grep fallback).
#   --final     the recording run: five --list projections, both python legs in
#               one artifact, fixtures/wheel/features/closing/selftest/rollback,
#               plus the same batch-order binding.
#   (no args == --final)
#   --selftest  hermetic predicate counterexamples (N1-N12; run by
#               acceptance_selftest.sh).
#   --check-batch-order <run-file> [<tree-ref>]
#               standalone batch-order predicate; prints the same markers as
#               --batch b/--final and exits with the predicate's rc.
#
# R83-4 predicate (85th revision: product baseline e168f15c): the batch A gate
# must have run on the replay tree S (`S^ = e168f15c`, product paths -- now
# including Cargo.lock -- byte-identical to e168f15c, `scripts/**` only, kept
# by `refs/heads/p17-batch-a-replay`), and the final tree must contain the
# batch B delivery 0438f5b2.  It deliberately claims nothing about wall-clock
# ordering.
#
# `out/gate-p17.json` is never written here and is recorded by the caller once,
# after `--final`.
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

P17_TARGETS="api_surface readiness middleware precision_sampling register_cli"
P17_BATCH_A_TARGETS="api_surface readiness middleware"
P17_BATCH_B_TARGETS="precision_sampling register_cli"
P17_BASELINE_LITERAL="18180b7859497b62ca330b519c918b158d53b8d7"
P17_RUN_FILE="out/p17-batch-a-run.json"
# R83-4: both anchors are literals.  The batch A replay tree is S with
# S^ = e8c06400 (scripts overlay committed into S); `--check-batch-order`
# re-verifies that binding from the run file and the replay ref.
P17_SOURCE_HEAD_LITERAL="e168f15cda70f4f6d4b0265b79d79575bb90acf3"
P17_BATCH_B_LITERAL="0438f5b22f767d2b18ec94bfa3a52ac1e6301ec2"
P17_REPLAY_REF="refs/heads/p17-batch-a-replay"
# Product paths whose byte content must match the batch A source head.  The
# same list is used by the digest, the clean check and the selftest.
P17_PRODUCT_PATHS=(crates fixtures capabilities parity tests motor build.sh setup.py Cargo.lock)

attempt_log() {
    local prefix="$1" n=1
    while [ -e "out/${prefix}.attempt${n}.log" ]; do
        n=$((n + 1))
    done
    printf 'out/%s.attempt%d.log\n' "${prefix}" "${n}"
}

list_count() {
    grep -c ': test' "$1" 2>/dev/null || true
}

# R83-4: the internal artifact (out/p17-*.attempt<N>.log, written on the gate
# machine) must carry exactly one identity set.  Under linux-gate the HEAD is
# the rb-gate-sync snapshot commit, so source_head is its parent (the replay
# tree S for batch A, the recording tree for --final).  A direct (non-wrapper)
# run still prints one self-consistent set instead of none.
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

# 85th revision: a direct (non-wrapper) run cannot prove the snapshot identity
# the evidence rows are bound to; it must be visibly rejected, never upgraded
# to a self-consistent green.
identity_basis() {
    if git log -1 --format=%s 2>/dev/null | grep -q '^rb-gate-sync '; then
        printf 'snapshot\n'
    else
        printf 'direct\n'
    fi
}

# 85th revision (P6/P15): batch A's replay ref crosses the two execution faces
# through the private bare repository.  Every --batch b/--final run fetches it
# first; nothing relies on remote leftovers.
ensure_replay_ref() {
    git fetch -q origin "${P17_REPLAY_REF}:${P17_REPLAY_REF}" 2>/dev/null || true
}

# --- predicates shared by the gate and the hermetic selftest ----------------
list_set_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    local seen expected
    seen="$(sed -nE 's/^P17_LIST ([A-Za-z0-9_]+)=[1-9][0-9]*$/\1/p' "${log}" | sort -u | tr '\n' ' ')"
    expected="$(printf '%s\n' ${P17_TARGETS} | sort -u | tr '\n' ' ')"
    [ "${seen}" = "${expected}" ]
}

contract_markers_ok() {
    local log="$1" leg="$2" upper
    [ -r "${log}" ] || return 1
    upper="$(printf '%s' "${leg}" | tr '[:lower:]' '[:upper:]')"
    grep -q "^P17_STEP_RC contract-${leg}=0$" "${log}" &&
        grep -q "^P17_CONTRACT_${upper}_SUPERSET=ok$" "${log}" &&
        grep -q "^P17_CONTRACT_${upper}_BASELINE=ok$" "${log}" &&
        grep -q "^P17_CONTRACT_${upper}_SKIPS=ok$" "${log}"
}

python_leg_markers_ok() {
    local log="$1" leg="$2" upper
    [ -r "${log}" ] || return 1
    upper="$(printf '%s' "${leg}" | tr '[:lower:]' '[:upper:]')"
    grep -q "^P17_STEP_RC contract-python-${leg}=0$" "${log}" &&
        grep -q "^P17_CONTRACT_PY_${upper}_SUPERSET=ok$" "${log}" &&
        grep -q "^P17_CONTRACT_PY_${upper}_BASELINE=ok$" "${log}" &&
        grep -q "^P17_CONTRACT_PY_${upper}_SKIPS=ok$" "${log}"
}

provenance_markers_ok() {
    local log="$1" batch="$2"
    [ -r "${log}" ] || return 1
    grep -q '^P17_PROVENANCE_FRESH=ok$' "${log}" &&
        grep -q "^P17_STEP_RC provenance-batch-${batch}=0$" "${log}"
}

drill_markers_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -q '^P17_DRILL_RESTART_OK=1$' "${log}" &&
        grep -Eq '^P17_DRILL_RESTART_COUNT=[1-9][0-9]*$' "${log}" &&
        grep -Eq '^P17_DRILL_LOG=\S+@sha256:[0-9a-f]{64}$' "${log}"
}

wheel_member_markers_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -q '^P17_WHEEL_MEMBER motor/coordinator/bin/motor-coordinator=present$' "${log}" &&
        grep -q '^P17_WHEEL_MEMBER motor/coordinator/bin/motor-register=present$' "${log}" &&
        grep -Eq '^P17_WHEEL_SHA256=[0-9a-f]{64}$' "${log}"
}

rollback_marker_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -q '^P17_ROLLBACK_MAIN=0$' "${log}"
}

selftest_marker_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -q '^P17_SELFTEST_RC=0$' "${log}"
}

# R83-4 (ii): the product subtree digest of a tree-ish.  The digest is the
# sha256 of `git ls-tree -r` output over exactly the product paths.
product_tree_digest() {
    local ref="$1"
    git ls-tree -r "${ref}" -- "${P17_PRODUCT_PATHS[@]}" | sha256sum | awk '{print $1}'
}

batch_a_run_field() {
    "${PYTHON_BIN}" -I - "$1" "$2" <<'PY'
import json
import sys

try:
    with open(sys.argv[1], encoding="utf-8") as handle:
        document = json.load(handle)
except (OSError, ValueError):
    raise SystemExit(1)
value = document.get(sys.argv[2])
if not isinstance(value, str) or not value:
    raise SystemExit(1)
print(value)
PY
}

# R83-4 batch-order predicate.  argv:
#   <run-file> [<tree-ref>] [<replay-ref>]
# The replay-ref argument is a hermetic selftest seam only; the gate always
# uses refs/heads/p17-batch-a-replay (no environment override).
check_batch_order() {
    local run_file="$1" tree_ref="${2:-}" replay_ref="${3:-${P17_REPLAY_REF}}"
    local log sha source_head snapshot_tree snapshot_sha product_tree product_tree_clean
    local diff_names

    if [ ! -f "${run_file}" ]; then
        echo "P17_BATCH_A_BINDING=missing-evidence"
        return 1
    fi
    log="$(batch_a_run_field "${run_file}" log || true)"
    sha="$(batch_a_run_field "${run_file}" sha256 || true)"
    source_head="$(batch_a_run_field "${run_file}" source_head || true)"
    snapshot_tree="$(batch_a_run_field "${run_file}" snapshot_tree || true)"
    snapshot_sha="$(batch_a_run_field "${run_file}" snapshot_sha || true)"
    product_tree="$(batch_a_run_field "${run_file}" product_tree || true)"
    product_tree_clean="$(batch_a_run_field "${run_file}" product_tree_clean || true)"
    if [ -z "${log}" ] || [ -z "${sha}" ] || [ -z "${source_head}" ] || \
        [ -z "${snapshot_tree}" ] || [ -z "${snapshot_sha}" ] || [ -z "${product_tree}" ] || \
        [ ! -f "${log}" ]; then
        echo "P17_BATCH_A_BINDING=missing-evidence"
        return 1
    fi

    if [ -z "${tree_ref}" ]; then
        if git log -1 --format=%s | grep -q '^rb-gate-sync '; then
            tree_ref="$(git rev-parse HEAD^)"
        else
            tree_ref="$(git rev-parse HEAD)"
        fi
    fi

    # (i) the replay tree S: real commit, replay ref points at it, S^ is the
    # product baseline, its diff is non-empty and scripts-only, and it does not
    # already contain the batch B delivery.  No env override and no --grep.
    if ! git cat-file -e "${source_head}^{commit}" 2>/dev/null; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi
    if [ "$(git rev-parse --verify "${replay_ref}" 2>/dev/null || true)" != "${source_head}" ]; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi
    if [ "$(git rev-parse "${source_head}^" 2>/dev/null || true)" != "${P17_SOURCE_HEAD_LITERAL}" ]; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi
    diff_names="$(git diff --name-only "${P17_SOURCE_HEAD_LITERAL}" "${source_head}" 2>/dev/null || true)"
    if [ -z "${diff_names}" ]; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi
    if printf '%s\n' "${diff_names}" | grep -qv '^scripts/'; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi
    if git merge-base --is-ancestor "${P17_BATCH_B_LITERAL}" "${source_head}" 2>/dev/null; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi

    # Retired R81 marker: the old wall-clock predicate must never reappear.
    if grep -q '^P17_BATCH_A_BEFORE_B=' "${log}"; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi

    # 85th revision: a direct run cannot prove snapshot identity.
    if ! grep -qx 'P17_IDENTITY_BASIS=snapshot' "${log}"; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi

    # (iv) exactly one identity set, consistent with the run file.  This also
    # pins the artifact's P17_BATCH_A_SOURCE_HEAD marker to the run.
    local src_count tree_count art_source art_tree art_sha art_head_marker
    src_count="$(grep -c '^linux-gate: source_head=' "${log}" || true)"
    tree_count="$(grep -c '^linux-gate: snapshot_tree=' "${log}" || true)"
    art_source="$(sed -nE 's/^linux-gate: source_head=([0-9a-f]+)$/\1/p' "${log}")"
    art_tree="$(sed -nE 's/^linux-gate: snapshot_tree=([0-9a-f]+) snapshot_sha=([0-9a-f]+)$/\1/p' "${log}")"
    art_sha="$(sed -nE 's/^linux-gate: snapshot_tree=([0-9a-f]+) snapshot_sha=([0-9a-f]+)$/\2/p' "${log}")"
    art_head_marker="$(sed -nE 's/^P17_BATCH_A_SOURCE_HEAD=([0-9a-f]+)$/\1/p' "${log}")"
    if [ "${src_count}" -ne 1 ] || [ "${tree_count}" -ne 1 ] || \
        [ "${art_source}" != "${source_head}" ] || \
        [ "${art_tree}" != "${snapshot_tree}" ] || \
        [ "${art_sha}" != "${snapshot_sha}" ] || \
        [ "${art_head_marker}" != "${source_head}" ]; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi

    # (iv) dereference: on-disk artifact sha256 == run sha256.
    if ! printf '%s' "${sha}" | grep -Eq '^[0-9a-f]{64}$'; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi
    if [ "$(sha256sum "${log}" | awk '{print $1}')" != "${sha}" ]; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi

    # (v) exactly one P17_GATE_OVERALL_RC line and it is zero.
    if [ "$(grep -c '^P17_GATE_OVERALL_RC=' "${log}" || true)" -ne 1 ] || \
        [ "$(grep -c '^P17_GATE_OVERALL_RC=0$' "${log}" || true)" -ne 1 ]; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi

    # (ii) product tree digest recomputed from S, matching run and artifact.
    local recomputed art_product
    recomputed="$(product_tree_digest "${source_head}")"
    art_product="$(sed -nE 's/^P17_BATCH_A_PRODUCT_TREE=([0-9a-f]{64})$/\1/p' "${log}")"
    if [ -z "${recomputed}" ] || [ "${product_tree}" != "${recomputed}" ] || \
        [ "${art_product}" != "${recomputed}" ]; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi

    # (iii) clean product paths between S and the recorded snapshot.  The
    # snapshot commit is produced on the gate machine and is normally present
    # (worktrees share the object store), but when it was produced elsewhere
    # the run file's product_tree_clean bit is the only surviving witness;
    # fall back to it rather than treating a missing object as a pass.
    if [ "$(sed -nE 's/^P17_BATCH_A_PRODUCT_TREE_CLEAN=([01])$/\1/p' "${log}")" != "1" ]; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi
    if git cat-file -e "${snapshot_sha}^{commit}" 2>/dev/null; then
        if ! git diff --quiet "${source_head}" "${snapshot_sha}" -- "${P17_PRODUCT_PATHS[@]}"; then
            echo "P17_BATCH_A_BINDING=failed"
            return 1
        fi
    elif [ "${product_tree_clean}" != "1" ]; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi

    # (vi) batch B delivery literal + ancestry of the final tree.
    if ! git cat-file -e "${P17_BATCH_B_LITERAL}^{commit}" 2>/dev/null; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi
    if ! git merge-base --is-ancestor "${P17_BATCH_B_LITERAL}" "${tree_ref}" 2>/dev/null; then
        echo "P17_BATCH_A_BINDING=failed"
        return 1
    fi

    echo "P17_BATCH_A_SOURCE_HEAD=${source_head}"
    echo "P17_BATCH_A_PRODUCT_TREE=${recomputed}"
    echo "P17_BATCH_A_PRODUCT_TREE_CLEAN=1"
    echo "P17_BATCH_A_EVIDENCE=${log}@sha256:${sha}"
    echo "P17_BATCH_B_DELIVERY=${P17_BATCH_B_LITERAL}"
    return 0
}

# --- hermetic fixtures for the batch-order selftest -------------------------
# Build S = a real replay commit whose parent is the product baseline literal
# and whose diff is scripts-only.  It writes objects only (never a working
# tree, never out/).  An optional extra path is added to simulate a product
# path leaking into the replay diff.
make_replay_commit() {
    local extra="${1:-}" marker scripts_tree top blob new_tree
    marker="$(printf 'p17 selftest replay\n' | git hash-object -w --stdin)" || return 1
    scripts_tree="$(git rev-parse HEAD:scripts)" || return 1
    # Add a marker file inside scripts/ so the replay diff is always non-empty
    # and scripts-only, even when the recorded HEAD ships the same scripts.
    scripts_tree="$(
        {
            git ls-tree "${scripts_tree}"
            printf '100644 blob %s\t.p17-selftest-replay\n' "${marker}"
        } | git mktree
    )" || return 1
    top="$(git ls-tree "${P17_SOURCE_HEAD_LITERAL}")" || return 1
    top="$(printf '%s\n' "${top}" |
        sed -E "s|^040000 tree [0-9a-f]+[[:space:]]+scripts$|040000 tree ${scripts_tree}\tscripts|")"
    if [ -n "${extra}" ]; then
        # Simulate a product path leaking into the replay diff (build.sh).
        blob="$(printf 'p17 selftest product\n' | git hash-object -w --stdin)" || return 1
        top="$(printf '%s\n' "${top}" |
            sed -E "s|^([0-9]+) blob [0-9a-f]+([[:space:]]+build\.sh)$|\1 blob ${blob}\2|")"
    fi
    new_tree="$(printf '%s\n' "${top}" | git mktree)" || return 1
    git commit-tree "${new_tree}" -p "${P17_SOURCE_HEAD_LITERAL}" \
        -m "p17 selftest replay tree (product=e168f15c)"
}

# argv: <dir> <tag> <artifact-source-head> <run-source-head> <snapshot-sha>
#       <product-tree> <clean> [<overall>] [<extra-artifact-line>] [<basis>]
write_batch_fixture() {
    local dir="$1" tag="$2" art_head="$3" run_head="$4" snap="$5" ptree="$6"
    local clean="$7" overall="${8:-0}" extra="${9:-}" basis="${10:-snapshot}"
    local art="${dir}/${tag}.log" run="${dir}/${tag}.json" tree sha
    tree="$(git rev-parse "${snap}^{tree}")" || return 1
    {
        printf 'linux-gate: source_head=%s\n' "${art_head}"
        printf 'linux-gate: snapshot_tree=%s snapshot_sha=%s\n' "${tree}" "${snap}"
        printf 'P17_IDENTITY_BASIS=%s\n' "${basis}"
        printf 'P17_BATCH_A_SOURCE_HEAD=%s\n' "${art_head}"
        printf 'P17_BATCH_A_PRODUCT_TREE=%s\n' "${ptree}"
        printf 'P17_BATCH_A_PRODUCT_TREE_CLEAN=%s\n' "${clean}"
        if [ -n "${extra}" ]; then
            printf '%s\n' "${extra}"
        fi
        printf 'P17_GATE_OVERALL_RC=%s\n' "${overall}"
    } >"${art}"
    sha="$(sha256sum "${art}" | awk '{print $1}')"
    "${PYTHON_BIN}" -I - "${run}" "${art}" "${sha}" "${run_head}" "${tree}" \
        "${snap}" "${ptree}" "${clean}" <<'PY'
import json
import sys

(path, log, digest, source_head, snapshot_tree, snapshot_sha,
 product_tree, clean) = sys.argv[1:9]
with open(path, "w", encoding="utf-8", newline="\n") as handle:
    json.dump(
        {
            "started_at": "2026-11-17T12:00:00Z",
            "log": log,
            "sha256": digest,
            "source_head": source_head,
            "snapshot_tree": snapshot_tree,
            "snapshot_sha": snapshot_sha,
            "product_tree": product_tree,
            "product_tree_clean": clean,
        },
        handle,
        indent=2,
        sort_keys=True,
    )
    handle.write("\n")
PY
}

edit_run_field() {
    "${PYTHON_BIN}" -I - "$1" "$2" "$3" <<'PY'
import json
import sys

path, key, value = sys.argv[1:4]
with open(path, encoding="utf-8") as handle:
    document = json.load(handle)
document[key] = value
with open(path, "w", encoding="utf-8", newline="\n") as handle:
    json.dump(document, handle, indent=2, sort_keys=True)
    handle.write("\n")
PY
}

drop_run_field() {
    "${PYTHON_BIN}" -I - "$1" "$2" <<'PY'
import json
import sys

path, key = sys.argv[1:3]
with open(path, encoding="utf-8") as handle:
    document = json.load(handle)
document.pop(key, None)
with open(path, "w", encoding="utf-8", newline="\n") as handle:
    json.dump(document, handle, indent=2, sort_keys=True)
    handle.write("\n")
PY
}

# Repoint a run file at a mutated artifact and refresh its sha256.
retarget_run() {
    "${PYTHON_BIN}" -I - "$1" "$2" "$3" <<'PY'
import hashlib
import json
import sys

src, artifact, dst = sys.argv[1:4]
with open(src, encoding="utf-8") as handle:
    document = json.load(handle)
with open(artifact, "rb") as handle:
    document["log"] = artifact
    document["sha256"] = hashlib.sha256(handle.read()).hexdigest()
with open(dst, "w", encoding="utf-8", newline="\n") as handle:
    json.dump(document, handle, indent=2, sort_keys=True)
    handle.write("\n")
PY
}

selftest() {
    local tmp rc=0 sha
    tmp="$(mktemp -d)"

    # 1) P17_LIST exact set / non-zero counts / line-start.
    {
        for target in ${P17_TARGETS}; do
            printf 'P17_LIST %s=2\nP17_STEP_RC %s=0\n' "${target}" "${target}"
        done
    } >"${tmp}/list-good.log"
    {
        printf 'P17_LIST api_surface=2\nP17_LIST readiness=2\n'
        printf 'P17_LIST middleware=2\nP17_LIST precision_sampling=2\n'
    } >"${tmp}/list-missing.log"
    cp "${tmp}/list-good.log" "${tmp}/list-extra.log"
    printf 'P17_LIST legacy_target=7\n' >>"${tmp}/list-extra.log"
    sed 's/^P17_LIST api_surface=2$/P17_LIST api_surface=0/' \
        "${tmp}/list-good.log" >"${tmp}/list-zero.log"
    if list_set_ok "${tmp}/list-good.log"; then
        echo "P17_SELFTEST_LIST_GOOD=ok"
    else
        echo "P17_SELFTEST_LIST_GOOD=failed"; rc=1
    fi
    if list_set_ok "${tmp}/list-missing.log" ||
        list_set_ok "${tmp}/list-extra.log" ||
        list_set_ok "${tmp}/list-zero.log"; then
        echo "P17_SELFTEST_LIST_BAD=failed wrong target count accepted"
        rc=1
    else
        echo "P17_SELFTEST_LIST_BAD=ok"
    fi

    # 2) contract triple.
    printf 'P17_STEP_RC contract-obs=0\nP17_CONTRACT_OBS_SUPERSET=ok\nP17_CONTRACT_OBS_BASELINE=ok\nP17_CONTRACT_OBS_SKIPS=ok\n' \
        >"${tmp}/obs-good.log"
    sed 's/^P17_CONTRACT_OBS_SKIPS=ok$//' "${tmp}/obs-good.log" >"${tmp}/obs-missing.log"
    sed 's/^P17_CONTRACT_OBS_SKIPS=ok$/ P17_CONTRACT_OBS_SKIPS=ok/' "${tmp}/obs-good.log" >"${tmp}/obs-indented.log"
    if contract_markers_ok "${tmp}/obs-good.log" obs; then
        echo "P17_SELFTEST_CONTRACT_GREEN=ok"
    else
        echo "P17_SELFTEST_CONTRACT_GREEN=failed"; rc=1
    fi
    if contract_markers_ok "${tmp}/obs-missing.log" obs; then
        echo "P17_SELFTEST_CONTRACT_MISSING=failed missing marker accepted"; rc=1
    else
        echo "P17_SELFTEST_CONTRACT_MISSING=ok"
    fi
    if contract_markers_ok "${tmp}/obs-indented.log" obs; then
        echo "P17_SELFTEST_CONTRACT_LINESTART=failed indented marker accepted"; rc=1
    else
        echo "P17_SELFTEST_CONTRACT_LINESTART=ok"
    fi

    # 3) both python legs in one artifact, with split leg markers.
    {
        for leg in obs mgmt; do
            upper="$(printf '%s' "${leg}" | tr '[:lower:]' '[:upper:]')"
            printf 'P17_STEP_RC contract-python-%s=0\n' "${leg}"
            printf 'P17_CONTRACT_PY_%s_SUPERSET=ok\n' "${upper}"
            printf 'P17_CONTRACT_PY_%s_BASELINE=ok\n' "${upper}"
            printf 'P17_CONTRACT_PY_%s_SKIPS=ok\n' "${upper}"
        done
        printf 'P17_CONTRACT_PY_LEGS=2\n'
    } >"${tmp}/python-good.log"
    grep -v 'contract-python-mgmt' "${tmp}/python-good.log" >"${tmp}/python-one.log"
    if python_leg_markers_ok "${tmp}/python-good.log" obs &&
        python_leg_markers_ok "${tmp}/python-good.log" mgmt &&
        grep -q '^P17_CONTRACT_PY_LEGS=2$' "${tmp}/python-good.log"; then
        echo "P17_SELFTEST_PYTHON_GREEN=ok"
    else
        echo "P17_SELFTEST_PYTHON_GREEN=failed"; rc=1
    fi
    if python_leg_markers_ok "${tmp}/python-one.log" mgmt; then
        echo "P17_SELFTEST_PYTHON_ONE=failed single python leg accepted"; rc=1
    else
        echo "P17_SELFTEST_PYTHON_ONE=ok"
    fi

    # 4) provenance freshness / per-batch row markers + batch A binding shape.
    printf 'P17_PROVENANCE_FRESH=ok\nP17_STEP_RC provenance-batch-a=0\nP17_BATCH_A_EVIDENCE_READY=1\nP17_BATCH_A_SOURCE_HEAD=%s\nP17_BATCH_A_PRODUCT_TREE=%s\nP17_BATCH_A_PRODUCT_TREE_CLEAN=1\n' \
        "${P17_SOURCE_HEAD_LITERAL}" "$(printf 'x' | sha256sum | awk '{print $1}')" \
        >"${tmp}/prov-good.log"
    printf 'P17_PROVENANCE_FRESH=stale\nP17_STEP_RC provenance-batch-a=0\nP17_BATCH_A_EVIDENCE_READY=1\n' \
        >"${tmp}/prov-stale.log"
    printf 'P17_PROVENANCE_FRESH=ok\nP17_STEP_RC provenance-batch-b=0\nP17_BATCH_B_DELIVERY=%s\nP17_BATCH_A_SOURCE_HEAD=%s\nP17_BATCH_A_PRODUCT_TREE_CLEAN=1\nP17_BATCH_A_EVIDENCE=out/p17-batch-a.attempt1.log@sha256:%s\n' \
        "${P17_BATCH_B_LITERAL}" "${P17_SOURCE_HEAD_LITERAL}" \
        "$(printf 'x' | sha256sum | awk '{print $1}')" >"${tmp}/prov-b.log"
    if provenance_markers_ok "${tmp}/prov-good.log" a &&
        grep -q '^P17_BATCH_A_EVIDENCE_READY=1$' "${tmp}/prov-good.log"; then
        echo "P17_SELFTEST_PROVENANCE_GREEN=ok"
    else
        echo "P17_SELFTEST_PROVENANCE_GREEN=failed"; rc=1
    fi
    if provenance_markers_ok "${tmp}/prov-stale.log" a; then
        echo "P17_SELFTEST_PROVENANCE_STALE=failed stale accepted"; rc=1
    else
        echo "P17_SELFTEST_PROVENANCE_STALE=ok"
    fi
    if provenance_markers_ok "${tmp}/prov-good.log" b; then
        echo "P17_SELFTEST_PROVENANCE_BATCH=failed wrong batch accepted"; rc=1
    else
        echo "P17_SELFTEST_PROVENANCE_BATCH=ok"
    fi
    if grep -Eq '^P17_BATCH_B_DELIVERY=[0-9a-f]{40}$' "${tmp}/prov-b.log" &&
        grep -Eq '^P17_BATCH_A_SOURCE_HEAD=[0-9a-f]{40}$' "${tmp}/prov-b.log" &&
        grep -q '^P17_BATCH_A_PRODUCT_TREE_CLEAN=1$' "${tmp}/prov-b.log" &&
        grep -Eq '^P17_BATCH_A_EVIDENCE=\S+@sha256:[0-9a-f]{64}$' "${tmp}/prov-b.log"; then
        echo "P17_SELFTEST_BATCH_A_EVIDENCE=ok"
    else
        echo "P17_SELFTEST_BATCH_A_EVIDENCE=failed batch A evidence marker malformed"; rc=1
    fi

    # 5) drill markers: restarted proof hashed log; no-restart and over-limit
    # are rejected (hermetic negative controls, R81-5).
    sha="$(printf 'x' | sha256sum | awk '{print $1}')"
    printf 'P17_DRILL_RESTART_OK=1\nP17_DRILL_RESTART_COUNT=1\nP17_DRILL_LOG=out/p17-role-supervision-drill.attempt1.log@sha256:%s\n' "${sha}" \
        >"${tmp}/drill-good.log"
    printf 'P17_DRILL_RESTART_OK=0\nP17_DRILL_RESTART_COUNT=0\nP17_DRILL_LOG=out/p17-role-supervision-drill.attempt1.log@sha256:%s\n' "${sha}" \
        >"${tmp}/drill-no-restart.log"
    printf 'P17_DRILL_RESTART_OK=0\nP17_DRILL_RESTART_COUNT=6\nP17_DRILL_LOG=out/p17-role-supervision-drill.attempt1.log@sha256:%s\n' "${sha}" \
        >"${tmp}/drill-rate.log"
    printf 'P17_DRILL_RESTART_OK=1\nP17_DRILL_RESTART_COUNT=1\nP17_DRILL_LOG=out/p17-role-supervision-drill.attempt1.log@sha256:xyz\n' \
        >"${tmp}/drill-badsha.log"
    if drill_markers_ok "${tmp}/drill-good.log"; then
        echo "P17_SELFTEST_DRILL_GREEN=ok"
    else
        echo "P17_SELFTEST_DRILL_GREEN=failed"; rc=1
    fi
    if drill_markers_ok "${tmp}/drill-no-restart.log"; then
        echo "P17_SELFTEST_DRILL_NO_RESTART=failed no-restart accepted"; rc=1
        echo "P17_DRILL_NEG_RC=0"
    else
        echo "P17_SELFTEST_DRILL_NO_RESTART=ok"
        echo "P17_DRILL_NEG_RC=1"
    fi
    if drill_markers_ok "${tmp}/drill-rate.log"; then
        echo "P17_SELFTEST_DRILL_RATE=failed over-limit accepted"; rc=1
        echo "P17_DRILL_RATE_NEG_RC=0"
    else
        echo "P17_SELFTEST_DRILL_RATE=ok"
        echo "P17_DRILL_RATE_NEG_RC=1"
    fi
    if drill_markers_ok "${tmp}/drill-badsha.log"; then
        echo "P17_SELFTEST_DRILL_SHA=failed bad sha accepted"; rc=1
    else
        echo "P17_SELFTEST_DRILL_SHA=ok"
    fi

    # 6) wheel members + wheel sha.
    printf 'P17_WHEEL_MEMBER motor/coordinator/bin/motor-coordinator=present\nP17_WHEEL_MEMBER motor/coordinator/bin/motor-register=present\nP17_WHEEL_SHA256=%s\n' \
        "${sha}" >"${tmp}/wheel-good.log"
    grep -v 'motor-register' "${tmp}/wheel-good.log" >"${tmp}/wheel-no-register.log"
    if wheel_member_markers_ok "${tmp}/wheel-good.log"; then
        echo "P17_SELFTEST_WHEEL_GREEN=ok"
    else
        echo "P17_SELFTEST_WHEEL_GREEN=failed"; rc=1
    fi
    if wheel_member_markers_ok "${tmp}/wheel-no-register.log"; then
        echo "P17_SELFTEST_WHEEL_RED=failed missing register accepted"; rc=1
    else
        echo "P17_SELFTEST_WHEEL_RED=ok"
    fi

    # 7) rollback main and nested selftest marker are line-start only.
    printf 'P17_ROLLBACK_MAIN=0\n' >"${tmp}/rollback-good.log"
    printf 'P17_ROLLBACK_MAIN=1\n' >"${tmp}/rollback-red.log"
    printf 'P17_SELFTEST_RC=0\n' >"${tmp}/selftest-good.log"
    printf ' P17_SELFTEST_RC=0\n' >"${tmp}/selftest-indented.log"
    if rollback_marker_ok "${tmp}/rollback-good.log"; then
        echo "P17_SELFTEST_ROLLBACK_GREEN=ok"
    else
        echo "P17_SELFTEST_ROLLBACK_GREEN=failed"; rc=1
    fi
    if rollback_marker_ok "${tmp}/rollback-red.log"; then
        echo "P17_SELFTEST_ROLLBACK_RED=failed red rollback accepted"; rc=1
    else
        echo "P17_SELFTEST_ROLLBACK_RED=ok"
    fi
    if selftest_marker_ok "${tmp}/selftest-good.log"; then
        echo "P17_SELFTEST_MARKER_GREEN=ok"
    else
        echo "P17_SELFTEST_MARKER_GREEN=failed"; rc=1
    fi
    if selftest_marker_ok "${tmp}/selftest-indented.log"; then
        echo "P17_SELFTEST_MARKER_LINESTART=failed indented marker accepted"; rc=1
    else
        echo "P17_SELFTEST_MARKER_LINESTART=ok"
    fi

    # 8) R83-4 batch-order predicate (decision §3.4, N1-N11).  Every fixture is
    # a temp file; the repository objects used are the real anchors
    # (e8c06400 / 0438f5b2 / 1f2e3a23) plus a hermetic replay commit S.
    local replay_s replay_bad replay_ref play_tree bad_tree
    replay_ref="refs/rbselftest/p17-replay-$$"
    replay_s="$(make_replay_commit || true)"
    replay_bad="$(make_replay_commit crates/.p17-selftest-product || true)"
    play_tree=""
    bad_tree=""
    if [ -n "${replay_s}" ]; then
        git update-ref "${replay_ref}" "${replay_s}" 2>/dev/null || true
        play_tree="$(product_tree_digest "${replay_s}")"
    fi
    if [ -n "${replay_bad}" ]; then
        bad_tree="$(product_tree_digest "${replay_bad}")"
    fi

    # N1: positive acceptance -- S^ = e8c06400, the replay ref points at S,
    # product paths unchanged, started_at later than batch B.
    write_batch_fixture "${tmp}" n1 "${replay_s}" "${replay_s}" "${replay_s}" \
        "${play_tree}" "1" "0" ""
    if [ -n "${replay_s}" ] &&
        check_batch_order "${tmp}/n1.json" "${P17_BATCH_B_LITERAL}" "${replay_ref}" \
            >"${tmp}/n1.out" 2>&1; then
        echo "P17_SELFTEST_BATCH_ORDER_LATE_START=ok"
    else
        echo "P17_SELFTEST_BATCH_ORDER_LATE_START=failed"
        cat "${tmp}/n1.out" >&2
        rc=1
    fi

    # N2: S^ != e8c06400 (source_head is the batch B delivery itself).
    write_batch_fixture "${tmp}" n2 "${P17_BATCH_B_LITERAL}" "${P17_BATCH_B_LITERAL}" \
        "${P17_BATCH_B_LITERAL}" "${play_tree}" "1" "0" ""
    git update-ref "${replay_ref}" "${P17_BATCH_B_LITERAL}" 2>/dev/null || true
    if check_batch_order "${tmp}/n2.json" "${P17_BATCH_B_LITERAL}" "${replay_ref}" \
        >"${tmp}/n2.out" 2>&1; then
        echo "P17_SELFTEST_BATCH_ORDER_SELF=failed"; rc=1
    else
        echo "P17_SELFTEST_BATCH_ORDER_SELF=ok"
    fi

    # N3: source_head is a descendant of the batch B delivery.
    write_batch_fixture "${tmp}" n3 1f2e3a23 1f2e3a23 1f2e3a23 "${play_tree}" "1" "0" ""
    git update-ref "${replay_ref}" 1f2e3a23 2>/dev/null || true
    if check_batch_order "${tmp}/n3.json" "${P17_BATCH_B_LITERAL}" "${replay_ref}" \
        >"${tmp}/n3.out" 2>&1; then
        echo "P17_SELFTEST_BATCH_ORDER_DESCENDANT=failed"; rc=1
    else
        echo "P17_SELFTEST_BATCH_ORDER_DESCENDANT=ok"
    fi

    # N3b: the replay diff leaks a product path.
    write_batch_fixture "${tmp}" n3b "${replay_bad}" "${replay_bad}" "${replay_bad}" \
        "${bad_tree}" "1" "0" ""
    if [ -n "${replay_bad}" ]; then
        git update-ref "${replay_ref}" "${replay_bad}" 2>/dev/null || true
        if ! check_batch_order "${tmp}/n3b.json" "${P17_BATCH_B_LITERAL}" "${replay_ref}" \
            >"${tmp}/n3b.out" 2>&1; then
            echo "P17_SELFTEST_BATCH_ORDER_PRODUCT=ok"
        else
            echo "P17_SELFTEST_BATCH_ORDER_PRODUCT=failed"; rc=1
        fi
    else
        echo "P17_SELFTEST_BATCH_ORDER_PRODUCT=failed"; rc=1
    fi

    # N3c: the replay ref must point at S even when everything else matches.
    write_batch_fixture "${tmp}" nref "${replay_s}" "${replay_s}" "${replay_s}" \
        "${play_tree}" "1" "0" ""
    git update-ref "${replay_ref}" "${P17_BATCH_B_LITERAL}" 2>/dev/null || true
    if check_batch_order "${tmp}/nref.json" "${P17_BATCH_B_LITERAL}" "${replay_ref}" \
        >"${tmp}/nref.out" 2>&1; then
        echo "P17_SELFTEST_BATCH_ORDER_REF=failed"; rc=1
    else
        echo "P17_SELFTEST_BATCH_ORDER_REF=ok"
    fi
    git update-ref "${replay_ref}" "${replay_s}" 2>/dev/null || true

    # N4: the artifact identity source_head differs from the run file.
    write_batch_fixture "${tmp}" n4 1f2e3a23 "${replay_s}" "${replay_s}" \
        "${play_tree}" "1" "0" ""
    if check_batch_order "${tmp}/n4.json" "${P17_BATCH_B_LITERAL}" "${replay_ref}" \
        >"${tmp}/n4.out" 2>&1; then
        echo "P17_SELFTEST_BATCH_ORDER_HEAD_MISMATCH=failed"; rc=1
    else
        echo "P17_SELFTEST_BATCH_ORDER_HEAD_MISMATCH=ok"
    fi

    # N5: the on-disk artifact sha256 differs from the run file.
    write_batch_fixture "${tmp}" n5 "${replay_s}" "${replay_s}" "${replay_s}" \
        "${play_tree}" "1" "0" ""
    edit_run_field "${tmp}/n5.json" sha256 \
        0000000000000000000000000000000000000000000000000000000000000000
    if check_batch_order "${tmp}/n5.json" "${P17_BATCH_B_LITERAL}" "${replay_ref}" \
        >"${tmp}/n5.out" 2>&1; then
        echo "P17_SELFTEST_BATCH_ORDER_SHA=failed"; rc=1
    else
        echo "P17_SELFTEST_BATCH_ORDER_SHA=ok"
    fi

    # N6: a missing run field is missing evidence, never a skip.
    write_batch_fixture "${tmp}" n6 "${replay_s}" "${replay_s}" "${replay_s}" \
        "${play_tree}" "1" "0" ""
    drop_run_field "${tmp}/n6.json" source_head
    if check_batch_order "${tmp}/n6.json" "${P17_BATCH_B_LITERAL}" "${replay_ref}" \
        >"${tmp}/n6.out" 2>&1; then
        echo "P17_SELFTEST_BATCH_ORDER_MISSING=failed"; rc=1
    elif grep -q '^P17_BATCH_A_BINDING=missing-evidence$' "${tmp}/n6.out"; then
        echo "P17_SELFTEST_BATCH_ORDER_MISSING=ok"
    else
        echo "P17_SELFTEST_BATCH_ORDER_MISSING=failed wrong binding"; rc=1
    fi

    # N7: PRODUCT_TREE_CLEAN=0 is rejected.
    write_batch_fixture "${tmp}" n7 "${replay_s}" "${replay_s}" "${replay_s}" \
        "${play_tree}" "0" "0" ""
    if check_batch_order "${tmp}/n7.json" "${P17_BATCH_B_LITERAL}" "${replay_ref}" \
        >"${tmp}/n7.out" 2>&1; then
        echo "P17_SELFTEST_BATCH_ORDER_DIRTY_TREE=failed"; rc=1
    else
        echo "P17_SELFTEST_BATCH_ORDER_DIRTY_TREE=ok"
    fi

    # N8: the retired R81 marker must be rejected wherever it appears.
    write_batch_fixture "${tmp}" n8 "${replay_s}" "${replay_s}" "${replay_s}" \
        "${play_tree}" "1" "0" "P17_BATCH_A_BEFORE_B=pending"
    if check_batch_order "${tmp}/n8.json" "${P17_BATCH_B_LITERAL}" "${replay_ref}" \
        >"${tmp}/n8.out" 2>&1; then
        echo "P17_SELFTEST_BATCH_ORDER_MALFORMED=failed"; rc=1
    else
        echo "P17_SELFTEST_BATCH_ORDER_MALFORMED=ok"
    fi

    # N9: zero or two identity sets in the artifact are both rejected.
    write_batch_fixture "${tmp}" n9 "${replay_s}" "${replay_s}" "${replay_s}" \
        "${play_tree}" "1" "0" ""
    grep -v '^linux-gate:' "${tmp}/n9.log" >"${tmp}/n9-zero.log"
    retarget_run "${tmp}/n9.json" "${tmp}/n9-zero.log" "${tmp}/n9-zero.json"
    {
        cat "${tmp}/n9.log"
        printf 'linux-gate: source_head=%s\n' "${P17_BATCH_B_LITERAL}"
        printf 'linux-gate: snapshot_tree=%s snapshot_sha=%s\n' \
            "$(git rev-parse "${P17_BATCH_B_LITERAL}^{tree}")" "${P17_BATCH_B_LITERAL}"
    } >"${tmp}/n9-double.log"
    retarget_run "${tmp}/n9.json" "${tmp}/n9-double.log" "${tmp}/n9-double.json"
    n9_ok=1
    if check_batch_order "${tmp}/n9-zero.json" "${P17_BATCH_B_LITERAL}" "${replay_ref}" \
        >"${tmp}/n9-zero.out" 2>&1; then
        n9_ok=0
    fi
    if check_batch_order "${tmp}/n9-double.json" "${P17_BATCH_B_LITERAL}" "${replay_ref}" \
        >"${tmp}/n9-double.out" 2>&1; then
        n9_ok=0
    fi
    if [ "${n9_ok}" -eq 1 ]; then
        echo "P17_SELFTEST_BATCH_ARTIFACT_IDENTITY=ok"
    else
        echo "P17_SELFTEST_BATCH_ARTIFACT_IDENTITY=failed"; rc=1
    fi

    # N10: OVERALL_RC=1 or a missing OVERALL_RC line is rejected.
    write_batch_fixture "${tmp}" n10a "${replay_s}" "${replay_s}" "${replay_s}" \
        "${play_tree}" "1" "1" ""
    write_batch_fixture "${tmp}" n10b "${replay_s}" "${replay_s}" "${replay_s}" \
        "${play_tree}" "1" "0" ""
    grep -v '^P17_GATE_OVERALL_RC=' "${tmp}/n10b.log" >"${tmp}/n10b-missing.log"
    retarget_run "${tmp}/n10b.json" "${tmp}/n10b-missing.log" "${tmp}/n10b-missing.json"
    n10_ok=1
    if check_batch_order "${tmp}/n10a.json" "${P17_BATCH_B_LITERAL}" "${replay_ref}" \
        >"${tmp}/n10a.out" 2>&1; then
        n10_ok=0
    fi
    if check_batch_order "${tmp}/n10b-missing.json" "${P17_BATCH_B_LITERAL}" "${replay_ref}" \
        >"${tmp}/n10b.out" 2>&1; then
        n10_ok=0
    fi
    if [ "${n10_ok}" -eq 1 ]; then
        echo "P17_SELFTEST_BATCH_OVERALL_RC=ok"
    else
        echo "P17_SELFTEST_BATCH_OVERALL_RC=failed"; rc=1
    fi

    # N11: a final tree without the batch B delivery is rejected.
    write_batch_fixture "${tmp}" n11 "${replay_s}" "${replay_s}" "${replay_s}" \
        "${play_tree}" "1" "0" ""
    if check_batch_order "${tmp}/n11.json" "${P17_SOURCE_HEAD_LITERAL}" "${replay_ref}" \
        >"${tmp}/n11.out" 2>&1; then
        echo "P17_SELFTEST_BATCH_B_ANCESTRY=failed"; rc=1
    else
        echo "P17_SELFTEST_BATCH_B_ANCESTRY=ok"
    fi

    # N12 (85th revision): a direct run (no snapshot identity) is rejected.
    write_batch_fixture "${tmp}" n12 "${replay_s}" "${replay_s}" "${replay_s}" \
        "${play_tree}" "1" "0" "" "direct"
    if check_batch_order "${tmp}/n12.json" "${P17_BATCH_B_LITERAL}" "${replay_ref}" \
        >"${tmp}/n12.out" 2>&1; then
        echo "P17_SELFTEST_BATCH_IDENTITY_BASIS=failed"; rc=1
    else
        echo "P17_SELFTEST_BATCH_IDENTITY_BASIS=ok"
    fi

    git update-ref -d "${replay_ref}" 2>/dev/null || true

    rm -rf "${tmp}"
    echo "P17_SELFTEST_RC=${rc}"
    return "${rc}"
}

if [ "${1:-}" = "--selftest" ]; then
    selftest
    exit $?
fi

usage() {
    printf 'usage: %s --batch a|b | --final | --selftest | --check-batch-order <run-file> [<tree-ref>]\n' "$0" >&2
}

if [ "${1:-}" = "--check-batch-order" ]; then
    shift
    case "${1:-}" in
        "")
            usage
            exit 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
    esac
    run_file="$1"
    shift || true
    check_batch_order "${run_file}" "${1:-}"
    exit $?
fi

MODE="final"
case "${1:-}" in
    ""|--final) MODE="final" ;;
    --batch)
        case "${2:-}" in
            a|b) MODE="batch-${2}" ;;
            *) usage; exit 2 ;;
        esac
        ;;
    *) usage; exit 2 ;;
esac

overall=0
run_step() {
    local name="$1"; shift
    echo "=== P17_STEP ${name} ==="
    "$@"
    local rc=$?
    echo "P17_STEP_RC ${name}=${rc}"
    [ "${rc}" -eq 0 ] || overall=1
    return 0
}

contract_superset_ok() {
    "${PYTHON_BIN}" -I - "$1" <<'PY'
import sys
import xml.etree.ElementTree as ET

try:
    tree = ET.parse(sys.argv[1])
except (OSError, ET.ParseError):
    raise SystemExit(1)
classes = [case.get("classname", "") for case in tree.iter("testcase")]


def covered(prefix):
    return any(name == prefix or name.startswith(prefix + ".") for name in classes)


raise SystemExit(0 if covered("tests.config") and covered("tests.common") else 1)
PY
}

provenance_fresh() {
    "${PYTHON_BIN}" -I - "${GATE_START_EPOCH}" <<'PY'
import os
import sys

try:
    stamp = os.stat("out/runtime_provenance.json").st_mtime
except OSError:
    raise SystemExit(1)
raise SystemExit(0 if stamp >= float(sys.argv[1]) else 1)
PY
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

contract_leg() {
    # argv: <rust|python> <obs|mgmt>
    local runtime="$1" leg="$2"
    if [ "${runtime}" = "rust" ]; then
        MOTOR_RUNTIME_COORDINATOR=rust MOTOR_RUNTIME_STRICT=1 \
            MOTOR_RUNTIME_COORDINATOR_ROLE="${leg}" \
            bash tests/run_tests.sh tests/config tests/common \
            "tests/contract/coordinator/${leg}/" \
            --junitxml "out/p17-contract-${leg}.xml" \
            --meta "out/p17-contract-${leg}.meta.json"
        local rc=$?
        echo "P17_STEP_RC contract-${leg}=${rc}"
        [ "${rc}" -eq 0 ] || overall=1
        if contract_superset_ok "out/p17-contract-${leg}.xml"; then
            echo "P17_CONTRACT_$(printf '%s' "${leg}" | tr '[:lower:]' '[:upper:]')_SUPERSET=ok"
        else
            echo "P17_CONTRACT_$(printf '%s' "${leg}" | tr '[:lower:]' '[:upper:]')_SUPERSET=failed"
            overall=1
        fi
        if "${PYTHON_BIN}" -I scripts/check_pytest_baseline.py \
            --junit "out/p17-contract-${leg}.xml" --platform linux \
            --meta "out/p17-contract-${leg}.meta.json" \
            --scope "tests/contract/coordinator/${leg}/" \
            >"out/p17-contract-${leg}-baseline.log" 2>&1; then
            echo "P17_CONTRACT_$(printf '%s' "${leg}" | tr '[:lower:]' '[:upper:]')_BASELINE=ok"
        else
            echo "P17_CONTRACT_$(printf '%s' "${leg}" | tr '[:lower:]' '[:upper:]')_BASELINE=failed"
            cat "out/p17-contract-${leg}-baseline.log" >&2
            overall=1
        fi
        if "${PYTHON_BIN}" -I tools/parity/check_skips.py \
            --junit "out/p17-contract-${leg}.xml" --platform linux \
            >"out/p17-contract-${leg}-skips.log" 2>&1; then
            echo "P17_CONTRACT_$(printf '%s' "${leg}" | tr '[:lower:]' '[:upper:]')_SKIPS=ok"
        else
            echo "P17_CONTRACT_$(printf '%s' "${leg}" | tr '[:lower:]' '[:upper:]')_SKIPS=failed"
            cat "out/p17-contract-${leg}-skips.log" >&2
            overall=1
        fi
        return 0
    fi
    MOTOR_RUNTIME_COORDINATOR=python MOTOR_RUNTIME_STRICT=0 \
        MOTOR_RUNTIME_COORDINATOR_ROLE="${leg}" MOTOR_TEST_NO_INSTALL=1 \
        bash tests/run_tests.sh tests/config tests/common \
        "tests/contract/coordinator/${leg}/" \
        --junitxml "out/p17-contract-${leg}-python.xml" \
        --meta "out/p17-contract-${leg}-python.meta.json"
    local rc=$?
    echo "P17_STEP_RC contract-python-${leg}=${rc}"
    [ "${rc}" -eq 0 ] || overall=1
    if contract_superset_ok "out/p17-contract-${leg}-python.xml"; then
        echo "P17_CONTRACT_PY_$(printf '%s' "${leg}" | tr '[:lower:]' '[:upper:]')_SUPERSET=ok"
    else
        echo "P17_CONTRACT_PY_$(printf '%s' "${leg}" | tr '[:lower:]' '[:upper:]')_SUPERSET=failed"
        overall=1
    fi
    if "${PYTHON_BIN}" -I scripts/check_pytest_baseline.py \
        --junit "out/p17-contract-${leg}-python.xml" --platform linux \
        --meta "out/p17-contract-${leg}-python.meta.json" \
        --scope "tests/contract/coordinator/${leg}/" \
        >"out/p17-contract-${leg}-python-baseline.log" 2>&1; then
        echo "P17_CONTRACT_PY_$(printf '%s' "${leg}" | tr '[:lower:]' '[:upper:]')_BASELINE=ok"
    else
        echo "P17_CONTRACT_PY_$(printf '%s' "${leg}" | tr '[:lower:]' '[:upper:]')_BASELINE=failed"
        cat "out/p17-contract-${leg}-python-baseline.log" >&2
        overall=1
    fi
    if "${PYTHON_BIN}" -I tools/parity/check_skips.py \
        --junit "out/p17-contract-${leg}-python.xml" --platform linux \
        >"out/p17-contract-${leg}-python-skips.log" 2>&1; then
        echo "P17_CONTRACT_PY_$(printf '%s' "${leg}" | tr '[:lower:]' '[:upper:]')_SKIPS=ok"
    else
        echo "P17_CONTRACT_PY_$(printf '%s' "${leg}" | tr '[:lower:]' '[:upper:]')_SKIPS=failed"
        cat "out/p17-contract-${leg}-python-skips.log" >&2
        overall=1
    fi
}

role_build() {
    MOTOR_RUNTIME_BIN_DIR="${MOTOR_RUNTIME_BIN_DIR:-$PWD/target/debug}"
    export MOTOR_RUNTIME_BIN_DIR
    ROLE_BIN="${MOTOR_RUNTIME_BIN_DIR}/motor-coordinator"
    # 85th revision: a stale binary from an earlier tree must not produce a
    # green drill.  Delete the target first, then require a fresh mtime.
    rm -f "${ROLE_BIN}"
    run_step build cargo build -p motor-coordinator-api --bin motor-coordinator --locked
    if [ -x "${ROLE_BIN}" ]; then
        ROLE_BIN_ABS="$(cd "${MOTOR_RUNTIME_BIN_DIR}" && pwd)/motor-coordinator"
        echo "P17_ROLE_BIN=${ROLE_BIN_ABS}"
        if "${PYTHON_BIN}" -I -c \
            'import os,sys;sys.exit(0 if os.stat(sys.argv[1]).st_mtime >= float(sys.argv[2]) else 1)' \
            "${ROLE_BIN_ABS}" "${GATE_START_EPOCH}"; then
            echo "P17_ROLE_BIN_FRESH=1"
        else
            echo "P17_ROLE_BIN_FRESH=0"
            overall=1
        fi
    else
        echo "P17_ROLE_BIN=missing"
        echo "P17_ROLE_BIN_FRESH=0"
        overall=1
    fi
}

batch_targets() {
    local targets="$1" target
    for target in ${targets}; do
        list_log="out/p17-${target}-list.log"
        cargo test -p motor-coordinator-api --test "${target}" --locked -- --list \
            >"${list_log}" 2>&1
        list_rc=$?
        count="$(list_count "${list_log}")"
        count="${count:-0}"
        if [ "${list_rc}" -eq 0 ] && [ "${count}" -ge 1 ]; then
            echo "P17_LIST ${target}=${count}"
        else
            echo "P17_LIST ${target}=0"
            overall=1
        fi
        run_step "${target}" cargo test -p motor-coordinator-api --test "${target}" --locked
    done
    return 0
}

provenance_block() {
    local batch="$1"
    if provenance_fresh; then
        echo "P17_PROVENANCE_FRESH=ok"
    else
        echo "P17_PROVENANCE_FRESH=stale"
        overall=1
    fi
    if [ "${batch}" = "a" ]; then
        # 85th revision: batch A asserts the four role rows only.  The
        # components.coordinator.actual derivation is a batch B product
        # (0438f5b2); on the replay tree it is "rust" by design.
        run_step provenance-batch-a "${PYTHON_BIN}" -I -c \
            'import json;r=json.load(open("out/runtime_provenance.json"))["components"]["coordinator"];ro=r["roles"];assert ro["obs"]["actual"]=="rust" and ro["obs"]["degraded"] is False and ro["obs"].get("binary_sha256") and ro["daemon"]["actual"]=="python" and ro["mgmt"]["actual"]=="python" and ro["infer"]["actual"]=="python"'
    else
        run_step provenance-batch-b "${PYTHON_BIN}" -I -c \
            'import json;r=json.load(open("out/runtime_provenance.json"))["components"]["coordinator"];ro=r["roles"];assert ro["mgmt"]["actual"]=="rust" and ro["mgmt"]["degraded"] is False and ro["mgmt"].get("binary_sha256") and ro["daemon"]["actual"]=="python" and ro["infer"]["actual"]=="python" and r["actual"]=="python"'
    fi
}

entry_negative_control() {
    MOTOR_RUNTIME_COORDINATOR=rust MOTOR_RUNTIME_STRICT=1 MOTOR_RUNTIME_COORDINATOR_ROLE=obs \
        bash scripts/motor-run --component coordinator --role obs --print-entry \
        >out/p17-entry-obs.log 2>&1
    local rc=$?
    if [ "${rc}" -eq 0 ] && ! grep -q 'motor-coordinator' out/p17-entry-obs.log; then
        echo "P17_ENTRY_OBS=ok"
    else
        echo "P17_ENTRY_OBS=failed"
        cat out/p17-entry-obs.log >&2
        overall=1
    fi
}

role_drill() {
    local stdout rc
    stdout="$(mktemp)"
    bash scripts/role_supervision_drill.sh >"${stdout}" 2>&1
    rc=$?
    cat "${stdout}"
    if [ "${rc}" -ne 0 ] || ! drill_markers_ok "${stdout}"; then
        overall=1
    fi
    rm -f "${stdout}"
}

fixtures_block() {
    echo "P17_MANIFEST_BASELINE=${P17_BASELINE_LITERAL}"
    if ! git cat-file -e "${P17_BASELINE_LITERAL}:fixtures/manifests/p17.json" 2>/dev/null; then
        echo "P17_MANIFEST_BASELINE_ABSENT=1"
    fi
    # 85th revision: MODE is driven by the fixture path, never by whether
    # out/gate-p17.json already exists.  first = the shard is being created
    # (the normal first->final pair reuses the same artifact, so both records
    # say "first"); refresh = a real regeneration whose shard sha change is
    # recorded in decisions/.
    if [ -f decisions/p17-manifest-refresh.md ] &&
        grep -qx 'P17_MANIFEST_MODE=refresh' decisions/p17-manifest-refresh.md; then
        echo "P17_MANIFEST_MODE=refresh"
    else
        echo "P17_MANIFEST_MODE=first"
    fi
    run_step manifest-append-only "${PYTHON_BIN}" -I scripts/check_manifest_append_only.py \
        --at "${P17_BASELINE_LITERAL}" --path fixtures/manifests/p17.json \
        --out out/p17-manifest-append.json
    run_step manifest-history "${PYTHON_BIN}" -I scripts/check_manifest_append_only.py \
        --history --path fixtures/manifests/
    local appended
    appended="$("${PYTHON_BIN}" -I - <<'PY'
import json

try:
    with open("out/p17-manifest-append.json", encoding="utf-8") as handle:
        document = json.load(handle)
except (OSError, ValueError):
    document = {}
print(document.get("appended", 0))
PY
)"
    appended="${appended:-0}"
    echo "P17_MANIFEST_APPENDED=${appended}"
    [ "${appended}" -ge 1 ] || overall=1
    if min_corpus_ok fixtures/manifests/p17.json; then
        echo "P17_MIN_CORPUS_OK=1"
    else
        echo "P17_MIN_CORPUS_OK=0"
        overall=1
    fi
}

wheel_block() {
    run_step wheel-build bash build.sh
    run_step wheel bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist
    local wheel member_rc=1
    wheel="$(find dist -maxdepth 1 -name 'motor-*.whl' -print -quit 2>/dev/null || true)"
    if [ -n "${wheel}" ]; then
        if "${PYTHON_BIN}" -I - "${wheel}" <<'PY'
import json
import sys
import zipfile

required = {
    "motor/coordinator/bin/motor-coordinator",
    "motor/coordinator/bin/motor-register",
}
expect = set(json.load(open("capabilities/wheel-expect.json", encoding="utf-8"))["required_members"])
try:
    with zipfile.ZipFile(sys.argv[1]) as archive:
        names = set(archive.namelist())
except (OSError, zipfile.BadZipFile):
    raise SystemExit(1)
raise SystemExit(0 if required <= names and required <= expect else 1)
PY
        then
            for member in motor/coordinator/bin/motor-coordinator motor/coordinator/bin/motor-register; do
                echo "P17_WHEEL_MEMBER ${member}=present"
            done
            echo "P17_WHEEL_SHA256=$(sha256sum "${wheel}" | awk '{print $1}')"
            member_rc=0
        fi
    fi
    if [ "${member_rc}" -ne 0 ]; then
        echo "P17_WHEEL_MEMBER=missing"
        overall=1
    fi
}

closing_block() {
    local log
    # A34.4: `--check` validates the generated aggregate; generate it first so a
    # missing out/not-proven-p17.json is never a vacuous pass or a hard error.
    run_step not-proven-write bash scripts/write_not_proven.sh --phase p17
    log="$(attempt_log p17-closing-a)"
    {
        identity_lines
        bash scripts/write_not_proven.sh --phase p17 --check
    } >"${log}" 2>&1
    local rc=$?
    echo "P17_CLOSING_A=${log}"
    echo "P17_STEP_RC not-proven-check=${rc}"
    [ "${rc}" -eq 0 ] || { cat "${log}" >&2; overall=1; }
    log="$(attempt_log p17-closing-c)"
    {
        identity_lines
        bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p17
    } >"${log}" 2>&1
    rc=$?
    echo "P17_CLOSING_C=${log}"
    echo "P17_STEP_RC resolution-audit=${rc}"
    [ "${rc}" -eq 0 ] || { cat "${log}" >&2; overall=1; }
}

artifact_begin() {
    ARTIFACT="$1"
    exec 3>&1
    exec >"${ARTIFACT}" 2>&1
}

artifact_end() {
    local replay="$1"
    if [ "${replay}" = "replay" ]; then
        exec 1>&3 2>&3
        cat "${ARTIFACT}"
    else
        exec 1>&3 2>&3
    fi
}

GATE_START_EPOCH="$(date +%s)"
STARTED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
export MOTOR_RUNTIME_CONTROLLER=python
export MOTOR_RUNTIME_NODEMANAGER=python
export MOTOR_RUNTIME_DEPLOYER=python
export MOTOR_TEST_NO_INSTALL=1

case "${MODE}" in
    batch-a)
        # A stale run file from an earlier red attempt must never be reused.
        rm -f "${P17_RUN_FILE}"
        ARTIFACT="$(attempt_log p17-batch-a)"
        artifact_begin "${ARTIFACT}"
        identity_lines
        P17_BASIS="$(identity_basis)"
        echo "P17_IDENTITY_BASIS=${P17_BASIS}"
        [ "${P17_BASIS}" = "snapshot" ] || overall=1
        echo "P17_ENV MOTOR_RUNTIME_COORDINATOR=rust MOTOR_RUNTIME_STRICT=1 MOTOR_RUNTIME_COORDINATOR_ROLE=obs MOTOR_TEST_NO_INSTALL=1 ROLE=obs"
        role_build
        batch_targets "${P17_BATCH_A_TARGETS}"
        run_step crate-tests cargo test -p motor-coordinator-api --locked
        contract_leg rust obs
        provenance_block a
        entry_negative_control
        role_drill
        # R83-4: batch A binding markers.  Under linux-gate the identity line
        # resolves source_head to the replay tree S (HEAD^ of the snapshot), and
        # the product paths must be byte-identical to e8c06400.
        batch_source_head="$(identity_value source_head)"
        batch_snapshot_tree="$(identity_value snapshot_tree)"
        batch_snapshot_sha="$(identity_value snapshot_sha)"
        batch_product_tree="$(product_tree_digest "${batch_source_head}")"
        batch_clean=0
        # The replay tree S must have the product baseline as its parent; a
        # batch A run anywhere else is red even before --final re-checks it.
        if [ -z "${batch_source_head}" ] || [ -z "${batch_snapshot_sha}" ] || \
            [ -z "${batch_product_tree}" ] || \
            [ "$(git rev-parse "${batch_source_head}^" 2>/dev/null || true)" != \
                "${P17_SOURCE_HEAD_LITERAL}" ]; then
            overall=1
        fi
        if git diff --quiet "${batch_source_head}" "${batch_snapshot_sha}" -- \
            "${P17_PRODUCT_PATHS[@]}"; then
            batch_clean=1
        else
            overall=1
        fi
        echo "P17_BATCH_A_SOURCE_HEAD=${batch_source_head}"
        echo "P17_BATCH_A_PRODUCT_TREE=${batch_product_tree}"
        echo "P17_BATCH_A_PRODUCT_TREE_CLEAN=${batch_clean}"
        if [ "${overall}" -eq 0 ]; then
            echo "P17_BATCH_A_EVIDENCE_READY=1"
        else
            echo "P17_BATCH_A_EVIDENCE_READY=0"
        fi
        echo "P17_GATE_OVERALL_RC=${overall}"
        artifact_end no-replay
        # R83-4: the run file exists only for a green batch A artifact; the
        # sha256 covers the artifact exactly as written above.
        if [ "${overall}" -eq 0 ]; then
            sha="$(sha256sum "${ARTIFACT}" | awk '{print $1}')"
            "${PYTHON_BIN}" -I - "${P17_RUN_FILE}" "${STARTED_AT}" "${ARTIFACT}" \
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
        ARTIFACT="$(attempt_log p17-batch-b)"
        artifact_begin "${ARTIFACT}"
        identity_lines
        P17_BASIS="$(identity_basis)"
        echo "P17_IDENTITY_BASIS=${P17_BASIS}"
        [ "${P17_BASIS}" = "snapshot" ] || overall=1
        echo "P17_ENV MOTOR_RUNTIME_COORDINATOR=rust MOTOR_RUNTIME_STRICT=1 MOTOR_RUNTIME_COORDINATOR_ROLE=mgmt MOTOR_TEST_NO_INSTALL=1 ROLE=mgmt"
        if [ ! -f "${P17_RUN_FILE}" ]; then
            overall=1
        fi
        ensure_replay_ref
        role_build
        batch_targets "${P17_BATCH_B_TARGETS}"
        contract_leg rust mgmt
        provenance_block b
        if ! check_batch_order "${P17_RUN_FILE}"; then
            overall=1
        fi
        echo "P17_GATE_OVERALL_RC=${overall}"
        artifact_end no-replay
        cat "${ARTIFACT}"
        exit "${overall}"
        ;;
    final)
        ARTIFACT="$(attempt_log p17-final)"
        artifact_begin "${ARTIFACT}"
        identity_lines
        P17_BASIS="$(identity_basis)"
        echo "P17_IDENTITY_BASIS=${P17_BASIS}"
        [ "${P17_BASIS}" = "snapshot" ] || overall=1
        ensure_replay_ref
        role_build
        batch_targets "${P17_TARGETS}"
        run_step crate-tests cargo test -p motor-coordinator-api --locked
        echo "P17_ENV MOTOR_RUNTIME_COORDINATOR=python MOTOR_RUNTIME_STRICT=0 MOTOR_RUNTIME_COORDINATOR_ROLE=obs MOTOR_TEST_NO_INSTALL=1 ROLE=obs"
        contract_leg python obs
        echo "P17_ENV MOTOR_RUNTIME_COORDINATOR=python MOTOR_RUNTIME_STRICT=0 MOTOR_RUNTIME_COORDINATOR_ROLE=mgmt MOTOR_TEST_NO_INSTALL=1 ROLE=mgmt"
        contract_leg python mgmt
        echo "P17_CONTRACT_PY_LEGS=2"
        fixtures_block
        run_step features bash scripts/check_deps_dag.sh --stage features --current-phase p17
        closing_block
        wheel_block
        rollback_stdout="$(mktemp)"
        bash scripts/p17_rollback.sh --main >"${rollback_stdout}" 2>&1
        rollback_rc=$?
        # The rollback log owns its identity line; do not duplicate it into the
        # final artifact (artifact headers allow exactly one snapshot_tree).
        grep -v '^linux-gate:' "${rollback_stdout}" || true
        if [ "${rollback_rc}" -ne 0 ] || ! rollback_marker_ok "${rollback_stdout}"; then
            overall=1
        fi
        rm -f "${rollback_stdout}"
        if ! check_batch_order "${P17_RUN_FILE}"; then
            overall=1
        fi
        echo "P17_GATE_OVERALL_RC=${overall}"
        artifact_end no-replay
        cat "${ARTIFACT}"
        exit "${overall}"
        ;;
esac

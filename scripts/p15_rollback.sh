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
# p15 rollback producer (PLAN §p15 细节 /「统一回滚验证谓词」).
#
#   P15_BATCH1_COMMITS="<sha> ..." P15_BATCH1_TIP="<sha>" \
#   P15_BATCH2_COMMITS="<sha> ..." \
#       bash scripts/p15_rollback.sh --segment 1
#   bash scripts/p15_rollback.sh --segment 2
#   bash scripts/p15_rollback.sh --main
#   bash scripts/p15_rollback.sh --selftest
#
# `--main` is the only producer of `P15_ROLLBACK_MAIN=0`. It reverts both
# batches in a detached worktree and checks that the p15 modules are gone,
# `cargo check --workspace --locked` is rc0 and the pre-p15 `motor-router`
# tests still pass. `motor-router` itself was delivered by p14, so the
# member/`Cargo.lock` predicate is about the p15 modules, not the crate; see
# `decisions/p15-rollback-scope.md`.
set -u

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

# Chronological commit lists, supplied by the operator/evidence step.
BATCH1_COMMITS="${P15_BATCH1_COMMITS:-}"
BATCH1_TIP="${P15_BATCH1_TIP:-}"
BATCH2_COMMITS="${P15_BATCH2_COMMITS:-}"
# 77th revision: a phase-owned fix-up commit (fixture shard + A2 allowlist)
# registers as a third rollback segment; it is not a new delivery batch.
BATCH3_COMMITS="${P15_BATCH3_COMMITS:-}"
# Local HEAD used as the drill base. The linux-gate runner executes on a
# snapshot commit that does not exist in the local repository, so the record
# step could not resolve it; pin the real head here.
HEAD_BASE="${P15_HEAD_BASE:-}"
# Auditable pointer carried by every CONFLICT_RESOLVED line (R65-2(b)).
P15_ROLLBACK_DECISION="${P15_ROLLBACK_DECISION:-decisions/p15-rollback-scope.md}"
P15_MODULES=(
    crates/motor-router/src/dispatch.rs
    crates/motor-router/src/dispatch_session.rs
    crates/motor-router/src/metaserver.rs
    crates/motor-router/src/rescheduler.rs
    crates/motor-router/src/strategies
)
# The five named targets delivered by p15 (76th revision rollback predicate).
P15_TARGETS=(
    router_selection
    coordination_mode
    metaserver_callbacks
    rescheduler_plans
    dispatch_replay
)
P15_LIB="crates/motor-router/src/lib.rs"

PYTHON_BIN="${MOTOR_INTEROP_PYTHON:-python3}"
VENV="/srv/workspace/mindie-motor-gate/venv311"
if [ -x "${VENV}/bin/python3" ]; then
    export PATH="${VENV}/bin:${PATH}"
    if [ -z "${MOTOR_INTEROP_PYTHON:-}" ]; then
        PYTHON_BIN="${VENV}/bin/python3"
    fi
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
        printf 'linux-gate: source_head=%s
linux-gate: snapshot_tree=%s snapshot_sha=%s
'             "$(git rev-parse HEAD^)" "$(git rev-parse HEAD^{tree})" "$(git rev-parse HEAD)"
    fi
}

latest_log() {
    ls -1 out/"$1".attempt*.log 2>/dev/null | sort -V | tail -1
}

# 76th revision (§Phases p15): the p15 surface is the five named targets plus
# the `dispatch`/`strategies` modules. The crate itself stays (delivered by
# p14), so the member/`Cargo.lock` predicate does not apply.
surface_ok() {
    local metadata="$1" lib="$2"
    shift 2
    [ -r "${metadata}" ] && [ -r "${lib}" ] || return 1
    "${PYTHON_BIN}" -I - "${metadata}" "$@" <<'PY' || return 1
import json
import sys

metadata_path = sys.argv[1]
wanted = set(sys.argv[2:])
with open(metadata_path, encoding="utf-8") as handle:
    data = json.load(handle)
present = {
    target["name"]
    for package in data.get("packages", [])
    for target in package.get("targets", [])
    if target.get("kind") == ["test"]
}
left = sorted(wanted & present)
if left:
    print("p15 targets still present: %s" % left)
    raise SystemExit(1)
PY
    if grep -Eq '^pub mod (dispatch|strategies);' "${lib}"; then
        return 1
    fi
    return 0
}

resolve_conflicts() {
    local sha="$1" path strategy
    for path in $(git diff --name-only --diff-filter=U); do
        # "theirs" is the reverted result: keep it, or delete when the revert
        # removes the path (modify/delete conflict).
        if git checkout --theirs -- "${path}" 2>/dev/null; then
            strategy="theirs"
        else
            git rm -f -- "${path}" 2>/dev/null || true
            strategy="rm"
        fi
        git add -A -- "${path}" 2>/dev/null || true
        echo "CONFLICT_RESOLVED sha=${sha} path=${path} strategy=${strategy} decision=${P15_ROLLBACK_DECISION}"
    done
    GIT_EDITOR=true git revert --continue >/dev/null 2>&1
}

revert_all() {
    local log="$1" sha rc overall=0
    shift
    for sha in "$@"; do
        git revert --no-edit "${sha}" >>"${log}" 2>&1
        rc=$?
        if [ "${rc}" -ne 0 ]; then
            resolve_conflicts "${sha}" >>"${log}" 2>&1
            rc=$?
        fi
        echo "REVERT_OK sha=${sha} revert_rc=${rc} result=$(git rev-parse --short HEAD 2>/dev/null)" |
            tee -a "${log}"
        [ "${rc}" -eq 0 ] || overall=1
    done
    return "${overall}"
}

reftree() {
    local commit="$1" work
    work="$(mktemp -d "${TMPDIR:-/tmp}/p15-rollback.XXXXXX")"
    git worktree add --detach "${work}" "${commit}" >/dev/null 2>&1 || return 1
    printf '%s\n' "${work}"
}

drop_worktree() {
    cd "${ROOT}" || true
    git worktree remove --force "$1" 2>/dev/null || rm -rf "$1"
}

reverse() {
    printf '%s\n' "$@" | tac | tr '\n' ' '
}

require_commits() {
    if [ -z "${BATCH1_COMMITS}" ] || [ -z "${BATCH2_COMMITS}" ]; then
        echo "[FAIL] set P15_BATCH1_COMMITS/P15_BATCH2_COMMITS (chronological sha lists)" >&2
        return 1
    fi
    return 0
}

require_batch() {
    local number="$1"
    if [ "${number}" = "1" ] && [ -z "${BATCH1_COMMITS}" ]; then
        echo "[FAIL] set P15_BATCH1_COMMITS (chronological sha list)" >&2
        return 1
    fi
    if [ "${number}" = "2" ] && [ -z "${BATCH2_COMMITS}" ]; then
        echo "[FAIL] set P15_BATCH2_COMMITS (chronological sha list)" >&2
        return 1
    fi
    if [ "${number}" = "3" ] && [ -z "${BATCH3_COMMITS}" ]; then
        echo "[FAIL] set P15_BATCH3_COMMITS (chronological sha list)" >&2
        return 1
    fi
    return 0
}

segment() {
    local number="$1" log work base work_base oldest rc commits check_rc
    case "${number}" in
        1)
            base="${BATCH1_TIP:-}"
            [ -n "${base}" ] || base="$(git rev-parse HEAD)"
            work_base="${base}"
            commits="$(reverse ${BATCH1_COMMITS})"
            ;;
        2)
            base="${HEAD_BASE:-$(git rev-parse HEAD)}"
            work_base="${base}"
            commits="$(reverse ${BATCH2_COMMITS})"
            ;;
        3)
            # Fix-up segment: the drill tree must *contain* the fix-up (a
            # revert on its own parent is an empty patch), so it starts at the
            # newest tip, like segment 2.  R78-7a: the recorded `base` is the
            # parent of the oldest reverted commit, never that commit itself.
            work_base="${HEAD_BASE:-$(git rev-parse HEAD)}"
            oldest="$(printf '%s\n' ${BATCH3_COMMITS} | head -n1)"
            base="$(git rev-parse "${oldest}^")" || {
                echo "[FAIL] cannot resolve the parent of ${oldest}" >&2
                return 1
            }
            commits="$(reverse ${BATCH3_COMMITS})"
            ;;
        *)
            echo "usage: $0 --segment {1,2,3}" >&2
            return 2
            ;;
    esac
    log="$(attempt_log "p15-rollback-seg${number}")"
    work="$(reftree "${work_base}")" || { echo "[FAIL] cannot create seg${number} worktree"; return 1; }
    {
        identity_lines
        echo "P15_ROLLBACK_SEG${number}_HEAD=$(git rev-parse HEAD)"
        echo "P15_ROLLBACK_SEG${number}_BASE=${base}"
        echo "P15_ROLLBACK_SEG${number}_COMMITS=$(echo ${commits})"
    } | tee "${log}"
    cd "${work}" || return 1
    # shellcheck disable=SC2086
    revert_all "${ROOT}/${log}" ${commits}
    rc=$?
    cargo check --workspace --locked >>"${ROOT}/${log}" 2>&1
    check_rc=$?
    echo "P15_ROLLBACK_SEG${number}_CHECK_RC=${check_rc}" | tee -a "${ROOT}/${log}"
    [ "${rc}" -eq 0 ] && [ "${check_rc}" -eq 0 ] || rc=1
    drop_worktree "${work}"
    return "${rc}"
}

main_predicate() {
    local log work rc check_rc tests_rc modules_ok=0 overall=0 commits path
    log="$(attempt_log p15-rollback-main)"
    {
        identity_lines
        echo "P15_ROLLBACK_HEAD=$(git rev-parse HEAD)"
        echo "P15_ROLLBACK_SEG1_LOG=$(latest_log p15-rollback-seg1)"
        echo "P15_ROLLBACK_SEG2_LOG=$(latest_log p15-rollback-seg2)"
    } | tee "${log}"

    work="$(reftree "${HEAD_BASE:-HEAD}")" || {
        echo "[FAIL] cannot create main worktree" | tee -a "${log}"
        return 1
    }
    echo "P15_ROLLBACK_MAIN_HEAD=${HEAD_BASE:-$(git rev-parse HEAD)}" | tee -a "${log}"
    cd "${work}" || return 1

    commits="$(reverse ${BATCH2_COMMITS}) $(reverse ${BATCH1_COMMITS})"
    # shellcheck disable=SC2086
    revert_all "${ROOT}/${log}" ${commits}
    rc=$?
    echo "P15_ROLLBACK_REVERTS_RC=${rc}" | tee -a "${ROOT}/${log}"
    [ "${rc}" -eq 0 ] || overall=1

    for path in "${P15_MODULES[@]}"; do
        if [ -e "${path}" ]; then
            modules_ok=1
        fi
    done
    if [ "${modules_ok}" -eq 0 ]; then
        echo "P15_ROLLBACK_P15_MODULES_ABSENT=ok" | tee -a "${ROOT}/${log}"
    else
        echo "P15_ROLLBACK_P15_MODULES_ABSENT=fail" | tee -a "${ROOT}/${log}"
        overall=1
    fi

    # 76th revision: the five named targets and the lib.rs module declarations
    # must be gone; `cargo metadata` still lists motor-router itself (p14).
    metadata_json="${work}/p15-metadata.json"
    if cargo metadata --no-deps --format-version 1 >"${metadata_json}" 2>>"${ROOT}/${log}" &&
        surface_ok "${metadata_json}" "${P15_LIB}" "${P15_TARGETS[@]}"; then
        echo "P15_ROLLBACK_P15_TARGETS_ABSENT=ok" | tee -a "${ROOT}/${log}"
        echo "P15_ROLLBACK_P15_LIB_MODS_ABSENT=ok" | tee -a "${ROOT}/${log}"
    else
        echo "P15_ROLLBACK_P15_TARGETS_ABSENT=fail" | tee -a "${ROOT}/${log}"
        echo "P15_ROLLBACK_P15_LIB_MODS_ABSENT=fail" | tee -a "${ROOT}/${log}"
        overall=1
    fi

    cargo check --workspace --locked >>"${ROOT}/${log}" 2>&1
    check_rc=$?
    echo "P15_ROLLBACK_CHECK_RC=${check_rc}" | tee -a "${ROOT}/${log}"
    [ "${check_rc}" -eq 0 ] || overall=1

    cargo test -p motor-router --locked >>"${ROOT}/${log}" 2>&1
    tests_rc=$?
    echo "P15_ROLLBACK_TESTS_RC=${tests_rc}" | tee -a "${ROOT}/${log}"
    [ "${tests_rc}" -eq 0 ] || overall=1

    drop_worktree "${work}"
    if [ "${overall}" -eq 0 ]; then
        echo "P15_ROLLBACK_MAIN=0" | tee -a "${ROOT}/${log}"
    else
        echo "P15_ROLLBACK_MAIN=failed" | tee -a "${ROOT}/${log}"
    fi
    return "${overall}"
}

selftest() {
    local rc=0 tmp
    echo "=== P15_ROLLBACK_SELFTEST ==="
    tmp="$(mktemp -d)"
    printf 'REVERT_OK sha=x revert_rc=0\n' >"${tmp}/good.log"
    printf 'REVERT_OK sha=x revert_rc=1\n' >"${tmp}/bad.log"
    if grep -q 'REVERT_OK' "${tmp}/good.log" && grep -q 'revert_rc=0' "${tmp}/good.log"; then
        echo "P15_ROLLBACK_SELFTEST_GOOD=ok"
    else
        echo "P15_ROLLBACK_SELFTEST_GOOD=failed"
        rc=1
    fi
    if grep -q 'REVERT_OK' "${tmp}/bad.log" && grep -q 'revert_rc=0' "${tmp}/bad.log"; then
        echo "P15_ROLLBACK_SELFTEST=failed non-zero revert accepted"
        rc=1
    else
        echo "P15_ROLLBACK_SELFTEST=ok"
    fi
    printf 'P15_ROLLBACK_MAIN=0\nP15_ROLLBACK_CHECK_RC=0\nP15_ROLLBACK_TESTS_RC=0\nP15_ROLLBACK_P15_MODULES_ABSENT=ok\n' \
        >"${tmp}/main-good.log"
    printf 'P15_ROLLBACK_MAIN=0\nP15_ROLLBACK_CHECK_RC=0\nP15_ROLLBACK_TESTS_RC=1\nP15_ROLLBACK_P15_MODULES_ABSENT=ok\n' \
        >"${tmp}/main-bad.log"
    if grep -q '^P15_ROLLBACK_MAIN=0$' "${tmp}/main-good.log" &&
        grep -q 'P15_ROLLBACK_CHECK_RC=0' "${tmp}/main-good.log" &&
        grep -q 'P15_ROLLBACK_TESTS_RC=0' "${tmp}/main-good.log"; then
        echo "P15_ROLLBACK_SELFTEST_MAIN_GOOD=ok"
    else
        echo "P15_ROLLBACK_SELFTEST_MAIN_GOOD=failed"
        rc=1
    fi
    if grep -q 'P15_ROLLBACK_TESTS_RC=0' "${tmp}/main-bad.log"; then
        echo "P15_ROLLBACK_SELFTEST_MAIN=failed failing predicate accepted"
        rc=1
    else
        echo "P15_ROLLBACK_SELFTEST_MAIN=ok"
    fi
    # 76th revision: a revert tree where motor-router is still a workspace member
    # (p14 delivered it) but every p15 target/module is gone is the legal result;
    # a lingering target or `pub mod dispatch` is not.
    cat >"${tmp}/metadata-legal.json" <<'JSON'
{"packages": [{"name": "motor-router", "targets": [
  {"name": "motor-router", "kind": ["lib"]},
  {"name": "prefill_body_golden", "kind": ["test"]}]}]}
JSON
    cat >"${tmp}/metadata-p15.json" <<'JSON'
{"packages": [{"name": "motor-router", "targets": [
  {"name": "router_selection", "kind": ["test"]},
  {"name": "dispatch_replay", "kind": ["test"]}]}]}
JSON
    printf 'pub mod render;\n' >"${tmp}/lib-clean.rs"
    printf 'pub mod dispatch;\npub mod strategies;\n' >"${tmp}/lib-p15.rs"
    if surface_ok "${tmp}/metadata-legal.json" "${tmp}/lib-clean.rs" "${P15_TARGETS[@]}"; then
        echo "P15_ROLLBACK_SELFTEST_SURFACE_LEGAL=ok"
    else
        echo "P15_ROLLBACK_SELFTEST_SURFACE_LEGAL=failed (crate-in-member tree rejected)"
        rc=1
    fi
    if surface_ok "${tmp}/metadata-p15.json" "${tmp}/lib-clean.rs" "${P15_TARGETS[@]}" ||
        surface_ok "${tmp}/metadata-legal.json" "${tmp}/lib-p15.rs" "${P15_TARGETS[@]}"; then
        echo "P15_ROLLBACK_SELFTEST_SURFACE=failed (lingering p15 surface accepted)"
        rc=1
    else
        echo "P15_ROLLBACK_SELFTEST_SURFACE=ok"
    fi
    rm -rf "${tmp}"
    echo "P15_ROLLBACK_SELFTEST_RC=${rc}"
    return "${rc}"
}

case "${1:-}" in
    --segment)
        require_batch "${2:-}" || exit 2
        segment "${2:-}"
        ;;
    --main)
        require_commits || exit 2
        main_predicate
        ;;
    --selftest) selftest ;;
    *)
        echo "usage: $0 --segment {1,2,3} | --main | --selftest" >&2
        exit 2
        ;;
esac

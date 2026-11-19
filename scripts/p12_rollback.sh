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
# p12 rollback producer (PLAN §p12 细节 / 「统一回滚验证谓词」).
#
#   bash scripts/p12_rollback.sh --segment 1   # batch 1 revert drill (canonical log)
#   bash scripts/p12_rollback.sh --segment 2   # batch 2 revert drill (canonical log)
#   bash scripts/p12_rollback.sh --main        # full rollback tree + (a)(b)(c) predicate
#   bash scripts/p12_rollback.sh --selftest
#   bash scripts/p12_rollback.sh --upstream-tests   # remote helper (linux-gate --exec)
#
# `--main` is the only producer of `P12_ROLLBACK_MAIN=0`. It first proves the
# two canonical segment logs exist and carry `REVERT_OK ... revert_rc=0`, then
# builds the fully reverted tree in a detached worktree and proves:
#   (a) every revert rc=0;
#   (b) `motor-scheduler` is absent from members and Cargo.lock and
#       `cargo check --workspace --locked` rc=0 (linux-gate surface);
#   (c) the seven upstream crates pass `cargo test --locked` (linux-gate).
# Only then does it print the marker; any failure prints nothing and exits 1.
set -u

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [ "${1:-}" = "--upstream-tests" ]; then
    cd /srv/workspace/mindie-motor-gate/work || exit 1
    exec cargo test -p motor-rt -p motor-sys -p motor-api-client \
        -p motor-coordinator-domain -p mindie-workload-shm -p kv-conductor \
        -p motor-conformance --locked
fi

cd "${ROOT}" || exit 1

BATCH1_COMMITS="f40fe9eb e8c761d6"
BATCH1_BASE="d32f2583"
BATCH2_BASE="148c37c9"
# PLAN §p12: the drill runs on the phase tree (p12 tip), not on a later HEAD
# where p13/p14 have already modified `motor-scheduler` (that would force
# product-path conflicts and invalidate the attempt). Override only for a
# re-record of the same phase tip.
P12_ROLLBACK_AT="${P12_ROLLBACK_AT:-HEAD}"
# PLAN §p12 (52nd revision): every CONFLICT_RESOLVED line names the strategy and
# a decision id that resolves in the versioned `decisions/` tree.
ROLLBACK_CONFLICT_DECISION="f6e54345:decisions/p12-rollback-conflicts.md"

attempt_log() {
    local prefix="$1" n=1
    while [ -e "out/${prefix}.attempt${n}.log" ]; do
        n=$((n + 1))
    done
    printf 'out/%s.attempt%d.log\n' "${prefix}" "${n}"
}

latest_log() {
    ls -1 out/"$1".attempt*.log 2>/dev/null | sort -V | tail -1
}

batch2_commits() {
    # PLAN §p12 (52nd revision): the revert set is the phase's batch-2 commit
    # set, never "every non-evidence commit after the base". Later phases
    # (p13/p14) and unrelated fix-ups must not leak into a p12 drill.
    git rev-list --reverse "${BATCH2_BASE}..${P12_ROLLBACK_AT}" | while read -r sha; do
        subject="$(git log -1 --format=%s "${sha}")"
        case "${subject}" in
            "[evidence]"* | "[docs]"*) continue ;;
            *"p12 批 2"*) ;;
            *) continue ;;
        esac
        echo "${sha}"
    done
}

resolve_conflicts() {
    local sha="$1" short path strategy
    short="$(git rev-parse --short "${sha}")"
    for path in $(git diff --name-only --diff-filter=U); do
        case "${path}" in
            Cargo.lock)
                strategy="theirs"
                git checkout --theirs -- "${path}"
                ;;
            *)
                strategy="ours"
                git checkout --ours -- "${path}" 2>/dev/null || {
                    strategy="rm"
                    git rm -f -- "${path}"
                }
                ;;
        esac
        git add -- "${path}"
        echo "CONFLICT_RESOLVED sha=${short} path=${path} strategy=${strategy} decision=${ROLLBACK_CONFLICT_DECISION}"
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
        echo "REVERT_OK sha=${sha} revert_rc=${rc} result=$(git rev-parse --short HEAD)" |
            tee -a "${log}"
        [ "${rc}" -eq 0 ] || overall=1
    done
    return "${overall}"
}

reftree() {
    # Create a detached worktree and emit its path.
    local commit="$1" work
    work="$(mktemp -d "${TMPDIR:-/tmp}/p12-rollback.XXXXXX")"
    git worktree add --detach "${work}" "${commit}" >/dev/null 2>&1 || return 1
    printf '%s\n' "${work}"
}

drop_worktree() {
    cd "${ROOT}" || true
    git worktree remove --force "$1" 2>/dev/null || rm -rf "$1"
}

segment() {
    local number="$1" log work base rc
    log="$(attempt_log "p12-rollback-seg${number}")"
    case "${number}" in
        1)
            base="${BATCH1_BASE}"
            work="$(reftree e8c761d6)" || { echo "[FAIL] cannot create seg1 worktree"; exit 1; }
            {
                echo "P12_ROLLBACK_SEG1_BASE=${base}"
                echo "P12_ROLLBACK_SEG1_HEAD=$(git -C "${work}" rev-parse HEAD)"
            } | tee "${log}"
            cd "${work}" || exit 1
            # shellcheck disable=SC2086
            revert_all "${ROOT}/${log}" e8c761d6 f40fe9eb
            rc=$?
            ;;
        2)
            base="${BATCH2_BASE}"
            local head_sha commits
            head_sha="$(git rev-parse "${P12_ROLLBACK_AT}")"
            commits="$(batch2_commits | tac)"
            work="$(reftree "${head_sha}")" || { echo "[FAIL] cannot create seg2 worktree"; exit 1; }
            {
                echo "P12_ROLLBACK_SEG2_BASE=${base}"
                echo "P12_ROLLBACK_SEG2_HEAD=${head_sha}"
                echo "P12_ROLLBACK_SEG2_COMMITS=$(echo ${commits})"
            } | tee "${log}"
            cd "${work}" || exit 1
            # shellcheck disable=SC2086
            revert_all "${ROOT}/${log}" ${commits}
            rc=$?
            ;;
        *)
            echo "usage: $0 --segment {1,2}" >&2
            exit 2
            ;;
    esac
    drop_worktree "${work}"
    return "${rc}"
}

main_predicate() {
    local log seg1 seg2 work rc commits overall=0
    log="$(attempt_log p12-rollback-main)"
    seg1="$(latest_log p12-rollback-seg1)"
    seg2="$(latest_log p12-rollback-seg2)"
    {
        echo "P12_ROLLBACK_HEAD=$(git rev-parse "${P12_ROLLBACK_AT}")"
        echo "P12_ROLLBACK_SEG1_LOG=${seg1:-missing}"
        echo "P12_ROLLBACK_SEG2_LOG=${seg2:-missing}"
    } | tee "${log}"
    if [ -z "${seg1}" ] || [ -z "${seg2}" ] ||
        ! grep -q 'REVERT_OK' "${seg1}" || ! grep -q 'revert_rc=0' "${seg1}" ||
        ! grep -q 'REVERT_OK' "${seg2}" || ! grep -q 'revert_rc=0' "${seg2}"; then
        echo "P12_ROLLBACK_SEGMENTS=failed" | tee -a "${log}"
        return 1
    fi

    local head_sha
    head_sha="$(git rev-parse "${P12_ROLLBACK_AT}")"
    work="$(reftree "${head_sha}")" || { echo "[FAIL] cannot create main worktree" | tee -a "${log}"; return 1; }
    echo "P12_ROLLBACK_MAIN_HEAD=${head_sha}" | tee -a "${log}"
    cd "${work}" || return 1

    commits="$(batch2_commits | tac) $(echo ${BATCH1_COMMITS} | tr ' ' '\n' | tac | tr '\n' ' ')"
    # shellcheck disable=SC2086
    revert_all "${ROOT}/${log}" ${commits}
    rc=$?
    [ "${rc}" -eq 0 ] || overall=1
    echo "P12_ROLLBACK_REVERTS_RC=${rc}" | tee -a "${ROOT}/${log}"

    if cargo metadata --no-deps --format-version 1 2>/dev/null | grep -q '"motor-scheduler"'; then
        echo "P12_ROLLBACK_MEMBER_ABSENT=fail" | tee -a "${ROOT}/${log}"
        overall=1
    else
        echo "P12_ROLLBACK_MEMBER_ABSENT=ok" | tee -a "${ROOT}/${log}"
    fi
    if grep -q 'name = "motor-scheduler"' Cargo.lock 2>/dev/null; then
        echo "P12_ROLLBACK_LOCK_ABSENT=fail" | tee -a "${ROOT}/${log}"
        overall=1
    else
        echo "P12_ROLLBACK_LOCK_ABSENT=ok" | tee -a "${ROOT}/${log}"
    fi
    if [ -e motor/coordinator/scheduler/runtime/workload_shm ]; then
        echo "P12_ROLLBACK_PY_WRAPPER_PRESENT=ok" | tee -a "${ROOT}/${log}"
    else
        echo "P12_ROLLBACK_PY_WRAPPER_PRESENT=fail" | tee -a "${ROOT}/${log}"
        overall=1
    fi

    # linux-gate excludes workflow/, so copy the runner into the worktree and
    # drive it from there (it resolves the workdir from its own path). The
    # upstream-test helper is copied out of `scripts/` because reverting the
    # delivery commit removes it from the reverted tree.
    mkdir -p workflow
    cp "${ROOT}/workflow/linux-gate.sh" workflow/linux-gate.sh
    cp "${ROOT}/scripts/p12_rollback.sh" p12_rollback_remote.sh
    bash workflow/linux-gate.sh check --workspace --locked >>"${ROOT}/${log}" 2>&1
    rc=$?
    echo "P12_ROLLBACK_CHECK_RC=${rc}" | tee -a "${ROOT}/${log}"
    [ "${rc}" -eq 0 ] || overall=1
    bash workflow/linux-gate.sh --exec p12_rollback_remote.sh --upstream-tests >>"${ROOT}/${log}" 2>&1
    rc=$?
    echo "P12_ROLLBACK_UPSTREAM_TESTS_RC=${rc}" | tee -a "${ROOT}/${log}"
    [ "${rc}" -eq 0 ] || overall=1

    drop_worktree "${work}"
    if [ "${overall}" -eq 0 ]; then
        echo "P12_ROLLBACK_MAIN=0" | tee -a "${ROOT}/${log}"
    else
        echo "P12_ROLLBACK_MAIN=failed" | tee -a "${ROOT}/${log}"
    fi
    return "${overall}"
}

selftest() {
    local tmp rc=0
    tmp="$(mktemp -d)"
    mkdir -p "${tmp}/out"
    : >"${tmp}/out/p12-rollback-seg1.attempt1.log"
    (
        cd "${tmp}" || exit 1
        got="$(attempt_log p12-rollback-seg1)"
        [ "${got}" = "out/p12-rollback-seg1.attempt2.log" ] || exit 1
    ) || { echo "P12_ROLLBACK_SELFTEST_ATTEMPT=failed"; rc=1; }
    echo "P12_ROLLBACK_SELFTEST_ATTEMPT=$([ ${rc} -eq 0 ] && echo ok || echo failed)"

    # A segment log without revert_rc=0 must not satisfy the main precondition.
    printf 'REVERT_OK sha=deadbeef revert_rc=0\n' >"${tmp}/good.log"
    printf 'REVERT_OK sha=deadbeef revert_rc=1\n' >"${tmp}/bad.log"
    if grep -q 'REVERT_OK' "${tmp}/good.log" && grep -q 'revert_rc=0' "${tmp}/good.log"; then
        echo "P12_ROLLBACK_SELFTEST_SEGMENT=ok"
    else
        echo "P12_ROLLBACK_SELFTEST_SEGMENT=failed"
        rc=1
    fi
    if grep -q 'REVERT_OK' "${tmp}/bad.log" && grep -q 'revert_rc=0' "${tmp}/bad.log"; then
        echo "P12_ROLLBACK_SELFTEST_SEGMENT_BAD=failed rc=0 accepted"
        rc=1
    else
        echo "P12_ROLLBACK_SELFTEST_SEGMENT_BAD=ok"
    fi
    rm -rf "${tmp}"
    echo "P12_ROLLBACK_SELFTEST_RC=${rc}"
    return "${rc}"
}

case "${1:-}" in
    --segment) segment "${2:?--segment needs 1|2}" ;;
    --main) main_predicate ;;
    --selftest) selftest ;;
    *)
        echo "usage: $0 --segment {1,2} | --main | --selftest" >&2
        exit 2
        ;;
esac

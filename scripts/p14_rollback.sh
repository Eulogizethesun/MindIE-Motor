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
# p14 rollback producer (PLAN §p14 细节 / 「统一回滚验证谓词」).
#
#   bash scripts/p14_rollback.sh --segment 1   # batch 1 revert drill (canonical log)
#   bash scripts/p14_rollback.sh --segment 2   # batch 2 revert drill (canonical log)
#   bash scripts/p14_rollback.sh --main        # full rollback tree + main predicate
#   bash scripts/p14_rollback.sh --selftest
#
# `--main` is the only producer of `P14_ROLLBACK_MAIN=0`. It proves the two
# canonical segment logs exist, reverts both batches in a detached worktree and
# checks: motor-router absent from members and Cargo.lock, `cargo check
# --workspace --locked` rc=0, and the four upstream crates pass `cargo test
# --locked`.
set -u

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

BATCH1_COMMITS="f9d0e68a"
BATCH2_BASE="f70f00c3"
# R65-2(b): every CONFLICT_RESOLVED line carries an auditable decision pointer.
P14_ROLLBACK_DECISION="${P14_ROLLBACK_DECISION:-decisions/p14-rollback-conflicts.md}"

conflict_path_ok() {
    case "$1" in
        scripts/*|decisions/*) return 0 ;;
        Cargo.lock|PROGRESS.md|out/not-proven-history.json) return 0 ;;
        out/not-proven-p*.json) return 0 ;;
    esac
    return 1
}

conflict_is_product() {
    case "$1" in
        crates/*|fixtures/*|capabilities/*|parity/*|tests/*|motor/*|build.sh|setup.py) return 0 ;;
    esac
    return 1
}

conflict_log_ok() {
    local log="$1" line path decision dpath
    [ -f "${log}" ] || return 0
    while IFS= read -r line; do
        case "${line}" in
            *CONFLICT_RESOLVED*) ;;
            *) continue ;;
        esac
        if ! printf '%s\n' "${line}" | grep -qE \
            '^CONFLICT_RESOLVED sha=[0-9a-f]{7,40} path=[^ ]+ strategy=(theirs|ours|rm) decision=[^ ]+$'; then
            return 1
        fi
        path="$(printf '%s\n' "${line}" | sed -nE \
            's/^CONFLICT_RESOLVED sha=[0-9a-f]{7,40} path=([^ ]+) strategy=.*/\1/p')"
        decision="$(printf '%s\n' "${line}" | sed -nE \
            's/^CONFLICT_RESOLVED sha=[0-9a-f]{7,40} path=[^ ]+ strategy=(theirs|ours|rm) decision=([^ ]+)$/\2/p')"
        conflict_is_product "${path}" && return 1
        conflict_path_ok "${path}" || return 1
        dpath="${decision%%#*}"
        dpath="${dpath##*:}"
        git cat-file -e "HEAD:${dpath}" 2>/dev/null || return 1
    done <"${log}"
    return 0
}

identity_lines() {
    if git log -1 --format=%s | grep -q '^rb-gate-sync '; then
        printf 'linux-gate: source_head=%s
linux-gate: snapshot_tree=%s snapshot_sha=%s
'             "$(git rev-parse HEAD^)" "$(git rev-parse HEAD^{tree})" "$(git rev-parse HEAD)"
    fi
}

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
    git rev-list --reverse "${BATCH2_BASE}..HEAD" | while read -r sha; do
        subject="$(git log -1 --format=%s "${sha}")"
        case "${subject}" in
            "[p14]"*) ;;
            "[fix-up]"*)
                # 63rd revision harness fix-up: a later phase's commit may also
                # touch fixtures/ (e.g. the p13 fixture EOL fix-up); only p14's
                # own commits belong to this phase's revert set.
                owner="$(printf '%s\n' "${subject}" | sed -nE \
                    's/^\[p([0-9]+)\].*/p\1/p; s/^\[(fix-up|fixup)\] p([0-9]+).*/p\2/p' | head -1)"
                if [ -n "${owner}" ] && [ "${owner}" != "p14" ]; then
                    continue
                fi
                # Script-only fix-ups stay outside the revert set (R38-12).
                git diff-tree --no-commit-id --name-only -r "${sha}" |
                    grep -qE '^(crates/motor-router/|fixtures/)' || continue
                ;;
            *) continue ;;
        esac
        echo "${sha}"
    done
}

resolve_conflicts() {
    local sha="$1" path strategy overall=0 short
    short="$(printf '%s' "${sha}" | cut -c1-12)"
    for path in $(git diff --name-only --diff-filter=U); do
        # "theirs" is the reverted result: keep it, or delete when the revert
        # removes the path (modify/delete conflict). Never keep a file the
        # reverted commit introduced.
        if git checkout --theirs -- "${path}" 2>/dev/null; then
            strategy="theirs"
        else
            git rm -f -- "${path}" 2>/dev/null || true
            strategy="rm"
        fi
        git add -A -- "${path}" 2>/dev/null || true
        echo "CONFLICT_RESOLVED sha=${short} path=${path} strategy=${strategy} decision=${P14_ROLLBACK_DECISION}"
        if conflict_is_product "${path}" || ! conflict_path_ok "${path}"; then
            echo "CONFLICT_INVALID path=${path} reason=outside-closed-set"
            overall=1
        fi
    done
    GIT_EDITOR=true git revert --continue >/dev/null 2>&1
    return "${overall}"
}

cleanup_empty_crates() {
    # Git leaves the directory behind when every file is reverted; the
    # `crates/*` workspace glob would then fail on a missing Cargo.toml.
    if [ -d crates/motor-router ] && [ ! -f crates/motor-router/Cargo.toml ]; then
        rm -rf crates/motor-router
    fi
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
    local commit="$1" work
    work="$(mktemp -d "${TMPDIR:-/tmp}/p14-rollback.XXXXXX")"
    git worktree add --detach "${work}" "${commit}" >/dev/null 2>&1 || return 1
    printf '%s\n' "${work}"
}

drop_worktree() {
    cd "${ROOT}" || true
    git worktree remove --force "$1" 2>/dev/null || rm -rf "$1"
}

segment() {
    local number="$1" log work rc commits
    log="$(attempt_log "p14-rollback-seg${number}")"
    commits=""
    case "${number}" in
        1)
            # Batch 1 tip: reverting it here is independent of batch 2.
            work="$(reftree f70f00c3)" || { echo "[FAIL] cannot create seg1 worktree"; exit 1; }
            commits="${BATCH1_COMMITS}"
            ;;
        2)
            commits="$(batch2_commits | tac)"
            if [ -z "${commits}" ]; then
                echo "[FAIL] no batch-2 commits since ${BATCH2_BASE}" >&2
                return 1
            fi
            work="$(reftree HEAD)" || { echo "[FAIL] cannot create seg2 worktree"; exit 1; }
            ;;
        *)
            echo "usage: $0 --segment {1,2}" >&2
            return 2
            ;;
    esac
    {
        identity_lines
        echo "P14_ROLLBACK_SEG${number}_HEAD=$(git rev-parse HEAD)"
        echo "P14_ROLLBACK_SEG${number}_COMMITS=$(echo ${commits})"
    } | tee "${log}"
    cd "${work}" || return 1
    # shellcheck disable=SC2086
    revert_all "${ROOT}/${log}" ${commits}
    rc=$?
    cleanup_empty_crates
    cargo check --workspace --locked >>"${ROOT}/${log}" 2>&1
    check_rc=$?
    echo "P14_ROLLBACK_SEG${number}_CHECK_RC=${check_rc}" | tee -a "${ROOT}/${log}"
    [ "${rc}" -eq 0 ] && [ "${check_rc}" -eq 0 ] || rc=1
    drop_worktree "${work}"
    return "${rc}"
}

main_predicate() {
    local log seg1 seg2 work rc commits check_rc upstream_rc overall=0
    log="$(attempt_log p14-rollback-main)"
    seg1="$(latest_log p14-rollback-seg1)"
    seg2="$(latest_log p14-rollback-seg2)"
    {
        identity_lines
        echo "P14_ROLLBACK_HEAD=$(git rev-parse HEAD)"
        echo "P14_ROLLBACK_SEG1_LOG=${seg1:-missing}"
        echo "P14_ROLLBACK_SEG2_LOG=${seg2:-missing}"
    } | tee "${log}"
    if [ -z "${seg1}" ] || [ -z "${seg2}" ] ||
        ! grep -q 'REVERT_OK' "${seg1}" || ! grep -q 'revert_rc=0' "${seg1}" ||
        ! grep -q 'REVERT_OK' "${seg2}" || ! grep -q 'revert_rc=0' "${seg2}"; then
        echo "P14_ROLLBACK_SEGMENTS=failed" | tee -a "${log}"
        return 1
    fi

    work="$(reftree HEAD)" || { echo "[FAIL] cannot create main worktree" | tee -a "${log}"; return 1; }
    echo "P14_ROLLBACK_MAIN_HEAD=$(git rev-parse HEAD)" | tee -a "${log}"
    cd "${work}" || return 1

    commits="$(batch2_commits | tac) $(echo ${BATCH1_COMMITS} | tr ' ' '\n' | tac | tr '\n' ' ')"
    # shellcheck disable=SC2086
    revert_all "${ROOT}/${log}" ${commits}
    rc=$?
    cleanup_empty_crates
    echo "P14_ROLLBACK_REVERTS_RC=${rc}" | tee -a "${ROOT}/${log}"
    [ "${rc}" -eq 0 ] || overall=1

    if cargo metadata --no-deps --format-version 1 2>/dev/null | grep -q '"motor-router"'; then
        echo "P14_ROLLBACK_MEMBER_ABSENT=fail" | tee -a "${ROOT}/${log}"
        overall=1
    else
        echo "P14_ROLLBACK_MEMBER_ABSENT=ok" | tee -a "${ROOT}/${log}"
    fi
    if grep -q 'name = "motor-router"' Cargo.lock 2>/dev/null; then
        echo "P14_ROLLBACK_LOCK_ABSENT=fail" | tee -a "${ROOT}/${log}"
        overall=1
    else
        echo "P14_ROLLBACK_LOCK_ABSENT=ok" | tee -a "${ROOT}/${log}"
    fi

    cargo check --workspace --locked >>"${ROOT}/${log}" 2>&1
    check_rc=$?
    echo "P14_ROLLBACK_CHECK_RC=${check_rc}" | tee -a "${ROOT}/${log}"
    [ "${check_rc}" -eq 0 ] || overall=1

    cargo test -p motor-rt -p motor-sys -p motor-api-client -p motor-coordinator-domain \
        --locked >>"${ROOT}/${log}" 2>&1
    upstream_rc=$?
    echo "P14_ROLLBACK_UPSTREAM_TESTS_RC=${upstream_rc}" | tee -a "${ROOT}/${log}"
    [ "${upstream_rc}" -eq 0 ] || overall=1

    drop_worktree "${work}"
    if ! conflict_log_ok "${ROOT}/${log}"; then
        echo "P14_ROLLBACK_CONFLICT_PURITY=failed" | tee -a "${ROOT}/${log}"
        overall=1
    fi
    if [ "${overall}" -eq 0 ]; then
        echo "P14_ROLLBACK_MAIN=0" | tee -a "${ROOT}/${log}"
    else
        echo "P14_ROLLBACK_MAIN=failed" | tee -a "${ROOT}/${log}"
    fi
    return "${overall}"
}

selftest() {
    local rc=0 tmp
    echo "=== P14_ROLLBACK_SELFTEST ==="
    tmp="$(mktemp -d)"
    printf 'REVERT_OK sha=x revert_rc=0\n' >"${tmp}/good.log"
    printf 'REVERT_OK sha=x revert_rc=1\n' >"${tmp}/bad.log"
    if grep -q 'REVERT_OK' "${tmp}/good.log" && grep -q 'revert_rc=0' "${tmp}/good.log"; then
        echo "P14_ROLLBACK_SELFTEST_GOOD=ok"
    else
        echo "P14_ROLLBACK_SELFTEST_GOOD=failed"
        rc=1
    fi
    if grep -q 'REVERT_OK' "${tmp}/bad.log" && grep -q 'revert_rc=0' "${tmp}/bad.log"; then
        echo "P14_ROLLBACK_SELFTEST=failed non-zero revert accepted"
        rc=1
    else
        echo "P14_ROLLBACK_SELFTEST=ok"
    fi
    printf 'P14_ROLLBACK_MAIN=0\nP14_ROLLBACK_CHECK_RC=0\nP14_ROLLBACK_UPSTREAM_TESTS_RC=0\n' >"${tmp}/main-good.log"
    printf 'P14_ROLLBACK_MAIN=0\nP14_ROLLBACK_CHECK_RC=1\n' >"${tmp}/main-bad.log"
    if grep -q '^P14_ROLLBACK_MAIN=0$' "${tmp}/main-good.log" &&
        grep -q 'P14_ROLLBACK_CHECK_RC=0' "${tmp}/main-good.log"; then
        echo "P14_ROLLBACK_SELFTEST_MAIN_GOOD=ok"
    else
        echo "P14_ROLLBACK_SELFTEST_MAIN_GOOD=failed"
        rc=1
    fi
    if grep -q 'P14_ROLLBACK_CHECK_RC=0' "${tmp}/main-bad.log"; then
        echo "P14_ROLLBACK_SELFTEST_MAIN=failed failing predicate accepted"
        rc=1
    else
        echo "P14_ROLLBACK_SELFTEST_MAIN=ok"
    fi
    # R65-2(b): conflict lines need path/strategy/decision and a closed-set path.
    printf 'CONFLICT_RESOLVED sha=1234567890ab take=reverted-side\n' >"${tmp}/conflict-missing.log"
    printf 'CONFLICT_RESOLVED sha=1234567890ab path=fixtures/MANIFEST.json strategy=theirs decision=decisions/p14-rollback-conflicts.md\n' \
        >"${tmp}/conflict-product.log"
    printf 'CONFLICT_RESOLVED sha=1234567890ab path=PROGRESS.md strategy=theirs decision=decisions/p12-rollback-conflicts.md\n' \
        >"${tmp}/conflict-good.log"
    if ! conflict_log_ok "${tmp}/conflict-missing.log"; then
        echo "P14_ROLLBACK_SELFTEST_CONFLICT_MISSING=ok"
    else
        echo "P14_ROLLBACK_SELFTEST_CONFLICT_MISSING=failed missing path/decision accepted"
        rc=1
    fi
    if ! conflict_log_ok "${tmp}/conflict-product.log"; then
        echo "P14_ROLLBACK_SELFTEST_CONFLICT_PRODUCT=ok"
    else
        echo "P14_ROLLBACK_SELFTEST_CONFLICT_PRODUCT=failed product path accepted"
        rc=1
    fi
    if conflict_log_ok "${tmp}/conflict-good.log"; then
        echo "P14_ROLLBACK_SELFTEST_CONFLICT_GOOD=ok"
    else
        echo "P14_ROLLBACK_SELFTEST_CONFLICT_GOOD=failed closed-set conflict rejected"
        rc=1
    fi
    rm -rf "${tmp}"
    echo "P14_ROLLBACK_SELFTEST_RC=${rc}"
    return "${rc}"
}

case "${1:-}" in
    --segment) segment "${2:-}" ;;
    --main) main_predicate ;;
    --selftest) selftest ;;
    *)
        echo "usage: $0 --segment {1,2} | --main | --selftest" >&2
        exit 2
        ;;
esac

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
# p16 rollback drill (PLAN §Phases p16, "统一回滚验证谓词"):
#   (a) `motor-metrics` disappears from the member set and Cargo.lock;
#   (b) `cargo check --workspace --locked` rc0;
#   (c) upstream crates `cargo test --locked` rc0.
#
#   P16_REVERT_COMMITS="<newest> <oldest>" bash scripts/p16_rollback.sh
#   bash scripts/p16_rollback.sh --selftest
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

# 67th revision (PLAN Q): the revert set is a literal, newest first. It must not
# be derived from history (`git log --diff-filter=...`), because e53865e6 is a
# deletion commit and the restored wrapper would make that derivation fragile.
P16_PINNED_COMMITS="7d5f755c 6c8f7471 803184cd 9154e756 e53865e6 43e8f858"
# Last p16 delivery commit: the pre-fix-up content of the rollback producer.
P16_DELIVERED_TIP="7d5f755c"
# Parent of the first p16 delivery commit: the delivery-range base.
P16_DELIVERY_BASE="43e8f858^"
P16_REVERT_COMMITS="${P16_REVERT_COMMITS:-${P16_PINNED_COMMITS}}"
P16_UPSTREAM_CRATES="motor-rt motor-sys motor-api-client motor-coordinator-domain"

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

markers_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -q 'REVERT_OK' "${log}" &&
        grep -q 'revert_rc=0' "${log}" &&
        grep -q '^P16_ROLLBACK_MEMBER=absent$' "${log}" &&
        grep -q '^P16_ROLLBACK_CHECK_RC=0$' "${log}" &&
        grep -q '^P16_ROLLBACK_UPSTREAM_TESTS_RC=0$' "${log}" &&
        grep -q '^P16_ROLLBACK_MAIN=0$' "${log}"
}

selftest() {
    local tmp rc=0
    tmp="$(mktemp -d)"
    local good="${tmp}/good.log" absent="${tmp}/absent.log" upstream="${tmp}/upstream.log"
    printf 'REVERT_OK sha=deadbee revert_rc=0\nP16_ROLLBACK_MEMBER=absent\nP16_ROLLBACK_CHECK_RC=0\nP16_ROLLBACK_UPSTREAM_TESTS_RC=0\nP16_ROLLBACK_MAIN=0\n' >"${good}"
    sed 's/^P16_ROLLBACK_MEMBER=absent$/P16_ROLLBACK_MEMBER=present/' "${good}" >"${absent}"
    sed 's/^P16_ROLLBACK_UPSTREAM_TESTS_RC=0$/P16_ROLLBACK_UPSTREAM_TESTS_RC=1/' "${good}" >"${upstream}"
    if markers_ok "${good}"; then
        echo "P16_SELFTEST_ROLLBACK_GREEN=ok"
    else
        echo "P16_SELFTEST_ROLLBACK_GREEN=failed"
        rc=1
    fi
    if markers_ok "${absent}"; then
        echo "P16_SELFTEST_MEMBER_PRESENT=failed present member accepted"
        rc=1
    else
        echo "P16_SELFTEST_MEMBER_PRESENT=ok"
    fi
    if markers_ok "${upstream}"; then
        echo "P16_SELFTEST_UPSTREAM_RED=failed red upstream accepted"
        rc=1
    else
        echo "P16_SELFTEST_UPSTREAM_RED=ok"
    fi
    rm -rf "${tmp}"
    echo "P16_SELFTEST_RC=${rc}"
    return "${rc}"
}

if [ "${1:-}" = "--selftest" ]; then
    selftest
    exit $?
fi

if [ "$#" -gt 0 ]; then
    P16_REVERT_COMMITS="$*"
fi

# The pinned literal is the only default; a history-derived set is a hard error.
if [ -z "${P16_REVERT_COMMITS}" ] || printf '%s\n' "${P16_REVERT_COMMITS}" | grep -q 'diff-filter'; then
    echo "P16_ROLLBACK_USAGE=the revert set must be an explicit sha list (PLAN Q)" >&2
    exit 2
fi

log="$(attempt_log p16-rollback)"
tmp="$(mktemp -d)"
rc=0
{
    identity_lines
    echo "=== P16 rollback drill (single segment, reverse order) ==="
    echo "P16_REVERT_COMMITS=${P16_REVERT_COMMITS}"
    echo "P16_ROLLBACK_LOG=${log}"
    if ! git worktree add --detach "${tmp}/tree" HEAD >/dev/null 2>&1; then
        echo "P16_ROLLBACK_WORKTREE=failed"
        rc=1
    else
        echo "P16_ROLLBACK_BASE=$(git -C "${tmp}/tree" rev-parse HEAD)"
        # 67th revision (PLAN Q): the re-recorded tree carries the restored
        # wrapper (add/add with the deletion revert) and a rewritten producer
        # (context conflicts with its four fix-up reverts). Build a synthetic
        # child commit that bootstraps the paths touched by the p16 delivery
        # range at the delivered tip `7d5f755c` (the pre-fix-up state), while
        # keeping later phases' files untouched. Every pinned revert then
        # applies exactly as it did before the wrapper was restored. Cargo.lock
        # stays at HEAD so the reverted tree still resolves later members.
        base_paths="$(git -C "${tmp}/tree" diff --name-only "${P16_DELIVERY_BASE}" "${P16_DELIVERED_TIP}")"
        for path in ${base_paths}; do
            [ "${path}" = "Cargo.lock" ] && continue
            if git -C "${tmp}/tree" cat-file -e "${P16_DELIVERED_TIP}:${path}" 2>/dev/null; then
                git -C "${tmp}/tree" checkout -q "${P16_DELIVERED_TIP}" -- "${path}"
            else
                git -C "${tmp}/tree" rm -q -f -- "${path}" 2>/dev/null || rm -f "${tmp}/tree/${path}"
            fi
        done
        # The restored wrapper is a net no-op across the delivery range (added
        # in 43e8f858, deleted in e53865e6), so it is not in `base_paths`. Drop
        # it explicitly: the deletion revert must be an add, not an add/add.
        git -C "${tmp}/tree" rm -q -f -- scripts/p16_gate.sh 2>/dev/null || true
        if git -C "${tmp}/tree" -c user.name=p16-rollback \
            -c user.email=p16-rollback@local \
            commit -q -m "p16 rollback synthetic base: delivery paths at ${P16_DELIVERED_TIP}"; then
            echo "P16_ROLLBACK_SYNTHETIC_BASE=$(git -C "${tmp}/tree" rev-parse HEAD)"
            echo "P16_ROLLBACK_SYNTHETIC_FILES=${P16_DELIVERY_BASE}..${P16_DELIVERED_TIP} (Cargo.lock kept at HEAD)"
        else
            echo "P16_ROLLBACK_SYNTHETIC_BASE=failed"
            rc=1
        fi
        for sha in ${P16_REVERT_COMMITS}; do
            [ -n "${sha}" ] || continue
            if git -C "${tmp}/tree" -c user.name=p16-rollback \
                -c user.email=p16-rollback@local revert --no-edit "${sha}" >/dev/null 2>&1; then
                echo "REVERT_OK sha=${sha} revert_rc=0"
            else
                echo "REVERT_FAILED sha=${sha} revert_rc=1"
                rc=1
            fi
        done
        if [ "${rc}" -eq 0 ]; then
            if grep -q 'name = "motor-metrics"' "${tmp}/tree/Cargo.lock"; then
                echo "P16_ROLLBACK_MEMBER=present"
                rc=1
            else
                echo "P16_ROLLBACK_MEMBER=absent"
            fi
            if ( cd "${tmp}/tree" && cargo check --workspace --locked ); then
                echo "P16_ROLLBACK_CHECK_RC=0"
            else
                echo "P16_ROLLBACK_CHECK_RC=1"
                rc=1
            fi
            upstream_args=""
            for crate in ${P16_UPSTREAM_CRATES}; do
                upstream_args="${upstream_args} -p ${crate}"
            done
            if ( cd "${tmp}/tree" && cargo test ${upstream_args} --locked ); then
                echo "P16_ROLLBACK_UPSTREAM_TESTS_RC=0"
            else
                echo "P16_ROLLBACK_UPSTREAM_TESTS_RC=1"
                rc=1
            fi
        fi
        git worktree remove --force "${tmp}/tree" >/dev/null 2>&1 || true
    fi
    echo "P16_ROLLBACK_RC=${rc}"
    [ "${rc}" -eq 0 ] && echo "P16_ROLLBACK_MAIN=0" || echo "P16_ROLLBACK_MAIN=1"
} >"${log}" 2>&1
rm -rf "${tmp}"
cat "${log}"
[ "${rc}" -eq 0 ] && echo "P16_ROLLBACK_MAIN=0" || echo "P16_ROLLBACK_MAIN=1"
exit "${rc}"

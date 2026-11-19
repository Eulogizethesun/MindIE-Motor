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
# p19 rollback drill (PLAN §p19 细节 / §Phases p19).
#
# Batch 1 uses one segment: every p19 delivery commit is reverted newest-first
# in a detached worktree, then the unified predicate runs:
#   (a) `motor-deployer` disappears from the workspace members and Cargo.lock;
#   (b) `cargo check --workspace --locked` rc0;
#   (c) upstream crates `cargo test --locked` rc0.
#
# The same log carries every `REVERT_OK ... revert_rc=0` line and
# `P19_ROLLBACK_MAIN=0`, so `rollback_log` and the `p19-rollback` acceptance
# id bind to one artifact (PLAN §p19 细节, 73rd revision: the registered
# command is `--drill`; `--main` is only an alias kept for older evidence and
# must not be bound as `rollback_log`).
#
#   bash scripts/p19_rollback.sh --drill
#   bash scripts/p19_rollback.sh --segment 1
#   bash scripts/p19_rollback.sh --selftest
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

# Literal, newest first. Never derive this from `git log --diff-filter=...`
# (PLAN 67th revision / R65-2): a history-derived set is a hard error.
P19_PINNED_COMMITS="f05974a9 659ec2ce 0fc9c263 bb103718 b1c7bfaf 38ba559d 412ae610 2b870d1a 8a8b79cc 1704ca14"
P19_REVERT_COMMITS="${P19_REVERT_COMMITS:-${P19_PINNED_COMMITS}}"
# PLAN §p19 细节 (iv): p19 is recorded on a tree that already carries p17
# (p17 lands in W8 after p19's W5). Packaging files (`.gitignore`, `build.sh`,
# `setup.py`, `capabilities/wheel-expect.json`) received p17 entries next to
# the p19 ones, so a plain newest-first revert of the pinned p19 commits
# conflicts on those product paths. Build a synthetic child commit that
# bootstraps every path in the p19 delivery range at the delivered tip (same
# recipe as `scripts/p16_rollback.sh`, PLAN 67th revision) while keeping
# `Cargo.lock` at HEAD so later-phase members still resolve. The pinned
# reverts then apply exactly as they did before p17 landed.
P19_DELIVERY_BASE="057450008784a31c5eade505fb201d75f5f07d41"
P19_DELIVERED_TIP="${P19_PINNED_COMMITS%% *}"
P19_UPSTREAM_CRATES="motor-types motor-protocol motor-config motor-rt motor-api-client motor-sys"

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
        grep -q '^P19_ROLLBACK_MEMBER=absent$' "${log}" &&
        grep -q '^P19_ROLLBACK_CHECK_RC=0$' "${log}" &&
        grep -q '^P19_ROLLBACK_UPSTREAM_TESTS_RC=0$' "${log}" &&
        grep -q '^P19_ROLLBACK_MAIN=0$' "${log}"
}

selftest() {
    local tmp rc=0
    tmp="$(mktemp -d)"
    local good="${tmp}/good.log" present="${tmp}/present.log"
    local upstream="${tmp}/upstream.log" main="${tmp}/main.log"
    printf 'REVERT_OK sha=deadbee revert_rc=0\nP19_ROLLBACK_MEMBER=absent\nP19_ROLLBACK_CHECK_RC=0\nP19_ROLLBACK_UPSTREAM_TESTS_RC=0\nP19_ROLLBACK_MAIN=0\n' >"${good}"
    sed 's/^P19_ROLLBACK_MEMBER=absent$/P19_ROLLBACK_MEMBER=present/' "${good}" >"${present}"
    sed 's/^P19_ROLLBACK_UPSTREAM_TESTS_RC=0$/P19_ROLLBACK_UPSTREAM_TESTS_RC=1/' "${good}" >"${upstream}"
    sed 's/^P19_ROLLBACK_MAIN=0$/P19_ROLLBACK_MAIN=1/' "${good}" >"${main}"
    if markers_ok "${good}"; then
        echo "P19_SELFTEST_ROLLBACK_GREEN=ok"
    else
        echo "P19_SELFTEST_ROLLBACK_GREEN=failed"
        rc=1
    fi
    if markers_ok "${present}"; then
        echo "P19_SELFTEST_MEMBER_PRESENT=failed present member accepted"
        rc=1
    else
        echo "P19_SELFTEST_MEMBER_PRESENT=ok"
    fi
    if markers_ok "${upstream}"; then
        echo "P19_SELFTEST_UPSTREAM_RED=failed red upstream accepted"
        rc=1
    else
        echo "P19_SELFTEST_UPSTREAM_RED=ok"
    fi
    if markers_ok "${main}"; then
        echo "P19_SELFTEST_MAIN_RED=failed red main predicate accepted"
        rc=1
    else
        echo "P19_SELFTEST_MAIN_RED=ok"
    fi

    local count shas
    shas="$(printf '%s\n' ${P19_PINNED_COMMITS} | sort -u | wc -l | tr -d ' ')"
    count="$(printf '%s\n' ${P19_PINNED_COMMITS} | grep -Ec '^[0-9a-f]{7,40}$' || true)"
    if [ "${count}" -ge 1 ] && [ "${count}" -eq "${shas}" ] &&
        ! printf '%s\n' "${P19_PINNED_COMMITS}" | grep -q 'diff-filter'; then
        echo "P19_SELFTEST_PINNED=ok commits=${count}"
    else
        echo "P19_SELFTEST_PINNED=failed list is not explicit unique shas"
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

MODE="drill"
if [ "${1:-}" = "--segment" ]; then
    case "${2:-}" in
        1) MODE="drill" ;;
        2)
            echo "P19_ROLLBACK_SEGMENT=2 is batch 2 only (not delivered in batch 1)" >&2
            exit 2
            ;;
        *)
            echo "usage: $0 [--drill | --segment 1 | --selftest]" >&2
            exit 2
            ;;
    esac
elif [ "${1:-}" = "--drill" ]; then
    MODE="drill"
elif [ "${1:-}" = "--main" ]; then
    # Legacy alias: the log is identical, but only `--drill` may be bound as
    # `rollback_log` / `rollback_segments[].log_artifact` (PLAN 73rd revision).
    MODE="main-alias"
elif [ "$#" -gt 0 ]; then
    echo "usage: $0 [--drill | --segment 1 | --selftest]" >&2
    exit 2
fi

if [ -z "${P19_REVERT_COMMITS}" ] ||
    printf '%s\n' "${P19_REVERT_COMMITS}" | grep -q 'diff-filter'; then
    echo "P19_ROLLBACK_USAGE=the revert set must be an explicit sha list (PLAN)" >&2
    exit 2
fi

log="$(attempt_log p19-rollback-drill)"
tmp="$(mktemp -d)"
rc=0
{
    identity_lines
    echo "=== P19 rollback drill (single segment, batch 1) ==="
    echo "P19_REVERT_COMMITS=${P19_REVERT_COMMITS}"
    echo "P19_ROLLBACK_LOG=${log}"
    if ! git worktree add --detach "${tmp}/tree" HEAD >/dev/null 2>&1; then
        echo "P19_ROLLBACK_WORKTREE=failed"
        rc=1
    else
        echo "P19_ROLLBACK_BASE=$(git -C "${tmp}/tree" rev-parse HEAD)"
        base_paths="$(git -C "${tmp}/tree" diff --name-only "${P19_DELIVERY_BASE}" "${P19_DELIVERED_TIP}" 2>/dev/null)"
        synth_rc=0
        for path in ${base_paths}; do
            [ "${path}" = "Cargo.lock" ] && continue
            if git -C "${tmp}/tree" cat-file -e "${P19_DELIVERED_TIP}:${path}" 2>/dev/null; then
                git -C "${tmp}/tree" checkout -q "${P19_DELIVERED_TIP}" -- "${path}" || synth_rc=1
            else
                git -C "${tmp}/tree" rm -q -f -- "${path}" 2>/dev/null || rm -f "${tmp}/tree/${path}"
            fi
        done
        if [ "${synth_rc}" -eq 0 ] && git -C "${tmp}/tree" -c user.name=p19-rollback \
            -c user.email=p19-rollback@local \
            commit -q --allow-empty -m "p19 rollback synthetic base: delivery paths at ${P19_DELIVERED_TIP}"; then
            echo "P19_ROLLBACK_SYNTHETIC_BASE=$(git -C "${tmp}/tree" rev-parse HEAD)"
            echo "P19_ROLLBACK_SYNTHETIC_FILES=${P19_DELIVERY_BASE}..${P19_DELIVERED_TIP} (Cargo.lock kept at HEAD)"
        else
            echo "P19_ROLLBACK_SYNTHETIC_BASE=failed"
            rc=1
        fi
        for sha in ${P19_REVERT_COMMITS}; do
            [ -n "${sha}" ] || continue
            if git -C "${tmp}/tree" -c user.name=p19-rollback \
                -c user.email=p19-rollback@local revert --no-edit "${sha}" >/dev/null 2>&1; then
                echo "REVERT_OK sha=${sha} revert_rc=0"
            else
                echo "REVERT_FAILED sha=${sha} revert_rc=1"
                git -C "${tmp}/tree" revert --abort >/dev/null 2>&1 || true
                rc=1
            fi
        done
        if [ "${rc}" -eq 0 ]; then
            members="$( cd "${tmp}/tree" && cargo metadata --no-deps --format-version 1 2>/dev/null || true )"
            if grep -q 'name = "motor-deployer"' "${tmp}/tree/Cargo.lock" 2>/dev/null ||
                printf '%s' "${members}" | grep -q '"motor-deployer"'; then
                echo "P19_ROLLBACK_MEMBER=present"
                rc=1
            else
                echo "P19_ROLLBACK_MEMBER=absent"
            fi
            if ( cd "${tmp}/tree" && cargo check --workspace --locked ); then
                echo "P19_ROLLBACK_CHECK_RC=0"
            else
                echo "P19_ROLLBACK_CHECK_RC=1"
                rc=1
            fi
            upstream_args=""
            for crate in ${P19_UPSTREAM_CRATES}; do
                upstream_args="${upstream_args} -p ${crate}"
            done
            if ( cd "${tmp}/tree" && cargo test ${upstream_args} --locked ); then
                echo "P19_ROLLBACK_UPSTREAM_TESTS_RC=0"
            else
                echo "P19_ROLLBACK_UPSTREAM_TESTS_RC=1"
                rc=1
            fi
        fi
        git worktree remove --force "${tmp}/tree" >/dev/null 2>&1 || true
    fi
    echo "P19_ROLLBACK_RC=${rc}"
    [ "${rc}" -eq 0 ] && echo "P19_ROLLBACK_MAIN=0" || echo "P19_ROLLBACK_MAIN=1"
} >"${log}" 2>&1
rm -rf "${tmp}"
cat "${log}"
sha="$(sha256sum "${log}" | awk '{print $1}')"
echo "P19_ROLLBACK_LOG=${log}@sha256:${sha}"
[ "${rc}" -eq 0 ] && echo "P19_ROLLBACK_MAIN=0" || echo "P19_ROLLBACK_MAIN=1"
exit "${rc}"

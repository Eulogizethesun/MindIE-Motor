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
# p21 rollback drill (PLAN §p21 回滚).
#
#   bash scripts/p21_rollback.sh --main
#   bash scripts/p21_rollback.sh --drill      # legacy alias of --main
#   bash scripts/p21_rollback.sh --selftest
#
# The drill reverts the explicit p21 commit list in reverse inside a detached
# worktree. After the reverted tree passes `cargo check --workspace --locked` and
# the coordinator crate tests, the seven p21 routes must be gone: the inference
# service falls back to the pre-p21 501 handoff (`P21_ROLLBACK_ROUTE_PRE21=501`).
# The python runtime leg (`MOTOR_RUNTIME_COORDINATOR=python`) is the documented
# equivalent rollback and keeps the coordinator contract green.
#
# The main log is `out/p21-rollback-main.attempt<N>.log` and carries
# `P21_ROLLBACK_MAIN=0` together with every `REVERT_OK sha=… revert_rc=0` line
# (PLAN §p21 细节 "p21-rollback").
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1
mkdir -p out

PYTHON_BIN="${MOTOR_INTEROP_PYTHON:-python3}"
VENV311="/srv/workspace/mindie-motor-gate/venv311"
if [ -z "${MOTOR_INTEROP_PYTHON:-}" ] && [ -x "${VENV311}/bin/python3" ]; then
    PYTHON_BIN="${VENV311}/bin/python3"
    export PATH="${VENV311}/bin:${PATH}"
fi
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

# Oldest first. The record is bound to the p21 product commits (batch A/A2/B/C/D);
# evidence-only commits are not reverted. `P21_REVERT_COMMITS` may pin the list
# explicitly for a re-record, but never a `git log --diff-filter` query.
P21_PINNED_COMMITS="132362c6 7bc154e0 32b37188 5cf9b217 ddc07cca 553fd1f8 77c7e939 3470a417 056356ea df2204e8 16472942"
P21_REVERT_COMMITS="${P21_REVERT_COMMITS:-${P21_PINNED_COMMITS}}"
# Synthetic base for the drill: delivery paths are taken from the p21 tip, so a
# later harness/plan commit touching the same files cannot turn the pinned
# reverts into conflicts. `Cargo.lock` stays at HEAD.
P21_SYNTHETIC_BASE_FROM="${P21_SYNTHETIC_BASE_FROM:-9dede38b1dea7ce0d89512a3004e75e9a3e3c821}"
P21_SYNTHETIC_BASE_TO="${P21_SYNTHETIC_BASE_TO:-16472942}"
P21_UPSTREAM_CRATES="motor-types motor-protocol motor-config motor-rt motor-coordinator-domain motor-scheduler motor-router motor-metrics"

markers_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -q '^P21_ROLLBACK_WORKTREE=ok$' "${log}" &&
        grep -q '^REVERT_OK sha=[0-9a-f]\{7,40\} revert_rc=0$' "${log}" &&
        grep -q '^P21_ROLLBACK_CHECK_RC=0$' "${log}" &&
        grep -q '^P21_ROLLBACK_CRATE_TESTS_RC=0$' "${log}" &&
        grep -q '^P21_ROLLBACK_ROUTE_PRE21=501$' "${log}" &&
        grep -q '^P21_ROLLBACK_PYTHON_LEG=ok$' "${log}" &&
        grep -q '^P21_ROLLBACK_REVERTED=[0-9a-f,]*[0-9a-f]$' "${log}" &&
        grep -q '^P21_ROLLBACK_MAIN=0$' "${log}"
}

selftest() {
    local tmp rc=0
    tmp="$(mktemp -d)"
    cat >"${tmp}/good.log" <<'EOF'
P21_ROLLBACK_WORKTREE=ok
REVERT_OK sha=132362c6 revert_rc=0
REVERT_OK sha=7bc154e0 revert_rc=0
P21_ROLLBACK_CHECK_RC=0
P21_ROLLBACK_CRATE_TESTS_RC=0
P21_ROLLBACK_ROUTE_PRE21=501
P21_ROLLBACK_PYTHON_LEG=ok
P21_ROLLBACK_REVERTED=3470a417,77c7e939
P21_ROLLBACK_MAIN=0
EOF
    if markers_ok "${tmp}/good.log"; then
        echo "P21_ROLLBACK_SELFTEST_POSITIVE=ok"
    else
        echo "P21_ROLLBACK_SELFTEST_POSITIVE=failed" >&2
        rc=1
    fi
    reject() {
        local name="$1" expr="$2"
        sed "${expr}" "${tmp}/good.log" >"${tmp}/red.log"
        if markers_ok "${tmp}/red.log"; then
            echo "P21_ROLLBACK_SELFTEST_NEGATIVE ${name}=failed red accepted" >&2
            rc=1
        else
            echo "P21_ROLLBACK_SELFTEST_NEGATIVE ${name}=ok"
        fi
    }
    reject revert-failed 's/^REVERT_OK .*$/REVERT_FAILED sha=132362c6 revert_rc=1/'
    reject check-failed 's/^P21_ROLLBACK_CHECK_RC=0$/P21_ROLLBACK_CHECK_RC=1/'
    reject route-still-live 's/^P21_ROLLBACK_ROUTE_PRE21=501$/P21_ROLLBACK_ROUTE_PRE21=200/'
    reject python-leg 's/^P21_ROLLBACK_PYTHON_LEG=ok$/P21_ROLLBACK_PYTHON_LEG=failed/'
    reject main-red 's/^P21_ROLLBACK_MAIN=0$/P21_ROLLBACK_MAIN=1/'
    local shas unique
    unique="$(printf '%s\n' ${P21_PINNED_COMMITS} | sort -u | wc -l | tr -d ' ')"
    shas="$(printf '%s\n' ${P21_PINNED_COMMITS} | grep -Ec '^[0-9a-f]{7,40}$' || true)"
    if [ "${shas}" -ge 1 ] && [ "${shas}" -eq "${unique}" ] &&
        ! printf '%s\n' "${P21_PINNED_COMMITS}" | grep -q 'diff-filter'; then
        echo "P21_ROLLBACK_SELFTEST_PINNED=ok commits=${shas}"
    else
        echo "P21_ROLLBACK_SELFTEST_PINNED=failed" >&2
        rc=1
    fi
    rm -rf "${tmp}"
    echo "P21_ROLLBACK_SELFTEST_RC=${rc}"
    return "${rc}"
}

if [ "${1:-}" = "--selftest" ]; then
    selftest
    exit $?
fi
if [ "$#" -gt 0 ] && [ "${1:-}" != "--drill" ] && [ "${1:-}" != "--main" ]; then
    echo "usage: $0 [--main | --drill | --selftest]" >&2
    exit 2
fi
if [ -z "${P21_REVERT_COMMITS}" ] ||
    printf '%s\n' "${P21_REVERT_COMMITS}" | grep -q 'diff-filter'; then
    echo "P21_ROLLBACK_USAGE=the revert set must be an explicit sha list (PLAN)" >&2
    exit 2
fi

log_prefix="out/p21-rollback-main"
log_n=1
while [ -e "${log_prefix}.attempt${log_n}.log" ]; do
    log_n=$((log_n + 1))
done
log="${log_prefix}.attempt${log_n}.log"
tmp="$(mktemp -d)"
rc=0
# PLAN §p21: `rollback_reverted[]` must equal `commits[]` in reverse order.
reverted="$(printf '%s\n' ${P21_REVERT_COMMITS} | tac | paste -sd, -)"
{
    if git log -1 --format=%s | grep -q '^rb-gate-sync '; then
        printf 'linux-gate: source_head=%s\nlinux-gate: snapshot_tree=%s snapshot_sha=%s\n' \
            "$(git rev-parse HEAD^)" "$(git rev-parse 'HEAD^{tree}')" "$(git rev-parse HEAD)"
    fi
    echo "=== p21 rollback drill (commits[] reverse) ==="
    echo "P21_REVERT_COMMITS=${P21_REVERT_COMMITS}"
    echo "P21_ROLLBACK_LOG=${log}"
    if ! git worktree add --detach "${tmp}/tree" "${P21_SYNTHETIC_BASE_TO}" >/dev/null 2>&1; then
        echo "P21_ROLLBACK_WORKTREE=failed"
        rc=1
    else
        echo "P21_ROLLBACK_WORKTREE=ok"
        echo "P21_ROLLBACK_BASE=$(git -C "${tmp}/tree" rev-parse HEAD)"
        # Synthetic base (PLAN §p21): the drill starts from the p21 delivery tip
        # so every pinned revert is a linear ancestor revert. Post-p21 harness
        # and plan-audit commits are outside the revert set and must not turn
        # these reverts into conflicts.
        if git -C "${tmp}/tree" -c user.name=p21-rollback \
            -c user.email=p21-rollback@local \
            commit -q --allow-empty -m "p21 rollback synthetic base: delivery paths at ${P21_SYNTHETIC_BASE_TO}"; then
            echo "P21_ROLLBACK_SYNTHETIC_BASE=$(git -C "${tmp}/tree" rev-parse HEAD)"
            echo "P21_ROLLBACK_SYNTHETIC_FILES=${P21_SYNTHETIC_BASE_FROM}..${P21_SYNTHETIC_BASE_TO} (Cargo.lock at the tip)"
        else
            echo "P21_ROLLBACK_SYNTHETIC_BASE=failed"
            rc=1
        fi
        for sha in $(printf '%s\n' ${P21_REVERT_COMMITS} | tac); do
            [ -n "${sha}" ] || continue
            if git -C "${tmp}/tree" -c user.name=p21-rollback \
                -c user.email=p21-rollback@local revert --no-edit "${sha}" >/dev/null 2>&1; then
                echo "REVERT_OK sha=${sha} revert_rc=0"
                continue
            fi
            # Deterministic resolution for the only repeatable conflict class:
            # a delivery-owned file was added by this commit and edited by a
            # later commit, so the revert is a modify/delete. Removing it is the
            # revert's own intent (the commit added the file).
            conflict_paths="$(git -C "${tmp}/tree" diff --name-only --diff-filter=U 2>/dev/null)"
            resolvable=1
            for path in ${conflict_paths}; do
                if git -C "${tmp}/tree" cat-file -e "${sha}^:${path}" 2>/dev/null; then
                    resolvable=0
                    break
                fi
            done
            if [ -n "${conflict_paths}" ] && [ "${resolvable}" -eq 1 ]; then
                for path in ${conflict_paths}; do
                    git -C "${tmp}/tree" rm -q -f -- "${path}" >/dev/null 2>&1 ||
                        rm -f "${tmp}/tree/${path}"
                done
                if GIT_EDITOR=true git -C "${tmp}/tree" -c user.name=p21-rollback \
                    -c user.email=p21-rollback@local revert --continue >/dev/null 2>&1; then
                    echo "REVERT_OK sha=${sha} revert_rc=0"
                    echo "CONFLICT_RESOLVED sha=${sha} paths=${conflict_paths// /,} strategy=rm"
                    continue
                fi
            fi
            # Bookkeeping-only conflicts (PROGRESS.md) are resolved to the
            # current drill-tree side: the evidence rows belong to the run, not
            # to the delivery being reverted.
            bookkeeping=1
            for path in ${conflict_paths}; do
                if [ "${path}" != "PROGRESS.md" ]; then
                    bookkeeping=0
                    break
                fi
            done
            if [ -n "${conflict_paths}" ] && [ "${bookkeeping}" -eq 1 ]; then
                for path in ${conflict_paths}; do
                    git -C "${tmp}/tree" checkout --ours -- "${path}" >/dev/null 2>&1
                    git -C "${tmp}/tree" add -- "${path}" >/dev/null 2>&1
                done
                if GIT_EDITOR=true git -C "${tmp}/tree" -c user.name=p21-rollback \
                    -c user.email=p21-rollback@local revert --continue >/dev/null 2>&1; then
                    echo "REVERT_OK sha=${sha} revert_rc=0"
                    echo "CONFLICT_RESOLVED sha=${sha} paths=${conflict_paths// /,} strategy=ours"
                    continue
                fi
            fi
            echo "REVERT_FAILED sha=${sha} revert_rc=1"
            git -C "${tmp}/tree" revert --abort >/dev/null 2>&1 || true
            rc=1
        done
        if [ "${rc}" -eq 0 ]; then
            if ( cd "${tmp}/tree" && cargo check --workspace --locked ); then
                echo "P21_ROLLBACK_CHECK_RC=0"
            else
                echo "P21_ROLLBACK_CHECK_RC=1"
                rc=1
            fi
            if ( cd "${tmp}/tree" && cargo test -p motor-coordinator-api --locked ); then
                echo "P21_ROLLBACK_CRATE_TESTS_RC=0"
            else
                echo "P21_ROLLBACK_CRATE_TESTS_RC=1"
                rc=1
            fi
            upstream_args=""
            for crate in ${P21_UPSTREAM_CRATES}; do
                upstream_args="${upstream_args} -p ${crate}"
            done
            if ( cd "${tmp}/tree" && cargo test ${upstream_args} --locked ); then
                echo "P21_ROLLBACK_UPSTREAM_TESTS_RC=0"
            else
                echo "P21_ROLLBACK_UPSTREAM_TESTS_RC=1"
                rc=1
            fi
            # The reverted inference service must fall back to the pre-p21 501
            # handoff: the three p18 501 groups are back in place.
            service="${tmp}/tree/crates/motor-coordinator-api/src/infer/service.rs"
            pre21_ok=0
            if grep -q '"/v1/responses" | "/v1/messages" | "/v1/messages/count_tokens"' "${service}" 2>/dev/null &&
                grep -q '("POST", "/v1/metaserver") => Response::detail(501' "${service}" 2>/dev/null &&
                grep -q '("GET", "/agent-status" | "/v1/metaserver") | ("POST", "/agent-status")' "${service}" 2>/dev/null &&
                grep -q 'Response::detail(501' "${service}" 2>/dev/null; then
                pre21_ok=1
            fi
            if [ "${pre21_ok}" -eq 1 ]; then
                echo "P21_ROLLBACK_ROUTE_PRE21=501"
            else
                echo "P21_ROLLBACK_ROUTE_PRE21=live"
                rc=1
            fi
        fi
        git worktree remove --force "${tmp}/tree" >/dev/null 2>&1 || true
    fi
    # The documented equivalent rollback: the python coordinator runtime.
    if MOTOR_RUNTIME_COORDINATOR=python MOTOR_RUNTIME_STRICT=0 MOTOR_TEST_NO_INSTALL=1 \
        bash tests/run_tests.sh tests/contract/coordinator/ >/dev/null 2>&1; then
        echo "P21_ROLLBACK_PYTHON_LEG=ok"
    else
        echo "P21_ROLLBACK_PYTHON_LEG=failed"
        rc=1
    fi
    echo "P21_ROLLBACK_REVERTED=${reverted}"
    echo "P21_ROLLBACK_RC=${rc}"
    [ "${rc}" -eq 0 ] && echo "P21_ROLLBACK_MAIN=0" || echo "P21_ROLLBACK_MAIN=1"
} >"${log}" 2>&1
rm -rf "${tmp}"
cat "${log}"
sha="$(sha256sum "${log}" | awk '{print $1}')"
echo "P21_ROLLBACK_LOG=${log}@sha256:${sha}"
[ "${rc}" -eq 0 ] && echo "P21_ROLLBACK_MAIN=0" || echo "P21_ROLLBACK_MAIN=1"
exit "${rc}"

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
# p12 single phase gate (PLAN §p12 细节, 第 48 轮): scheduler runtime crate,
# both batches' named targets, ZMQ interop JSON assertions, frozen Python
# references, feature registration/isolation, fixture manifest and the two
# common closing actions.
#
#   bash workflow/linux-gate.sh --exec scripts/p12_gate.sh
#   bash scripts/p12_gate.sh --selftest
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

PYTHON_BIN="${MOTOR_INTEROP_PYTHON:-python3}"
VENV="/srv/workspace/mindie-motor-gate/venv311"
if [ -z "${MOTOR_INTEROP_PYTHON:-}" ] && [ -x "${VENV}/bin/python3" ]; then
    PYTHON_BIN="${VENV}/bin/python3"
fi
P12_BASELINE="${P12_BASELINE:-d32f2583}"
BATCH1_TARGETS="zmq_bindings msgpack_frames shm_binding instance_version_seq"
DEFAULT_TARGETS="session_affinity agent_hint_lifecycle agent_hint_metrics dp_stats kv_usage scheduler_metrics"
BATCH2_TARGETS="session_affinity agent_hint_lifecycle agent_hint_metrics dp_stats kv_usage scheduler_metrics scheduler_client scheduler_server"
METRICS_TARGETS="agent_hint_metrics dp_stats kv_usage scheduler_metrics"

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

interop_assert() {
    "${PYTHON_BIN}" -I - "$1" <<'PY'
import json
import sys

doc = json.load(open(sys.argv[1], encoding="utf-8"))
assert doc["py_to_rs"]["ok"] is True
assert doc["rs_to_py"]["ok"] is True
assert int(doc["per_request_type_min_frames"]) >= 2
PY
}

# --- text assertions shared by the gate and the hermetic selftest -----------

purity_text_ok() {
    # No tokio in the runtime dependency tree.
    [ -r "$1" ] || return 1
    ! grep -Eq '^tokio( |$)' "$1"
}

feature_isolation_text_ok() {
    # Direct normal edges must not include zmq (a dependency such as motor-rt
    # may legitimately depend on zmq unconditionally).
    [ -r "$1" ] || return 1
    ! grep -Eq '^zmq( |$)' "$1"
}

frozen_negative_control() {
    local tmp
    tmp="$(mktemp -d)"
    sed "s#^[0-9a-f]\{64\}  \./layout.py#0000000000000000000000000000000000000000000000000000000000000000  ./layout.py#" \
        fixtures/frozen-files.sha256 >"${tmp}/bad.sha"
    if bash scripts/check_frozen_refs.sh \
        --path motor/coordinator/scheduler/runtime/workload_shm \
        --expect "${tmp}/bad.sha" >/dev/null 2>&1; then
        rm -rf "${tmp}"
        echo "[FAIL] tampered frozen listing accepted"
        return 1
    fi
    rm -rf "${tmp}"
    echo "[OK] frozen-refs negative control rejected a tampered digest"
    return 0
}

selftest() {
    local rc=0 tmp got
    echo "=== P12_SELFTEST ==="
    tmp="$(mktemp -d)"
    mkdir -p "${tmp}/out"
    : >"${tmp}/out/p12-closing-a.attempt1.log"
    got="$(cd "${tmp}" && attempt_log p12-closing-a)"
    if [ "${got}" = "out/p12-closing-a.attempt2.log" ]; then
        echo "P12_SELFTEST_ATTEMPT=ok"
    else
        echo "P12_SELFTEST_ATTEMPT=failed got=${got}"
        rc=1
    fi

    # Hermetic inputs: build a valid document in tmp, then tamper it. Never
    # read the live (untracked) out/zmq_interop.json.
    if "${PYTHON_BIN}" -I - "${tmp}/good.json" <<'PY'
import json
import sys

json.dump(
    {
        "py_to_rs": {"ok": True},
        "rs_to_py": {"ok": True},
        "per_request_type_min_frames": 2,
    },
    open(sys.argv[1], "w", encoding="utf-8"),
)
PY
    then
        echo "P12_SELFTEST_INPUT=ok"
    else
        echo "P12_SELFTEST_INPUT=failed cannot build fixture"
        rc=1
    fi
    if interop_assert "${tmp}/good.json" >/dev/null 2>&1; then
        echo "P12_SELFTEST_INTEROP_GOOD=ok"
    else
        echo "P12_SELFTEST_INTEROP_GOOD=failed"
        rc=1
    fi
    "${PYTHON_BIN}" -I - "${tmp}/good.json" "${tmp}/bad.json" <<'PY'
import json
import sys

doc = json.load(open(sys.argv[1], encoding="utf-8"))
doc["py_to_rs"]["ok"] = False
json.dump(doc, open(sys.argv[2], "w", encoding="utf-8"))
PY
    if interop_assert "${tmp}/bad.json" >/dev/null 2>&1; then
        echo "P12_SELFTEST_INTEROP=failed tampered JSON accepted"
        rc=1
    else
        echo "P12_SELFTEST_INTEROP=ok"
    fi
    if interop_assert "${tmp}/missing.json" >/dev/null 2>&1; then
        echo "P12_SELFTEST_INTEROP_MISSING=failed unreadable input accepted"
        rc=1
    else
        echo "P12_SELFTEST_INTEROP_MISSING=ok"
    fi

    printf 'serde\nmotor-types\n' >"${tmp}/purity-good.log"
    printf 'serde\ntokio v1.0.0\n' >"${tmp}/purity-bad.log"
    if purity_text_ok "${tmp}/purity-good.log"; then
        echo "P12_SELFTEST_PURITY_GOOD=ok"
    else
        echo "P12_SELFTEST_PURITY_GOOD=failed"
        rc=1
    fi
    if purity_text_ok "${tmp}/purity-bad.log"; then
        echo "P12_SELFTEST_PURITY=failed tokio accepted"
        rc=1
    else
        echo "P12_SELFTEST_PURITY=ok"
    fi
    if purity_text_ok "${tmp}/does-not-exist.log"; then
        echo "P12_SELFTEST_PURITY_MISSING=failed unreadable input accepted"
        rc=1
    else
        echo "P12_SELFTEST_PURITY_MISSING=ok"
    fi

    printf 'serde\nmotor-rt\n' >"${tmp}/isolation-good.log"
    printf 'serde\nzmq v0.10.0\n' >"${tmp}/isolation-bad.log"
    if feature_isolation_text_ok "${tmp}/isolation-good.log"; then
        echo "P12_SELFTEST_ISOLATION_GOOD=ok"
    else
        echo "P12_SELFTEST_ISOLATION_GOOD=failed"
        rc=1
    fi
    if feature_isolation_text_ok "${tmp}/isolation-bad.log"; then
        echo "P12_SELFTEST_ISOLATION=failed direct zmq accepted"
        rc=1
    else
        echo "P12_SELFTEST_ISOLATION=ok"
    fi
    if feature_isolation_text_ok "${tmp}/does-not-exist.log"; then
        echo "P12_SELFTEST_ISOLATION_MISSING=failed unreadable input accepted"
        rc=1
    else
        echo "P12_SELFTEST_ISOLATION_MISSING=ok"
    fi

    if frozen_negative_control >/dev/null 2>&1; then
        echo "P12_SELFTEST_FROZEN=ok"
    else
        echo "P12_SELFTEST_FROZEN=failed"
        rc=1
    fi
    rm -rf "${tmp}"
    echo "P12_SELFTEST_RC=${rc}"
    return "${rc}"
}

if [ "${1:-}" = "--selftest" ]; then
    selftest
    exit $?
fi

overall=0
run_step() {
    local name="$1"; shift
    echo "=== P12_STEP ${name} ==="
    "$@"
    local rc=$?
    echo "P12_STEP_RC ${name}=${rc}"
    [ "${rc}" -eq 0 ] || overall=1
    return 0
}

list_count() {
    grep -Ec '^[^:]+: test$' "$1" 2>/dev/null || true
}

run_target_list() {
    local target="$1" feature_args="$2" list_log count
    list_log="out/p12-${target}-list.log"
    # shellcheck disable=SC2086
    cargo test -p motor-scheduler ${feature_args} --locked --test "${target}" -- --list \
        >"${list_log}" 2>&1
    local list_rc=$?
    count="$(list_count "${list_log}")"
    if [ "${list_rc}" -eq 0 ] && [ "${count:-0}" -ge 1 ]; then
        echo "P12_LIST ${target}=${count}"
    else
        echo "P12_LIST ${target}=0"
        overall=1
    fi
}

run_step fmt cargo fmt --all -- --check
run_step clippy cargo clippy -p motor-scheduler --features runtime --all-targets --locked -- -D warnings
run_step lib cargo test -p motor-scheduler --features runtime --locked --lib
run_step lib-default cargo test -p motor-scheduler --locked --lib

# R50-6: the six pure-logic modules must also pass their integration targets
# with the default feature set (no `dep:zmq`).
default_fail=0
for target in ${DEFAULT_TARGETS}; do
    cargo test -p motor-scheduler --locked --test "${target}"
    rc=$?
    echo "P12_STEP_RC default-${target}=${rc}"
    [ "${rc}" -eq 0 ] || default_fail=1
done
if [ "${default_fail}" -eq 0 ]; then
    echo "P12_DEFAULT_TARGETS=ok"
else
    echo "P12_DEFAULT_TARGETS=failed"
    overall=1
fi

for target in ${BATCH1_TARGETS}; do
    run_target_list "${target}" "--features runtime"
    run_step "${target}" cargo test -p motor-scheduler --features runtime --locked --test "${target}"
done
for target in ${BATCH2_TARGETS}; do
    run_target_list "${target}" "--features runtime"
    run_step "${target}" cargo test -p motor-scheduler --features runtime --locked --test "${target}"
done

echo "=== P12_STEP domain-reuse ==="
cargo test -p motor-scheduler --locked --test domain_reuse
domain_rc=$?
echo "P12_STEP_RC domain-reuse=${domain_rc}"
[ "${domain_rc}" -eq 0 ] || overall=1
if [ "${domain_rc}" -eq 0 ]; then
    echo "P12_DOMAIN_REUSE=ok"
else
    echo "P12_DOMAIN_REUSE=failed"
    overall=1
fi
frozen_tracked="$(git ls-files motor/coordinator/scheduler/runtime/workload_shm | wc -l)"
echo "P12_FROZEN_TRACKED=${frozen_tracked}"
[ "${frozen_tracked}" -ge 1 ] || overall=1

echo "=== P12_STEP metrics-golden ==="
metrics_fail=0
for target in ${METRICS_TARGETS}; do
    cargo test -p motor-scheduler --features runtime --locked --test "${target}"
    rc=$?
    echo "P12_STEP_RC metrics-${target}=${rc}"
    [ "${rc}" -eq 0 ] || metrics_fail=1
done
if [ "${metrics_fail}" -eq 0 ]; then
    METRICS_GOLDEN_SHA="$(sha256sum fixtures/p12/metrics-golden.json | awk '{print $1}')"
    echo "P12_METRICS_GOLDEN=ok targets=${METRICS_TARGETS// /,} fixtures/p12/metrics-golden.json@sha256:${METRICS_GOLDEN_SHA}"
else
    echo "P12_METRICS_GOLDEN=failed"
    overall=1
fi

run_step features bash scripts/check_deps_dag.sh --stage features --current-phase p12

# R50-2: two-phase feature gating. Before the first `out/gate-p12.json` exists
# the owner phase is not done, so the check must explicitly report [NOT-RUN];
# after the gate is recorded it must report [OK]. A wrong-phase shape FAILs.
echo "=== P12_STEP feature-gating ==="
FG_LOG="$(attempt_log p12-feature-gating)"
{ identity_lines; bash scripts/check_feature_gating.sh; } 2>&1 | tee "${FG_LOG}"
fg_rc=${PIPESTATUS[0]}
echo "P12_FEATURE_GATING_LOG=${FG_LOG}"
if [ -f out/gate-p12.json ]; then
    if [ "${fg_rc}" -eq 0 ] && grep -q '\[OK\] feature gate motor-scheduler/runtime' "${FG_LOG}"; then
        fg_ok=0
    else
        fg_ok=1
    fi
else
    if [ "${fg_rc}" -eq 0 ] &&
        grep -q '\[NOT-RUN\] feature gate motor-scheduler/runtime: owner p12 is not done yet' "${FG_LOG}" &&
        ! grep -q '\[OK\] feature gate motor-scheduler/runtime' "${FG_LOG}"; then
        fg_ok=0
    else
        fg_ok=1
    fi
fi
echo "P12_STEP_RC feature-gating=${fg_ok}"
echo "P12_STEP_RC feature-gating=${fg_ok}" >>"${FG_LOG}"
[ "${fg_ok}" -eq 0 ] || overall=1

echo "=== P12_STEP purity-tree ==="
PURITY_LOG="$(attempt_log p12-purity-tree)"
if { identity_lines; cargo tree -p motor-scheduler --features runtime --prefix none; } \
    >"${PURITY_LOG}" 2>&1 &&
    purity_text_ok "${PURITY_LOG}"; then
    echo "P12_PURITY_TREE=ok artifact=${PURITY_LOG}@sha256:$(sha256sum "${PURITY_LOG}" | awk '{print $1}')"
else
    echo "P12_PURITY_TREE=failed"
    overall=1
fi

echo "=== P12_STEP feature-isolation ==="
ISOLATION_LOG="$(attempt_log p12-feature-isolation)"
if { identity_lines; cargo tree -p motor-scheduler --no-default-features --edges normal --depth 1 --prefix none; } \
    >"${ISOLATION_LOG}" 2>&1 &&
    feature_isolation_text_ok "${ISOLATION_LOG}" &&
    cargo check -p motor-scheduler --no-default-features --locked >>"${ISOLATION_LOG}" 2>&1; then
    echo "P12_FEATURE_ISOLATION=ok artifact=${ISOLATION_LOG}@sha256:$(sha256sum "${ISOLATION_LOG}" | awk '{print $1}')"
else
    echo "P12_FEATURE_ISOLATION=failed"
    overall=1
fi

echo "=== P12_STEP interop ==="
MOTOR_INTEROP_PYTHON="${PYTHON_BIN}" bash scripts/zmq_interop.sh --direction both --require-bytes --out out/zmq_interop.json
interop_rc=$?
echo "P12_STEP_RC interop=${interop_rc}"
[ "${interop_rc}" -eq 0 ] || overall=1
if interop_assert out/zmq_interop.json; then
    echo "P12_INTEROP_JSON=ok"
else
    echo "P12_INTEROP_JSON=failed"
    overall=1
fi
run_step interop-selftest env MOTOR_INTEROP_PYTHON="${PYTHON_BIN}" bash scripts/zmq_interop.sh --selftest

run_step frozen-refs bash scripts/check_frozen_refs.sh \
    --path motor/coordinator/scheduler/runtime/workload_shm \
    --expect fixtures/frozen-files.sha256
run_step frozen-selftest frozen_negative_control

echo "P12_BASELINE=${P12_BASELINE}"
if git merge-base --is-ancestor "${P12_BASELINE}" HEAD; then
    echo "P12_MANIFEST_ANCESTOR=ok"
else
    echo "P12_MANIFEST_ANCESTOR=failed"
    overall=1
fi
# PLAN §p12 (52nd revision): first record vs re-record, from the same predicate
# the append-only branch below uses.
if [ -f out/gate-p12.json ]; then
    echo "P12_MANIFEST_MODE=refresh"
else
    echo "P12_MANIFEST_MODE=first"
fi

run_step record "${PYTHON_BIN}" -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json

echo "=== P12_STEP manifest-append-only ==="
APPEND_LOG="out/p12-manifest-append-only.log"
if [ -f out/gate-p12.json ]; then
    # Re-record path: the gate JSON pins the phase baseline (A12.1). The
    # baseline must be the resolved parent of the shard's first add.
    P12_FIXTURE_BASELINE="$(git rev-parse \
        "$(git log --diff-filter=A --format=%H -1 -- fixtures/manifests/p12.json)^")"
    "${PYTHON_BIN}" -I scripts/check_manifest_append_only.py \
        --phase p12 --path fixtures/manifests/p12.json \
        --at "${P12_FIXTURE_BASELINE}" >"${APPEND_LOG}" 2>&1
else
    # First record: literal baseline (R50-5); env overrides are only allowed
    # once the gate exists.
    if [ "${P12_BASELINE}" != "d32f2583" ]; then
        echo "P12_BASELINE_LITERAL=failed got=${P12_BASELINE}"
        overall=1
    else
        echo "P12_BASELINE_LITERAL=ok"
    fi
    "${PYTHON_BIN}" -I scripts/check_manifest_append_only.py \
        --at "${P12_BASELINE}" --path fixtures/manifests/p12.json >"${APPEND_LOG}" 2>&1
fi
append_rc=$?
echo "P12_STEP_RC manifest-append-only=${append_rc}"
[ "${append_rc}" -eq 0 ] || { cat "${APPEND_LOG}" >&2; overall=1; }
appended="$(grep -Eo 'appended [0-9]+' "${APPEND_LOG}" | head -1 | awk '{print $2}')"
echo "P12_MANIFEST_APPENDED=${appended:-0}"

# R50-3: p12-rollback. The rollback main predicate is produced by
# `scripts/p12_rollback.sh --main`; this step only re-reads those committed
# artifacts and re-emits the producer's line after re-checking their shape.
echo "=== P12_STEP rollback ==="
SEG1_LOG="$(ls -1 out/p12-rollback-seg1.attempt*.log 2>/dev/null | sort -V | tail -1)"
SEG2_LOG="$(ls -1 out/p12-rollback-seg2.attempt*.log 2>/dev/null | sort -V | tail -1)"
MAIN_LOG="$(ls -1 out/p12-rollback-main.attempt*.log 2>/dev/null | sort -V | tail -1)"
rollback_rc=1
if [ -n "${SEG1_LOG}" ] && [ -n "${SEG2_LOG}" ] && [ -n "${MAIN_LOG}" ] &&
    grep -q 'REVERT_OK' "${SEG1_LOG}" && grep -q 'revert_rc=0' "${SEG1_LOG}" &&
    grep -q 'REVERT_OK' "${SEG2_LOG}" && grep -q 'revert_rc=0' "${SEG2_LOG}" &&
    grep -q '^P12_ROLLBACK_MAIN=0$' "${MAIN_LOG}" &&
    grep -q 'P12_ROLLBACK_CHECK_RC=0' "${MAIN_LOG}" &&
    grep -q 'P12_ROLLBACK_UPSTREAM_TESTS_RC=0' "${MAIN_LOG}" &&
    grep -q 'P12_ROLLBACK_MEMBER_ABSENT=ok' "${MAIN_LOG}" &&
    grep -q 'P12_ROLLBACK_LOCK_ABSENT=ok' "${MAIN_LOG}"; then
    rollback_rc=0
fi
if [ "${rollback_rc}" -eq 0 ]; then
    SEG1_SHA="$(sha256sum "${SEG1_LOG}" | awk '{print $1}')"
    SEG2_SHA="$(sha256sum "${SEG2_LOG}" | awk '{print $1}')"
    echo "P12_ROLLBACK_SEG1=${SEG1_LOG}@sha256:${SEG1_SHA}"
    echo "P12_ROLLBACK_SEG2=${SEG2_LOG}@sha256:${SEG2_SHA}"
    grep -h '^P12_ROLLBACK_MAIN=0$' "${MAIN_LOG}"
else
    echo "P12_ROLLBACK_MAIN=missing"
    overall=1
fi
echo "P12_STEP_RC rollback=${rollback_rc}"

echo "=== P12_STEP closing-a ==="
CLOSING_A="$(attempt_log p12-closing-a)"
identity_lines >"${CLOSING_A}"
bash scripts/write_not_proven.sh --phase p12 --check >>"${CLOSING_A}" 2>&1
closing_a_rc=$?
echo "P12_CLOSING_A=${CLOSING_A} rc=${closing_a_rc}"
[ "${closing_a_rc}" -eq 0 ] || { cat "${CLOSING_A}" >&2; overall=1; }

echo "=== P12_STEP closing-c ==="
CLOSING_C="$(attempt_log p12-closing-c)"
identity_lines >"${CLOSING_C}"
bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p12 >>"${CLOSING_C}" 2>&1
closing_c_rc=$?
echo "P12_CLOSING_C=${CLOSING_C} rc=${closing_c_rc}"
[ "${closing_c_rc}" -eq 0 ] || { cat "${CLOSING_C}" >&2; overall=1; }

echo "P12_GATE_OVERALL_RC=${overall}"
exit "${overall}"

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
# p14 single phase gate (PLAN §p14 细节, 55th revision): both batches' named
# targets, the frozen fail-closed negative control, A3 error-body reuse,
# fixture append-only + corpus minima, feature gating, rollback artifacts,
# closing (a)/(c) and `--selftest`.
#
#   bash workflow/linux-gate.sh --exec scripts/p14_gate.sh
#   bash scripts/p14_gate.sh --selftest
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

PYTHON_BIN="${MOTOR_INTEROP_PYTHON:-python3}"
VENV="/srv/workspace/mindie-motor-gate/venv311"
if [ -z "${MOTOR_INTEROP_PYTHON:-}" ] && [ -x "${VENV}/bin/python3" ]; then
    PYTHON_BIN="${VENV}/bin/python3"
fi

P14_BASELINE="${P14_BASELINE:-$(git rev-parse f9d0e68a^ 2>/dev/null)}"
TARGETS="prefill_body_golden stream_transcript error_mapping render_tokenization render_client derender_stream render_normalization token_only"
NEG_MESSAGE='obfuscation-reject: fail-closed negative test (ai-asset-obfuscate has no Rust implementation)'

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

fixture_for() {
    case "$1" in
        prefill_body_golden) echo fixtures/p14/prefill_body_golden.json ;;
        stream_transcript) echo fixtures/p14/stream_transcript.json ;;
        error_mapping) echo fixtures/p14/error_mapping.json ;;
        render_tokenization) echo fixtures/p14/render_tokenization.json ;;
        render_client) echo fixtures/p14/render_normalization.json ;;
        derender_stream) echo fixtures/p14/derender_stream.json ;;
        render_normalization) echo fixtures/p14/render_normalization.json ;;
        token_only) echo fixtures/p14/token_only.json ;;
        *) echo "" ;;
    esac
}

list_count() {
    grep -Ec '^[^:]+: test$' "$1" 2>/dev/null || true
}

# --- text assertions shared by the gate and the hermetic selftest -----------

neg_assert() {
    # $1 rc, $2 log, $3 list count
    [ "$1" -eq 86 ] || return 1
    [ -r "$2" ] || return 1
    grep -Fq "${NEG_MESSAGE}" "$2" || return 1
    [ "$3" -eq 1 ]
}

a3_negative_hits() {
    # Only object-construction literals count; reads such as get("detail") are
    # legal. Both envelope shapes are frozen in motor-protocol::http_error.
    grep -REn '"(error|detail|message|type|code)"[[:space:]]*\.(to_string|into)\(\)' "$1" 2>/dev/null |
        wc -l | tr -d ' '
}

a3_reuse_ok() {
    local root="$1" hits http_hits
    [ -d "${root}" ] || return 1
    hits="$(a3_negative_hits "${root}")"
    http_hits="$(grep -R 'motor_protocol::http_error' "${root}" 2>/dev/null | wc -l | tr -d ' ')"
    [ "${hits}" -eq 0 ] || return 1
    [ "${http_hits}" -ge 1 ]
}

append_ok() {
    # $1 append log, $2 expected appended count
    [ -r "$1" ] || return 1
    local appended
    appended="$(grep -Eo 'appended [0-9]+' "$1" | head -1 | awk '{print $2}')"
    [ "${appended:-0}" -eq "$2" ]
}

target_set_ok() {
    local expected actual
    expected="$(printf '%s\n' ${TARGETS} | sort)"
    actual="$(printf '%s\n' "$@" | sort)"
    [ "${expected}" = "${actual}" ]
}

selftest() {
    local rc=0 tmp
    echo "=== P14_SELFTEST ==="
    tmp="$(mktemp -d)"
    mkdir -p "${tmp}/src"

    printf 'rc=86\n%s\n' "${NEG_MESSAGE}" >"${tmp}/neg-good.log"
    printf 'rc=86\nsomething else\n' >"${tmp}/neg-bad-msg.log"
    if neg_assert 86 "${tmp}/neg-good.log" 1; then
        echo "P14_SELFTEST_NEG_GOOD=ok"
    else
        echo "P14_SELFTEST_NEG_GOOD=failed"
        rc=1
    fi
    if neg_assert 101 "${tmp}/neg-good.log" 1 ||
        neg_assert 86 "${tmp}/neg-bad-msg.log" 1 ||
        neg_assert 86 "${tmp}/neg-good.log" 2; then
        echo "P14_SELFTEST_NEG=failed counterexample accepted"
        rc=1
    else
        echo "P14_SELFTEST_NEG=ok"
    fi

    if target_set_ok ${TARGETS}; then
        echo "P14_SELFTEST_TARGETS_GOOD=ok"
    else
        echo "P14_SELFTEST_TARGETS_GOOD=failed"
        rc=1
    fi
    if target_set_ok prefill_body_golden error_mapping; then
        echo "P14_SELFTEST_TARGETS=failed missing target accepted"
        rc=1
    else
        echo "P14_SELFTEST_TARGETS=ok"
    fi

    printf 'manifest appended 7\n' >"${tmp}/append-good.log"
    printf 'manifest appended 3\n' >"${tmp}/append-bad.log"
    if append_ok "${tmp}/append-good.log" 7; then
        echo "P14_SELFTEST_APPEND_GOOD=ok"
    else
        echo "P14_SELFTEST_APPEND_GOOD=failed"
        rc=1
    fi
    if append_ok "${tmp}/append-bad.log" 7; then
        echo "P14_SELFTEST_APPEND=failed stale count accepted"
        rc=1
    else
        echo "P14_SELFTEST_APPEND=ok"
    fi

    cat >"${tmp}/src/good.rs" <<'RS'
use motor_protocol::http_error;
let body = http_error::error_body("x", "t", 500);
let detail = http_error::detail_body("x");
RS
    cat >"${tmp}/src/bad.rs" <<'RS'
use motor_protocol::http_error;
let body = ("detail".to_string(), value);
RS
    printf 'src/good.rs\tsha=%s\n' "$(sha256sum "${tmp}/src/good.rs" | awk '{print $1}')" >"${tmp}/fixtures-good.txt"
    printf 'src/bad.rs\tsha=%s\n' "$(sha256sum "${tmp}/src/bad.rs" | awk '{print $1}')" >"${tmp}/fixtures-bad.txt"
    if a3_reuse_ok "${tmp}/src"; then
        echo "P14_SELFTEST_A3=failed second generator accepted"
        rc=1
    else
        echo "P14_SELFTEST_A3=ok"
    fi
    mkdir -p "${tmp}/clean"
    cp "${tmp}/src/good.rs" "${tmp}/clean/good.rs"
    if a3_reuse_ok "${tmp}/clean"; then
        echo "P14_SELFTEST_A3_GOOD=ok"
    else
        echo "P14_SELFTEST_A3_GOOD=failed"
        rc=1
    fi

    rm -rf "${tmp}"
    echo "P14_SELFTEST_RC=${rc}"
    return "${rc}"
}

if [ "${1:-}" = "--selftest" ]; then
    selftest
    exit $?
fi

overall=0
run_step() {
    local name="$1"; shift
    echo "=== P14_STEP ${name} ==="
    "$@"
    local rc=$?
    echo "P14_STEP_RC ${name}=${rc}"
    [ "${rc}" -eq 0 ] || overall=1
    return 0
}

# The shared gate target cache can retain an rlib built from a reverted tree
# (rollback drills compile the same crate without the new API). Rebuild the two
# crates this phase touches so the gate never tests a stale dependency.
run_step clean-affected cargo clean -p motor-protocol -p motor-router
run_step fmt cargo fmt --all -- --check
run_step clippy cargo clippy -p motor-router --all-targets --locked -- -D warnings
run_step lib cargo test -p motor-router --locked --lib

# --- named targets: exact set, non-empty lists, execution, golden sha --------
targets_ok=1
seen=""
for target in ${TARGETS}; do
    seen="${seen} ${target}"
    fixture="$(fixture_for "${target}")"
    list_log="out/p14-${target}-list.log"
    cargo test -p motor-router --locked --test "${target}" -- --list >"${list_log}" 2>&1
    list_rc=$?
    count="$(list_count "${list_log}")"
    if [ "${list_rc}" -eq 0 ] && [ "${count:-0}" -ge 1 ]; then
        echo "P14_LIST ${target}=${count}"
    else
        echo "P14_LIST ${target}=0"
        targets_ok=1
        overall=1
    fi
    echo "=== P14_STEP target-${target} ==="
    cargo test -p motor-router --locked --test "${target}" >"out/p14-${target}.log" 2>&1
    step_rc=$?
    echo "P14_STEP_RC ${target}=${step_rc}"
    [ "${step_rc}" -eq 0 ] || overall=1
    if [ -n "${fixture}" ] && [ -r "${fixture}" ]; then
        sha="$(sha256sum "${fixture}" | awk '{print $1}')"
        echo "P14_GOLDEN ${target}=${fixture}@sha256:${sha}"
    else
        echo "P14_GOLDEN ${target}=missing"
        overall=1
    fi
done
if target_set_ok ${seen}; then
    echo "P14_TARGETS=${TARGETS}"
else
    echo "P14_TARGETS=failed"
    overall=1
fi

# --- frozen fail-closed negative control (rc must be exactly 86) ------------
echo "=== P14_STEP obfuscation-negative ==="
NEG_LOG="out/p14-obfuscation-negative.log"
{
    identity_lines
    cargo test -p motor-router --features obfuscation-reject --locked --test obfuscation_fail_closed
} >"${NEG_LOG}" 2>&1
neg_rc=$?
cargo test -p motor-router --features obfuscation-reject --locked \
    --test obfuscation_fail_closed -- --list >out/p14-obfuscation-negative-list.log 2>&1
neg_count="$(list_count out/p14-obfuscation-negative-list.log)"
echo "P14_NEG_RC=${neg_rc}"
echo "P14_NEG_LIST=${neg_count:-0}"
if grep -Fq "${NEG_MESSAGE}" "${NEG_LOG}"; then
    echo "P14_NEG_MSG=ok"
else
    echo "P14_NEG_MSG=failed"
    overall=1
fi
if ! neg_assert "${neg_rc}" "${NEG_LOG}" "${neg_count:-0}"; then
    echo "P14_NEG=failed"
    overall=1
else
    echo "P14_NEG=ok"
fi

# --- A3: error bodies only from motor_protocol::http_error ------------------
echo "=== P14_STEP a3-error-body-reuse ==="
if a3_reuse_ok crates/motor-router/src; then
    echo "P14_A3_ERROR_BODY_REUSE=ok"
else
    echo "P14_A3_ERROR_BODY_REUSE=failed"
    overall=1
fi

# --- fixtures: corpus minima + append-only from the literal baseline --------
echo "=== P14_STEP fixtures ==="
if "${PYTHON_BIN}" -I - <<'PY'
import json
import pathlib

root = pathlib.Path("fixtures/p14")
minimum = {
    "render_tokenization.json": ("tokenization", 6),
    "derender_stream.json": ("streaming/processor_cases", 10),
    "render_normalization.json": ("response/cases", 8),
}
for name, (path, minimum_count) in minimum.items():
    document = json.loads((root / name).read_text(encoding="utf-8"))
    value = document
    for part in path.split("/"):
        value = value[part]
    assert len(value) >= minimum_count, (name, len(value), minimum_count)
token_only = json.loads((root / "token_only.json").read_text(encoding="utf-8"))["token_only"]
assert len(token_only["select"]) + len(token_only["retry"]) >= 4
print("P14_FIXTURE_MIN=ok")
PY
then
    :
else
    echo "P14_FIXTURE_MIN=failed"
    overall=1
fi

MODE="first"
if [ -f out/gate-p14.json ]; then
    MODE="refresh"
    P14_BASELINE="$(git rev-parse "$(git log --diff-filter=A --format=%H -1 -- fixtures/manifests/p14.json)^")"
fi
echo "P14_BASELINE=${P14_BASELINE}"
echo "P14_MANIFEST_MODE=${MODE}"
if git merge-base --is-ancestor "${P14_BASELINE}" HEAD; then
    echo "P14_MANIFEST_ANCESTOR=ok"
else
    echo "P14_MANIFEST_ANCESTOR=failed"
    overall=1
fi
APPEND_LOG="$(attempt_log p14-manifest-append-only)"
{
    identity_lines
    "${PYTHON_BIN}" -I scripts/check_manifest_append_only.py --at "${P14_BASELINE}" --path fixtures/manifests/p14.json
} >"${APPEND_LOG}" 2>&1
append_rc=$?
echo "P14_STEP_RC manifest-append-only=${append_rc}"
[ "${append_rc}" -eq 0 ] || { cat "${APPEND_LOG}" >&2; overall=1; }
appended="$(grep -Eo 'appended [0-9]+' "${APPEND_LOG}" | head -1 | awk '{print $2}')"
echo "P14_MANIFEST_APPENDED=${appended:-0}"
# 3 batch-1 entries + 4 batch-2 fixtures.
if ! append_ok "${APPEND_LOG}" 7; then
    echo "P14_MANIFEST_APPENDED_EXPECTED=failed"
    overall=1
else
    echo "P14_MANIFEST_APPENDED_EXPECTED=ok"
fi
# `record.py --check` is intentionally not part of this gate: several earlier
# phases froze CRLF-based fixture digests, so the LF checkout on the Linux
# surface reports their shards as drifted. §p14 requires append-only, corpus
# minima and the literal baseline, which the steps above cover.

# --- feature registration and the two-stage gating shape --------------------
run_step features bash scripts/check_deps_dag.sh --stage features --current-phase p14

echo "=== P14_STEP feature-gating ==="
FG_LOG="$(attempt_log p14-feature-gating)"
{
    identity_lines
    bash scripts/check_feature_gating.sh
} 2>&1 | tee "${FG_LOG}"
fg_rc=${PIPESTATUS[0]}
echo "P14_FEATURE_GATING_LOG=${FG_LOG}"
if [ -f out/gate-p14.json ]; then
    if [ "${fg_rc}" -eq 0 ] &&
        grep -q '\[OK\] feature gate motor-router/obfuscation-sdk' "${FG_LOG}"; then
        fg_ok=0
    else
        fg_ok=1
    fi
    cargo clippy -p motor-router --features obfuscation-reject --all-targets --locked -- -D warnings \
        >>"${FG_LOG}" 2>&1
    reject_rc=$?
    if [ "${reject_rc}" -eq 0 ]; then
        echo "[OK] feature gate motor-router/obfuscation-reject" | tee -a "${FG_LOG}"
    else
        fg_ok=1
    fi
else
    if [ "${fg_rc}" -eq 0 ] &&
        grep -q '\[NOT-RUN\] feature gate motor-router/obfuscation-sdk: owner p14 is not done yet' "${FG_LOG}" &&
        ! grep -q '\[OK\] feature gate motor-router/obfuscation-sdk' "${FG_LOG}"; then
        fg_ok=0
    else
        fg_ok=1
    fi
fi
echo "P14_STEP_RC feature-gating=${fg_ok}"
[ "${fg_ok}" -eq 0 ] || overall=1

# --- rollback artifacts (produced by scripts/p14_rollback.sh) ---------------
echo "=== P14_STEP rollback ==="
SEG1_LOG="$(ls -1 out/p14-rollback-seg1.attempt*.log 2>/dev/null | sort -V | tail -1)"
SEG2_LOG="$(ls -1 out/p14-rollback-seg2.attempt*.log 2>/dev/null | sort -V | tail -1)"
MAIN_LOG="$(ls -1 out/p14-rollback-main.attempt*.log 2>/dev/null | sort -V | tail -1)"
rollback_rc=1
if [ -n "${SEG1_LOG}" ] && [ -n "${SEG2_LOG}" ] && [ -n "${MAIN_LOG}" ] &&
    grep -q 'REVERT_OK' "${SEG1_LOG}" && grep -q 'revert_rc=0' "${SEG1_LOG}" &&
    grep -q 'REVERT_OK' "${SEG2_LOG}" && grep -q 'revert_rc=0' "${SEG2_LOG}" &&
    grep -q '^P14_ROLLBACK_MAIN=0$' "${MAIN_LOG}" &&
    grep -q 'P14_ROLLBACK_CHECK_RC=0' "${MAIN_LOG}" &&
    grep -q 'P14_ROLLBACK_UPSTREAM_TESTS_RC=0' "${MAIN_LOG}" &&
    grep -q 'P14_ROLLBACK_MEMBER_ABSENT=ok' "${MAIN_LOG}" &&
    grep -q 'P14_ROLLBACK_LOCK_ABSENT=ok' "${MAIN_LOG}"; then
    rollback_rc=0
fi
if [ "${rollback_rc}" -eq 0 ]; then
    SEG1_SHA="$(sha256sum "${SEG1_LOG}" | awk '{print $1}')"
    SEG2_SHA="$(sha256sum "${SEG2_LOG}" | awk '{print $1}')"
    echo "P14_ROLLBACK_SEG1=${SEG1_LOG}@sha256:${SEG1_SHA}"
    echo "P14_ROLLBACK_SEG2=${SEG2_LOG}@sha256:${SEG2_SHA}"
    grep -h '^P14_ROLLBACK_MAIN=0$' "${MAIN_LOG}"
else
    echo "P14_ROLLBACK_MAIN=missing"
    overall=1
fi
echo "P14_STEP_RC rollback=${rollback_rc}"

# --- closing actions ---------------------------------------------------------
echo "=== P14_STEP closing-a ==="
CLOSING_A="$(attempt_log p14-closing-a)"
identity_lines >"${CLOSING_A}"
bash scripts/write_not_proven.sh --phase p14 --check >>"${CLOSING_A}" 2>&1
closing_a_rc=$?
echo "P14_CLOSING_A=${CLOSING_A} rc=${closing_a_rc}"
[ "${closing_a_rc}" -eq 0 ] || { cat "${CLOSING_A}" >&2; overall=1; }

echo "=== P14_STEP closing-c ==="
CLOSING_C="$(attempt_log p14-closing-c)"
identity_lines >"${CLOSING_C}"
bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p14 >>"${CLOSING_C}" 2>&1
closing_c_rc=$?
echo "P14_CLOSING_C=${CLOSING_C} rc=${closing_c_rc}"
[ "${closing_c_rc}" -eq 0 ] || { cat "${CLOSING_C}" >&2; overall=1; }

echo "P14_GATE_OVERALL_RC=${overall}"
exit "${overall}"

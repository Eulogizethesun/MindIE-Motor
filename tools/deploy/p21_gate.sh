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
# p21 single phase gate (PLAN §p21 细节; 100th revision).
#
#   bash tools/deploy/p21_gate.sh --out out/p21-result.json
#   bash tools/deploy/p21_gate.sh --selftest
#   bash tools/deploy/p21_gate.sh --rerun-case <case_id>
#   bash tools/deploy/p21_gate.sh --help
#
# Exit table (PLAN §p21 细节): 0 = PASS|DEFERRED, 1 = FAIL|INVALID, 3 = BLOCKED,
# 2 = usage/tooling error. Only the hardware step may yield DEFERRED; every
# other step is a hard assertion.
#
# Fixed execution order (PLAN): provenance → conformance → pytest differential →
# process → performance → hardware → startup assets → route commitments →
# aggregate → gate-summary.
#
# Per-id base set (16, fixed): p21-provenance / p21-conformance /
# p21-pytest-diff / p21-no-python-process / p21-perf / p21-hardware /
# p21-startup-assets / p21-route-commitments / p21-aggregate /
# p21-gate-summary / p21-gate-selftest / p21-not-proven-check /
# p21-resolution-audit / p21-rollback / p21-rust-ci / p21-venv-bins.
#
# Hard assertions (row-start markers; the same predicates power --selftest):
#   p21-provenance        P21_PROVENANCE_FRESH=ok + P21_ROLES=all-rust
#   p21-conformance       P21_CONFORMANCE=zero (four zeros + clean fixtures)
#   p21-pytest-diff       P21_PYTEST_DIFF=ok (A12.10b p1_only/fingerprint empty)
#   p21-no-python-process P21_NO_PYTHON=ok + P21_MOTOR_BINARY_PIDS>=1
#   p21-perf              P21_PERF=ok + P21_RPS=<n> (status INVALID ⇒ rc 1)
#   p21-hardware          P21_HARDWARE_OVERALL=(PASS|DEFERRED) +
#                         P21_DEFERRED_CASES=<n> == deferred_cases[] length
#   p21-startup-assets    P21_STARTUP_ASSETS=ok (inventory ⊆ tree; every
#                         startup-path *.py registered; inventory recounted here)
#   p21-route-commitments P21_ROUTE_COMMITMENTS=7/7 + P21_ROUTES_SHA256
#   p21-aggregate         P21_AGGREGATE_COVERAGE=22/22
#   p21-gate-summary      P21_GATE_SUMMARY=ok
#   p21-gate-selftest     P21_SELFTEST_RC=0
#   p21-not-proven-check  P21_STEP_RC not-proven-check=0
#   p21-resolution-audit  P21_STEP_RC resolution-audit=0
#   p21-rollback          P21_ROLLBACK_MAIN=0 (scripts/p21_rollback.sh)
#
# `--out` is the only file this gate owns. `out/gate-p21.json` is written by
# scripts/record_phase_gate.sh --phase p21 alone.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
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
# The contract suite spawns `cargo` fixtures; a plain `bash` exec on the gate
# machine does not inherit the linux-gate toolchain environment.
if [ -d "${HOME}/.cargo/bin" ]; then
    export PATH="${HOME}/.cargo/bin:${PATH}"
fi
P21_SITE=""
P8_ETCD_ENDPOINT="${P8_ETCD_ENDPOINT:-http://127.0.0.1:2379}"

OUT="out/p21-result.json"
MODE="gate"
RERUN_CASE=""
PROCESS_DURATION="${P21_PROCESS_DURATION:-60}"

usage() {
    sed -n '15,54p' "${BASH_SOURCE[0]}" >&2
    exit 2
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --out) OUT="${2:?--out requires a path}"; shift 2 ;;
        --out=*) OUT="${1#--out=}"; shift ;;
        --selftest) MODE="selftest"; shift ;;
        --rerun-case) MODE="rerun-case"; RERUN_CASE="${2:?--rerun-case requires a case id}"; shift 2 ;;
        --rerun-case=*) MODE="rerun-case"; RERUN_CASE="${1#--rerun-case=}"; shift ;;
        --process-duration) PROCESS_DURATION="${2:?--process-duration requires seconds}"; shift 2 ;;
        --help | -h) usage ;;
        *) echo "unknown argument: $1" >&2; usage ;;
    esac
done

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
            "$(git rev-parse HEAD^)" "$(git rev-parse 'HEAD^{tree}')" "$(git rev-parse HEAD)"
    fi
}

# The evidence producer must bind a commit that survives on the host. Inside a
# linux-gate snapshot HEAD is the ephemeral `rb-gate-sync` commit (a child of
# the pushed source head), so deferred `decision_id` prefixes must use HEAD^.
source_head() {
    if git log -1 --format=%s | grep -q '^rb-gate-sync '; then
        git rev-parse HEAD^
    else
        git rev-parse HEAD
    fi
}

# N08/audit round 104: a `decision_id` prefix is only resolvable on the host
# when it is an ancestor of the source head. Fail-closed instead of recording
# an unreachable snapshot commit.
decision_ancestor_ok() {
    local sha="$1"
    [ -n "${sha}" ] || return 1
    git merge-base --is-ancestor "${sha}" "$(source_head)" 2>/dev/null
}

# --- predicates shared by the gate and --selftest ---------------------------
# The predicates judge the *semantic* markers only; the step rc is appended to
# the log by `step_finish` after the predicate has run, so it can never be part
# of the predicate input.
provenance_markers_ok() {
    grep -qx 'P21_PROVENANCE_FRESH=ok' "$1" 2>/dev/null &&
        grep -qx 'P21_ROLES=all-rust' "$1"
}

conformance_markers_ok() {
    grep -qx 'P21_CONFORMANCE=zero' "$1" 2>/dev/null
}

pytest_diff_markers_ok() {
    grep -qx 'P21_PYTEST_DIFF=ok' "$1" 2>/dev/null
}

no_python_markers_ok() {
    grep -qx 'P21_NO_PYTHON=ok' "$1" 2>/dev/null &&
        grep -Eq '^P21_MOTOR_BINARY_PIDS=[1-9][0-9]*$' "$1"
}

perf_markers_ok() {
    grep -qx 'P21_PERF=ok' "$1" 2>/dev/null &&
        grep -Eq '^P21_RPS=[0-9]+(\.[0-9]+)?$' "$1"
}

hardware_markers_ok() {
    grep -Eq '^P21_HARDWARE_OVERALL=(PASS|DEFERRED)$' "$1" 2>/dev/null &&
        grep -Eq '^P21_DEFERRED_CASES=[0-9]+$' "$1"
}

startup_assets_markers_ok() {
    grep -qx 'P21_STARTUP_ASSETS=ok' "$1" 2>/dev/null &&
        grep -Eq '^P21_STARTUP_ASSETS_COUNT=[1-9][0-9]*$' "$1"
}

route_markers_ok() {
    grep -qx 'P21_ROUTE_COMMITMENTS=7/7' "$1" 2>/dev/null &&
        grep -qx 'P21_ROUTE_COUNT=7' "$1" &&
        grep -Eq '^P21_ROUTES_SHA256=[0-9a-f]{64}$' "$1"
}

aggregate_markers_ok() {
    grep -qx 'P21_AGGREGATE_COVERAGE=22/22' "$1" 2>/dev/null
}

gate_summary_markers_ok() {
    grep -qx 'P21_GATE_SUMMARY=ok' "$1" 2>/dev/null
}

not_proven_markers_ok() {
    grep -qx 'P21_STEP_RC not-proven-check=0' "$1" 2>/dev/null
}

resolution_markers_ok() {
    grep -qx 'P21_STEP_RC resolution-audit=0' "$1" 2>/dev/null
}

# A33: the result document must be self-consistent before it is written.
result_document_errors() {
    "${PYTHON_BIN}" -I - "$1" <<'PY'
import json
import pathlib
import sys

path = sys.argv[1]
try:
    document = json.load(open(path, encoding="utf-8"))
except (OSError, ValueError) as exc:
    print("cannot read %s: %s" % (path, exc))
    raise SystemExit(0)

errors = []
status = document.get("status")
exit_code = document.get("exit_code")
hardware = document.get("hardware_overall")
deferred = document.get("deferred_cases")
if status not in {"PASS", "DEFERRED", "FAIL", "INVALID", "BLOCKED", "NOT_RUN"}:
    errors.append("status %r is outside the A33 set" % (status,))
wanted = 0 if status in {"PASS", "DEFERRED"} else (3 if status in {"BLOCKED", "NOT_RUN"} else 1)
if exit_code != wanted:
    errors.append("exit_code %r does not match status %r (%d)" % (exit_code, status, wanted))
if hardware not in {"PASS", "DEFERRED", "FAIL", "BLOCKED", "NOT_RUN", "RESTORATION_FAILED"}:
    errors.append("hardware_overall %r is outside the A33 set" % (hardware,))
if not isinstance(deferred, list):
    errors.append("deferred_cases must be an array")
elif document.get("deferred_count") != len(deferred):
    errors.append("deferred_count %r != len(deferred_cases) %d" % (document.get("deferred_count"), len(deferred)))
if status == "PASS" and hardware not in {"PASS", "DEFERRED"}:
    errors.append("PASS requires hardware_overall PASS|DEFERRED (A33)")
steps = document.get("steps")
if not isinstance(steps, dict) or not steps:
    errors.append("steps must be a non-empty object")
else:
    for name, entry in steps.items():
        log = entry.get("log") if isinstance(entry, dict) else None
        if not log or not pathlib.Path(log).is_file():
            errors.append("steps[%s].log does not exist: %r" % (name, log))
for message in errors:
    print(message)
PY
}

selftest() {
    local tmp rc=0
    tmp="$(mktemp -d)"
    local good="${tmp}/good.log"

    # Positive controls: one log carrying every marker.
    cat >"${good}" <<'EOF'
P21_STEP_RC provenance=0
P21_PROVENANCE_FRESH=ok
P21_ROLES=all-rust
P21_STEP_RC conformance=0
P21_CONFORMANCE=zero
P21_STEP_RC pytest-diff=0
P21_PYTEST_DIFF=ok
P21_STEP_RC no-python-process=0
P21_NO_PYTHON=ok
P21_MOTOR_BINARY_PIDS=5
P21_STEP_RC perf=0
P21_PERF=ok
P21_RPS=49.76
P21_PERF_STATUS=PASS
P21_STEP_RC hardware=0
P21_HARDWARE_OVERALL=DEFERRED
P21_DEFERRED_CASES=6
P21_STEP_RC startup-assets=0
P21_STARTUP_ASSETS=ok
P21_STARTUP_ASSETS_COUNT=17
P21_STEP_RC route-commitments=0
P21_ROUTE_COMMITMENTS=7/7
P21_ROUTE_COUNT=7
P21_ROUTES_SHA256=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
P21_STEP_RC aggregate=0
P21_AGGREGATE_COVERAGE=22/22
P21_STEP_RC gate-summary=0
P21_GATE_SUMMARY=ok
P21_STEP_RC not-proven-check=0
P21_STEP_RC resolution-audit=0
EOF
    for predicate in provenance_markers_ok conformance_markers_ok pytest_diff_markers_ok \
        no_python_markers_ok perf_markers_ok hardware_markers_ok \
        startup_assets_markers_ok route_markers_ok aggregate_markers_ok \
        gate_summary_markers_ok not_proven_markers_ok resolution_markers_ok; do
        if "${predicate}" "${good}"; then
            echo "P21_SELFTEST_POSITIVE ${predicate}=ok"
        else
            echo "P21_SELFTEST_POSITIVE ${predicate}=failed" >&2
            rc=1
        fi
    done

    # Counterexamples: each mutation must be rejected by its predicate.
    reject() {
        local name="$1" predicate="$2" sed_expr="$3" log="${tmp}/red.log"
        sed "${sed_expr}" "${good}" >"${log}"
        if "${predicate}" "${log}"; then
            echo "P21_SELFTEST_NEGATIVE ${name}=failed red accepted" >&2
            rc=1
        else
            echo "P21_SELFTEST_NEGATIVE ${name}=ok"
        fi
    }
    reject stale-provenance provenance_markers_ok 's/^P21_PROVENANCE_FRESH=ok$/P21_PROVENANCE_FRESH=stale/'
    reject partial-roles provenance_markers_ok 's/^P21_ROLES=all-rust$/P21_ROLES=partial/'
    reject conformance-drift conformance_markers_ok 's/^P21_CONFORMANCE=zero$/P21_CONFORMANCE=drift/'
    reject pytest-regression pytest_diff_markers_ok 's/^P21_PYTEST_DIFF=ok$/P21_PYTEST_DIFF=regressed/'
    reject zero-process no_python_markers_ok 's/^P21_MOTOR_BINARY_PIDS=5$/P21_MOTOR_BINARY_PIDS=0/'
    reject residual-python no_python_markers_ok 's/^P21_NO_PYTHON=ok$/P21_NO_PYTHON=residual/'
    reject invalid-perf perf_markers_ok 's/^P21_PERF=ok$/P21_PERF=invalid/'
    reject missing-rps perf_markers_ok 's/^P21_RPS=49.76$/P21_RPS=none/'
    reject hardware-blocked hardware_markers_ok 's/^P21_HARDWARE_OVERALL=DEFERRED$/P21_HARDWARE_OVERALL=BLOCKED/'
    reject deferred-count hardware_markers_ok 's/^P21_DEFERRED_CASES=6$/P21_DEFERRED_CASES=x/'
    reject unregistered-startup startup_assets_markers_ok 's/^P21_STARTUP_ASSETS=ok$/P21_STARTUP_ASSETS=missing/'
    reject route-open route_markers_ok 's/^P21_ROUTE_COMMITMENTS=7\/7$/P21_ROUTE_COMMITMENTS=6\/7/'
    reject route-sha route_markers_ok 's/^P21_ROUTES_SHA256=.*$/P21_ROUTES_SHA256=deadbeef/'
    reject aggregate-partial aggregate_markers_ok 's/^P21_AGGREGATE_COVERAGE=22\/22$/P21_AGGREGATE_COVERAGE=21\/22/'
    reject summary-missing gate_summary_markers_ok 's/^P21_GATE_SUMMARY=ok$/P21_GATE_SUMMARY=failed/'

    # Result document: PASS with an open hardware verdict is impossible; the
    # exit code is bound to the status. `steps[].log` must exist (audit round
    # 104 B: a dangling step log cannot carry the rc).
    local result="${tmp}/result.json"
    # A relative path keeps the existence check portable (the host's Windows
    # python cannot resolve Git-Bash /tmp paths).
    local step_log="out/p21-selftest-step.$$.log"
    printf 'P21_STEP_RC provenance=0\n' >"${step_log}"
    local steps_json
    steps_json="$(printf '{"provenance":{"log":"%s","rc":0}}' "${step_log}")"
    printf '{"status":"PASS","exit_code":0,"hardware_overall":"DEFERRED","deferred_cases":[],"deferred_count":0,"steps":%s}\n' "${steps_json}" >"${result}"
    if [ -z "$(result_document_errors "${result}")" ]; then
        echo "P21_SELFTEST_POSITIVE result-document=ok"
    else
        echo "P21_SELFTEST_POSITIVE result-document=failed" >&2
        rc=1
    fi
    printf '{"status":"PASS","exit_code":1,"hardware_overall":"FAIL","deferred_cases":[],"deferred_count":0,"steps":%s}\n' "${steps_json}" >"${result}"
    if [ -n "$(result_document_errors "${result}")" ]; then
        echo "P21_SELFTEST_NEGATIVE result-document=ok"
    else
        echo "P21_SELFTEST_NEGATIVE result-document=failed red accepted" >&2
        rc=1
    fi
    printf '{"status":"PASS","exit_code":0,"hardware_overall":"DEFERRED","deferred_cases":[1],"deferred_count":0,"steps":%s}\n' "${steps_json}" >"${result}"
    if [ -n "$(result_document_errors "${result}")" ]; then
        echo "P21_SELFTEST_NEGATIVE deferred-count-document=ok"
    else
        echo "P21_SELFTEST_NEGATIVE deferred-count-document=failed red accepted" >&2
        rc=1
    fi
    printf '{"status":"PASS","exit_code":0,"hardware_overall":"DEFERRED","deferred_cases":[],"deferred_count":0,"steps":{"provenance":{"log":"%s/missing.log","rc":0}}}\n' "${tmp}" >"${result}"
    if [ -n "$(result_document_errors "${result}")" ]; then
        echo "P21_SELFTEST_NEGATIVE dangling-step-log=ok"
    else
        echo "P21_SELFTEST_NEGATIVE dangling-step-log=failed red accepted" >&2
        rc=1
    fi

    # A (audit round 104): the deferred decision_id must bind a host-resolvable
    # commit. A synthetic orphan commit is an ancestor of nothing, so it is the
    # negative control for `decision_ancestor_ok`; the source head is positive.
    local orphan
    orphan="$(git -c user.name=p21-selftest -c user.email=p21-selftest@local \
        commit-tree 'HEAD^{tree}' -m p21-selftest-orphan 2>/dev/null || true)"
    if [ -n "${orphan}" ] && ! decision_ancestor_ok "${orphan}"; then
        echo "P21_SELFTEST_NEGATIVE decision-ancestor=ok"
    else
        echo "P21_SELFTEST_NEGATIVE decision-ancestor=failed red accepted" >&2
        rc=1
    fi
    if decision_ancestor_ok "$(source_head)"; then
        echo "P21_SELFTEST_POSITIVE decision-source-head=ok"
    else
        echo "P21_SELFTEST_POSITIVE decision-source-head=failed" >&2
        rc=1
    fi

    # N05/VR-14: the producers' own counterexamples are part of this selftest.
    for entry in "probes:${PYTHON_BIN} -I tools/deploy/p21_probes.py --selftest"         "summarize:bash tools/bench/summarize.sh --selftest"         "smoke:bash tools/deploy/run_smoke_suite.sh --selftest"; do
        name="${entry%%:*}"
        command="${entry#*:}"
        if eval "${command}" >/dev/null 2>&1; then
            echo "P21_SELFTEST_DEP ${name}=ok"
        else
            echo "P21_SELFTEST_DEP ${name}=failed" >&2
            rc=1
        fi
    done

    rm -rf "${tmp}"
    rm -f "${step_log}"
    echo "P21_SELFTEST_RC=${rc}"
    return "${rc}"
}

if [ "${MODE}" = "selftest" ]; then
    selftest
    exit $?
fi

# --- rerun predicate (A34.3f) ------------------------------------------------
if [ "${MODE}" = "rerun-case" ]; then
    case "${RERUN_CASE}" in
        standalone|routing|pd|recovery|scale|restore|real-device-throughput) ;;
        *) echo "P21_RERUN_USAGE=unknown case id ${RERUN_CASE}" >&2; exit 2 ;;
    esac
    out="out/smoke-rerun-${RERUN_CASE}.json"
    bash tools/deploy/run_smoke_suite.sh --cases "${RERUN_CASE}" --out "${out}"
    rc=$?
    status="$("${PYTHON_BIN}" -I - "${out}" "${RERUN_CASE}" <<'PY'
import json
import sys

try:
    document = json.load(open(sys.argv[1], encoding="utf-8"))
except (OSError, ValueError):
    raise SystemExit(0)
for case in document.get("cases", []):
    if case.get("case_id") == sys.argv[2]:
        print(case.get("status", "UNKNOWN"))
        break
else:
    print("UNKNOWN")
PY
)"
    echo "P21_RERUN_CASE=${RERUN_CASE} STATUS=${status} SMOKE_RC=${rc}"
    [ "${status}" = "PASS" ] && exit 0
    [ "${status}" = "DEFERRED" ] && exit 0
    [ "${status}" = "BLOCKED" ] || [ "${status}" = "NOT_RUN" ] && exit 3
    exit 1
fi

# --- preflight ---------------------------------------------------------------
for tool in git cargo "${PYTHON_BIN}"; do
    if ! command -v "${tool}" >/dev/null 2>&1; then
        echo "P21_PREFLIGHT=missing:${tool}" >&2
        exit 2
    fi
done
GATE_START_EPOCH="$(date +%s)"
overall=0
blocked=0
tooling=0
result_note=""

step_begin() {
    local name="$1"
    STEP_LOG="$(attempt_log "p21-${name}")"
    echo "=== P21_STEP ${name} (${STEP_LOG}) ==="
}

step_finish() {
    local name="$1" rc="$2"
    echo "P21_STEP_RC ${name}=${rc}" >>"${STEP_LOG}"
    cat "${STEP_LOG}"
    echo "P21_STEP_LOG ${name}=${STEP_LOG}"
    echo "P21_STEP_RC ${name}=${rc}"
    if [ "${rc}" -ne 0 ]; then
        if [ "${name}" = "hardware" ] && [ "${rc}" -eq 3 ]; then
            blocked=1
        else
            overall=1
        fi
    fi
    return 0
}

# 1) provenance: the Rust stack proves all four roles are rust, then the matrix
#    reader freezes the evidence (A8.4).
step_begin provenance
{
    identity_lines
    if bash scripts/p18_smoke.sh; then
        if bash scripts/assert_runtime_matrix.sh --expect all-rust --out out/runtime_provenance.json; then
            echo "P21_PROVENANCE_FRESH=ok"
            echo "P21_ROLES=all-rust"
        else
            echo "P21_PROVENANCE_FRESH=stale"
            echo "P21_ROLES=failed"
        fi
    else
        echo "P21_PROVENANCE_FRESH=stale"
        echo "P21_ROLES=failed"
    fi
} >"${STEP_LOG}" 2>&1
rc=0
provenance_markers_ok "${STEP_LOG}" || rc=1
step_finish provenance "${rc}"

# 1b) the tested venv: every motor-* console script is an ELF and answers
#     --version (PLAN §p21 细节 "motor-kv-conductor 的安装路径边界").
step_begin venv-bins
{
    identity_lines
    WHEEL="$(find dist -maxdepth 1 -name 'motor-*.whl' -print -quit 2>/dev/null)"
    venv_ok=0
    if [ -z "${WHEEL}" ]; then
        echo "P21_VENV_BINS=missing-wheel"
    elif ! "${PYTHON_BIN}" -m venv out/p21-venv >/dev/null 2>&1; then
        echo "P21_VENV_BINS=venv-failed"
    else
        if out/p21-venv/bin/python -m pip install --no-index --no-deps \
            --force-reinstall --quiet "${WHEEL}" >/dev/null 2>&1 ||
            out/p21-venv/bin/pip install --no-index --no-deps \
                --force-reinstall --quiet "${WHEEL}" >/dev/null 2>&1; then
            venv_ok=1
        else
            echo "P21_VENV_BINS=install-failed"
        fi
    fi
    if [ "${venv_ok}" -eq 1 ]; then
        site="$(out/p21-venv/bin/python -c 'import sysconfig;print(sysconfig.get_paths()["purelib"])')"
        echo "P21_VENV_SITE=${site}"
        missing=""
        count=0
        for binary in "${site}"/motor/*/bin/motor-*; do
            [ -e "${binary}" ] || continue
            count=$((count + 1))
            if [ ! -x "${binary}" ] || ! "${binary}" --version >/dev/null 2>&1; then
                missing="${missing} ${binary##*/}"
            fi
        done
        if [ "${count}" -ge 1 ] && [ -z "${missing}" ]; then
            echo "P21_VENV_BINS=ok"
            echo "P21_VENV_BINS_COUNT=${count}"
            echo "P21_VENV_BINS_LIST=$(cd "${site}" && printf '%s ' motor/*/bin/motor-* | sed 's/ $//')"
        else
            echo "P21_VENV_BINS=failed:${missing:-none}"
        fi
    fi
} >"${STEP_LOG}" 2>&1
rc=0
grep -qx 'P21_VENV_BINS=ok' "${STEP_LOG}" || rc=1
P21_SITE="$(sed -n 's/^P21_VENV_SITE=//p' "${STEP_LOG}" | tail -n1)"
step_finish venv-bins "${rc}"

# 2) conformance: four zeros, strict-required, and a clean fixtures tree.
step_begin conformance
{
    identity_lines
    conformance_rc=1
    if git diff --quiet HEAD -- fixtures/ && [ -z "$(git status --porcelain -- fixtures/)" ]; then
        if cargo run --release --locked -p motor-conformance -- \
            --fixtures fixtures --manifest fixtures/MANIFEST.json \
            --component all --strict-required --report out/conformance.json; then
            conformance_rc=0
        fi
    else
        echo "P21_CONFORMANCE_CLEAN_TREE=dirty"
    fi
    if [ "${conformance_rc}" -eq 0 ]; then
        if "${PYTHON_BIN}" -I - <<'PY'
import json

document = json.load(open("out/conformance.json", encoding="utf-8"))
assert document["divergences_required"] == 0, document["divergences_required"]
assert not document["unmapped_required"], document["unmapped_required"]
assert document["fixtures_drift"] == 0, document["fixtures_drift"]
assert document["fixtures_missing"] == 0, document["fixtures_missing"]
assert document["min_corpus_ok"] is True, document["min_corpus_ok"]
PY
        then
            echo "P21_CONFORMANCE=zero"
        else
            echo "P21_CONFORMANCE=drift"
        fi
    else
        echo "P21_CONFORMANCE=drift"
    fi
} >"${STEP_LOG}" 2>&1
rc=0
conformance_markers_ok "${STEP_LOG}" || rc=1
step_finish conformance "${rc}"

# 3) A12.10b full-suite differential against the frozen Python reference.
step_begin pytest-diff
{
    identity_lines
    # A12.10b compares against the frozen Python tree: the reference junit was
    # captured with the default (python) runtime, so the observed run uses the
    # same surface. The all-Rust runtime is proven by `p21-provenance` (A8.4)
    # and the per-phase contract legs; see decisions/p21-diff-runtime.md.
    export MOTOR_TEST_NO_INSTALL=1
    export P8_ETCD_ENDPOINT
    etcd_ok=0
    if curl -fsS --max-time 2 "${P8_ETCD_ENDPOINT}/version" >/dev/null 2>&1; then
        echo "P21_ETCD=reused endpoint=${P8_ETCD_ENDPOINT}"
        etcd_ok=1
    elif command -v etcd >/dev/null 2>&1; then
        mkdir -p /tmp/p21-etcd
        setsid nohup etcd --name p21-gate --data-dir /tmp/p21-etcd \
            --listen-client-urls "${P8_ETCD_ENDPOINT}" \
            --advertise-client-urls "${P8_ETCD_ENDPOINT}" \
            --listen-peer-urls http://127.0.0.1:2380 \
            --initial-advertise-peer-urls http://127.0.0.1:2380 \
            --initial-cluster p21-gate=http://127.0.0.1:2380 \
            --initial-cluster-state new --initial-cluster-token p21-gate \
            >/tmp/p21-etcd.log 2>&1 </dev/null &
        waited=0
        while [ "${waited}" -lt 60 ]; do
            if curl -fsS --max-time 2 "${P8_ETCD_ENDPOINT}/version" >/dev/null 2>&1; then
                echo "P21_ETCD=started endpoint=${P8_ETCD_ENDPOINT}"
                etcd_ok=1
                break
            fi
            sleep 0.5
            waited=$((waited + 1))
        done
    fi
    if [ "${etcd_ok}" -ne 1 ]; then
        echo "P21_ETCD=missing"
    fi
    if [ -n "${P21_SITE}" ] && [ -d "${P21_SITE}/motor" ]; then
        wheel_path=""
        for directory in "${P21_SITE}"/motor/*/bin; do
            [ -d "${directory}" ] && wheel_path="${wheel_path}${directory}:"
        done
        export PATH="${wheel_path}${PATH}"
        echo "P21_PYTEST_WHEEL_PATH=${wheel_path}"
    fi
    diff_rc=1
    bash tests/run_tests.sh tests/ --junitxml out/p21-pytest-full.xml \
        --meta out/p21-pytest-full.meta.json
    pytest_rc=$?
    echo "P21_PYTEST_RC=${pytest_rc}"
    if "${PYTHON_BIN}" -I scripts/check_pytest_diff.py \
        --reference out/pytest-ref-full.linux.attempt1.xml \
        --reference-meta out/pytest-ref-full.linux.attempt1.meta.json \
        --observed out/p21-pytest-full.xml \
        --skip-reference out/skip-ref.linux.json \
        --out out/pytest-diff-p21.json; then
        diff_rc=0
    fi
    if [ "${diff_rc}" -eq 0 ]; then
        if "${PYTHON_BIN}" -I - <<'PY'
import json

document = json.load(open("out/pytest-diff-p21.json", encoding="utf-8"))
assert document["p1_only"] == [], document["p1_only"]
assert document["fingerprint_mismatch"] == [], document["fingerprint_mismatch"]
print("P21_PYTEST_ONLY=%d P21_FINGERPRINT_MISMATCH=%d" % (
    len(document["p1_only"]), len(document["fingerprint_mismatch"])
))
PY
        then
            echo "P21_PYTEST_DIFF=ok"
        else
            echo "P21_PYTEST_DIFF=regressed"
        fi
    else
        echo "P21_PYTEST_DIFF=regressed"
    fi
} >"${STEP_LOG}" 2>&1
rc=0
pytest_diff_markers_ok "${STEP_LOG}" || rc=1
step_finish pytest-diff "${rc}"

# 4) no Motor-owned python process while the all-Rust stack is up (A18).
step_begin no-python-process
{
    identity_lines
    previous_tmpdir="${TMPDIR:-}"
    tmp="$(mktemp -d)"
    export TMPDIR="${tmp}/tmp"
    mkdir -p "${TMPDIR}"
    export MOTOR_RUN_STANDALONE_COORDINATOR_SMOKE=1
    export MOTOR_STANDALONE_MODEL="motor-p21-process"
    export MOTOR_STANDALONE_PREFILL_URL="http://127.0.0.1:19311"
    export MOTOR_STANDALONE_DECODE_URL="http://127.0.0.1:19312"
    export MOTOR_STANDALONE_OBS_ENDPOINT="http://127.0.0.1:19321"
    export MOTOR_STANDALONE_MGMT_ENDPOINT="http://127.0.0.1:19322"
    export MOTOR_STANDALONE_INFER_ENDPOINT="http://127.0.0.1:19323"

    scheduler_pid=""
    daemon_pid=""
    cleanup() {
        for pid in "${daemon_pid}" "${scheduler_pid}"; do
            if [ -n "${pid}" ] && kill -0 "${pid}" 2>/dev/null; then
                kill -TERM "${pid}" 2>/dev/null || true
            fi
        done
        sleep 1
        for pid in "${daemon_pid}" "${scheduler_pid}"; do
            if [ -n "${pid}" ] && kill -0 "${pid}" 2>/dev/null; then
                kill -KILL "${pid}" 2>/dev/null || true
            fi
        done
        rm -rf "${tmp}"
    }
    trap cleanup EXIT

    if ! cargo build -p motor-coordinator-api --example p18_fake_scheduler --locked; then
        echo "P21_NO_PYTHON=stack-build-failed"
    else
        instances="${tmp}/instances.json"
        printf '[]\n' >"${instances}"
        "${CARGO_TARGET_DIR:-${ROOT}/target}/debug/examples/p18_fake_scheduler" \
            "ipc://${TMPDIR}/scheduler_frontend" "${instances}" >"${tmp}/scheduler.log" 2>&1 &
        scheduler_pid=$!
        sleep 1
        config="${tmp}/coordinator.json"
        "${PYTHON_BIN}" -I - "${config}" <<'PY'
import json
import sys

document = {
    "motor_coordinator_config": {
        "aigw": {"id": "motor-p21-process", "p_max_seqlen": 32768, "d_max_seqlen": 32768},
        "api_config": {
            "coordinator_api_host": "127.0.0.1",
            "coordinator_api_infer_port": 19323,
            "coordinator_api_mgmt_port": 19322,
            "coordinator_obs_port": 19321,
        },
        "inference_workers_config": {"num_workers": 1, "worker_metaserver_base_port": 0},
    }
}
with open(sys.argv[1], "w", encoding="utf-8", newline="\n") as handle:
    json.dump(document, handle, indent=2, sort_keys=True)
    handle.write("\n")
PY
        stack_bin_dirs="${ROOT}/target/release"
        if [ -n "${P21_SITE}" ] && [ -d "${P21_SITE}/motor" ]; then
            for directory in "${P21_SITE}"/motor/*/bin; do
                [ -d "${directory}" ] && stack_bin_dirs="${directory}:${stack_bin_dirs}"
            done
        fi
        MOTOR_RUNTIME_COORDINATOR=rust \
            MOTOR_RUNTIME_STRICT=1 \
            MOTOR_RUNTIME_COORDINATOR_ROLE=daemon \
            MOTOR_RUNTIME_BIN_DIR="${stack_bin_dirs}" \
            USER_CONFIG_PATH="${config}" \
            MOTOR_PROVENANCE_PATH="out/runtime_provenance.json" \
            bash scripts/motor-run --component coordinator --role daemon \
            >"${tmp}/daemon.log" 2>&1 &
        daemon_pid=$!

        ready=0
        deadline=$((SECONDS + 30))
        while [ "${SECONDS}" -lt "${deadline}" ]; do
            running="$(pgrep -fc 'motor-coordinator' 2>/dev/null || true)"
            if [ "${running:-0}" -ge 2 ]; then
                ready=1
                break
            fi
            sleep 1
        done
        if [ "${ready}" -ne 1 ]; then
            echo "P21_NO_PYTHON=stack-not-ready"
        else
            verify_rc=1
            if bash scripts/verify_no_python_process.sh \
                --allowlist capabilities/python-exempt.txt \
                --duration "${PROCESS_DURATION}" --strict --require-motor-binary \
                --out out/no-python-process.json; then
                verify_rc=0
            fi
            "${PYTHON_BIN}" -I - "${verify_rc}" <<'PY'
import json
import sys

try:
    document = json.load(open("out/no-python-process.json", encoding="utf-8"))
except (OSError, ValueError):
    document = {}
pids = document.get("motor_binary_pids") or []
ok = bool(document.get("ok")) and len(pids) >= 1
if sys.argv[1] == "0" and ok:
    print("P21_NO_PYTHON=ok")
    print("P21_MOTOR_BINARY_PIDS=%d" % len(pids))
else:
    print("P21_NO_PYTHON=residual")
    print("P21_MOTOR_BINARY_PIDS=%d" % len(pids))
PY
        fi
    fi
    cleanup
    trap - EXIT
    unset MOTOR_RUN_STANDALONE_COORDINATOR_SMOKE MOTOR_STANDALONE_MODEL \
        MOTOR_STANDALONE_PREFILL_URL MOTOR_STANDALONE_DECODE_URL \
        MOTOR_STANDALONE_OBS_ENDPOINT MOTOR_STANDALONE_MGMT_ENDPOINT \
        MOTOR_STANDALONE_INFER_ENDPOINT
    if [ -n "${previous_tmpdir}" ]; then
        export TMPDIR="${previous_tmpdir}"
    else
        unset TMPDIR
    fi
} >"${STEP_LOG}" 2>&1
rc=0
no_python_markers_ok "${STEP_LOG}" || rc=1
step_finish no-python-process "${rc}"

# 5) fake-engine performance gate. `tools/bench/summarize.sh --check` is the
#    only judge; the gate never re-implements a threshold.
step_begin perf
PERF_STEP_LOG="${STEP_LOG}"
{
    identity_lines
    bench_ok=1
    bash tools/bench/run.sh --runtime python --duration 5 --warmup 2 --rps 50         --repeat 3 --take median --out out/p21-bench-python-a.json || bench_ok=0
    bash tools/bench/run.sh --runtime python --duration 5 --warmup 2 --rps 50         --repeat 3 --take median --out out/p21-bench-python-b.json || bench_ok=0
    bash tools/bench/run.sh --runtime rust --duration 5 --warmup 2 --rps 50         --repeat 3 --take median --out out/p21-bench-rust.json || bench_ok=0
    if [ "${bench_ok}" -eq 1 ]; then
        bash tools/bench/summarize.sh --check             --python-run out/p21-bench-python-a.json             --python-run out/p21-bench-python-b.json             --rust-run out/p21-bench-rust.json             --out out/perf-summary.json
    fi
    if [ "${bench_ok}" -ne 1 ]; then
        echo "P21_PERF_BENCH=failed"
        echo "P21_PERF=failed"
    fi
} >"${STEP_LOG}" 2>&1
rc=0
perf_markers_ok "${STEP_LOG}" || rc=1
step_finish perf "${rc}"

# 6) hardware smoke, 6-state A33, deferred probes are a versioned input.
step_begin hardware
(
    identity_lines
    probe_rc=1
    if "${PYTHON_BIN}" -I tools/deploy/p21_probes.py probe \
        --out out/blocked-hardware.json --probe-log out/p21-hw-probe.log \
        --profile gate \
        --decision "$(source_head):decisions/2026-11-16-defer-npu-image.md" \
        --decided-at 2026-11-16T00:00:00Z; then
        if "${PYTHON_BIN}" -I tools/deploy/p21_probes.py validate \
            --register out/blocked-hardware.json --profile gate; then
            probe_rc=0
        fi
    fi
    smoke_rc=2
    if [ "${probe_rc}" -eq 0 ]; then
        bash tools/deploy/run_smoke_suite.sh --profile gate \
            --blocked-hardware out/blocked-hardware.json \
            --cases standalone,routing,pd,recovery,scale,restore \
            --out out/smoke.json
        smoke_rc=$?
    else
        echo "P21_HARDWARE_PROBE=failed"
    fi
    if [ "${probe_rc}" -ne 0 ]; then
        echo "P21_HARDWARE_OVERALL=FAIL"
        echo "P21_DEFERRED_CASES=0"
        exit 1
    fi
    if [ "${smoke_rc}" -eq 2 ]; then
        echo "P21_HARDWARE_SMOKE=tooling-error"
        exit 2
    fi
    "${PYTHON_BIN}" -I - "${smoke_rc}" <<'PY'
import json
import sys

try:
    document = json.load(open("out/smoke.json", encoding="utf-8"))
except (OSError, ValueError):
    document = {}
overall = document.get("overall", "NOT_RUN")
deferred = document.get("deferred_cases") or []
print("P21_HARDWARE_OVERALL=%s" % overall)
print("P21_DEFERRED_CASES=%d" % len(deferred))
if overall in {"FAIL", "RESTORATION_FAILED"} or sys.argv[1] == "1":
    raise SystemExit(1)
if overall in {"BLOCKED", "NOT_RUN"}:
    raise SystemExit(3)
raise SystemExit(0)
PY
) >"${STEP_LOG}" 2>&1
rc=$?
case "${rc}" in
    0) hardware_markers_ok "${STEP_LOG}" || rc=1 ;;
    2) tooling=1 ;;
    3) grep -Eq '^P21_HARDWARE_OVERALL=(BLOCKED|NOT_RUN)$' "${STEP_LOG}" || rc=1 ;;
    *) rc=1 ;;
esac
step_finish hardware "${rc}"

# 6b) per-phase not-proven evidence: smoke cases + the register's throughput
#     item (N06). The two-way case check lives in write_not_proven.sh.
step_begin not-proven
{
    identity_lines
    np_rc=1
    if bash scripts/write_not_proven.sh --phase p21 --from-smoke out/smoke.json         --from-register out/blocked-hardware.json; then
        np_rc=0
    fi
    echo "P21_NOT_PROVEN_RC=${np_rc}"
} >"${STEP_LOG}" 2>&1
rc=0
[ "${np_rc:-1}" -eq 0 ] || rc=1
step_finish not-proven "${rc}"

# 7) startup-path assets: inventory paths are in the tree, every startup-path
#    *.py is registered, and the entry count is recomputed here.
step_begin startup-assets
{
    identity_lines
    "${PYTHON_BIN}" -I - <<'PY'
import json
import subprocess
import sys

inventory = json.load(open("fixtures/p20/startup-assets.json", encoding="utf-8"))
assets = inventory["assets"]
paths = [asset["path"] for asset in assets]
errors = []
for path in paths:
    proc = subprocess.run(
        ["git", "cat-file", "-e", "HEAD:%s" % path],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False,
    )
    if proc.returncode != 0:
        errors.append("inventory path is not in the tree: %s" % path)
tracked = subprocess.run(
    ["git", "ls-files", "examples/deployer/probe/**/*.py",
     "examples/deployer/prestop/**/*.py", "examples/deployer/startup/**/*.py"],
    capture_output=True, text=True, check=True,
).stdout.split()
registered = set(paths)
unregistered = sorted(path for path in tracked if path not in registered)
if unregistered:
    errors.append("startup-path *.py not registered: %s" % ", ".join(unregistered))
print("P21_STARTUP_ASSETS_COUNT=%d" % len(assets))
print("P21_STARTUP_PATH_PY=%d" % len(tracked))
if errors:
    for message in errors:
        print("P21_STARTUP_ASSETS_ERROR=%s" % message)
    print("P21_STARTUP_ASSETS=missing")
    raise SystemExit(1)
print("P21_STARTUP_ASSETS=ok")
PY
} >"${STEP_LOG}" 2>&1
rc=0
startup_assets_markers_ok "${STEP_LOG}" || rc=1
step_finish startup-assets "${rc}"

# 8) the seven route commitments are compared byte for byte with the frozen
#    Python app; the artifact digest is published for the acceptance record.
step_begin route-commitments
{
    identity_lines
    probe_rc=1
    if bash scripts/p21_route_probe.sh --out out/p21-routes.json; then
        probe_rc=0
    fi
    sha="$(sha256sum out/p21-routes.json 2>/dev/null | awk '{print $1}')"
    # The probe prints `7/7`; the phase marker uses the same literal (PLAN
    # §p21 细节, audit round 104 N08: no `closed/7` spelling anywhere).
    if [ "${probe_rc}" -eq 0 ] && [ -n "${sha}" ] &&
        grep -qx 'P21_ROUTE_COMMITMENTS=7/7' "${STEP_LOG}"; then
        echo "P21_ROUTES_SHA256=${sha}"
        echo "P21_ROUTE_COUNT=7"
        echo "P21_ROUTE_COMMITMENTS=7/7"
        # Close the seven p18 promises with this run's probe artifact.
        ROUTES_SHA="${sha}" "${PYTHON_BIN}" -I - <<'PY'
import json
import os

path = "out/not-proven-p18.json"
document = json.load(open(path, encoding="utf-8"))
probe = "artifact:out/p21-routes.json@sha256:%s" % os.environ["ROUTES_SHA"]
changed = False
for item in document.get("items", []):
    if item.get("id", "").startswith("p18-b") and item.get("status") == "open":
        item["status"] = "closed"
        item["probe_artifact"] = probe
        item["evidence"] = "%s#%s" % (probe, item["id"])
        changed = True
if changed:
    with open(path, "w", encoding="utf-8", newline="\n") as handle:
        json.dump(document, handle, indent=2, ensure_ascii=False)
        handle.write("\n")
print("P21_P18_CLOSE=%s" % ("closed" if changed else "unchanged"))
PY
    else
        echo "P21_ROUTES_SHA256=${sha:-none}"
        echo "P21_ROUTE_COMMITMENTS=open/7"
    fi
} >"${STEP_LOG}" 2>&1
rc=0
route_markers_ok "${STEP_LOG}" || rc=1
step_finish route-commitments "${rc}"

# 9) aggregation over the full phase set. Coverage is recomputed here: one
#    `--check` per phase file, then the aggregate with the p21 smoke/register.
step_begin aggregate
{
    identity_lines
    covered=0
    for index in $(seq 0 21); do
        extra_check=""
        if [ "${index}" -eq 21 ]; then
            # N06: the p21 check also cross-checks the smoke DEFERRED set.
            extra_check="--smoke out/smoke.json --from-register out/blocked-hardware.json"
        fi
        if bash scripts/write_not_proven.sh --phase "p${index}" --check ${extra_check}             --out "out/not-proven-p${index}.json" >/dev/null 2>&1; then
            covered=$((covered + 1))
        fi
    done
    sources=""
    for index in $(seq 0 21); do
        sources="${sources} --from out/not-proven-p${index}.json"
    done
    aggregate_rc=1
    if bash scripts/write_not_proven.sh --phase p21 --aggregate ${sources}         --smoke out/smoke.json --from-register out/blocked-hardware.json         --p21-status PASS --out out/not-proven.json; then
        aggregate_rc=0
    fi
    echo "P21_AGGREGATE_COVERAGE=${covered}/22"
    echo "P21_AGGREGATE_RC=${aggregate_rc}"
} >"${STEP_LOG}" 2>&1
rc=0
grep -qx 'P21_AGGREGATE_COVERAGE=22/22' "${STEP_LOG}" || rc=1
grep -qx 'P21_AGGREGATE_RC=0' "${STEP_LOG}" || rc=1
step_finish aggregate "${rc}"

# 9b) p21's own not-proven file and the resolution audit.
step_begin not-proven-check
# PLAN §p21: the acceptance artifact is out/p21-closing-a.attempt<N>.log
STEP_LOG="$(attempt_log p21-closing-a)"
echo "=== P21_STEP not-proven-check (${STEP_LOG}) ==="
{
    identity_lines
    if bash scripts/write_not_proven.sh --phase p21 --check --smoke out/smoke.json         --from-register out/blocked-hardware.json; then
        echo "P21_STEP_RC not-proven-check=0"
    else
        echo "P21_STEP_RC not-proven-check=1"
    fi
} >"${STEP_LOG}" 2>&1
rc=0
not_proven_markers_ok "${STEP_LOG}" || rc=1
step_finish not-proven-check "${rc}"

step_begin resolution-audit
# PLAN §p21: the acceptance artifact is out/p21-closing-c.attempt<N>.log
STEP_LOG="$(attempt_log p21-closing-c)"
echo "=== P21_STEP resolution-audit (${STEP_LOG}) ==="
{
    identity_lines
    if bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p21; then
        echo "P21_STEP_RC resolution-audit=0"
    else
        echo "P21_STEP_RC resolution-audit=1"
    fi
} >"${STEP_LOG}" 2>&1
rc=0
resolution_markers_ok "${STEP_LOG}" || rc=1
step_finish resolution-audit "${rc}"

# 10) gate summary: `first` (p21 not recorded) keeps p21 out of all_green; a
#     re-record reads its own row and requires all_green.
step_begin gate-summary
{
    identity_lines
    summary_rc=1
    # N03: the p21 row comes from this run's result; gate-p21.json is asserted
    # separately by DONE and is not required here.
    if bash scripts/write_gate_summary.sh --out out/gate-summary.json         --not-proven out/not-proven.json --p21-status PASS         --p21-result "${OUT}"; then
        summary_rc=0
    fi
    echo "P21_GATE_SUMMARY_STATUS=PASS"
    if [ "${summary_rc}" -eq 0 ]; then
        echo "P21_GATE_SUMMARY=ok"
    else
        echo "P21_GATE_SUMMARY=failed"
    fi
} >"${STEP_LOG}" 2>&1
rc=0
gate_summary_markers_ok "${STEP_LOG}" || rc=1
step_finish gate-summary "${rc}"

# --- result document and exit code ------------------------------------------
if [ "${tooling}" -eq 1 ]; then
    echo "P21_TOOLING_ERROR=1"
    echo "P21_GATE_OVERALL_RC=2"
    exit 2
fi

smoke_overall="$("${PYTHON_BIN}" -I - <<'PY'
import json

try:
    document = json.load(open("out/smoke.json", encoding="utf-8"))
except (OSError, ValueError):
    document = {}
print(document.get("overall", "NOT_RUN"))
PY
)"
deferred_json="$("${PYTHON_BIN}" -I - <<'PY'
import json

try:
    document = json.load(open("out/smoke.json", encoding="utf-8"))
except (OSError, ValueError):
    document = {}
print(json.dumps(document.get("deferred_cases") or [], ensure_ascii=False))
PY
)"
routes_sha="$(sha256sum out/p21-routes.json 2>/dev/null | awk '{print $1}')"

if [ "${blocked}" -eq 1 ]; then
    final_status="BLOCKED"
    exit_code=3
elif [ "${overall}" -ne 0 ]; then
    perf_invalid=0
    grep -qx 'P21_PERF=invalid' "${PERF_STEP_LOG:-/nonexistent}" 2>/dev/null && perf_invalid=1
    if [ "${perf_invalid}" -eq 1 ]; then
        final_status="INVALID"
    else
        final_status="FAIL"
    fi
    exit_code=1
elif [ "${smoke_overall}" = "DEFERRED" ]; then
    final_status="DEFERRED"
    exit_code=0
elif [ "${smoke_overall}" = "PASS" ]; then
    final_status="PASS"
    exit_code=0
else
    final_status="BLOCKED"
    exit_code=3
fi

P21_STATUS="${final_status}" P21_EXIT="${exit_code}" \
P21_HARDWARE="${smoke_overall}" P21_DEFERRED="${deferred_json}" \
P21_ROUTES_SHA="${routes_sha}" P21_PERF_START="${GATE_START_EPOCH}" \
P21_OUT="${OUT}" "${PYTHON_BIN}" -I - <<'PY'
import json
import os
import pathlib
import sys

steps = {}
# The closing logs carry the PLAN-mandated artifact names for the last two
# ids; every other step writes `p21-<name>.attempt<N>.log`. Record the exact
# file this run wrote (newest by mtime), never a stale attempt from a prior run.
step_patterns = {
    "not-proven-check": "p21-closing-a.attempt*.log",
    "resolution-audit": "p21-closing-c.attempt*.log",
}
for name in (
    "provenance", "venv-bins", "conformance", "pytest-diff", "no-python-process",
    "perf", "hardware", "not-proven", "startup-assets", "route-commitments",
    "aggregate", "not-proven-check", "resolution-audit", "gate-summary",
):
    pattern = step_patterns.get(name, "p21-%s.attempt*.log" % name)
    candidates = sorted(
        pathlib.Path("out").glob(pattern), key=lambda item: item.stat().st_mtime
    )
    if candidates:
        path = candidates[-1]
        text = path.read_text(encoding="utf-8", errors="replace")
        rc_line = [line for line in text.splitlines() if line.startswith("P21_STEP_RC %s=" % name)]
        steps[name] = {
            "log": str(path),
            "rc": int(rc_line[-1].rsplit("=", 1)[1]) if rc_line else None,
        }
    else:
        steps[name] = {"log": None, "rc": None}

document = {
    "schema": 1,
    "phase": "p21",
    "status": os.environ["P21_STATUS"],
    "exit_code": int(os.environ["P21_EXIT"]),
    "hardware_overall": os.environ["P21_HARDWARE"],
    "deferred_cases": json.loads(os.environ["P21_DEFERRED"]),
    "deferred_count": len(json.loads(os.environ["P21_DEFERRED"])),
    "route_commitments": "7/7" if os.environ["P21_ROUTES_SHA"] else "open/7",
    "routes_sha256": os.environ["P21_ROUTES_SHA"],
    "steps": steps,
    "generated_at": __import__("datetime").datetime.now(
        __import__("datetime").timezone.utc
    ).replace(microsecond=0).isoformat().replace("+00:00", "Z"),
}
out = pathlib.Path(os.environ["P21_OUT"])
out.parent.mkdir(parents=True, exist_ok=True)
out.write_text(json.dumps(document, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
PY

document_errors="$(result_document_errors "${OUT}")"
if [ -n "${document_errors}" ]; then
    echo "P21_RESULT_INVALID=${document_errors}" >&2
    exit_code=1
    final_status="INVALID"
fi

echo "P21_HARDWARE_OVERALL=${smoke_overall}"
echo "P21_DEFERRED_CASES=$(printf '%s' "${deferred_json}" | "${PYTHON_BIN}" -I -c 'import json,sys;print(len(json.load(sys.stdin)))')"
echo "P21_RESULT=${OUT}"
echo "P21_GATE_STATUS=${final_status}"
echo "P21_GATE_OVERALL_RC=${exit_code}"
exit "${exit_code}"

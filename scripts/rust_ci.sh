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
# Workspace quality gate: package set / check / fmt / clippy / test / header / DAG / wheel.
#
#   bash scripts/rust_ci.sh [--require-wheel]
#
# `--require-wheel` makes a missing dist/motor-*.whl a failure (CI packaging job).
# Without it, the wheel step is reported as not-run for local `cargo` loops.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

# PLAN §Acceptance·质量门 第 1 条 (57th/67th/70th revision): the accepted audit
# phase count is an independent constant, NOT `acceptance_selftest.sh --dump-base`'s
# len(). `EXPECTED_BASE_PHASES` is the historical six plus the extras
# p15/p17/p18/p19/p20/p21/p22; `EXPECTED_AUDITED_PHASES` is the p9-p21 audit surface
# written in the same commit as PLAN, check_progress_schema.sh and
# acceptance_selftest.sh.
# NOTE: p16 is in the audit surface but is grandfathered for BASE (it has no
# BASE entry); p21 joins the surface from the 100th revision and p22 registers
# its 9-id BASE now (AUDIT_EXEMPT=p22; PLAN §p22 细节).
EXPECTED_BASE_PHASES="p9 p10 p11 p12 p13 p14 p15 p17 p18 p19 p20 p21 p22"
EXPECTED_AUDITED_PHASES="p9 p10 p11 p12 p13 p14 p15 p16 p17 p18 p19 p20 p21"
EXPECTED_AUDIT_PHASES_COUNT=13
# 70th revision (PLAN §Goal): per-id tokens are recomputed only for these
# phases. Must equal PLAN's literal and check_progress_schema.sh's constant.
TOKEN_PHASES="p12 p13 p14 p15 p17 p18 p19 p20"

assert_audit_summary() {
    # $1 = audit log; $2 = optional expected phase list (selftest hook).
    local log="$1"
    local expected_set="${2:-${EXPECTED_AUDITED_PHASES}}"
    local expected_count=0
    local summary phases errors
    local item
    for item in ${expected_set}; do
        expected_count=$((expected_count + 1))
    done
    if [[ -z "${2:-}" && "${expected_count}" != "${EXPECTED_AUDIT_PHASES_COUNT}" ]]; then
        echo "[FAIL] EXPECTED_AUDITED_PHASES count ${expected_count} != EXPECTED_AUDIT_PHASES_COUNT ${EXPECTED_AUDIT_PHASES_COUNT} (R67)" >&2
        return 1
    fi
    summary="$(grep -E '^AUDIT_SUMMARY phases=[0-9]+ errors=[0-9]+ skipped=[0-9]+$' "${log}" | tail -n 1 || true)"
    if [[ -z "${summary}" ]]; then
        echo "[FAIL] acceptance audit did not print a line-start AUDIT_SUMMARY phases=<n> errors=<e> skipped=<m>" >&2
        return 1
    fi
    phases="$(printf '%s\n' "${summary}" | sed -E 's/^AUDIT_SUMMARY phases=([0-9]+) errors=([0-9]+) skipped=([0-9]+)$/\1/')"
    errors="$(printf '%s\n' "${summary}" | sed -E 's/^AUDIT_SUMMARY phases=([0-9]+) errors=([0-9]+) skipped=([0-9]+)$/\2/')"
    if [[ "${phases}" != "${expected_count}" || "${errors}" != "0" ]]; then
        echo "[FAIL] AUDIT_SUMMARY asserts phases=${phases} errors=${errors}, expected phases=${expected_count} errors=0" >&2
        return 1
    fi
    echo "[OK] AUDIT_SUMMARY phases=${phases} errors=0"
    return 0
}

REQUIRE_WHEEL="false"
SELFCHECK_AUDIT=""
SELFCHECK_EXPECTED=""
SELFCHECK_TOKEN_PHASES=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --require-wheel) REQUIRE_WHEEL="true"; shift ;;
        --selfcheck-audit)
            SELFCHECK_AUDIT="${2:?--selfcheck-audit needs a log path}"
            shift 2
            ;;
        --selfcheck-expected-base)
            SELFCHECK_EXPECTED="${2:?--selfcheck-expected-base needs a phase list}"
            shift 2
            ;;
        --selfcheck-token-phases)
            SELFCHECK_TOKEN_PHASES="${2:?--selfcheck-token-phases needs a phase list}"
            shift 2
            ;;
        --help | -h)
            sed -n '11,19p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

# Counterexample hook (PLAN §p0 57th fix-up (i)(vii)): assert one audit log
# without running the full gate. Also proves the expectation is not derived
# from the audited set (pass a shorter --selfcheck-expected-base).
if [[ -n "${SELFCHECK_AUDIT}" ]]; then
    assert_audit_summary "${SELFCHECK_AUDIT}" "${SELFCHECK_EXPECTED}"
    exit $?
fi

# 70th revision (PLAN §Goal / §p15 细节): the token-recompute surface must be
# identical in PLAN, check_progress_schema.sh and this script, and must include
# p15 and p19. The optional argument is a counterexample hook.
assert_token_phases() {
    local mine="${1:-${TOKEN_PHASES}}"
    local plan_set schema_set
    PYTHON_BIN="${PYTHON_BIN:-python3}"
    if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
        PYTHON_BIN="python"
    fi
    "${PYTHON_BIN}" -I - "${mine}" <<'PY'
import re
import sys

mine = set(sys.argv[1].split())
plan_text = open("PLAN.md", encoding="utf-8").read()
schema_text = open("scripts/check_progress_schema.sh", encoding="utf-8").read()
plan = re.search(r"PLAN 常量，当前 `\{([^}]*)\}`", plan_text)
schema = re.search(r"(?m)^TOKEN_PHASES = \{([^}]*)\}", schema_text)


def parse(match):
    if not match:
        return set()
    return {item.strip().strip('"') for item in match.group(1).split(",") if item.strip()}


plan_set = parse(plan)
schema_set = parse(schema)
errors = []
if not mine:
    errors.append("TOKEN_PHASES is empty")
if mine != plan_set:
    errors.append("TOKEN_PHASES %r != PLAN %r" % (sorted(mine), sorted(plan_set)))
if mine != schema_set:
    errors.append("TOKEN_PHASES %r != check_progress_schema %r" % (sorted(mine), sorted(schema_set)))
if not {"p15", "p17", "p19"} <= mine:
    errors.append("TOKEN_PHASES must contain p15, p17 and p19")
if errors:
    print("[FAIL] TOKEN_PHASES: " + "; ".join(errors), file=sys.stderr)
    sys.exit(1)
print("[OK] TOKEN_PHASES == %s" % " ".join(sorted(mine)))
PY
}

if [[ -n "${SELFCHECK_TOKEN_PHASES:-}" ]]; then
    assert_token_phases "${SELFCHECK_TOKEN_PHASES}"
    exit $?
fi

step() {
    printf '\n=== %s ===\n' "$1"
}

required_prefix="${MOTOR_REQUIRED_RUSTC_PREFIX:-rustc 1.95.}"
step "toolchain pin (${required_prefix}*)"
rustc_version="$(rustc --version)"
case "${rustc_version}" in
    "${required_prefix}"*) echo "[OK] ${rustc_version}" ;;
    *)
        echo "[FAIL] toolchain drift: expected '${required_prefix}*', got '${rustc_version}'" >&2
        exit 1
        ;;
esac

step "workspace shape (A1/A2/A26)"
# Shared gate: the member set must equal the crates registered in the allowlist.
# It deliberately does NOT hardcode a package count -- "exactly three crates" is a
# p0-only assertion (PLAN G1) and lives in the p0 CI step, not in this script.
git ls-files --error-unmatch Cargo.lock >/dev/null
# tomllib needs Python >= 3.11; probe instead of trusting the first name on PATH.
PYTHON_BIN=""
for candidate in "${PYTHON_BIN:-}" python3 python; do
    [[ -n "${candidate}" ]] || continue
    command -v "${candidate}" >/dev/null 2>&1 || continue
    if "${candidate}" -c 'import tomllib' >/dev/null 2>&1; then
        PYTHON_BIN="${candidate}"
        break
    fi
done
if [[ -z "${PYTHON_BIN}" ]]; then
    echo "[FAIL] no Python >= 3.11 (tomllib) found for the workspace shape check" >&2
    exit 1
fi

# p5: `shm_cross_read` drives the shipped Python binding (`workload_shm/native.py`, which
# imports pydantic) against the real cdylib. Use the operator-provided gate venv when it
# is mounted (same preset as scripts/p0_pytest_gate.sh); never skip the test if it is absent.
if [[ -z "${MOTOR_SHM_CROSS_PYTHON:-}" && -x /srv/workspace/mindie-motor-gate/venv311/bin/python3 ]]; then
    export MOTOR_SHM_CROSS_PYTHON=/srv/workspace/mindie-motor-gate/venv311/bin/python3
fi
"${PYTHON_BIN}" -I - <<'PY'
import json
import pathlib
import subprocess
import sys
import tomllib

ROOT = pathlib.Path.cwd()
FROZEN_MANIFESTS = {
    "kv-conductor": ROOT / "motor" / "kv_conductor" / "Cargo.toml",
    "mindie-workload-shm": ROOT / "motor" / "coordinator" / "workload_shm_rs" / "Cargo.toml",
}

allowlist = ROOT / "capabilities" / "deps-allowlist.toml"
with allowlist.open("rb") as handle:
    registered = set(tomllib.load(handle).get("packages", {}))

raw = subprocess.check_output(
    ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"]
)
members = {pkg["name"] for pkg in json.loads(raw)["packages"]}

errors = []
for name in sorted(members - registered):
    errors.append(f"workspace member {name!r} is not registered in capabilities/deps-allowlist.toml")
for name in sorted(registered):
    manifest = FROZEN_MANIFESTS.get(name, ROOT / "crates" / name / "Cargo.toml")
    if manifest.is_file() and name not in members:
        errors.append(
            f"registered crate {name!r} has {manifest.relative_to(ROOT).as_posix()} but is not a workspace member"
        )

if errors:
    for message in errors:
        print(f"[FAIL] {message}", file=sys.stderr)
    raise SystemExit(1)
print("[OK] workspace members == registered crates: " + ", ".join(sorted(members)))
PY

step "Cargo.lock unchanged against HEAD (A26)"
# A26: only the `HEAD` form is evidence; worktree<->index (`git diff -- Cargo.lock`)
# is not. Hand-editing a version to make a gate green trips this step.
git diff --exit-code HEAD -- Cargo.lock

# p0 Success Criteria names this command verbatim; clippy covers it in practice but
# the gate must emit the exact evidence line for B1 on Linux CI.
step "cargo check --workspace --locked"
cargo check --workspace --locked

step "cargo fmt --check"
cargo fmt --all -- --check

step "cargo clippy -D warnings"
cargo clippy --workspace --all-targets --locked -- -D warnings

# p5: the cross-read test attaches the shipped Python binding to the real cdylib. `cargo test`
# builds the rlib only, so build the cdylib explicitly before the workspace test run.
step "cargo build -p mindie-workload-shm (cdylib for p5 cross-read)"
cargo build -p mindie-workload-shm --locked

step "cargo test --workspace --locked"
cargo test --workspace --locked

# A39 / §质量门 (35th revision): every feature whose owner phase is done must be
# exercised with the feature enabled (test + clippy), and a declaration alone is
# not evidence -- check_feature_gating.sh asserts the crate root cfg-gates a mod.
step "feature coverage for done owner phases (A39)"
"${PYTHON_BIN}" -I - <<'PY'
import json
import pathlib
import subprocess
import sys
import tomllib

ROOT = pathlib.Path.cwd()
with (ROOT / "capabilities" / "deps-allowlist.toml").open("rb") as handle:
    gates = tomllib.load(handle).get("feature_gate", [])

done = set()
for number in range(23):
    path = ROOT / "out" / ("gate-p%d.json" % number)
    if path.is_file():
        try:
            with path.open("r", encoding="utf-8") as handle:
                if json.load(handle).get("gate_exit") == 0:
                    done.add("p%d" % number)
        except (OSError, ValueError):
            continue

failures = []
for gate in gates:
    crate = gate.get("crate")
    feature = gate.get("feature")
    owner = gate.get("owner_phase")
    if not crate or not feature or owner not in done:
        continue
    # A5 negative-test switches (`gates_code = false`, e.g. motor-router
    # obfuscation-reject) are *required* to fail their named test; only compile
    # them here (clippy --all-targets) and leave the non-zero assertion to the
    # phase gate. `check_feature_gating.sh` skips them for the same reason.
    gates_code = gate.get("gates_code", True)
    commands = [
        ["cargo", "test", "-p", crate, "--features", feature, "--locked"],
        ["cargo", "clippy", "-p", crate, "--features", feature, "--all-targets", "--locked", "--", "-D", "warnings"],
    ]
    if gates_code is False:
        print("[SKIP] negative-test feature %s/%s: positive test run is not applicable" % (crate, feature))
        commands = commands[1:]
    for command in commands:
        label = " ".join(command)
        print("--- %s" % label)
        proc = subprocess.run(command, cwd=str(ROOT), check=False)
        if proc.returncode != 0:
            failures.append("%s rc=%d" % (label, proc.returncode))

if failures:
    for message in failures:
        print("[FAIL] %s" % message, file=sys.stderr)
    raise SystemExit(1)
print("[OK] feature coverage: %s" % ", ".join(sorted(done)))
PY
bash scripts/check_feature_gating.sh
bash scripts/check_feature_gating.sh --selftest

# A12.11 (21st revision, R21-11iii): a named `--test` that runs zero tests is not
# evidence. Enumerate every integration-test target and require `--list` >= 1.
step "test targets are non-empty (A12.11)"
"${PYTHON_BIN}" -I scripts/check_test_targets.py --root "${ROOT}"
"${PYTHON_BIN}" -I scripts/check_test_targets.py --selftest

# A15 (21st revision, R21-11vi): `anyhow` is bin-only; library sources use thiserror.
step "no anyhow in library targets (A15)"
"${PYTHON_BIN}" -I scripts/check_lib_anyhow.py --root "${ROOT}"
"${PYTHON_BIN}" -I scripts/check_lib_anyhow.py --selftest

step "license headers"
bash scripts/check_rust_header.sh

step "dependency DAG allowlist"
# p22 cutover: once the Python runtime tree is empty the `python-imports` stage
# needs the explicit empty-tree allowance together with the p22 context (the
# only executable form, PLAN §p22 细节). Before the cutover the plain form runs.
if [[ -z "$(git ls-files 'motor/*.py' 'motor/**/*.py')" ]]; then
    bash scripts/check_deps_dag.sh --stage all --current-phase p22 --allow-empty-python
else
    bash scripts/check_deps_dag.sh
fi
bash scripts/check_deps_dag.sh --selftest

step "acceptance harness counterexamples (A12/G9)"
bash scripts/acceptance_selftest.sh

step "progress schema (A34/A40)"
assert_token_phases
bash scripts/check_progress_schema.sh

step "acceptance audit (A9/A40)"
# 55th revision (§质量门, R55-5): the audit must be part of the execution
# surface AND its summary must be asserted -- a phase's `pN-rust-ci` evidence is
# invalid unless the artifact carries `AUDIT_SUMMARY phases=<n> errors=0`
# with <n> equal to the audit set count (100th revision: p9-p21 = 13).
audit_log="$(mktemp)"
trap 'rm -f "${audit_log}"' EXIT
if ! bash scripts/acceptance_selftest.sh --audit >"${audit_log}" 2>&1; then
    cat "${audit_log}"
    echo "[FAIL] acceptance audit exited non-zero" >&2
    exit 1
fi
cat "${audit_log}"
# 57th revision: independent equality. The expectation is the PLAN constant
# above; `--dump-base` is only a drift detector between PLAN and the harness.
dump_keys="$(
    bash scripts/acceptance_selftest.sh --dump-base \
        | "${PYTHON_BIN}" -I -c 'import json,sys; print(" ".join(sorted(json.load(sys.stdin))))'
)"
expected_sorted="$(printf '%s\n' ${EXPECTED_BASE_PHASES} | sort | tr '\n' ' ' | sed 's/ $//')"
if [[ "${dump_keys}" != "${expected_sorted}" ]]; then
    echo "[FAIL] acceptance_selftest BASE drift: --dump-base=${dump_keys} expected=${expected_sorted}" >&2
    exit 1
fi
assert_audit_summary "${audit_log}"

step "plan/roadmap sync (A40)"
bash scripts/check_plan_roadmap_sync.sh --check-allowlist-edges

step "wheel gate"
if [[ -d dist ]] && compgen -G "dist/motor-*.whl" >/dev/null; then
    bash scripts/wheel_gate.sh --expect capabilities/wheel-expect-p22.json
elif [[ "${REQUIRE_WHEEL}" == "true" ]]; then
    echo "[FAIL] --require-wheel set but no dist/motor-*.whl exists" >&2
    exit 1
else
    echo "[NOT-RUN] no dist/motor-*.whl; run 'bash build.sh' first or pass --require-wheel in CI."
fi

echo
echo "[OK] rust_ci.sh completed"

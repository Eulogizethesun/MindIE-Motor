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
# p0 acceptance driver: every Success Criteria line from the roadmap, one step each.
# The script collects failures instead of stopping at the first one, so a single run
# reports the full gap list.
#
#   bash scripts/acceptance.sh [--skip-build] [--python-baseline]

set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

PYTHON_BIN="${PYTHON_BIN:-python3}"
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

SKIP_BUILD="false"
RUN_PYTEST_BASELINE="true"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --skip-build) SKIP_BUILD="true"; shift ;;
        --python-baseline) RUN_PYTEST_BASELINE="true"; shift ;;
        --help | -h)
            sed -n '14,19p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

declare -a RESULTS=()
FAILED=0

run_step() {
    local name="$1"
    shift
    printf '\n=== %s ===\n' "${name}"
    if "$@"; then
        RESULTS+=("PASS  ${name}")
    else
        RESULTS+=("FAIL  ${name}")
        FAILED=$((FAILED + 1))
    fi
}

# 1. workspace check
run_step "cargo check --workspace --locked" cargo check --workspace --locked

# 2. Cargo.lock is tracked
run_step "Cargo.lock tracked" git ls-files --error-unmatch Cargo.lock

# 3. exactly three packages at p0
run_step "cargo metadata package set" "${PYTHON_BIN}" -I -c '
import json, subprocess, sys
meta = json.loads(subprocess.check_output(["cargo","metadata","--format-version","1","--no-deps","--locked"]))
names = sorted(p["name"] for p in meta["packages"])
expected = ["kv-conductor", "mindie-workload-shm", "motor-conformance"]
if names != expected:
    print(f"[FAIL] packages {names} != {expected}", file=sys.stderr)
    sys.exit(1)
print("[OK] packages:", names)
'

# 4. quality gate
run_step "scripts/rust_ci.sh" bash scripts/rust_ci.sh

# 5. reverse self-check (7 counterexamples)
run_step "scripts/acceptance_selftest.sh" bash scripts/acceptance_selftest.sh

# 6. wheel
if [[ "${SKIP_BUILD}" == "true" ]]; then
    echo
    echo "=== wheel (skipped: --skip-build) ==="
else
    run_step "build.sh + wheel_gate" bash -c 'bash build.sh && bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json'
fi

# 7. fixtures are intact and check is read-only
run_step "record.py --check" "${PYTHON_BIN}" -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json
run_step "fixtures worktree clean" bash -c 'test -z "$(git status --porcelain -- fixtures/)"'
run_step "git diff --exit-code HEAD -- fixtures/" git diff --exit-code HEAD -- fixtures/

# 8. python-reference tag binding (canonical = commit, never the tag object)
run_step "python-reference^{commit} == MANIFEST.git_commit" "${PYTHON_BIN}" -I -c '
import json, subprocess, sys
try:
    kind = subprocess.check_output(["git","cat-file","-t","python-reference"], text=True).strip()
    tag_commit = subprocess.check_output(["git","rev-parse","python-reference^{commit}"], text=True).strip()
except subprocess.CalledProcessError:
    print("[FAIL] python-reference tag does not exist", file=sys.stderr)
    sys.exit(1)
if kind != "tag":
    print(f"[FAIL] python-reference must be an annotated tag, got {kind}", file=sys.stderr)
    sys.exit(1)
manifest = json.load(open("fixtures/MANIFEST.json", encoding="utf-8"))
manifest_commit = manifest["git_commit"]
if tag_commit != manifest_commit:
    print(f"[FAIL] tag commit {tag_commit} != MANIFEST.git_commit {manifest_commit}", file=sys.stderr)
    sys.exit(1)
if not manifest.get("shards"):
    print("[FAIL] MANIFEST.shards is empty", file=sys.stderr)
    sys.exit(1)
print(f"[OK] python-reference^{{commit}} = {tag_commit} ({len(manifest[\"shards\"])} shard(s))")
'

# 9. Python pytest baseline (frozen record for p21/p22)
if [[ "${RUN_PYTEST_BASELINE}" == "true" ]]; then
    run_step "pytest baseline" bash -c \
        'mkdir -p parity/baseline && bash tests/run_tests.sh tests/config tests/common > parity/baseline/pytest-baseline.txt'
else
    echo
    echo "=== pytest baseline (skipped) ==="
fi

# 10. harness smoke
run_step "parity.sh --smoke" bash scripts/parity.sh --smoke
run_step "tools/bench/run.sh --smoke" bash tools/bench/run.sh --smoke

printf '\n===== p0 acceptance summary =====\n'
for line in "${RESULTS[@]}"; do
    printf '%s\n' "${line}"
done
if [[ "${FAILED}" -ne 0 ]]; then
    printf '\n[FAIL] %d step(s) failed\n' "${FAILED}" >&2
    exit 1
fi
printf '\n[OK] all p0 acceptance steps passed\n'

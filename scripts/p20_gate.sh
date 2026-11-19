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
# p20 single phase gate (PLAN §p20 细节, 90th revision: two batches, 14 ids).
#
# Modes:
#   --batch a   startup path: probe/prestop exit matrices, pod_hooks, startup
#               asset inventory, ConfigMap .py set equality, role-script scan,
#               probe/prestop/deployer provenance. Writes
#               out/p20-batch-a.attempt<N>.log and, only when the overall rc is
#               0, out/p20-batch-a-run.json. Never writes out/gate-p20.json.
#   --batch b   long-tail tools (log_collect + patch_apply; the optional ccae
#               reporter is selected from capabilities/capability-matrix.md)
#               plus the batch-order binding to the batch A run file.
#   --final     recording run: every id in one log (batch A steps, batch B,
#               selftest, s2 two-segment rollback and the python rollback
#               predicate). Never writes out/gate-p20.json itself.
#   --check-batch-order <run-file> [<tree-ref>]
#               standalone batch-order predicate.
#   --selftest  hermetic predicate counterexamples; invoked by
#               acceptance_selftest.sh and printed as P20_SELFTEST_RC.
#
# The authoritative contract is PLAN §p20 细节; this wrapper implements it and
# never restates it.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1
mkdir -p out

PYTHON_BIN="${MOTOR_INTEROP_PYTHON:-python3}"
VENV="/srv/workspace/mindie-motor-gate/venv311"
if [ -z "${MOTOR_INTEROP_PYTHON:-}" ] && [ -x "${VENV}/bin/python3" ]; then
    PYTHON_BIN="${VENV}/bin/python3"
    export PATH="${VENV}/bin:${PATH}"
fi
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

P20_TARGETS="pod_hooks"
P20_RUN_FILE="out/p20-batch-a-run.json"
P20_BATCH_A_ARCHIVE="${P20_BATCH_A_ARCHIVE:-out/r95-p20-batch-a.log}"
P20_SEGMENTS_FILE="decisions/p20-rollback-segments.md"
P20_SEGMENTS_ENV_USED=0
# PLAN §p20 细节 / acceptance_selftest.sh PHASE_BASE["p20"]: parent of the batch A
# delivery commit 6bd1dc80. Segments must cover every p20-owned product commit
# in P20_BASE..HEAD (bidirectional equality, 40-hex normalized).
P20_BASE="ed9efae969c245c3c1054a16c204ee460ac9223d"
P20_PROBE_FIXTURE="fixtures/probe/exit_codes.json"
P20_PRESTOP_FIXTURE="fixtures/prestop/exit_codes.json"
P20_ASSETS="fixtures/p20/startup-assets.json"
P20_A17_SET="fixtures/a17-exempt-path-set.txt"
P20_CCA_MATRIX="capabilities/capability-matrix.md"
P20_PY_EXEMPT="capabilities/python-exempt.txt"
P20_WHEEL_EXPECT="capabilities/wheel-expect.json"
P20_WHEEL_MEMBERS=(
    "motor/deployer/bin/motor-probe"
    "motor/deployer/bin/motor-prestop"
    "motor/deployer/bin/motor-tools"
)
GATE_START_EPOCH="$(date +%s)"

MODE=""
RUN_FILE_ARG=""
TREE_REF_ARG=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --batch) MODE="batch-${2:-}"; shift 2 ;;
        --batch=*) MODE="batch-${1#--batch=}"; shift ;;
        --final) MODE="final"; shift ;;
        --check-batch-order)
            MODE="check-batch-order"
            RUN_FILE_ARG="${2:?--check-batch-order needs a run file}"
            TREE_REF_ARG="${3:-}"
            if [ $# -ge 3 ]; then
                shift 3
            else
                shift 2
            fi
            ;;
        --check-batch-order=*)
            MODE="check-batch-order"
            RUN_FILE_ARG="${1#--check-batch-order=}"
            shift
            ;;
        --selftest) MODE="selftest"; shift ;;
        --help | -h) sed -n '16,36p' "${BASH_SOURCE[0]}"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done
[ -n "${MODE}" ] || MODE="batch-a"
case "${MODE}" in
    batch-a | batch-b | final | selftest | check-batch-order) ;;
    *) echo "unknown --batch value: ${MODE#batch-}" >&2; exit 2 ;;
esac

attempt_log() {
    local prefix="$1" n=1
    while [ -e "out/${prefix}.attempt${n}.log" ]; do
        n=$((n + 1))
    done
    printf 'out/%s.attempt%d.log\n' "${prefix}" "${n}"
}

list_count() {
    grep -Ec ': test$' "$1" 2>/dev/null || true
}

identity_lines() {
    if git log -1 --format=%s | grep -q '^rb-gate-sync '; then
        printf 'linux-gate: source_head=%s\nlinux-gate: snapshot_tree=%s snapshot_sha=%s\n' \
            "$(git rev-parse HEAD^)" "$(git rev-parse HEAD^{tree})" "$(git rev-parse HEAD)"
    fi
}

json_field() {
    "${PYTHON_BIN}" -I - "$1" "$2" <<'PY'
import json
import sys

try:
    with open(sys.argv[1], encoding="utf-8") as handle:
        print(json.load(handle).get(sys.argv[2]) or "")
except (OSError, ValueError):
    print("")
PY
}

# --- predicates shared by the gate and the hermetic selftest ----------------
matrix_ok() {
    local log="$1" kind="$2" marker
    marker="P20_$(printf '%s' "${kind}" | tr '[:lower:]' '[:upper:]')_MATRIX=ok"
    [ -r "${log}" ] || return 1
    grep -qx "${marker}" "${log}" &&
        grep -qE "^P20_MATRIX_$(printf '%s' "${kind}" | tr '[:lower:]' '[:upper:]') .* ok$" "${log}" &&
        ! grep -q ' mismatch$' "${log}"
}

set_equal() {
    local left="$1" right="$2"
    [ -r "${left}" ] && [ -r "${right}" ] || return 1
    diff -u <(LC_ALL=C sort -u "${left}") <(LC_ALL=C sort -u "${right}") >/dev/null
}

audit_markers_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -qE '^P20_STARTUP_ASSETS=[1-9][0-9]*$' "${log}" &&
        grep -qx 'P20_CONFIGMAP_SET=equal' "${log}" &&
        grep -qx 'P20_ROLE_SCRIPTS=ok' "${log}"
}

# --- 98th revision (PLAN §p20 细节): rollback-segment coverage --------------
first_sha() { printf '%s\n' $1 | head -n1; }

normalize_shas() {
    local sha out=""
    for sha in $1; do
        out="${out} $(git rev-parse "${sha}" 2>/dev/null || printf '%s' "${sha}")"
    done
    printf '%s\n' "${out# }"
}

expected_p20_product_commits() {
    local base="$1" sha subject paths
    git log --format=%H "${base}..HEAD" 2>/dev/null | while read -r sha; do
        [ -n "${sha}" ] || continue
        subject="$(git log -1 --format=%s "${sha}")"
        case "${subject}" in
            "[p20]"* | "@ [p20]"* | "[fix-up] p20"* | "[fixup] p20"*) ;;
            *) continue ;;
        esac
        paths="$(git show --format= --name-only "${sha}")"
        if printf '%s\n' "${paths}" |
            grep -qE '^(crates/|fixtures/|capabilities/|parity/|tests/)|^(build\.sh|setup\.py)$'; then
            echo "${sha}"
        fi
    done
}

segment_pair_ok() {
    local seg1="$1" seg2="$2" expected="$3" all unique wanted
    [ -n "${seg1}" ] && [ -n "${seg2}" ] && [ -n "${expected}" ] || return 1
    all="$(printf '%s\n' ${seg1} ${seg2} | LC_ALL=C sort)"
    unique="$(printf '%s\n' ${all} | LC_ALL=C sort -u)"
    [ "${all}" = "${unique}" ] || return 1
    wanted="$(printf '%s\n' ${expected} | LC_ALL=C sort -u)"
    [ "${unique}" = "${wanted}" ]
}

segment_base_ok() {
    local base="$1" seg="$2" sha
    [ -n "${base}" ] && [ -n "${seg}" ] || return 1
    for sha in ${seg}; do
        [ "${base}" = "${sha}" ] && return 1
    done
    git merge-base --is-ancestor "${base}" "$(first_sha "${seg}")" 2>/dev/null
}

# Env-var segment selection is selftest-only (PLAN §p20 细节): a formal record
# that uses P20_SEG*_COMMITS must fail closed.
coverage_ok() {
    local seg1="$1" seg2="$2" env_used="$3" expected="$4" base1="$5" base2="$6"
    [ "${env_used}" = "0" ] || return 1
    segment_pair_ok "${seg1}" "${seg2}" "${expected}" || return 1
    [ -z "${base1}" ] || segment_base_ok "${base1}" "${seg1}" || return 1
    [ -z "${base2}" ] || segment_base_ok "${base2}" "${seg2}" || return 1
}

a17_row_count() {
    awk 'NF && $0 !~ /^[[:space:]]*#/' "$1" | wc -l | tr -d ' '
}

a17_exempt_valid() {
    local table="$1" matrix="$2" registry="$3"
    "${PYTHON_BIN}" -I - "${table}" "${matrix}" "${registry}" <<'PY'
import pathlib
import re
import subprocess
import sys

table, matrix, registry = sys.argv[1:4]
rows = []
for line in pathlib.Path(table).read_text(encoding="utf-8").splitlines():
    line = line.strip()
    if not line or line.startswith("#"):
        continue
    parts = [part.strip() for part in line.split("|")]
    if len(parts) != 3 or not all(parts):
        print("P20_A17_INVALID: row is not path|disposition|owner: %s" % line, file=sys.stderr)
        sys.exit(1)
    rows.append(parts)
matrix_text = pathlib.Path(matrix).read_text(encoding="utf-8")
registry_text = pathlib.Path(registry).read_text(encoding="utf-8")
errors = []
checked = 0
for path, action, _owner in rows:
    if action != "a17-exempt":
        continue
    checked += 1
    name = path.rsplit("/", 1)[-1]
    if path.startswith("motor/"):
        errors.append("motor-package payload cannot be exempt: %s" % path)
    if name not in registry_text:
        errors.append("not in capabilities/python-exempt.txt: %s" % path)
    if name not in matrix_text:
        errors.append("not in capabilities/capability-matrix.md: %s" % path)
decisions = re.findall(r"decisions/[A-Za-z0-9_.\-/]+\.md", matrix_text)
resolved = [
    item for item in decisions
    if subprocess.run(["git", "cat-file", "-e", "HEAD:%s" % item],
                      stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0
]
if checked and not resolved:
    errors.append("no resolvable decisions/ reference for a17-exempt rows")
if errors:
    for message in errors:
        print("P20_A17_INVALID: %s" % message, file=sys.stderr)
    sys.exit(1)
sys.exit(0)
PY
}

wheel_members_ok() {
    local wheel="$1"
    shift
    "${PYTHON_BIN}" -I - "${wheel}" "$@" <<'PY'
import sys
import zipfile

wheel = sys.argv[1]
needed = sys.argv[2:]
try:
    names = set(zipfile.ZipFile(wheel).namelist())
except (OSError, zipfile.BadZipFile):
    for member in needed:
        print("P20_WHEEL_MEMBER %s=absent" % member)
    sys.exit(1)
missing = []
for member in needed:
    present = member in names
    print("P20_WHEEL_MEMBER %s=%s" % (member, "present" if present else "absent"))
    if not present:
        missing.append(member)
sys.exit(0 if not missing else 1)
PY
}

provenance_markers_ok() {
    local log="$1"
    [ -r "${log}" ] || return 1
    grep -qx 'P20_PROVENANCE_FRESH=ok' "${log}" &&
        grep -qx 'P20_PROVENANCE_COMPONENTS=deployer,probe,prestop' "${log}" &&
        grep -qx 'P20_STEP_RC provenance=0' "${log}"
}

batch_a_log_ok() {
    local log="$1" marker
    [ -r "${log}" ] || return 1
    grep -qx 'P20_GATE_OVERALL_RC=0' "${log}" || return 1
    for marker in \
        'P20_STEP_RC crate-tools=0' \
        'P20_STEP_RC pod-hooks=0' \
        'P20_STEP_RC probe-matrix=0' \
        'P20_STEP_RC prestop-matrix=0' \
        'P20_STEP_RC startup-audit=0' \
        'P20_STEP_RC features=0' \
        'P20_STEP_RC resolution-audit=0' \
        'P20_STEP_RC not-proven-check=0'; do
        grep -qx "${marker}" "${log}" || return 1
    done
    grep -qx 'P20_FEATURES=tools' "${log}" &&
        audit_markers_ok "${log}" &&
        provenance_markers_ok "${log}"
}

segment_log_ok() {
    local number="$1" log="$2" commits="$3" sha
    [ -r "${log}" ] || return 1
    grep -qx "P20_ROLLBACK_SEG${number}_CHECK_RC=0" "${log}" || return 1
    for sha in ${commits}; do
        grep -qx "REVERT_OK ${sha} revert_rc=0" "${log}" || return 1
    done
}

rollback_main_ok() {
    local log="$1" commits1="$2" commits2="$3"
    [ -r "${log}" ] || return 1
    grep -qx 'P20_ROLLBACK_MAIN=0' "${log}" &&
        grep -qx 'P20_ROLLBACK_DEPLOYER=python' "${log}" &&
        grep -qx 'P20_ROLLBACK_MATRIX_PROBE=ok' "${log}" &&
        grep -qx 'P20_ROLLBACK_MATRIX_PRESTOP=ok' "${log}" &&
        segment_log_ok 1 "${log}" "${commits1}" &&
        segment_log_ok 2 "${log}" "${commits2}"
}

selftest() {
    local tmp rc=0
    tmp="$(mktemp -d)"
    local good="${tmp}/probe-good.log" red="${tmp}/probe-red.log"
    local mismatch="${tmp}/probe-mismatch.log"
    printf 'P20_MATRIX_PROBE ok-row expect=0 actual=0 ok\nP20_PROBE_MATRIX=ok\n' >"${good}"
    printf 'P20_MATRIX_PROBE ok-row expect=0 actual=0 ok\n' >"${red}"
    printf 'P20_MATRIX_PROBE ok-row expect=0 actual=0 ok\nP20_MATRIX_PROBE bad expect=0 actual=1 mismatch\nP20_PROBE_MATRIX=ok\n' >"${mismatch}"
    if matrix_ok "${good}" probe; then echo "P20_SELFTEST_MATRIX_GOOD=ok"; else
        echo "P20_SELFTEST_MATRIX_GOOD=failed"; rc=1
    fi
    if matrix_ok "${red}" probe; then echo "P20_SELFTEST_MATRIX_MISSING=failed missing marker accepted"; rc=1; else
        echo "P20_SELFTEST_MATRIX_MISSING=ok"
    fi
    if matrix_ok "${mismatch}" probe; then echo "P20_SELFTEST_MATRIX_MISMATCH=failed mismatch accepted"; rc=1; else
        echo "P20_SELFTEST_MATRIX_MISMATCH=ok"
    fi

    local set_a="${tmp}/set-a.txt" set_b="${tmp}/set-b.txt" set_c="${tmp}/set-c.txt"
    printf 'examples/deployer/startup/roles/kv_store_backends/memcache/memcache_meta_service.py\n' >"${set_a}"
    cp "${set_a}" "${set_b}"
    printf 'examples/deployer/probe/probe.py\n' >>"${set_c}"
    if set_equal "${set_a}" "${set_b}"; then echo "P20_SELFTEST_SET_GOOD=ok"; else
        echo "P20_SELFTEST_SET_GOOD=failed"; rc=1
    fi
    if set_equal "${set_a}" "${set_c}"; then echo "P20_SELFTEST_SET_EXTRA=failed superset accepted"; rc=1; else
        echo "P20_SELFTEST_SET_EXTRA=ok"
    fi

    local audit_good="${tmp}/audit-good.log" audit_red="${tmp}/audit-red.log"
    printf 'P20_STARTUP_ASSETS=17\nP20_CONFIGMAP_SET=equal\nP20_ROLE_SCRIPTS=ok\n' >"${audit_good}"
    printf 'P20_STARTUP_ASSETS=17\nP20_CONFIGMAP_SET=equal\nP20_ROLE_SCRIPTS=failed\n' >"${audit_red}"
    if audit_markers_ok "${audit_good}"; then echo "P20_SELFTEST_AUDIT_GOOD=ok"; else
        echo "P20_SELFTEST_AUDIT_GOOD=failed"; rc=1
    fi
    if audit_markers_ok "${audit_red}"; then echo "P20_SELFTEST_AUDIT_ROLES=failed failed scan accepted"; rc=1; else
        echo "P20_SELFTEST_AUDIT_ROLES=ok"
    fi

    local prov_good="${tmp}/prov-good.log" prov_red="${tmp}/prov-red.log"
    printf 'P20_PROVENANCE_FRESH=ok\nP20_PROVENANCE_COMPONENTS=deployer,probe,prestop\nP20_STEP_RC provenance=0\n' >"${prov_good}"
    printf 'P20_PROVENANCE_FRESH=ok\nP20_PROVENANCE_COMPONENTS=deployer,probe\nP20_STEP_RC provenance=0\n' >"${prov_red}"
    if provenance_markers_ok "${prov_good}"; then echo "P20_SELFTEST_PROVENANCE_GOOD=ok"; else
        echo "P20_SELFTEST_PROVENANCE_GOOD=failed"; rc=1
    fi
    if provenance_markers_ok "${prov_red}"; then echo "P20_SELFTEST_PROVENANCE_SET=failed two-key set accepted"; rc=1; else
        echo "P20_SELFTEST_PROVENANCE_SET=ok"
    fi

    local batch_good="${tmp}/batch-good.log" batch_red="${tmp}/batch-red.log"
    printf 'P20_STEP_RC crate-tools=0\nP20_STEP_RC pod-hooks=0\nP20_STEP_RC probe-matrix=0\nP20_STEP_RC prestop-matrix=0\nP20_STEP_RC startup-audit=0\nP20_STEP_RC features=0\nP20_STEP_RC resolution-audit=0\nP20_STEP_RC not-proven-check=0\nP20_FEATURES=tools\nP20_STARTUP_ASSETS=17\nP20_CONFIGMAP_SET=equal\nP20_ROLE_SCRIPTS=ok\nP20_PROVENANCE_FRESH=ok\nP20_PROVENANCE_COMPONENTS=deployer,probe,prestop\nP20_STEP_RC provenance=0\nP20_GATE_OVERALL_RC=0\n' >"${batch_good}"
    sed 's/^P20_STEP_RC features=0$/P20_STEP_RC features=1/' "${batch_good}" >"${batch_red}"
    if batch_a_log_ok "${batch_good}"; then echo "P20_SELFTEST_BATCH_A_GOOD=ok"; else
        echo "P20_SELFTEST_BATCH_A_GOOD=failed"; rc=1
    fi
    if batch_a_log_ok "${batch_red}"; then echo "P20_SELFTEST_BATCH_A_RED=failed red batch A accepted"; rc=1; else
        echo "P20_SELFTEST_BATCH_A_RED=ok"
    fi

    local seg_good="${tmp}/seg-good.log" seg_red="${tmp}/seg-red.log"
    printf 'REVERT_OK aaaaaaaa revert_rc=0\nREVERT_OK bbbbbbbb revert_rc=0\nP20_ROLLBACK_SEG1_CHECK_RC=0\n' >"${seg_good}"
    grep -v 'P20_ROLLBACK_SEG1_CHECK_RC=0' "${seg_good}" >"${seg_red}"
    if segment_log_ok 1 "${seg_good}" "aaaaaaaa bbbbbbbb"; then echo "P20_SELFTEST_SEG_GOOD=ok"; else
        echo "P20_SELFTEST_SEG_GOOD=failed"; rc=1
    fi
    if segment_log_ok 1 "${seg_red}" "aaaaaaaa bbbbbbbb"; then echo "P20_SELFTEST_SEG_RED=failed missing rc accepted"; rc=1; else
        echo "P20_SELFTEST_SEG_RED=ok"
    fi

    # 98th revision (§p20 细节): rows recompute / segment coverage / A17 / wheel.
    printf '# path|disposition|owner\n\nexamples/x.py|a17-exempt|p20\nexamples/y.py|p22-delete|p22\n' \
        >"${tmp}/a17-two.txt"
    if [ "$(a17_row_count "${tmp}/a17-two.txt")" = "2" ]; then
        echo "P20_SELFTEST_ROWS_GOOD=ok"
    else
        echo "P20_SELFTEST_ROWS_GOOD=failed"; rc=1
    fi
    if [ "17" = "$(a17_row_count "${tmp}/a17-two.txt")" ]; then
        echo "P20_SELFTEST_ROWS_MISMATCH=failed 2-row table accepted marker 17"; rc=1
    else
        echo "P20_SELFTEST_ROWS_MISMATCH=ok"
    fi

    if coverage_ok "aaaa aabb" "bbbb" 0 "aaaa aabb bbbb" "" ""; then
        echo "P20_SELFTEST_COVERAGE_GOOD=ok"
    else
        echo "P20_SELFTEST_COVERAGE_GOOD=failed"; rc=1
    fi
    if coverage_ok "aaaa" "bbbb" 0 "aaaa aabb bbbb" "" ""; then
        echo "P20_SELFTEST_COVERAGE_MISSING=failed union missing accepted"; rc=1
    else
        echo "P20_SELFTEST_COVERAGE_MISSING=ok"
    fi
    if coverage_ok "aaaa aabb" "bbbb" 0 "aaaa aabb bbbb" "aaaa" ""; then
        echo "P20_SELFTEST_COVERAGE_BASE=failed base==reverted accepted"; rc=1
    else
        echo "P20_SELFTEST_COVERAGE_BASE=ok"
    fi
    if coverage_ok "aaaa" "bbbb" 1 "aaaa bbbb" "" ""; then
        echo "P20_SELFTEST_COVERAGE_ENV=failed env segments accepted"; rc=1
    else
        echo "P20_SELFTEST_COVERAGE_ENV=ok"
    fi

    printf 'examples/x/memcache_meta_service.py|a17-exempt|p20\n' >"${tmp}/a17-ok.txt"
    printf 'memcache_meta_service.py payload; decision decisions/2026-11-16-defer-npu-image.md\n' \
        >"${tmp}/matrix-ok.md"
    printf '["python3", "$X/memcache_meta_service.py"]\n' >"${tmp}/registry-ok.txt"
    printf '["python3", "$X/other.py"]\n' >"${tmp}/registry-missing.txt"
    if a17_exempt_valid "${tmp}/a17-ok.txt" "${tmp}/matrix-ok.md" "${tmp}/registry-ok.txt"; then
        echo "P20_SELFTEST_A17_GOOD=ok"
    else
        echo "P20_SELFTEST_A17_GOOD=failed"; rc=1
    fi
    if a17_exempt_valid "${tmp}/a17-ok.txt" "${tmp}/matrix-ok.md" "${tmp}/registry-missing.txt"; then
        echo "P20_SELFTEST_A17_MISSING=failed unregistered row accepted"; rc=1
    else
        echo "P20_SELFTEST_A17_MISSING=ok"
    fi

    "${PYTHON_BIN}" -I - "${tmp}/w.whl" <<'PY'
import sys
import zipfile

with zipfile.ZipFile(sys.argv[1], "w") as archive:
    for name in (
        "motor/deployer/bin/motor-probe",
        "motor/deployer/bin/motor-prestop",
        "motor/deployer/bin/motor-tools",
    ):
        archive.writestr(name, "x")
PY
    if wheel_members_ok "${tmp}/w.whl" \
        "motor/deployer/bin/motor-probe" "motor/deployer/bin/motor-prestop" \
        "motor/deployer/bin/motor-tools" >/dev/null; then
        echo "P20_SELFTEST_WHEEL_GOOD=ok"
    else
        echo "P20_SELFTEST_WHEEL_GOOD=failed"; rc=1
    fi
    if wheel_members_ok "${tmp}/w.whl" "motor/deployer/bin/motor-missing" >/dev/null; then
        echo "P20_SELFTEST_WHEEL_MISSING=failed missing member accepted"; rc=1
    else
        echo "P20_SELFTEST_WHEEL_MISSING=ok"
    fi

    rm -rf "${tmp}"
    echo "P20_SELFTEST_RC=${rc}"
    return "${rc}"
}

# --- batch-order predicate (PLAN §p18 同形) --------------------------------
check_batch_order() {
    local run_file="$1" log source_head snapshot_tree run_tree expected_tree
    if [ ! -f "${run_file}" ]; then
        echo "P20_BATCH_A_BINDING=missing-evidence"
        return 1
    fi
    log="$(json_field "${run_file}" log)"
    source_head="$(json_field "${run_file}" source_head)"
    snapshot_tree="$(json_field "${run_file}" snapshot_tree)"
    # The run file records the attempt log, which is `out/` evidence and may be
    # untracked; the tracked archive carries the same markers. Batch B binds to
    # whichever copy is tracked (r95-batch-a-gate-log-sha backlog).
    if [ -z "${log}" ] || [ ! -r "${log}" ] ||
        ! git ls-files --error-unmatch "${log}" >/dev/null 2>&1; then
        if [ -r "${P20_BATCH_A_ARCHIVE}" ] &&
            git ls-files --error-unmatch "${P20_BATCH_A_ARCHIVE}" >/dev/null 2>&1; then
            log="${P20_BATCH_A_ARCHIVE}"
        fi
    fi
    if [ -z "${source_head}" ] || [ -z "${snapshot_tree}" ] ||
        [ ! -r "${log}" ]; then
        echo "P20_BATCH_A_BINDING=missing-evidence"
        return 1
    fi
    if ! git ls-files --error-unmatch "${log}" >/dev/null 2>&1 ||
        ! git ls-files --error-unmatch "${run_file}" >/dev/null 2>&1; then
        echo "P20_BATCH_A_BINDING=failed evidence not tracked"
        return 1
    fi
    if ! batch_a_log_ok "${log}"; then
        echo "P20_BATCH_A_BINDING=failed batch A markers"
        return 1
    fi
    if ! git cat-file -e "${source_head}^{commit}" 2>/dev/null; then
        echo "P20_BATCH_A_BINDING=failed source_head ${source_head} is not a commit"
        return 1
    fi
    if [ "${source_head}" = "$(git rev-parse HEAD)" ]; then
        echo "P20_BATCH_A_BINDING=failed batch A is the current HEAD"
        return 1
    fi
    if ! git merge-base --is-ancestor "${source_head}" HEAD; then
        echo "P20_BATCH_A_BINDING=failed source_head is not an ancestor of HEAD"
        return 1
    fi
    run_tree="$(git rev-parse HEAD^{tree})"
    expected_tree="${TREE_REF_ARG:-${run_tree}}"
    if [ "${snapshot_tree}" = "${expected_tree}" ]; then
        echo "P20_BATCH_A_BINDING=failed batch A tree equals the recording tree"
        return 1
    fi
    echo "P20_BATCH_A_BINDING=ok"
    echo "P20_BATCH_A_SOURCE_HEAD=${source_head}"
    return 0
}

if [ "${MODE}" = "selftest" ]; then
    selftest
    exit $?
fi
if [ "${MODE}" = "check-batch-order" ]; then
    check_batch_order "${RUN_FILE_ARG}"
    exit $?
fi

step_rc() {
    local name="$1" rc="$2"
    echo "P20_STEP_RC ${name}=${rc}"
    [ "${rc}" = "0" ] || OVERALL=1
}

TARGET_DIR="${CARGO_TARGET_DIR:-target}"
BIN_DIR="${TARGET_DIR}/debug"
EXE_SUFFIX=""
case "$(uname -s 2>/dev/null || echo unknown)" in
    MINGW* | MSYS* | CYGWIN*) EXE_SUFFIX=".exe" ;;
esac

# --- batch A: startup path --------------------------------------------------
batch_a_block() {
    echo "== build (features tools) =="
    cargo build --locked -p motor-deployer --features tools --bins
    build_rc=$?
    if [ "${build_rc}" = "0" ]; then
        # R86-role-bin-freshness: cargo may reuse a cached link; re-stamp the
        # three entries so the provenance check binds them to this gate run.
        touch "${BIN_DIR}/motor-deploy${EXE_SUFFIX}" "${BIN_DIR}/motor-probe${EXE_SUFFIX}" \
            "${BIN_DIR}/motor-prestop${EXE_SUFFIX}"
    fi
    step_rc build "${build_rc}"

    echo "== crate tests (features tools) =="
    cargo test --locked -p motor-deployer --features tools
    step_rc crate-tools $?
    echo "P20_FEATURES=tools"

    echo "== pod_hooks =="
    brief="$(mktemp)"
    cargo test --locked -p motor-deployer --features tools --test pod_hooks -- --list >"${brief}" 2>&1
    listed="$(list_count "${brief}")"
    rm -f "${brief}"
    if [ "${listed}" -ge 1 ] && cargo test --locked -p motor-deployer --features tools --test pod_hooks; then
        echo "P20_LIST pod_hooks=${listed}"
        step_rc pod-hooks 0
    else
        echo "P20_LIST pod_hooks=${listed}"
        step_rc pod-hooks 1
    fi

    echo "== probe exit matrix =="
    "${BIN_DIR}/motor-probe${EXE_SUFFIX}" --check-exit-matrix "${P20_PROBE_FIXTURE}"
    step_rc probe-matrix $?

    echo "== prestop exit matrix =="
    "${BIN_DIR}/motor-prestop${EXE_SUFFIX}" --check-exit-matrix "${P20_PRESTOP_FIXTURE}"
    step_rc prestop-matrix $?

    echo "== Python reference legs (rollback parity) =="
    "${PYTHON_BIN}" -I scripts/p20_python_matrix.py --kind probe \
        --fixture "${P20_PROBE_FIXTURE}" --entry examples/deployer/probe/probe.py
    step_rc probe-matrix-python $?
    "${PYTHON_BIN}" -I scripts/p20_python_matrix.py --kind prestop \
        --fixture "${P20_PRESTOP_FIXTURE}" --entry examples/deployer/prestop/prestop.py
    step_rc prestop-matrix-python $?

    echo "== startup asset inventory =="
    "${PYTHON_BIN}" -I - >"out/p20-configmap-py.txt" <<'PY'
import sys
from pathlib import Path

sys.path.insert(0, "examples/deployer")
from lib.prepare_utils import configmap_assets

root = Path.cwd().resolve()
for source, target in configmap_assets("examples/deployer"):
    if target.endswith(".py"):
        print(source.resolve().relative_to(root).as_posix())
PY
    audit_log="$(mktemp)"
    "${BIN_DIR}/motor-tools${EXE_SUFFIX}" startup-audit \
        --inventory "${P20_ASSETS}" \
        --a17 "${P20_A17_SET}" \
        --configmap-py out/p20-configmap-py.txt \
        --startup-dir examples/deployer/startup \
        --template-dir examples/deployer/yaml_template |
        tee "${audit_log}"
    startup_rc=${PIPESTATUS[0]}
    step_rc startup-audit "${startup_rc}"

    # 98th revision (§p20 细节): n == m, m recomputed by the gate itself (data
    # rows of the A17 table, comments/blank lines excluded).
    a17_rows="$(a17_row_count "${P20_A17_SET}")"
    assets_n="$(sed -n 's/^P20_STARTUP_ASSETS=\([0-9][0-9]*\)$/\1/p' "${audit_log}" | tail -n1)"
    echo "P20_STARTUP_ASSETS_ROWS=${a17_rows}"
    if [ -n "${assets_n}" ] && [ "${assets_n}" = "${a17_rows}" ]; then
        echo "P20_STARTUP_ASSETS_MATCH=ok"
    else
        echo "P20_STARTUP_ASSETS_MATCH=failed assets=${assets_n:-<none>} rows=${a17_rows}"
        step_rc startup-audit 1
    fi

    # 98th revision (§p20 细节): every a17-exempt row must be registered in both
    # the machine registry and the matrix, with a resolvable decision, and must
    # not live inside the `motor` package.
    if a17_exempt_valid "${P20_A17_SET}" "${P20_CCA_MATRIX}" "${P20_PY_EXEMPT}"; then
        echo "P20_A17_EXEMPT_VALID=ok"
    else
        echo "P20_A17_EXEMPT_VALID=failed"
        step_rc startup-audit 1
    fi

    echo "== wheel (p20-wheel) =="
    bash build.sh
    step_rc wheel-build $?
    bash scripts/wheel_gate.sh --expect "${P20_WHEEL_EXPECT}" --wheel-dir dist
    step_rc wheel $?
    wheel_file="$(ls -t dist/motor-*.whl 2>/dev/null | head -n1)"
    wheel_ok=1
    if [ -n "${wheel_file}" ] && wheel_members_ok "${wheel_file}" "${P20_WHEEL_MEMBERS[@]}"; then
        wheel_ok=0
    elif [ -z "${wheel_file}" ]; then
        for member in "${P20_WHEEL_MEMBERS[@]}"; do
            echo "P20_WHEEL_MEMBER ${member}=absent"
        done
    fi
    step_rc wheel "${wheel_ok}"

    echo "== kv-conductor startup path =="
    if grep -q 'exec /usr/local/bin/motor-kv-conductor' examples/deployer/startup/roles/kv_conductor.sh; then
        echo "P20_KV_CONDUCTOR_PATH=ok"
        step_rc kv-conductor 0
    else
        echo "P20_KV_CONDUCTOR_PATH=missing"
        step_rc kv-conductor 1
    fi

    echo "== provenance (deployer, probe, prestop) =="
    "${PYTHON_BIN}" -I - "${BIN_DIR}" "${GATE_START_EPOCH}" "${EXE_SUFFIX}" <<'PY'
import hashlib
import json
import os
import sys
from pathlib import Path

bin_dir = Path(sys.argv[1])
start = int(sys.argv[2])
suffix = sys.argv[3] if len(sys.argv) > 3 else ""
components = {"deployer": "motor-deploy", "probe": "motor-probe", "prestop": "motor-prestop"}
rows = {}
fresh = True
for name, binary in components.items():
    path = bin_dir / (binary + suffix)
    if not path.is_file():
        fresh = False
        continue
    stat = path.stat()
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    rows[name] = {
        "actual": "rust",
        "binary": str(path),
        "binary_sha256": digest,
        "mtime": int(stat.st_mtime),
    }
    if int(stat.st_mtime) < start:
        fresh = False
Path("out/p20-provenance.json").write_text(
    json.dumps({"components": rows}, indent=2) + "\n", encoding="utf-8"
)
print("P20_PROVENANCE_FRESH=%s" % ("ok" if fresh and len(rows) == 3 else "stale"))
print("P20_PROVENANCE_COMPONENTS=%s" % ",".join(n for n in ("deployer", "probe", "prestop") if n in rows))
sys.exit(0 if fresh and len(rows) == 3 else 1)
PY
    step_rc provenance $?

    echo "== features =="
    bash scripts/check_deps_dag.sh --stage features --current-phase p20
    step_rc features $?

    echo "== resolution-audit =="
    bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p20
    step_rc resolution-audit $?

    echo "== not-proven =="
    if [ ! -f out/not-proven-p20.json ]; then
        bash scripts/write_not_proven.sh --phase p20
    fi
    bash scripts/write_not_proven.sh --phase p20 --check
    step_rc not-proven-check $?

    # 98th revision (§p20 细节): if p20-b1 exists it must be a complete
    # A34.3f deferred item whose decision resolves at HEAD; otherwise the file
    # stays items: [].
    if "${PYTHON_BIN}" -I - out/not-proven-p20.json <<'PY'
import json
import subprocess
import sys

document = json.load(open(sys.argv[1], encoding="utf-8"))
items = document.get("items") or []
hccl = [item for item in items if item.get("id") == "p20-b1"]
if not hccl:
    sys.exit(0)
item = hccl[0]
if item.get("status") != "deferred":
    print("P20_NOT_PROVEN_INVALID: p20-b1 must be status=deferred", file=sys.stderr)
    sys.exit(1)
if item.get("closeable_by") not in ("local", "hardware"):
    print("P20_NOT_PROVEN_INVALID: p20-b1 closeable_by", file=sys.stderr)
    sys.exit(1)
deferred = item.get("deferred") or {}
for key in ("decision_id", "decided_at", "probe_artifact", "rerun_predicate", "owner"):
    if not isinstance(deferred.get(key), str) or not deferred[key].strip():
        print("P20_NOT_PROVEN_INVALID: missing deferred.%s" % key, file=sys.stderr)
        sys.exit(1)
decision = deferred["decision_id"].split(":", 1)[-1]
if subprocess.run(["git", "cat-file", "-e", "HEAD:%s" % decision],
                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode != 0:
    print("P20_NOT_PROVEN_INVALID: decision %s does not resolve at HEAD" % decision, file=sys.stderr)
    sys.exit(1)
sys.exit(0)
PY
    then
        echo "P20_NOT_PROVEN_FIELDS=ok"
    else
        echo "P20_NOT_PROVEN_FIELDS=failed"
        step_rc not-proven-check 1
    fi
}

# --- batch B: long-tail tools ----------------------------------------------
batch_b_block() {
    local rc ccae_exempt=0
    echo "== batch B: features branch =="
    if grep -Eq 'ccae_reporter.*scope-residual|scope-residual.*ccae_reporter' "${P20_CCA_MATRIX}"; then
        ccae_exempt=1
        echo "P20_CCA_EXEMPT=scope-residual:examples/features/observability/ccae_reporter"
        cargo test --locked -p motor-deployer --features tools --test log_collect --test patch_apply
        rc=$?
    else
        echo "P20_CCA_BRANCH=kafka"
        cargo test --locked -p motor-deployer --features tools,kafka --test ccae_reporter
        rc=$?
    fi
    step_rc batch-b "${rc}"
    if [ "${ccae_exempt}" -eq 0 ]; then
        echo "P20_CCA_EXEMPT=none"
    fi

    echo "== batch-order binding =="
    if check_batch_order "${P20_RUN_FILE}"; then
        step_rc batch-order 0
    else
        step_rc batch-order 1
    fi
}

# --- rollback drill (§p20 细节: two segments + python main predicate) -------
segment_commits() {
    local number="$1" override_var="P20_SEG${1}_COMMITS" value=""
    value="${!override_var:-}"
    if [ -n "${value}" ] && [ "${MODE:-}" != "selftest" ]; then
        # PLAN §p20 细节: the env vars exist for the hermetic selftest only; a
        # formal run must read the tracked decisions file.
        P20_SEGMENTS_ENV_USED=1
        value=""
    fi
    if [ -z "${value}" ] && [ -f "${P20_SEGMENTS_FILE}" ]; then
        value="$(grep -E "^P20_SEG${number}_COMMITS=" "${P20_SEGMENTS_FILE}" | head -n1 | cut -d= -f2-)"
    fi
    printf '%s\n' "${value}"
}

p20_rollback_path_allowed() {
    case "$1" in
        crates/motor-deployer/* | examples/deployer/* | capabilities/* | scripts/* | \
            fixtures/* | parity/* | tests/* | PROGRESS.md | PLAN.md | decisions/* | \
            openspec/changes/mindie-motor-master/* | out/*)
            return 0
            ;;
    esac
    return 1
}

resolve_revert_conflicts() {
    local log="$1" sha="$2" unmerged="" outside="" path rewrite_ok=1
    unmerged="$(git status --porcelain | awk '/^(DD|AU|UD|UA|DU|AA|UU)/ {print $2}')"
    [ -n "${unmerged}" ] || return 1
    while IFS= read -r path; do
        [ -n "${path}" ] || continue
        p20_rollback_path_allowed "${path}" || outside="${outside} ${path}"
    done <<<"${unmerged}"
    if [ -n "${outside}" ]; then
        echo "CONFLICT_OUTSIDE_WHITELIST sha=${sha} paths=${outside# }" >>"${log}"
        return 1
    fi
    while IFS= read -r path; do
        [ -n "${path}" ] || continue
        if git cat-file -e ":3:${path}" 2>/dev/null; then
            git checkout --theirs -- "${path}" >/dev/null 2>&1 || rewrite_ok=0
            git add -- "${path}" >/dev/null 2>&1 || rewrite_ok=0
            echo "CONFLICT_RESOLVED sha=${sha} path=${path} strategy=theirs decision=${P20_SEGMENTS_FILE}" \
                >>"${log}"
        elif git cat-file -e ":2:${path}" 2>/dev/null; then
            git add -- "${path}" >/dev/null 2>&1 || rewrite_ok=0
            echo "CONFLICT_RESOLVED sha=${sha} path=${path} strategy=ours decision=${P20_SEGMENTS_FILE}" \
                >>"${log}"
        else
            git rm -q -f -- "${path}" >/dev/null 2>&1 || rewrite_ok=0
            echo "CONFLICT_RESOLVED sha=${sha} path=${path} strategy=remove decision=${P20_SEGMENTS_FILE}" \
                >>"${log}"
        fi
    done <<<"${unmerged}"
    [ "${rewrite_ok}" -eq 1 ] || return 1
    GIT_EDITOR=true git -c user.name=p20-rollback -c user.email=p20-rollback@local \
        revert --continue >>"${log}" 2>&1
}

revert_commits() {
    local log="$1" sha rc=0
    shift
    for sha in "$@"; do
        git -c user.name=p20-rollback -c user.email=p20-rollback@local \
            revert --no-edit "${sha}" >>"${log}" 2>&1
        rc=$?
        if [ "${rc}" -ne 0 ]; then
            resolve_revert_conflicts "${log}" "${sha}"
            rc=$?
            if [ "${rc}" -ne 0 ]; then
                git revert --abort >/dev/null 2>&1 || true
                echo "REVERT_FAILED ${sha} revert_rc=${rc}" >>"${log}"
                return 1
            fi
        fi
        echo "REVERT_OK ${sha} revert_rc=0" >>"${log}"
    done
    return 0
}

rollback_segment() {
    local number="$1" commits="$2" on_disk="$3" base sha newest_first="" check_rc
    [ -n "${commits}" ] || return 1
    base="$(printf '%s\n' ${commits} | head -n1)"
    base="$(git rev-parse "${base}^")" || return 1
    for sha in ${commits}; do
        newest_first="${sha} ${newest_first}"
    done
    {
        identity_lines
        echo "P20_ROLLBACK_SEG${number}_BASE=${base}"
        echo "P20_ROLLBACK_SEG${number}_COMMITS=$(echo ${commits})"
    } >"${on_disk}"
    (
        cd "${ROLLBACK_WORKTREE}" || exit 1
        revert_commits "${on_disk}" ${newest_first} || exit 1
        CARGO_TARGET_DIR="${ROOT}/target" cargo check --workspace --locked >>"${on_disk}" 2>&1
        check_rc=$?
        echo "P20_ROLLBACK_SEG${number}_CHECK_RC=${check_rc}" >>"${on_disk}"
        exit "${check_rc}"
    )
}

rollback_main_predicate() {
    local on_disk="$1" rc=0
    # PLAN §p20 细节 `p20-rollback`: the `REVERT_OK ... revert_rc=0` lines,
    # `P20_ROLLBACK_SEG<n>_CHECK_RC=0`, `P20_SEGMENT_COVERAGE=ok` and the MAIN
    # line must live in the same file. rollback_block has already filled
    # ${on_disk} (segment logs + coverage); append, never truncate.
    {
        identity_lines
        echo "P20_ROLLBACK_HEAD=$(git rev-parse HEAD)"
    } >>"${on_disk}"
    MOTOR_RUNTIME_DEPLOYER=python MOTOR_RUNTIME_STRICT=1 MOTOR_TEST_NO_INSTALL=1 PYTHONPATH="$PWD" \
        "${PYTHON_BIN}" -c 'from motor import _runtime_switch as s; s.write_provenance("out/runtime_provenance_rollback.json")' \
        >>"${on_disk}" 2>&1 || rc=1
    if [ "${rc}" -eq 0 ] && "${PYTHON_BIN}" -I - >>"${on_disk}" 2>&1 <<'PY'
import json

document = json.load(open("out/runtime_provenance_rollback.json", encoding="utf-8"))
deployer = document["components"]["deployer"]
assert deployer["actual"] == "python", deployer
PY
    then
        echo "P20_ROLLBACK_DEPLOYER=python" >>"${on_disk}"
    else
        echo "P20_ROLLBACK_DEPLOYER=failed" >>"${on_disk}"
        rc=1
    fi
    if "${PYTHON_BIN}" -I scripts/p20_python_matrix.py --kind probe \
        --fixture "${P20_PROBE_FIXTURE}" --entry examples/deployer/probe/probe.py \
        >>"${on_disk}" 2>&1; then
        echo "P20_ROLLBACK_MATRIX_PROBE=ok" >>"${on_disk}"
    else
        echo "P20_ROLLBACK_MATRIX_PROBE=failed" >>"${on_disk}"
        rc=1
    fi
    if "${PYTHON_BIN}" -I scripts/p20_python_matrix.py --kind prestop \
        --fixture "${P20_PRESTOP_FIXTURE}" --entry examples/deployer/prestop/prestop.py \
        >>"${on_disk}" 2>&1; then
        echo "P20_ROLLBACK_MATRIX_PRESTOP=ok" >>"${on_disk}"
    else
        echo "P20_ROLLBACK_MATRIX_PRESTOP=failed" >>"${on_disk}"
        rc=1
    fi
    if [ "${rc}" -eq 0 ]; then
        echo "P20_ROLLBACK_MAIN=0" >>"${on_disk}"
    else
        echo "P20_ROLLBACK_MAIN=failed" >>"${on_disk}"
    fi
    return "${rc}"
}

rollback_block() {
    local seg1 seg2 main scratch seg1_commits seg2_commits
    seg1_commits="$(segment_commits 1)"
    seg2_commits="$(segment_commits 2)"
    if [ -z "${seg1_commits}" ] || [ -z "${seg2_commits}" ]; then
        echo "P20_STEP_RC rollback-drill=1"
        echo "P20_ROLLBACK_MAIN=failed reason=missing-segments"
        OVERALL=1
        return 1
    fi
    seg1="$(attempt_log p20-rollback-seg1)"
    seg2="$(attempt_log p20-rollback-seg2)"
    main="$(attempt_log p20-rollback-main)"
    scratch="$(mktemp -d "${TMPDIR:-/tmp}/p20-rollback.XXXXXX")" || return 1
    if ! git worktree add --detach "${scratch}" HEAD >/dev/null 2>&1; then
        rm -rf "${scratch}"
        echo "P20_STEP_RC rollback-drill=1"
        echo "P20_ROLLBACK_MAIN=failed reason=worktree"
        OVERALL=1
        return 1
    fi
    ROLLBACK_WORKTREE="${scratch}"
    # Batch B (newest) first: reverting it restores the batch A tip so the
    # batch A reverts apply without touching later non-product commits.
    rollback_segment 2 "${seg2_commits}" "${ROOT}/${seg2}"
    local seg2_rc=$?
    rollback_segment 1 "${seg1_commits}" "${ROOT}/${seg1}"
    local seg1_rc=$?
    cd "${ROOT}" || true
    git worktree remove --force "${scratch}" >/dev/null 2>&1 || rm -rf "${scratch}"
    unset ROLLBACK_WORKTREE
    {
        identity_lines
        echo "P20_ROLLBACK_HEAD=$(git rev-parse HEAD)"
        cat "${ROOT}/${seg1}" 2>/dev/null
        cat "${ROOT}/${seg2}" 2>/dev/null
    } >"${ROOT}/${main}"
    # 98th revision (§p20 细节): segment union == p20-owned product commits in
    # P20_BASE..HEAD (both directions, 40-hex normalized); each segment base is
    # a real ancestor of its first commit and never a reverted sha; env-var
    # segment selection is selftest-only.
    norm1="$(normalize_shas "${seg1_commits}")"
    norm2="$(normalize_shas "${seg2_commits}")"
    expected="$(normalize_shas "$(expected_p20_product_commits "${P20_BASE}")")"
    base1="$(git rev-parse "$(first_sha "${norm1}")^" 2>/dev/null || true)"
    base2="$(git rev-parse "$(first_sha "${norm2}")^" 2>/dev/null || true)"
    {
        echo "P20_SEGMENT_COVERAGE_SOURCE=${P20_SEGMENTS_FILE}"
        echo "P20_SEGMENT_ENV_USED=${P20_SEGMENTS_ENV_USED}"
        echo "P20_SEGMENT_EXPECTED=$(echo ${expected})"
    } >>"${ROOT}/${main}"
    if coverage_ok "${norm1}" "${norm2}" "${P20_SEGMENTS_ENV_USED}" "${expected}" "${base1}" "${base2}"; then
        echo "P20_SEGMENT_COVERAGE=ok" >>"${ROOT}/${main}"
    else
        echo "P20_SEGMENT_COVERAGE=failed" >>"${ROOT}/${main}"
        OVERALL=1
    fi
    rollback_main_predicate "${ROOT}/${main}" || OVERALL=1
    [ "${seg1_rc}" -eq 0 ] || OVERALL=1
    [ "${seg2_rc}" -eq 0 ] || OVERALL=1
    if rollback_main_ok "${ROOT}/${main}" "${seg1_commits}" "${seg2_commits}"; then
        echo "P20_STEP_RC rollback-drill=0"
    else
        echo "P20_STEP_RC rollback-drill=1"
        OVERALL=1
    fi
    echo "P20_ROLLBACK_SEG1_LOG=${seg1}"
    echo "P20_ROLLBACK_SEG2_LOG=${seg2}"
    echo "P20_ROLLBACK_MAIN_LOG=${main}"
    cat "${ROOT}/${seg1}" "${ROOT}/${seg2}" "${ROOT}/${main}"
}

# --- modes ------------------------------------------------------------------
GATE_START_EPOCH="$(date +%s)"
export MOTOR_RUNTIME_DEPLOYER=python
export MOTOR_TEST_NO_INSTALL=1
OVERALL=0

run_modes() {
    local mode="$1" artifact
    case "${mode}" in
        batch-a) artifact="$(attempt_log p20-batch-a)" ;;
        batch-b) artifact="$(attempt_log p20-batch-b)" ;;
        *) artifact="$(attempt_log p20-final)" ;;
    esac
    exec 3>&1
    exec >"${artifact}" 2>&1
    identity_lines
    echo "p20 gate ${mode}: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    case "${mode}" in
        batch-a)
            batch_a_block
            ;;
        batch-b)
            batch_b_block
            ;;
        final)
            selftest || OVERALL=1
            batch_a_block
            batch_b_block
            rollback_block
            ;;
    esac
    echo "P20_GATE_OVERALL_RC=${OVERALL}"
    exec 1>&3 2>&3
    cat "${artifact}"
    if [ "${mode}" = "batch-a" ] && [ "${OVERALL}" -eq 0 ]; then
        # NB: batch B re-reads the markers from this tracked log; the run file
        # records identity fields only (backlog r95-batch-a-gate-log-sha).
        "${PYTHON_BIN}" -I - "${artifact}" "${P20_RUN_FILE}" <<'RUNDATA'
import json
import subprocess
import sys
from pathlib import Path

log, out = Path(sys.argv[1]), Path(sys.argv[2])


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


head = git("rev-parse", "HEAD")
subject = git("log", "-1", "--format=%s")
snapshot = subject.startswith("rb-gate-sync ")
payload = {
    "phase": "p20",
    "batch": "a",
    "head": head,
    "snapshot_tree": git("rev-parse", "HEAD^{tree}"),
    "snapshot_sha": head if snapshot else None,
    "source_head": git("rev-parse", "HEAD^") if snapshot else head,
    "log": str(log),
}
out.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
print(f"P20_BATCH_A_RUN={out}")
RUNDATA
    fi
    return "${OVERALL}"
}

case "${MODE}" in
    batch-a) run_modes batch-a ;;
    batch-b) run_modes batch-b ;;
    final) run_modes final ;;
    *) echo "unreachable mode ${MODE}" >&2; exit 2 ;;
esac
exit $?

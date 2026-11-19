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
# Wheel content gate — reimplemented without importing `motor` (A11/A26).
#
#   bash scripts/wheel_gate.sh --wheel dist/motor-*.whl
#   bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json [--wheel-dir dist]
#
# Exit 0 = wheel satisfies the expectation; 1 = violation; 2 = usage/setup error.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

PYTHON_BIN="${PYTHON_BIN:-python3}"
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

WHEEL=""
EXPECT=""
WHEEL_DIR="dist"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --wheel) WHEEL="${2:?--wheel requires a path}"; shift 2 ;;
        --expect) EXPECT="${2:?--expect requires a path}"; shift 2 ;;
        --wheel-dir) WHEEL_DIR="${2:?--wheel-dir requires a path}"; shift 2 ;;
        --help | -h)
            sed -n '11,20p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

if [[ -z "${WHEEL}" ]]; then
    shopt -s nullglob
    candidates=("${WHEEL_DIR}"/motor-*.whl)
    shopt -u nullglob
    if [[ ${#candidates[@]} -eq 0 ]]; then
        echo "[ERROR] no wheel found under ${WHEEL_DIR}/" >&2
        exit 2
    fi
    WHEEL="${candidates[0]}"
fi

if [[ ! -f "${WHEEL}" ]]; then
    echo "[ERROR] wheel does not exist: ${WHEEL}" >&2
    exit 2
fi

"${PYTHON_BIN}" -I - "${WHEEL}" "${EXPECT}" <<'PY'
import json
import sys
import zipfile

wheel_path = sys.argv[1]
expect_path = sys.argv[2] if len(sys.argv) > 2 and sys.argv[2] else ""

required = []
forbidden = []
forbidden_suffixes = []
required_suffixes = []
expect_source = "default (workload-shm must ship in the wheel)"

if expect_path:
    with open(expect_path, "r", encoding="utf-8") as handle:
        expect = json.load(handle)
    required = list(expect.get("required_members", []))
    forbidden = list(expect.get("forbidden_members", []))
    forbidden_suffixes = list(expect.get("forbidden_suffixes", []))
    required_suffixes = list(expect.get("required_suffixes", []))
    expect_source = expect_path
    if not required:
        print(
            f"[FAIL] {expect_path} passes --expect but required_members is empty; "
            "there is no silent fallback (A11)",
            file=sys.stderr,
        )
        raise SystemExit(1)

if not required and not required_suffixes and not expect_path:
    required = ["motor/coordinator/workload_shm_rs/lib/libmindie_workload_shm.so"]

violations = []
try:
    with zipfile.ZipFile(wheel_path) as archive:
        members = set(archive.namelist())
except zipfile.BadZipFile as err:
    print(f"[FAIL] not a zip archive: {wheel_path}: {err}", file=sys.stderr)
    raise SystemExit(1)


def member_present(entry):
    """A11: required_members is an exact wheel member path.

    There is deliberately no '/' suffix fallback: the p0 bin must be declared as
    ``motor/kv_conductor/bin/motor-kv-conductor``. Wildcards use required_suffixes.
    """
    return entry in members


for entry in required:
    if not member_present(entry):
        violations.append(f"required member missing: {entry}")
for entry in forbidden:
    if entry in members:
        violations.append(f"forbidden member present: {entry}")
for suffix in forbidden_suffixes:
    hits = sorted(name for name in members if name.endswith(suffix))
    for name in hits:
        violations.append(f"forbidden suffix {suffix!r} matched {name}")
for item in required_suffixes:
    if not isinstance(item, dict):
        violations.append(f"required_suffixes entry is not an object: {item!r}")
        continue
    suffix = item.get("suffix")
    minimum = item.get("min_count", 1)
    if not isinstance(suffix, str) or not suffix:
        violations.append(f"required_suffixes entry has no suffix: {item!r}")
        continue
    if not isinstance(minimum, int) or isinstance(minimum, bool) or minimum < 1:
        violations.append(f"required_suffixes {suffix!r} has invalid min_count {minimum!r}")
        continue
    count = sum(1 for name in members if name.endswith(suffix))
    if count < minimum:
        violations.append(
            f"required suffix {suffix!r}: found {count} member(s), need >= {minimum}"
        )

if violations:
    for item in violations:
        print(f"[FAIL] {item}", file=sys.stderr)
    print(f"[FAIL] wheel gate ({expect_source}) rejected {wheel_path}", file=sys.stderr)
    raise SystemExit(1)

print(f"[OK] wheel gate ({expect_source}) accepted {wheel_path} ({len(members)} members)")
PY

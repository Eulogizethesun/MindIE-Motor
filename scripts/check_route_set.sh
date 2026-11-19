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
# Route-set gate (A12): the Rust route set must be *exactly* the frozen Python set.
# Extra or missing routes are both failures; subset checks are not accepted.
#
#   bash scripts/check_route_set.sh --expect <expected.json> --actual <actual.json>
#
# Both files: {"routes": ["METHOD /path", ...]} (order-insensitive, duplicates rejected).
# Exit 0 = identical sets; 1 = mismatch; 2 = usage error.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

PYTHON_BIN="${PYTHON_BIN:-python3}"
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

EXPECT=""
ACTUAL=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --expect) EXPECT="${2:?--expect requires a file}"; shift 2 ;;
        --actual) ACTUAL="${2:?--actual requires a file}"; shift 2 ;;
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

if [[ -z "${EXPECT}" || -z "${ACTUAL}" ]]; then
    echo "usage: $0 --expect <expected.json> --actual <actual.json>" >&2
    exit 2
fi

"${PYTHON_BIN}" -I - "${EXPECT}" "${ACTUAL}" <<'PY'
import json
import sys


def load(path):
    with open(path, "r", encoding="utf-8") as handle:
        data = json.load(handle)
    routes = data["routes"]
    if not all(isinstance(item, str) for item in routes):
        raise SystemExit(f"[FAIL] {path}: routes must be strings")
    return list(routes)


expected = load(sys.argv[1])
actual = load(sys.argv[2])
expected_set = set(expected)
actual_set = set(actual)

problems = []
if len(expected_set) != len(expected):
    problems.append("expected route list contains duplicates")
if len(actual_set) != len(actual):
    problems.append("actual route list contains duplicates")

missing = sorted(expected_set - actual_set)
extra = sorted(actual_set - expected_set)
if missing:
    problems.append("missing routes: " + ", ".join(missing))
if extra:
    problems.append("extra routes: " + ", ".join(extra))

if problems:
    for problem in problems:
        print(f"[FAIL] {problem}", file=sys.stderr)
    raise SystemExit(1)
print(f"[OK] route sets identical ({len(expected_set)} routes)")
PY

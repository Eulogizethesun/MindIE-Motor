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
# Runtime provenance matrix reader (A8).
#
#   bash scripts/assert_runtime_matrix.sh --expect python
#   bash scripts/assert_runtime_matrix.sh --expect all-rust [--out out/runtime_provenance.json]
#   bash scripts/assert_runtime_matrix.sh --expect rust --component coordinator
#
# `python`    : every component and every Coordinator role row has actual=="python".
# `all-rust`  : every row has actual=="rust", degraded==false and a binary sha256.
# `rust`      : the selected component (--component) has actual=="rust" and no degradation.
#
# The file must carry the A8 schema: components.<name>.{actual,degraded,binary_sha256},
# coordinator.roles.{daemon,obs,mgmt,infer} and a `skips` array.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

PYTHON_BIN="${PYTHON_BIN:-}"
if [[ -z "${PYTHON_BIN}" ]]; then
    if command -v python3 >/dev/null 2>&1; then
        PYTHON_BIN="python3"
    else
        PYTHON_BIN="python"
    fi
fi

EXPECT=""
COMPONENT=""
OUT="out/runtime_provenance.json"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --expect)
            EXPECT="${2:?--expect requires python|rust|all-rust}"
            shift 2
            ;;
        --component)
            COMPONENT="${2:?--component requires a name}"
            shift 2
            ;;
        --out)
            OUT="${2:?--out requires a path}"
            shift 2
            ;;
        --help | -h)
            sed -n '11,25p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

if [[ -z "${EXPECT}" ]]; then
    echo "usage: $0 --expect python|rust|all-rust [--component NAME] [--out PATH]" >&2
    exit 2
fi

"${PYTHON_BIN}" -I - "${OUT}" "${EXPECT}" "${COMPONENT}" <<'PY'
import json
import sys

path, expect, component = sys.argv[1], sys.argv[2], sys.argv[3]
try:
    with open(path, "r", encoding="utf-8") as handle:
        data = json.load(handle)
except (OSError, json.JSONDecodeError) as exc:
    print(f"[FAIL] cannot read {path}: {exc}", file=sys.stderr)
    raise SystemExit(1)

errors = []
components = data.get("components")
if not isinstance(components, dict) or not components:
    errors.append("components must be a non-empty object")
    components = {}
if not isinstance(data.get("skips"), list):
    errors.append("skips must be an array")

REQUIRED = {"daemon", "obs", "mgmt", "infer"}


def check_row(where, row):
    if not isinstance(row, dict):
        errors.append(f"{where} must be an object")
        return
    for field in ("actual", "degraded", "binary_sha256"):
        if field not in row:
            errors.append(f"{where} is missing {field}")
    if row.get("actual") not in ("python", "rust"):
        errors.append(f"{where}.actual must be python|rust, got {row.get('actual')!r}")
    if not isinstance(row.get("degraded"), bool):
        errors.append(f"{where}.degraded must be a boolean")
    sha = row.get("binary_sha256")
    if sha is not None and (not isinstance(sha, str) or len(sha) != 64):
        errors.append(f"{where}.binary_sha256 must be null or a 64-char sha256")


def expected_row(where, row):
    if expect == "python":
        if row.get("actual") != "python":
            errors.append(f"{where}.actual is {row.get('actual')!r}, expected python")
    elif expect == "all-rust":
        if row.get("actual") != "rust" or row.get("degraded") is not False or not row.get("binary_sha256"):
            errors.append(f"{where} is not a clean rust row: {row}")
    elif expect == "rust":
        if component and where == component:
            if row.get("actual") != "rust" or row.get("degraded") is not False or not row.get("binary_sha256"):
                errors.append(f"{where} is not a clean rust row: {row}")
    else:
        errors.append(f"unknown --expect value {expect!r}")
        raise SystemExit(1)


for name, row in sorted(components.items()):
    check_row(f"components.{name}", row)
    if expect == "rust" and component and name != component:
        continue
    expected_row(f"components.{name}", row)

coordinator = components.get("coordinator")
if isinstance(coordinator, dict):
    roles = coordinator.get("roles")
    if not isinstance(roles, dict):
        errors.append("components.coordinator.roles is required (A8)")
        roles = {}
    missing = REQUIRED - set(roles)
    if missing:
        errors.append("components.coordinator.roles is missing: " + ", ".join(sorted(missing)))
    for role, row in sorted(roles.items()):
        check_row(f"components.coordinator.roles.{role}", row)
        if expect == "python":
            expected_row(f"components.coordinator.roles.{role}", row)
        elif expect == "all-rust" or (expect == "rust" and component == "coordinator"):
            expected_row(f"components.coordinator.roles.{role}", row)

if expect == "rust" and not component:
    errors.append("--expect rust requires --component NAME")

if errors:
    for message in errors:
        print(f"[FAIL] {message}", file=sys.stderr)
    raise SystemExit(1)
print(f"[OK] runtime matrix ({path}) satisfies --expect {expect}")
PY

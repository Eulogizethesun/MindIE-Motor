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
# Cutover gate: no importable `motor` package/module on any sys.path root (A13).
# A `motor/` directory under any sys.path root makes `import motor` succeed as a
# namespace package even after site-packages is cleaned — that is the worst failure mode.
#
#   bash scripts/check_no_importable_motor.sh --python python3
#   bash scripts/check_no_importable_motor.sh --root /opt/motor --root /usr/local/lib/python3.11
#
# Exit 0 = no importable motor under any scanned root; 1 = found; 2 = usage error.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

PYTHON_BIN="${PYTHON_BIN:-python3}"
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

SCAN_PYTHON=""
ROOTS=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --python) SCAN_PYTHON="${2:?--python requires an interpreter}"; shift 2 ;;
        --root) ROOTS+=("${2:?--root requires a directory}"); shift 2 ;;
        --help | -h)
            sed -n '11,22p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

if [[ -z "${SCAN_PYTHON}" && ${#ROOTS[@]} -eq 0 ]]; then
    echo "usage: $0 [--python <interpreter>] [--root <dir> ...]" >&2
    exit 2
fi

args=()
[[ -n "${SCAN_PYTHON}" ]] && args+=(--python "${SCAN_PYTHON}")
for root in "${ROOTS[@]}"; do
    args+=(--root "${root}")
done

"${PYTHON_BIN}" -I - "${args[@]}" <<'PY'
import json
import os
import subprocess
import sys

roots = []
scan_python = None
i = 0
while i < len(sys.argv):
    arg = sys.argv[i]
    if arg == "--python":
        scan_python = sys.argv[i + 1]
        i += 2
    elif arg == "--root":
        roots.append(sys.argv[i + 1])
        i += 2
    else:
        raise SystemExit(f"unknown argument: {arg}")

if scan_python:
    probe = "import json,sys; print(json.dumps(sys.path))"
    out = subprocess.check_output([scan_python, "-c", probe], text=True)
    roots.extend(json.loads(out))

hits = []
checked = 0
for root in roots:
    if not root or not os.path.isdir(root):
        continue
    checked += 1
    for candidate in (os.path.join(root, "motor"), os.path.join(root, "motor.py")):
        if os.path.exists(candidate):
            hits.append(candidate)

if hits:
    for hit in hits:
        print(f"[FAIL] importable motor found: {hit}", file=sys.stderr)
    raise SystemExit(1)
print(f"[OK] no importable motor on {checked} sys.path root(s)")
PY

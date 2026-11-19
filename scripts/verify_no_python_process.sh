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
# Evidence for "no Motor-owned Python process" (A18).
#
#   bash scripts/verify_no_python_process.sh --allowlist capabilities/python-exempt.txt \
#        --duration 60 --strict [--out out/no-python-process.json] [--require-motor-binary]
#
# Report-only by default; `--strict` turns any unlisted `python*` process into a failure.
# Sampling is 10 Hz for `--duration` seconds over the whole process table; a single
# instantaneous sample is not evidence.
#
# `--process-list <file>` is a test-only input source (JSON-lines process snapshots)
# used by scripts/acceptance_selftest.sh. It replaces the process table, not the check.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

PYTHON_BIN="${PYTHON_BIN:-python3}"
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

ALLOWLIST=""
DURATION="0"
STRICT="false"
OUT=""
REQUIRE_MOTOR_BINARY="false"
PROCESS_LIST=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --allowlist) ALLOWLIST="${2:?--allowlist requires a file}"; shift 2 ;;
        --duration) DURATION="${2:?--duration requires seconds}"; shift 2 ;;
        --strict) STRICT="true"; shift ;;
        --out) OUT="${2:?--out requires a file}"; shift 2 ;;
        --require-motor-binary) REQUIRE_MOTOR_BINARY="true"; shift ;;
        --process-list) PROCESS_LIST="${2:?--process-list requires a file}"; shift 2 ;;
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

"${PYTHON_BIN}" -I - "${ALLOWLIST}" "${DURATION}" "${STRICT}" "${OUT}" \
    "${REQUIRE_MOTOR_BINARY}" "${PROCESS_LIST}" <<'PY'
import glob
import csv
import json
import os
import re
import subprocess
import sys
import time

allowlist_path, duration_s, strict_s, out_path, require_motor_s, process_list = sys.argv[1:7]
duration = float(duration_s)
strict = strict_s == "true"
require_motor = require_motor_s == "true"
PYTHON_RE = re.compile(r"^python(\d+(\.\d+)*)?([.-].*)?(\.exe)?$")

allow = []
if allowlist_path:
    with open(allowlist_path, "r", encoding="utf-8") as handle:
        for line in handle:
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            allow.append(json.loads(line))
else:
    allow = []

def load_processes():
    """Return (entries, available). Available=False means the process table could not be read;
    a strict gate must fail instead of passing on an unreadable table (0 processes is not evidence)."""
    if process_list:
        entries = []
        with open(process_list, "r", encoding="utf-8") as handle:
            for line in handle:
                line = line.strip()
                if line:
                    entries.append(json.loads(line))
        return entries, True
    entries = []
    if os.path.isdir("/proc"):
        for pid_dir in glob.glob("/proc/[0-9]*"):
            pid = int(os.path.basename(pid_dir))
            try:
                with open(os.path.join(pid_dir, "comm"), "r", encoding="utf-8") as handle:
                    comm = handle.read().strip()
                with open(os.path.join(pid_dir, "cmdline"), "rb") as handle:
                    raw = handle.read()
            except OSError:
                continue
            argv = [part.decode("utf-8", "replace") for part in raw.split(b"\0") if part]
            if not argv:
                argv = [comm]
            exe = None
            try:
                exe = os.readlink(os.path.join(pid_dir, "exe"))
            except OSError:
                pass
            entries.append({"pid": pid, "comm": comm, "argv": argv, "exe": exe})
        return entries, True
    if os.name == "nt":
        try:
            out = subprocess.check_output(
                ["tasklist", "/fo", "csv", "/nh"], text=True, stderr=subprocess.DEVNULL
            )
        except (OSError, subprocess.CalledProcessError):
            return [], False
        for line in out.splitlines():
            parts = next(csv.reader([line])) if line.strip() else []
            if len(parts) < 2:
                continue
            try:
                pid = int(parts[1])
            except ValueError:
                continue
            entries.append({"pid": pid, "comm": parts[0], "argv": [parts[0]], "exe": None})
        return entries, True
    try:
        out = subprocess.check_output(["ps", "-eo", "pid=,comm=,args="], text=True)
    except (OSError, subprocess.CalledProcessError):
        return [], False
    for line in out.splitlines():
        parts = line.strip().split(None, 2)
        if len(parts) < 3:
            continue
        pid, comm, args = parts
        entries.append({"pid": int(pid), "comm": comm, "argv": args.split(), "exe": None})
    return entries, True

def is_allowlisted(argv):
    return any(argv == entry for entry in allow)

def is_python(proc):
    comm = proc.get("comm") or ""
    argv0 = (proc.get("argv") or [""])[0]
    return bool(PYTHON_RE.match(comm)) or bool(PYTHON_RE.match(os.path.basename(argv0)))

def is_motor_binary(proc):
    exe = proc.get("exe") or ""
    if os.path.basename(exe).startswith("motor-"):
        return True
    return any(os.path.basename(arg).startswith("motor-") for arg in (proc.get("argv") or [])[:1])

unlisted = {}
samples = 0
motor_binaries = 0
motor_binary_pids = set()
own_pid = os.getpid()
table_available = True
deadline = time.monotonic() + duration
while True:
    procs, available = load_processes()
    table_available = table_available and available
    samples += 1
    for proc in procs:
        # The sampler itself is a python process and would otherwise make
        # `--strict` unsatisfiable.
        if proc.get("pid") == own_pid:
            continue
        if is_motor_binary(proc):
            motor_binaries += 1
            motor_binary_pids.add(proc.get("pid"))
        if not is_python(proc):
            continue
        argv = proc.get("argv") or []
        if is_allowlisted(argv):
            continue
        key = json.dumps(argv)
        unlisted.setdefault(key, {"pid": proc.get("pid"), "comm": proc.get("comm"), "argv": argv})
    if time.monotonic() >= deadline:
        break
    time.sleep(0.1)

report = {
    "samples": samples,
    "duration_seconds": duration,
    "process_table_available": table_available,
    "allowlist_entries": len(allow),
    "unlisted_python_processes": list(unlisted.values()),
    "motor_binary_observations": motor_binaries,
    "motor_binary_pids": sorted(pid for pid in motor_binary_pids if pid is not None),
    "strict": strict,
    "require_motor_binary": require_motor,
    "ok": table_available and not unlisted and (motor_binaries > 0 or not require_motor),
}
if out_path:
    os.makedirs(os.path.dirname(out_path) or ".", exist_ok=True)
    with open(out_path, "w", encoding="utf-8") as handle:
        json.dump(report, handle, indent=2, ensure_ascii=False)
        handle.write("\n")

print(json.dumps(report, indent=2, ensure_ascii=False))
# p22 (PLAN §p22 细节): this script is the named producer for
# `p22-no-python-process`. The marker encodes the two switches the id depends
# on; a report that was not sampled under `--strict --require-motor-binary`
# must not satisfy the marker.
if report["ok"] and strict and require_motor:
    print("P22_NO_PYTHON_PROCESS=ok:strict=1:require_motor=1")
if not table_available:
    print("[FAIL] process table could not be read; an unreadable table is not evidence", file=sys.stderr)
    raise SystemExit(2)
if strict and unlisted:
    print("[FAIL] unlisted python process(es) observed", file=sys.stderr)
    raise SystemExit(1)
if require_motor and motor_binaries == 0:
    print("[FAIL] no Motor binary process observed (0 processes cannot pass)", file=sys.stderr)
    raise SystemExit(1)
PY

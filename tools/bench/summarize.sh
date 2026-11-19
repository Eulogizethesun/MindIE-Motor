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
# p21 performance aggregator (PLAN §性能阈值 / §p21 细节): the *only* writer of
# `out/perf-summary.json`. The p21 gate reads that file and never the raw runs.
#
#   bash tools/bench/summarize.sh \
#       --python-run out/bench-python-a.json --python-run out/bench-python-b.json \
#       --rust-run out/bench-rust.json --out out/perf-summary.json
#
# Two independent Python runs provide the py-vs-py noise ratio
# (`max(p99) / min(p99)`; > --noise-max ⇒ `status=INVALID`, the gate exits 1 and
# the round's performance conclusion is void). `loadgen_saturated` is true when
# any run reports it or when the aggregated achieved rate is below `--floor`.
#
# Units: p99 values are milliseconds; `output_tok_s` is completion tokens per
# second; `achieved_rps` is completed requests per second.
#
#   bash tools/bench/summarize.sh --selftest

set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${ROOT}" || exit 1

PYTHON_BIN="${PYTHON_BIN:-python3}"
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

PYTHON_RUNS=()
RUST_RUN=""
OUT="out/perf-summary.json"
FLOOR="49"
NOISE_MAX="1.02"
SELFTEST=0
CHECK=0

usage() {
    sed -n '20,32p' "${BASH_SOURCE[0]}" >&2
    exit 2
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --python-run) PYTHON_RUNS+=("${2:-}"); shift 2 ;;
        --rust-run) RUST_RUN="${2:-}"; shift 2 ;;
        --out) OUT="${2:-}"; shift 2 ;;
        --floor) FLOOR="${2:-}"; shift 2 ;;
        --noise-max) NOISE_MAX="${2:-}"; shift 2 ;;
        --check) CHECK=1; shift ;;
        --selftest) SELFTEST=1; shift ;;
        --help | -h) usage ;;
        *) echo "tools/bench/summarize.sh: unknown argument $1" >&2; exit 2 ;;
    esac
done

summarize() {
    "${PYTHON_BIN}" -I - "$@" <<'PY'
import hashlib
import json
import os
import socket
import statistics
import subprocess
import sys
from datetime import datetime, timezone


def main(argv):
    python_runs = []
    rust_runs = []
    out_path = "out/perf-summary.json"
    floor = 49.0
    noise_max = 1.02
    check_mode = False
    index = 0
    while index < len(argv):
        flag = argv[index]
        if flag == "--check":
            check_mode = True
            index += 1
            continue
        value = argv[index + 1]
        if flag == "--python-run":
            python_runs.append(value)
        elif flag == "--rust-run":
            rust_runs.append(value)
        elif flag == "--out":
            out_path = value
        elif flag == "--floor":
            floor = float(value)
        elif flag == "--noise-max":
            noise_max = float(value)
        else:
            raise SystemExit("[FAIL] unknown summarize argument %r" % flag)
        index += 2

    if len(python_runs) != 2:
        raise SystemExit("[FAIL] exactly two --python-run files are required (py-vs-py noise)")
    if len(rust_runs) != 1:
        raise SystemExit("[FAIL] exactly one --rust-run file is required")

    def load(path, runtime):
        with open(path, encoding="utf-8") as handle:
            document = json.load(handle)
        if int(document.get("schema", 0)) != 1:
            raise SystemExit("[FAIL] %s: unexpected schema" % path)
        if document.get("runtime") != runtime:
            raise SystemExit("[FAIL] %s: runtime %r != %r" % (path, document.get("runtime"), runtime))
        if document.get("take") != "median":
            raise SystemExit("[FAIL] %s: raw runs must be aggregated with --take median" % path)
        taken = document.get("taken") or {}
        for key in ("e2e_p99_ms", "internal_op_p99_ms", "output_tok_s", "achieved_rps"):
            if key not in taken:
                raise SystemExit("[FAIL] %s: taken.%s missing" % (path, key))
            if float(taken[key]) <= 0:
                raise SystemExit("[FAIL] %s: taken.%s must be positive" % (path, key))
        if int(taken.get("errors", 0)) != 0:
            raise SystemExit("[FAIL] %s: %d request errors; a failed measurement cannot be summarized" % (path, taken["errors"]))
        return document

    python = [load(path, "python") for path in python_runs]
    rust = load(rust_runs[0], "rust")
    targets = {float(item["target_rps"]) for item in python + [rust]}
    if len(targets) != 1:
        raise SystemExit("[FAIL] target_rps differs across runs: %r" % sorted(targets))

    python_p99 = [float(item["taken"]["e2e_p99_ms"]) for item in python]
    ratio = max(python_p99) / min(python_p99)

    def median_of_runs(key):
        return float(statistics.median([float(item["taken"][key]) for item in python]))

    saturated = any(bool(item["taken"].get("loadgen_saturated")) for item in python + [rust])
    saturated = saturated or any(float(item["taken"]["achieved_rps"]) < floor for item in python + [rust])

    python_median = {
        "e2e_p99": round(median_of_runs("e2e_p99_ms"), 6),
        "internal_op_p99": round(median_of_runs("internal_op_p99_ms"), 6),
        "output_tok_s": round(median_of_runs("output_tok_s"), 6),
        "achieved_rps": round(median_of_runs("achieved_rps"), 6),
    }
    rust_median = {
        "e2e_p99": round(float(rust["taken"]["e2e_p99_ms"]), 6),
        "internal_op_p99": round(float(rust["taken"]["internal_op_p99_ms"]), 6),
        "output_tok_s": round(float(rust["taken"]["output_tok_s"]), 6),
        "achieved_rps": round(float(rust["taken"]["achieved_rps"]), 6),
    }

    def repeat_ratio(document):
        values = [float(item["e2e_p99_ms"]) for item in document.get("repeats") or []]
        if len(values) < 2:
            return 1.0
        return max(values) / min(values)

    repeat_p99_ratio = round(
        max(repeat_ratio(item) for item in python + [rust]), 6
    )
    targets = {float(item["target_rps"]) for item in python + [rust]}
    target_rps = targets.pop()
    checks = {
        "target_rps_50": abs(target_rps - 50.0) < 1e-9,
        "noise_ok": ratio <= noise_max,
        "loadgen_ok": not saturated,
        "floor_ok": python_median["achieved_rps"] >= floor
        and rust_median["achieved_rps"] >= floor,
        "p99_ok": rust_median["e2e_p99"] <= python_median["e2e_p99"] * 1.05
        or rust_median["e2e_p99"] - python_median["e2e_p99"] <= 50.0,
        "internal_ok": rust_median["internal_op_p99"] - python_median["internal_op_p99"] <= 5.0,
        "tok_ok": rust_median["output_tok_s"] >= python_median["output_tok_s"] * 0.95,
    }
    noise_ok = checks["noise_ok"]
    if noise_ok:
        status = "PASS" if all(checks.values()) else "FAILED"
    else:
        status = "INVALID"

    def inputs():
        rows = []
        for path in python_runs + rust_runs:
            digest = hashlib.sha256(open(path, "rb").read()).hexdigest()
            rows.append({"path": path, "sha256": digest})
        return rows

    def git(*args):
        try:
            result = subprocess.run(
                ["git"] + list(args),
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                check=False,
            )
        except OSError:
            return ""
        return result.stdout.decode("utf-8", "replace").strip()

    head = git("rev-parse", "HEAD")
    subject = git("log", "-1", "--format=%s")
    if subject.startswith("rb-gate-sync "):
        source_head = git("rev-parse", "HEAD^")
        snapshot_sha = head
        snapshot_tree = git("rev-parse", "HEAD^{tree}")
    else:
        source_head = head
        snapshot_sha = head
        snapshot_tree = git("rev-parse", "HEAD^{tree}")

    inputs_rows = inputs()
    summary = {
        "noise": {
            "py_vs_py_p99_ratio": round(ratio, 6),
            "repeat_p99_ratio": repeat_p99_ratio,
            "loadgen_saturated": saturated,
        },
        "python": python_median,
        "rust": rust_median,
        "checks": checks,
        "provenance": {
            "runner": os.environ.get("P21_RUNNER") or socket.gethostname(),
            "source_head": source_head,
            "snapshot_sha": snapshot_sha,
            "snapshot_tree": snapshot_tree,
            "argv": os.environ.get("P21_SUMMARIZE_ARGV", "").split(),
            "inputs": inputs_rows,
        },
        "status": status,
        "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    }
    with open(out_path, "w", encoding="utf-8", newline="\n") as handle:
        json.dump(summary, handle, indent=2, sort_keys=True)
        handle.write("\n")
    print(
        "PERF_SUMMARY status=%s noise_ratio=%.4f saturated=%s py_p99=%.3f rs_p99=%.3f"
        % (
            status,
            summary["noise"]["py_vs_py_p99_ratio"],
            str(saturated).lower(),
            python_median["e2e_p99"],
            rust_median["e2e_p99"],
        )
    )
    print("P21_RPS=%.2f" % min(python_median["achieved_rps"], rust_median["achieved_rps"]))
    if check_mode:
        if status == "INVALID":
            print("P21_PERF=invalid")
        elif status == "PASS":
            print("P21_PERF=ok")
        else:
            failed = [key for key, value in checks.items() if not value]
            print("P21_PERF_FAILED_CHECKS=%s" % ",".join(failed))
            print("P21_PERF=failed")
    return 0 if status == "PASS" else 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
PY
}

if [ "${SELFTEST}" -eq 1 ]; then
    status=0
    tmp="$(mktemp -d)"
    write_run() {
        "${PYTHON_BIN}" -I - "$1" "$2" "$3" "$4" "$5" "$6" <<'PY'
import json
import sys

path, runtime, p99, internal, tok, achieved = sys.argv[1:7]
document = {
    "schema": 1,
    "runtime": runtime,
    "take": "median",
    "repeat": 1,
    "target_rps": 50.0,
    "taken": {
        "e2e_p99_ms": float(p99),
        "internal_op_p99_ms": float(internal),
        "output_tok_s": float(tok),
        "achieved_rps": float(achieved),
        "loadgen_saturated": float(achieved) < 49.0,
        "errors": 0,
    },
}
with open(path, "w", encoding="utf-8") as handle:
    json.dump(document, handle)
PY
    }
    write_run "${tmp}/py-a.json" python 10.0 2.0 100.0 50.0
    write_run "${tmp}/py-b.json" python 10.2 2.1 99.0 50.0
    write_run "${tmp}/rs.json" rust 9.0 1.8 110.0 50.0
    write_run "${tmp}/noise.json" python 11.0 2.0 100.0 50.0
    write_run "${tmp}/slow.json" rust 9.0 1.8 110.0 40.0

    # 1) noise ratio exactly at the bound is still PASS.
    if ! summarize --python-run "${tmp}/py-a.json" --python-run "${tmp}/py-b.json" \
        --rust-run "${tmp}/rs.json" --out "${tmp}/pass.json" >/dev/null 2>&1; then
        echo "[FAIL] selftest: PASS case rejected" >&2
        status=1
    fi
    "${PYTHON_BIN}" -I - "${tmp}/pass.json" <<'PY' || status=1
import json
import sys

d = json.load(open(sys.argv[1], encoding="utf-8"))
assert d["status"] == "PASS", d["status"]
assert abs(d["noise"]["py_vs_py_p99_ratio"] - 1.02) < 1e-9, d["noise"]
assert d["noise"]["loadgen_saturated"] is False
assert abs(d["python"]["e2e_p99"] - 10.1) < 1e-9, d["python"]
assert d["rust"]["e2e_p99"] == 9.0
PY

    # 2) noise above the bound is INVALID and returns 1.
    if summarize --python-run "${tmp}/py-a.json" --python-run "${tmp}/noise.json" \
        --rust-run "${tmp}/rs.json" --out "${tmp}/invalid.json" >/dev/null 2>&1; then
        echo "[FAIL] selftest: INVALID case returned 0" >&2
        status=1
    fi
    "${PYTHON_BIN}" -I - "${tmp}/invalid.json" <<'PY' || status=1
import json
import sys

d = json.load(open(sys.argv[1], encoding="utf-8"))
assert d["status"] == "INVALID", d["status"]
assert abs(d["noise"]["py_vs_py_p99_ratio"] - 1.1) < 1e-9, d["noise"]
PY

    # 3) below-floor rate fails `loadgen_ok` (status FAILED, never INVALID).
    if summarize --python-run "${tmp}/py-a.json" --python-run "${tmp}/py-b.json" \
        --rust-run "${tmp}/slow.json" --out "${tmp}/saturated.json" >/dev/null 2>&1; then
        echo "[FAIL] selftest: saturated case accepted" >&2
        status=1
    fi
    "${PYTHON_BIN}" -I - "${tmp}/saturated.json" <<'PY' || status=1
import json
import sys

d = json.load(open(sys.argv[1], encoding="utf-8"))
assert d["noise"]["loadgen_saturated"] is True, d["noise"]
assert d["checks"]["loadgen_ok"] is False, d["checks"]
assert d["status"] == "FAILED", d["status"]
PY

    # 4) one Python run only is a tool error.
    if summarize --python-run "${tmp}/py-a.json" --rust-run "${tmp}/rs.json" \
        --out "${tmp}/bad.json" >/dev/null 2>&1; then
        echo "[FAIL] selftest: single python run accepted" >&2
        status=1
    fi
    # 5) mismatched target rate is a tool error.
    "${PYTHON_BIN}" -I - "${tmp}/py-b.json" <<'PY'
import json
import sys
path = sys.argv[1]
document = json.load(open(path, encoding="utf-8"))
document["target_rps"] = 60.0
json.dump(document, open(path, "w", encoding="utf-8"))
PY
    if summarize --python-run "${tmp}/py-a.json" --python-run "${tmp}/py-b.json" \
        --rust-run "${tmp}/rs.json" --out "${tmp}/bad2.json" >/dev/null 2>&1; then
        echo "[FAIL] selftest: mismatched target_rps accepted" >&2
        status=1
    fi
    rm -rf "${tmp}"
    if [ "${status}" -eq 0 ]; then
        echo "SUMMARIZE_SELFTEST_RC=0"
    fi
    exit "${status}"
fi

if [ "${#PYTHON_RUNS[@]}" -ne 2 ] || [ -z "${RUST_RUN}" ]; then
    echo "tools/bench/summarize.sh: exactly two --python-run and one --rust-run are required" >&2
    exit 2
fi

check_flag=""
if [ "${CHECK}" -eq 1 ]; then
    check_flag="--check"
fi
export P21_SUMMARIZE_ARGV="tools/bench/summarize.sh ${check_flag} --out ${OUT}"
summarize --python-run "${PYTHON_RUNS[0]}" --python-run "${PYTHON_RUNS[1]}" \
    --rust-run "${RUST_RUN}" --out "${OUT}" --floor "${FLOOR}" --noise-max "${NOISE_MAX}" \
    ${check_flag}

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
# p21 fake-engine performance driver (PLAN §性能阈值 / §p21 细节; A-24).
#
# One measured run of one runtime:
#   bash tools/bench/run.sh --runtime python --out out/bench-python.json
#   bash tools/bench/run.sh --runtime rust   --out out/bench-rust.json
#
# Both runtimes serve the same frozen topology through the coordinator inference
# port; a local fake engine answers the engine leg. The raw result feeds
# `tools/bench/summarize.sh`, which is the *only* writer of
# `out/perf-summary.json` (the gate never reads the raw files directly).
#
# Linux-only: the Rust stack needs the Unix scheduler transport and POSIX
# process groups. Use the gate machine:
#   bash workflow/linux-gate.sh --exec tools/bench/run.sh --runtime rust ...
#
# Arguments:
#   --runtime python|rust   stack under test (required)
#   --duration SECONDS      measurement window (default 5)
#   --warmup SECONDS        discarded warmup window (default 2)
#   --rps N                 target request rate (default 50)
#   --repeat N              number of measured runs (default 3)
#   --take median           aggregation across repeats (only `median`)
#   --internal-count N      `GET /v1/models` samples (default 100)
#   --out PATH              raw result JSON (default out/bench-<runtime>.json)
#   --selftest              argument/median self-check, no stack started
#   --keep                  keep the temporary workdir (logs) after the run
#   --smoke                 p0 harness smoke only (no measurement; kept for A-24)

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

RUNTIME=""
DURATION="5"
WARMUP="2"
RPS="50"
REPEAT="3"
TAKE="median"
INTERNAL_COUNT="100"
OUT=""
SELFTEST=0
KEEP=0
SMOKE=0

usage() {
    sed -n '25,44p' "${BASH_SOURCE[0]}" >&2
    exit 2
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --runtime) RUNTIME="${2:-}"; shift 2 ;;
        --duration) DURATION="${2:-}"; shift 2 ;;
        --warmup) WARMUP="${2:-}"; shift 2 ;;
        --rps) RPS="${2:-}"; shift 2 ;;
        --repeat) REPEAT="${2:-}"; shift 2 ;;
        --take) TAKE="${2:-}"; shift 2 ;;
        --internal-count) INTERNAL_COUNT="${2:-}"; shift 2 ;;
        --out) OUT="${2:-}"; shift 2 ;;
        --selftest) SELFTEST=1; shift ;;
        --keep) KEEP=1; shift ;;
        --smoke) SMOKE=1; shift ;;
        --help | -h) usage ;;
        *) echo "tools/bench/run.sh: unknown argument $1" >&2; exit 2 ;;
    esac
done

take_median() {
    # $1 = raw result dir containing run*.json; $2 = output path
    "${PYTHON_BIN}" -I - "$1" "$2" "${RUNTIME}" "${DURATION}" "${WARMUP}" "${RPS}" "${TAKE}" <<'PY'
import glob
import json
import os
import statistics
import sys
from datetime import datetime, timezone

runs_dir, out_path, runtime, duration, warmup, rps, take = sys.argv[1:8]
if take != "median":
    raise SystemExit("[FAIL] --take supports only `median`")
paths = sorted(glob.glob(os.path.join(runs_dir, "run*.json")))
if not paths:
    raise SystemExit("[FAIL] no raw run results under %s" % runs_dir)
repeats = []
for path in paths:
    with open(path, encoding="utf-8") as handle:
        document = json.load(handle)
    if int(document.get("schema", 0)) != 1:
        raise SystemExit("[FAIL] %s: unexpected schema" % path)
    if float(document.get("target_rps", -1)) != float(rps):
        raise SystemExit("[FAIL] %s: target_rps mismatch" % path)
    repeats.append(document)

def median(values):
    return float(statistics.median(values))

taken = {
    "e2e_p99_ms": median([item["e2e"]["p99_ms"] for item in repeats]),
    "internal_op_p99_ms": median([item["internal"]["p99_ms"] for item in repeats]),
    "output_tok_s": median([item["output_tok_s"] for item in repeats]),
    "achieved_rps": median([item["e2e"]["achieved_rps"] for item in repeats]),
    "loadgen_saturated": any(bool(item.get("loadgen_saturated")) for item in repeats)
    or median([item["e2e"]["achieved_rps"] for item in repeats]) < float(rps) * 0.98,
    "errors": sum(int(item["e2e"]["errors"]) + int(item["internal"]["errors"]) for item in repeats),
}
report = {
    "schema": 1,
    "runtime": runtime,
    "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "target_rps": float(rps),
    "duration_s": float(duration),
    "warmup_s": float(warmup),
    "take": take,
    "repeat": len(repeats),
    "repeats": [
        {
            "e2e_p99_ms": item["e2e"]["p99_ms"],
            "internal_op_p99_ms": item["internal"]["p99_ms"],
            "output_tok_s": item["output_tok_s"],
            "achieved_rps": item["e2e"]["achieved_rps"],
            "loadgen_saturated": item["loadgen_saturated"],
            "errors": item["e2e"]["errors"] + item["internal"]["errors"],
        }
        for item in repeats
    ],
    "taken": taken,
}
with open(out_path, "w", encoding="utf-8", newline="\n") as handle:
    json.dump(report, handle, indent=2, sort_keys=True)
    handle.write("\n")
print(
    "BENCH runtime=%s p99=%.3fms internal_p99=%.3fms rps=%.2f tok/s=%.2f saturated=%s errors=%d"
    % (
        runtime,
        taken["e2e_p99_ms"],
        taken["internal_op_p99_ms"],
        taken["achieved_rps"],
        taken["output_tok_s"],
        str(taken["loadgen_saturated"]).lower(),
        taken["errors"],
    )
)
PY
}

if [ "${SMOKE}" -eq 1 ]; then
    # p0 harness smoke (A-24): unchanged contract, no uncalibrated numbers.
    "${PYTHON_BIN}" -I - out/bench-smoke.json <<'PY'
import json
import sys

report = {
    "mode": "smoke",
    "ok": True,
    "note": "p0 harness smoke only; dual-threshold measurement is p21 (A15/G)",
}
with open(sys.argv[1], "w", encoding="utf-8", newline="\n") as handle:
    json.dump(report, handle, indent=2)
    handle.write("\n")
print(json.dumps(report))
PY
    echo "[OK] bench smoke"
    exit 0
fi

if [ "${SELFTEST}" -eq 1 ]; then
    status=0
    for args in "--runtime bogus" "--take p90" "--runtime python --duration 0" "--runtime python --rps 0"; do
        # shellcheck disable=SC2086
        if bash "${BASH_SOURCE[0]}" ${args} >/dev/null 2>&1; then
            echo "[FAIL] selftest: invalid args accepted: ${args}" >&2
            status=1
        fi
    done
    tmp="$(mktemp -d)"
    "${PYTHON_BIN}" -I - "${tmp}" <<'PY'
import json
import os
import sys

directory = sys.argv[1]
for index, values in enumerate(((1.0, 2.0, 3.0), (2.0, 4.0, 6.0), (100.0, 200.0, 300.0))):
    document = {
        "schema": 1,
        "target_rps": 50,
        "e2e": {"p99_ms": values[0], "achieved_rps": 50.0, "errors": 0},
        "internal": {"p99_ms": values[1], "errors": 0},
        "output_tok_s": values[2],
        "loadgen_saturated": False,
    }
    with open(os.path.join(directory, "run%d.json" % index), "w", encoding="utf-8") as handle:
        json.dump(document, handle)
PY
    if ! RUNTIME=python DURATION=5 WARMUP=2 RPS=50 TAKE=median \
        take_median "${tmp}" "${tmp}/taken.json" >/dev/null 2>&1; then
        echo "[FAIL] selftest: median aggregation failed" >&2
        status=1
    fi
    if [ -f "${tmp}/taken.json" ]; then
        "${PYTHON_BIN}" -I - "${tmp}/taken.json" <<'PY' || status=1
import json
import sys

document = json.load(open(sys.argv[1], encoding="utf-8"))
taken = document["taken"]
expected = {"e2e_p99_ms": 2.0, "internal_op_p99_ms": 4.0, "output_tok_s": 6.0, "achieved_rps": 50.0}
for key, value in expected.items():
    if abs(float(taken[key]) - value) > 1e-9:
        raise SystemExit("[FAIL] selftest: %s=%r != %r" % (key, taken[key], value))
if taken["loadgen_saturated"] is not False:
    raise SystemExit("[FAIL] selftest: loadgen_saturated must be false")
PY
    else
        echo "[FAIL] selftest: median output missing" >&2
        status=1
    fi
    rm -rf "${tmp}"
    if [ "${status}" -eq 0 ]; then
        echo "RUN_SELFTEST_RC=0"
    fi
    exit "${status}"
fi

case "${RUNTIME}" in
    python | rust) ;;
    *) echo "tools/bench/run.sh: --runtime must be python or rust" >&2; exit 2 ;;
esac
case "${TAKE}" in
    median) ;;
    *) echo "tools/bench/run.sh: --take supports only median" >&2; exit 2 ;;
esac
"${PYTHON_BIN}" -I -c "
import sys
duration=float('${DURATION}'); warmup=float('${WARMUP}'); rps=float('${RPS}')
repeat=int('${REPEAT}'); internal=int('${INTERNAL_COUNT}')
sys.exit(0 if duration>0 and warmup>=0 and rps>0 and repeat>=1 and internal>=1 else 2)
" || { echo "tools/bench/run.sh: invalid duration/warmup/rps/repeat/internal-count" >&2; exit 2; }

if [ "$(uname -s)" != "Linux" ]; then
    echo "tools/bench/run.sh: the Unix scheduler transport and POSIX process groups require Linux (gate machine)" >&2
    exit 2
fi
[ -n "${OUT}" ] || OUT="out/bench-${RUNTIME}.json"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/motor-bench.XXXXXX")"
export TMPDIR="${WORK}/tmp"
mkdir -p "${TMPDIR}"
ENGINE_PREFILL_LOG="${WORK}/engine-prefill.log"
ENGINE_DECODE_LOG="${WORK}/engine-decode.log"
STACK_LOG="${WORK}/stack.log"
SCHED_LOG="${WORK}/scheduler.log"

stack_pid=""
engine_pid=""
prefill_pid=""
decode_pid=""
scheduler_pid=""

cleanup() {
    if [ -n "${stack_pid}" ]; then
        kill -TERM -- "-${stack_pid}" 2>/dev/null || kill -TERM "${stack_pid}" 2>/dev/null || true
        sleep 1
        kill -KILL -- "-${stack_pid}" 2>/dev/null || true
    fi
    for pid in "${scheduler_pid}" "${prefill_pid}" "${decode_pid}" "${engine_pid}"; do
        [ -n "${pid}" ] && kill -TERM "${pid}" 2>/dev/null || true
    done
    for pid in "${scheduler_pid}" "${prefill_pid}" "${decode_pid}" "${engine_pid}"; do
        [ -n "${pid}" ] && kill -KILL "${pid}" 2>/dev/null || true
    done
    if [ "${MOTOR_BENCH_KEEP:-0}" = "1" ] || [ "${KEEP}" = "1" ]; then
        echo "bench workdir kept: ${WORK}" >&2
    else
        rm -rf "${WORK}"
    fi
}
trap cleanup EXIT

fail() {
    echo "BENCH_ERROR=$1" >&2
    for log in "${STACK_LOG}" "${SCHED_LOG}" "${ENGINE_PREFILL_LOG}" "${ENGINE_DECODE_LOG}" "${WORK}/build.log"; do
        if [ -f "${log}" ]; then
            echo "--- ${log} ---" >&2
            tail -n 30 "${log}" >&2
        fi
    done
    exit 1
}

free_port() {
    "${PYTHON_BIN}" -I - <<'PY'
import socket
with socket.socket() as sock:
    sock.bind(("127.0.0.1", 0))
    print(sock.getsockname()[1])
PY
}

INFER_PORT="$(free_port)" || fail free-port
MGMT_PORT="$(free_port)" || fail free-port
PREFILL_PORT="$(free_port)" || fail free-port
DECODE_PORT="$(free_port)" || fail free-port
METASERVER_PORT="$(free_port)" || fail free-port
MODEL="motor-p21-bench"

# --- fake engine -------------------------------------------------------------
start_engine() {
    local port="$1" log="$2"
    "${PYTHON_BIN}" -I - "${port}" "${MODEL}" >"${log}" 2>&1 <<'PY' &
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

port = int(sys.argv[1])
model = sys.argv[2]
tokens = 8


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def _reply(self, body: bytes):
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        # The reference membership probe health-checks every DP with GET
        # /v1/models and expects the frozen model in the OpenAI list shape.
        if self.path.split("?")[0] == "/v1/models":
            body = json.dumps(
                {
                    "object": "list",
                    "data": [{"id": model, "object": "model", "created": 0, "owned_by": "motor"}],
                }
            ).encode()
        else:
            body = b"{}"
        self._reply(body)

    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        self.rfile.read(length)
        body = json.dumps(
            {
                "id": "chatcmpl-p21-bench",
                "object": "chat.completion",
                "created": 0,
                "model": model,
                "choices": [
                    {
                        "index": 0,
                        "message": {"role": "assistant", "content": "OK"},
                        "finish_reason": "stop",
                    }
                ],
                "usage": {"prompt_tokens": 1, "completion_tokens": tokens, "total_tokens": tokens + 1},
            }
        ).encode()
        self._reply(body)

    def log_message(self, *_args):
        return


ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
PY
    engine_pid=$!
}

start_engine "${PREFILL_PORT}" "${ENGINE_PREFILL_LOG}"
prefill_pid="${engine_pid}"
start_engine "${DECODE_PORT}" "${ENGINE_DECODE_LOG}"
decode_pid="${engine_pid}"

# --- stack under test --------------------------------------------------------
CONFIG="${WORK}/coordinator.json"
"${PYTHON_BIN}" -I - "${CONFIG}" "${INFER_PORT}" "${MGMT_PORT}" \
    "${MODEL}" "${PREFILL_PORT}" "${DECODE_PORT}" "${METASERVER_PORT}" <<'PY' || fail config
import json
import sys

path, infer_port, mgmt_port, model, prefill_port, decode_port, metaserver_port = sys.argv[1:8]
document = {
    "motor_coordinator_config": {
        "aigw": {"id": model, "p_max_seqlen": 32768, "d_max_seqlen": 32768},
        "api_config": {
            "coordinator_api_host": "127.0.0.1",
            "coordinator_api_infer_port": int(infer_port),
            "coordinator_api_mgmt_port": int(mgmt_port),
            "coordinator_api_obs_port": 0,
        },
        "inference_workers_config": {
            "num_workers": 1,
            "worker_metaserver_base_port": int(metaserver_port),
        },
    }
}
with open(path, "w", encoding="utf-8", newline="\n") as handle:
    json.dump(document, handle, indent=2, sort_keys=True)
    handle.write("\n")
PY

TOPOLOGY="${WORK}/topology.json"
"${PYTHON_BIN}" -I - "${TOPOLOGY}" "${MODEL}" "${PREFILL_PORT}" "${DECODE_PORT}" <<'PY' || fail topology
import json
import sys

path, model, prefill_port, decode_port = sys.argv[1:5]
document = {
    "model_name": model,
    "dispatch_capabilities": "concurrent_engine_sync",
    "engine_type": "vllm",
    "instances": [
        {
            "id": 1,
            "role": "prefill",
            "endpoints": [{"id": 0, "address": "127.0.0.1:%s" % prefill_port}],
        },
        {
            "id": 2,
            "role": "decode",
            "endpoints": [{"id": 0, "address": "127.0.0.1:%s" % decode_port}],
        },
    ],
}
with open(path, "w", encoding="utf-8", newline="\n") as handle:
    json.dump(document, handle, indent=2, sort_keys=True)
    handle.write("\n")
PY

# The Python standalone stack mirrors the reference membership sequence: SET
# with the prefill slice (runnable as P-only), wait for readiness, then ADD the
# decode instance. The Rust fixture is the p18 scheduler double, whose decode
# instance carries `decode_colocation`; that is the leg both stacks ultimately
# serve. The membership probe health-checks `/v1/models`.
if [ "${RUNTIME}" = "python" ]; then
    "${PYTHON_BIN}" -I - "${TOPOLOGY}" "${WORK}/topology-prefill.json" <<'PY' || fail topology-slice
import json
import sys

source, target = sys.argv[1:3]
document = json.load(open(source, encoding="utf-8"))
document = dict(document)
document["event"] = "set"
document["instances"] = [document["instances"][0]]
json.dump(document, open(target, "w", encoding="utf-8", newline="\n"), indent=2, sort_keys=True)
PY
    "${PYTHON_BIN}" -I - "${TOPOLOGY}" "${WORK}/topology-add.json" <<'PY' || fail topology-slice
import json
import sys

source, target = sys.argv[1:3]
document = json.load(open(source, encoding="utf-8"))
document = dict(document)
document["event"] = "add"
document["instances"] = [document["instances"][1]]
json.dump(document, open(target, "w", encoding="utf-8", newline="\n"), indent=2, sort_keys=True)
PY
fi

if [ "${RUNTIME}" = "rust" ]; then
    cargo build --release -p motor-coordinator-api --bin motor-coordinator --locked \
        >"${WORK}/build.log" 2>&1 || fail rust-build
    cargo build --release -p motor-coordinator-api --example p18_fake_scheduler --locked \
        >>"${WORK}/build.log" 2>&1 || fail rust-build-scheduler
    TARGET_DIR="${CARGO_TARGET_DIR:-${ROOT}/target}"
    COORDINATOR="${TARGET_DIR}/release/motor-coordinator"
    FAKE_SCHEDULER="${TARGET_DIR}/release/examples/p18_fake_scheduler"
    [ -x "${COORDINATOR}" ] || fail rust-binary
    [ -x "${FAKE_SCHEDULER}" ] || fail rust-scheduler-binary

    INSTANCES="${WORK}/scheduler_instances.json"
    "${PYTHON_BIN}" -I - "${INSTANCES}" "${MODEL}" "${DECODE_PORT}" <<'PY' || fail instances
import json
import sys

path, model, decode_port = sys.argv[1:4]
instance = {
    "job_name": "job-p21-bench-decode",
    "model_name": model,
    "engine_type": "vllm",
    "dispatch_capabilities": ["decode_colocation"],
    "id": 2,
    "role": "decode",
    "status": "active",
    "enable_multi_endpoints": True,
    "endpoints": {
        "127.0.0.1": {"0": {"id": 0, "ip": "127.0.0.1", "business_port": str(decode_port)}}
    },
}
with open(path, "w", encoding="utf-8", newline="\n") as handle:
    json.dump([instance], handle, indent=2, sort_keys=True)
    handle.write("\n")
PY
    "${FAKE_SCHEDULER}" "ipc://${TMPDIR}/scheduler_frontend" "${INSTANCES}" \
        >"${SCHED_LOG}" 2>&1 &
    scheduler_pid=$!
    sleep 0.5
    kill -0 "${scheduler_pid}" 2>/dev/null || fail scheduler-exited

    setsid "${COORDINATOR}" --role infer --config "${CONFIG}" \
        >"${STACK_LOG}" 2>&1 &
    stack_pid=$!
else
    setsid env USER_CONFIG_PATH="${CONFIG}" "${PYTHON_BIN}" -m motor.coordinator.main \
        >"${STACK_LOG}" 2>&1 &
    stack_pid=$!
fi

ready=0
if [ "${RUNTIME}" = "python" ]; then
    "${PYTHON_BIN}" -I - "http://127.0.0.1:${MGMT_PORT}" \
        "${WORK}/topology-prefill.json" "${WORK}/topology-add.json" <<'PY' || fail python-readiness
import json
import sys
import time
import urllib.error
import urllib.request

base, prefill_path, add_path = sys.argv[1:4]


def post(path, payload):
    data = open(payload, "rb").read()
    request = urllib.request.Request(
        base + path, data=data, headers={"Content-Type": "application/json"}, method="POST"
    )
    try:
        with urllib.request.urlopen(request, timeout=3) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.read()
    except OSError as error:
        return 0, str(error).encode()


def readiness():
    try:
        with urllib.request.urlopen(base + "/readiness", timeout=3) as response:
            body = json.loads(response.read())
            return response.status == 200 and body.get("ready") is True
    except Exception:
        return False


def wait_ready(seconds):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if readiness():
            return True
        time.sleep(0.25)
    return False


deadline = time.monotonic() + 60
while time.monotonic() < deadline:
    status, body = post("/instances/refresh", prefill_path)
    if status == 200:
        break
    time.sleep(0.5)
else:
    raise SystemExit("[FAIL] prefill SET rejected: status=%s body=%r" % (status, body[-400:]))
if not wait_ready(30):
    raise SystemExit("[FAIL] mgmt /readiness did not become ready after the prefill SET")
status, body = post("/instances/refresh", add_path)
if status != 200:
    raise SystemExit("[FAIL] decode ADD rejected: status=%s body=%r" % (status, body[-400:]))
if not wait_ready(30):
    raise SystemExit("[FAIL] mgmt /readiness did not stay ready after the decode ADD")
print("PYTHON_TOPOLOGY=ok")
PY
fi

deadline=$((SECONDS + 60))
while [ "${SECONDS}" -lt "${deadline}" ]; do
    if ! kill -0 "${stack_pid}" 2>/dev/null; then
        fail stack-exited
    fi
    if "${PYTHON_BIN}" -I - "http://127.0.0.1:${INFER_PORT}/v1/models" <<'PY' >/dev/null 2>&1
import sys
import urllib.request

try:
    with urllib.request.urlopen(sys.argv[1], timeout=2) as response:
        raise SystemExit(0 if response.status == 200 else 1)
except Exception:
    raise SystemExit(1)
PY
    then
        ready=1
        break
    fi
    sleep 0.5
done
[ "${ready}" -eq 1 ] || fail stack-not-ready

# --- measurement -------------------------------------------------------------
mkdir -p "${WORK}/runs"
for index in $(seq 1 "${REPEAT}"); do
    "${PYTHON_BIN}" -I tools/bench/loadgen.py \
        --endpoint "http://127.0.0.1:${INFER_PORT}" \
        --model "${MODEL}" \
        --warmup "${WARMUP}" \
        --duration "${DURATION}" \
        --rps "${RPS}" \
        --internal-count "${INTERNAL_COUNT}" \
        --out "${WORK}/runs/run${index}.json" || fail "loadgen-${index}"
    sleep 0.5
done

take_median "${WORK}/runs" "${OUT}" || fail summarize

echo "BENCH_RUNTIME=${RUNTIME}"
echo "BENCH_OUT=${OUT}"
echo "BENCH_STACK_TARGET_RPS=${RPS}"
echo "BENCH_RUN_RC=0"
exit 0

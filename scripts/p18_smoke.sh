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
# p18 standalone smoke (PLAN §p18 细节). Invoked by `scripts/p18_gate.sh` only.
#
# Proves the batch B takeover with real processes:
#   * `scripts/motor-run --component coordinator --role daemon` selects the
#     wheel's `motor-coordinator` binary (nothing runs
#     `python -m motor.coordinator.main`);
#   * the Rust daemon spawns the mgmt/obs/infer roles and writes
#     `out/runtime_provenance.json`;
#   * `/v1/chat/completions` answers a real HTTP 200 through the engine leg.
#
# Every endpoint/model comes from `fixtures/p18/fake_endpoints.json`; the
# scheduler instance list is derived from the same fixture at run time, so no
# port or model is hand-written here.

set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1
mkdir -p out

PYTHON_BIN="${MOTOR_INTEROP_PYTHON:-python3}"
VENV311="/srv/workspace/mindie-motor-gate/venv311"
if [ -z "${MOTOR_INTEROP_PYTHON:-}" ] && [ -x "${VENV311}/bin/python3" ]; then
    PYTHON_BIN="${VENV311}/bin/python3"
    # `build.sh` calls `python`/`pip` from PATH; the gate venv carries the
    # proto toolchain (`grpcio-tools`) the wheel build needs.
    export PATH="${VENV311}/bin:${PATH}"
fi

FIXTURE="fixtures/p18/fake_endpoints.json"
SMOKE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/p18-smoke.XXXXXX")"
export TMPDIR="${SMOKE_DIR}/tmp"
mkdir -p "${TMPDIR}"
PROVENANCE="${MOTOR_PROVENANCE_PATH:-out/runtime_provenance.json}"
DAEMON_LOG="${SMOKE_DIR}/daemon.log"
SCHED_LOG="${SMOKE_DIR}/scheduler.log"
ENGINE_LOGS=("${SMOKE_DIR}/engine-prefill.log" "${SMOKE_DIR}/engine-decode.log")

engine_pid=""
scheduler_pid=""
daemon_pid=""

cleanup() {
    for pid in "${daemon_pid}" "${scheduler_pid}" "${engine_pid}"; do
        if [ -n "${pid}" ] && kill -0 "${pid}" 2>/dev/null; then
            kill -TERM "${pid}" 2>/dev/null || true
        fi
    done
    sleep 1
    for pid in "${daemon_pid}" "${scheduler_pid}" "${engine_pid}"; do
        if [ -n "${pid}" ] && kill -0 "${pid}" 2>/dev/null; then
            kill -KILL "${pid}" 2>/dev/null || true
        fi
    done
    rm -rf "${SMOKE_DIR}"
}
trap cleanup EXIT

fail() {
    echo "P18_SMOKE_ERROR=$1" >&2
    echo "P18_SMOKE_RC=1"
    for log in "${SMOKE_DIR}/build.log" "${SMOKE_DIR}/venv.log" \
        "${SMOKE_DIR}/scheduler-build.log" "${DAEMON_LOG}" "${SCHED_LOG}" \
        "${ENGINE_LOGS[@]}"; do
        if [ -f "${log}" ]; then
            echo "--- ${log} ---" >&2
            tail -n 40 "${log}" >&2
        fi
    done
    exit 1
}

# --- fixture projection ------------------------------------------------------
fixture_line="$("${PYTHON_BIN}" -I - "${FIXTURE}" <<'PY'
import json
import sys
from urllib.parse import urlparse

fixture = json.load(open(sys.argv[1], encoding="utf-8"))
decode = urlparse(fixture["scheduler"]["decode"])
prefill = urlparse(fixture["scheduler"]["prefill"])
roles = fixture["roles"]
print(
    "\t".join(
        [
            fixture["model"],
            fixture["scheduler"]["prefill"],
            fixture["scheduler"]["decode"],
            fixture["env"]["MOTOR_STANDALONE_OBS_ENDPOINT"],
            fixture["env"]["MOTOR_STANDALONE_MGMT_ENDPOINT"],
            fixture["env"]["MOTOR_STANDALONE_INFER_ENDPOINT"],
            str(decode.hostname),
            str(decode.port),
            str(prefill.port),
            str(roles["obs"]["port"]),
            str(roles["mgmt"]["port"]),
            str(roles["infer"]["port"]),
            str(roles["infer"]["workers"]),
        ]
    )
)
PY
)" || fail fixture-unreadable
IFS=$'\t' read -r SMOKE_MODEL PREFILL_URL DECODE_URL OBS_ENDPOINT MGMT_ENDPOINT \
    INFER_ENDPOINT DECODE_HOST DECODE_PORT PREFILL_PORT OBS_PORT MGMT_PORT INFER_PORT \
    INFER_WORKERS <<<"${fixture_line}"
[ -n "${SMOKE_MODEL}" ] || fail fixture-empty
# PLAN §p18 细节: the gate injects this exact env set, every value derived from
# the frozen fixture table.
export MOTOR_RUN_STANDALONE_COORDINATOR_SMOKE=1
export MOTOR_STANDALONE_MODEL="${SMOKE_MODEL}"
export MOTOR_STANDALONE_PREFILL_URL="${PREFILL_URL}"
export MOTOR_STANDALONE_DECODE_URL="${DECODE_URL}"
export MOTOR_STANDALONE_OBS_ENDPOINT="${OBS_ENDPOINT}"
export MOTOR_STANDALONE_MGMT_ENDPOINT="${MGMT_ENDPOINT}"
export MOTOR_STANDALONE_INFER_ENDPOINT="${INFER_ENDPOINT}"

# --- build inputs ------------------------------------------------------------
bash build.sh >"${SMOKE_DIR}/build.log" 2>&1 || fail wheel-build
wheel="$(ls -t dist/motor-*.whl 2>/dev/null | head -n 1)"
[ -n "${wheel}" ] || fail wheel-missing

WHEEL_VENV="${SMOKE_DIR}/venv"
"${PYTHON_BIN}" -m venv "${WHEEL_VENV}" >"${SMOKE_DIR}/venv.log" 2>&1 || fail venv
"${WHEEL_VENV}/bin/python" -m pip install --no-index --no-deps --force-reinstall \
    "${wheel}" >>"${SMOKE_DIR}/venv.log" 2>&1 || fail wheel-install
SITE_PACKAGES="$("${WHEEL_VENV}/bin/python" -I -c \
    'import sysconfig; print(sysconfig.get_path("purelib"))')" || fail site-packages
WHEEL_BIN="${SITE_PACKAGES}/motor/coordinator/bin/motor-coordinator"
[ -x "${WHEEL_BIN}" ] || fail wheel-binary-missing
P18_VENV_BIN="${WHEEL_VENV}/bin"
cp "${WHEEL_BIN}" "${P18_VENV_BIN}/motor-coordinator" || fail wheel-binary-copy
chmod +x "${P18_VENV_BIN}/motor-coordinator"
P18_VENV_BIN="$(readlink -f "${P18_VENV_BIN}")" || fail wheel-bin-resolve

cargo build -p motor-coordinator-api --example p18_fake_scheduler --locked \
    >"${SMOKE_DIR}/scheduler-build.log" 2>&1 || fail scheduler-build
TARGET_DIR="${CARGO_TARGET_DIR:-${ROOT}/target}"
FAKE_SCHEDULER="${TARGET_DIR}/debug/examples/p18_fake_scheduler"
[ -x "${FAKE_SCHEDULER}" ] || fail scheduler-binary

# One decode instance with the decode co-location capability: the inference
# role then serves the request locally through the engine leg at the fixture's
# decode endpoint. Nothing here is a placeholder: model and addresses come
# from the frozen fixture table.
instances="${SMOKE_DIR}/instances.json"
"${PYTHON_BIN}" -I - "${FIXTURE}" "${instances}" <<'PY' || fail instances
import json
import sys
from urllib.parse import urlparse

fixture = json.load(open(sys.argv[1], encoding="utf-8"))
decode = urlparse(fixture["scheduler"]["decode"])
instance = {
    "job_name": "job-p18-smoke-decode",
    "model_name": fixture["model"],
    "engine_type": "vllm",
    "dispatch_capabilities": ["decode_colocation"],
    "id": 2,
    "role": "decode",
    "status": "active",
    "enable_multi_endpoints": True,
    "endpoints": {
        decode.hostname: {
            "0": {
                "id": 0,
                "ip": decode.hostname,
                "business_port": str(decode.port),
            }
        }
    },
}
with open(sys.argv[2], "w", encoding="utf-8", newline="\n") as handle:
    json.dump([instance], handle, indent=2, sort_keys=True)
    handle.write("\n")
PY

config="${SMOKE_DIR}/coordinator.json"
"${PYTHON_BIN}" -I - "${config}" "${INFER_PORT}" "${MGMT_PORT}" "${OBS_PORT}" \
    "${SMOKE_MODEL}" "${INFER_WORKERS}" <<'PY' || fail config
import json
import sys

path, infer_port, mgmt_port, obs_port, model, workers = sys.argv[1:7]
document = {
    "motor_coordinator_config": {
        "aigw": {"id": model, "p_max_seqlen": 32768, "d_max_seqlen": 32768},
        "api_config": {
            "coordinator_api_host": "127.0.0.1",
            "coordinator_api_infer_port": int(infer_port),
            "coordinator_api_mgmt_port": int(mgmt_port),
            "coordinator_obs_port": int(obs_port),
        },
        "inference_workers_config": {
            "num_workers": int(workers),
            "worker_metaserver_base_port": 0,
        },
    }
}
with open(path, "w", encoding="utf-8", newline="\n") as handle:
    json.dump(document, handle, indent=2, sort_keys=True)
    handle.write("\n")
PY

# --- system doubles ----------------------------------------------------------
start_engine() {
    local port="$1" log="$2"
    "${PYTHON_BIN}" -I - "${port}" >"${log}" 2>&1 <<'PY' &
import json
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

port = int(sys.argv[1])
model = "motor-p18-fake"

class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        self.rfile.read(length)
        body = json.dumps(
            {
                "id": "chatcmpl-p18-smoke",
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
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
            }
        ).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args):
        return

HTTPServer(("127.0.0.1", port), Handler).serve_forever()
PY
    engine_pid=$!
}

start_engine "${PREFILL_PORT}" "${ENGINE_LOGS[0]}"
prefill_pid="${engine_pid}"
start_engine "${DECODE_PORT}" "${ENGINE_LOGS[1]}"
decode_pid="${engine_pid}"

"${FAKE_SCHEDULER}" "ipc://${TMPDIR}/scheduler_frontend" "${instances}" \
    >"${SCHED_LOG}" 2>&1 &
scheduler_pid=$!
sleep 1
kill -0 "${scheduler_pid}" 2>/dev/null || fail scheduler-exited

# --- daemon takeover ---------------------------------------------------------
MOTOR_RUNTIME_COORDINATOR=rust \
    MOTOR_RUNTIME_STRICT=1 \
    MOTOR_RUNTIME_COORDINATOR_ROLE=daemon \
    MOTOR_RUNTIME_BIN_DIR="${P18_VENV_BIN}" \
    MOTOR_PROVENANCE_PATH="${PROVENANCE}" \
    USER_CONFIG_PATH="${config}" \
    bash scripts/motor-run --component coordinator --role daemon \
    >"${DAEMON_LOG}" 2>&1 &
daemon_pid=$!

deadline=$((SECONDS + 30))
chat_ok=0
while [ "${SECONDS}" -lt "${deadline}" ]; do
    if "${PYTHON_BIN}" -I - "${INFER_ENDPOINT}" "${SMOKE_MODEL}" <<'PY'
import json
import sys
import urllib.request

endpoint, model = sys.argv[1:3]
request = urllib.request.Request(
    f"{endpoint}/v1/chat/completions",
    data=json.dumps(
        {
            "model": model,
            "messages": [{"role": "user", "content": "Reply with OK."}],
            "max_tokens": 8,
        }
    ).encode(),
    headers={"Content-Type": "application/json"},
    method="POST",
)
try:
    with urllib.request.urlopen(request, timeout=5) as response:
        raise SystemExit(0 if response.status == 200 else 1)
except Exception:
    raise SystemExit(1)
PY
    then
        chat_ok=1
        break
    fi
    sleep 1
done
[ "${chat_ok}" -eq 1 ] || fail infer-not-ready

# Three real requests, then the route probe for the registered 501 set.
request_count="$("${PYTHON_BIN}" -I - "${INFER_ENDPOINT}" "${SMOKE_MODEL}" <<'PY'
import json
import sys
import urllib.error
import urllib.request

endpoint, model = sys.argv[1:3]
payload = json.dumps(
    {
        "model": model,
        "messages": [{"role": "user", "content": "Reply with OK."}],
        "max_tokens": 8,
    }
).encode()
count = 0
for _ in range(3):
    request = urllib.request.Request(
        f"{endpoint}/v1/chat/completions",
        data=payload,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(request, timeout=10) as response:
        if response.status != 200:
            raise SystemExit(1)
        count += 1
print(count)
PY
)" || fail infer-requests
[ "${request_count:-0}" -ge 1 ] || fail infer-requests-zero

probes=(
    "GET:/v1/models"
    "POST:/v1/chat/completions"
    "POST:/v1/responses"
    "POST:/v1/messages"
    "POST:/v1/messages/count_tokens"
    "POST:/v1/metaserver"
    "GET:/v1/metaserver"
    "GET:/agent-status"
    "POST:/agent-status"
)
probe_csv="$(IFS=,; echo "${probes[*]}")"
route_results="$("${PYTHON_BIN}" -I - "${INFER_ENDPOINT}" "${SMOKE_MODEL}" \
    "${probe_csv}" <<'PY'
import json
import sys
import urllib.error
import urllib.request

endpoint, model, probes = sys.argv[1:4]
body = json.dumps(
    {
        "model": model,
        "messages": [{"role": "user", "content": "Reply with OK."}],
        "max_tokens": 8,
    }
).encode()
not_implemented = []
seen = 0
for item in probes.split(","):
    method, path = item.split(":", 1)
    request = urllib.request.Request(
        f"{endpoint}{path}",
        data=None if method == "GET" else body,
        headers={"Content-Type": "application/json"},
        method=method,
    )
    seen += 1
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            status = response.status
    except urllib.error.HTTPError as error:
        status = error.code
    if status == 501:
        marker = f"{method}:{path}"
        if marker not in not_implemented:
            not_implemented.append(marker)
print(f"{seen}\t{','.join(not_implemented)}")
PY
)" || fail route-probe
IFS=$'\t' read -r route_count infer_501 <<<"${route_results}"
[ "${route_count:-0}" -ge 1 ] || fail route-probe-empty

# --- process identity --------------------------------------------------------
mapfile -t role_pids < <(pgrep -f 'motor-coordinator --role' || true)
[ "${#role_pids[@]}" -ge 1 ] || fail role-pids
declare -A role_counts=([daemon]=0 [obs]=0 [mgmt]=0 [infer]=0)
for pid in "${role_pids[@]}"; do
    exe="$(readlink -f "/proc/${pid}/exe" 2>/dev/null || true)"
    [ -n "${exe}" ] || fail role-exe-missing
    [ "$(basename "${exe}")" = "motor-coordinator" ] || fail role-exe-name
    [ "$(dirname "${exe}")" = "${P18_VENV_BIN}" ] || fail role-exe-not-in-venv
    cmdline="$(tr '\0' ' ' <"/proc/${pid}/cmdline" 2>/dev/null || true)"
    role="$(printf '%s' "${cmdline}" | sed -nE 's/.*--role (daemon|obs|mgmt|infer).*/\1/p')"
    [ -n "${role}" ] || fail role-arg-missing
    role_counts[${role}]=$((role_counts[${role}] + 1))
done
smoke_pids="${#role_pids[@]}"
echo "P18_SMOKE_PID_LIST=$(printf '%s ' "${role_pids[@]}")" >&2
[ "${role_counts[daemon]}" = "1" ] || fail daemon-count
[ "${role_counts[obs]}" = "1" ] || fail obs-count
[ "${role_counts[mgmt]}" = "1" ] || fail mgmt-count
[ "${role_counts[infer]}" = "${INFER_WORKERS}" ] || fail infer-count
[ "${smoke_pids}" -ge 5 ] || fail pids-low
P18_SMOKE_ROLES="daemon=1,obs=1,mgmt=1,infer=${INFER_WORKERS}"

daemon_role_pid="$(pgrep -f 'motor-coordinator --role daemon' | head -n 1)"
[ -n "${daemon_role_pid}" ] || fail daemon-pid
daemon_exe="$(basename "$(readlink -f "/proc/${daemon_role_pid}/exe")")"
[ "${daemon_exe}" = "motor-coordinator" ] || fail daemon-exe

python_coordinators="$(pgrep -f 'python.*motor\.coordinator\.main' | wc -l | tr -d ' ')"
[ "${python_coordinators}" = "0" ] || fail python-coordinator-running

[ -f "${PROVENANCE}" ] || fail provenance-missing
role_rows="$("${PYTHON_BIN}" -I - "${PROVENANCE}" <<'PY'
import json
import sys

document = json.load(open(sys.argv[1], encoding="utf-8"))
roles = document["components"]["coordinator"]["roles"]
for role in ("daemon", "obs", "mgmt", "infer"):
    row = roles[role]
    if row["actual"] != "rust" or row["degraded"] is not False or not row.get("binary_sha256"):
        raise SystemExit(1)
print(",".join(("daemon", "obs", "mgmt", "infer")))
PY
)" || fail provenance-roles

# --- orderly stop ------------------------------------------------------------
kill -TERM "${daemon_role_pid}" 2>/dev/null || true
stop_deadline=$((SECONDS + 15))
while [ "${SECONDS}" -lt "${stop_deadline}" ]; do
    if ! pgrep -f 'motor-coordinator --role' >/dev/null 2>&1; then
        break
    fi
    sleep 0.5
done
pgrep -f 'motor-coordinator --role' >/dev/null 2>&1 && fail daemon-not-stopped
daemon_pid=""
for pid in "${prefill_pid}" "${decode_pid}" "${scheduler_pid}"; do
    kill -TERM "${pid}" 2>/dev/null || true
done
scheduler_pid=""
prefill_pid=""
decode_pid=""
engine_pid=""

echo "P18_SMOKE_REQS=${request_count}"
echo "P18_SMOKE_ROUTES=${route_count}"
echo "P18_SMOKE_PIDS=${smoke_pids}"
echo "P18_SMOKE_ROLES=${P18_SMOKE_ROLES}"
echo "P18_SMOKE_EXE=motor-coordinator"
echo "P18_SMOKE_MODEL=${SMOKE_MODEL}"
echo "P18_NO_PYTHON_COORDINATOR=1"
echo "P18_DAEMON_EXE=motor-coordinator"
echo "P18_INFER_501=${infer_501}"
echo "P18_SMOKE_PROVENANCE_ROLES=${role_rows}"
# Keep the tested binary after the temporary venv is removed: the gate asserts
# its mtime (`P18_ROLE_BIN_FRESH`) after this script returns.
cp "${P18_VENV_BIN}/motor-coordinator" "out/p18-role-bin" || fail role-bin-keep
echo "P18_ROLE_BIN=${PWD}/out/p18-role-bin"
echo "P18_SMOKE_RC=0"
exit 0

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
# p22 local standalone smoke (PLAN §p22 细节 / line 328): start a `motor-*` ELF
# from the freshly installed venv so that `verify_no_python_process.sh
# --require-motor-binary` observes a Motor binary while it samples.
#
#   bash tools/deploy/p22_local_smoke.sh --bin-dir /tmp/venv/bin --out out/p22-local-smoke.json
#   bash tools/deploy/p22_local_smoke.sh --stop --out out/p22-local-smoke.json
#
# The process is detached on purpose: the gate chain runs the strict 60 s
# process sample after this script returns. `--stop` kills the recorded pid.
#
# Markers: P22_LOCAL_SMOKE=running|stopped|failed
# Exit 0 = the binary stayed up (or was stopped), 1 = it exited early, 2 = usage.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${ROOT}" || exit 1
mkdir -p out

BIN_DIR=""
OUT="out/p22-local-smoke.json"
STOP="false"
READY_TIMEOUT="${P22_SMOKE_READY_TIMEOUT:-20}"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --bin-dir) BIN_DIR="${2:?--bin-dir requires a path}"; shift 2 ;;
        --out) OUT="${2:?--out requires a path}"; shift 2 ;;
        --stop) STOP="true"; shift ;;
        --help | -h)
            sed -n '11,23p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "p22_local_smoke: unknown argument $1" >&2
            exit 2
            ;;
    esac
done

PYTHON_BIN="${P22_PYTHON_BIN:-python3}"
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

if [[ "${STOP}" == "true" ]]; then
    if [[ ! -f "${OUT}" ]]; then
        echo "P22_LOCAL_SMOKE=stopped"
        exit 0
    fi
    pid="$("${PYTHON_BIN}" -I -c 'import json,sys;print(json.load(open(sys.argv[1],encoding="utf-8")).get("pid") or "")' "${OUT}" 2>/dev/null)"
    if [[ -n "${pid}" ]] && kill -0 "${pid}" 2>/dev/null; then
        kill -TERM "${pid}" 2>/dev/null || true
        for _ in $(seq 1 20); do
            kill -0 "${pid}" 2>/dev/null || break
            sleep 0.25
        done
        kill -KILL "${pid}" 2>/dev/null || true
    fi
    echo "P22_LOCAL_SMOKE=stopped"
    exit 0
fi

if [[ -z "${BIN_DIR}" ]]; then
    echo "p22_local_smoke: --bin-dir is required" >&2
    exit 2
fi
BINARY="${BIN_DIR}/motor-coordinator"
if [[ ! -x "${BINARY}" ]]; then
    echo "p22_local_smoke: ${BINARY} is not executable" >&2
    echo "P22_LOCAL_SMOKE=failed"
    exit 1
fi

tmp="$(mktemp -d)"
config="${tmp}/coordinator.json"
"${PYTHON_BIN}" -I - "${config}" <<'PY'
import json
import sys

document = {
    "motor_coordinator_config": {
        "aigw": {"id": "motor-p22-process", "p_max_seqlen": 32768, "d_max_seqlen": 32768},
        "api_config": {
            "coordinator_api_host": "127.0.0.1",
            "coordinator_api_infer_port": 19423,
            "coordinator_api_mgmt_port": 19422,
            "coordinator_obs_port": 19421,
        },
        "inference_workers_config": {"num_workers": 1, "worker_metaserver_base_port": 0},
    }
}
with open(sys.argv[1], "w", encoding="utf-8", newline="\n") as handle:
    json.dump(document, handle, indent=2, sort_keys=True)
    handle.write("\n")
PY

log="${tmp}/smoke.log"
nohup "${BINARY}" --role obs --daemon-pid 0 --config "${config}" \
    >"${log}" 2>&1 </dev/null &
pid=$!

ready=0
waited=0
while [[ "${waited}" -lt "${READY_TIMEOUT}" ]]; do
    if ! kill -0 "${pid}" 2>/dev/null; then
        break
    fi
    if grep -Eqi 'listening|started|serving|uvicorn|api' "${log}" 2>/dev/null; then
        ready=1
        break
    fi
    sleep 0.5
    waited=$((waited + 1))
done
if [[ ${ready} -eq 0 ]] && kill -0 "${pid}" 2>/dev/null; then
    # A live process is the contract this smoke serves; the log line is a hint.
    ready=1
fi

if [[ ${ready} -ne 1 ]]; then
    echo "[FAIL] ${BINARY} exited before becoming ready" >&2
    tail -n 20 "${log}" >&2 || true
    echo "P22_LOCAL_SMOKE=failed"
    exit 1
fi

OUT="${OUT}" PID="${pid}" BINARY="${BINARY}" LOG="${log}" "${PYTHON_BIN}" -I - <<'PY'
import datetime
import json
import os

document = {
    "schema": 1,
    "phase": "p22",
    "status": "running",
    "pid": int(os.environ["PID"]),
    "binary": os.environ["BINARY"],
    "argv": [os.environ["BINARY"], "--role", "obs", "--daemon-pid", "0", "--config", "<tmp>/coordinator.json"],
    "log": os.environ["LOG"],
    "started_at": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
}
with open(os.environ["OUT"], "w", encoding="utf-8", newline="\n") as handle:
    json.dump(document, handle, indent=2, sort_keys=True)
    handle.write("\n")
PY
echo "P22_LOCAL_SMOKE=running"
echo "P22_LOCAL_SMOKE_PID=${pid}"

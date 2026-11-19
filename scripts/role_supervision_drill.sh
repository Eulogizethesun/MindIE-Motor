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
# p17 role-supervision drill (PLAN §p17 细节 / A32).
#
# Starts the real Rust observability role
#
#   target/debug/motor-coordinator --role obs --daemon-pid <pid> --config <snapshot>
#
# under `motor.coordinator.daemon.role_adapter.SubprocessRoleAdapter` and
# `motor.coordinator.daemon.subprocess_supervisor.SubprocessSupervisor`, SIGKILLs
# it once, and proves the supervisor restarts it with a different PID inside one
# window while staying inside the 5-restarts/minute limit.
#
#   bash scripts/role_supervision_drill.sh
#   bash scripts/role_supervision_drill.sh --selftest
#   P17_DRILL_NO_RESTART=1 bash scripts/role_supervision_drill.sh   # live negative
#
# The snapshot is a valid A22 envelope (`schema`/`component`/`generated_at`/
# `config`) plus a top-level `motor_coordinator_config` alias: the Rust role
# binary feeds the file to `CoordinatorConfig::from_json_value`, which selects
# the `motor_coordinator_config` map and does not yet unwrap `snapshot.config`.
# The observability port is reserved by binding `127.0.0.1:0`, then released so
# the role can bind the concrete free port recorded in the snapshot.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1
mkdir -p out

PYTHON_BIN="${P17_DRILL_PYTHON:-${MOTOR_INTEROP_PYTHON:-python3}}"
VENV="/srv/workspace/mindie-motor-gate/venv311"
if [ -z "${MOTOR_INTEROP_PYTHON:-}" ] && [ -x "${VENV}/bin/python3" ]; then
    PYTHON_BIN="${VENV}/bin/python3"
    export PATH="${VENV}/bin:${PATH}"
fi
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

BIN_DIR="${MOTOR_RUNTIME_BIN_DIR:-${ROOT}/target/debug}"
if [ -d "${BIN_DIR}" ]; then
    BIN_DIR="$(cd "${BIN_DIR}" && pwd)"
fi
BIN="${BIN_DIR}/motor-coordinator"
WINDOW="${P17_DRILL_WINDOW:-15}"
MODE="${P17_DRILL_MODE:-restart}"
if [ "${P17_DRILL_NO_RESTART:-0}" = "1" ]; then
    MODE="no-restart"
fi
MAX_RESTARTS=5

attempt_log() {
    local n=1
    while [ -e "out/p17-role-supervision-drill.attempt${n}.log" ]; do
        n=$((n + 1))
    done
    printf 'out/p17-role-supervision-drill.attempt%d.log\n' "${n}"
}

restart_ok() {
    local initial="$1" restarted="$2" count="$3"
    [ -n "${initial}" ] && [ -n "${restarted}" ] &&
        [ "${initial}" != "${restarted}" ] &&
        printf '%s' "${count}" | grep -Eq '^[0-9]+$' &&
        [ "${count}" -ge 1 ] && [ "${count}" -le "${MAX_RESTARTS}" ]
}

selftest() {
    local rc=0
    if restart_ok 100 200 1; then
        echo "P17_DRILL_SELFTEST_RESTART_GREEN=ok"
    else
        echo "P17_DRILL_SELFTEST_RESTART_GREEN=failed"; rc=1
    fi
    if restart_ok 100 100 1; then
        echo "P17_DRILL_SELFTEST_SAME_PID=failed same pid accepted"; rc=1
    else
        echo "P17_DRILL_SELFTEST_SAME_PID=ok"
    fi
    if restart_ok 100 "" 0; then
        echo "P17_DRILL_SELFTEST_NOT_RESTARTED=failed missing restart accepted"; rc=1
    else
        echo "P17_DRILL_SELFTEST_NOT_RESTARTED=ok"
    fi
    if restart_ok 100 200 6; then
        echo "P17_DRILL_SELFTEST_RATE=failed >5/min accepted"; rc=1
    else
        echo "P17_DRILL_SELFTEST_RATE=ok"
    fi
    if restart_ok 100 200 5; then
        echo "P17_DRILL_SELFTEST_RATE_EDGE=ok"
    else
        echo "P17_DRILL_SELFTEST_RATE_EDGE=failed 5/min rejected"; rc=1
    fi
    echo "P17_DRILL_SELFTEST_RC=${rc}"
    return "${rc}"
}

if [ "${1:-}" = "--selftest" ]; then
    selftest
    exit $?
fi

LOG="$(attempt_log)"
SNAPSHOT="${LOG%.log}.snapshot.json"

if [ ! -x "${BIN}" ]; then
    {
        echo "P17_DRILL_RESTART_OK=0"
        echo "P17_DRILL_RESTART_COUNT=0"
        echo "P17_DRILL_ERROR=role binary is not executable: ${BIN}"
    } >"${LOG}"
    cat "${LOG}"
    echo "P17_DRILL_LOG=${LOG}@sha256:$(sha256sum "${LOG}" | awk '{print $1}')"
    exit 1
fi

PORTS="$("${PYTHON_BIN}" -I - <<'PY'
import socket


def free_port():
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    try:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]
    finally:
        sock.close()


print(free_port(), free_port(), free_port())
PY
)"
read -r OBS_PORT MGMT_PORT INFER_PORT <<<"${PORTS}"
if [ -z "${OBS_PORT:-}" ] || [ -z "${MGMT_PORT:-}" ] || [ -z "${INFER_PORT:-}" ]; then
    echo "P17_DRILL_ERROR=cannot reserve free ports" >&2
    exit 1
fi

"${PYTHON_BIN}" -I - "${SNAPSHOT}" "${OBS_PORT}" "${MGMT_PORT}" "${INFER_PORT}" <<'PY'
import json
import sys
from datetime import datetime, timezone

path, obs, mgmt, infer = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4])
effective = {
    "motor_coordinator_config": {
        "api_config": {
            "coordinator_api_host": "127.0.0.1",
            "coordinator_obs_port": obs,
            "coordinator_api_mgmt_port": mgmt,
            "coordinator_api_infer_port": infer,
        }
    }
}
now = datetime.now(timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z")
document = {
    "schema": 1,
    "component": "coordinator",
    "generated_at": now,
    "config": effective,
    "motor_coordinator_config": effective["motor_coordinator_config"],
}
with open(path, "w", encoding="utf-8", newline="\n") as handle:
    handle.write(json.dumps(document, indent=2, sort_keys=True) + "\n")
PY
snapshot_rc=$?
if [ "${snapshot_rc}" -ne 0 ]; then
    echo "P17_DRILL_ERROR=cannot write the config snapshot" >&2
    exit 1
fi

export P17_DRILL_ROOT="${ROOT}"
export P17_DRILL_BIN="${BIN}"
export P17_DRILL_CONFIG="${SNAPSHOT}"
export P17_DRILL_LOG="${LOG}"
export P17_DRILL_PORT="${OBS_PORT}"
export P17_DRILL_WINDOW="${WINDOW}"
export P17_DRILL_MODE="${MODE}"

DRIVER_PID=""
cleanup() {
    if [ -n "${DRIVER_PID}" ] && kill -0 "${DRIVER_PID}" 2>/dev/null; then
        kill -TERM "${DRIVER_PID}" 2>/dev/null || true
        wait "${DRIVER_PID}" 2>/dev/null || true
    fi
}
trap cleanup EXIT

"${PYTHON_BIN}" -I - >"${LOG}" 2>&1 <<'PY' &
import asyncio
import os
import signal
import sys
import time

ROOT = os.environ["P17_DRILL_ROOT"]
sys.path.insert(0, ROOT)

from motor.coordinator.daemon.role_adapter import SubprocessRoleAdapter
from motor.coordinator.daemon.subprocess_supervisor import SubprocessSupervisor
from motor.coordinator.daemon.config_snapshot import read_snapshot

BIN = os.path.abspath(os.environ["P17_DRILL_BIN"])
CONFIG = os.path.abspath(os.environ["P17_DRILL_CONFIG"])
LOG_PATH = os.path.abspath(os.environ["P17_DRILL_LOG"])
PORT = int(os.environ["P17_DRILL_PORT"])
WINDOW = float(os.environ.get("P17_DRILL_WINDOW", "15"))
MODE = os.environ.get("P17_DRILL_MODE", "restart")
MAX_RESTARTS = 5


def _terminate(signum, frame):
    raise SystemExit(128 + signum)


signal.signal(signal.SIGTERM, _terminate)
signal.signal(signal.SIGINT, _terminate)


def serving_count():
    """Count the role's `serving http://host:port` lines without connecting.

    Opening a TCP connection here would leave a TIME_WAIT socket on the role's
    listening port and could make the restarted process fail to bind without
    SO_REUSEADDR.  The Rust entry prints the binding line to stdout.
    """
    try:
        with open(LOG_PATH, encoding="utf-8", errors="replace") as handle:
            lines = handle.readlines()
    except OSError:
        return 0
    needle = "serving http://"
    return sum(
        1
        for line in lines
        if needle in line and (":%d" % PORT) in line
    )


def wait_for_serving(target, timeout=5.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if serving_count() >= target:
            return True
        time.sleep(0.05)
    return False


async def run():
    adapter = SubprocessRoleAdapter("obs", os.getpid(), BIN, CONFIG)
    stop_event = asyncio.Event()
    supervisor = SubprocessSupervisor({"obs": adapter})
    task = None
    try:
        try:
            read_snapshot(CONFIG)
            print("P17_DRILL_SNAPSHOT=ok", flush=True)
        except Exception as exc:  # noqa: BLE001 - report the validator message
            print("P17_DRILL_SNAPSHOT=failed %s" % exc, flush=True)
            return 1
        if not adapter.start():
            print("P17_DRILL_START=0", flush=True)
            return 1
        initial = list(adapter.pids)[-1]
        print("P17_DRILL_INITIAL_PID=%d" % initial, flush=True)
        if wait_for_serving(1):
            print("P17_DRILL_BOUND=1", flush=True)
        else:
            print("P17_DRILL_BOUND=0", flush=True)
            return 1

        if MODE != "no-restart":
            task = asyncio.create_task(supervisor.run(stop_event))

        os.kill(initial, signal.SIGKILL)
        print("P17_DRILL_KILLED_PID=%d" % initial, flush=True)

        deadline = time.monotonic() + WINDOW
        restarted = None
        while time.monotonic() < deadline:
            await asyncio.sleep(0.05)
            if adapter.is_running():
                candidates = [pid for pid in adapter.pids if pid != initial]
                if candidates:
                    restarted = candidates[-1]
                    break
        if restarted is not None:
            # A spawn that exits immediately is not a healthy restart.
            await asyncio.sleep(0.3)
            if not adapter.is_running():
                restarted = None
        count = 1 if restarted is not None else 0
        if restarted is not None:
            print("P17_DRILL_RESTARTED_PID=%d" % restarted, flush=True)
            print("P17_DRILL_REBOUND=%d" % (1 if wait_for_serving(2) else 0), flush=True)
        else:
            print("P17_DRILL_RESTARTED_PID=none", flush=True)
            print("P17_DRILL_REBOUND=0", flush=True)
        print("P17_DRILL_RESTART_COUNT=%d" % count, flush=True)
        ok = (
            restarted is not None
            and restarted != initial
            and 1 <= count <= MAX_RESTARTS
        )
        print("P17_DRILL_RESTART_OK=%d" % (1 if ok else 0), flush=True)
        return 0 if ok else 1
    finally:
        stop_event.set()
        if task is not None:
            task.cancel()
            try:
                await task
            except (asyncio.CancelledError, Exception):
                pass
        adapter.stop()


raise SystemExit(asyncio.run(run()))
PY
DRIVER_PID=$!
wait "${DRIVER_PID}"
driver_rc=$?
DRIVER_PID=""

cat "${LOG}"
sha="$(sha256sum "${LOG}" | awk '{print $1}')"
echo "P17_DRILL_LOG=${LOG}@sha256:${sha}"
if [ "${driver_rc}" -ne 0 ] ||
    ! grep -q '^P17_DRILL_RESTART_OK=1$' "${LOG}" ||
    ! grep -Eq '^P17_DRILL_RESTART_COUNT=[1-5]$' "${LOG}"; then
    exit 1
fi
exit 0

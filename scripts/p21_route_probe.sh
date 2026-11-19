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
# p21 route probe (PLAN §p21 细节 6): close `p18-b1..b7`.
#
# Every one of the seven method:path route commitments is sent to
#   1) the Rust infer role + its metaserver sidecar, and
#   2) the frozen Python tree (`python-reference`) through its FastAPI apps,
# and the two responses must be equal byte-for-byte (status, content-type,
# `allow`, body). Any 501 is a failure — the route is still a placeholder.
#
# Linux-only (the Rust infer role needs the Unix scheduler transport). Run it
# through the gate: `bash workflow/linux-gate.sh --exec scripts/p21_route_probe.sh`.
#
# Usage:
#   bash scripts/p21_route_probe.sh [--out out/p21-routes.json] [--selftest]

set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1
mkdir -p out

OUT="out/p21-routes.json"
SELFTEST=0
while [ "$#" -gt 0 ]; do
    case "$1" in
        --out)
            OUT="${2:-}"
            [ -n "${OUT}" ] || { echo "p21_route_probe: --out needs a value" >&2; exit 2; }
            shift 2
            ;;
        --selftest)
            SELFTEST=1
            shift
            ;;
        *)
            echo "p21_route_probe: unknown argument $1" >&2
            exit 2
            ;;
    esac
done

PYTHON_BIN="${MOTOR_INTEROP_PYTHON:-python3}"
VENV311="/srv/workspace/mindie-motor-gate/venv311"
if [ -z "${MOTOR_INTEROP_PYTHON:-}" ] && [ -x "${VENV311}/bin/python3" ]; then
    PYTHON_BIN="${VENV311}/bin/python3"
    export PATH="${VENV311}/bin:${PATH}"
fi

compare() {
    "${PYTHON_BIN}" -I - "$1" "$2" "$3" <<'PY'
"""Compare rust vs reference case files and write the evidence JSON."""
import json
import sys

rust_path, reference_path, out_path = sys.argv[1:4]
with open(rust_path, encoding="utf-8") as handle:
    rust = json.load(handle)["cases"]
with open(reference_path, encoding="utf-8") as handle:
    reference = json.load(handle)["cases"]

rust_by_id = {case["id"]: case for case in rust}
ref_by_id = {case["id"]: case for case in reference}
problems = []
commitments = []
cases = []
for case_id in ref_by_id:
    if case_id not in rust_by_id:
        problems.append(f"missing rust case {case_id}")
        continue
    left = rust_by_id[case_id]
    right = ref_by_id[case_id]
    equal = all(
        left[key] == right[key]
        for key in ("status", "content_type", "allow", "body", "body_size")
    )
    cases.append(
        {
            "id": case_id,
            "commitment": right["commitment"],
            "equal": equal,
            "rust": left,
            "reference": right,
        }
    )
    if right["commitment"] not in commitments:
        commitments.append(right["commitment"])
    if left["status"] == 501 or right["status"] == 501:
        problems.append(f"{case_id}: 501 placeholder still registered")
    if not equal:
        problems.append(
            f"{case_id}: rust={left['status']} {left['body']!r} "
            f"reference={right['status']} {right['body']!r}"
        )

total = len(commitments)
closed = total if not problems else sum(
    1 for case in cases if case["equal"] and case["rust"]["status"] != 501
)
payload = {
    "reference_tag": "python-reference",
    "routes": total,
    "closed": closed,
    "problems": problems,
    "cases": cases,
}
with open(out_path, "w", encoding="utf-8", newline="\n") as handle:
    handle.write(json.dumps(payload, indent=2, ensure_ascii=False) + "\n")
print(f"P21_ROUTE_COMMITMENTS={closed}/{total}")
for problem in problems:
    print(f"P21_ROUTE_PROBE_PROBLEM={problem}", file=sys.stderr)
raise SystemExit(0 if not problems and total == 7 else 1)
PY
}

if [ "${SELFTEST}" -eq 1 ]; then
    # Positive control: identical case files pass; a status, a body byte and a
    # 501 placeholder are each rejected.
    tmp="$(mktemp -d "${TMPDIR:-/tmp}/p21-probe-selftest.XXXXXX")"
    trap 'rm -rf "${tmp}"' EXIT
    cat >"${tmp}/ref.json" <<'JSON'
{"cases": [
 {"id": "a", "commitment": "POST /v1/responses", "status": 400,
  "content_type": "application/json", "allow": null, "body": "{\"detail\":\"x\"}", "body_size": 14},
 {"id": "b", "commitment": "POST /v1/messages", "status": 400,
  "content_type": "application/json", "allow": null, "body": "{\"detail\":\"y\"}", "body_size": 14},
 {"id": "c", "commitment": "POST /v1/messages/count_tokens", "status": 400,
  "content_type": "application/json", "allow": null, "body": "{\"detail\":\"z\"}", "body_size": 14},
 {"id": "d", "commitment": "POST /v1/metaserver", "status": 400,
  "content_type": "application/json", "allow": null, "body": "{\"detail\":\"p\"}", "body_size": 14},
 {"id": "e", "commitment": "GET /v1/metaserver", "status": 405,
  "content_type": "application/json", "allow": "POST", "body": "{\"detail\":\"Method Not Allowed\"}", "body_size": 30},
 {"id": "f", "commitment": "GET /agent-status", "status": 400,
  "content_type": "application/json", "allow": null, "body": "{\"detail\":\"s\"}", "body_size": 14},
 {"id": "g", "commitment": "POST /agent-status", "status": 400,
  "content_type": "application/json", "allow": null, "body": "{\"detail\":\"t\"}", "body_size": 14}
]}
JSON
    cp "${tmp}/ref.json" "${tmp}/rust-good.json"
    if ! compare "${tmp}/rust-good.json" "${tmp}/ref.json" "${tmp}/out-good.json" >/dev/null 2>&1; then
        echo "P21_ROUTE_PROBE_SELFTEST=failed identical inputs rejected"
        exit 1
    fi
    sed 's/"status": 400,/"status": 403,/' "${tmp}/ref.json" >"${tmp}/rust-status.json"
    sed 's/\\"detail\\":\\"y\\"/\\"detail\\":\\"Y\\"/' "${tmp}/ref.json" >"${tmp}/rust-body.json"
    sed 's/"status": 400,/"status": 501,/' "${tmp}/ref.json" >"${tmp}/rust-501.json"
    if compare "${tmp}/rust-status.json" "${tmp}/ref.json" "${tmp}/out-bad.json" >/dev/null 2>&1 ||
        compare "${tmp}/rust-body.json" "${tmp}/ref.json" "${tmp}/out-bad.json" >/dev/null 2>&1 ||
        compare "${tmp}/rust-501.json" "${tmp}/ref.json" "${tmp}/out-bad.json" >/dev/null 2>&1; then
        echo "P21_ROUTE_PROBE_SELFTEST=failed mismatch accepted"
        exit 1
    fi
    echo "P21_ROUTE_PROBE_SELFTEST=ok"
    exit 0
fi

if [ "$(uname -s)" != "Linux" ]; then
    echo "p21_route_probe: requires Linux (Rust infer role); run through workflow/linux-gate.sh" >&2
    exit 3
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/p21-probe.XXXXXX")"
server_pid=""
cleanup() {
    if [ -n "${server_pid}" ] && kill -0 "${server_pid}" 2>/dev/null; then
        kill -TERM "${server_pid}" 2>/dev/null || true
        for _ in $(seq 1 20); do
            kill -0 "${server_pid}" 2>/dev/null || break
            sleep 0.25
        done
        kill -KILL "${server_pid}" 2>/dev/null || true
    fi
    rm -rf "${WORK}"
}
trap cleanup EXIT

echo "P21_ROUTE_PROBE_HEAD=$(git rev-parse HEAD)"
REFERENCE_REV="${P21_REFERENCE_REV:-python-reference}"
if ! git rev-parse --verify --quiet "${REFERENCE_REV}^{commit}" >/dev/null; then
    echo "p21_route_probe: cannot resolve frozen reference ${REFERENCE_REV}" >&2
    exit 1
fi
REFERENCE_SHA="$(git rev-parse "${REFERENCE_REV}^{commit}")"
echo "P21_ROUTE_PROBE_REFERENCE=${REFERENCE_REV}@${REFERENCE_SHA}"
mkdir -p "${WORK}/reference"
git archive "${REFERENCE_SHA}" | tar -x -C "${WORK}/reference" || {
    echo "p21_route_probe: cannot materialise the frozen tree" >&2
    exit 1
}

# Build the Rust role from this snapshot.
cargo build --locked -p motor-coordinator-api --bin motor-coordinator \
    >"${WORK}/build.log" 2>&1 || {
    echo "P21_ROUTE_PROBE_BUILD_RC=1"
    tail -n 40 "${WORK}/build.log" >&2
    exit 1
}
BIN="${CARGO_TARGET_DIR:-${ROOT}/target}/debug/motor-coordinator"
[ -x "${BIN}" ] || { echo "p21_route_probe: ${BIN} missing after build" >&2; exit 1; }

read -r INFER_PORT META_PORT < <("${PYTHON_BIN}" - <<'PY'
import socket
sockets = []
ports = []
for _ in range(2):
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    sockets.append(sock)
    ports.append(sock.getsockname()[1])
print(*ports)
for sock in sockets:
    sock.close()
PY
)
[ -n "${INFER_PORT:-}" ] && [ -n "${META_PORT:-}" ] || {
    echo "p21_route_probe: cannot allocate probe ports" >&2
    exit 1
}

cat >"${WORK}/config.json" <<JSON
{
  "api_config": {
    "coordinator_api_host": "127.0.0.1",
    "coordinator_api_infer_port": ${INFER_PORT}
  },
  "inference_workers_config": {
    "num_workers": 1,
    "worker_metaserver_base_port": ${META_PORT}
  },
  "agent_status_config": {
    "enabled": true
  },
  "worker_index": 0
}
JSON

POD_IP=127.0.0.1 "${BIN}" --role infer --config "${WORK}/config.json" \
    >"${WORK}/server.log" 2>&1 &
server_pid=$!

ready=0
for _ in $(seq 1 120); do
    if "${PYTHON_BIN}" - "${INFER_PORT}" "${META_PORT}" <<'PY'
import socket
import sys
for raw in sys.argv[1:]:
    sock = socket.socket()
    sock.settimeout(0.5)
    try:
        sock.connect(("127.0.0.1", int(raw)))
    except OSError:
        raise SystemExit(1)
    finally:
        sock.close()
PY
    then
        ready=1
        break
    fi
    if ! kill -0 "${server_pid}" 2>/dev/null; then
        echo "P21_ROUTE_PROBE_SERVER_RC=1"
        tail -n 40 "${WORK}/server.log" >&2
        exit 1
    fi
    sleep 0.25
done
[ "${ready}" -eq 1 ] || {
    echo "p21_route_probe: Rust role did not become ready" >&2
    tail -n 40 "${WORK}/server.log" >&2
    exit 1
}

"${PYTHON_BIN}" -I tools/parity/p21_route_probe_peer.py rust \
    --infer-url "http://127.0.0.1:${INFER_PORT}" \
    --metaserver-url "http://127.0.0.1:${META_PORT}" \
    --out "${WORK}/rust.json" || {
    echo "P21_ROUTE_PROBE_RUST_PEER_RC=1"
    exit 1
}

"${PYTHON_BIN}" -I tools/parity/p21_route_probe_peer.py reference \
    --tree "${WORK}/reference" \
    --out "${WORK}/reference.json" || {
    echo "P21_ROUTE_PROBE_REFERENCE_PEER_RC=1"
    exit 1
}

if compare "${WORK}/rust.json" "${WORK}/reference.json" "${OUT}"; then
    echo "P21_ROUTE_PROBE_RC=0"
    exit 0
fi
echo "P21_ROUTE_PROBE_RC=1"
tail -n 20 "${WORK}/server.log" >&2 || true
exit 1

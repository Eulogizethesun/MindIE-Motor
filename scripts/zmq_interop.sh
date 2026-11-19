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
# p12 ZMQ interop gate: Python <-> Rust, both directions, byte for byte.
#
#   bash scripts/zmq_interop.sh --direction both --require-bytes \
#       --out out/zmq_interop.json
#   bash scripts/zmq_interop.sh --selftest
#
# `--require-bytes` fails unless every request type produced at least two frames
# (main + zero-copy auxiliary) and both sides saw identical bytes.
#
# Directions are named by who originates the request:
#   py-to-rs  python DEALER client  -> rust ROUTER server
#   rs-to-py  rust DEALER client    -> python ROUTER server
#
# Requires `msgspec` and `pyzmq` in the chosen interpreter (the linux-gate
# venv311 has both). The Rust example is built with `--features runtime`, so this
# must run on Linux (mindie-workload-shm is a POSIX crate).
#
# Exit 0 = interop green; 1 = mismatch/regression; 2 = usage or tooling error.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

DIRECTION="both"
REQUIRE_BYTES=0
OUT="out/zmq_interop.json"
MODE="run"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --direction) DIRECTION="${2:?--direction needs a value}"; shift 2 ;;
        --require-bytes) REQUIRE_BYTES=1; shift ;;
        --out) OUT="${2:?--out needs a path}"; shift 2 ;;
        --selftest) MODE="selftest"; shift ;;
        --help | -h)
            sed -n '14,29p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done
case "${DIRECTION}" in
    both | py-to-rs | rs-to-py) ;;
    *) echo "[FAIL] invalid --direction: ${DIRECTION}" >&2; exit 2 ;;
esac

PYTHON_BIN=""
for candidate in "${MOTOR_INTEROP_PYTHON:-}" python3 python; do
    [[ -n "${candidate}" ]] || continue
    command -v "${candidate}" >/dev/null 2>&1 || continue
    if "${candidate}" -c 'import msgspec, zmq' >/dev/null 2>&1; then
        PYTHON_BIN="${candidate}"
        break
    fi
done
if [[ -z "${PYTHON_BIN}" ]]; then
    echo "[FAIL] no interpreter with msgspec+pyzmq (set MOTOR_INTEROP_PYTHON)" >&2
    exit 2
fi

PEER="${ROOT}/scripts/p12_zmq_interop_peer.py"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/motor-p12-interop.XXXXXX")"
cleanup() {
    jobs -p | xargs -r kill 2>/dev/null || true
    rm -rf "${TMP}"
}
trap cleanup EXIT

wait_ready() {
    local file="$1"
    local attempt
    for attempt in $(seq 1 300); do
        if [[ -s "${file}" ]]; then
            return 0
        fi
        sleep 0.1
    done
    echo "[FAIL] timed out waiting for ${file}" >&2
    return 1
}

if [[ "${MODE}" = "selftest" ]]; then
    # Positive control: identical bytes must pass. Negative control: a tampered
    # auxiliary frame must fail. Proves the comparator is not a rubber stamp.
    good_sender="${TMP}/good_sender.json"
    good_receiver="${TMP}/good_receiver.json"
    bad_receiver="${TMP}/bad_receiver.json"
    cat >"${good_sender}" <<'JSON'
{"role": "client", "cases": [{"name": "confirm_sample", "request_id": "r1",
 "sent_frames_hex": ["81a3", "82a1"], "received_frames_hex": ["81a2"]}]}
JSON
    cat >"${good_receiver}" <<'JSON'
{"role": "server", "cases": [{"name": "confirm_sample", "request_id": "r1",
 "sent_frames_hex": ["81a2"], "received_frames_hex": ["81a3", "82a1"]}]}
JSON
    cat >"${bad_receiver}" <<'JSON'
{"role": "server", "cases": [{"name": "confirm_sample", "request_id": "r1",
 "sent_frames_hex": ["81a2"], "received_frames_hex": ["81a3", "82ff"]}]}
JSON
    if ! "${PYTHON_BIN}" "${PEER}" --mode compare --direction py-to-rs \
        --py-to-rs-sender "${good_sender}" --py-to-rs-receiver "${good_receiver}" \
        --out "${TMP}/selftest-good.json" >/dev/null; then
        echo "[FAIL] positive control rejected identical bytes" >&2
        exit 1
    fi
    if "${PYTHON_BIN}" "${PEER}" --mode compare --direction py-to-rs \
        --py-to-rs-sender "${good_sender}" --py-to-rs-receiver "${bad_receiver}" \
        --out "${TMP}/selftest-bad.json" >/dev/null 2>&1; then
        echo "[FAIL] negative control accepted tampered bytes" >&2
        exit 1
    fi
    echo "[OK] zmq_interop selftest: positive control passed, tampered frame rejected"
    exit 0
fi

echo "[INFO] zmq_interop python=${PYTHON_BIN} direction=${DIRECTION}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${ROOT}/target}"
cargo build -p motor-scheduler --features runtime --example zmq_interop --locked
BIN="${CARGO_TARGET_DIR}/debug/examples/zmq_interop"
[[ -x "${BIN}" ]] || { echo "[FAIL] missing ${BIN}" >&2; exit 2; }

PY_TO_RS_SENDER=""
PY_TO_RS_RECEIVER=""
RS_TO_PY_SENDER=""
RS_TO_PY_RECEIVER=""

if [[ "${DIRECTION}" = "both" || "${DIRECTION}" = "py-to-rs" ]]; then
    echo "[STEP] py-to-rs: python DEALER -> rust ROUTER"
    "${BIN}" --mode server --address "tcp://127.0.0.1:*" \
        --ready "${TMP}/p2r_ready" --out "${TMP}/p2r_rs_server.json" \
        >"${TMP}/p2r_rs_server.log" 2>&1 &
    RS_PID=$!
    wait_ready "${TMP}/p2r_ready"
    "${PYTHON_BIN}" "${PEER}" --mode client \
        --address "$(cat "${TMP}/p2r_ready")" \
        --out "${TMP}/p2r_py_client.json"
    wait "${RS_PID}"
    PY_TO_RS_SENDER="${TMP}/p2r_py_client.json"
    PY_TO_RS_RECEIVER="${TMP}/p2r_rs_server.json"
fi

if [[ "${DIRECTION}" = "both" || "${DIRECTION}" = "rs-to-py" ]]; then
    echo "[STEP] rs-to-py: rust DEALER -> python ROUTER"
    "${PYTHON_BIN}" "${PEER}" --mode server --ready "${TMP}/r2p_ready" \
        --out "${TMP}/r2p_py_server.json" >"${TMP}/r2p_py_server.log" 2>&1 &
    PY_PID=$!
    wait_ready "${TMP}/r2p_ready"
    "${BIN}" --mode client --address "$(cat "${TMP}/r2p_ready")" \
        --fixture "${ROOT}/fixtures/p12/frames.json" \
        --out "${TMP}/r2p_rs_client.json"
    wait "${PY_PID}"
    RS_TO_PY_SENDER="${TMP}/r2p_rs_client.json"
    RS_TO_PY_RECEIVER="${TMP}/r2p_py_server.json"
fi

extra=()
if [[ "${REQUIRE_BYTES}" -eq 1 ]]; then
    extra+=(--require-bytes)
fi
"${PYTHON_BIN}" "${PEER}" --mode compare --direction "${DIRECTION}" \
    --py-to-rs-sender "${PY_TO_RS_SENDER}" \
    --py-to-rs-receiver "${PY_TO_RS_RECEIVER}" \
    --rs-to-py-sender "${RS_TO_PY_SENDER}" \
    --rs-to-py-receiver "${RS_TO_PY_RECEIVER}" \
    --out "${OUT}" \
    "${extra[@]}"

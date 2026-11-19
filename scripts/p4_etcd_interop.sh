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
# Live etcd interop gate for p4-b1 (PLAN.md §p4 细节 / A-14).
#
#   bash workflow/linux-gate.sh --exec scripts/p4_etcd_interop.sh --direction rust-to-python
#   bash workflow/linux-gate.sh --exec scripts/p4_etcd_interop.sh --direction python-to-rust
#   bash workflow/linux-gate.sh --exec scripts/p4_etcd_interop.sh --direction lease-lock
#
# Source of the single-node etcd (A-14, "binary or container, record in a
# decision"): the operator-provided binary `/usr/local/bin/etcd` 3.5.17 on the
# linux-gate runner, started here against a throw-away data dir under /tmp and
# reused by later invocations. See `decisions/p4-etcd-live-interop.md`.
#
# Each direction asserts `count >= 200` and an empty mismatch list; the result
# JSON is written under out/ and echoed on stdout between `P4_ETCD_INTEROP_RESULT`
# markers so the caller can capture it.

set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

ENDPOINT="${MOTOR_ETCD_ENDPOINT:-http://127.0.0.1:2379}"
DIRECTION=""
while [[ "$#" -gt 0 ]]; do
    case "$1" in
        --direction)
            DIRECTION="${2:-}"
            shift 2
            ;;
        --endpoint)
            ENDPOINT="${2:-}"
            shift 2
            ;;
        *)
            echo "p4_etcd_interop: unknown argument $1" >&2
            exit 64
            ;;
    esac
done
if [[ -z "${DIRECTION}" ]]; then
    echo "p4_etcd_interop: --direction is required (rust-to-python|python-to-rust|lease-lock)" >&2
    exit 64
fi
HOSTPORT="${ENDPOINT#http://}"
HOSTPORT="${HOSTPORT#https://}"
HOSTPORT="${HOSTPORT%/}"

if [[ -x /srv/workspace/mindie-motor-gate/venv311/bin/python3 ]]; then
    PYTHON_BIN=/srv/workspace/mindie-motor-gate/venv311/bin/python3
elif [[ -n "${PYTHON_BIN:-}" ]] && command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="$(command -v "${PYTHON_BIN}")"
else
    PYTHON_BIN="$(command -v python3 || command -v python)"
fi
if [[ -z "${PYTHON_BIN}" ]]; then
    echo "p4_etcd_interop: no python interpreter" >&2
    exit 1
fi

ensure_etcd() {
    if curl -fsS --max-time 2 "${ENDPOINT}/version" >/dev/null 2>&1; then
        echo "p4_etcd_interop: reusing running etcd at ${ENDPOINT}" >&2
        return 0
    fi
    if ! command -v etcd >/dev/null 2>&1; then
        echo "p4_etcd_interop: etcd binary is missing" >&2
        return 1
    fi
    local data_dir="${MOTOR_ETCD_DATA_DIR:-/tmp/p4-etcd-interop}"
    local log_file="${MOTOR_ETCD_SERVER_LOG:-/tmp/p4-etcd-interop.log}"
    mkdir -p "${data_dir}"
    setsid nohup etcd \
        --name p4-interop \
        --data-dir "${data_dir}" \
        --listen-client-urls "${ENDPOINT}" \
        --advertise-client-urls "${ENDPOINT}" \
        --listen-peer-urls "http://127.0.0.1:2380" \
        --initial-advertise-peer-urls "http://127.0.0.1:2380" \
        --initial-cluster "p4-interop=http://127.0.0.1:2380" \
        --initial-cluster-state new \
        --initial-cluster-token p4-interop \
        >"${log_file}" 2>&1 </dev/null &
    local waited=0
    while [[ "${waited}" -lt 60 ]]; do
        if curl -fsS --max-time 2 "${ENDPOINT}/version" >/dev/null 2>&1; then
            echo "p4_etcd_interop: started etcd 3.5.x at ${ENDPOINT} (data-dir ${data_dir})" >&2
            return 0
        fi
        sleep 0.5
        waited=$((waited + 1))
    done
    echo "p4_etcd_interop: etcd did not become ready; see ${log_file}" >&2
    tail -n 20 "${log_file}" >&2 || true
    return 1
}

assert_result() {
    local file="$1"
    local direction="$2"
    "${PYTHON_BIN}" -I - "${file}" "${direction}" <<'PY'
import json
import sys

path, direction = sys.argv[1], sys.argv[2]
document = json.load(open(path, encoding="utf-8"))
if direction == "lease-lock":
    failures = document.get("failures") or []
    if failures:
        raise SystemExit(f"{path}: {failures}")
else:
    count = int(document.get("count") or 0)
    mismatches = document.get("mismatches") or []
    if count < 200:
        raise SystemExit(f"{path}: count={count} < 200")
    if mismatches:
        raise SystemExit(f"{path}: {len(mismatches)} mismatch(es): {mismatches[:3]}")
print(f"[OK] {direction}: count={document.get('count')} equal={document.get('equal_count', '-')}")
PY
}

emit_result() {
    local file="$1"
    echo "P4_ETCD_INTEROP_RESULT $(tr -d '\n' <"${file}")"
}

run_direction() {
    local direction="$1"
    local namespace="p4-interop-$(date -u +%Y%m%dT%H%M%SZ)-$$-${direction//-to-/-}"
    local fixture="fixtures/p4/etcd_checksum_cases.json"
    local result
    case "${direction}" in
        rust-to-python)
            result="out/p4-etcd-interop.rust-to-python.json"
            cargo run -q -p motor-rt --features etcd --example etcd_interop -- rust-write \
                --endpoint "${HOSTPORT}" --namespace "${namespace}" --job gate \
                --cases "${fixture}" --out out/p4-etcd-interop.rust-write.json || return 1
            "${PYTHON_BIN}" -I scripts/p4_etcd_interop_peer.py --direction rust-to-python \
                --endpoint "${ENDPOINT}" --namespace "${namespace}" --job gate \
                --fixture "${fixture}" --out "${result}" || return 1
            ;;
        python-to-rust)
            result="out/p4-etcd-interop.python-to-rust.json"
            "${PYTHON_BIN}" -I scripts/p4_etcd_interop_peer.py --direction python-to-rust \
                --endpoint "${ENDPOINT}" --namespace "${namespace}" --job gate \
                --fixture "${fixture}" --out out/p4-etcd-interop.python-write.json || return 1
            cargo run -q -p motor-rt --features etcd --example etcd_interop -- rust-verify \
                --endpoint "${HOSTPORT}" --namespace "${namespace}" --job gate \
                --manifest out/p4-etcd-interop.python-write.json --out "${result}" || return 1
            ;;
        lease-lock)
            result="out/p4-etcd-interop.lease-lock.json"
            cargo run -q -p motor-rt --features etcd --example etcd_interop -- lease-lock \
                --endpoint "${HOSTPORT}" --namespace "${namespace}" --job gate \
                --out "${result}" || return 1
            ;;
        *)
            echo "p4_etcd_interop: unknown direction ${direction}" >&2
            return 64
            ;;
    esac
    assert_result "${result}" "${direction}" || return 1
    emit_result "${result}"
    echo "p4_etcd_interop: ${direction} namespace=${namespace}" >&2
}

ensure_etcd || exit 1
echo "p4_etcd_interop: endpoint=${ENDPOINT} direction=${DIRECTION} python=${PYTHON_BIN}" >&2
run_direction "${DIRECTION}"

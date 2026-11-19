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
# p22 etcd reverse read (PLAN §p22 细节 / A34 "Rust 写 → Python 读").
#
#   bash workflow/linux-gate.sh --exec scripts/p22_etcd_readback.sh
#   bash scripts/p22_etcd_readback.sh [--endpoint http://127.0.0.1:2379] [--out out/p22-etcd-readback.json]
#
# The Rust half writes the frozen p4 checksum corpus through the same v3 JSON
# gateway; the Python half is `scripts/p22_etcd_peer.py`, which must **not**
# import `motor` (p22 deletes the package) and compares the stored payloads with
# the fixture's frozen `expected_checksum`.
#
# Markers consumed by `record_phase_gate.sh` (id p22-etcd-readback):
#   P22_ETCD_READBACK=ok
#   P22_ETCD_CASES=<n>   (>= 200)
#
# Exit 0 = read-back passed, 1 = FAIL, 2 = usage/tooling error.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1
mkdir -p out

ENDPOINT="${MOTOR_ETCD_ENDPOINT:-http://127.0.0.1:2379}"
OUT="out/p22-etcd-readback.json"
FIXTURE="fixtures/p4/etcd_checksum_cases.json"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --endpoint) ENDPOINT="${2:?--endpoint requires a URL}"; shift 2 ;;
        --out) OUT="${2:?--out requires a path}"; shift 2 ;;
        --fixture) FIXTURE="${2:?--fixture requires a path}"; shift 2 ;;
        --help | -h)
            sed -n '11,25p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "p22_etcd_readback: unknown argument $1" >&2
            exit 2
            ;;
    esac
done

HOSTPORT="${ENDPOINT#http://}"
HOSTPORT="${HOSTPORT#https://}"
HOSTPORT="${HOSTPORT%/}"

if [[ -x /srv/workspace/mindie-motor-gate/venv311/bin/python3 ]]; then
    PYTHON_BIN=/srv/workspace/mindie-motor-gate/venv311/bin/python3
elif command -v python3 >/dev/null 2>&1; then
    PYTHON_BIN=python3
elif command -v python >/dev/null 2>&1; then
    PYTHON_BIN=python
else
    echo "p22_etcd_readback: no python interpreter" >&2
    exit 2
fi

ensure_etcd() {
    if curl -fsS --max-time 2 "${ENDPOINT}/version" >/dev/null 2>&1; then
        echo "p22_etcd_readback: reusing running etcd at ${ENDPOINT}" >&2
        return 0
    fi
    if ! command -v etcd >/dev/null 2>&1; then
        echo "p22_etcd_readback: etcd binary is missing (local open)" >&2
        return 2
    fi
    local data_dir="${MOTOR_ETCD_DATA_DIR:-/tmp/p22-etcd-readback}"
    local log_file="${MOTOR_ETCD_SERVER_LOG:-/tmp/p22-etcd-readback.log}"
    mkdir -p "${data_dir}"
    setsid nohup etcd \
        --name p22-readback \
        --data-dir "${data_dir}" \
        --listen-client-urls "${ENDPOINT}" \
        --advertise-client-urls "${ENDPOINT}" \
        --listen-peer-urls "http://127.0.0.1:2380" \
        --initial-advertise-peer-urls "http://127.0.0.1:2380" \
        --initial-cluster "p22-readback=http://127.0.0.1:2380" \
        --initial-cluster-state new \
        --initial-cluster-token p22-readback \
        >"${log_file}" 2>&1 </dev/null &
    local waited=0
    while [[ "${waited}" -lt 60 ]]; do
        if curl -fsS --max-time 2 "${ENDPOINT}/version" >/dev/null 2>&1; then
            echo "p22_etcd_readback: started etcd 3.5.x at ${ENDPOINT} (data-dir ${data_dir})" >&2
            return 0
        fi
        sleep 0.5
        waited=$((waited + 1))
    done
    echo "p22_etcd_readback: etcd did not become ready; see ${log_file}" >&2
    tail -n 20 "${log_file}" >&2 || true
    return 1
}

ensure_etcd
etcd_rc=$?
if [[ ${etcd_rc} -ne 0 ]]; then
    exit ${etcd_rc}
fi

NAMESPACE="p22-readback-$(date -u +%Y%m%dT%H%M%SZ)-$$"
if ! cargo run -q -p motor-rt --features etcd --example etcd_interop -- rust-write \
    --endpoint "${HOSTPORT}" --namespace "${NAMESPACE}" --job gate \
    --cases "${FIXTURE}" --out out/p22-etcd-rust-write.json; then
    echo "[FAIL] p22_etcd_readback: Rust write leg failed" >&2
    exit 1
fi

if ! "${PYTHON_BIN}" -I scripts/p22_etcd_peer.py \
    --endpoint "${ENDPOINT}" --namespace "${NAMESPACE}" --job gate \
    --fixture "${FIXTURE}" --out "${OUT}"; then
    echo "P22_ETCD_READBACK=failed" >&2
    exit 1
fi
# PLAN §p22 细节: `P22_ETCD_CASES=<n>` with n>=200 is part of the id's marker.
CASES="$("${PYTHON_BIN}" -I -c 'import json,sys;print(int(json.load(open(sys.argv[1],encoding="utf-8")).get("count") or 0))' "${OUT}" 2>/dev/null || echo 0)"
if [[ -z "${CASES}" || "${CASES}" -lt 200 ]]; then
    echo "P22_ETCD_CASES=${CASES:-0}" >&2
    echo "[FAIL] p22_etcd_readback: fewer than 200 cases (PLAN §p22 细节)" >&2
    exit 1
fi
echo "P22_ETCD_CASES=${CASES}"
echo "P22_ETCD_READBACK=ok"
echo "p22_etcd_readback: namespace=${NAMESPACE} out=${OUT}" >&2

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
# Parity driver (record/check split; A12).
#
#   bash scripts/parity.sh --smoke
#   bash scripts/parity.sh --area <config|zmq|shm|stream|http> --dump-only
#   bash scripts/parity.sh --area <config|zmq|shm|stream|http> --check
#
# `--dump-only` is dev-only (collection). `--check` is CI read-only and never writes
# fixtures. Recording against Rust output is rejected by tools/parity/record.py.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

PYTHON_BIN="${PYTHON_BIN:-python3}"
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

AREA=""
MODE=""
SMOKE="false"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --smoke) SMOKE="true"; shift ;;
        --area) AREA="${2:?--area requires a name}"; shift 2 ;;
        --dump-only) MODE="dump"; shift ;;
        --check) MODE="check"; shift ;;
        --help | -h)
            sed -n '11,21p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

if [[ "${SMOKE}" == "true" ]]; then
    echo "=== parity smoke: fixture integrity ==="
    "${PYTHON_BIN}" -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json
    echo "=== parity smoke: conformance harness ==="
    cargo test -p motor-conformance --locked
    echo "[OK] parity smoke"
    exit 0
fi

if [[ -z "${AREA}" || -z "${MODE}" ]]; then
    echo "usage: $0 --smoke | --area <name> --dump-only|--check" >&2
    exit 2
fi

case "${AREA}" in
    config | zmq | shm | stream)
        if [[ "${MODE}" == "dump" ]]; then
            echo "[NOT-RUN] ${AREA} collection is dev-only and arrives with the owning phase;"
            echo "          fixtures for ${AREA} are already recorded under fixtures/${AREA}/."
            exit 0
        fi
        "${PYTHON_BIN}" -I tools/parity/record.py --check \
            --manifest fixtures/MANIFEST.json --kind "${AREA}"
        ;;
    http)
        if [[ "${MODE}" == "dump" ]]; then
            if [[ "$(uname -s 2>/dev/null || echo unknown)" == MINGW* || "$(uname -s 2>/dev/null || echo unknown)" == MSYS* ]]; then
                echo "[ERROR] http route collection imports the POSIX scheduler stack (fcntl);" >&2
                echo "        run --dump-only/--check on the linux-gate execution surface." >&2
                exit 1
            fi
            "${PYTHON_BIN}" tools/parity/collect_http.py --out out/parity/http/routes.json
            exit 0
        fi
        if [[ ! -f fixtures/http/routes-expected.json ]]; then
            echo "[ERROR] fixtures/http/routes-expected.json is not recorded yet" >&2
            exit 1
        fi
        if [[ ! -f out/parity/http/routes.json ]]; then
            echo "[ERROR] out/parity/http/routes.json is missing; run --dump-only first" >&2
            exit 1
        fi
        bash scripts/check_route_set.sh \
            --expect fixtures/http/routes-expected.json \
            --actual out/parity/http/routes.json
        ;;
    *)
        echo "unknown area: ${AREA}" >&2
        exit 2
        ;;
esac

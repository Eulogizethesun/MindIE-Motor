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
# Execute an ELF member *from inside the packaged wheel* (p7 fix-up).
#
#   bash scripts/wheel_internal_bin.sh --wheel dist/motor-*.whl \
#       --member motor/node_manager/bin/motor-kv-shim -- --kind memcache-ls --print-argv
#
# The published artifact is the wheel, not `target/release`; asserting the shim
# there is the only evidence that p22's image installs the same binary.
set -euo pipefail

WHEEL=""
MEMBER=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --wheel) WHEEL="${2:?--wheel requires a path}"; shift 2 ;;
        --wheel=*) WHEEL="${1#--wheel=}"; shift ;;
        --member) MEMBER="${2:?--member requires a wheel member path}"; shift 2 ;;
        --member=*) MEMBER="${1#--member=}"; shift ;;
        --) shift; break ;;
        --help | -h)
            sed -n '12,22p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

if [[ -z "${WHEEL}" || -z "${MEMBER}" ]]; then
    echo "[FAIL] --wheel and --member are required" >&2
    exit 2
fi
if [[ ! -f "${WHEEL}" ]]; then
    echo "[FAIL] wheel does not exist: ${WHEEL}" >&2
    exit 2
fi
if ! unzip -l "${WHEEL}" | awk -v member="${MEMBER}" '$4 == member {found=1} END {exit found ? 0 : 1}'; then
    echo "[FAIL] ${WHEEL} has no exact member ${MEMBER}" >&2
    exit 1
fi

TMP="$(mktemp -d "${TMPDIR:-/tmp}/wheel-member.XXXXXX")"
trap 'rm -rf "${TMP}"' EXIT
unzip -p "${WHEEL}" "${MEMBER}" > "${TMP}/bin"
chmod +x "${TMP}/bin"
exec "${TMP}/bin" "$@"

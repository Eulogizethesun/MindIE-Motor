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
# Frozen-reference gate: a directory's file digests must match a recorded listing.
#
#   bash scripts/check_frozen_refs.sh --path <dir> --expect <sha256-file>
#
# The listing format is the output of:
#   (cd <dir> && find . -type f -print0 | sort -z | xargs -0 sha256sum)
# Exit 0 = unchanged; 1 = drifted/missing; 2 = usage error.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

TARGET=""
EXPECT=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --path) TARGET="${2:?--path requires a directory}"; shift 2 ;;
        --expect) EXPECT="${2:?--expect requires a file}"; shift 2 ;;
        --help | -h)
            sed -n '11,20p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

if [[ -z "${TARGET}" || -z "${EXPECT}" ]]; then
    echo "usage: $0 --path <dir> --expect <sha256-file>" >&2
    exit 2
fi
if [[ ! -d "${TARGET}" ]]; then
    echo "[ERROR] path is not a directory: ${TARGET}" >&2
    exit 2
fi
if [[ ! -f "${EXPECT}" ]]; then
    echo "[ERROR] expected digest list missing: ${EXPECT}" >&2
    exit 2
fi

actual="$(mktemp)"
trap 'rm -f "${actual}"' EXIT
# `__pycache__`/`*.pyc` are untracked interpreter artifacts (platform- and
# version-specific); the frozen listing covers source files only. The `*`/space
# marker after the digest differs between GNU coreutils and Git Bash, so both
# sides are normalized to two spaces.
(
    cd "${TARGET}"
    find . -type f \
        ! -path '*/__pycache__/*' \
        ! -name '*.pyc' \
        -print0 | sort -z | xargs -0 sha256sum 2>/dev/null |
        sed -E 's/^([0-9a-f]{64}) [ *]/\1  /' || true
) > "${actual}"

if diff -u "${EXPECT}" "${actual}" >/tmp/motor_frozen_refs.diff 2>&1; then
    echo "[OK] frozen references unchanged: ${TARGET} ($(wc -l < "${EXPECT}") files)"
    exit 0
fi

echo "[FAIL] frozen references drifted: ${TARGET}" >&2
sed -n '1,80p' /tmp/motor_frozen_refs.diff >&2
exit 1

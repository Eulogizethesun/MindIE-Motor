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
# Every tracked .rs file must start with the Mulan PSL v2 header (A11).
#   bash scripts/check_rust_header.sh [--all]
# Exit 0 = all headers present; 1 = violations.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

if [[ ! -d .git ]]; then
    echo "[ERROR] not a git worktree: ${ROOT}" >&2
    exit 1
fi

violations=0
while IFS= read -r file; do
    [[ -z "${file}" ]] && continue
    head5="$(sed -n '1,5p' "${file}")"
    if [[ "${head5}" != *"Copyright (c) Huawei Technologies Co., Ltd."* ]]; then
        echo "[FAIL] missing Huawei copyright header: ${file}" >&2
        violations=$((violations + 1))
        continue
    fi
    head10="$(sed -n '1,10p' "${file}")"
    if ! grep -qE 'Mulan PSL v2|SPDX-License-Identifier: Apache-2\.0' <<<"${head10}"; then
        echo "[FAIL] header declares neither Mulan PSL v2 nor an SPDX Apache-2.0 derivative: ${file}" >&2
        violations=$((violations + 1))
    fi
done < <(git ls-files '*.rs')

if [[ "${violations}" -ne 0 ]]; then
    echo "[ERROR] ${violations} Rust file(s) violate the license-header contract." >&2
    exit 1
fi
echo "[OK] Rust license headers: all tracked .rs files carry a Huawei copyright and a Mulan PSL v2 or SPDX Apache-2.0 header."

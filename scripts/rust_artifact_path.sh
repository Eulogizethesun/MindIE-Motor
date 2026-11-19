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
# Unified Rust artifact path resolver (A11).
#
# Sourced by build.sh / scripts/ensure_rust.sh / tools, or executed as a CLI:
#   bash scripts/rust_artifact_path.sh --target-dir
#   bash scripts/rust_artifact_path.sh --bin kv-conductor
#   bash scripts/rust_artifact_path.sh --lib mindie_workload_shm
#
# Workspace target (p0+) wins; per-crate legacy target/ is kept as a fallback so
# a pre-workspace checkout still resolves artifacts.

set -euo pipefail

motor_repo_root() {
    if [[ -n "${MOTOR_REPO_ROOT:-}" ]]; then
        printf '%s\n' "${MOTOR_REPO_ROOT}"
        return 0
    fi
    local here
    here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
    printf '%s\n' "$(cd "${here}/.." && pwd)"
}

# Print the workspace target dir (honours CARGO_TARGET_DIR).
motor_workspace_target_dir() {
    local root
    root="$(motor_repo_root)"
    if [[ -n "${CARGO_TARGET_DIR:-}" ]]; then
        printf '%s\n' "${CARGO_TARGET_DIR}"
        return 0
    fi
    printf '%s\n' "${root}/target"
}

# Print the legacy per-crate target dir for a repo-relative crate path.
motor_legacy_target_dir() {
    local crate_rel="$1"
    printf '%s\n' "$(motor_repo_root)/${crate_rel}/target"
}

motor_bin_suffix() {
    case "$(uname -s)" in
        MINGW* | MSYS* | CYGWIN*) printf '%s\n' ".exe" ;;
        *) printf '%s\n' "" ;;
    esac
}

motor_dylib_suffix() {
    case "$(uname -s)" in
        MINGW* | MSYS* | CYGWIN*) printf '%s\n' ".dll" ;;
        Darwin) printf '%s\n' ".dylib" ;;
        *) printf '%s\n' ".so" ;;
    esac
}

# Resolve a binary: workspace target first, then the legacy crate target.
#   motor_resolve_bin <bin-name> <legacy-crate-rel> [profile=release]
motor_resolve_bin() {
    local bin_name="$1"
    local legacy_crate="$2"
    local profile="${3:-release}"
    local suffix candidate
    suffix="$(motor_bin_suffix)"
    for candidate in \
        "$(motor_workspace_target_dir)/${profile}/${bin_name}${suffix}" \
        "$(motor_legacy_target_dir "${legacy_crate}")/${profile}/${bin_name}${suffix}"; do
        if [[ -f "${candidate}" ]]; then
            printf '%s\n' "${candidate}"
            return 0
        fi
    done
    return 1
}

# Resolve a cdylib: workspace target first, then the legacy crate target.
#   motor_resolve_lib <lib-name-without-suffix> <legacy-crate-rel> [profile=release]
motor_resolve_lib() {
    local lib_name="$1"
    local legacy_crate="$2"
    local profile="${3:-release}"
    local suffix candidate prefix
    suffix="$(motor_dylib_suffix)"
    prefix="lib"
    [[ "${suffix}" == ".dll" ]] && prefix=""
    for candidate in \
        "$(motor_workspace_target_dir)/${profile}/${prefix}${lib_name}${suffix}" \
        "$(motor_legacy_target_dir "${legacy_crate}")/${profile}/${prefix}${lib_name}${suffix}"; do
        if [[ -f "${candidate}" ]]; then
            printf '%s\n' "${candidate}"
            return 0
        fi
    done
    return 1
}

# --- CLI ---------------------------------------------------------------------

if [[ "${BASH_SOURCE[0]}" == "${0}" ]]; then
    action="${1:-}"
    shift || true
    case "${action}" in
        --target-dir)
            motor_workspace_target_dir
            ;;
        --bin)
            bin_name="${1:?--bin requires a name}"
            profile="release"
            [[ "${2:-}" == "--profile" ]] && profile="${3:-release}"
            motor_resolve_bin "${bin_name}" "motor/kv_conductor" "${profile}"
            ;;
        --lib)
            lib_name="${1:?--lib requires a name}"
            profile="release"
            [[ "${2:-}" == "--profile" ]] && profile="${3:-release}"
            motor_resolve_lib "${lib_name}" "motor/coordinator/workload_shm_rs" "${profile}"
            ;;
        --help | -h | "")
            sed -n '11,20p' "${BASH_SOURCE[0]}"
            ;;
        *)
            echo "unknown argument: ${action}" >&2
            exit 2
            ;;
    esac
fi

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

set -euo pipefail

# This script builds the motor wheel package.

# Allow verbosity control: set VERBOSE=1 to see full logs.
VERBOSE=${VERBOSE:-0}

# Clean up any existing build artifacts that might cause import issues.
rm -rf build/
rm -rf motor.egg-info/
rm -rf dist/

# p22 (PLAN §p22 细节): VERSION is the single version source. The wheel is
# pure data — no protobuf generation, no motor/ Python package and no
# version.info; every artifact is a motor-* ELF plus data_files.
MOTOR_VERSION="$(tr -d '[:space:]' <./VERSION)"
if [[ -z "${MOTOR_VERSION}" ]]; then
  echo "Error: failed to read a version from ./VERSION" >&2
  exit 1
fi
echo "Using motor_version=${MOTOR_VERSION}"

# --- Rust toolchain (CI / Docker / host) ---
# Jenkins often has rustup under $HOME/.cargo or /root/.cargo while the job PATH
# does not. Nightly previously skipped native crates and shipped an empty wheel.
# Source cargo env first. rustup only if a crate actually needs compiling:
# missing lib/*.so or bin/motor-kv-conductor, or an explicit SKIP_*=0 force-rebuild.
# Existing artifacts skip cargo (and rustup). Offline: SKIP_RUST_INSTALL=1 plus
# WORKLOAD_SHM_PREBUILT or an already-copied .so.
#
# Default: reuse lib/*.so and bin/motor-kv-conductor when those files already exist.
# SKIP_WORKLOAD_SHM_BUILD=0 / SKIP_KV_CONDUCTOR_BUILD=0 force a rebuild after
# .rs changes. SKIP_RUST_BUILD=1 fills both SKIP flags if they were unset.

KV_CONDUCTOR_DIR="./motor/kv_conductor"
KV_CONDUCTOR_BIN_DIR="$KV_CONDUCTOR_DIR/bin"
# p0 G8: the bin target is motor-* (all Motor processes are /usr/local/bin/motor-*).
KV_CONDUCTOR_BIN="$KV_CONDUCTOR_BIN_DIR/motor-kv-conductor"
WORKLOAD_SHM_DIR="./motor/coordinator/workload_shm_rs"
WORKLOAD_SHM_LIB_DIR="$WORKLOAD_SHM_DIR/lib"
WORKLOAD_SHM_LIB="$WORKLOAD_SHM_LIB_DIR/libmindie_workload_shm.so"

# shellcheck disable=SC1091
source ./scripts/ensure_rust.sh
# shellcheck disable=SC1091
source ./scripts/rust_artifact_path.sh
motor_apply_skip_rust_build_shorthand
motor_source_cargo_env || true

_shm_needs_cargo="0"
if [[ -z "${WORKLOAD_SHM_PREBUILT:-}" ]]; then
    if [[ ! -f "$WORKLOAD_SHM_LIB" ]] || motor_var_is_explicit_zero SKIP_WORKLOAD_SHM_BUILD; then
        _shm_needs_cargo="1"
    fi
fi
_kv_needs_cargo="0"
if [[ -z "${KV_CONDUCTOR_PREBUILT:-}" && "${SKIP_KV_CONDUCTOR_BUILD:-0}" != "1" ]]; then
    if [[ ! -f "$KV_CONDUCTOR_BIN" ]] || motor_var_is_explicit_zero SKIP_KV_CONDUCTOR_BUILD; then
        _kv_needs_cargo="1"
    fi
fi

if ! motor_cargo_usable; then
    if [[ "$_shm_needs_cargo" != "1" && "$_kv_needs_cargo" != "1" ]]; then
        echo "native artifacts already present; skip rustup."
    elif [[ "$_shm_needs_cargo" == "1" && ! -f "$WORKLOAD_SHM_LIB" && -z "${WORKLOAD_SHM_PREBUILT:-}" ]]; then
        echo "=== rust toolchain ==="
        if ! motor_ensure_cargo; then
            echo "[ERROR] refusing to emit dist/motor-*.whl: cargo is required to compile libmindie_workload_shm.so." >&2
            echo "  Coordinator cannot start without this library (no Python ledger fallback)." >&2
            echo "  Install Rust, or set WORKLOAD_SHM_PREBUILT, or copy the .so into $WORKLOAD_SHM_LIB_DIR/." >&2
            echo "  Offline: SKIP_RUST_INSTALL=1 plus a prebuilt library." >&2
            exit 1
        fi
    else
        echo "=== rust toolchain ==="
        if ! motor_ensure_cargo; then
            echo "[WARNING] cargo unavailable; will reuse existing workload-shm if present and skip kv-conductor compile."
        fi
    fi
fi

# No usable cargo means no Rust crate can compile. That is a hard failure for
# workload-shm (unless PREBUILT / existing lib/*.so). It is not a conductor skip.
# kv-conductor WARNING-skip is only for conductor-specific deps (libzmq / g++ for
# zmq-sys) or a failed conductor cargo build after cargo itself is usable.

# --- Required workload-shm (coordinator) build ---
# Default: reuse motor/coordinator/workload_shm_rs/lib/libmindie_workload_shm.so
# if it already exists. Compile only when the file is missing (or when
# SKIP_WORKLOAD_SHM_BUILD=0 is set explicitly to force a rebuild after .rs changes).
# PREBUILT always copies over lib/. Missing .so after this step is a hard error.

echo "=== workload-shm ==="

if [[ -n "${WORKLOAD_SHM_PREBUILT:-}" ]]; then
    if [[ ! -f "$WORKLOAD_SHM_PREBUILT" ]]; then
        echo "[ERROR] WORKLOAD_SHM_PREBUILT='$WORKLOAD_SHM_PREBUILT' does not exist."
        exit 1
    fi
    mkdir -p "$WORKLOAD_SHM_LIB_DIR"
    cp "$WORKLOAD_SHM_PREBUILT" "$WORKLOAD_SHM_LIB"
    chmod +x "$WORKLOAD_SHM_LIB"
    echo "workload-shm library ready (pre-built): $WORKLOAD_SHM_LIB"

elif [[ -f "$WORKLOAD_SHM_LIB" ]] && ! motor_var_is_explicit_zero SKIP_WORKLOAD_SHM_BUILD; then
    echo "workload-shm library ready (existing, skip cargo): $WORKLOAD_SHM_LIB"

elif motor_cargo_usable; then
    if [[ "${SKIP_WORKLOAD_SHM_BUILD:-0}" == "1" ]]; then
        echo "[WARNING] SKIP_WORKLOAD_SHM_BUILD=1 ignored because $WORKLOAD_SHM_LIB is missing."
    fi
    echo "Building workload-shm from source (cargo build --release)..."
    (
        cd "$WORKLOAD_SHM_DIR" || exit 1
        cargo build --release
    )
    # Workspace layout (p0+): cargo emits to <repo>/target/release; keep the legacy
    # per-crate target/ as a fallback via the shared resolver (A11).
    _shm_built="$(motor_resolve_lib mindie_workload_shm motor/coordinator/workload_shm_rs release || true)"
    if [[ -z "${_shm_built}" || ! -f "${_shm_built}" ]]; then
        echo "[ERROR] refusing to emit dist/motor-*.whl: cargo build --release did not produce libmindie_workload_shm.so." >&2
        echo "  searched: $(motor_workspace_target_dir)/release and ${WORKLOAD_SHM_DIR}/target/release" >&2
        echo "  Coordinator cannot start without libmindie_workload_shm.so (no Python ledger fallback)." >&2
        exit 1
    fi
    mkdir -p "$WORKLOAD_SHM_LIB_DIR"
    cp "$_shm_built" "$WORKLOAD_SHM_LIB"
    chmod +x "$WORKLOAD_SHM_LIB"
    echo "workload-shm library ready (cargo-built): $WORKLOAD_SHM_LIB"

elif [[ -f "$WORKLOAD_SHM_LIB" ]]; then
    echo "workload-shm library ready (existing, no cargo): $WORKLOAD_SHM_LIB"

else
    echo "[ERROR] refusing to emit dist/motor-*.whl: libmindie_workload_shm.so is missing and cargo is unavailable." >&2
    echo "  Coordinator cannot start without this library (no Python ledger fallback)." >&2
    echo "  Options:" >&2
    echo "    1. WORKLOAD_SHM_PREBUILT=/path/to/libmindie_workload_shm.so bash build.sh" >&2
    echo "    2. cp /path/to/libmindie_workload_shm.so $WORKLOAD_SHM_LIB_DIR/ && bash build.sh" >&2
    echo "    3. Unset SKIP_RUST_INSTALL and retry (build.sh installs rustup), or install cargo on PATH" >&2
    echo "  SKIP_RUST_BUILD=1 / SKIP_WORKLOAD_SHM_BUILD=1 only reuse an existing .so; they do not" >&2
    echo "  authorize a first-time build without one." >&2
    exit 1
fi

if [[ ! -f "$WORKLOAD_SHM_LIB" ]]; then
    echo "[ERROR] refusing to emit dist/motor-*.whl: $WORKLOAD_SHM_LIB is missing after the workload-shm build step." >&2
    echo "  cargo/prebuilt must produce libmindie_workload_shm.so before pip wheel." >&2
    echo "  Coordinator cannot start without this library (no Python ledger fallback)." >&2
    exit 1
fi

echo ""

# --- Optional kv-conductor ---
# Default: reuse motor/kv_conductor/bin/motor-kv-conductor if present.
# Compile only when the binary is missing (conductor-specific skip if no zmq/g++).
# SKIP_KV_CONDUCTOR_BUILD=0 forces cargo even when bin/ exists.
# SKIP_KV_CONDUCTOR_BUILD=1 never compiles; omits the crate if bin/ is also missing.
# This script never apt-installs libzmq.

echo "=== kv-conductor ==="

_kv_ready="0"

if [[ -n "${KV_CONDUCTOR_PREBUILT:-}" ]]; then
    if [[ ! -f "$KV_CONDUCTOR_PREBUILT" ]]; then
        echo "[ERROR] KV_CONDUCTOR_PREBUILT='$KV_CONDUCTOR_PREBUILT' does not exist."
        exit 1
    fi
    mkdir -p "$KV_CONDUCTOR_BIN_DIR"
    cp "$KV_CONDUCTOR_PREBUILT" "$KV_CONDUCTOR_BIN"
    chmod +x "$KV_CONDUCTOR_BIN"
    echo "kv-conductor binary ready (pre-built): $KV_CONDUCTOR_BIN"
    _kv_ready="1"

elif [[ -f "$KV_CONDUCTOR_BIN" ]] && ! motor_var_is_explicit_zero SKIP_KV_CONDUCTOR_BUILD; then
    echo "kv-conductor binary ready (existing, skip cargo): $KV_CONDUCTOR_BIN"
    _kv_ready="1"

elif [[ "${SKIP_KV_CONDUCTOR_BUILD:-0}" == "1" ]]; then
    echo "SKIP_KV_CONDUCTOR_BUILD=1: skipping kv-conductor cargo build."

elif motor_cargo_usable && motor_zmq_available; then
    echo "Building kv-conductor from source (cargo build --release)..."
    if motor_try_kv_conductor_cargo_build "$KV_CONDUCTOR_DIR" "$KV_CONDUCTOR_BIN"; then
        echo "kv-conductor binary ready (cargo-built): $KV_CONDUCTOR_BIN"
        _kv_ready="1"
    else
        echo "[WARNING] kv-conductor compile failed (libzmq / g++ / zmq-sys); omitting this optional crate."
    fi

elif motor_cargo_usable; then
    echo "[WARNING] libzmq headers / pkg-config libzmq not found; skipping kv-conductor (conductor-only dep)."
    echo "  Official Motor images install libzmq3-dev (or zeromq-devel) + pkg-config."
    echo "  Explicit skip remains: SKIP_KV_CONDUCTOR_BUILD=1 bash build.sh"
fi

if [[ "$_kv_ready" != "1" ]]; then
    if [[ -f "$KV_CONDUCTOR_BIN" ]]; then
        echo "kv-conductor binary ready (existing, no rebuild): $KV_CONDUCTOR_BIN"
    else
        rm -rf "$KV_CONDUCTOR_BIN_DIR"
        echo "kv-conductor omitted from the wheel (optional)."
        echo "  To pack it: install libzmq headers + pkg-config, or set KV_CONDUCTOR_PREBUILT."
    fi
fi

echo ""

# --- NodeManager binary (p6) ---
# A8 startup path: the wheel must carry bin/motor-node-manager so the
# dispatcher can select the Rust NodeManager. Unlike kv-conductor this is not
# optional for p6: a failed build leaves the wheel without the binary and the
# p6 wheel gate fails loudly.
echo "=== node-manager ==="

NODE_MANAGER_BIN_DIR="./motor/node_manager/bin"
NODE_MANAGER_BIN="$NODE_MANAGER_BIN_DIR/motor-node-manager"

if [[ "${SKIP_NODE_MANAGER_BUILD:-0}" == "1" && -f "$NODE_MANAGER_BIN" ]]; then
    echo "node-manager binary ready (existing, SKIP_NODE_MANAGER_BUILD=1): $NODE_MANAGER_BIN"
elif motor_cargo_usable; then
    echo "Building node-manager from source (cargo build --release --features aux)..."
    if ! cargo build --release --locked -p motor-node-manager --features aux; then
        echo "[ERROR] cargo build -p motor-node-manager --features aux failed; the wheel would lack bin/motor-node-manager." >&2
        exit 1
    fi
    _nm_built="$(motor_resolve_bin motor-node-manager crates/motor-node-manager release || true)"
    if [[ -z "${_nm_built}" || ! -f "${_nm_built}" ]]; then
        echo "[ERROR] refusing to emit dist/motor-*.whl: motor-node-manager was not produced." >&2
        exit 1
    fi
    mkdir -p "$NODE_MANAGER_BIN_DIR"
    cp "$_nm_built" "$NODE_MANAGER_BIN"
    chmod +x "$NODE_MANAGER_BIN"
    # p7 (R35-6): the KV payload launcher is the only third-party entry point;
    # the published wheel must carry it from the same aux build.
    _shim_built="$(motor_resolve_bin motor-kv-shim crates/motor-node-manager release || true)"
    if [[ -z "${_shim_built}" || ! -f "${_shim_built}" ]]; then
        echo "[ERROR] refusing to emit dist/motor-*.whl: motor-kv-shim was not produced by --features aux." >&2
        exit 1
    fi
    cp "$_shim_built" "$NODE_MANAGER_BIN_DIR/motor-kv-shim"
    chmod +x "$NODE_MANAGER_BIN_DIR/motor-kv-shim"
    echo "node-manager binary ready (cargo-built): $NODE_MANAGER_BIN"
    echo "kv-shim binary ready (cargo-built): $NODE_MANAGER_BIN_DIR/motor-kv-shim"
else
    echo "[ERROR] cargo is required to build motor-node-manager for the wheel." >&2
    exit 1
fi

echo ""

# --- Controller binary (p8) ---
# A8 startup path: the wheel must carry bin/motor-controller so
# scripts/motor-run can select the Rust Controller. Like the NodeManager
# binary this is mandatory: a failed build fails the wheel gate loudly.
echo "=== controller ==="

CONTROLLER_BIN_DIR="./motor/controller/bin"
CONTROLLER_BIN="$CONTROLLER_BIN_DIR/motor-controller"

if [[ "${SKIP_CONTROLLER_BUILD:-0}" == "1" && -f "$CONTROLLER_BIN" ]]; then
    echo "controller binary ready (existing, SKIP_CONTROLLER_BUILD=1): $CONTROLLER_BIN"
elif motor_cargo_usable; then
    echo "Building controller from source (cargo build --release)..."
    if ! cargo build --release --locked -p motor-controller; then
        echo "[ERROR] cargo build -p motor-controller failed; the wheel would lack bin/motor-controller." >&2
        exit 1
    fi
    _ctrl_built="$(motor_resolve_bin motor-controller crates/motor-controller release || true)"
    if [[ -z "${_ctrl_built}" || ! -f "${_ctrl_built}" ]]; then
        echo "[ERROR] refusing to emit dist/motor-*.whl: motor-controller was not produced." >&2
        exit 1
    fi
    mkdir -p "$CONTROLLER_BIN_DIR"
    cp "$_ctrl_built" "$CONTROLLER_BIN"
    chmod +x "$CONTROLLER_BIN"
    echo "controller binary ready (cargo-built): $CONTROLLER_BIN"
else
    echo "[ERROR] cargo is required to build motor-controller for the wheel." >&2
    exit 1
fi

echo ""

# --- Coordinator binary (p17) ---
# A8 role path: the wheel must carry bin/motor-coordinator; the Python daemon
# supervises it per role (`--role obs|mgmt`). Mandatory: a failed build fails
# the wheel gate loudly.
echo "=== coordinator ==="

COORDINATOR_BIN_DIR="./motor/coordinator/bin"
COORDINATOR_BIN="$COORDINATOR_BIN_DIR/motor-coordinator"
COORDINATOR_REGISTER_BIN="$COORDINATOR_BIN_DIR/motor-register"

if [[ "${SKIP_COORDINATOR_BUILD:-0}" == "1" && -f "$COORDINATOR_BIN" && -f "$COORDINATOR_REGISTER_BIN" ]]; then
    echo "coordinator binaries ready (existing, SKIP_COORDINATOR_BUILD=1): $COORDINATOR_BIN $COORDINATOR_REGISTER_BIN"
elif motor_cargo_usable; then
    echo "Building coordinator from source (cargo build --release --locked)..."
    if ! cargo build --release --locked -p motor-coordinator-api --bin motor-coordinator \
        || ! cargo build --release --locked -p motor-coordinator-api --bin motor-register; then
        echo "[ERROR] cargo build -p motor-coordinator-api failed; the wheel would lack bin/motor-coordinator or bin/motor-register." >&2
        exit 1
    fi
    _coord_built="$(motor_resolve_bin motor-coordinator crates/motor-coordinator-api release || true)"
    _register_built="$(motor_resolve_bin motor-register crates/motor-coordinator-api release || true)"
    if [[ -z "${_coord_built}" || ! -f "${_coord_built}" || -z "${_register_built}" || ! -f "${_register_built}" ]]; then
        echo "[ERROR] refusing to emit dist/motor-*.whl: motor-coordinator/motor-register was not produced." >&2
        exit 1
    fi
    mkdir -p "$COORDINATOR_BIN_DIR"
    cp "$_coord_built" "$COORDINATOR_BIN"
    cp "$_register_built" "$COORDINATOR_REGISTER_BIN"
    chmod +x "$COORDINATOR_BIN" "$COORDINATOR_REGISTER_BIN"
    echo "coordinator binaries ready (cargo-built): $COORDINATOR_BIN $COORDINATOR_REGISTER_BIN"
else
    echo "[ERROR] cargo is required to build motor-coordinator/motor-register for the wheel." >&2
    exit 1
fi

echo ""

# --- Deployer binaries (p19 deployer + p20 tools) ---
# A16: the deployer entry bypasses the runtime dispatcher, but the published
# wheel must still carry the Rust deployer as the exact member
# motor/deployer/bin/motor-deploy (PLAN §p19 细节); p20 adds the three `tools`
# members probe/prestop/tools (PLAN §p20 细节 `p20-wheel`). Mandatory: failure
# here fails the wheel gate loudly.
echo "=== deployer ==="

DEPLOYER_BIN_DIR="./motor/deployer/bin"
DEPLOYER_BINS=(motor-deploy motor-probe motor-prestop motor-tools)

_all_present=1
for _name in "${DEPLOYER_BINS[@]}"; do
    [ -f "$DEPLOYER_BIN_DIR/$_name" ] || _all_present=0
done

if [[ "${SKIP_DEPLOYER_BUILD:-0}" == "1" && "${_all_present}" == "1" ]]; then
    echo "deployer binaries ready (existing, SKIP_DEPLOYER_BUILD=1): ${DEPLOYER_BINS[*]}"
elif motor_cargo_usable; then
    echo "Building deployer + tools from source (cargo build --release --locked)..."
    if ! cargo build --release --locked -p motor-deployer --features tools --bins; then
        echo "[ERROR] cargo build -p motor-deployer --features tools failed; the wheel would lack the deployer/tools members." >&2
        exit 1
    fi
    mkdir -p "$DEPLOYER_BIN_DIR"
    for _name in "${DEPLOYER_BINS[@]}"; do
        _built="$(motor_resolve_bin "$_name" crates/motor-deployer release || true)"
        if [[ -z "${_built}" || ! -f "${_built}" ]]; then
            echo "[ERROR] refusing to emit dist/motor-*.whl: $_name was not produced." >&2
            exit 1
        fi
        cp "$_built" "$DEPLOYER_BIN_DIR/$_name"
        chmod +x "$DEPLOYER_BIN_DIR/$_name"
        echo "deployer binary ready (cargo-built): $DEPLOYER_BIN_DIR/$_name"
    done
else
    echo "[ERROR] cargo is required to build motor-deployer for the wheel." >&2
    exit 1
fi

echo ""

# p22: data_files ship `capabilities/runtime-dispatch.json` straight from the
# repository tree; no package staging into motor/ anymore.

echo "Building wheel package with pip wheel (PEP517)... (VERBOSE=${VERBOSE})"

# Default index stays tuna (master). Override when that host returns 403, e.g.
#   PIP_INDEX_URL=https://repo.huaweicloud.com/repository/pypi/simple
# Isolation still downloads setuptools from the index; if that fails, retry
# --no-build-isolation (needs setuptools/wheel already installed).
PIP_INDEX_URL="${PIP_INDEX_URL:-https://pypi.tuna.tsinghua.edu.cn/simple}"
if [[ -z "${PIP_TRUSTED_HOST:-}" ]]; then
    _pip_host="${PIP_INDEX_URL#*://}"
    PIP_TRUSTED_HOST="${_pip_host%%/*}"
fi
echo "pip wheel index: ${PIP_INDEX_URL} (trusted-host=${PIP_TRUSTED_HOST})"

motor_pip_wheel() {
    local cmd=(python -m pip wheel . --no-deps --use-pep517 -w dist
        -i "${PIP_INDEX_URL}" --trusted-host "${PIP_TRUSTED_HOST}")
    if [[ "${1:-}" == "no-isolation" ]]; then
        cmd+=(--no-build-isolation)
    fi
    if [[ "${VERBOSE}" -eq 0 ]]; then
        cmd+=(-q)
    fi
    "${cmd[@]}"
}

rm -rf dist/
mkdir -p dist
if ! motor_pip_wheel isolation; then
    echo "[WARNING] pep517 isolation failed (mirror 403/unreachable). Retrying with --no-build-isolation."
    # Isolation usually dies before writing a wheel; wipe anyway so a partial
    # motor-*.whl cannot sit next to the retry output. Dockerfile installs
    # dist/motor*.whl as a glob and must see exactly one file.
    rm -f dist/motor-*.whl
    motor_pip_wheel no-isolation
fi

WHEEL_PATH="$(ls -t dist/motor-*.whl 2>/dev/null | head -n1 || true)"
if [[ -z "${WHEEL_PATH}" || ! -f "${WHEEL_PATH}" ]]; then
    echo "[ERROR] pip wheel did not produce dist/motor-*.whl" >&2
    exit 1
fi
# Drop any extra motor-*.whl (same-name overwrite is the common case; keep a
# single gated file so pip install dist/motor*.whl cannot pick two archives).
for _extra in dist/motor-*.whl; do
    if [[ "${_extra}" != "${WHEEL_PATH}" ]]; then
        echo "[WARNING] removing extra wheel ${_extra}; keeping gated ${WHEEL_PATH}" >&2
        rm -f "${_extra}"
    fi
done
if ! "${PYTHON_BIN_FOR_WHEEL:-python}" tools/deploy/motor_wheel.py assert-shm "${WHEEL_PATH}"
then
    echo "[ERROR] refusing to keep ${WHEEL_PATH}: archive is missing libmindie_workload_shm.so." >&2
    echo "  Coordinator cannot start without this library (no Python ledger fallback)." >&2
    rm -f "${WHEEL_PATH}"
    exit 1
fi
if [[ -f "$KV_CONDUCTOR_BIN" ]]; then
    if ! "${PYTHON_BIN_FOR_WHEEL:-python}" tools/deploy/motor_wheel.py assert-kv "${WHEEL_PATH}"
    then
        echo "[ERROR] refusing to keep ${WHEEL_PATH}: kv-conductor was built but is missing from the archive." >&2
        rm -f "${WHEEL_PATH}"
        exit 1
    fi
    echo "wheel kv-conductor verified: ${WHEEL_PATH}"
fi
echo "wheel native lib verified: ${WHEEL_PATH}"

# pep517 emits motor-*-py3-none-any.whl (filename + WHEEL Tag). Native
# .so/binaries are arch-specific, so retag both to linux_x86_64 / linux_aarch64.
WHEEL_PATH="$("${PYTHON_BIN_FOR_WHEEL:-python}" tools/deploy/motor_wheel.py retag "${WHEEL_PATH}" "${MOTOR_VERSION}")"
if [[ -z "${WHEEL_PATH}" || ! -f "${WHEEL_PATH}" ]]; then
    echo "[ERROR] failed to retag motor wheel with the host architecture" >&2
    exit 1
fi
echo "wheel package: ${WHEEL_PATH}"

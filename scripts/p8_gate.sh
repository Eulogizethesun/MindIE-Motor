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
# p8 single phase gate (PLAN §p8 细节). Run on the linux-gate snapshot:
#
#   bash workflow/linux-gate.sh --exec scripts/p8_gate.sh
#   bash workflow/linux-gate.sh --exec scripts/p8_gate.sh --selftest
#
# Steps: live etcd + Python-written snapshot -> crate tests (named targets,
# etcd_restore really runs) -> rust contract superset (provenance freshness,
# ≥7 themes, baseline/skips) -> python rollback contract -> dispatcher ->
# exact wheel member -> fixture append-only. Every step prints P8_* markers and
# the exit code is the sum of the step rcs.
set -u

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

VENV="/srv/workspace/mindie-motor-gate/venv311"
if [ -d "${VENV}/bin" ]; then
    export PATH="${VENV}/bin:${PATH}"
fi

ETCD_ENDPOINT="${P8_ETCD_ENDPOINT:-http://127.0.0.1:2379}"
export P8_ETCD_ENDPOINT="${ETCD_ENDPOINT}"
HOSTPORT="${ETCD_ENDPOINT#http://}"
HOSTPORT="${HOSTPORT#https://}"
HOSTPORT="${HOSTPORT%/}"
P8_ETCD_HOST="${HOSTPORT%%:*}"
P8_ETCD_PORT="${HOSTPORT##*:}"
export P8_ETCD_HOST P8_ETCD_PORT
# Both implementations namespace keys with POD_NAMESPACE/JOB_NAME.
export POD_NAMESPACE="${POD_NAMESPACE:-}"
export JOB_NAME="${JOB_NAME:-}"
export MOTOR_TEST_NO_INSTALL=1

PYTHON_BIN="$(command -v python3 || command -v python)"
if [ -z "${PYTHON_BIN}" ]; then
    echo "P8_GATE no python interpreter" >&2
    exit 2
fi

ensure_etcd() {
    if curl -fsS --max-time 2 "${ETCD_ENDPOINT}/version" >/dev/null 2>&1; then
        echo "P8_ETCD=reused endpoint=${ETCD_ENDPOINT}"
        return 0
    fi
    if ! command -v etcd >/dev/null 2>&1 || ! command -v etcdctl >/dev/null 2>&1; then
        echo "P8_ETCD=missing (etcd/etcdctl not installed); the p8 etcd_restore gate must not skip" >&2
        return 1
    fi
    local data_dir="${P8_ETCD_DATA_DIR:-/tmp/p8-etcd-gate}"
    local log_file="${P8_ETCD_LOG:-/tmp/p8-etcd-gate.log}"
    mkdir -p "${data_dir}"
    setsid nohup etcd \
        --name p8-gate \
        --data-dir "${data_dir}" \
        --listen-client-urls "${ETCD_ENDPOINT}" \
        --advertise-client-urls "${ETCD_ENDPOINT}" \
        --listen-peer-urls "http://127.0.0.1:2380" \
        --initial-advertise-peer-urls "http://127.0.0.1:2380" \
        --initial-cluster "p8-gate=http://127.0.0.1:2380" \
        --initial-cluster-state new \
        --initial-cluster-token p8-gate \
        >"${log_file}" 2>&1 </dev/null &
    local waited=0
    while [ "${waited}" -lt 60 ]; do
        if curl -fsS --max-time 2 "${ETCD_ENDPOINT}/version" >/dev/null 2>&1; then
            echo "P8_ETCD=started endpoint=${ETCD_ENDPOINT} data_dir=${data_dir}"
            return 0
        fi
        sleep 0.5
        waited=$((waited + 1))
    done
    echo "P8_ETCD=start-failed log=${log_file}" >&2
    tail -n 20 "${log_file}" >&2 || true
    return 1
}

etcd_version_check() {
    local version
    version="$(curl -fsS --max-time 3 "${ETCD_ENDPOINT}/version" 2>/dev/null \
        | "${PYTHON_BIN}" -I -c 'import json,sys; print(json.load(sys.stdin).get("etcdserver", ""))' 2>/dev/null || true)"
    echo "P8_ETCD_VERSION=${version}"
    if [ "${version}" != "3.5.17" ]; then
        echo "P8_ETCD_VERSION_FAIL expected 3.5.17 (PLAN §Phases p8)" >&2
        return 1
    fi
    return 0
}

etcd_prefix_reset() {
    if ! command -v etcdctl >/dev/null 2>&1; then
        echo "P8_ETCD_PREFIX_FAIL etcdctl missing; cannot prove the reused prefix is empty" >&2
        return 1
    fi
    etcdctl --endpoints="${ETCD_ENDPOINT}" del --prefix /controller/instance_assembler >/dev/null 2>&1 || true
    local keys
    keys="$(etcdctl --endpoints="${ETCD_ENDPOINT}" get --prefix --keys-only /controller/instance_assembler 2>/dev/null | sed '/^$/d' | wc -l)"
    echo "P8_ETCD_PREFIX_KEYS=${keys}"
    if [ "${keys}" -ne 0 ]; then
        echo "P8_ETCD_PREFIX_FAIL reused instance prefix is not empty" >&2
        return 1
    fi
    echo "P8_ETCD_PREFIX_EMPTY=ok"
    return 0
}

attempt_log() {
    local prefix="$1" n=1
    while [ -e "out/${prefix}.attempt${n}.log" ]; do
        n=$((n + 1))
    done
    printf 'out/%s.attempt%d.log\n' "${prefix}" "${n}"
}

# ---------------------------------------------------------------------------
# Self-test: theme counter, wheel member registry and append-only count parser.
# ---------------------------------------------------------------------------
selftest() {
    local rc=0
    echo "=== P8_SELFTEST ==="
    local tmp
    tmp="$(mktemp -d)"
    python3 - "${tmp}/seven.xml" "${tmp}/six.xml" <<'PY'
import sys

def write(path, themes):
    cases = "".join(
        f'<testcase classname="tests.contract.controller.test_{theme}_contract.Test{theme.title().replace("_", "")}Contract" name="t"/>'
        for theme in themes
    )
    open(path, "w", encoding="utf-8").write(
        f'<testsuites><testsuite name="pytest">{cases}</testsuite></testsuites>'
    )

write(sys.argv[1], ["heartbeat", "instance_status", "observer", "event_pusher", "etcd_restore", "standby", "observability"])
write(sys.argv[2], ["heartbeat", "instance_status", "observer", "event_pusher", "etcd_restore", "standby"])
PY
    if python3 -I scripts/p8_check_contract_themes.py "${tmp}/seven.xml" >/dev/null; then
        echo "P8_SELFTEST_THEMES_PASS=ok"
    else
        echo "P8_SELFTEST_THEMES_PASS=failed"
        rc=1
    fi
    if python3 -I scripts/p8_check_contract_themes.py "${tmp}/six.xml" >/dev/null 2>&1; then
        echo "P8_SELFTEST_THEMES_REJECT=failed (six themes accepted)"
        rc=1
    else
        echo "P8_SELFTEST_THEMES_REJECT=ok"
    fi
    if python3 -I - <<'PY'
import json, sys
members = json.load(open("capabilities/wheel-expect.json", encoding="utf-8"))["required_members"]
sys.exit(0 if "motor/controller/bin/motor-controller" in members else 1)
PY
    then
        echo "P8_SELFTEST_WHEEL_MEMBER=ok"
    else
        echo "P8_SELFTEST_WHEEL_MEMBER=failed"
        rc=1
    fi
    if python3 -I - <<'PY'
import sys
text = "manifest append-only: fixtures/manifests/p8.json appended 1 entr(y/ies)"
appended = int(text.rsplit("appended", 1)[1].split()[0])
sys.exit(0 if appended == 1 else 1)
PY
    then
        echo "P8_SELFTEST_APPEND_PARSER=ok"
    else
        echo "P8_SELFTEST_APPEND_PARSER=failed"
        rc=1
    fi
    if python3 -I - <<'PY'
def accepted(version):
    return version == "3.5.17"
if not accepted("3.5.17") or accepted("3.4.1") or accepted(""):
    raise SystemExit(1)
print("P8_SELFTEST_ETCD_VERSION=ok")
PY
    then
        echo "P8_SELFTEST_ETCD_VERSION_CASE=ok"
    else
        echo "P8_SELFTEST_ETCD_VERSION_CASE=failed"
        rc=1
    fi
    rm -rf "${tmp}"
    echo "P8_SELFTEST_RC=${rc}"
    return "${rc}"
}

if [ "${1:-}" = "--selftest" ]; then
    selftest
    exit $?
fi

overall=0
step() {
    name="$1"; shift
    echo "=== P8_STEP ${name} ==="
    "$@"
    rc=$?
    echo "P8_STEP_RC ${name}=${rc}"
    [ "$rc" -eq 0 ] || overall=$((overall + rc))
    return 0
}

# 1) live etcd + Python-written snapshot
ensure_etcd || { echo "P8_GATE_OVERALL_RC=3"; exit 3; }
etcd_version_check || { echo "P8_GATE_OVERALL_RC=1"; exit 1; }
etcd_prefix_reset || { echo "P8_GATE_OVERALL_RC=1"; exit 1; }
python3 scripts/p8_etcd_snapshot.py --host "${P8_ETCD_HOST}" --port "${P8_ETCD_PORT}"
snapshot_rc=$?
echo "P8_SNAPSHOT_RC=${snapshot_rc}"
[ "${snapshot_rc}" -eq 0 ] || overall=$((overall + snapshot_rc + 1))

# 2) named targets: --list >=1 for every p8 target
NAMED_TARGETS="state_machine_matrix heartbeat_guard event_pusher api_contract api_routes assembler etcd_restore observability observer_contract"
for target in ${NAMED_TARGETS}; do
    list_out="$(cargo test -p motor-controller --locked --test "${target}" -- --list 2>&1)"
    list_rc=$?
    count="$(printf '%s\n' "${list_out}" | grep -c ': test$')"
    echo "P8_LIST ${target} rc=${list_rc} count=${count}"
    if [ "${list_rc}" -ne 0 ] || [ "${count}" -lt 1 ]; then
        echo "P8_LIST_FAIL ${target}"
        overall=$((overall + 1))
    fi
done

# 3) crate tests (etcd_restore really runs against the live etcd)
step crate-tests cargo test -p motor-controller --locked

# 4) upstream frozen layers
step upstream-p2 cargo test -p motor-types -p motor-protocol --locked

# 5) rust contract superset + provenance freshness + theme coverage
GATE_START_EPOCH="$(date +%s)"
echo "P8_GATE_START_EPOCH=${GATE_START_EPOCH}"
unset MOTOR_RUNTIME MOTOR_RUNTIME_COORDINATOR MOTOR_RUNTIME_COORDINATOR_ROLE MOTOR_RUNTIME_NODEMANAGER 2>/dev/null || true
export MOTOR_RUNTIME_CONTROLLER=rust
export MOTOR_RUNTIME_STRICT=1
echo "P8_ENV MOTOR_RUNTIME_CONTROLLER=${MOTOR_RUNTIME_CONTROLLER} MOTOR_RUNTIME_STRICT=${MOTOR_RUNTIME_STRICT} MOTOR_TEST_NO_INSTALL=${MOTOR_TEST_NO_INSTALL} P8_ETCD_ENDPOINT=${P8_ETCD_ENDPOINT}"
cargo build --release --locked -p motor-controller
BIN_DIR="${CARGO_TARGET_DIR:-$PWD/target}/release"
export MOTOR_RUNTIME_BIN_DIR="${BIN_DIR}"
if [ -x "${BIN_DIR}/motor-controller" ]; then
    echo "P8_BIN_DIR=${BIN_DIR}"
else
    echo "P8_BIN_MISSING=${BIN_DIR}/motor-controller"
    overall=$((overall + 1))
fi
step contract-rust bash tests/run_tests.sh tests/config tests/common tests/contract/controller/ \
    --junitxml out/p8-contract-rust.xml --meta out/p8-contract-rust.meta.json

echo "=== P8_STEP provenance ==="
python3 -I - "${GATE_START_EPOCH}" <<'PY'
import json, os, sys
epoch = float(sys.argv[1])
path = "out/runtime_provenance.json"
if os.stat(path).st_mtime < epoch:
    raise SystemExit("P8_PROVENANCE_STALE")
row = json.load(open(path, encoding="utf-8"))["components"]["controller"]
if not (row["actual"] == "rust" and row["degraded"] is False and row["binary_sha256"]):
    raise SystemExit(f"P8_PROVENANCE_ROW_INVALID {row}")
print("P8_PROVENANCE_OK=rust")
PY
provenance_rc=$?
echo "P8_PROVENANCE_RC=${provenance_rc}"
[ "${provenance_rc}" -eq 0 ] || overall=$((overall + provenance_rc))

step baseline-rust python3 -I scripts/check_pytest_baseline.py \
    --junit out/p8-contract-rust.xml --platform linux \
    --meta out/p8-contract-rust.meta.json --scope tests/contract/controller/
step skips-rust python3 -I tools/parity/check_skips.py \
    --junit out/p8-contract-rust.xml --platform linux
step themes python3 -I scripts/p8_check_contract_themes.py out/p8-contract-rust.xml

# 6) python rollback contract superset
export MOTOR_RUNTIME_CONTROLLER=python
export MOTOR_RUNTIME_STRICT=0
step contract-python bash tests/run_tests.sh tests/config tests/common tests/contract/controller/ \
    --junitxml out/p8-contract-python.xml --meta out/p8-contract-python.meta.json
step baseline-python python3 -I scripts/check_pytest_baseline.py \
    --junit out/p8-contract-python.xml --platform linux \
    --meta out/p8-contract-python.meta.json --scope tests/contract/controller/
step skips-python python3 -I tools/parity/check_skips.py \
    --junit out/p8-contract-python.xml --platform linux
echo "=== P8_STEP provenance-python ==="
python3 -I - "${GATE_START_EPOCH}" <<'PY'
import json, os, sys
epoch = float(sys.argv[1])
path = "out/runtime_provenance.json"
if os.stat(path).st_mtime < epoch:
    raise SystemExit("P8_PROVENANCE_PYTHON_STALE")
row = json.load(open(path, encoding="utf-8"))["components"]["controller"]
if row["actual"] != "python":
    raise SystemExit(f"P8_PROVENANCE_PYTHON_INVALID {row}")
print("P8_PROVENANCE_PYTHON=ok")
PY
provenance_python_rc=$?
echo "P8_PROVENANCE_PYTHON_RC=${provenance_python_rc}"
[ "${provenance_python_rc}" -eq 0 ] || overall=$((overall + provenance_python_rc))

# 7) dispatcher selection (rust)
unset MOTOR_RUNTIME_CONTROLLER MOTOR_RUNTIME_STRICT
echo "=== P8_STEP dispatcher ==="
entry="$(MOTOR_RUNTIME_BIN_DIR="${BIN_DIR}" MOTOR_RUNTIME_CONTROLLER=rust MOTOR_RUNTIME_STRICT=1 \
    bash scripts/motor-run --component controller --print-entry)"
entry_rc=$?
echo "P8_DISPATCH_ENTRY=${entry} rc=${entry_rc}"
dispatch_rc=1
if [ "${entry_rc}" -eq 0 ]; then
    case "${entry}" in
        *motor.controller.main*) dispatch_rc=1 ;;
        *motor-controller) dispatch_rc=0 ;;
        *) dispatch_rc=1 ;;
    esac
fi
echo "P8_DISPATCH_RC=${dispatch_rc}"
[ "${dispatch_rc}" -eq 0 ] || overall=$((overall + 1))

# 8) wheel: build through the official entry, then exact member + wheel gate
echo "=== P8_STEP build-wheel ==="
SKIP_WORKLOAD_SHM_BUILD=0 SKIP_KV_CONDUCTOR_BUILD=0 SKIP_NODE_MANAGER_BUILD=0 bash build.sh
build_rc=$?
echo "P8_BUILD_RC=${build_rc}"
[ "${build_rc}" -eq 0 ] || overall=$((overall + build_rc + 1))
step wheel bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist
echo "=== P8_STEP wheel-member ==="
python3 -I - <<'PY'
import json, sys
members = json.load(open("capabilities/wheel-expect.json", encoding="utf-8"))["required_members"]
if "motor/controller/bin/motor-controller" not in members:
    raise SystemExit("P8_WHEEL_MEMBER_NOT_REGISTERED")
print("P8_WHEEL_MEMBER_REGISTERED=ok")
PY
member_rc=$?
echo "P8_WHEEL_MEMBER_RC=${member_rc}"
[ "${member_rc}" -eq 0 ] || overall=$((overall + member_rc))

# 9) fixture manifest + append-only (baseline before the p8 shard existed)
# linux-gate checks out a detached commit without tags; recreate the frozen
# reference tag locally so record.py can bind `git_commit` (A12/A37).
if ! git rev-parse -q --verify refs/tags/python-reference >/dev/null 2>&1; then
    if git cat-file -e bed3374ca0bd41b06dba99381a52d90cb5b7c62e^{commit} 2>/dev/null; then
        git tag python-reference bed3374ca0bd41b06dba99381a52d90cb5b7c62e
        echo "P8_TAG=recreated python-reference"
    else
        echo "P8_TAG_MISSING=python-reference commit absent"
    fi
fi
step record python3 -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json
echo "=== P8_STEP append-only ==="
append_out="$(python3 -I scripts/check_manifest_append_only.py --at da61d31d^ --path fixtures/manifests/p8.json 2>&1)"
append_rc=$?
printf '%s\n' "${append_out}"
echo "P8_APPEND_RC=${append_rc}"
if [ "${append_rc}" -eq 0 ]; then
    appended="$(printf '%s\n' "${append_out}" | sed -n 's/.*appended \([0-9][0-9]*\).*/\1/p' | tail -n1)"
    echo "P8_APPENDED=${appended}"
    if [ "${appended:-0}" -ne 2 ]; then
        echo "P8_APPENDED_FAIL expected 2 (state-machine matrix + assembler snapshot)"
        overall=$((overall + 1))
    fi
else
    overall=$((overall + append_rc))
fi

echo "P8_GATE_OVERALL_RC=${overall}"

# 10) common closing actions (a) not-proven check and (c) resolution audit,
#     each with its own attempt log (R38-7) so the gate can register them.
echo "=== P8_STEP closing-a ==="
CLOSING_A="$(attempt_log p8-closing-a)"
bash scripts/write_not_proven.sh --phase p8 --check >"${CLOSING_A}" 2>&1
closing_a_rc=$?
echo "P8_CLOSING_A=${CLOSING_A} rc=${closing_a_rc}"
[ "${closing_a_rc}" -eq 0 ] || { cat "${CLOSING_A}" >&2; overall=$((overall + closing_a_rc)); }

echo "=== P8_STEP closing-c ==="
CLOSING_C="$(attempt_log p8-closing-c)"
bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p8 >"${CLOSING_C}" 2>&1
closing_c_rc=$?
echo "P8_CLOSING_C=${CLOSING_C} rc=${closing_c_rc}"
[ "${closing_c_rc}" -eq 0 ] || { cat "${CLOSING_C}" >&2; overall=$((overall + closing_c_rc)); }

echo "P8_GATE_OVERALL_RC=${overall}"
exit "${overall}"

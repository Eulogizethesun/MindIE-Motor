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
# p7 single phase gate (PLAN §Phases p7 + §p7 细节, owner p7 fix-up).
#
#   bash workflow/linux-gate.sh --exec scripts/p7_gate.sh
#   bash scripts/p7_gate.sh --probe-execution-layer   # missing-capability probe (deferred evidence)
#   bash scripts/p7_gate.sh --selftest
#
# Steps: aux crate tests (named targets listed) -> vLLM event golden -> aux
# build into the published wheel (exact motor-kv-shim member + wheel-internal
# ELF) -> rust-only contract three-piece (superset + scope checker + provenance
# freshness) -> python rollback contract -> feature gate.
set -u

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

probe_one() {
    name="$1"
    if command -v "${name}" >/dev/null 2>&1; then
        echo "P7_PROBE ${name}=present path=$(command -v "${name}")"
    else
        echo "P7_MISSING ${name}"
    fi
}

if [ "${1:-}" = "--probe-execution-layer" ]; then
    # A34.3f: a real "capability missing" probe. The linux-gate wrapper prints the
    # source_head/snapshot identity lines around this output.
    probe_one npu-smi
    probe_one dscli
    probe_one docker
    if python3 -c 'import kubernetes' >/dev/null 2>&1; then
        echo "P7_PROBE kubernetes=present"
    else
        echo "P7_MISSING kubernetes"
    fi
    echo "P7_PROBE_OVERALL_RC=0"
    exit 0
fi

if [ "${1:-}" = "--selftest" ]; then
    rc=0
    out="$(PATH=/nonexistent probe_one npu-smi)"
    case "${out}" in
        *"P7_MISSING npu-smi"*) ;;
        *) echo "[FAIL] p7 gate selftest: missing command not reported" >&2; rc=1 ;;
    esac
    out="$(probe_one sh)"
    case "${out}" in
        *"P7_PROBE sh=present"*) ;;
        *) echo "[FAIL] p7 gate selftest: present command not reported" >&2; rc=1 ;;
    esac
    if [ "${rc}" -eq 0 ]; then
        echo "[OK] p7 gate selftest: probe classifier reports missing/present"
    fi
    echo "P7_SELFTEST_RC=${rc}"
    exit "${rc}"
fi

VENV="/srv/workspace/mindie-motor-gate/venv311"
if [ -d "${VENV}/bin" ]; then
    export PATH="${VENV}/bin:${PATH}"
fi

overall=0
run_step() {
    name="$1"
    shift
    echo "=== P7_STEP ${name} ==="
    "$@"
    rc=$?
    echo "P7_STEP_RC ${name}=${rc}"
    [ "${rc}" -eq 0 ] || overall=1
    return 0
}

echo "P7_GATE_START_EPOCH=$(date +%s)"
GATE_START_EPOCH="$(date +%s)"

# 1) aux crate tests + named target non-emptiness (A12.11)
run_step CRATE_TESTS cargo test -p motor-node-manager --features aux --locked
for target in kv_launcher_argv yuanrong_lifecycle kv_shim_supervision; do
    run_step "LIST_${target}" bash -c "cargo test -p motor-node-manager --features aux --locked --test ${target} -- --list | awk '/: test\$/ {found=1} END {exit found ? 0 : 1}'"
done

# 2) vLLM event msgspec golden (Python reference fixture)
run_step VLLM_GOLDEN cargo test -p kv-conductor --test vllm_event_map_golden --locked

# 3) published artifact: aux build -> wheel exact member -> wheel-internal ELF
run_step BUILD env SKIP_WORKLOAD_SHM_BUILD=1 SKIP_KV_CONDUCTOR_BUILD=1 SKIP_NODE_MANAGER_BUILD=0 bash build.sh
run_step WHEEL_GATE bash scripts/wheel_gate.sh --expect capabilities/wheel-expect.json --wheel-dir dist
python3 -I -c 'import json,sys;sys.exit(0 if "motor/node_manager/bin/motor-kv-shim" in json.load(open("capabilities/wheel-expect.json"))["required_members"] else 1)' \
    && echo "P7_WHEEL_EXPECT_MEMBER=ok" || { echo "P7_WHEEL_EXPECT_MEMBER=missing"; overall=1; }
WHEEL="$(find dist -maxdepth 1 -name 'motor-*.whl' -print -quit)"
if [ -n "${WHEEL}" ]; then
    PROBE_CFG="$(mktemp /tmp/p7-kv-config.XXXXXX.json)"
    PROBE_DIR="$(mktemp -d /tmp/p7-kv-conf.XXXXXX)"
    mkdir -p "${PROBE_DIR}/conf"
    : > "${PROBE_DIR}/conf/mmc-local-standalone.conf"
    : > "${PROBE_DIR}/conf/mmc-local-inprocess.conf"
    cat > "${PROBE_CFG}" <<JSON
{"motor_deploy_config":{"hardware_type":"800I-A3"},
 "kv_cache_store_config":{"backend":"memcache","local_service_mode":"standalone",
   "local_config_path":"${PROBE_DIR}/conf/mmc-local-standalone.conf"},
 "motor_engine_union_config":{}}
JSON
    export MOTOR_KV_STORE_PYTHON="${MOTOR_KV_STORE_PYTHON:-python3}"
    export ROLE=union
    if bash scripts/wheel_internal_bin.sh --wheel "${WHEEL}" --member motor/node_manager/bin/motor-kv-shim \
        -- --kind memcache-ls --config "${PROBE_CFG}" --print-argv > /tmp/p7-shim-argv.json; then
        python3 -I -c 'import json,sys;d=json.load(open("/tmp/p7-shim-argv.json"));sys.exit(0 if d.get("argv") else 1)' \
            && echo "P7_WHEEL_SHIM_PRINT_ARGV=ok" || { echo "P7_WHEEL_SHIM_PRINT_ARGV=failed"; overall=1; }
    else
        echo "P7_WHEEL_SHIM_PRINT_ARGV=failed"
        overall=1
    fi
    if MOTOR_KV_STORE_PYTHON=/nonexistent bash scripts/wheel_internal_bin.sh --wheel "${WHEEL}" \
        --member motor/node_manager/bin/motor-kv-shim -- --kind memcache-ls --config "${PROBE_CFG}" \
        >/tmp/p7-shim-fail.out 2>/tmp/p7-shim-fail.err; then
        echo "P7_SHIM_FAIL_CLOSED=failed(rc=0)"
        overall=1
    else
        echo "P7_SHIM_FAIL_CLOSED=ok stderr=$(tr '\n' ' ' </tmp/p7-shim-fail.err)"
    fi
    rm -f "${PROBE_CFG}"
    rm -rf "${PROBE_DIR}"
else
    echo "P7_WHEEL_MISSING"
    overall=1
fi

# 4) rust-only contract three-piece: superset + scope checker + provenance
export MOTOR_RUNTIME_NODEMANAGER=rust
export MOTOR_RUNTIME_STRICT=1
export MOTOR_TEST_NO_INSTALL=1
echo "P7_ENV MOTOR_RUNTIME_NODEMANAGER=${MOTOR_RUNTIME_NODEMANAGER} MOTOR_RUNTIME_STRICT=${MOTOR_RUNTIME_STRICT} MOTOR_TEST_NO_INSTALL=${MOTOR_TEST_NO_INSTALL}"
run_step CONTRACT_RUST bash tests/run_tests.sh tests/config tests/common tests/contract/node_manager/ \
    --junitxml out/p7-contract-rust.xml --meta out/p7-contract-rust.meta.json \
    --deselect=tests/common/utils/test_process_title.py::test_node_manager_main_does_not_reset_title
# The excluded test asserts that the *Python* entry point does not reset the
# process title. Under MOTOR_RUNTIME_NODEMANAGER=rust the entry point must exec
# the Rust binary, so that assertion is not applicable; it is covered by the
# python rollback leg below and by the A12.10b full-suite differential.
python3 -I -c 'import os,sys;sys.exit(0 if os.stat("out/runtime_provenance.json").st_mtime>=float(sys.argv[1]) else 1)' "${GATE_START_EPOCH}" \
    && echo "P7_PROVENANCE_FRESH=ok" || { echo "P7_PROVENANCE_FRESH=stale"; overall=1; }
python3 -I -c 'import json;c=json.load(open("out/runtime_provenance.json"))["components"]["node-manager"];assert c["actual"]=="rust" and c["degraded"] is False and c["binary_sha256"]' \
    && echo "P7_PROVENANCE_NODEMANAGER=ok" || { echo "P7_PROVENANCE_NODEMANAGER=failed"; overall=1; }
run_step CHECK_BASELINE_RUST python3 -I scripts/check_pytest_baseline.py --junit out/p7-contract-rust.xml \
    --platform linux --meta out/p7-contract-rust.meta.json --scope tests/contract/node_manager/
run_step CHECK_SKIPS_RUST python3 -I tools/parity/check_skips.py --junit out/p7-contract-rust.xml --platform linux

# 5) python rollback leg (same three-piece, provenance row actual==python)
export MOTOR_RUNTIME_NODEMANAGER=python
export MOTOR_RUNTIME_STRICT=0
run_step CONTRACT_PYTHON bash tests/run_tests.sh tests/config tests/common tests/contract/node_manager/ \
    --junitxml out/p7-contract-python.xml --meta out/p7-contract-python.meta.json
python3 -I -c 'import json;c=json.load(open("out/runtime_provenance.json"))["components"]["node-manager"];assert c["actual"]=="python"' \
    && echo "P7_ROLLBACK_PROVENANCE=ok" || { echo "P7_ROLLBACK_PROVENANCE=failed"; overall=1; }
run_step CHECK_BASELINE_PYTHON python3 -I scripts/check_pytest_baseline.py --junit out/p7-contract-python.xml \
    --platform linux --meta out/p7-contract-python.meta.json --scope tests/contract/node_manager/

# 6) feature gate
run_step FEATURES bash scripts/check_deps_dag.sh --stage features --current-phase p7

# 7) deferred not-proven count (R38-6): exactly two deferred, p7-b3 stays never.
#    gate-p7 does not carry `deferred_not_proven[]`; that field belongs to
#    out/run-terminal.json (A34.10).
echo "=== P7_STEP deferred-not-proven ==="
python3 -I - <<'PY'
import json
doc = json.load(open("out/not-proven-p7.json", encoding="utf-8"))
items = doc.get("items", [])
deferred = [item for item in items if item.get("status") == "deferred"]
never = [item for item in items if item.get("closeable_by") == "never"]
bad = [
    item.get("id")
    for item in items
    if item.get("status") != "deferred" and item.get("closeable_by") != "never"
]
print("P7_DEFERRED_COUNT=%d" % len(deferred))
print("P7_NEVER_COUNT=%d" % len(never))
if len(deferred) != 2 or bad:
    raise SystemExit("P7_DEFERRED_MISMATCH ids=%r" % bad)
PY
deferred_rc=$?
echo "P7_DEFERRED_RC=${deferred_rc}"
[ "${deferred_rc}" -eq 0 ] || overall=1
run_step NOT_PROVEN_CHECK bash scripts/write_not_proven.sh --phase p7 --check

echo "P7_GATE_OVERALL_RC=${overall}"
exit "${overall}"

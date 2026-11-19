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
# p0 host evidence re-run entry (PLAN R45-15/R45-16(vii)).
#
#   bash scripts/p0_host_checks.sh                 # log -> out/p0-host.log
#   bash scripts/p0_host_checks.sh --log PATH
#
# Migrated from the former `out/r44-p0-host.sh`: `out/` no longer carries
# re-run commands, so the p0 gate host evidence `command` must point here.
set -u

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}" || exit 1

LOG="out/p0-host.log"
while [ "$#" -gt 0 ]; do
    case "$1" in
        --log) LOG="${2:?--log requires a path}"; shift 2 ;;
        --log=*) LOG="${1#--log=}"; shift ;;
        --help | -h)
            sed -n '12,20p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

mkdir -p "$(dirname "${LOG}")"
overall=0

step() {
    local name="$1"; shift
    echo "=== HOST_STEP ${name} ===" | tee -a "${LOG}"
    "$@" >>"${LOG}" 2>&1
    local rc=$?
    echo "HOST_STEP_RC ${name}=${rc}" | tee -a "${LOG}"
    [ "${rc}" -eq 0 ] || overall=1
    return 0
}

: > "${LOG}"
echo "P0_HOST_CHECKS_COMMAND=bash scripts/p0_host_checks.sh --log ${LOG}" >> "${LOG}"
echo "P0_HOST_CHECKS_HEAD=$(git rev-parse HEAD)" >> "${LOG}"
step record python -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json
step fixtures-status bash -c 'test -z "$(git status --porcelain -- fixtures/)"'
step fixtures-diff git diff --exit-code HEAD -- fixtures/
step parity-diff git diff --exit-code HEAD -- parity/baseline
step lock-diff git diff --exit-code HEAD -- Cargo.lock
step tag-binding bash -c 'test "$(git cat-file -t python-reference)" = tag && test "$(git rev-parse python-reference^{commit})" = "$(python -I -c "import json;print(json.load(open(\"fixtures/MANIFEST.json\"))[\"git_commit\"])")"'
step p0-manifest test -f fixtures/manifests/p0.json
step kv-bin python -I -c 'import json,subprocess,sys; d=json.loads(subprocess.check_output(["cargo","metadata","--format-version","1","--no-deps"])); t=[x["name"] for p in d["packages"] if p["name"]=="kv-conductor" for x in p["targets"] if "bin" in x["kind"]]; sys.exit(0 if t==["motor-kv-conductor"] else 1)'
step wheel-expect python -I -c 'import json,sys;sys.exit(0 if "motor/kv_conductor/bin/motor-kv-conductor" in json.load(open("capabilities/wheel-expect.json"))["required_members"] else 1)'
step not-proven bash scripts/write_not_proven.sh --phase p0 --check
step progress-schema bash scripts/check_progress_schema.sh
step deps-dag bash scripts/check_deps_dag.sh --stage structure
step deps-cargo-exact bash scripts/check_deps_dag.sh --stage cargo-exact
step deps-features bash scripts/check_deps_dag.sh --stage features
step deps-reexports bash scripts/check_deps_dag.sh --stage reexports
step deps-plan-edges bash scripts/check_deps_dag.sh --stage plan-edges
step header bash -c 'bash scripts/check_rust_header.sh'
step sync bash scripts/check_plan_roadmap_sync.sh
step append-only python -I scripts/check_manifest_append_only.py --at HEAD --path fixtures/manifests/p0.json

echo "P0_HOST_OVERALL_RC=${overall}" | tee -a "${LOG}"
exit "${overall}"

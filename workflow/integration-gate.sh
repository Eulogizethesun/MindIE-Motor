#!/usr/bin/env bash
# 运行态装配门禁（本轮 rb-longrun 的收敛判据）。
# 目标：Rust Motor 不依赖 p18 假调度器、不依赖外部手工起 vLLM 也能端到端服务。
#
# 谓词：
#   1) Linux 门禁机 cargo test --workspace --locked 全绿；
#   2) Linux 门禁机 release 构建 coordinator/node-manager/scheduler/controller 通过；
#   3) Linux 门禁机 scripts/integration_smoke.sh 通过（场景 A 调度器 + 场景 B 引擎自拉）；
#   4) Linux 门禁机 scripts/integration_smoke.sh --controller 通过（场景 C 自动注册）；
#   5) Linux 门禁机 scripts/integration_smoke.sh --streaming 通过（场景 D SSE 流式）；
#   6) Linux 门禁机 scripts/integration_smoke.sh --pd-handoff 通过（场景 E PD handoff）；
#   7) Linux 门禁机 scripts/integration_smoke.sh --lb-policy 通过（场景 G 负载均衡）；
#   8) Linux 门禁机 scripts/integration_smoke.sh --kv-affinity 通过（场景 H KV 亲和）；
#   9) Linux 门禁机 scripts/integration_smoke.sh --pd-lb-policy 通过（PD 路径负载均衡）；
#  10) PLAN.md 与 roadmap 仍同步（本轮不允许改方案）。
set -u
cd "$(dirname "$0")/.." || exit 1

fail() {
  echo "integration-gate: FAIL: $*" >&2
  exit 1
}

echo "=== [1/10] workspace tests (linux gate) ==="
bash workflow/linux-gate.sh test --workspace --locked || fail "cargo test --workspace"

echo "=== [2/10] release build (linux gate) ==="
bash workflow/linux-gate.sh build --release --locked \
  -p motor-coordinator-api -p motor-node-manager -p motor-scheduler -p motor-controller \
  || fail "release build"

echo "=== [3/10] process-level smoke (linux gate) ==="
bash workflow/linux-gate.sh --exec scripts/integration_smoke.sh \
  || fail "scripts/integration_smoke.sh"

echo "=== [4/10] controller auto-registration smoke (linux gate) ==="
bash workflow/linux-gate.sh --exec scripts/integration_smoke.sh --controller \
  || fail "scripts/integration_smoke.sh --controller"

echo "=== [5/10] SSE streaming smoke (linux gate) ==="
bash workflow/linux-gate.sh --exec scripts/integration_smoke.sh --streaming \
  || fail "scripts/integration_smoke.sh --streaming"

echo "=== [6/10] PD handoff smoke (linux gate) ==="
bash workflow/linux-gate.sh --exec scripts/integration_smoke.sh --pd-handoff \
  || fail "scripts/integration_smoke.sh --pd-handoff"

echo "=== [7/10] load-balance policy smoke (linux gate) ==="
bash workflow/linux-gate.sh --exec scripts/integration_smoke.sh --lb-policy \
  || fail "scripts/integration_smoke.sh --lb-policy"

echo "=== [8/10] KV affinity smoke (linux gate) ==="
bash workflow/linux-gate.sh --exec scripts/integration_smoke.sh --kv-affinity \
  || fail "scripts/integration_smoke.sh --kv-affinity"

echo "=== [9/10] PD path load-balance smoke (linux gate) ==="
bash workflow/linux-gate.sh --exec scripts/integration_smoke.sh --pd-lb-policy \
  || fail "scripts/integration_smoke.sh --pd-lb-policy"

echo "=== [10/10] plan/roadmap sync (linux gate) ==="
bash workflow/linux-gate.sh --exec scripts/check_plan_roadmap_sync.sh \
  || fail "plan/roadmap sync"

echo "integration-gate: OK"

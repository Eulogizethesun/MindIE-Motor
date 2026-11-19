#!/usr/bin/env python3
# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""Generate capabilities/source-coverage.md (302 motor/**/*.py -> phase + target crate).

Longest-prefix rule; every file must map to exactly one phase and one target crate.
Run from the repo root.
"""

from __future__ import annotations

import sys
from pathlib import Path

RULES = [
    ("_runtime_switch.py", "p1", "dual-runtime switch (A8)"),
    ("common/logger/log_collector.py", "p4", "motor-rt::log_collector (ZMQ handler stays in rt)"),
    ("common/utils/config_watcher.py", "p4", "motor-rt::config_watch"),
    ("common/utils/snapshot_utils.py", "p1", "effective-config snapshot (A22)"),
    ("common/utils/process_utils.py", "p4", "motor-sys"),
    ("common/utils/port_allocator.py", "p4", "motor-rt::port_allocator"),
    ("common/utils/net.py", "p4", "motor-rt::utils::net"),
    ("common/utils/ip.py", "p2", "motor-types (shared by config/types)"),
    ("common/utils/image_utils.py", "p2", "motor-types::image_header"),
    ("common/utils/", "p3", "motor-config utils"),
    ("common/logger/", "p3", "motor-log"),
    ("common/resources/", "p2", "motor-types DTOs"),
    ("common/alarm/", "p4", "AlarmSink implementation (motor-rt)"),
    ("common/app/", "p4", "motor-rt::Application"),
    ("common/etcd/", "p4", "motor-rt::etcd"),
    ("common/http/", "p4", "motor-rt::http / motor-api-client"),
    ("common/standby/", "p4", "motor-rt::standby"),
    ("common/constants.py", "p2", "motor-types constants"),
    ("common/engine_constants.py", "p2", "motor-types constants"),
    ("common/__init__.py", "p0", "package metadata"),
    ("config/", "p3", "motor-config"),
    ("controller/fault_tolerance/k8s/", "p9", "motor-controller (k8s feature)"),
    ("controller/fault_tolerance/strategy/", "p10", "motor-controller strategies"),
    ("controller/fault_tolerance/dp_scale_down.py", "p10", "DpScaleDownStrategy"),
    ("controller/fault_tolerance/serving_overlay.py", "p10", "ServingOverlay"),
    ("controller/fault_tolerance/recovery_planner.py", "p10", "recovery_planner"),
    ("controller/fault_tolerance/pod_lifecycle.py", "p10", "pod_lifecycle"),
    ("controller/fault_tolerance/fault_manager.py", "p9", "FaultManager"),
    ("controller/fault_tolerance/fault_types.py", "p9", "FaultLevel"),
    ("controller/fault_tolerance/mixin/", "p8", "persistence/resource mixins"),
    ("controller/fault_tolerance/__init__.py", "p8", "controller core exports"),
    ("controller/", "p8", "motor-controller core"),
    ("coordinator/scheduler/runtime/workload_shm/", "p12", "frozen Python SHM wrapper (deleted in p22)"),
    ("coordinator/scheduler/runtime/", "p12", "motor-scheduler runtime"),
    ("coordinator/scheduler/policy/", "p13", "motor-scheduler policies"),
    ("coordinator/scheduler/allocate_arbitration.py", "p13", "allocate_arbitration"),
    ("coordinator/scheduler/scheduler.py", "p13", "scheduler orchestration"),
    ("coordinator/scheduler/__init__.py", "p13", "scheduler exports"),
    ("coordinator/router/adapters/", "p14", "motor-router adapters"),
    ("coordinator/router/stream_response.py", "p14", "SSE streaming"),
    ("coordinator/router/token_only.py", "p14", "token-only branch"),
    ("coordinator/router/upstream_error.py", "p14", "upstream error bodies"),
    ("coordinator/router/render_execution.py", "p14", "render execution"),
    ("coordinator/router/precision_sample/", "p11", "precision state machine (sunk to domain)"),
    ("coordinator/router/dispatch.py", "p15", "dispatch.select_router_class"),
    ("coordinator/router/dispatch_session.py", "p15", "dispatch_session"),
    ("coordinator/router/rescheduler/", "p15", "rescheduler"),
    ("coordinator/router/strategies/", "p15", "pd_hybrid / unified_pd"),
    ("coordinator/router/workload.py", "p15", "dispatch workload"),
    ("coordinator/router/__init__.py", "p14", "router exports"),
    ("coordinator/render/", "p14", "render/*"),
    ("coordinator/metrics/", "p16", "motor-metrics"),
    ("coordinator/api_server/", "p17", "motor-coordinator-api servers"),
    ("coordinator/api_client/", "p17", "component api clients"),
    ("coordinator/middleware/", "p17", "middleware"),
    ("coordinator/fault_tolerance/precision/", "p11", "precision sampling (sunk)"),
    ("coordinator/fault_tolerance/probe/", "p17", "coordinator FT probes"),
    ("coordinator/fault_tolerance/alarm/", "p17", "coordinator FT alarms"),
    ("coordinator/fault_tolerance/__init__.py", "p17", "FT exports"),
    ("coordinator/daemon/", "p18", "daemon + role supervision"),
    ("coordinator/process/", "p18", "process managers"),
    ("coordinator/tracer/", "p4", "motor-rt tracing"),
    ("coordinator/workload_shm_rs/", "p5", "wheel_gate / package glue"),
    ("coordinator/models/constants.py", "p2", "shared constants"),
    ("coordinator/models/request.py", "p11", "RequestInfo domain model"),
    ("coordinator/models/response.py", "p14", "response models"),
    ("coordinator/models/", "p11", "coordinator models"),
    ("coordinator/domain/", "p11", "motor-coordinator-domain"),
    ("coordinator/main.py", "p18", "multi-process entry"),
    ("coordinator/register.py", "p17", "motor-register CLI"),
    ("coordinator/__init__.py", "p0", "package metadata"),
    ("kv_conductor/", "p0", "existing Rust crate Python wrapper (removed at p22)"),
    ("node_manager/core/services/native_engine/virtual_inference/", "p7", "virtual inference"),
    ("node_manager/core/services/memcache/", "p7", "KV lifecycle (memcache)"),
    ("node_manager/core/services/mooncake/", "p7", "KV lifecycle (mooncake)"),
    ("node_manager/core/services/yuanrong/", "p7", "yuanrong lifecycle"),
    ("node_manager/core/engine_ft_manager.py", "p7", "engine FT (404 re-probe)"),
    ("node_manager/core/services/native_engine/", "p6", "native engine + backends"),
    ("node_manager/core/services/registry.py", "p6", "service registry"),
    ("node_manager/core/services/protocols.py", "p6", "service protocols"),
    ("node_manager/", "p6", "motor-node-manager main path"),
    ("__init__.py", "p0", "package metadata"),
]


# File prefix -> target crate (A1/A2). Longest prefix wins; specific files come
# before their directory. This is the "目标 crate" column consumed by
# `scripts/check_deps_dag.sh --stage python-imports`: every `motor/**/*.py`
# file must name the single crate that will own its behaviour after migration.
CRATE_RULES = [
    ("_runtime_switch.py", "motor-rt"),
    ("common/logger/log_collector.py", "motor-rt"),
    ("common/utils/snapshot_utils.py", "motor-config"),
    ("common/utils/config_watcher.py", "motor-rt"),
    ("common/utils/process_utils.py", "motor-sys"),
    ("common/utils/port_allocator.py", "motor-rt"),
    ("common/utils/net.py", "motor-types"),
    ("common/utils/ip.py", "motor-types"),
    ("common/utils/image_utils.py", "motor-types"),
    ("common/utils/singleton.py", "motor-types"),
    ("common/utils/error.py", "motor-types"),
    ("common/utils/", "motor-config"),
    ("common/logger/", "motor-log"),
    ("common/resources/", "motor-types"),
    ("common/alarm/", "motor-types"),
    ("common/app/", "motor-rt"),
    ("common/etcd/", "motor-rt"),
    ("common/http/", "motor-rt"),
    ("common/standby/", "motor-rt"),
    ("common/constants.py", "motor-types"),
    ("common/engine_constants.py", "motor-types"),
    ("common/__init__.py", "motor-types"),
    ("config/", "motor-config"),
    ("controller/api_client/", "motor-api-client"),
    ("controller/", "motor-controller"),
    ("coordinator/scheduler/runtime/workload_shm/", "motor-scheduler"),
    ("coordinator/scheduler/", "motor-scheduler"),
    ("coordinator/router/", "motor-router"),
    ("coordinator/render/", "motor-router"),
    ("coordinator/metrics/", "motor-metrics"),
    ("coordinator/api_server/", "motor-coordinator-api"),
    ("coordinator/api_client/", "motor-api-client"),
    ("coordinator/middleware/", "motor-coordinator-api"),
    ("coordinator/fault_tolerance/probe/", "motor-coordinator-api"),
    ("coordinator/fault_tolerance/alarm/", "motor-coordinator-api"),
    ("coordinator/fault_tolerance/precision/__init__.py", "motor-coordinator-api"),
    ("coordinator/fault_tolerance/precision/reporter.py", "motor-coordinator-api"),
    ("coordinator/fault_tolerance/precision/", "motor-coordinator-domain"),
    ("coordinator/fault_tolerance/", "motor-coordinator"),
    ("coordinator/domain/", "motor-coordinator-domain"),
    ("coordinator/models/constants.py", "motor-types"),
    ("coordinator/models/request.py", "motor-coordinator-domain"),
    ("coordinator/models/response.py", "motor-router"),
    ("coordinator/models/", "motor-coordinator-api"),
    ("coordinator/daemon/", "motor-coordinator"),
    ("coordinator/process/", "motor-coordinator"),
    ("coordinator/main.py", "motor-coordinator"),
    ("coordinator/tracer/", "motor-rt"),
    ("coordinator/workload_shm_rs/", "mindie-workload-shm"),
    ("coordinator/register.py", "motor-coordinator-api"),
    ("coordinator/__init__.py", "motor-types"),
    ("kv_conductor/", "kv-conductor"),
    ("node_manager/", "motor-node-manager"),
    ("__init__.py", "motor-types"),
]


def classify(rel: str):
    for prefix, phase, basis in RULES:
        if prefix.endswith("/"):
            if rel.startswith(prefix):
                return phase, basis
        elif rel == prefix:
            return phase, basis
    return None, None


def target_crate(rel: str):
    for prefix, crate in CRATE_RULES:
        if prefix.endswith("/"):
            if rel.startswith(prefix):
                return crate
        elif rel == prefix:
            return crate
    return None


def main() -> int:
    root = Path("motor")
    if not root.is_dir():
        print("[ERROR] run from the repository root", file=sys.stderr)
        return 2

    rows = []
    unmapped = []
    uncrated = []
    for path in sorted(root.rglob("*.py")):
        # Generated protobuf stubs are gitignored (`.gitignore` `**/*_pb2.py`) and are
        # regenerated by scripts/generate_proto.sh; they are not migration sources.
        if path.name.endswith("_pb2.py") or path.name.endswith("_pb2_grpc.py"):
            continue
        rel = path.relative_to(root).as_posix()
        phase, basis = classify(rel)
        if phase is None:
            unmapped.append(rel)
            continue
        crate = target_crate(rel)
        if crate is None:
            uncrated.append(rel)
            continue
        lines = len(path.read_text(encoding="utf-8", errors="replace").splitlines())
        rows.append((rel, lines, phase, crate, basis))

    if unmapped:
        for rel in unmapped:
            print(f"[ERROR] unmapped source: {rel}", file=sys.stderr)
        return 1
    if uncrated:
        for rel in uncrated:
            print(f"[ERROR] source without target crate: {rel}", file=sys.stderr)
        return 1

    total_lines = sum(row[1] for row in rows)
    out = [
        "# Source coverage — `motor/**/*.py` → phase / target crate\n",
        f"- files: **{len(rows)}**; lines: **{total_lines}** (discovery baseline: 302 files / 79,335 lines)",
        "- rule: longest prefix wins; every file maps to exactly one phase and exactly one target crate;"
        " no file may stay `UNMAPPED`.",
        "- the target crate column is machine-consumed by `scripts/check_deps_dag.sh --stage python-imports`.",
        "- regenerated by `tools/parity/gen_source_coverage.py`; p22 deletes every row in this table.",
        "",
        "| # | File (`motor/…`) | Lines | Phase | Target crate | Basis |",
        "|---|---|---|---|---|---|",
    ]
    for index, (rel, lines, phase, crate, basis) in enumerate(rows, 1):
        out.append(f"| {index} | `{rel}` | {lines} | {phase} | `{crate}` | {basis} |")
    with open("capabilities/source-coverage.md", "w", encoding="utf-8", newline="\n") as handle:
        handle.write("\n".join(out) + "\n")
    print(f"[OK] {len(rows)} files / {total_lines} lines -> capabilities/source-coverage.md")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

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
"""Generate `fixtures/p12/metrics-golden.json` from the frozen Python reference.

Dev-only (A10/A12): drives the four numeric p12 batch-2 modules
(`agent_hint_metrics`, `dp_stats`, `kv_usage`, `scheduler_metrics`) as they exist
in the `python-reference` tree (byte-identical to tag `bed3374c`) and freezes
their exact snapshots, emitted lines, extraction results and Prometheus
label/value arrays. The phase gate consumes this file as `p12-metrics-golden`.

    python scripts/gen_p12_metrics_golden.py --out fixtures/p12/metrics-golden.json
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import struct
import sys
import types
from pathlib import Path

COMMIT = "bed3374ca0bd41b06dba99381a52d90cb5b7c62e"
RUNTIME = Path("motor/coordinator/scheduler/runtime")


class _Recorder:
    def __init__(self) -> None:
        self.calls: list[str] = []

    def _record(self, fmt: str, *args, **kwargs) -> None:
        self.calls.append(fmt % args if args else fmt)

    debug = info = warning = error = _record


def _module(name: str, **attributes) -> types.ModuleType:
    module = types.ModuleType(name)
    module.__path__ = []
    for key, value in attributes.items():
        setattr(module, key, value)
    sys.modules[name] = module
    return module


def _load(name: str, path: Path) -> types.ModuleType:
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise SystemExit(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


def _stub_common(recorder: _Recorder) -> None:
    _module("motor")
    _module("motor.common")
    _module("motor.common.logger", get_logger=lambda _name: recorder)


class _Metric:
    def __init__(self, name: str, help: str, type: str, label, value) -> None:  # noqa: A002
        self.name = name
        self.help = help
        self.type = type
        self.label = list(label)
        self.value = list(value)

    def to_dict(self) -> dict:
        return {
            "name": self.name,
            "help": self.help,
            "type": self.type,
            "label": self.label,
            "value": self.value,
        }


def _agent_hint_metrics(recorder: _Recorder) -> dict:
    _module("motor.coordinator")
    _module("motor.coordinator.metrics")
    _module(
        "motor.coordinator.metrics.metric_types",
        Metric=_Metric,
        MetricType=types.SimpleNamespace(COUNTER="counter", GAUGE="gauge"),
    )
    module = _load("metrics_golden_agent_hint", RUNTIME / "agent_hint_metrics.py")
    values = {
        "evict_total": 11,
        "offload_total": 22,
        "prefetch_total": 33,
        "edit_success": 44,
        "edit_fail": 55,
        "send_fail": 66,
        "gate_skip": 77,
        "queue_full": 88,
        "epoch_revive": 99,
    }
    header = struct.pack(
        module._HEADER_FMT,
        module._MAGIC,
        module._SCHEMA_VERSION,
        0,
        2,
        len(module.COUNTER_KEYS),
    )
    entries = struct.pack(module._ENTRY_FMT, *(values[key] for key in module.COUNTER_KEYS))
    return {
        "counter_keys": list(module.COUNTER_KEYS),
        "values": values,
        "image_hex": (header + entries).hex(),
        "layout": {
            "magic": module._MAGIC,
            "schema_version": module._SCHEMA_VERSION,
            "header_size": module._HEADER_SIZE,
            "entry_size": module._ENTRY_SIZE,
            "total_size": module.TOTAL_SIZE,
        },
    }


def _dp_stats(recorder: _Recorder) -> dict:
    module = _load("metrics_golden_dp_stats", RUNTIME / "dp_stats.py")
    recorder.calls.clear()
    logger = module.DpStatsLogger(window_sec=60, worker_index=2)
    logger.record(10, 0)
    logger.record(10, 0)
    logger.record(9, 1)
    logger.emit_window([(10, 0, 1.5), (9, 1, 0.0), (7, 2, 2.0)])
    logger.emit_window([(10, 0, 1.5), (9, 1, 0.0), (7, 2, 2.0)])
    logger.record(10, 0)
    logger.emit_window([(10, 0, 1.5), (9, 1, 0.0), (7, 2, 2.0)])
    logger.emit_window([])
    return {
        "window_sec": 60,
        "worker_index": 2,
        "emitted_lines": list(recorder.calls),
        "max_tracked_keys": module._MAX_TRACKED_KEYS,
    }


def _kv_usage(recorder: _Recorder) -> dict:
    _module("motor.common.resources")
    _module("motor.common.resources.instance", Instance=object)
    _module("motor.common.resources.endpoint", Endpoint=object)
    module = _load("metrics_golden_kv_usage", RUNTIME / "kv_usage.py")
    usages = {(3, 30): 0.125, (3, 31): 0.5, (9, 90): 0.75}
    header = struct.pack(
        module._KV_USAGE_HEADER_FMT,
        module._KV_USAGE_MAGIC,
        module._KV_USAGE_SCHEMA_VERSION,
        0,
        2,
        len(usages),
        16,
        1,
    )
    entries = b"".join(
        struct.pack(module._KV_USAGE_ENTRY_FMT, iid, eid, usage)
        for (iid, eid), usage in usages.items()
    )

    class _Sample:
        def __init__(self, name: str, values: list[float]) -> None:
            self.name = name
            self.value = values

    collects = {
        3: {
            "endpoints": {
                30: {
                    "metrics": [
                        _Sample("other", [1.0]),
                        _Sample("vllm:kv_cache_usage_perc", [0.2, 0.4]),
                    ]
                },
                31: {"metrics": [_Sample("vllm:kv_cache_usage_perc", [0.6])]},
            }
        },
        9: {"endpoints": {90: {"metrics": [_Sample("vllm:kv_cache_usage_perc", [])]}}},
    }
    extracted = module.extract_kv_usage_from_collects(collects)
    return {
        "layout": {
            "magic": module._KV_USAGE_MAGIC,
            "schema_version": module._KV_USAGE_SCHEMA_VERSION,
            "header_size": module._KV_USAGE_HEADER_SIZE,
            "entry_size": module._KV_USAGE_ENTRY_SIZE,
            "total_size": module.kv_usage_shm_total_size(16),
        },
        "usages": [
            {"instance_id": iid, "endpoint_id": eid, "usage": usage}
            for (iid, eid), usage in usages.items()
        ],
        "image_hex": (header + entries).hex(),
        "extracted": [
            {"instance_id": iid, "endpoint_id": eid, "usage": usage}
            for (iid, eid), usage in extracted.items()
        ],
    }


def _scheduler_metrics(recorder: _Recorder) -> dict:
    _module(
        "motor.coordinator.metrics.metric_types",
        Metric=_Metric,
        MetricType=types.SimpleNamespace(COUNTER="counter", GAUGE="gauge"),
        MOTOR_ENDPOINT_STATE_METRIC="motor:endpoint_state",
        MOTOR_ENDPOINT_STATE_HELP=(
            "Per-endpoint scheduling state (request_count / fresh_load / active_tokens / "
            "total_cnt / kv_usage / kv_hit_tokens / kv_input_tokens / kv_hit_rate / running / waiting)"
        ),
    )
    module = _load("metrics_golden_scheduler", RUNTIME / "scheduler_metrics.py")
    snapshot = {
        (3, 30): (module.ROLE_PREFILL, 1.25, 12.0, 5, 17),
        (3, 31): (module.ROLE_DECODE, 0.5, 3.5, 2, 9),
        (9, 90): (module.ROLE_HYBRID, 0.0, 0.0, 0, 0),
    }
    max_entries = 8
    header = struct.pack(
        module._HEADER_FMT,
        module._SCHED_METRICS_MAGIC,
        module._SCHED_METRICS_SCHEMA_VERSION,
        0,
        2,
        len(snapshot),
        max_entries,
        1,
    )
    entries = b"".join(
        struct.pack(module._ENTRY_FMT, iid, eid, role, fresh, tokens, cnt, total)
        for (iid, eid), (role, fresh, tokens, cnt, total) in snapshot.items()
    )
    metrics = module.sched_metrics_snapshot_to_motor_metrics(snapshot)
    roles = {
        value: module._pack_role(value)
        for value in ["prefill", "decode", "union", "both", "encode", "unknown"]
    }
    return {
        "layout": {
            "magic": module._SCHED_METRICS_MAGIC,
            "schema_version": module._SCHED_METRICS_SCHEMA_VERSION,
            "header_size": module._HEADER_SIZE,
            "entry_size": module._ENTRY_SIZE,
            "total_size": module.sched_metrics_shm_total_size(max_entries),
            "max_entries": max_entries,
            "roles": {
                "prefill": module.ROLE_PREFILL,
                "decode": module.ROLE_DECODE,
                "hybrid": module.ROLE_HYBRID,
                "encode": module.ROLE_ENCODE,
            },
            "role_packing": roles,
            "default_max_entries": module.DEFAULT_SCHED_METRICS_SHM_MAX_ENTRIES,
        },
        "snapshot": [
            {
                "instance_id": iid,
                "endpoint_id": eid,
                "role": role,
                "fresh_load": fresh,
                "active_tokens": tokens,
                "cnt": cnt,
                "total_cnt": total,
            }
            for (iid, eid), (role, fresh, tokens, cnt, total) in snapshot.items()
        ],
        "image_hex": (header + entries).hex(),
        "metrics": [metric.to_dict() for metric in metrics],
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", default="fixtures/p12/metrics-golden.json", type=Path)
    args = parser.parse_args()
    recorder = _Recorder()
    _stub_common(recorder)
    payload = {
        "provenance": {
            "source": [
                "motor/coordinator/scheduler/runtime/agent_hint_metrics.py",
                "motor/coordinator/scheduler/runtime/dp_stats.py",
                "motor/coordinator/scheduler/runtime/kv_usage.py",
                "motor/coordinator/scheduler/runtime/scheduler_metrics.py",
            ],
            "git_commit": COMMIT,
            "generator": "scripts/gen_p12_metrics_golden.py",
        },
        "agent_hint_metrics": _agent_hint_metrics(recorder),
        "dp_stats": _dp_stats(recorder),
        "kv_usage": _kv_usage(recorder),
        "scheduler_metrics": _scheduler_metrics(recorder),
    }
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(payload, indent=2, ensure_ascii=False) + "\n", encoding="utf-8", newline="\n")
    print(f"wrote {args.out} ({args.out.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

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
"""Generate the p12 batch-2 fixtures from the frozen Python reference.

Dev-only (A10/A12): loads the scheduler-runtime reference modules as they exist
in the `python-reference` tree (byte-identical to tag `bed3374c`) and writes:

* ``fixtures/p12/session_affinity_golden.json`` — digest/tag vectors, layout
  constants and a full small shared-memory image with live + tombstone slots;
* ``fixtures/p12/agent_hint_metrics_golden.json`` — layout constants, metric
  names/help and a writer image for a fixed counter snapshot;
* ``fixtures/p12/kv_usage_golden.json`` — layout constants, extraction results
  and a writer image for a fixed usage snapshot;
* ``fixtures/p12/dp_stats_golden.json`` — window emission decisions;
* ``fixtures/p12/agent_hint_lifecycle_golden.json`` — management request
  bodies, edit-result summaries and deterministic status sequences.

Use the linux-gate venv when the host interpreter lacks the runtime packages:

    python scripts/gen_p12_batch2_goldens.py --out-dir fixtures/p12
"""

from __future__ import annotations

import argparse
import asyncio
import hashlib
import importlib.util
import json
import struct
import sys
import types
from pathlib import Path

COMMIT = "bed3374ca0bd41b06dba99381a52d90cb5b7c62e"
RUNTIME = Path("motor/coordinator/scheduler/runtime")


def _module(name: str, **attributes) -> types.ModuleType:
    module = types.ModuleType(name)
    module.__path__ = []  # package marker
    for key, value in attributes.items():
        setattr(module, key, value)
    sys.modules[name] = module
    return module


class _Recorder:
    """Minimal logger stub that records formatted messages."""

    def __init__(self) -> None:
        self.calls: list[str] = []

    def _record(self, fmt: str, *args, **kwargs) -> None:
        if args:
            self.calls.append(fmt % args)
        else:
            self.calls.append(fmt)

    debug = info = warning = error = _record


def _stub_common(logger_recorder: _Recorder) -> None:
    _module("motor")
    _module("motor.common")
    _module("motor.common.logger", get_logger=lambda _name: logger_recorder)


def _load(name: str, path: Path) -> types.ModuleType:
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise SystemExit(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


def _hex(raw: bytes) -> str:
    return raw.hex()


def _affinity_golden() -> dict:
    recorder = _Recorder()
    _stub_common(recorder)
    # The shared table only needs `fcntl.flock` when it attaches; the golden
    # derives pure layout/hash vectors, so a no-op stub keeps this generator
    # runnable on non-POSIX hosts too.
    if "fcntl" not in sys.modules:
        _module("fcntl", flock=lambda *_args, **_kwargs: None)
    shared = _load("reference_session_affinity_shared", RUNTIME / "session_affinity_shared.py")
    _module("motor.coordinator")
    _module("motor.coordinator.scheduler")
    _module("motor.coordinator.scheduler.runtime")
    sys.modules["motor.coordinator.scheduler.runtime.session_affinity_shared"] = shared
    setattr(
        sys.modules["motor.coordinator.scheduler.runtime"],
        "session_affinity_shared",
        shared,
    )
    affinity = _load("reference_session_affinity", RUNTIME / "session_affinity.py")

    samples = [
        ("session-alpha", "prefill"),
        ("session-beta", "decode"),
        ("短会话-ü", "encode"),
        ("", "union"),
    ]
    vectors = []
    for session_id, role in samples:
        digest = shared._key_digest(session_id, role)
        vectors.append(
            {
                "session_id": session_id,
                "role": role,
                "digest_hex": _hex(digest),
                "key_lo": int.from_bytes(digest[:8], "little"),
                "key_hi": int.from_bytes(digest[8:], "little"),
                "tag": shared._slot_session(session_id),
            }
        )

    # A full 8-slot image: one live prefill pin, a tombstone and the rest empty.
    slots = 8
    position = slots * shared._SLOT_SIZE
    file_size = shared._SLOT_OFFSET + position
    image = bytearray(file_size)
    image[0 : len(shared._MAGIC)] = shared._MAGIC

    def counters_offset(role: str, instance_id: int) -> int:
        role_idx = shared._ROLE_COUNTER_IDX[role]
        return shared._HEADER_SIZE + (role_idx * shared._COUNTER_SLOTS + instance_id) * 8

    tag = shared._slot_session("session-alpha")
    digest = shared._key_digest("session-alpha", "prefill")
    key_lo = int.from_bytes(digest[:8], "little")
    key_hi = int.from_bytes(digest[8:], "little")
    live = struct.pack(
        shared._SLOT_FMT,
        key_lo,
        key_hi,
        shared._pack_text(tag, shared._SESSION_BYTES),
        shared._pack_text("prefill", shared._ROLE_BYTES),
        7,
        3,
        1234.5,
        1700000000.5,
        0.0,
        -1,
    )
    # The slot must sit on the key's home slot (`key_lo % slot_count`),
    # otherwise a linear-probe lookup would stop at an empty slot first.
    home = key_lo % slots
    live_offset = shared._SLOT_OFFSET + home * shared._SLOT_SIZE
    image[live_offset : live_offset + shared._SLOT_SIZE] = live
    struct.pack_into("<Q", image, counters_offset("prefill", 7), 1)

    tomb = struct.pack(
        shared._SLOT_FMT,
        shared._TOMB_LO,
        shared._TOMB_HI,
        b"\0" * shared._SESSION_BYTES,
        b"\0" * shared._ROLE_BYTES,
        0,
        0,
        0.0,
        0.0,
        0.0,
        -1,
    )
    tombstone_slot = (home + 1) % slots
    second = shared._SLOT_OFFSET + tombstone_slot * shared._SLOT_SIZE
    image[second : second + shared._SLOT_SIZE] = tomb

    balanced = affinity.select_balanced_instance(
        [5, 9, 9, 2], {2: 3, 5: 1, 9: 1}, {2: 0.0, 5: 0.5, 9: 0.5}, 1
    )
    return {
        "provenance": {
            "source": [
                "motor/coordinator/scheduler/runtime/session_affinity_shared.py",
                "motor/coordinator/scheduler/runtime/session_affinity.py",
            ],
            "git_commit": COMMIT,
            "generator": "scripts/gen_p12_batch2_goldens.py",
        },
        "layout": {
            "magic_hex": _hex(shared._MAGIC),
            "header_size": shared._HEADER_SIZE,
            "counter_instances": shared._COUNTER_INSTANCES,
            "counter_slots": shared._COUNTER_SLOTS,
            "counters_size": shared._COUNTERS_SIZE,
            "slot_offset": shared._SLOT_OFFSET,
            "slot_size": shared._SLOT_SIZE,
            "slot_fmt_size": struct.calcsize(shared._SLOT_FMT),
            "session_bytes": shared._SESSION_BYTES,
            "role_bytes": shared._ROLE_BYTES,
            "epoch_none": shared._EPOCH_NONE,
            "probe_window": shared._PROBE_WINDOW,
            "tomb_lo": shared._TOMB_LO,
            "tomb_hi": shared._TOMB_HI,
            "roles": list(shared._ROLES),
            "default_max_entries": shared._DEFAULT_MAX_ENTRIES,
        },
        "digest_vectors": vectors,
        "image": {
            "max_entries": slots,
            "file_size": file_size,
            "hex": _hex(bytes(image)),
            "live": {
                "session_id": "session-alpha",
                "role": "prefill",
                "instance_id": 7,
                "epoch": 3,
                "endpoint_id": None,
            },
            "counts": {"prefill": {"7": 1}},
        },
        "balanced_selection": {"eligible": [5, 9, 9, 2], "placement_seq": 1, "chosen": balanced},
        "outcomes": [outcome for outcome in [
            affinity._AFFINITY_OUTCOME_HIT,
            affinity._AFFINITY_OUTCOME_PARENT,
            affinity._AFFINITY_OUTCOME_FRESH,
            affinity._AFFINITY_OUTCOME_STALE,
            affinity._AFFINITY_OUTCOME_EPOCH,
            affinity._AFFINITY_OUTCOME_NONE,
        ]],
    }


def _metrics_golden() -> dict:
    recorder = _Recorder()
    _stub_common(recorder)
    _module("motor.coordinator")
    _module("motor.coordinator.metrics")
    _module(
        "motor.coordinator.metrics.metric_types",
        Metric=object,
        MetricType=types.SimpleNamespace(COUNTER="counter", GAUGE="gauge"),
    )
    metrics_module = _load("reference_agent_hint_metrics", RUNTIME / "agent_hint_metrics.py")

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
    sequence = 2
    header = struct.pack(
        metrics_module._HEADER_FMT,
        metrics_module._MAGIC,
        metrics_module._SCHEMA_VERSION,
        0,
        sequence,
        len(metrics_module.COUNTER_KEYS),
    )
    entries = struct.pack(
        metrics_module._ENTRY_FMT,
        *(values[key] for key in metrics_module.COUNTER_KEYS),
    )
    image = header + entries
    return {
        "provenance": {
            "source": ["motor/coordinator/scheduler/runtime/agent_hint_metrics.py"],
            "git_commit": COMMIT,
            "generator": "scripts/gen_p12_batch2_goldens.py",
        },
        "layout": {
            "magic": metrics_module._MAGIC,
            "schema_version": metrics_module._SCHEMA_VERSION,
            "header_size": metrics_module._HEADER_SIZE,
            "entry_size": metrics_module._ENTRY_SIZE,
            "total_size": metrics_module.TOTAL_SIZE,
            "shm_name": metrics_module.DEFAULT_KVC_METRICS_SHM_NAME,
        },
        "counter_keys": list(metrics_module.COUNTER_KEYS),
        "metric_names": {
            key: list(value) for key, value in metrics_module._METRIC_NAMES.items()
        },
        "values": values,
        "image_hex": _hex(image),
    }


def _kv_usage_golden() -> dict:
    recorder = _Recorder()
    _stub_common(recorder)
    _module("motor.common.resources")
    _module("motor.common.resources.instance", Instance=object)
    _module("motor.common.resources.endpoint", Endpoint=object)
    kv = _load("reference_kv_usage", RUNTIME / "kv_usage.py")

    usages = {(3, 30): 0.125, (3, 31): 0.5, (9, 90): 0.75}
    sequence = 2
    instance_version = 1
    header = struct.pack(
        kv._KV_USAGE_HEADER_FMT,
        kv._KV_USAGE_MAGIC,
        kv._KV_USAGE_SCHEMA_VERSION,
        0,
        sequence,
        len(usages),
        16,
        instance_version,
    )
    entries = b"".join(
        struct.pack(kv._KV_USAGE_ENTRY_FMT, iid, eid, usage)
        for (iid, eid), usage in usages.items()
    )
    image = header + entries

    class _Metric:
        def __init__(self, name: str, values: list[float]) -> None:
            self.name = name
            self.value = values

    collects = {
        3: {
            "endpoints": {
                30: {"metrics": [_Metric("other", [1.0]), _Metric("vllm:kv_cache_usage_perc", [0.2, 0.4])]},
                31: {"metrics": [_Metric("vllm:kv_cache_usage_perc", [0.6])]},
            }
        },
        9: {"endpoints": {90: {"metrics": [_Metric("vllm:kv_cache_usage_perc", [])]}}},
    }
    extracted = kv.extract_kv_usage_from_collects(collects)
    return {
        "provenance": {
            "source": ["motor/coordinator/scheduler/runtime/kv_usage.py"],
            "git_commit": COMMIT,
            "generator": "scripts/gen_p12_batch2_goldens.py",
        },
        "layout": {
            "magic": kv._KV_USAGE_MAGIC,
            "schema_version": kv._KV_USAGE_SCHEMA_VERSION,
            "header_size": kv._KV_USAGE_HEADER_SIZE,
            "entry_size": kv._KV_USAGE_ENTRY_SIZE,
            "header_fmt_size": struct.calcsize(kv._KV_USAGE_HEADER_FMT),
            "entry_fmt_size": struct.calcsize(kv._KV_USAGE_ENTRY_FMT),
            "max_entries": 16,
            "total_size": kv.kv_usage_shm_total_size(16),
            "default_max_entries": kv.DEFAULT_KV_USAGE_SHM_MAX_ENTRIES,
            "cache_ttl_seconds": kv._kv_usage_cache_ttl,
            "metric_name": kv._KV_USAGE_METRIC_NAME,
        },
        "usages": [
            {"instance_id": iid, "endpoint_id": eid, "usage": usage}
            for (iid, eid), usage in usages.items()
        ],
        "image_hex": _hex(image),
        "extracted": [
            {"instance_id": iid, "endpoint_id": eid, "usage": usage}
            for (iid, eid), usage in extracted.items()
        ],
    }


def _dp_stats_golden() -> dict:
    recorder = _Recorder()
    _stub_common(recorder)
    dp = _load("reference_dp_stats", RUNTIME / "dp_stats.py")

    logger = dp.DpStatsLogger(window_sec=60, worker_index=2)
    lines: list[str] = []

    def capture(entries) -> None:
        lines.extend(recorder.calls)
        recorder.calls.clear()

    dp_record = logger.record
    dp_emit = logger.emit_window

    dp_record(10, 0)
    dp_record(10, 0)
    dp_record(9, 1)
    capture(dp_emit([(10, 0, 1.5), (9, 1, 0.0), (7, 2, 2.0)]))
    capture(dp_emit([(10, 0, 1.5), (9, 1, 0.0), (7, 2, 2.0)]))
    dp_record(10, 0)
    capture(dp_emit([(10, 0, 1.5), (9, 1, 0.0), (7, 2, 2.0)]))
    capture(dp_emit([]))

    disabled = dp.DpStatsLogger(window_sec=0, worker_index=0)
    disabled.record(1, 1)
    disabled_lines = disabled.emit_window([(1, 1, 1.0)])
    return {
        "provenance": {
            "source": ["motor/coordinator/scheduler/runtime/dp_stats.py"],
            "git_commit": COMMIT,
            "generator": "scripts/gen_p12_batch2_goldens.py",
        },
        "window_sec": 60,
        "worker_index": 2,
        "emitted_lines": lines,
        "disabled_emitted_lines": disabled_lines,
        "max_tracked_keys": dp._MAX_TRACKED_KEYS,
        "default_window_sec": dp._DEFAULT_WINDOW_SEC,
    }


def _lifecycle_golden() -> dict:
    recorder = _Recorder()
    _stub_common(recorder)
    _module("motor.config")
    _module("motor.config.coordinator", KvcLifecycleConfig=object)
    _module("motor.coordinator")
    _module("motor.coordinator.domain")
    _module(
        "motor.coordinator.domain.agent_session_status",
        AgentSessionStateMachine=object,
    )
    lifecycle = _load("reference_agent_hint_lifecycle", RUNTIME / "agent_hint_lifecycle.py")

    bodies = {}
    for edit_type, target, block in [
        ("offload", "session", None),
        ("prefetch", "session", None),
        ("evict", "messages", (4, 9)),
    ]:
        bodies[f"{edit_type}:{target}"] = lifecycle.build_manage_request_body(
            "sid-1",
            edit_type,
            model="m",
            target=target,
            block_start=None if block is None else block[0],
            block_end=None if block is None else block[1],
        )

    summary_cases = {
        "mixed": lifecycle.summarize_edit_results(
            [{"op_status": True}, {"op_status": False}, {}, {"other": 1}]
        ),
        "empty": lifecycle.summarize_edit_results([]),
        "none": lifecycle.summarize_edit_results(None),
    }

    mapping = {}
    probe = lifecycle.AgentHintLifecycleManager(enabled=True)
    for state in ["pause", "tool", "suspend", "resume", "running", "finalize", "bogus"]:
        mapped = probe.record_state("probe", state)
        mapping[state] = mapped.value if hasattr(mapped, "value") else str(mapped)

    async def scenario() -> dict:
        calls: list[tuple[str, str]] = []

        async def sender(session_id: str, edit_type: str):
            calls.append((session_id, edit_type))
            return [{"op_status": True}]

        manager = lifecycle.AgentHintLifecycleManager(
            enabled=True,
            sender=sender,
            max_sessions=4,
            idle_offload_s=0.0,
            idle_evict_s=0.0,
            queue_size=8,
            prefetch_enabled=True,
        )
        await manager.on_status("s1", "pause")
        await manager.on_status("s1", "resume")
        await manager.on_status("s1", "finalize")
        await manager.on_status("s1", "finalize")
        await manager.on_status("s1", "running", epoch=2)
        await manager.on_status("s1", "tool")
        await manager.on_status("s1", "bogus")
        stats_no_timer = manager.stats()
        await manager.aclose()

        timer_calls: list[tuple[str, str]] = []

        async def timer_sender(session_id: str, edit_type: str):
            timer_calls.append((session_id, edit_type))
            return [{"op_status": True}]

        timed = lifecycle.AgentHintLifecycleManager(
            enabled=True,
            sender=timer_sender,
            max_sessions=4,
            idle_offload_s=0.1,
            idle_evict_s=0.0,
            queue_size=8,
            prefetch_enabled=True,
        )
        await timed.on_status("s2", "pause")
        await asyncio.sleep(0.5)
        await timed.on_status("s2", "resume")
        stats_timer = timed.stats()
        await timed.aclose()

        return {
            "calls": [list(call) for call in calls],
            "timer_calls": [list(call) for call in timer_calls],
            "stats_no_timer": dict(stats_no_timer),
            "stats_timer": dict(stats_timer),
        }

    async_result = asyncio.run(scenario())
    return {
        "provenance": {
            "source": ["motor/coordinator/scheduler/runtime/agent_hint_lifecycle.py"],
            "git_commit": COMMIT,
            "generator": "scripts/gen_p12_batch2_goldens.py",
        },
        "bodies": bodies,
        "summary": {key: list(value) for key, value in summary_cases.items()},
        "record_state_mapping": mapping,
        "scenario": async_result,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out-dir", default="fixtures/p12", type=Path)
    args = parser.parse_args()
    args.out_dir.mkdir(parents=True, exist_ok=True)

    outputs = {
        "session_affinity_golden.json": _affinity_golden(),
        "agent_hint_metrics_golden.json": _metrics_golden(),
        "kv_usage_golden.json": _kv_usage_golden(),
        "dp_stats_golden.json": _dp_stats_golden(),
        "agent_hint_lifecycle_golden.json": _lifecycle_golden(),
    }
    for name, payload in outputs.items():
        path = args.out_dir / name
        path.write_text(json.dumps(payload, indent=2, ensure_ascii=False) + "\n", encoding="utf-8", newline="\n")
        print(f"wrote {path} ({path.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

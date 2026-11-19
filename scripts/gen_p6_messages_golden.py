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

"""Freeze the NodeManager <-> Controller wire messages (p6 A12 golden).

The samples are built from the frozen Python reference models
(`motor/common/resources/http_msg_spec.py`, `endpoint.py`, `instance.py`) and
dumped with `model_dump(mode="json")`. `compact` is the byte form the Rust
`serde_json` serializer must reproduce (field order included), so the Rust test
proves both the field set and the declaration order.

Usage:
    python -I scripts/gen_p6_messages_golden.py --out fixtures/p6/messages.json
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from motor.common.resources.endpoint import (  # noqa: E402
    DeviceInfo,
    Endpoint,
    EndpointStatus,
    Workload,
)
from motor.common.resources.http_msg_spec import (  # noqa: E402
    HeartbeatMsg,
    Ranktable,
    RegisterMsg,
    ReregisterMsg,
    ServerInfo,
    StartCmdMsg,
)
from motor.common.resources.instance import (  # noqa: E402
    FtCapabilitySnapshot,
    ParallelConfig,
)


def _endpoint(endpoint_id: int, status: EndpointStatus) -> Endpoint:
    return Endpoint(
        id=endpoint_id,
        ip="10.0.0.1",
        business_port=str(8000 + endpoint_id),
        bootstrap_port=9000 + endpoint_id,
        kv_events_port=None,
        kv_replay_port=None,
        status=status,
        device_infos=[DeviceInfo(device_ip="10.0.0.11", device_id="0", rank_id=str(endpoint_id))],
        hb_timestamp=0.0,
        workload=Workload(active_tokens=0.0),
        headless=False,
        engine_rank=None,
    )


def _parallel() -> ParallelConfig:
    # Explicit world sizes keep the Python (derived) and Rust (defaulted) values
    # identical for the frozen sample.
    return ParallelConfig(
        dp_size=2,
        pcp_size=1,
        tp_size=1,
        ep_size=1,
        pp_size=1,
        world_size=2,
        local_world_size=1,
        dp_master_port=29500,
    )


def _ranktable() -> Ranktable:
    return Ranktable(
        version="1.0",
        status="completed",
        server_count="1",
        server_list=[
            ServerInfo(
                server_id="10.0.0.1",
                container_ip="10.0.0.1",
                device=[DeviceInfo(device_ip="10.0.0.11", device_id="0", rank_id="0")],
            )
        ],
    )


def _register() -> RegisterMsg:
    return RegisterMsg(
        job_name="job",
        model_name="model",
        engine_type="vllm",
        dispatch_capabilities=["concurrent_engine_sync"],
        ft_capability=FtCapabilitySnapshot(enabled=True, scale_down_supported=True),
        role="union",
        pod_ip="10.0.0.1",
        business_port=["8000", "8001"],
        bootstrap_port=9000,
        nm_port="1026",
        parallel_config=_parallel(),
        enable_multi_endpoints=True,
        device_num=2,
        ranktable=_ranktable(),
        nnodes=2,
        is_master=False,
    )


def _reregister() -> ReregisterMsg:
    return ReregisterMsg(
        job_name="job",
        model_name="model",
        engine_type="vllm",
        dispatch_capabilities=["concurrent_engine_sync"],
        ft_capability=FtCapabilitySnapshot(enabled=True),
        instance_id=7,
        role="decode",
        pod_ip="10.0.0.1",
        nm_port="1026",
        parallel_config=_parallel(),
        enable_multi_endpoints=False,
        device_num=2,
        endpoints=[_endpoint(0, EndpointStatus.INITIAL), _endpoint(1, EndpointStatus.NORMAL)],
        nnodes=2,
        node_rank=1,
    )


def _start_cmd() -> StartCmdMsg:
    return StartCmdMsg(
        job_name="job",
        role="prefill",
        instance_id=7,
        endpoints=[_endpoint(0, EndpointStatus.INITIAL), _endpoint(1, EndpointStatus.NORMAL)],
        master_dp_ip="10.0.0.2",
        ranktable=_ranktable(),
        d2d_peer_ips=["10.0.0.3", "10.0.0.4"],
        node_rank=0,
        # Sorted key order: the Rust `BTreeMap` serializer sorts, so the frozen
        # byte form must use the same order (JSON objects are unordered on the wire).
        extra_env={
            "MOTOR_TEST_FLAG": "on",
            "VLLM_ELASTIC_EP_SCALE_UP_LAUNCH": "1",
        },
    )


def _heartbeat() -> HeartbeatMsg:
    return HeartbeatMsg(
        job_name="job",
        ins_id=7,
        ip="10.0.0.1",
        status={
            0: EndpointStatus.INITIAL,
            1: EndpointStatus.NORMAL,
            2: EndpointStatus.ABNORMAL,
            3: EndpointStatus.PAUSED,
            4: EndpointStatus.WAIT2START,
        },
    )


SAMPLES = {
    "register": _register,
    "reregister": _reregister,
    "start_cmd": _start_cmd,
    "heartbeat": _heartbeat,
}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=ROOT / "fixtures" / "p6" / "messages.json")
    args = parser.parse_args()

    tag_commit = json.loads((ROOT / "fixtures" / "MANIFEST.json").read_text(encoding="utf-8"))["git_commit"]
    samples = {}
    for name, factory in SAMPLES.items():
        payload = factory().model_dump(mode="json")
        samples[name] = {
            "json": payload,
            "compact": json.dumps(payload, separators=(",", ":"), ensure_ascii=False),
        }

    document = {
        "schema": 1,
        "generated_by": "scripts/gen_p6_messages_golden.py",
        "git_commit": tag_commit,
        "python_version": sys.version.split()[0],
        "samples": samples,
    }
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(
        json.dumps(document, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
        newline="\n",
    )
    print(f"[OK] wrote {args.out} ({len(samples)} samples)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

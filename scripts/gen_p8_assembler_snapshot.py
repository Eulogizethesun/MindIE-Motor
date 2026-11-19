# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""Freeze one Python-written InstanceAssembler `PersistentState` snapshot (p8).

The output is the exact JSON value the Python `EtcdClient` stores under
``/controller/instance_assembler/state``.  `cargo test -p motor-controller
--test etcd_restore` restores it with the Rust implementation, which is the
phase gate's "p4-written Python snapshot can be restored" assertion.

Run from the repository root:

    python scripts/gen_p8_assembler_snapshot.py --out fixtures/p8/instance_assembler_snapshot.json
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from motor.common.etcd.persistent_state import PersistentState  # noqa: E402
from motor.common.resources import (  # noqa: E402
    DeviceInfo,
    Endpoint,
    Instance,
    ParallelConfig,
    PDRole,
)
from motor.common.resources.instance import FtCapabilitySnapshot  # noqa: E402


def build_state() -> PersistentState:
    endpoints = {
        0: Endpoint(
            id=0,
            ip="10.0.0.1",
            business_port="8000",
            bootstrap_port=8998,
            device_infos=[DeviceInfo(device_id="0", rank_id="0")],
        ),
        1: Endpoint(
            id=1,
            ip="10.0.0.1",
            business_port="8001",
            bootstrap_port=8998,
            device_infos=[DeviceInfo(device_id="1", rank_id="1")],
        ),
    }
    instance = Instance(
        job_name="job-a",
        model_name="model-a",
        engine_type="vllm",
        ft_capability=FtCapabilitySnapshot(),
        id=2,
        role=PDRole.ROLE_U,
        parallel_config=ParallelConfig(
            dp_size=2,
            pcp_size=1,
            tp_size=1,
            pp_size=1,
            world_size=2,
            local_world_size=1,
            dp_master_port=29500,
        ),
        enable_multi_endpoints=True,
        node_managers=[],
        endpoints={"10.0.0.1": endpoints},
    )
    instance.add_node_mgr("10.0.0.1", "1025", 2)
    metadata = {
        "instance": instance.model_dump(mode="json"),
        "register_status": "ASSEMBLING",
        "start_command_send_times": 1,
        "register_timestamp": 1699999999.5,
        "is_reregister": True,
        "ranktable": None,
        "nnodes": 1,
        "snapshot_dp_master_ip": "10.0.0.1",
    }
    data = {"ins_id_cnt": 3, "instances": {"job-a": metadata}}
    state = PersistentState(data=data, version=7, timestamp=1700000000.25, checksum="")
    state.checksum = state.calculate_checksum()
    return state


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--out",
        default=str(ROOT / "fixtures" / "p8" / "instance_assembler_snapshot.json"),
    )
    parser.add_argument("--check", action="store_true", help="verify the fixture is current")
    args = parser.parse_args()

    payload = json.dumps(build_state().model_dump(), indent=2) + "\n"
    path = Path(args.out)
    if args.check:
        if not path.is_file():
            print(f"missing fixture: {path}", file=sys.stderr)
            return 1
        if path.read_text(encoding="utf-8") != payload:
            print(f"fixture drift: {path}", file=sys.stderr)
            return 1
        print(f"[OK] {path} is current")
        return 0
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(payload, encoding="utf-8", newline="\n")
    print(f"[OK] wrote {path} sha256={__import__('hashlib').sha256(payload.encode()).hexdigest()}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

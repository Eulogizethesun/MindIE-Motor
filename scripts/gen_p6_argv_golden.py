#!/usr/bin/env python3
# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Freeze native engine argv/env goldens (p6 batch 2, A12).

Drives the frozen Python reference `NativeEngineService.pull` with a capture
supervisor and records, per endpoint, the exact `argv` (token order included),
the final environment dictionary and the readiness probe. The Rust service must
reproduce every field; `cargo test -p motor-node-manager --test argv_golden`
replays these cases.

The environment is pinned per case (``os.environ`` is replaced, not merged) so
the recorded base environment is exactly what the Rust test supplies.

Usage:
    python scripts/gen_p6_argv_golden.py --out fixtures/p6/argv_golden.json
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from motor.common.resources.endpoint import Endpoint  # noqa: E402
from motor.common.resources.instance import PDRole  # noqa: E402
from motor.config.node_manager import VLLMStartupAccelerationConfig  # noqa: E402
from motor.node_manager.core.services.native_engine import service as service_module  # noqa: E402
from motor.node_manager.core.services.native_engine.backends.vllm.config import (  # noqa: E402
    _supports_enable_scale_out,
)

REFERENCE_COMMIT = "bed3374ca0bd41b06dba99381a52d90cb5b7c62e"

BASE_ENV = {
    "PATH": "/usr/bin:/bin",
    "HOME": "/root",
    "POD_IP": "10.9.9.9",
    "MOONCAKE_ASCEND_IPV6_EXPERIMENT": "1",
}

CONFIGS = {
    "vllm_user": ("fixtures/config/vllm__user_config.json", ["prefill", "decode"]),
    "vllm_ucm": ("fixtures/config/vllm__ucm_pd__user_config.json", ["prefill", "decode"]),
    "vllm_single": (
        "fixtures/config/vllm__single_container__user_config.json",
        ["prefill", "decode"],
    ),
    "vllm_union": ("fixtures/config/vllm__pd_hybrid__user_config.json", ["union"]),
    "sglang_user": ("fixtures/config/sglang__user_config.json", ["prefill", "decode"]),
    "sglang_union": (
        "fixtures/config/sglang__pd_hybrid__deepseek_v4_flash__A3__user_config.json",
        ["union"],
    ),
}

VARIANTS = {
    "single": ([0], True, [False]),
    "dual": ([0, 1], True, [False, False]),
    "headless": ([0, 1], True, [True, True]),
    "multi-off": ([0, 1], False, [False, False]),
}


class CaptureSupervisor:
    """Records every launch spec instead of spawning a process."""

    def __init__(self) -> None:
        self.specs: list[dict] = []

    def start(self, endpoint_id, command, probe) -> bool:
        self.specs.append(
            {
                "endpoint_id": endpoint_id,
                "argv": list(command.argv),
                "env": dict(command.env),
                "probe": {
                    "path": probe.path,
                    "timeout_seconds": probe.timeout_seconds,
                    "startup_timeout_seconds": probe.startup_timeout_seconds,
                    "max_attempts": probe.max_attempts,
                    "process_only": probe.process_only,
                },
            }
        )
        return True

    def stop_all(self):
        return []

    def stop(self, endpoint_id):  # pragma: no cover - rollback path only
        return None


def _make_case(
    case_id: str,
    config_key: str,
    role: str,
    variant: str,
    *,
    base_env: dict | None = None,
    extra_env: dict | None = None,
    single_container: bool = True,
    startup: dict | None = None,
    enable_dp_scale_up: bool = False,
    snapshot_metadata: str | None = None,
    master_dp_ip: str = "10.0.0.1",
) -> dict:
    from motor.config.endpoint import DeployConfig

    config_path, _ = CONFIGS[config_key]
    ids, multi, headless = VARIANTS[variant]
    deploy = DeployConfig.load(str(ROOT / config_path), role=role)
    parallel = deploy.get_parallel_config(role)
    return {
        "id": case_id,
        "config": config_path,
        "role": role,
        "variant": variant,
        "service": {
            "engine_type": deploy.engine_type,
            "device_num": 8,
            "local_world_size": parallel.local_world_size,
            "enable_multi_endpoints": multi,
            "single_container_flag": single_container,
            "device_offset": 0,
            "kv_port": 30001,
            "lookup_rpc_port": 30002,
            "dp_rpc_port": 9000,
            "startup_acceleration": startup
            or {"enable_startup_plan": False, "enable_graph_reuse": False, "cache_root": ""},
            "enable_dp_scale_up": enable_dp_scale_up,
        },
        "instance_id": 0,
        "master_dp_ip": master_dp_ip,
        "d2d_peer_ips": None,
        "node_rank": 0,
        "base_env": dict(BASE_ENV if base_env is None else base_env),
        "extra_env": extra_env or {},
        "snapshot_metadata": snapshot_metadata,
        "endpoints": [
            {
                "id": endpoint_id,
                "ip": "10.0.0.%d" % (endpoint_id + 1),
                "business_port": str(8000 + endpoint_id),
                "headless": headless[index],
            }
            for index, endpoint_id in enumerate(ids)
        ],
    }


def _cases() -> list[dict]:
    cases: list[dict] = []
    for config_key, (_config_path, config_roles) in CONFIGS.items():
        for role in config_roles:
            for variant in VARIANTS:
                cases.append(
                    _make_case(
                        "%s-%s-%s" % (config_key, role, variant),
                        config_key,
                        role,
                        variant,
                    )
                )

    cases.append(
        _make_case(
            "special-extra-env",
            "vllm_user",
            "prefill",
            "dual",
            extra_env={"VLLM_ELASTIC_EP_SCALE_UP_LAUNCH": "1"},
        )
    )
    cases.append(
        _make_case(
            "special-dp-scale-up",
            "vllm_union",
            "union",
            "dual",
            enable_dp_scale_up=True,
        )
    )
    cases.append(
        _make_case(
            "special-sglang-no-master",
            "sglang_user",
            "prefill",
            "single",
            master_dp_ip="",
        )
    )
    cases.append(
        _make_case(
            "special-start-devices",
            "vllm_user",
            "prefill",
            "dual",
            base_env={**BASE_ENV, "MOTOR_START_DEVICES": "4,5,6,7"},
        )
    )
    cases.append(
        _make_case(
            "special-single-container-off",
            "vllm_user",
            "decode",
            "dual",
            single_container=False,
        )
    )
    return cases


def _run_case(case: dict) -> dict:
    config_path = ROOT / case["config"]
    snapshot_metadata = (
        str(ROOT / case["snapshot_metadata"]) if case["snapshot_metadata"] else None
    )
    service = service_module.NativeEngineService(
        engine_type=case["service"]["engine_type"],
        config_path=str(config_path),
        device_num=case["service"]["device_num"],
        parallel_config=type(
            "Parallel", (), {"local_world_size": case["service"]["local_world_size"]}
        )(),
        enable_multi_endpoints=case["service"]["enable_multi_endpoints"],
        single_container_flag=case["service"]["single_container_flag"],
        device_offset=case["service"]["device_offset"],
        kv_port=case["service"]["kv_port"],
        lookup_rpc_port=case["service"]["lookup_rpc_port"],
        dp_rpc_port=case["service"]["dp_rpc_port"],
        snapshot_metadata=snapshot_metadata,
        startup_acceleration_config=VLLMStartupAccelerationConfig(
            **case["service"]["startup_acceleration"]
        ),
        enable_dp_scale_up=case["service"]["enable_dp_scale_up"],
    )
    capture = CaptureSupervisor()
    service.supervisor = capture

    import motor.node_manager.core.register_manager as register_module

    original_register_manager = register_module.RegisterManager

    class FakeRegisterManager:
        extra_env = dict(case["extra_env"])

    register_module.RegisterManager = FakeRegisterManager

    saved_env = dict(os.environ)
    os.environ.clear()
    os.environ.update(case["base_env"])
    try:
        endpoints = [
            Endpoint(
                id=endpoint["id"],
                ip=endpoint["ip"],
                business_port=endpoint["business_port"],
                headless=endpoint["headless"],
            )
            for endpoint in case["endpoints"]
        ]
        service.pull(
            PDRole(case["role"]),
            endpoints,
            case["instance_id"],
            case["master_dp_ip"],
            case["d2d_peer_ips"],
            case["node_rank"],
        )
    finally:
        os.environ.clear()
        os.environ.update(saved_env)
        register_module.RegisterManager = original_register_manager

    recorded = dict(case)
    recorded["launches"] = capture.specs
    return recorded


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", required=True)
    args = parser.parse_args()

    if _supports_enable_scale_out():
        print(
            "vLLM is installed and exposes enable_scale_out: the frozen Rust "
            "golden assumes it is absent; wire the Rust probe before regenerating.",
            file=sys.stderr,
        )
        return 2

    covered = sorted({path for path, _ in CONFIGS.values()})
    for path in covered:
        if not (ROOT / path).is_file():
            print("missing config fixture: %s" % path, file=sys.stderr)
            return 2

    recorded = [_run_case(case) for case in _cases()]
    payload = {
        "schema": 1,
        "generated_by": "scripts/gen_p6_argv_golden.py",
        "git_commit": REFERENCE_COMMIT,
        "python_version": "%d.%d.%d" % sys.version_info[:3],
        "platform": sys.platform,
        "supports_enable_scale_out": False,
        "case_count": len(recorded),
        "launch_count": sum(len(case["launches"]) for case in recorded),
        "cases": recorded,
    }
    output = Path(args.out)
    output.parent.mkdir(parents=True, exist_ok=True)
    with output.open("w", encoding="utf-8", newline="\n") as handle:
        json.dump(payload, handle, indent=2, ensure_ascii=False)
        handle.write("\n")
    print(
        "wrote %s: %d case(s), %d launch(es)"
        % (output, payload["case_count"], payload["launch_count"])
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

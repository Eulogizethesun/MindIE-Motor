#!/usr/bin/env python3
# -*- coding: utf-8 -*-
# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""Generate the p3 configuration golden from the frozen Python reference.

Runs against the repo's Python sources (unchanged since the `python-reference`
tag for motor/config and motor/common/utils — verified by `git log`). Output is
printed as JSON on stdout; callers redirect it into
`crates/motor-conformance/tests/data/p3_config_golden.json`.

The environment is pinned: role-derived defaults are the only env-dependent
inputs, and each corpus file gets an explicit ROLE. Everything else is cleared.

    python3 scripts/gen_config_golden.py --corpus fixtures/config > out/p3_config_golden.json
"""

import argparse
import contextlib
import io
import json
import os
import sys
from dataclasses import fields, is_dataclass
from enum import Enum
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

CLEARED_ENV = (
    "POD_IP",
    "JOB_NAME",
    "USER_CONFIG_PATH",
    "CONFIG_PATH",
    "INDEX",
    "CONTROLLER_SERVICE",
    "COORDINATOR_SERVICE",
    "COORDINATOR_INFER_SERVICE",
    "COORDINATOR_OBS_SERVICE",
    "KV_CONDUCTOR_SERVICE",
    "KVS_MASTER_SERVICE",
    "KV_STORE_BACKEND",
    "KV_STORE_METRICS_PORT",
    "KV_STORE_METRICS_URL",
    "MMC_LOCAL_CONFIG_PATH",
    "MMC_LOCAL_SERVICE_MODE",
    "KV_CACHE_STORE_PORT",
    "ETCD_ADDRESS",
    "KUBERNETES_SERVICE_HOST",
    "POD_NAMESPACE",
    "DISPATCH_CAPABILITIES",
)

COMPONENTS = ("controller", "coordinator", "node_manager", "deploy")


def clear_environment() -> None:
    for name in CLEARED_ENV:
        os.environ.pop(name, None)


def normalize(value):
    """JSON-safe form of a dataclass/Pydantic/enum/set graph.

    Sets become sorted lists; ``to_dict()`` converts them in hash order, which
    is not stable, so the canonical form is defined here and mirrored by the
    Rust dump (``BTreeSet``).
    """
    if is_dataclass(value) and not isinstance(value, type):
        return {item.name: normalize(getattr(value, item.name)) for item in fields(value)}
    if hasattr(value, "model_dump") and callable(value.model_dump):
        return normalize(value.model_dump())
    if isinstance(value, Enum):
        return value.value
    if isinstance(value, set):
        return sorted(normalize(item) for item in value)
    if isinstance(value, dict):
        return {key: normalize(item) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [normalize(item) for item in value]
    return value


def dump_controller(config):
    data = normalize(config)
    data.pop("config_path", None)
    data.pop("last_modified", None)
    return data


def dump_coordinator(config):
    data = normalize(config)
    data.pop("config_path", None)
    data.pop("last_modified", None)
    data.pop("engine_model_paths", None)
    return data


def dump_node_manager(config):
    data = normalize(config)
    data.pop("config_path", None)
    data.pop("last_modified", None)
    data["basic_config"].pop("dispatch_capabilities", None)
    return data


def role_for(raw):
    for key, role in (
        ("motor_engine_prefill_config", "prefill"),
        ("motor_engine_decode_config", "decode"),
        ("motor_engine_union_config", "union"),
        ("motor_engine_encode_config", "encode"),
    ):
        if key in raw:
            return role
    return None


def load_components(path: Path, role: str):
    from motor.config.controller import ControllerConfig
    from motor.config.coordinator import CoordinatorConfig
    from motor.config.endpoint import DeployConfig as EngineDeployConfig
    from motor.config.node_manager import NodeManagerConfig

    os.environ["ROLE"] = role
    controller = ControllerConfig.from_json(str(path))
    coordinator = CoordinatorConfig.from_json(str(path))
    node_manager = NodeManagerConfig.from_json(str(path))
    deploy = EngineDeployConfig.load(str(path), role=role)
    return {
        "controller": dump_controller(controller),
        "coordinator": dump_coordinator(coordinator),
        "node_manager": dump_node_manager(node_manager),
        "deploy": normalize(deploy),
    }


def default_surface():
    from motor.config.controller import ControllerConfig
    from motor.config.coordinator import CoordinatorConfig
    from motor.config.endpoint import HealthCheckConfig, ParallelConfig
    from motor.config.etcd import EtcdConfig
    from motor.config.log_config import LoggingConfig
    from motor.config.node_manager import NodeManagerConfig
    from motor.config.port_allocator_config import PortAllocatorConfig
    from motor.config.standby import StandbyConfig
    from motor.config.tls_config import TLSConfig

    os.environ.pop("ROLE", None)
    return {
        "controller": dump_controller(ControllerConfig()),
        "coordinator": dump_coordinator(CoordinatorConfig()),
        "node_manager": dump_node_manager(NodeManagerConfig()),
        "deploy_parallel_config": normalize(ParallelConfig()),
        "health_check_config": normalize(HealthCheckConfig()),
        "tls_config": normalize(TLSConfig()),
        "logging_config": normalize(LoggingConfig()),
        "etcd_config": normalize(EtcdConfig()),
        "standby_config": normalize(StandbyConfig()),
        "port_allocator_config": normalize(PortAllocatorConfig()),
    }


def base_config():
    return {
        "version": "v2.0",
        "motor_deploy_config": {
            "p_instances_num": 1,
            "d_instances_num": 1,
            "hardware_type": "800I-A3",
            "tls_config": {},
        },
        "motor_controller_config": {},
        "motor_coordinator_config": {},
        "motor_engine_prefill_config": {
            "engine_type": "vllm",
            "engine_config": {
                "model": "/models/demo",
                "max_model_len": 4096,
                "data_parallel_size": 1,
                "tensor_parallel_size": 1,
                "pipeline_parallel_size": 1,
            },
        },
        "motor_engine_decode_config": {
            "engine_type": "vllm",
            "engine_config": {
                "model": "/models/demo",
                "max_model_len": 4096,
                "data_parallel_size": 1,
                "tensor_parallel_size": 1,
                "pipeline_parallel_size": 1,
            },
        },
    }


def mutate(config, section, key, value):
    target = config
    for part in section:
        target = target.setdefault(part, {})
    target[key] = value


def negative_cases():
    cases = [
        ("controller_api_port_range", "controller", ["motor_controller_config", "api_config"], "controller_api_port", 70000),
        ("log_max_line_length_range", "controller", ["motor_controller_config", "logging_config"], "log_max_line_length", 0),
        ("request_timeout_range", "coordinator", ["motor_coordinator_config", "timeout_config"], "request_timeout", 0),
        ("context_budget_enum", "coordinator", ["motor_coordinator_config"], "context_budget_mode", "bogus"),
        (
            "query_encoding_enum",
            "coordinator",
            ["motor_coordinator_config", "scheduler_config", "kv_conductor_config"],
            "query_encoding",
            "xml",
        ),
        ("error_status_range", "coordinator", ["motor_coordinator_config", "rate_limit_config"], "error_status_code", 999),
        ("circuit_timeout_order", "coordinator", ["motor_coordinator_config", "circuit_config"], "base_timeout_s", 400.0),
        ("max_requests_type", "coordinator", ["motor_coordinator_config", "rate_limit_config"], "max_requests", "100"),
        ("node_manager_port_range", "node_manager", ["motor_engine_prefill_config", "motor_nodemanger_config", "api_config"], "node_manager_port", 0),
        (
            "rate_limit_provider_enum",
            "coordinator",
            ["motor_coordinator_config", "rate_limit_config"],
            "provider",
            "bogus",
        ),
        (
            "mgmt_api_key_missing_file",
            "coordinator",
            ["motor_coordinator_config", "mgmt_api_key_config"],
            "enable_api_key",
            True,
        ),
        (
            "dynamic_bucket_scale_type",
            "coordinator",
            ["motor_coordinator_config", "scheduler_config"],
            "dynamic_bucket_length_scale",
            "fast",
        ),
    ]
    return cases


def classify_message(message: str) -> str:
    """Mirror of motor-config `ErrorCategory::classify`."""
    lowered = message.lower()
    if (
        "must be one of" in lowered
        or "invalid encryption algorithm" in lowered
        or "invalid scheduler type" in lowered
        or "must be 'simple' or 'olc'" in lowered
    ):
        return "enum"
    if (
        "must be a number" in lowered
        or "must be an integer" in lowered
        or "must be a bool" in lowered
        or "must be a boolean" in lowered
        or "must be a string" in lowered
        or "must be an object" in lowered
        or "must be an array" in lowered
        or "contains unsupported fields" in lowered
        or "must be a scalar" in lowered
        or "unsupported fields" in lowered
    ):
        return "type"
    if (
        "not found" in lowered
        or "is required" in lowered
        or "cannot be empty" in lowered
        or "must not be empty" in lowered
        or "no model directory" in lowered
        or "does not exist" in lowered
    ):
        return "missing"
    if (
        "must be greater than 0" in lowered
        or "must be positive" in lowered
        or "cannot be negative" in lowered
        or "must not be negative" in lowered
        or "must be in range" in lowered
        or "must be >= " in lowered
        or "must be > " in lowered
        or "must be <= " in lowered
        or "must be in [" in lowered
        or "must be in (" in lowered
        or "must be greater than or equal" in lowered
        or "must contain" in lowered
        or "must be divisible" in lowered
        or "must bigger than" in lowered
    ):
        return "range"
    return "other"


def load_for_component(path: Path, role: str, component: str):
    from motor.config.controller import ControllerConfig
    from motor.config.coordinator import CoordinatorConfig
    from motor.config.endpoint import DeployConfig as EngineDeployConfig
    from motor.config.node_manager import NodeManagerConfig

    os.environ["ROLE"] = role
    if component == "controller":
        return ControllerConfig.from_json(str(path))
    if component == "coordinator":
        return CoordinatorConfig.from_json(str(path))
    if component == "node_manager":
        return NodeManagerConfig.from_json(str(path))
    return EngineDeployConfig.load(str(path), role=role)


def build_negative(output_dir: Path):
    output_dir.mkdir(parents=True, exist_ok=True)
    records = []
    for name, component, section, key, value in negative_cases():
        config = base_config()
        mutate(config, section, key, value)
        path = output_dir / f"{name}.json"
        path.write_text(json.dumps(config, indent=2, ensure_ascii=False), encoding="utf-8")
        try:
            with contextlib.redirect_stdout(io.StringIO()):
                load_for_component(path, "prefill", component)
        except Exception as exc:  # noqa: BLE001 - every rejection is recorded
            message = str(exc)
            records.append(
                {
                    "name": name,
                    "component": component,
                    "path": path.name,
                    "config": config,
                    "category": classify_message(message),
                    "message": message.splitlines()[0] if message else type(exc).__name__,
                }
            )
            continue
        raise SystemExit(f"[ERROR] negative case {name} was accepted by the Python reference")
    return records


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--corpus", default=str(ROOT / "fixtures" / "config"))
    parser.add_argument("--negative-dir", default=str(ROOT / "out" / "config-negative"))
    args = parser.parse_args()
    corpus_dir = Path(args.corpus)
    files = sorted(corpus_dir.glob("*.json"))
    if not files:
        raise SystemExit(f"[ERROR] no corpus files in {corpus_dir}")

    clear_environment()
    loaded = []
    for path in files:
        raw = json.loads(path.read_text(encoding="utf-8"))
        role = role_for(raw)
        if role is None:
            raise SystemExit(f"[ERROR] {path.name} has no engine section")
        with contextlib.redirect_stdout(io.StringIO()):
            components = load_components(path, role)
        loaded.append({"path": path.name, "role": role, **components})

    defaults = default_surface()
    negative = build_negative(Path(args.negative_dir))
    payload = {
        "corpus": loaded,
        "defaults": defaults,
        "negative": negative,
        "env": {
            "cleared": list(CLEARED_ENV),
            "role_by_file": {item["path"]: item["role"] for item in loaded},
        },
    }
    json.dump(payload, sys.stdout, ensure_ascii=False, indent=2, sort_keys=True)
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

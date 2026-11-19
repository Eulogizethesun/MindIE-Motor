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
"""Generate p16 metrics fixtures from the frozen Python reference.

Dev-only (A10/A12): imports the metrics modules from the working tree
(byte-identical to tag `python-reference` `bed3374c`) and records their output
for the `/metrics` views. Only non-metrics *plumbing* is stubbed
(`motor.common.*`, `motor.config.*`, `requests`, the engine API client and the
role-SHM probe), never metrics logic: parsing, aggregation, counter correction,
the planner, view rendering and KV-store synthesis are executed by the
reference code itself.

    python -I scripts/gen_p16_fixtures.py --out-dir fixtures/p16
"""

from __future__ import annotations

import argparse
import json
import sys
import time
import types
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
COMMIT = "bed3374ca0bd41b06dba99381a52d90cb5b7c62e"


# ---------------------------------------------------------------------------
# Plumbing stubs (never metrics logic)
# ---------------------------------------------------------------------------


def _module(name: str, **attributes) -> types.ModuleType:
    module = types.ModuleType(name)
    module.__path__ = []
    for key, value in attributes.items():
        setattr(module, key, value)
    sys.modules[name] = module
    return module


class _Logger:
    def info(self, *args, **kwargs):
        pass

    def debug(self, *args, **kwargs):
        pass

    def warning(self, *args, **kwargs):
        pass

    def error(self, *args, **kwargs):
        pass


class _RateLimitedLogger:
    def __init__(self, logger):
        self._logger = logger

    def error_window(self, *args, **kwargs):
        pass


class _ThreadSafeSingleton:
    pass


class _RequestException(Exception):
    pass


def _install_stubs() -> None:
    _module("requests", get=lambda *args, **kwargs: _Response(), RequestException=_RequestException)
    _module("motor.common")
    _module("motor.common.logger", get_logger=lambda name: _Logger())
    _module(
        "motor.common.logger.rate_limited_logger",
        RateLimitedLogger=_RateLimitedLogger,
    )
    _module("motor.common.utils")
    _module(
        "motor.common.utils.net",
        format_address=lambda host, port: f"{host}:{port}",
    )
    _module("motor.common.utils.singleton", ThreadSafeSingleton=_ThreadSafeSingleton)
    class _PDRole:
        ROLE_P = "prefill"
        ROLE_D = "decode"

    _module("motor.common.resources", PDRole=_PDRole)

    class _Instance:
        def __init__(self, **kwargs):
            self.__dict__.update(kwargs)

        def get_all_endpoints(self):
            return []

    _module("motor.common.resources.instance", Instance=_Instance)
    _module("motor.config")
    _module(
        "motor.config.coordinator",
        CoordinatorConfig=type("CoordinatorConfig", (), {"from_json": classmethod(lambda cls: cls())}),
    )
    _module("motor.coordinator.api_client")

    class _NativeEngineApiClient:
        @staticmethod
        def query_metrics(address, tls_config):
            return ""

    _module(
        "motor.coordinator.api_client.native_engine_api_client",
        NativeEngineApiClient=_NativeEngineApiClient,
    )
    _module("motor.coordinator.domain")
    _module("motor.coordinator.domain.probe", is_master_from_role_shm=lambda: True)


class _Response:
    status_code = 200

    @property
    def text(self):
        return ""


class _Planning:
    target_utilization = 0.8
    kv_target_utilization = 0.9
    ema_alpha = 0.85
    capacity_decay = 0.005
    prefill_tps_capacity_prior = 0.0
    decode_tps_capacity_prior = 0.0
    capacity_window_cycles = 200
    pd_ratio_smooth_alpha = 0.3
    pd_ratio_min = 0.05
    pd_ratio_max = 20.0


class _MetricsConfig:
    reuse_time = 3
    enable_kv_store_metrics = False
    kv_store_metrics_endpoint = ""
    kv_store_backend = ""
    kv_store_service = ""
    kv_store_metrics_port = 0
    capacity_planning = _Planning()


class _DeployConfig:
    p_instances_num = 1
    d_instances_num = 1
    hybrid_instances_num = None


class _StandbyConfig:
    enable_master_standby = False


class _CoordinatorConfig:
    prometheus_metrics_config = _MetricsConfig()
    deploy_config = _DeployConfig()
    infer_tls_config = None
    standby_config = _StandbyConfig()


def _patch_time(now: float):
    original_monotonic = time.monotonic
    original_time = time.time
    time.monotonic = lambda: now
    time.time = lambda: now
    return original_monotonic, original_time


def _restore_time(original_monotonic, original_time) -> None:
    time.monotonic = original_monotonic
    time.time = original_time


# ---------------------------------------------------------------------------
# Collect specifications
# ---------------------------------------------------------------------------


def _prefill_text(prefix_tokens: int, hits: int, queries: int, success: int, histogram: tuple[float, float, float]) -> str:
    bucket_1, bucket_2, bucket_inf = histogram
    return f"""# HELP vllm:num_requests_running Number of running requests
# TYPE vllm:num_requests_running gauge
vllm:num_requests_running{{model_name="m1",engine="0"}} 3
# HELP vllm:num_requests_waiting Number of waiting requests
# TYPE vllm:num_requests_waiting gauge
vllm:num_requests_waiting{{model_name="m1",engine="0"}} 2
# HELP vllm:kv_cache_usage_perc KV cache usage
# TYPE vllm:kv_cache_usage_perc gauge
vllm:kv_cache_usage_perc{{model_name="m1",engine="0"}} 0.25
# HELP vllm:prefix_cache_queries_total Queries
# TYPE vllm:prefix_cache_queries_total counter
vllm:prefix_cache_queries_total{{model_name="m1",engine="0"}} {queries}
# HELP vllm:prefix_cache_hits_total Hits
# TYPE vllm:prefix_cache_hits_total counter
vllm:prefix_cache_hits_total{{model_name="m1",engine="0"}} {hits}
# HELP vllm:external_prefix_cache_hits_total External hits
# TYPE vllm:external_prefix_cache_hits_total counter
vllm:external_prefix_cache_hits_total{{model_name="m1",engine="0"}} 10
# HELP vllm:prompt_tokens_total Prompt tokens
# TYPE vllm:prompt_tokens_total counter
vllm:prompt_tokens_total{{model_name="m1",engine="0"}} {prefix_tokens}
# HELP vllm:request_success_total Successful requests
# TYPE vllm:request_success_total counter
vllm:request_success_total{{model_name="m1",engine="0"}} {success}
# HELP vllm:request_prefill_time_seconds Prefill latency
# TYPE vllm:request_prefill_time_seconds histogram
vllm:request_prefill_time_seconds_bucket{{model_name="m1",le="0.5"}} {bucket_1}
vllm:request_prefill_time_seconds_bucket{{model_name="m1",le="1.0"}} {bucket_2}
vllm:request_prefill_time_seconds_bucket{{model_name="m1",le="+Inf"}} {bucket_inf}
vllm:request_prefill_time_seconds_sum{{model_name="m1"}} 2.5
vllm:request_prefill_time_seconds_count{{model_name="m1"}} {bucket_inf}
"""


def _decode_text(
    generation_tokens: int,
    success: int,
    ttft_inf: int,
    queue_sum: float,
    decode_sum: float,
) -> str:
    return f"""# HELP vllm:num_requests_running Number of running requests
# TYPE vllm:num_requests_running gauge
vllm:num_requests_running{{model_name="m1",engine="0"}} 4
# HELP vllm:num_requests_waiting Number of waiting requests
# TYPE vllm:num_requests_waiting gauge
vllm:num_requests_waiting{{model_name="m1",engine="0"}} 1
# HELP vllm:kv_cache_usage_perc KV cache usage
# TYPE vllm:kv_cache_usage_perc gauge
vllm:kv_cache_usage_perc{{model_name="m1",engine="0"}} 0.5
# HELP vllm:generation_tokens_total Generation tokens
# TYPE vllm:generation_tokens_total counter
vllm:generation_tokens_total{{model_name="m1",engine="0"}} {generation_tokens}
# HELP vllm:request_success_total Successful requests
# TYPE vllm:request_success_total counter
vllm:request_success_total{{model_name="m1",engine="0"}} {success}
# HELP vllm:cache_config_info Cache configuration
# TYPE vllm:cache_config_info gauge
vllm:cache_config_info{{model_name="m1",num_gpu_blocks="16",block_size="16"}} 1
# HELP vllm:time_to_first_token_seconds Time to first token
# TYPE vllm:time_to_first_token_seconds histogram
vllm:time_to_first_token_seconds_bucket{{model_name="m1",le="0.1"}} 1
vllm:time_to_first_token_seconds_bucket{{model_name="m1",le="0.5"}} {ttft_inf - 1}
vllm:time_to_first_token_seconds_bucket{{model_name="m1",le="+Inf"}} {ttft_inf}
vllm:time_to_first_token_seconds_sum{{model_name="m1"}} 0.9
vllm:time_to_first_token_seconds_count{{model_name="m1"}} {ttft_inf}
# HELP vllm:request_queue_time_seconds Queue time
# TYPE vllm:request_queue_time_seconds histogram
vllm:request_queue_time_seconds_bucket{{model_name="m1",le="1"}} 1
vllm:request_queue_time_seconds_bucket{{model_name="m1",le="+Inf"}} {ttft_inf}
vllm:request_queue_time_seconds_sum{{model_name="m1"}} {queue_sum}
vllm:request_queue_time_seconds_count{{model_name="m1"}} {ttft_inf}
# HELP vllm:request_decode_time_seconds Decode time
# TYPE vllm:request_decode_time_seconds histogram
vllm:request_decode_time_seconds_bucket{{model_name="m1",le="1"}} 2
vllm:request_decode_time_seconds_bucket{{model_name="m1",le="+Inf"}} {ttft_inf}
vllm:request_decode_time_seconds_sum{{model_name="m1"}} {decode_sum}
vllm:request_decode_time_seconds_count{{model_name="m1"}} {ttft_inf}
"""


def _cycles() -> list[dict]:
    cycle_one = {
        "1": {
            "role": "prefill",
            "job_name": "job-p",
            "model_name": "m1",
            "engine_type": "vllm",
            "endpoints": {
                "0": {
                    "pod_ip": "10.0.0.1",
                    "metrics_str": _prefill_text(1000, 40, 100, 10, (1, 2, 3)),
                },
                "1": {
                    "pod_ip": "10.0.0.1",
                    "metrics_str": _prefill_text(500, 20, 200, 5, (2, 3, 4)),
                },
            },
        },
        "2": {
            "role": "decode",
            "job_name": "job-d",
            "model_name": "m1",
            "engine_type": "vllm",
            "endpoints": {
                "0": {
                    "pod_ip": "10.0.0.2",
                    "metrics_str": _decode_text(2000, 10, 5, 1.5, 4.0),
                },
                "1": {
                    "pod_ip": "10.0.0.2",
                    "metrics_str": _decode_text(1000, 5, 3, 0.5, 2.0),
                },
            },
        },
    }
    cycle_two = {
        "1": {
            "role": "prefill",
            "job_name": "job-p",
            "model_name": "m1",
            "engine_type": "vllm",
            "endpoints": {
                "0": {
                    "pod_ip": "10.0.0.1",
                    "metrics_str": _prefill_text(1600, 70, 150, 16, (2, 3, 4)),
                },
                "1": {
                    "pod_ip": "10.0.0.1",
                    "metrics_str": _prefill_text(900, 35, 260, 9, (3, 4, 5)),
                },
            },
        },
        "2": {
            "role": "decode",
            "job_name": "job-d",
            "model_name": "m1",
            "engine_type": "vllm",
            "endpoints": {
                "0": {
                    "pod_ip": "10.0.0.2",
                    "metrics_str": _decode_text(2600, 16, 8, 3.0, 6.5),
                },
                "1": {
                    "pod_ip": "10.0.0.2",
                    "metrics_str": _decode_text(1400, 8, 4, 1.0, 3.0),
                },
            },
        },
    }
    return [
        {"now": 1000.0, "collects": cycle_one},
        {"now": 1002.0, "collects": cycle_two},
    ]


def _scenario(name: str, metrics_type: str, role, metrics_format: str = "prometheus") -> dict:
    return {
        "name": name,
        "cycles": _cycles(),
        "view": {"metrics_type": metrics_type, "role": role, "format": metrics_format},
    }


MEMCACHE_RAW = """# HELP memcache_total_capacity_bytes total
# TYPE memcache_total_capacity_bytes gauge
memcache_total_capacity_bytes{medium="dram"} 1073741824
memcache_allocated_bytes{medium="dram"} 536870912
memcache_stored_keys 3
memcache_evict_operations_total 4
"""

MOONCAKE_RAW = """master_allocated_bytes 1073741824
master_total_capacity_bytes 2147483648
master_key_count 7
master_evicted_key_count 2
master_get_failures_total 5
"""


def build_fixture(mc) -> dict:
    scenarios = [
        _scenario("full", "full", None),
        _scenario("instance", "instance", None),
        _scenario("role", "role", None),
        _scenario("role_prefill", "role", "prefill"),
        _scenario("dp", "dp", None),
        _scenario("node", "node", None),
        _scenario("motor", "motor", None),
        _scenario("otel_full", "full", None, "opentelemetry"),
    ]

    for scenario in scenarios:
        collector = mc.MetricsCollector(_CoordinatorConfig())
        view = scenario["view"]
        # `/metrics` is scraped every cycle in production: render once per
        # cycle so the KV hit-rate window accumulates two samples, and keep
        # the final render as the fixture.
        rendered = None
        for cycle in scenario["cycles"]:
            collects = _build_collects(mc, cycle["collects"])
            originals = _patch_time(cycle["now"])
            try:
                collector._motor_computer.compute_pre_aggregation(collects)
                collector._motor_computer.update_planner(collects, collector._prometheus_metrics_config)
            finally:
                _restore_time(*originals)
            collector._last_collects = collects
            collector._collects_version += 1
            collector._caches = {}
            collector._cache_version = -1
            originals = _patch_time(cycle["now"])
            try:
                rendered = collector.get_metrics(
                    view["metrics_type"], view["role"], view["format"]
                )
            finally:
                _restore_time(*originals)
        if view["format"] == "opentelemetry":
            scenario["expected_json"] = rendered
        else:
            scenario["expected_text"] = rendered

    scenarios.append(
        {
            "name": "kvstore_memcache",
            "kvstore": {"raw": MEMCACHE_RAW, "backend": "memcache"},
            "expected_text": mc._filter_kvstore_metrics(MEMCACHE_RAW, "memcache"),
        }
    )
    scenarios.append(
        {
            "name": "kvstore_mooncake",
            "kvstore": {"raw": MOONCAKE_RAW, "backend": "mooncake"},
            "expected_text": mc._filter_kvstore_metrics(MOONCAKE_RAW, "mooncake"),
        }
    )
    return {"commit": COMMIT, "scenarios": scenarios}


def _build_collects(mc, spec: dict) -> dict:
    collects = {}
    for ins_id_text, instance in spec.items():
        endpoints = {}
        for ep_id_text, endpoint in instance["endpoints"].items():
            metrics_str = endpoint["metrics_str"]
            endpoints[int(ep_id_text)] = {
                "metrics_str": metrics_str,
                "pod_ip": endpoint.get("pod_ip", ""),
                "metrics": mc.parse_metric_text(metrics_str),
            }
        collects[int(ins_id_text)] = {
            "role": instance["role"],
            "job_name": instance.get("job_name", ""),
            "model_name": instance.get("model_name", ""),
            "engine_type": instance.get("engine_type", ""),
            "endpoints": endpoints,
        }
    return collects


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out-dir", default="fixtures/p16")
    args = parser.parse_args()

    _install_stubs()
    sys.path.insert(0, str(ROOT))
    import motor.coordinator.metrics.metrics_collector as mc  # noqa: E402

    fixture = build_fixture(mc)
    out_dir = ROOT / args.out_dir
    out_dir.mkdir(parents=True, exist_ok=True)
    text_path = out_dir / "prometheus_text.json"
    text_path.write_text(json.dumps(fixture, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"wrote {text_path} ({len(fixture['scenarios'])} scenarios)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

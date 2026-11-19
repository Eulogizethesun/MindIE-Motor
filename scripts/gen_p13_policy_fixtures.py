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
"""Generate the p13 policy replay fixtures from the frozen Python reference.

Dev-only (A10/A12): loads `motor/coordinator/scheduler/policy/*.py` and
`motor/coordinator/scheduler/allocate_arbitration.py` from the working tree
(byte-identical to tag `python-reference` `bed3374c`) with I/O stubs for logging,
configuration, tokenizer loading and the conductor client, then records the
reference decisions.

The stubs replace only I/O, never policy logic: instance/endpoint data models,
the conductor tenant map and the tokenizer are inputs; every ranking, scoring
and arbitration decision is executed by the reference code itself.

    python scripts/gen_p13_policy_fixtures.py --out-dir fixtures/p13
"""

from __future__ import annotations

import argparse
import enum
import importlib.util
import json
import random
import sys
import types
from pathlib import Path

COMMIT = "bed3374ca0bd41b06dba99381a52d90cb5b7c62e"
ROOT = Path(__file__).resolve().parents[1]
SCHEDULER = ROOT / "motor/coordinator/scheduler"
POLICY_DIR = SCHEDULER / "policy"


# ---------------------------------------------------------------------------
# Import stubs (I/O only)
# ---------------------------------------------------------------------------


def _module(name: str) -> types.ModuleType:
    module = types.ModuleType(name)
    module.__path__ = []
    sys.modules[name] = module
    return module


class _Logger:
    def debug(self, *args, **kwargs):
        pass

    info = warning = error = critical = debug


class Workload:
    def __init__(self, active_tokens: float = 0) -> None:
        self.active_tokens = active_tokens

    def calculate_workload_score(self) -> float:
        return self.active_tokens


class PDRole(str, enum.Enum):
    ROLE_E = "encode"
    ROLE_P = "prefill"
    ROLE_D = "decode"
    ROLE_U = "union"

    @classmethod
    def _missing_(cls, value):
        if value == "both":
            return cls.ROLE_U
        return None


class Endpoint:
    def __init__(self, endpoint_id: int, workload: Workload | None = None, headless: bool = False) -> None:
        self.id = endpoint_id
        self.ip = "10.0.0.1"
        self.business_port = "8000"
        self.workload = workload or Workload()
        self.headless = headless


class Instance:
    def __init__(
        self,
        instance_id: int,
        role: str,
        endpoints: dict[str, dict[int, Endpoint]],
        gathered_workload: Workload | None = None,
        enable_multi_endpoints: bool = True,
        engine_type: str = "vllm",
    ) -> None:
        self.id = instance_id
        self.role = role
        self.endpoints = endpoints
        self.gathered_workload = gathered_workload or Workload()
        self.enable_multi_endpoints = enable_multi_endpoints
        self.engine_type = engine_type

    def get_all_endpoints(self):
        result = []
        for pod_endpoints in self.endpoints.values():
            for endpoint in pod_endpoints.values():
                if endpoint.headless:
                    continue
                if self.enable_multi_endpoints or endpoint.id == 0:
                    result.append(endpoint)
        return tuple(result)


class RequestInfo:
    def __init__(self, req_data=None, req_id="req", token_ids=None) -> None:
        self.req_data = req_data or {}
        self.req_id = req_id
        self.token_ids = token_ids
        self.engine_token_ids = None
        self.api = ""
        self.entry_api = ""
        self.kv_affinity_debug = None
        self.kv_routed_dp_rank = None

    def effective_entry_api(self) -> str:
        return self.entry_api or self.api


class OpenAIField(str, enum.Enum):
    MESSAGES = "messages"
    PROMPT = "prompt"
    ROLE = "role"
    CONTENT = "content"
    MAX_TOKENS = "max_tokens"
    MAX_COMPLETION_TOKENS = "max_completion_tokens"
    TOOLS = "tools"
    TOOLS_CALLS = "tool_calls"
    FUNCTION = "function"
    ARGUMENTS = "arguments"


class SchedulerType(str, enum.Enum):
    ROUND_ROBIN = "round_robin"
    LOAD_BALANCE = "load_balance"
    KV_CACHE_AFFINITY = "kv_cache_affinity"
    DYNAMIC_BUCKET = "dynamic_bucket"


class _KVConductorConfig:
    block_size = 16
    conductor_service = ""
    model_path = ""
    engine_type = "vllm"


class _SchedulerConfig:
    kv_conductor_config = _KVConductorConfig()
    prefill_scheduler_type = SchedulerType.LOAD_BALANCE
    decode_scheduler_type = SchedulerType.LOAD_BALANCE
    endpoint_instance_score_weight = 0.05

    @staticmethod
    def uses_kv_cache_affinity() -> bool:
        return False

    @staticmethod
    def uses_dynamic_bucket() -> bool:
        return False


class CoordinatorConfig:
    scheduler_config = _SchedulerConfig()
    tracer_config = types.SimpleNamespace(endpoint="")
    render_config = types.SimpleNamespace(enable=False)
    context_budget_mode = "off"


def _install_stubs() -> None:
    for name in (
        "motor",
        "motor.common",
        "motor.common.resources",
        "motor.common.utils",
        "motor.coordinator",
        "motor.coordinator.domain",
        "motor.coordinator.models",
        "motor.coordinator.api_client",
        "motor.coordinator.scheduler",
        "motor.coordinator.scheduler.policy",
        "motor.coordinator.scheduler.runtime",
        "motor.config",
    ):
        _module(name)

    logger = _Logger()
    _module("motor.common.logger").get_logger = lambda *_a, **_k: logger

    resources_instance = _module("motor.common.resources.instance")
    resources_instance.Instance = Instance
    resources_instance.PDRole = PDRole
    resources_endpoint = _module("motor.common.resources.endpoint")
    resources_endpoint.Endpoint = Endpoint
    resources_endpoint.Workload = Workload

    singleton = _module("motor.common.utils.singleton")

    class ThreadSafeSingleton:
        def __new__(cls, *args, **kwargs):
            return super().__new__(cls)

    singleton.ThreadSafeSingleton = ThreadSafeSingleton

    domain = sys.modules["motor.coordinator.domain"]

    class InstanceProvider:
        pass

    domain.InstanceProvider = InstanceProvider

    translator = _module("motor.coordinator.domain.block_offset_translator")
    translator._DSV4_USER_MARKER = "<｜User｜>"
    translator._DSV4_ASSISTANT_MARKER = "<｜Assistant｜>"
    translator._DSV4_EOS_MARKER = "<｜end▁of▁sentence｜>"
    translator.attach_block_offsets = lambda *_a, **_k: None

    responses = _module("motor.coordinator.domain.responses_input")
    spec = importlib.util.spec_from_file_location(
        "motor.coordinator.domain.responses_input",
        ROOT / "motor/coordinator/domain/responses_input.py",
    )
    spec.loader.exec_module(responses)

    constants = _module("motor.coordinator.models.constants")
    constants.OpenAIField = OpenAIField

    request_module = _module("motor.coordinator.models.request")
    request_module.RequestInfo = RequestInfo

    config = _module("motor.config.coordinator")
    config.SchedulerType = SchedulerType
    config.CoordinatorConfig = CoordinatorConfig
    config.SchedulerConfig = _SchedulerConfig
    config.KV_AFFINITY_MODE_UNIFIED = "unified"
    config.KV_AFFINITY_MODE_LOAD_GATED = "load_gated"
    config.CONTEXT_BUDGET_ON = "on"
    config.AIGW_P_MAX_SEQLEN = "p_max_seqlen"
    config.AIGW_D_MAX_SEQLEN = "d_max_seqlen"

    conductor = _module("motor.coordinator.api_client.conductor_api_client")
    conductor.TENANT_ID = "default"

    def conductor_instance_id(instance: Instance) -> str:
        engine = "sglang" if str(getattr(instance, "engine_type", "")).strip().lower() == "sglang" else "vllm"
        if instance.role == PDRole.ROLE_U:
            return f"{engine}-union-{instance.id}"
        return f"{engine}-prefill-{instance.id}"

    conductor.conductor_instance_id = conductor_instance_id

    class ConductorApiClient:
        coordinator_config = CoordinatorConfig()

        @staticmethod
        def query_conductor(instances, token_ids):
            raise AssertionError("the generator passes tenant maps explicitly")

    conductor.ConductorApiClient = ConductorApiClient

    kv_usage = _module("motor.coordinator.scheduler.runtime.kv_usage")
    kv_usage._USAGE = {}

    def get_endpoint_kv_cache_usage(instance, endpoint):
        return kv_usage._USAGE.get((instance.id, endpoint.id))

    kv_usage.get_endpoint_kv_cache_usage = get_endpoint_kv_cache_usage

    zmq_protocol = _module("motor.coordinator.scheduler.runtime.zmq_protocol")
    zmq_protocol.CANDIDATE_POLICY_LOAD_BALANCE = "load_balance"
    zmq_protocol.CANDIDATE_POLICY_ROUND_ROBIN = "round_robin"
    zmq_protocol.CANDIDATE_POLICY_KV_CACHE_AFFINITY = "kv_cache_affinity"
    zmq_protocol.CANDIDATE_POLICY_DYNAMIC_BUCKET = "dynamic_bucket"
    zmq_protocol.KNOWN_CANDIDATE_POLICIES = (
        "load_balance",
        "round_robin",
        "kv_cache_affinity",
        "dynamic_bucket",
    )


def _load(name: str, path: Path) -> types.ModuleType:
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise SystemExit(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


def load_reference():
    _install_stubs()
    utils = _load("motor.coordinator.scheduler.policy.utils", POLICY_DIR / "utils.py")
    base = _load("motor.coordinator.scheduler.policy.base", POLICY_DIR / "base.py")
    round_robin = _load("motor.coordinator.scheduler.policy.round_robin", POLICY_DIR / "round_robin.py")
    load_balance = _load("motor.coordinator.scheduler.policy.load_balance", POLICY_DIR / "load_balance.py")
    affinity = _load(
        "motor.coordinator.scheduler.policy.kv_cache_affinity",
        POLICY_DIR / "kv_cache_affinity.py",
    )
    dynamic_bucket = _load(
        "motor.coordinator.scheduler.policy.dynamic_bucket",
        POLICY_DIR / "dynamic_bucket.py",
    )
    factory = _load("motor.coordinator.scheduler.policy.factory", POLICY_DIR / "factory.py")
    arbitration = _load(
        "motor.coordinator.scheduler.allocate_arbitration",
        SCHEDULER / "allocate_arbitration.py",
    )
    return types.SimpleNamespace(
        utils=utils,
        base=base,
        round_robin=round_robin,
        load_balance=load_balance,
        affinity=affinity,
        dynamic_bucket=dynamic_bucket,
        factory=factory,
        arbitration=arbitration,
    )


# ---------------------------------------------------------------------------
# Data helpers
# ---------------------------------------------------------------------------


def instance_json(
    instance_id: int,
    role: str,
    pods: dict[str, list[tuple[int, float, bool]]],
    gathered: float = 0.0,
    engine_type: str = "vllm",
    multi_endpoints: bool = True,
) -> dict:
    endpoints = {}
    for pod in sorted(pods):
        endpoints[pod] = {
            str(endpoint_id): {
                "id": endpoint_id,
                "ip": pod,
                "business_port": "8000",
                "headless": headless,
                "workload": {"active_tokens": tokens},
            }
            for endpoint_id, tokens, headless in sorted(pods[pod])
        }
    return {
        "job_name": f"job-{instance_id}",
        "model_name": "model",
        "engine_type": engine_type,
        "id": instance_id,
        "role": role,
        "enable_multi_endpoints": multi_endpoints,
        "endpoints": endpoints,
        "gathered_workload": {"active_tokens": gathered},
    }


def py_instance(document: dict) -> Instance:
    endpoints: dict[str, dict[int, Endpoint]] = {}
    for pod, pod_endpoints in document["endpoints"].items():
        endpoints[pod] = {
            int(endpoint_id): Endpoint(
                int(endpoint_id),
                Workload(endpoint["workload"]["active_tokens"]),
                bool(endpoint.get("headless", False)),
            )
            for endpoint_id, endpoint in pod_endpoints.items()
        }
    return Instance(
        document["id"],
        document["role"],
        endpoints,
        Workload(document.get("gathered_workload", {}).get("active_tokens", 0.0)),
        bool(document.get("enable_multi_endpoints", True)),
        str(document.get("engine_type") or "vllm"),
    )


def py_instances(documents: list[dict]) -> list[Instance]:
    return [py_instance(document) for document in documents]


class _Provider:
    def __init__(self, instances: list[Instance]) -> None:
        self.instances = instances

    def get_available_instances(self, role=None):
        return {
            instance.id: instance
            for instance in self.instances
            if role is None or instance.role == role
        }


def _draw_sequence(base: float, step: float):
    """Ordered random draws; ascending vs descending exposes equal-score ties."""
    state = {"index": 0}

    def draw() -> float:
        value = base + (state["index"] % 89) * step
        state["index"] += 1
        return value

    return draw


def _stable(fn) -> tuple[bool, object]:
    """Run `fn` with an ascending and a descending random draw sequence."""
    original = random.random
    outputs = []
    try:
        for base, step in ((0.1, 0.001), (0.9, -0.001)):
            random.random = _draw_sequence(base, step)
            outputs.append(fn())
    finally:
        random.random = original
    return outputs[0] == outputs[1], outputs[0]


def _role(value: str):
    return PDRole(value)


# ---------------------------------------------------------------------------
# Fixture builders
# ---------------------------------------------------------------------------


def build_policy_replay(ref) -> dict:
    cases = []
    decisions = 0

    # Round robin: 60 cases x 5 steps.
    for case_index in range(60):
        count = 3 + case_index % 3
        documents = []
        for offset in range(count):
            instance_id = 10 + offset
            endpoint_count = 1 + (case_index + offset) % 3
            documents.append(
                instance_json(
                    instance_id,
                    "prefill" if offset % 2 == 0 else "decode",
                    {"10.0.0.%d" % (offset + 1): [(eid, 0.0, False) for eid in range(endpoint_count)]},
                )
            )
        instances = py_instances(documents)
        policy = ref.round_robin.RoundRobinPolicy(instance_provider=_Provider(instances))
        steps = []
        for step in range(5):
            role = "prefill" if step % 2 == 0 else "decode"
            selected = policy.select_instance_and_endpoint_from_list(instances, _role(role), None)
            steps.append({"role": role, "expected": [selected[0].id, selected[1].id]})
            decisions += 1
        cases.append({"id": "rr-%03d" % case_index, "policy": "round_robin", "instances": documents, "steps": steps})

    # Load balance: 300 one-step decisions.
    for case_index in range(360):
        count = 2 + case_index % 4
        documents = []
        for offset in range(count):
            endpoint_count = 1 + (case_index + offset) % 3
            tokens = [float(3 + (case_index * 7 + offset * 5 + eid * 2) % 37) for eid in range(endpoint_count)]
            gathered = float(5 + (case_index * 3 + offset * 11) % 53)
            documents.append(
                instance_json(
                    20 + offset,
                    "prefill" if offset % 2 == 0 else "decode",
                    {"10.0.0.%d" % (offset + 1): [(eid, tokens[eid], False) for eid in range(endpoint_count)]},
                    gathered=gathered,
                )
            )
        instances = py_instances(documents)
        weight = [0.0, 0.05, 0.5][case_index % 3]
        role = "prefill" if case_index % 2 == 0 else "decode"
        stable, selected = _stable(
            lambda: ref.load_balance.LoadBalancePolicy.select_endpoint_from_list(
                instances, _role(role), weight
            )
        )
        if not stable or selected is None:
            continue
        cases.append(
            {
                "id": "lb-%03d" % case_index,
                "policy": "load_balance",
                "score_weight": weight,
                "instances": documents,
                "steps": [{"role": role, "expected": [selected[0].id, selected[1].id]}],
            }
        )
        decisions += 1

    # Dynamic bucket: 60 cases x 5 steps with one accumulated selector.
    for case_index in range(60):
        count = 2 + case_index % 3
        documents = []
        for offset in range(count):
            endpoint_count = 1 + (case_index + offset) % 2
            tokens = [float(1 + (case_index * 5 + offset * 3 + eid * 7) % 29) for eid in range(endpoint_count)]
            documents.append(
                instance_json(
                    30 + offset,
                    "decode",
                    {"10.0.0.%d" % (offset + 1): [(eid, tokens[eid], False) for eid in range(endpoint_count)]},
                )
            )
        instances = py_instances(documents)
        selector = ref.dynamic_bucket.DynamicBucketSelector(
            short_bucket_median=16 * 1024,
            long_bucket_median=96 * 1024,
            bucket_border=32 * 1024,
            length_scale=1.0,
            load_scale=[1.0, 2.0, 4.0][case_index % 3],
            short_bucket_count=case_index % 3,
            long_bucket_count=(case_index + 1) % 3,
        )
        steps = []
        for step in range(5):
            req_length = [128, 2048, 32 * 1024, 40 * 1024, 200 * 1024][step]
            selected = ref.dynamic_bucket.DynamicBucketPolicy.select_endpoint_from_list(
                instances, req_length, selector
            )
            steps.append(
                {
                    "req_length": req_length,
                    "expected": None if selected is None else [selected[0].id, selected[1].id],
                }
            )
            decisions += 1
        cases.append(
            {
                "id": "db-%03d" % case_index,
                "policy": "dynamic_bucket",
                "selector": {
                    "short_bucket_median": 16 * 1024,
                    "long_bucket_median": 96 * 1024,
                    "bucket_border": 32 * 1024,
                    "length_scale": 1.0,
                    "load_scale": [1.0, 2.0, 4.0][case_index % 3],
                    "short_bucket_count": case_index % 3,
                    "long_bucket_count": (case_index + 1) % 3,
                },
                "instances": documents,
                "steps": steps,
            }
        )

    # KV cache affinity: 120 one-step decisions (unified / load gated).
    for case_index in range(150):
        mode = "load_gated" if case_index % 3 == 0 else "unified"
        count = 2 + case_index % 3
        documents = []
        tenant = {}
        for offset in range(count):
            instance_id = 40 + offset
            tokens = [float(1 + (case_index * 11 + offset * 7) % 41)]
            role = "prefill"
            documents.append(
                instance_json(
                    instance_id,
                    role,
                    {"10.0.0.%d" % (offset + 1): [(0, tokens[0], False)]},
                    gathered=0.0,
                )
            )
            matched = (case_index * 13 + offset * 17) % 23
            tenant["vllm-prefill-%d" % instance_id] = {"0": matched}
        token_length = 16 + (case_index * 3) % 57
        token_ids = [1] * token_length
        params = {
            "mode": mode,
            "overlap_credit": 1.0,
            "prefill_load_scale": 1.0,
            "load_weight": [1.0, 0.5, 2.0][case_index % 3],
            "load_gate_topn": [0, 1, 2][case_index % 3],
            "w_npu": 1.0,
            "w_cpu": 1.0,
            "w_disk": 0.0,
            "hit_rate_threshold": 0.0,
            "top_k": 1,
            "block_size": 16,
        }
        instances = py_instances(documents)
        py_tenant = {key: {"DP": value} for key, value in tenant.items()}
        request = RequestInfo(req_data={"prompt": token_ids}, token_ids=list(token_ids))

        def run():
            if mode == "load_gated":
                return ref.affinity.KvCacheAffinityPolicy._select_load_gated(
                    instances,
                    py_tenant,
                    token_length,
                    params["overlap_credit"],
                    params["load_gate_topn"] or 2,
                    top_k=1,
                    req_info=request,
                    w_npu=params["w_npu"],
                    w_cpu=params["w_cpu"],
                    w_disk=params["w_disk"],
                    block_size=params["block_size"],
                    hit_rate_threshold=params["hit_rate_threshold"],
                )
            return ref.affinity.KvCacheAffinityPolicy._select_with_load(
                instances,
                py_tenant,
                token_length,
                params["overlap_credit"],
                params["prefill_load_scale"],
                params["load_weight"],
                top_k=1,
                req_info=request,
                w_npu=params["w_npu"],
                w_cpu=params["w_cpu"],
                w_disk=params["w_disk"],
                block_size=params["block_size"],
                hit_rate_threshold=params["hit_rate_threshold"],
            )

        stable, ranked = _stable(run)
        if not stable or not ranked:
            continue
        cases.append(
            {
                "id": "ka-%03d" % case_index,
                "policy": "kv_cache_affinity",
                "params": params,
                "token_ids": token_ids,
                "tenant": tenant,
                "instances": documents,
                "steps": [{"expected": [ranked[0][0].id, ranked[0][1].id]}],
            }
        )
        decisions += 1

    return {
        "schema": 1,
        "python_commit": COMMIT,
        "decisions": decisions,
        "cases": cases,
    }


def build_arbitration_replay(ref) -> dict:
    cases = []
    original_random = random.random
    try:
        for case_index in range(150):
            policy = [
                "load_balance",
                "kv_cache_affinity",
                "dynamic_bucket",
                "round_robin",
                None,
            ][case_index % 5]
            role = "decode" if case_index % 2 == 0 else "prefill"
            count = 2 + case_index % 4
            documents = []
            for offset in range(count):
                instance_id = 60 + offset
                tokens = [float(2 + (case_index * 9 + offset * 13 + eid) % 47) for eid in range(1 + offset % 2)]
                documents.append(
                    instance_json(
                        instance_id,
                        role,
                        {"10.0.0.%d" % (offset + 1): [(eid, tokens[eid], False) for eid in range(len(tokens))]},
                        gathered=float(3 + (case_index * 5 + offset * 7) % 31),
                    )
                )
            instances = py_instances(documents)
            by_id = {instance.id: instance for instance in instances}
            blocked = {instances[0].id} if case_index % 7 == 0 else set()
            excluded = [[instances[0].id, 0]] if case_index % 4 == 0 else []
            excluded_pairs = {tuple(pair) for pair in excluded}
            candidates = [[instance.id, endpoint.id] for instance in instances for endpoint in instance.get_all_endpoints()]
            candidate = candidates[0]
            affinity_candidates = [
                [instance.id, endpoint.id, float((case_index * 3 + index * 5) % 17)]
                for index, (instance, endpoint) in enumerate(
                    (instance, endpoint)
                    for instance in instances
                    for endpoint in instance.get_all_endpoints()
                )
            ]

            context = ref.arbitration.ArbitrationContext(
                get_available_instances=lambda selected_role: {
                    instance.id: instance
                    for instance in instances
                    if selected_role is None or instance.role == selected_role
                },
                is_instance_circuit_open=lambda instance_id: instance_id in blocked,
                endpoint_instance_score_weight=0.05,
                is_load_balance_scheduler=case_index % 6 == 1,
                kv_usage_provider=None,
            )

            def run():
                return ref.arbitration.select_authoritative_allocate_candidate(
                    context,
                    tuple(candidate),
                    [tuple(item) for item in candidates],
                    _role(role),
                    policy,
                    affinity_candidates=[tuple(item) for item in affinity_candidates],
                    prefill_load_scale=1.0,
                    load_weight=1.0,
                    required_engine_type=None,
                    excluded=excluded_pairs,
                    required_dispatch_capability=None,
                    req_id=None,
                )

            random.random = _draw_sequence(0.1, 0.001)
            first = run()
            random.random = _draw_sequence(0.9, -0.001)
            second = run()
            if first != second:
                random.random = original_random
                continue
            if first is None:
                continue
            cases.append(
                {
                    "id": "arb-%03d" % case_index,
                    "candidate_policy": policy,
                    "role": role,
                    "is_load_balance_scheduler": case_index % 6 == 1,
                    "blocked": sorted(blocked),
                    "excluded": excluded,
                    "candidate": candidate,
                    "candidates": candidates,
                    "affinity_candidates": affinity_candidates,
                    "prefill_load_scale": 1.0,
                    "load_weight": 1.0,
                    "instances": documents,
                    "expected": [first[0].id, first[1].id],
                    "expected_score": first[2],
                    "cas_changed": bool(excluded) or bool(blocked),
                }
            )
    finally:
        random.random = original_random
    return {"schema": 1, "python_commit": COMMIT, "cases": cases}


def build_affinity_scoring(ref) -> dict:
    weighted = []
    block_cases = [
        {"npu_blocks": 2, "cpu_blocks": 1, "disk_blocks": 0, "matched_tokens": 99},
        {"npu_blocks": 0, "cpu_blocks": 3, "disk_blocks": 2, "matched_tokens": 5},
        {"npu_blocks": 5, "cpu_blocks": None, "disk_blocks": None, "matched_tokens": 0},
        {"npu_end": 3, "cpu_end": 1, "matched_tokens": 7},
        {"matched_tokens": 11},
    ]
    for case in block_cases:
        for block_size in (0, 1, 16):
            for weights in ((1.0, 1.0, 0.0), (1.0, 0.5, 0.25)):
                weighted.append(
                    {
                        "match": case,
                        "block_size": block_size,
                        "w_npu": weights[0],
                        "w_cpu": weights[1],
                        "w_disk": weights[2],
                        "expected": ref.affinity.KvCacheAffinityPolicy._weighted_matched_tokens(
                            case, block_size, *weights
                        ),
                    }
                )
    for plain in (0, 7, 123):
        weighted.append(
            {
                "match": plain,
                "block_size": 16,
                "w_npu": 1.0,
                "w_cpu": 1.0,
                "w_disk": 0.0,
                "expected": ref.affinity.KvCacheAffinityPolicy._weighted_matched_tokens(
                    plain, 16, 1.0, 1.0, 0.0
                ),
            }
        )

    tier_hits = []
    for case in block_cases:
        for block_size in (0, 16):
            hit = ref.affinity.KvCacheAffinityPolicy._tier_hit_tokens(case, block_size)
            tier_hits.append(
                {
                    "match": case,
                    "block_size": block_size,
                    "expected": None if hit is None else list(hit),
                }
            )

    folded = []
    for dp_map in (
        {"0": 3, "1": 9, "2": 4},
        {"0": 0, "1": 0},
        {"0": {"npu_blocks": 1, "matched_tokens": 0}, "1": {"npu_blocks": 3, "matched_tokens": 0}},
        {"5": 2},
    ):
        for endpoint_id in (0, 5):
            for fold in (False, True):
                raw, rank = ref.affinity.KvCacheAffinityPolicy._matched_raw_for_endpoint(
                    dp_map, Endpoint(endpoint_id), fold
                )
                folded.append(
                    {
                        "dp": dp_map,
                        "endpoint_id": endpoint_id,
                        "fold": fold,
                        "expected_raw": raw,
                        "expected_rank": rank,
                    }
                )

    hit_rates = []
    for threshold in (0.0, 0.25, 0.5, 1.0):
        for isl, matched in ((10, [5]), (10, [10]), (10, [0]), (0, [3]), (10, [])):
            raw = [
                (0.0, value, 0.0, Instance(1, "prefill", {}), Endpoint(0), None)
                for value in matched
            ]
            hit_rates.append(
                {
                    "threshold": threshold,
                    "isl": isl,
                    "matched": matched,
                    "below": ref.affinity.KvCacheAffinityPolicy._hit_rate_below_threshold(
                        raw, isl, threshold
                    ),
                }
            )

    return {
        "schema": 1,
        "python_commit": COMMIT,
        "weighted_tokens": weighted,
        "tier_hits": tier_hits,
        "folded": folded,
        "hit_rates": hit_rates,
    }


def build_dynamic_bucket(ref) -> dict:
    validation = []
    for args in (
        {"load_scale": 0.0},
        {"short_bucket_median": 0},
        {"long_bucket_median": 2048, "bucket_border": 2048},
        {"short_bucket_count": -1},
        {"long_bucket_count": -1},
    ):
        base = {
            "short_bucket_median": 1024,
            "long_bucket_median": 4096,
            "bucket_border": 2048,
            "length_scale": 1.0,
            "load_scale": 4.0,
            "short_bucket_count": 0,
            "long_bucket_count": 0,
        }
        base.update(args)
        try:
            ref.dynamic_bucket.DynamicBucketSelector(**base)
            validation.append({"args": base, "ok": True, "error": None})
        except ValueError as error:
            validation.append({"args": base, "ok": False, "error": str(error)})

    sigmoid = []
    sigmoid_selector = ref.dynamic_bucket.DynamicBucketSelector(1024, 4096, 2048, 1.0, 4.0, 0, 0)
    for value in (-1000.0, -5.0, -1.0, 0.0, 1.0, 5.0, 1000.0):
        sigmoid.append(
            {
                "input": value,
                "expected": sigmoid_selector._sigmoid_affinity(value),
            }
        )

    select_bucket = []
    for short_load, long_load in ((0.0, 0.0), (10.0, 1.0), (1.0, 10.0), (5.0, 5.0)):
        selector = ref.dynamic_bucket.DynamicBucketSelector(1024, 4096, 2048, 1.0, 4.0, 0, 0)
        selector.short_bucket_load = short_load
        selector.long_bucket_load = long_load
        for length in (0, 512, 2048, 2049, 4096, 100_000):
            select_bucket.append(
                {
                    "short_load": short_load,
                    "long_load": long_load,
                    "length": length,
                    "expected": selector.select_bucket(length),
                }
            )

    split = []
    for total_count, short_count, long_count in (
        (0, 0, 0),
        (1, 0, 0),
        (2, 0, 0),
        (3, 0, 0),
        (4, 0, 0),
        (5, 0, 0),
        (3, 1, 1),
        (4, 1, 1),
        (5, 2, 1),
        (6, 1, 2),
        (3, 5, 0),
        (3, 0, 5),
    ):
        split.append(
            {
                "total_count": total_count,
                "short_count": short_count,
                "long_count": long_count,
                "expected": ref.dynamic_bucket.DynamicBucketPolicy.resolve_short_bucket_count(
                    total_count, short_count, long_count
                ),
            }
        )

    build = []
    for case_index in range(12):
        documents = [
            instance_json(
                70 + offset,
                "decode",
                {"10.0.0.%d" % (offset + 1): [(eid, float(1 + eid + offset), False) for eid in range(1 + offset % 3)]},
            )
            for offset in range(1 + case_index % 4)
        ]
        instances = py_instances(documents)
        short_count = case_index % 4
        long_count = (case_index + 1) % 4
        buckets = ref.dynamic_bucket.DynamicBucketPolicy.build_bucket_endpoints(
            instances, short_count, long_count
        )
        build.append(
            {
                "instances": documents,
                "short_count": short_count,
                "long_count": long_count,
                "expected": [[item.instance.id, item.endpoint.id, item.bucket] for item in buckets],
            }
        )

    return {
        "schema": 1,
        "python_commit": COMMIT,
        "validation": validation,
        "sigmoid": sigmoid,
        "select_bucket": select_bucket,
        "split": split,
        "build": build,
        "circuit_breaker": {
            "failure_threshold": 3,
            "base_timeout_s": 30.0,
            "max_timeout_s": 300.0,
            "source": "motor/config/coordinator.py:590-591 (frozen reference bed3374c)",
        },
    }


def build_tokenizer_equivalence(ref) -> dict:
    messages = [
        {
            "role": "user",
            "content": [
                {"type": "text", "text": "你好，世界"},
                {"type": "input_text", "text": "hello <|im_start|>"},
                {"type": "image_url", "image_url": {"url": "u"}},
            ],
            "tool_calls": [
                {"type": "function", "function": {"name": "f", "arguments": "{\"a\": 1}"}}
            ],
        },
        {"role": "tool", "content": [{"type": "text", "text": "ok"}, {"type": "text", "text": "done"}]},
        {"role": "assistant", "tool_calls": []},
    ]
    tools = [
        {
            "type": "function",
            "function": {
                "parameters": {"type": "object"},
                "description": "desc",
                "name": "tool",
                "extra": [1, 2],
            },
        }
    ]
    standard_messages = ref.utils.preprocess_messages_for_standard(messages)
    dsv4_messages, dsv4_tools = ref.utils.preprocess_messages_for_dsv4(messages, tools)
    preprocess_input_messages, preprocess_input_tools = ref.utils.preprocess_input(messages, tools)

    kwargs_cases = []
    for req_data in (
        None,
        {},
        {
            "add_generation_prompt": False,
            "continue_final_message": True,
            "reasoning_effort": "high",
            "thinking": {"type": "disabled"},
            "documents": [{"id": 1}],
            "chat_template_kwargs": {"foo": 1, "tokenize": False, "tools": []},
        },
        {"reasoning_effort": "none", "chat_template_kwargs": {"foo": "bar"}},
    ):
        kwargs_cases.append(
            {
                "req_data": req_data,
                "standard_tokenize": ref.affinity.TokenizerManager._build_standard_chat_template_kwargs(
                    req_data, tokenize=True
                ),
                "standard_no_tokenize": ref.affinity.TokenizerManager._build_standard_chat_template_kwargs(
                    req_data, tokenize=False
                ),
                "dsv4": ref.affinity.TokenizerManager._build_dsv4_chat_template_kwargs(req_data),
            }
        )

    class _FakeTokenizer:
        def __init__(self) -> None:
            self.last_text = None

        def encode(self, text, add_special_tokens=False):
            self.last_text = text
            return [ord(character) for character in text]

        def apply_chat_template(self, conversation=None, tools=None, **kwargs):
            self.last_kwargs = kwargs
            return [1, 2, 3]

    marker_cases = []
    for engine_type in ("vllm", "sglang"):
        manager = ref.affinity.TokenizerManager.__new__(ref.affinity.TokenizerManager)
        manager.engine_type = engine_type
        manager.tokenizer = _FakeTokenizer()
        manager._warned_marker_fallback = False
        prepared_messages, _prepared_tools = ref.utils.preprocess_messages_for_dsv4(messages, tools)
        encoded = manager._encode_dsv4_messages(prepared_messages)
        marker_cases.append(
            {
                "engine_type": engine_type,
                "messages": messages,
                "tools": tools,
                "expected_text": manager.tokenizer.last_text,
                "expected_ids": encoded,
            }
        )

    return {
        "schema": 1,
        "python_commit": COMMIT,
        "preprocess": {
            "messages": messages,
            "tools": tools,
            "standard_messages": standard_messages,
            "dsv4_messages": dsv4_messages,
            "dsv4_tools": dsv4_tools,
            "preprocess_input_messages": preprocess_input_messages,
            "preprocess_input_tools": preprocess_input_tools,
        },
        "kwargs": kwargs_cases,
        "dsv4_markers": marker_cases,
        "special_tokens": {
            "user": ref.affinity._DSV4_USER_MARKER,
            "assistant": ref.affinity._DSV4_ASSISTANT_MARKER,
            "eos": ref.affinity._DSV4_EOS_MARKER,
        },
        "trust_remote_code": {
            "unsupported": True,
            "error": "trust_remote_code=true is not supported by the Rust tokenizer path; "
            "provide a model directory whose tokenizer loads without remote code (PLAN p13 / A-07)",
            "python_reference": "transformers.AutoTokenizer.from_pretrained(model_path, trust_remote_code=True)",
        },
    }


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out-dir", default="fixtures/p13")
    args = parser.parse_args(argv)
    out_dir = ROOT / args.out_dir
    out_dir.mkdir(parents=True, exist_ok=True)

    reference = load_reference()
    fixtures = {
        "policy_replay.json": build_policy_replay(reference),
        "arbitration_replay.json": build_arbitration_replay(reference),
        "affinity_scoring.json": build_affinity_scoring(reference),
        "dynamic_bucket.json": build_dynamic_bucket(reference),
        "tokenizer_equivalence.json": build_tokenizer_equivalence(reference),
    }
    for name, payload in fixtures.items():
        path = out_dir / name
        # The two replay corpora are large generated data; compact them so the
        # repository diff stays reviewable. The small goldens stay indented.
        indent = None if name in ("policy_replay.json", "arbitration_replay.json") else 2
        path.write_text(
            json.dumps(payload, indent=indent, ensure_ascii=False, sort_keys=False) + "\n",
            encoding="utf-8",
        )
        print(f"wrote {path}")

    replay = fixtures["policy_replay.json"]
    print(f"policy decisions={replay['decisions']} cases={len(replay['cases'])}")
    print(f"arbitration cases={len(fixtures['arbitration_replay.json']['cases'])}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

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
"""Generate the p15 dispatch replay fixture from the frozen Python reference.

Dev-only (A10/A12): imports the reference modules from the working tree
(byte-identical to tag `python-reference` `bed3374c`) and records their
decisions. Only scheduler / resource objects are duck-typed inputs; every
selection, coordination-mode and replay decision is executed by the reference
code itself.

    python -I scripts/gen_p15_fixtures.py --out-dir fixtures/p15
"""

from __future__ import annotations

import argparse
import asyncio
import json
import sys
import types
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
COMMIT = "bed3374ca0bd41b06dba99381a52d90cb5b7c62e"

sys.path.insert(0, str(ROOT))

from motor.common.resources.instance import PDRole  # noqa: E402
from motor.coordinator.router.adapters.pd_protocol import CoordinationMode  # noqa: E402
from motor.coordinator.router.dispatch import select_router_class  # noqa: E402
from motor.coordinator.router.dispatch_session import (  # noqa: E402
    AttemptContext,
    AttemptState,
    PDDispatchSession,
)
from motor.coordinator.router.rescheduler.rescheduler import Rescheduler  # noqa: E402
from motor.coordinator.router.strategies.unified_pd import UnifiedPDRouter  # noqa: E402


class _Logger:
    def debug(self, *args, **kwargs):
        pass

    info = warning = error = critical = debug
    exception = debug


class _Trace:
    def __init__(self) -> None:
        self.error_message = ""
        self.route_degradation = ""

    def set_trace_error_message(self, message, is_meta=False):
        del is_meta
        self.error_message = message


class _Request:
    def __init__(self) -> None:
        self.trace_obj = _Trace()
        self.req_id = "req-1"
        self.prompt_token_ids = []
        self.cached_token_ids = []
        self.api = "v1/completions"


def _instance(identifier, engine_type, capabilities):
    return types.SimpleNamespace(
        id=identifier,
        engine_type=engine_type,
        dispatch_capabilities=list(capabilities),
        job_name=f"job-{identifier}",
    )


def _local_table(spec):
    if spec is None:
        return None
    return {
        PDRole(role): {item["id"]: _instance(item["id"], item["engine_type"], item["dispatch_capabilities"]) for item in items}
        for role, items in spec.items()
    }


class _FullScheduler:
    def __init__(self, case):
        self.case = case
        self.local = _local_table(case.get("local"))
        self.unblocked = case.get("unblocked") or {}

    async def get_available_instance_roles(self):
        return {PDRole(role) for role in self.case["roles"]}

    async def get_unblocked_instances(self, role):
        return list(self.unblocked.get(role.value, []))

    async def get_local_instances(self, role):
        return dict((self.local or {}).get(role, {}))


class _NoUnblockedScheduler:
    """Scheduler without `get_unblocked_instances`."""

    def __init__(self, case):
        self.case = case
        self.local = _local_table(case.get("local"))

    async def get_available_instance_roles(self):
        return {PDRole(role) for role in self.case["roles"]}

    async def get_local_instances(self, role):
        return dict((self.local or {}).get(role, {}))


class _NoLocalScheduler:
    """Scheduler without `get_local_instances`."""

    def __init__(self, case):
        self.case = case
        self.unblocked = case.get("unblocked") or {}

    async def get_available_instance_roles(self):
        return {PDRole(role) for role in self.case["roles"]}

    async def get_unblocked_instances(self, role):
        return list(self.unblocked.get(role.value, []))


def _scheduler(case):
    if case.get("unblocked") is None:
        return _NoUnblockedScheduler(case)
    if case.get("local") is None:
        return _NoLocalScheduler(case)
    return _FullScheduler(case)


def _config(case):
    hybrid = case.get("hybrid_deploy", False)
    return types.SimpleNamespace(
        deploy_config=types.SimpleNamespace(hybrid_instances_num=True if hybrid else None),
        scheduler_config=types.SimpleNamespace(
            enable_pd_separation_fallback_to_hybrid=case.get("fallback_enabled", True)
        ),
    )


def _selection_case(case):
    request = _Request()
    try:
        router_class = asyncio.run(select_router_class(_scheduler(case), request, _config(case)))
    except Exception as error:  # noqa: BLE001 - HTTPException carries status/detail
        return {
            "name": case["name"],
            "input": case,
            "expected": {
                "status": int(getattr(error, "status_code", 500)),
                "detail": getattr(error, "detail", str(error)),
            },
        }
    return {
        "name": case["name"],
        "input": case,
        "expected": {
            "class": router_class.__name__,
            "trace_error_message": request.trace_obj.error_message or None,
            "route_degradation": request.trace_obj.route_degradation or None,
        },
    }


SELECTION_CASES = [
    {
        "name": "compatible-unblocked-pair",
        "roles": ["prefill", "decode"],
        "unblocked": {"prefill": [1], "decode": [2]},
        "local": {
            "prefill": [{"id": 1, "engine_type": "vllm", "dispatch_capabilities": ["prefill_handoff_decode"]}],
            "decode": [{"id": 2, "engine_type": "vllm", "dispatch_capabilities": ["prefill_handoff_decode"]}],
        },
    },
    {
        "name": "decode-colocation-degradation",
        "roles": ["prefill", "decode"],
        "unblocked": {"prefill": [], "decode": [2]},
        "local": {
            "prefill": [{"id": 1, "engine_type": "vllm", "dispatch_capabilities": ["prefill_handoff_decode"]}],
            "decode": [{"id": 2, "engine_type": "vllm", "dispatch_capabilities": ["decode_colocation"]}],
        },
    },
    {
        "name": "union-fallback",
        "roles": ["prefill", "decode", "union"],
        "unblocked": {"prefill": [], "decode": [], "union": [9]},
        "local": {
            "union": [{"id": 9, "engine_type": "vllm", "dispatch_capabilities": ["prefill_handoff_decode"]}],
        },
    },
    {
        "name": "all-circuit-broken",
        "roles": ["prefill", "decode"],
        "unblocked": {"prefill": [], "decode": []},
        "local": None,
    },
    {
        "name": "mixed-engine-types",
        "roles": ["prefill", "decode"],
        "unblocked": {"prefill": [1], "decode": [2]},
        "local": {
            "prefill": [{"id": 1, "engine_type": "vllm", "dispatch_capabilities": ["prefill_handoff_decode"]}],
            "decode": [{"id": 2, "engine_type": "sglang", "dispatch_capabilities": ["prefill_handoff_decode"]}],
        },
    },
    {
        "name": "prefill-only",
        "roles": ["prefill"],
        "unblocked": {"prefill": [1]},
        "local": {
            "prefill": [{"id": 1, "engine_type": "vllm", "dispatch_capabilities": ["prefill_handoff_decode"]}],
        },
    },
    {
        "name": "fallback-disabled-pair",
        "roles": ["prefill", "decode"],
        "unblocked": {"prefill": [1], "decode": [2]},
        "local": {
            "prefill": [{"id": 1, "engine_type": "vllm", "dispatch_capabilities": ["prefill_handoff_decode"]}],
            "decode": [{"id": 2, "engine_type": "sglang", "dispatch_capabilities": ["prefill_handoff_decode"]}],
        },
        "fallback_enabled": False,
    },
    {
        "name": "fallback-disabled-no-pd",
        "roles": ["union"],
        "unblocked": {"union": [1]},
        "local": None,
        "fallback_enabled": False,
    },
    {
        "name": "hybrid-deploy-union",
        "roles": ["union"],
        "unblocked": {"union": [1]},
        "local": None,
        "fallback_enabled": False,
        "hybrid_deploy": True,
    },
    {
        "name": "missing-local-view",
        "roles": ["prefill", "decode"],
        "unblocked": {"prefill": [1], "decode": [2]},
        "local": None,
    },
    {
        "name": "decode-colocation-is-not-a-pair",
        "roles": ["prefill", "decode"],
        "unblocked": {"prefill": [1], "decode": [2]},
        "local": {
            "prefill": [{"id": 1, "engine_type": "vllm", "dispatch_capabilities": ["decode_colocation"]}],
            "decode": [{"id": 2, "engine_type": "vllm", "dispatch_capabilities": ["decode_colocation"]}],
        },
    },
    {
        "name": "non-vllm-decode-only",
        "roles": ["prefill", "decode"],
        "unblocked": {"prefill": [], "decode": [2]},
        "local": {
            "decode": [{"id": 2, "engine_type": "sglang", "dispatch_capabilities": ["decode_colocation"]}],
        },
    },
]


def _coordination_router(pd_uses_trigger):
    router = object.__new__(UnifiedPDRouter)
    router._pd_uses_trigger = pd_uses_trigger
    router.req_info = _Request()
    router.logger = _Logger()
    return router


def _attempt(prefill, decode, capabilities=()):
    attempt = AttemptContext(root_request_id="req-1", attempt_seq=2, pair_id="pair-1")
    if prefill is not None:
        attempt.prefill_resource = types.SimpleNamespace(
            instance=_instance(1, prefill, capabilities),
            endpoint=types.SimpleNamespace(id=11, ip="10.0.0.1", business_port=8000),
        )
    if decode is not None:
        attempt.decode_resource = types.SimpleNamespace(
            instance=_instance(2, decode, capabilities),
            endpoint=types.SimpleNamespace(id=22, ip="10.0.0.2", business_port=8000),
        )
    return attempt


COORDINATION_CASES = [
    {"name": "vllm-handoff", "prefill": "vllm", "decode": "vllm", "pd_uses_trigger": None, "capabilities": []},
    {"name": "sglang-bootstrap", "prefill": "sglang", "decode": "sglang", "pd_uses_trigger": None, "capabilities": []},
    {"name": "bootstrap-without-decode", "prefill": "sglang", "decode": None, "pd_uses_trigger": None, "capabilities": []},
    {"name": "bootstrap-engine-mismatch", "prefill": "sglang", "decode": "vllm", "pd_uses_trigger": None, "capabilities": []},
    {
        "name": "trigger-by-cluster",
        "prefill": "vllm",
        "decode": "vllm",
        "pd_uses_trigger": True,
        "capabilities": [],
    },
    {
        "name": "trigger-by-capability",
        "prefill": "vllm",
        "decode": "vllm",
        "pd_uses_trigger": None,
        "capabilities": ["concurrent_engine_sync"],
    },
    {
        "name": "trigger-without-decode",
        "prefill": "vllm",
        "decode": None,
        "pd_uses_trigger": True,
        "capabilities": [],
    },
    {
        "name": "handoff-engine-mismatch",
        "prefill": "vllm",
        "decode": "sglang",
        "pd_uses_trigger": None,
        "capabilities": [],
    },
]


def _coordination_case(case):
    router = _coordination_router(case["pd_uses_trigger"])
    attempt = _attempt(case["prefill"], case["decode"], case["capabilities"])
    try:
        mode = router._select_coordination_mode(attempt)
    except Exception as error:  # noqa: BLE001
        return {
            "name": case["name"],
            "input": case,
            "expected": {
                "status": int(getattr(error, "status_code", 500)),
                "detail": getattr(error, "detail", str(error)),
            },
        }
    return {"name": case["name"], "input": case, "expected": {"mode": mode.value}}


class _TriggerScheduler:
    def __init__(self, plans):
        self.plans = plans

    async def get_local_instances(self, role):
        return {
            identifier: _instance(identifier, "vllm", [plan])
            for identifier, plan in self.plans.get(role.value, [])
        }

    async def get_unblocked_instances(self, role):
        return [identifier for identifier, _ in self.plans.get(role.value, [])]


def _cluster_case(name, plans):
    router = object.__new__(UnifiedPDRouter)
    router._pd_uses_trigger = None
    router._scheduler = _TriggerScheduler(plans)
    payload = {
        "name": name,
        "input": {"plans": {role: [list(item) for item in items] for role, items in plans.items()}},
    }
    try:
        value = asyncio.run(router._detect_vllm_trigger_cluster())
    except Exception as error:  # noqa: BLE001
        payload["expected"] = {
            "status": int(getattr(error, "status_code", 500)),
            "detail": getattr(error, "detail", str(error)),
        }
        return payload
    payload["expected"] = {"trigger": value}
    return payload


CLUSTER_CASES = [
    ("trigger-cluster", {"prefill": [(1, "concurrent_engine_sync")], "decode": [(2, "concurrent_engine_sync")]}),
    ("handoff-cluster", {"prefill": [(1, "prefill_handoff_decode")], "decode": [(2, "prefill_handoff_decode")]}),
    ("mixed-cluster", {"prefill": [(1, "concurrent_engine_sync")], "decode": [(2, "prefill_handoff_decode")]}),
]


def _session_cases():
    cases = []
    for initial in AttemptState:
        for target in AttemptState:
            attempt = AttemptContext(root_request_id="req-1", attempt_seq=1, pair_id="pair")
            attempt.state = initial
            accepted = attempt.transition(target)
            cases.append(
                {
                    "initial": initial.value,
                    "target": target.value,
                    "accepted": accepted,
                    "final": attempt.state.value,
                }
            )
        attempt = AttemptContext(root_request_id="req-1", attempt_seq=1, pair_id="pair")
        attempt.state = initial
        attempt.stop()
        cases.append({"initial": initial.value, "stop": True, "final": attempt.state.value})
    return cases


def _rescheduler_cases():
    logger = _Logger()
    cases = []

    def request(**overrides):
        value = _Request()
        for key, item in overrides.items():
            setattr(value, key, item)
        return value

    def record(name, req, body, api, prompt_ids, cached_ids):
        from copy import deepcopy

        body = deepcopy(body)
        req.api = api
        req.prompt_token_ids = list(prompt_ids)
        req.cached_token_ids = list(cached_ids)
        rescheduler = Rescheduler(True, req, logger)
        try:
            plan = rescheduler.build_retry_plan(body)
        except Exception as error:  # noqa: BLE001
            cases.append(
                {
                    "name": name,
                    "input": {
                        "body": body,
                        "api": api,
                        "prompt_token_ids": list(prompt_ids),
                        "cached_token_ids": list(cached_ids),
                    },
                    "expected": {
                        "status": int(getattr(error, "status_code", 500)),
                        "detail": getattr(error, "detail", str(error)),
                    },
                }
            )
            return
        if plan is None:
            cases.append(
                {
                    "name": name,
                    "input": {
                        "body": body,
                        "api": api,
                        "prompt_token_ids": list(prompt_ids),
                        "cached_token_ids": list(cached_ids),
                    },
                    "expected": {"plan": None},
                }
            )
            return
        body_out, api_out = Rescheduler.apply_retry_plan(deepcopy(body), plan, prefill=False)
        cases.append(
            {
                "name": name,
                "input": {
                    "body": body,
                    "api": api,
                    "prompt_token_ids": list(prompt_ids),
                    "cached_token_ids": list(cached_ids),
                },
                "expected": {
                    "plan": {
                        "prompt_token_ids": list(plan.prompt_token_ids),
                        "api": plan.api,
                        "remove_chat_fields": plan.remove_chat_fields,
                        "cached_output_tokens": plan.cached_output_tokens,
                    },
                    "body": body_out,
                    "api": api_out,
                },
            }
        )

    record(
        "completions-replay",
        request(api="v1/completions"),
        {"prompt": [1], "max_tokens": 8},
        "v1/completions",
        [1, 2],
        [3],
    )
    record(
        "chat-to-completions",
        request(api="v1/chat/completions"),
        {"messages": [{"role": "user", "content": "hi"}], "max_completion_tokens": 12},
        "v1/chat/completions",
        [1, 2],
        [3, 4],
    )
    record(
        "parallel-sampling-refused",
        request(),
        {"prompt": [1], "n": 2},
        "v1/completions",
        [1],
        [2],
    )
    record(
        "chat-tools-refused",
        request(),
        {"messages": [], "tools": [{"type": "function"}]},
        "v1/chat/completions",
        [1],
        [2],
    )
    record("no-token-ids", request(), {"prompt": [1]}, "v1/completions", [], [])
    return cases


def _trigger_body(case):
    router = _coordination_router(True)
    attempt = _attempt("vllm", None, [])
    try:
        router._select_coordination_mode(attempt)
    except Exception as error:  # noqa: BLE001
        detail = getattr(error, "detail", str(error))
        return {
            "status": int(getattr(error, "status_code", 500)),
            "detail": detail,
            "expected_body": json.dumps({"detail": detail}, separators=(",", ":")),
        }
    raise AssertionError(f"{case} unexpectedly selected a mode")


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument("--out-dir", default="fixtures/p15")
    args = parser.parse_args(argv)

    document = {
        "schema": 1,
        "generated_by": "scripts/gen_p15_fixtures.py",
        "reference_commit": COMMIT,
        "selection_cases": [_selection_case(case) for case in SELECTION_CASES],
        "coordination_cases": [_coordination_case(case) for case in COORDINATION_CASES],
        "cluster_cases": [_cluster_case(name, plans) for name, plans in CLUSTER_CASES],
        "session_transitions": _session_cases(),
        "rescheduler_cases": _rescheduler_cases(),
        "trigger_without_decode": _trigger_body("trigger-without-decode"),
    }

    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    target = out_dir / "dispatch_replay.json"
    with target.open("w", encoding="utf-8", newline="\n") as handle:
        json.dump(document, handle, indent=2, sort_keys=True, ensure_ascii=False)
        handle.write("\n")
    print(f"GEN_P15_COMMIT={COMMIT}")
    print(f"GEN_P15_SELECTION={len(document['selection_cases'])}")
    print(f"GEN_P15_COORDINATION={len(document['coordination_cases'])}")
    print(f"GEN_P15_SESSION={len(document['session_transitions'])}")
    print(f"GEN_P15_RESCHEDULER={len(document['rescheduler_cases'])}")
    print(f"GEN_P15_SHA256={__import__('hashlib').sha256(target.read_bytes()).hexdigest()}")
    print(f"GEN_P15_OUT={target}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

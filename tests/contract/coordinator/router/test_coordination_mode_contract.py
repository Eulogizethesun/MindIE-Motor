# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p15 contract: coordination-mode selection (Python reference surface)."""

from __future__ import annotations

import asyncio
import types

import pytest
from fastapi import HTTPException

from motor.coordinator.router.adapters.pd_protocol import CoordinationMode
from motor.coordinator.router.dispatch_session import AttemptContext
from motor.coordinator.router.strategies.unified_pd import UnifiedPDRouter


class _Logger:
    def debug(self, *args, **kwargs):
        pass

    info = warning = error = critical = debug


class _Request:
    req_id = "req-1"


def _resource(identifier, engine_type, capabilities=()):
    return types.SimpleNamespace(
        instance=types.SimpleNamespace(
            id=identifier,
            engine_type=engine_type,
            job_name=f"job-{identifier}",
            dispatch_capabilities=list(capabilities),
        ),
        endpoint=types.SimpleNamespace(id=identifier * 10, ip="127.0.0.1", business_port=8000),
    )


def _router(pd_uses_trigger=None):
    router = object.__new__(UnifiedPDRouter)
    router._pd_uses_trigger = pd_uses_trigger
    router.req_info = _Request()
    router.logger = _Logger()
    return router


def _attempt(prefill=None, decode=None, capabilities=()):
    attempt = AttemptContext(root_request_id="req-1", attempt_seq=1, pair_id="pair")
    if prefill is not None:
        attempt.prefill_resource = _resource(1, prefill, capabilities)
    if decode is not None:
        attempt.decode_resource = _resource(2, decode, capabilities)
    return attempt


def test_vllm_defaults_to_handoff():
    assert _router()._select_coordination_mode(_attempt("vllm", "vllm")) is CoordinationMode.HANDOFF


def test_sglang_defaults_to_bootstrap():
    assert _router()._select_coordination_mode(_attempt("sglang", "sglang")) is CoordinationMode.BOOTSTRAP


def test_trigger_cluster_selects_trigger():
    mode = _router(pd_uses_trigger=True)._select_coordination_mode(_attempt("vllm", "vllm"))
    assert mode is CoordinationMode.TRIGGER


def test_trigger_capability_selects_trigger():
    mode = _router()._select_coordination_mode(
        _attempt("vllm", "vllm", capabilities=("concurrent_engine_sync",))
    )
    assert mode is CoordinationMode.TRIGGER


def test_trigger_without_decode_is_503():
    with pytest.raises(HTTPException) as caught:
        _router(pd_uses_trigger=True)._select_coordination_mode(_attempt("vllm", None))
    assert caught.value.status_code == 503
    assert caught.value.detail == (
        "Trigger P/D requires a decode instance; cluster detection and allocated instance "
        "capabilities are inconsistent"
    )


def test_engine_type_mismatch_is_runtime_error():
    with pytest.raises(RuntimeError) as caught:
        _router()._select_coordination_mode(_attempt("vllm", "sglang"))
    assert str(caught.value) == "P/D engine types must match: prefill=vllm, decode='sglang'"


def test_mixed_cluster_is_503():
    class _Scheduler:
        async def get_local_instances(self, role):
            plan = (
                "concurrent_engine_sync"
                if role.value == "prefill"
                else "prefill_handoff_decode"
            )
            identifier = 1 if role.value == "prefill" else 2
            return {
                identifier: types.SimpleNamespace(
                    id=identifier,
                    engine_type="vllm",
                    dispatch_capabilities=[plan],
                )
            }

        async def get_unblocked_instances(self, role):
            return [1] if role.value == "prefill" else [2]

    router = _router()
    router._scheduler = _Scheduler()
    with pytest.raises(HTTPException) as caught:
        asyncio.run(router._detect_vllm_trigger_cluster())
    assert caught.value.status_code == 503
    assert "Mixed vLLM handoff and layerwise/trigger" in caught.value.detail

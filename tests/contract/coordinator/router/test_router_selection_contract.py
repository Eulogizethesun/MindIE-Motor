# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p15 contract: router-class selection (Python reference surface).

The p15 gate runs this subtree with the Rust switch requested; the phase does
not ship `bin/motor-coordinator`, so the contract is the Python router's
observable selection behavior that the Rust port must match.
"""

from __future__ import annotations

import asyncio
import types

import pytest
from fastapi import HTTPException

from motor.common.resources.instance import PDRole
from motor.coordinator.router.dispatch import select_router_class
from motor.coordinator.router.strategies.pd_hybrid import PDHybridRouter
from motor.coordinator.router.strategies.unified_pd import UnifiedPDRouter


class _Trace:
    def __init__(self):
        self.error_message = ""
        self.route_degradation = ""

    def set_trace_error_message(self, message, is_meta=False):
        del is_meta
        self.error_message = message


class _Request:
    def __init__(self):
        self.trace_obj = _Trace()


def _instance(identifier, engine_type, capabilities):
    return types.SimpleNamespace(
        id=identifier,
        engine_type=engine_type,
        dispatch_capabilities=list(capabilities),
    )


class _Scheduler:
    def __init__(self, roles, unblocked, local):
        self.roles = set(roles)
        self.unblocked = unblocked
        self.local = local

    async def get_available_instance_roles(self):
        return set(self.roles)

    async def get_unblocked_instances(self, role):
        return list(self.unblocked.get(role, []))

    async def get_local_instances(self, role):
        return dict(self.local.get(role, {}))


def _config(fallback=True, hybrid=False):
    return types.SimpleNamespace(
        deploy_config=types.SimpleNamespace(hybrid_instances_num=True if hybrid else None),
        scheduler_config=types.SimpleNamespace(
            enable_pd_separation_fallback_to_hybrid=fallback
        ),
    )


def _pair_scheduler(prefill_engine="vllm", decode_engine="vllm", capabilities=("prefill_handoff_decode",)):
    return _Scheduler(
        {PDRole.ROLE_P, PDRole.ROLE_D},
        {PDRole.ROLE_P: [1], PDRole.ROLE_D: [2]},
        {
            PDRole.ROLE_P: {1: _instance(1, prefill_engine, capabilities)},
            PDRole.ROLE_D: {2: _instance(2, decode_engine, capabilities)},
        },
    )


def test_compatible_pair_selects_unified_pd():
    router_class = asyncio.run(select_router_class(_pair_scheduler(), _Request(), _config()))
    assert router_class is UnifiedPDRouter


def test_decode_colocation_degrades_to_hybrid():
    scheduler = _Scheduler(
        {PDRole.ROLE_P, PDRole.ROLE_D},
        {PDRole.ROLE_P: [], PDRole.ROLE_D: [2]},
        {
            PDRole.ROLE_P: {1: _instance(1, "vllm", ["prefill_handoff_decode"])},
            PDRole.ROLE_D: {2: _instance(2, "vllm", ["decode_colocation"])},
        },
    )
    request = _Request()
    router_class = asyncio.run(select_router_class(scheduler, request, _config()))
    assert router_class is PDHybridRouter
    assert request.trace_obj.route_degradation == "decode_co_location"
    assert request.trace_obj.error_message == "PD separate service degraded to decode co-location"


def test_circuit_broken_topology_is_503():
    scheduler = _Scheduler(
        {PDRole.ROLE_P, PDRole.ROLE_D},
        {PDRole.ROLE_P: [], PDRole.ROLE_D: []},
        {},
    )
    with pytest.raises(HTTPException) as caught:
        asyncio.run(select_router_class(scheduler, _Request(), _config()))
    assert caught.value.status_code == 503
    assert "all instances are circuit-broken or absent" in caught.value.detail


def test_fallback_disabled_is_503():
    scheduler = _pair_scheduler(decode_engine="sglang")
    with pytest.raises(HTTPException) as caught:
        asyncio.run(select_router_class(scheduler, _Request(), _config(fallback=False)))
    assert caught.value.status_code == 503
    assert caught.value.detail == (
        "PD separate service has no circuit-breaker-available P/D pair and fallback is disabled"
    )


def test_union_fallback_records_a_message():
    scheduler = _Scheduler(
        {PDRole.ROLE_P, PDRole.ROLE_D, PDRole.ROLE_U},
        {PDRole.ROLE_P: [], PDRole.ROLE_D: [], PDRole.ROLE_U: [9]},
        {
            PDRole.ROLE_U: {9: _instance(9, "vllm", ["prefill_handoff_decode"])},
        },
    )
    request = _Request()
    router_class = asyncio.run(select_router_class(scheduler, request, _config()))
    assert router_class is PDHybridRouter
    assert "falling back to PDHybridRouter via union instances" in request.trace_obj.error_message

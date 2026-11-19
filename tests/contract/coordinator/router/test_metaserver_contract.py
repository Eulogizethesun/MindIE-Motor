# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p15 contract: Trigger metaserver callback validation (Python reference)."""

from __future__ import annotations

import asyncio
import types

import pytest
from fastapi import HTTPException

from motor.coordinator.router.dispatch_session import AttemptContext, AttemptState
from motor.coordinator.router.strategies.unified_pd import UnifiedPDRouter


class _Logger:
    def debug(self, *args, **kwargs):
        pass

    info = warning = error = critical = debug


class _Request:
    req_id = "req-1"

    def __init__(self):
        self.is_cancelled = False
        self._trigger_attempt = None


def _attempt(decode=True):
    attempt = AttemptContext(root_request_id="req-1", attempt_seq=2, pair_id="pair")
    attempt.state = AttemptState.ACTIVE
    if decode:
        attempt.decode_resource = types.SimpleNamespace(
            instance=types.SimpleNamespace(id=2, engine_type="vllm", job_name="job-2"),
            endpoint=types.SimpleNamespace(id=22, ip="127.0.0.1", business_port=8000),
        )
    return attempt


def _router(attempt, cancelled=False):
    router = object.__new__(UnifiedPDRouter)
    router.req_info = _Request()
    router.req_info._trigger_attempt = attempt
    router.req_info.is_cancelled = cancelled
    router.logger = _Logger()
    return router


def test_missing_attempt_is_404():
    router = _router(None)
    with pytest.raises(HTTPException) as caught:
        asyncio.run(router.handle_metaserver_request({}))
    assert caught.value.status_code == 404
    assert caught.value.detail == "Trigger attempt not found"


def test_prompt_index_without_plan_is_409():
    attempt = _attempt()
    attempt.render_plan = None
    attempt.render_plan_resolved = True
    router = _router(attempt)
    with pytest.raises(HTTPException) as caught:
        asyncio.run(router.handle_metaserver_request({}, prompt_index=0))
    assert caught.value.status_code == 409
    assert caught.value.detail == "Invalid trigger prompt callback"


def test_cancelled_request_is_409():
    attempt = _attempt()
    attempt.render_plan = None
    attempt.render_plan_resolved = True
    router = _router(attempt, cancelled=True)
    with pytest.raises(HTTPException) as caught:
        asyncio.run(router.handle_metaserver_request({}))
    assert caught.value.status_code == 409
    assert caught.value.detail == "Request already cancelled"


def test_inactive_attempt_is_409():
    attempt = _attempt()
    attempt.render_plan = None
    attempt.render_plan_resolved = True
    attempt.state = AttemptState.STOPPING
    router = _router(attempt)
    with pytest.raises(HTTPException) as caught:
        asyncio.run(router.handle_metaserver_request({}))
    assert caught.value.status_code == 409
    assert caught.value.detail == "Trigger attempt is no longer active"


def test_duplicate_callback_returns_empty_object():
    attempt = _attempt()
    attempt.render_plan = None
    attempt.render_plan_resolved = True
    attempt.trigger_prompt(None).mark_completed()
    router = _router(attempt)
    assert asyncio.run(router.handle_metaserver_request({})) == {}

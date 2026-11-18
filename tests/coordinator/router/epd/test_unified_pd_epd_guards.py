# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.


from types import SimpleNamespace
from unittest.mock import AsyncMock

import pytest
from fastapi import HTTPException

from motor.common.resources.instance import PDRole
from motor.coordinator.domain import InstanceReadiness
from motor.coordinator.router.strategies.base import BaseRouter
from motor.coordinator.router.strategies.unified_pd import EngineRequest, UnifiedPDRouter


@pytest.mark.parametrize(
    ("role", "replay", "expected"),
    [
        (PDRole.ROLE_P, False, "image_embeds"),
        (PDRole.ROLE_P, True, "image_url"),
        (PDRole.ROLE_D, False, "image_url"),
    ],
)
def test_ec_handles_only_reach_native_prefill(role: PDRole, replay: bool, expected: str) -> None:
    original = {"messages": [{"type": "image_url"}], "ec_transfer_params": {}}
    metadata = {"messages": [{"type": "image_embeds"}], "ec_transfer_params": {}}
    selected = UnifiedPDRouter._select_attempt_body(original, metadata, role, replay)
    assert selected["messages"][0]["type"] == expected
    assert ("ec_transfer_params" in selected) == (expected == "image_embeds")
    selected["messages"][0]["type"] = "changed"
    assert metadata["messages"][0]["type"] == "image_embeds"
    assert original["messages"][0]["type"] == "image_url"


@pytest.mark.parametrize("replay", [False, True])
async def test_native_prefill_pins_ec_rank_except_on_raw_replay(replay: bool) -> None:
    router = object.__new__(UnifiedPDRouter)
    router._epd_dp_rank = 2
    router._epd_prefill_body = {}
    router._active_retry_plan = object() if replay else None
    router.config = SimpleNamespace(exception_config=SimpleNamespace(first_token_timeout=5))
    router.forward_request = AsyncMock()
    client = object()
    request = EngineRequest(api="/v1/chat/completions", body={})
    assert router._tokenized_handoff_prefill_request(SimpleNamespace()) is None
    await router._forward_prefill(request, client)
    headers = {} if replay else {"extra_headers": {"X-data-parallel-rank": "2"}}
    router.forward_request.assert_awaited_once_with(request.api, request.body, client, 5, **headers)


@pytest.mark.parametrize(
    ("media_type", "strict", "reject"),
    [
        ("image_url", True, True),
        ("image_url", False, False),
        ("text", True, False),
    ],
)
async def test_encoder_absence_respects_explicit_epd_policy(media_type: str, strict: bool, reject: bool) -> None:
    router = object.__new__(UnifiedPDRouter)
    router.config = SimpleNamespace(epd_config=SimpleNamespace(enabled=True, strict=strict))
    router.req_info = SimpleNamespace(req_data={"messages": [{"content": [{"type": media_type}]}]})
    router._scheduler = SimpleNamespace(has_required_instances=AsyncMock(return_value=InstanceReadiness.REQUIRED_MET))
    if reject:
        with pytest.raises(HTTPException) as error:
            await router._check_can_encode()
        assert error.value.status_code == 503
    else:
        assert await router._check_can_encode() is False
    assert router._scheduler.has_required_instances.await_count == (media_type == "image_url")


async def test_epd_rejects_trigger_before_sending_to_encoder(monkeypatch: pytest.MonkeyPatch) -> None:
    router = object.__new__(UnifiedPDRouter)
    router._pd_cluster_uses_trigger = AsyncMock(return_value=True)
    encode = AsyncMock()
    monkeypatch.setattr(BaseRouter, "_do_encode_epd", encode)
    with pytest.raises(HTTPException) as error:
        await router._do_encode_epd(SimpleNamespace())
    assert error.value.status_code == 503
    encode.assert_not_awaited()

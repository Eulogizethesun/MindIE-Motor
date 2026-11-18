# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Guards that keep EPD correct on the token-only and replay paths."""

import logging
from types import SimpleNamespace
from unittest.mock import AsyncMock

import pytest
from fastapi import HTTPException

from motor.common.resources.instance import PDRole
from motor.coordinator.router.strategies.base import BaseRouter
from motor.coordinator.domain import InstanceReadiness
from motor.coordinator.router.strategies.unified_pd import UnifiedPDRouter


def _original() -> dict:
    return {
        "model": "dsv41",
        "messages": [
            {
                "role": "user",
                "content": [
                    {"type": "image_url", "image_url": {"url": "https://example.test/a.png"}},
                    {"type": "text", "text": "hi"},
                ],
            }
        ],
        "ec_transfer_params": {"ec_items": [{"mm_hash": "h", "transfer_id": "t"}]},
    }


def _epd_body() -> dict:
    return {
        "model": "dsv41",
        "messages": [
            {
                "role": "user",
                "content": [
                    {"type": "image_embeds", "image_embeds": {"llm_grid": [2, 2]}, "uuid": "u"},
                    {"type": "text", "text": "hi"},
                ],
            }
        ],
        "ec_transfer_params": {"ec_items": [{"mm_hash": "h", "transfer_id": "t"}]},
    }


def test_prefill_uses_metadata_only_body() -> None:
    epd_body = _epd_body()
    selected = UnifiedPDRouter._select_attempt_body(_original(), epd_body, PDRole.ROLE_P, replay=False)
    assert selected["messages"][0]["content"][0]["type"] == "image_embeds"
    selected["messages"][0]["content"][0]["uuid"] = "changed"
    assert epd_body["messages"][0]["content"][0]["uuid"] == "u"


def test_decode_drops_ec_handles() -> None:
    selected = UnifiedPDRouter._select_attempt_body(_original(), _epd_body(), PDRole.ROLE_D, replay=False)
    assert "ec_transfer_params" not in selected
    assert selected["messages"][0]["content"][0]["type"] == "image_url"


def test_replay_falls_back_to_raw_media() -> None:
    selected = UnifiedPDRouter._select_attempt_body(_original(), _epd_body(), PDRole.ROLE_P, replay=True)
    assert selected["messages"][0]["content"][0]["type"] == "image_url"
    assert "ec_transfer_params" not in selected


def test_without_epd_body_the_attempt_cannot_mutate_the_original_top_level() -> None:
    original = _original()
    selected = UnifiedPDRouter._select_attempt_body(original, None, PDRole.ROLE_P, replay=False)
    selected["max_tokens"] = 1
    assert "max_tokens" not in original


def test_token_only_prefill_is_skipped_when_epd_is_active() -> None:
    router = object.__new__(UnifiedPDRouter)
    router._epd_prefill_body = _epd_body()
    router.logger = logging.getLogger("test-epd")
    router.req_info = SimpleNamespace(req_id="req-1")
    assert router._tokenized_handoff_prefill_request(SimpleNamespace()) is None


@pytest.mark.parametrize("strict", [True, False])
async def test_encoder_absence_respects_explicit_epd_policy(strict) -> None:
    router = object.__new__(UnifiedPDRouter)
    router.config = SimpleNamespace(epd_config=SimpleNamespace(enabled=True, strict=strict))
    router.req_info = SimpleNamespace(req_data=_original())
    router._scheduler = SimpleNamespace(has_required_instances=AsyncMock(return_value=InstanceReadiness.REQUIRED_MET))
    if strict:
        with pytest.raises(HTTPException) as error:
            await BaseRouter._check_can_encode(router)
        assert error.value.status_code == 503
    else:
        assert await BaseRouter._check_can_encode(router) is False


async def test_text_bypasses_encoder_even_in_strict_mode() -> None:
    router = object.__new__(UnifiedPDRouter)
    router.config = SimpleNamespace(epd_config=SimpleNamespace(enabled=True, strict=True))
    router.req_info = SimpleNamespace(req_data={"messages": [{"role": "user", "content": "hi"}]})
    router._scheduler = SimpleNamespace(has_required_instances=AsyncMock())
    assert await BaseRouter._check_can_encode(router) is False
    router._scheduler.has_required_instances.assert_not_awaited()


@pytest.mark.parametrize("trigger", [True, False])
async def test_metadata_encode_rejects_trigger_before_sending_to_encoder(monkeypatch, trigger) -> None:
    router = object.__new__(UnifiedPDRouter)
    router._pd_cluster_uses_trigger = AsyncMock(return_value=trigger)
    encode = AsyncMock()
    monkeypatch.setattr(BaseRouter, "_do_encode_epd", encode)
    config = SimpleNamespace(enabled=True, strict=True)
    if trigger:
        with pytest.raises(HTTPException) as error:
            await router._do_encode_epd(config)
        assert error.value.status_code == 503
        encode.assert_not_awaited()
    else:
        await router._do_encode_epd(config)
        encode.assert_awaited_once_with(config)

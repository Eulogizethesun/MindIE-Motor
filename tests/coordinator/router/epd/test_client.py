# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Unit tests for the EPD encoder client and degrade policy."""

import json

import httpx
import pytest

from motor.coordinator.router.epd import EpdEncodeClient, EpdEncodeError, EpdOrchestrator


def _body(image_count: int = 1) -> dict:
    content = [{"type": "text", "text": "describe"}]
    for index in range(image_count):
        content.append({"type": "image_url", "image_url": {"url": f"https://example.test/{index}.png"}})
    return {
        "model": "dsv41",
        "messages": [{"role": "user", "content": content}],
        "max_tokens": 64,
        "stream": True,
    }


def _client(handler) -> httpx.AsyncClient:
    return httpx.AsyncClient(transport=httpx.MockTransport(handler), base_url="http://encode.test")


def _encoder_response(transfer_ids: list[str]) -> dict:
    return {
        "ec_transfer_params": {
            f"hash-{index}": {
                "transfer_id": transfer_id,
                "metadata": {"llm_grid": [[2, 2]]},
            }
            for index, transfer_id in enumerate(transfer_ids)
        }
    }


def _make_client() -> EpdEncodeClient:
    return EpdEncodeClient(
        api="v1/chat/completions",
        consumer_zmq="tcp://10.0.0.5:19019",
        timeout=5,
        max_images=4,
    )


async def test_encode_publishes_every_item() -> None:
    seen: dict = {}

    def handler(request: httpx.Request) -> httpx.Response:
        body = json.loads(request.content)
        seen.update(body)
        assert "max_tokens" not in body
        assert body["ec_transfer_params"]["consumer_zmq"] == "tcp://10.0.0.5:19019"
        transfer_ids = [entry["transfer_id"] for entry in body["ec_transfer_params"]["ec_items"]]
        return httpx.Response(200, json=_encoder_response(transfer_ids))

    async with _client(handler) as http_client:
        outcome = await _make_client().encode(http_client, _body(2))

    assert outcome.complete
    assert seen["messages"][0]["content"][1]["type"] == "image_url"
    assert seen["messages"][0]["content"][1]["uuid"]


async def test_encode_text_only_request_is_a_noop() -> None:
    def handler(request: httpx.Request) -> httpx.Response:  # pragma: no cover - must not be called
        raise AssertionError("encoder must not be called for text-only requests")

    async with _client(handler) as http_client:
        outcome = await _make_client().encode(
            http_client, {"model": "dsv41", "messages": [{"role": "user", "content": "hi"}]}
        )
    assert outcome.complete
    assert not outcome.items


async def test_encode_maps_http_error() -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        return httpx.Response(500, text="boom")

    async with _client(handler) as http_client:
        with pytest.raises(EpdEncodeError):
            await _make_client().encode(http_client, _body(1))


async def test_encode_rejects_too_many_images() -> None:
    async with _client(lambda request: httpx.Response(200, json={})) as http_client:
        with pytest.raises(EpdEncodeError):
            await _make_client().encode(http_client, _body(5))


async def test_orchestrator_returns_metadata_only_body() -> None:
    client = _make_client()
    orchestrator = EpdOrchestrator(client)

    async def forward(body: dict) -> dict:
        transfer_ids = [entry["transfer_id"] for entry in body["ec_transfer_params"]["ec_items"]]
        return _encoder_response(transfer_ids)

    rewritten = await orchestrator.run(_body(1), forward)
    assert rewritten is not None
    content = rewritten["messages"][0]["content"]
    assert content[1]["type"] == "image_embeds"
    assert content[1]["image_embeds"] == {"llm_grid": [2, 2]}
    assert rewritten["ec_transfer_params"]["ec_items"][0]["mm_hash"] == "hash-0"


async def test_orchestrator_degrades_on_encoder_failure() -> None:
    orchestrator = EpdOrchestrator(_make_client(), strict=False)

    async def forward(body: dict) -> dict:
        raise RuntimeError("encoder down")

    assert await orchestrator.run(_body(1), forward) is None


async def test_orchestrator_strict_raises() -> None:
    orchestrator = EpdOrchestrator(_make_client(), strict=True)

    async def forward(body: dict) -> dict:
        raise RuntimeError("encoder down")

    with pytest.raises(EpdEncodeError):
        await orchestrator.run(_body(1), forward)


async def test_orchestrator_degrades_on_incomplete_output() -> None:
    orchestrator = EpdOrchestrator(_make_client(), strict=False)

    async def forward(body: dict) -> dict:
        # Publish only the first of two items.
        transfer_id = body["ec_transfer_params"]["ec_items"][0]["transfer_id"]
        return {"ec_transfer_params": {"hash-0": {"transfer_id": transfer_id}}}

    assert await orchestrator.run(_body(2), forward) is None


async def test_orchestrator_skips_text_only_requests() -> None:
    orchestrator = EpdOrchestrator(_make_client())

    async def forward(body: dict) -> dict:  # pragma: no cover - must not be called
        raise AssertionError("encoder must not be called")

    assert await orchestrator.run({"messages": [{"role": "user", "content": "hi"}]}, forward) is None


async def test_roundtrip_timing_is_not_reported_as_pure_ec_transfer(monkeypatch) -> None:
    clock = [1.0]
    monkeypatch.setattr("motor.coordinator.router.epd.orchestrator.time.perf_counter", lambda: clock[0])
    orchestrator = EpdOrchestrator(_make_client(), strict=True)

    async def forward(body: dict) -> dict:
        clock[0] += 0.025
        transfer_ids = [entry["transfer_id"] for entry in body["ec_transfer_params"]["ec_items"]]
        return _encoder_response(transfer_ids)

    assert await orchestrator.run(_body(1), forward) is not None
    assert orchestrator.timings_ms["encoder_roundtrip"] == pytest.approx(25)
    assert orchestrator.timings_ms["total"] == pytest.approx(25)
    assert "ec_transfer" not in orchestrator.timings_ms

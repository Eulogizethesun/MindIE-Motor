# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Encoder client for EPD disaggregation.

A thin layer over the encoder instance: it turns the client request into an
images-only encode request, reads back ``ec_transfer_params``, and exposes the
metadata-only rewrite used for the prefill leg. It deliberately holds no
scheduling state so it can be unit-tested without an NPU or an engine.

``prepare`` / ``consume`` split the round trip so the router can send the
request through its own forwarding path (trace headers, retries, error
mapping); ``encode`` is the convenience wrapper for tests and tooling.
"""

import logging
import uuid
from dataclasses import dataclass, field
from typing import Any

import httpx

from motor.coordinator.router.epd.rewrite import (
    META_CODEC_JSON,
    build_encoder_request,
    content_uuid,
    extract_mm_items,
    parse_encoder_response,
    rewrite_for_decode,
)
from motor.coordinator.router.epd.types import EncodeOutcome

logger = logging.getLogger(__name__)


class EpdEncodeError(RuntimeError):
    """Raised when the encoder instance cannot publish the request's embeddings."""


@dataclass
class PreparedEncode:
    """An encode request plus the identifiers needed to read its response."""

    body: dict[str, Any]
    item_uuids: list[str] = field(default_factory=list)
    transfer_ids: list[str] = field(default_factory=list)


class EpdEncodeClient:
    """Encode a multimodal request on a dedicated encoder instance."""

    def __init__(
        self,
        *,
        api: str,
        consumer_zmq: str,
        timeout: int,
        max_images: int = 8,
        codec: str = META_CODEC_JSON,
    ) -> None:
        if not consumer_zmq:
            raise ValueError("consumer_zmq is required for EPD encoding")
        if max_images < 1:
            raise ValueError("max_images must be positive")
        self._api = "/" + api.lstrip("/")
        self._consumer_zmq = consumer_zmq
        self._timeout = timeout
        self._max_images = max_images
        self._codec = codec

    @property
    def api(self) -> str:
        return self._api

    @property
    def timeout(self) -> int:
        return self._timeout

    def prepare(self, original_body: dict[str, Any]) -> PreparedEncode:
        """Build the images-only encode request for ``original_body``."""
        items = extract_mm_items(original_body)
        if not items:
            return PreparedEncode(body={})
        if len(items) > self._max_images:
            raise EpdEncodeError(f"request carries {len(items)} media items, limit is {self._max_images}")

        item_uuids = [content_uuid(item.item) for item in items]
        transfer_ids = [uuid.uuid4().hex for _ in items]
        body = build_encoder_request(
            original_body,
            items,
            consumer_zmq=self._consumer_zmq,
            item_uuids=item_uuids,
            transfer_ids=transfer_ids,
        )
        return PreparedEncode(body=body, item_uuids=item_uuids, transfer_ids=transfer_ids)

    def consume(self, payload: Any, prepared: PreparedEncode) -> EncodeOutcome:
        """Parse the encoder response into per-item metadata."""
        if not prepared.body:
            return EncodeOutcome()
        if not isinstance(payload, dict):
            raise EpdEncodeError("encoder response is not a JSON object")
        outcome = parse_encoder_response(
            payload,
            item_uuids=prepared.item_uuids,
            transfer_ids=prepared.transfer_ids,
        )
        if not outcome.complete:
            logger.warning(
                "encoder published %d/%d media items; falling back to raw media",
                len(outcome.items),
                len(prepared.item_uuids),
            )
        return outcome

    def rewrite(self, original_body: dict[str, Any], outcome: EncodeOutcome) -> dict[str, Any]:
        """Return the metadata-only body for the prefill leg."""
        return rewrite_for_decode(original_body, outcome, codec=self._codec)

    async def encode(self, client: httpx.AsyncClient, original_body: dict[str, Any]) -> EncodeOutcome:
        """Convenience round trip used by tooling and tests."""
        prepared = self.prepare(original_body)
        if not prepared.body:
            return EncodeOutcome()
        try:
            response = await client.post(self._api, json=prepared.body, timeout=self._timeout)
            response.raise_for_status()
            payload = response.json()
        except httpx.HTTPError as exc:
            raise EpdEncodeError(f"encoder request failed: {exc}") from exc
        except ValueError as exc:
            raise EpdEncodeError(f"encoder response is not JSON: {exc}") from exc
        return self.consume(payload, prepared)

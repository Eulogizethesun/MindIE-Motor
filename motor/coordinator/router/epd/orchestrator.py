# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""EPD encode orchestration with an explicit degrade policy.

Kept independent of the router so the fallback rules can be exercised without
a scheduler, an engine, or an NPU: the caller supplies the ``forward``
coroutine and receives either a metadata-only body or ``None`` (fall back to
raw media).
"""

import logging
import time
from collections.abc import Awaitable, Callable
from typing import Any

from motor.coordinator.router.epd.client import EpdEncodeClient, EpdEncodeError
from motor.coordinator.router.epd.types import EncodeOutcome

logger = logging.getLogger(__name__)

# Sends one encode request through the router's forwarding path and returns the
# decoded JSON body.
ForwardFn = Callable[[dict[str, Any]], Awaitable[Any]]


class EpdOrchestrator:
    """Run one encoder round trip and produce the prefill body."""

    def __init__(self, client: EpdEncodeClient, *, strict: bool = False) -> None:
        self._client = client
        self._strict = strict
        self.timings_ms: dict[str, float] = {}

    async def run(self, original_body: dict[str, Any], forward: ForwardFn) -> dict[str, Any] | None:
        """Return the metadata-only body, or ``None`` to use the original media."""
        started = time.perf_counter()
        prepared = self._client.prepare(original_body)
        self.timings_ms = {"prepare": (time.perf_counter() - started) * 1000}
        if not prepared.body:
            return None
        try:
            roundtrip_started = time.perf_counter()
            payload = await forward(prepared.body)
            self.timings_ms["encoder_roundtrip"] = (time.perf_counter() - roundtrip_started) * 1000
            outcome = self._client.consume(payload, prepared)
        except Exception as exc:  # noqa: BLE001 - degrade on any encoder failure
            return self._degrade("encoder round trip failed", exc)
        if not outcome.complete:
            return self._degrade("encoder output incomplete", EpdEncodeError("incomplete encoder output"))
        try:
            rewrite_started = time.perf_counter()
            rewritten = self._client.rewrite(original_body, outcome)
            self.timings_ms["metadata_rewrite"] = (time.perf_counter() - rewrite_started) * 1000
            self.timings_ms["total"] = (time.perf_counter() - started) * 1000
            return rewritten
        except (ValueError, KeyError) as exc:
            return self._degrade("encoder metadata rewrite failed", exc)

    def _degrade(self, reason: str, exc: BaseException) -> None:
        if self._strict:
            raise EpdEncodeError(f"{reason}: {exc}") from exc
        logger.warning("%s (%r); falling back to raw media", reason, exc)


def encode_is_complete(outcome: EncodeOutcome) -> bool:
    """Small helper for callers that inspect an outcome directly."""
    return outcome.complete

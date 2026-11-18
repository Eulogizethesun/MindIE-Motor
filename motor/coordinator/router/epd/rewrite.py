# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Request rewriting for metadata-only EPD requests.

The encoder instance publishes multimodal embeddings through the engine-side
EC connector and returns ``ec_transfer_params`` on the response. The prefill
instance consumes a metadata-only request: each media item is replaced by an
``*_embeds`` item carrying the structural metadata the encoder reported, so
prefill does not download or preprocess the media again.

The contract mirrors vLLM's ``disagg_epd_proxy.py``:

* encoder request: media items only, no text, no ``max_tokens``;
* encoder response: ``ec_transfer_params`` keyed by ``mm_hash``;
* prefill request: ``*_embeds`` items plus ``ec_transfer_params.ec_items``.
"""

import hashlib
import json
import logging
from collections.abc import Iterable, Mapping
from typing import Any

from motor.coordinator.router.epd.types import (
    EMBEDS_TYPES,
    MM_TYPES,
    EcItemMeta,
    EncodeOutcome,
    MmItem,
)

logger = logging.getLogger(__name__)

ENCODER_PASSTHROUGH_FIELDS = (
    "mm_processor_kwargs",
    "media_io_kwargs",
    "priority",
    "session_id",
)

# Codec names accepted by ``encode_metadata``.
META_CODEC_JSON = "json"
META_CODEC_BASE64_TENSOR = "base64-tensor"
META_CODECS = (META_CODEC_JSON, META_CODEC_BASE64_TENSOR)


def is_multimodal(body: Mapping[str, Any]) -> bool:
    """True when the request carries at least one supported media item."""
    return bool(extract_mm_items(body))


def extract_mm_items(body: Mapping[str, Any]) -> list[MmItem]:
    """Return every media item that appears anywhere in ``messages``."""
    items: list[MmItem] = []
    messages = body.get("messages")
    if not isinstance(messages, list):
        return items
    for message in messages:
        if not isinstance(message, Mapping):
            continue
        content = message.get("content")
        if not isinstance(content, list):
            continue
        for item in content:
            if not isinstance(item, Mapping):
                continue
            item_type = item.get("type")
            if item_type in MM_TYPES:
                items.append(MmItem(index=len(items), item_type=item_type, item=dict(item)))
    return items


def content_uuid(item: Mapping[str, Any]) -> str:
    """Derive the EC cache key from the media content, not from the request.

    The key has to be stable across requests and across encoder instances;
    a request-scoped key would make every request a cache miss.
    """
    media = item.get("image_url")
    url = ""
    if isinstance(media, Mapping):
        url = str(media.get("url") or "")
    payload = url or json.dumps(dict(item), sort_keys=True, ensure_ascii=False)
    return hashlib.sha256(payload.encode("utf-8")).hexdigest()


def build_encoder_request(
    original: Mapping[str, Any],
    items: Iterable[MmItem],
    *,
    consumer_zmq: str,
    item_uuids: list[str],
    transfer_ids: list[str],
) -> dict[str, Any]:
    """Build the images-only request sent to the encoder instance.

    Mirrors the upstream proxy: text is stripped, ``max_tokens`` is not set
    (an encoder-only instance never samples), and every item carries the
    content-derived ``uuid`` used as the EC cache key.
    """
    items = list(items)
    if len(item_uuids) != len(items) or len(transfer_ids) != len(items):
        raise ValueError("item_uuids and transfer_ids must match the item count")

    content: list[dict[str, Any]] = []
    for item, item_uuid in zip(items, item_uuids, strict=True):
        content.append({**item.item, "uuid": item_uuid})

    encoder_body: dict[str, Any] = {
        "model": original.get("model"),
        "messages": [{"role": "user", "content": content}],
        "stream": False,
        "ec_transfer_params": {
            "consumer_zmq": consumer_zmq,
            "ec_items": [{"transfer_id": transfer_id} for transfer_id in transfer_ids],
        },
    }
    for key in ENCODER_PASSTHROUGH_FIELDS:
        if key in original:
            encoder_body[key] = original[key]
    return encoder_body


def parse_encoder_response(
    payload: Mapping[str, Any],
    *,
    item_uuids: list[str],
    transfer_ids: list[str],
) -> EncodeOutcome:
    """Map the encoder's ``ec_transfer_params`` back to media item indices.

    Entries are matched by ``transfer_id``; when the encoder does not echo it
    (single-item requests), positional order is used. Anything that cannot be
    matched is reported as missing so the caller can fall back to raw media.
    """
    outcome = EncodeOutcome()
    params = payload.get("ec_transfer_params")
    if not isinstance(params, Mapping) or not params:
        outcome.missing = list(range(len(item_uuids)))
        return outcome

    transfer_to_index = {transfer_id: index for index, transfer_id in enumerate(transfer_ids)}
    positional = list(params.items())
    for position, (mm_hash, reported) in enumerate(positional):
        if not isinstance(reported, Mapping):
            continue
        reported_transfer_id = reported.get("transfer_id")
        index: int | None = None
        if reported_transfer_id is not None:
            index = transfer_to_index.get(str(reported_transfer_id))
        elif len(positional) == 1 and len(item_uuids) == 1:
            index = 0
        elif position < len(item_uuids):
            index = position
        if index is None or index in outcome.items:
            continue
        metadata = reported.get("metadata")
        outcome.items[index] = EcItemMeta(
            mm_hash=str(mm_hash),
            transfer_id=str(reported_transfer_id) if reported_transfer_id is not None else None,
            metadata=dict(metadata) if isinstance(metadata, Mapping) else {},
            uuid=item_uuids[index],
        )

    outcome.missing = [index for index in range(len(item_uuids)) if index not in outcome.items]
    outcome.raw_params = dict(params)
    return outcome


def _flatten(value: Any) -> list[Any]:
    """Flatten nested sequences into the flat list the wire contract expects."""
    if isinstance(value, (list, tuple)):
        flattened: list[Any] = []
        for entry in value:
            flattened.extend(_flatten(entry))
        return flattened
    if hasattr(value, "tolist"):
        return _flatten(value.tolist())
    return [value]


def encode_metadata(metadata: Mapping[str, Any], codec: str = META_CODEC_JSON) -> dict[str, Any]:
    """Serialize encoder metadata for the metadata-only request.

    ``json`` sends numeric arrays; ``base64-tensor`` sends ``torch.save`` bytes
    (the wire format used by the current engine end-to-end cases). The latter
    needs torch, which the coordinator does not otherwise depend on, so it is
    imported lazily.
    """
    if codec == META_CODEC_JSON:
        return {key: _flatten(value) for key, value in metadata.items()}
    if codec == META_CODEC_BASE64_TENSOR:
        import base64  # noqa: PLC0415
        import io  # noqa: PLC0415

        import torch  # noqa: PLC0415

        encoded: dict[str, Any] = {}
        for key, value in metadata.items():
            buffer = io.BytesIO()
            torch.save(torch.tensor(_flatten(value), dtype=torch.long), buffer)
            encoded[key] = base64.b64encode(buffer.getvalue()).decode("ascii")
        return encoded
    raise ValueError(f"unsupported metadata codec: {codec!r}")


def rewrite_for_decode(
    original: Mapping[str, Any],
    outcome: EncodeOutcome,
    *,
    codec: str = META_CODEC_JSON,
) -> dict[str, Any]:
    """Replace media items with metadata-only references for prefill.

    Client-supplied ``uuid`` values and ``ec_transfer_params`` are discarded:
    a forged cache key could alias another request's embedding, and a forged
    consumer address would push embeddings to an unintended instance.
    """
    if not outcome.complete:
        raise ValueError("cannot rewrite an incomplete encode outcome")

    items = extract_mm_items(original)
    item_cursor = 0
    rewritten_messages: list[dict[str, Any]] = []
    for message in original.get("messages") or []:
        if not isinstance(message, Mapping):
            rewritten_messages.append(message)
            continue
        content = message.get("content")
        if not isinstance(content, list):
            rewritten_messages.append(dict(message))
            continue
        new_content: list[Any] = []
        for entry in content:
            if not isinstance(entry, Mapping) or entry.get("type") not in MM_TYPES:
                new_content.append(entry)
                continue
            item = items[item_cursor]
            item_cursor += 1
            meta = outcome.items[item.index]
            new_content.append(
                {
                    "type": EMBEDS_TYPES[item.item_type],
                    EMBEDS_TYPES[item.item_type]: encode_metadata(meta.metadata, codec),
                    "uuid": meta.uuid,
                }
            )
        rewritten_messages.append({**dict(message), "content": new_content})

    ec_items = [
        {"mm_hash": outcome.items[index].mm_hash, "transfer_id": outcome.items[index].transfer_id}
        for index in sorted(outcome.items)
        if outcome.items[index].transfer_id is not None
    ]
    rewritten: dict[str, Any] = dict(original)
    rewritten["messages"] = rewritten_messages
    if ec_items:
        rewritten["ec_transfer_params"] = {"ec_items": ec_items}
    else:
        rewritten.pop("ec_transfer_params", None)
    return rewritten


def strip_ec_params(body: Mapping[str, Any]) -> dict[str, Any]:
    """Return a copy of ``body`` without EPD-only fields (used for the D leg)."""
    stripped = dict(body)
    stripped.pop("ec_transfer_params", None)
    return stripped

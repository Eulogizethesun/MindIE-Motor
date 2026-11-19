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

"""Freeze the p7 vLLM KV-event decoding golden with msgspec (A12).

`kv-conductor` accepts msgspec-encoded `KVEventBatch` payloads. This script
encodes both wire shapes vLLM versions emit (tagged map and `array_like` tagged
array) with msgspec itself, decodes them with a typed msgspec union, and records
the normalized events plus the payloads msgspec rejects. The Rust decoder must
match the typed-decode semantics: known fields are type-checked, a present but
wrong-typed field is an error, nil means "omitted", unknown keys are ignored.

Documented divergence: an unknown event `type` is rejected by a closed msgspec
union but kept as `ignored` by kv-conductor for forward compatibility. Cases
carry `reference_divergence: "forward_compat_ignored"` for that shape.

Usage (on the Linux gate interpreter, which has msgspec):
    python scripts/gen_p7_vllm_event_golden.py --out fixtures/p7/vllm_event_map_golden.json
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import msgspec

ROOT = Path(__file__).resolve().parents[1]
REFERENCE = "msgspec-typed-decode (vLLM KVEventBatch wire shape)"

MAIN_KINDS = {"fullattention", "mlaattention", "sinkfullattention"}


class BlockStored(msgspec.Struct, tag="BlockStored"):
    block_hashes: list[int]
    parent_block_hash: int | None = None
    token_ids: list[int] | None = None
    block_size: int | None = None
    medium: str | None = None
    lora_id: int | None = None
    lora_name: str | None = None
    group_idx: int | None = None
    kv_cache_spec_kind: str | None = None
    kv_cache_spec_sliding_window: int | None = None


class BlockRemoved(msgspec.Struct, tag="BlockRemoved"):
    block_hashes: list[int]
    medium: str | None = None
    group_idx: int | None = None


class AllBlocksCleared(msgspec.Struct, tag="AllBlocksCleared"):
    pass


Event = BlockStored | BlockRemoved | AllBlocksCleared


class KVEventBatch(msgspec.Struct, array_like=True):
    ts: float
    events: list[Event]
    dp_rank: int | None = None


class BlockStoredArray(msgspec.Struct, tag="BlockStored", array_like=True):
    block_hashes: list[int]
    parent_block_hash: int | None = None
    token_ids: list[int] | None = None
    block_size: int | None = None
    medium: str | None = None
    lora_id: int | None = None
    lora_name: str | None = None
    group_idx: int | None = None
    kv_cache_spec_kind: str | None = None
    kv_cache_spec_sliding_window: int | None = None


class BlockRemovedArray(msgspec.Struct, tag="BlockRemoved", array_like=True):
    block_hashes: list[int]
    medium: str | None = None
    group_idx: int | None = None


class AllBlocksClearedArray(msgspec.Struct, tag="AllBlocksCleared", array_like=True):
    pass


ArrayEvent = BlockStoredArray | BlockRemovedArray | AllBlocksClearedArray


class KVEventBatchArray(msgspec.Struct, array_like=True):
    ts: float
    events: list[ArrayEvent]
    dp_rank: int | None = None


def _kind_allowed(kind: str | None) -> bool:
    if kind is None:
        return True
    normalized = kind.replace("_", "").lower()
    if normalized in MAIN_KINDS:
        return True
    return normalized not in {
        "slidingwindow",
        "slidingwindowmla",
        "mamba",
        "chunkedlocalattention",
        "encoderonlyattention",
        "crossattention",
    }


def _normalize(event) -> dict:
    # msgspec tagged structs do not expose the tag as `__tag__`; the concrete
    # class name is stable across the map and array_like variants.
    tag = type(event).__name__.replace("Array", "")
    if tag == "BlockStored":
        if not _kind_allowed(event.kv_cache_spec_kind):
            return {"kind": "ignored"}
        return {
            "kind": "block_stored",
            "block_hashes": list(event.block_hashes),
            "parent_block_hash": event.parent_block_hash,
            "token_ids": list(event.token_ids or []),
            "block_size": event.block_size or 0,
            "medium": event.medium,
            "group_idx": event.group_idx,
        }
    if tag == "BlockRemoved":
        return {
            "kind": "block_removed",
            "block_hashes": list(event.block_hashes),
            "medium": event.medium,
            "group_idx": event.group_idx,
        }
    if tag == "AllBlocksCleared":
        return {"kind": "all_blocks_cleared"}
    return {"kind": "ignored"}


def _case(case_id: str, payload: bytes, batch_type, *, note: str = "") -> dict:
    try:
        batch = msgspec.msgpack.decode(payload, type=batch_type)
        events = [_normalize(event) for event in batch.events]
        record = {
            "id": case_id,
            "payload_hex": payload.hex(),
            "msgspec": "decoded",
            "expect": "decoded",
            "dp_rank": batch.dp_rank or 0,
            "events": events,
        }
    except Exception as error:  # noqa: BLE001 - msgspec rejects with ValidationError/DecodeError
        record = {
            "id": case_id,
            "payload_hex": payload.hex(),
            "msgspec": "error",
            "expect": "error",
            "error": f"{type(error).__name__}: {error}",
            "events": [],
            "dp_rank": 0,
        }
    if note:
        record["note"] = note
    return record


def _encode_batch(events, dp_rank=0, array_like=False) -> bytes:
    if array_like:
        batch = KVEventBatchArray(ts=1.5, events=events, dp_rank=dp_rank)
        return msgspec.msgpack.encode(batch)
    batch = KVEventBatch(ts=1.5, events=events, dp_rank=dp_rank)
    return msgspec.msgpack.encode(batch)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", required=True)
    args = parser.parse_args()

    full = BlockStored(
        block_hashes=[11, 22],
        parent_block_hash=7,
        token_ids=[1, 2, 3, 4],
        block_size=32,
        medium="cpu",
        group_idx=1,
        kv_cache_spec_kind="full_attention",
    )
    nil_optionals = BlockStored(block_hashes=[33])
    removed = BlockRemoved(block_hashes=[44, 55], medium="disk", group_idx=2)

    cases = [
        _case(
            "map-block-stored-full",
            _encode_batch([full]),
            KVEventBatch,
        ),
        _case(
            "map-block-stored-nil-optionals",
            _encode_batch([nil_optionals]),
            KVEventBatch,
        ),
        _case(
            "map-block-removed",
            _encode_batch([removed]),
            KVEventBatch,
        ),
        _case(
            "map-all-blocks-cleared",
            _encode_batch([AllBlocksCleared()]),
            KVEventBatch,
        ),
        _case(
            "map-batch-two-events-dp-rank",
            _encode_batch([full, removed], dp_rank=3),
            KVEventBatch,
        ),
        _case(
            "map-extra-unknown-key",
            msgspec.msgpack.encode(
                [
                    1.5,
                    [
                        {
                            "type": "BlockStored",
                            "block_hashes": [66],
                            "token_ids": [9],
                            "block_size": 16,
                            "locality": "future-field",
                        }
                    ],
                    0,
                ]
            ),
            KVEventBatch,
        ),
        _case(
            "array-block-stored",
            _encode_batch([BlockStoredArray(block_hashes=[77], token_ids=[5, 6], block_size=16, medium="npu")], array_like=True),
            KVEventBatchArray,
        ),
        _case(
            "array-block-removed",
            _encode_batch([BlockRemovedArray(block_hashes=[88], medium="cpu")], array_like=True),
            KVEventBatchArray,
        ),
        _case(
            "array-all-blocks-cleared",
            _encode_batch([AllBlocksClearedArray()], array_like=True),
            KVEventBatchArray,
        ),
        _case(
            "strict-wrong-typed-block-size",
            msgspec.msgpack.encode(
                [1.0, [{"type": "BlockStored", "block_hashes": [1], "block_size": "32"}], 0]
            ),
            KVEventBatch,
        ),
        _case(
            "strict-missing-type",
            msgspec.msgpack.encode([1.0, [{"block_hashes": [1]}], 0]),
            KVEventBatch,
        ),
        _case(
            "strict-token-ids-not-integers",
            msgspec.msgpack.encode(
                [1.0, [{"type": "BlockStored", "block_hashes": [1], "token_ids": ["x"]}], 0]
            ),
            KVEventBatch,
        ),
        _case(
            "strict-block-hashes-not-integers",
            msgspec.msgpack.encode(
                [1.0, [{"type": "BlockStored", "block_hashes": ["not-a-hash"]}], 0]
            ),
            KVEventBatch,
        ),
        _case(
            "strict-nil-required-block-hashes",
            msgspec.msgpack.encode(
                [1.0, [{"type": "BlockStored", "block_hashes": None}], 0]
            ),
            KVEventBatch,
        ),
        {
            "id": "unknown-tag-forward-compat",
            "payload_hex": msgspec.msgpack.encode(
                [1.0, [{"type": "MysteryEvent", "block_hashes": [1]}], 0]
            ).hex(),
            "msgspec": "error",
            "expect": "decoded",
            "dp_rank": 0,
            "events": [{"kind": "ignored"}],
            "reference_divergence": "forward_compat_ignored",
            "note": "msgspec's closed union rejects unknown tags; kv-conductor keeps them as ignored",
        },
    ]

    document = {
        "schema": 1,
        "phase": "p7",
        "reference": REFERENCE,
        "msgspec_version": msgspec.__version__,
        "provenance": (
            "generated with msgspec: KVEventBatch payloads are encoded in the tagged-map and "
            "array_like wire shapes and decoded with a typed msgspec union; expected events are "
            "the typed decode result normalized to the Rust view. Wrong-typed present fields, a "
            "missing type tag and nil required fields are msgspec decode errors. Unknown tags "
            "are an explicit forward-compat divergence."
        ),
        "cases": cases,
    }
    path = Path(args.out)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")
    errors = sum(1 for case in cases if case["msgspec"] == "error")
    print(f"wrote {path} ({len(cases)} cases, {errors} msgspec errors)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

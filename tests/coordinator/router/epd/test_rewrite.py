# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Unit tests for the EPD request rewrite."""

import copy

import pytest

from motor.coordinator.router.epd import rewrite as rw
from motor.coordinator.router.epd.types import EcItemMeta, EncodeOutcome


def _body(image_count: int = 2) -> dict:
    content: list[dict] = [{"type": "text", "text": "describe"}]
    for index in range(image_count):
        content.append(
            {
                "type": "image_url",
                "image_url": {"url": f"https://example.test/page-{index}.png"},
                "uuid": "client-supplied",
            }
        )
    return {
        "model": "dsv41",
        "messages": [{"role": "user", "content": content}],
        "max_tokens": 128,
        "stream": False,
        "mm_processor_kwargs": {"foo": 1},
    }


def _outcome(image_count: int = 2) -> EncodeOutcome:
    items = rw.extract_mm_items(_body(image_count))
    outcome = EncodeOutcome()
    for index, item in enumerate(items):
        outcome.items[index] = EcItemMeta(
            mm_hash=f"hash-{index}",
            transfer_id=f"tid-{index}",
            metadata={"llm_grid": [[2, 3]]},
            uuid=f"uuid-{index}",
        )
    return outcome


def test_is_multimodal_and_extract() -> None:
    assert rw.is_multimodal(_body())
    assert not rw.is_multimodal({"messages": [{"role": "user", "content": "plain"}]})
    items = rw.extract_mm_items(_body(3))
    assert [item.index for item in items] == [0, 1, 2]
    assert all(item.item_type == "image_url" for item in items)


def test_content_uuid_is_content_derived_and_stable() -> None:
    first = rw.content_uuid(_body(1)["messages"][0]["content"][1])
    second = rw.content_uuid(_body(1)["messages"][0]["content"][1])
    other = rw.content_uuid(_body(2)["messages"][0]["content"][2])
    assert first == second
    assert first != other
    # A client-supplied uuid must never become the cache key.
    assert first != "client-supplied"


def test_build_encoder_request_is_images_only() -> None:
    body = _body(2)
    items = rw.extract_mm_items(body)
    encoder = rw.build_encoder_request(
        body,
        items,
        consumer_zmq="tcp://10.0.0.5:19019",
        item_uuids=["u0", "u1"],
        transfer_ids=["t0", "t1"],
    )
    assert "max_tokens" not in encoder
    assert encoder["stream"] is False
    assert encoder["mm_processor_kwargs"] == {"foo": 1}
    content = encoder["messages"][0]["content"]
    assert [entry["type"] for entry in content] == ["image_url", "image_url"]
    assert [entry["uuid"] for entry in content] == ["u0", "u1"]
    assert encoder["ec_transfer_params"] == {
        "consumer_zmq": "tcp://10.0.0.5:19019",
        "ec_items": [{"transfer_id": "t0"}, {"transfer_id": "t1"}],
    }


def test_build_encoder_request_rejects_length_mismatch() -> None:
    body = _body(2)
    items = rw.extract_mm_items(body)
    with pytest.raises(ValueError):
        rw.build_encoder_request(body, items, consumer_zmq="tcp://x:1", item_uuids=["u0"], transfer_ids=["t0", "t1"])


def test_parse_matches_by_transfer_id_out_of_order() -> None:
    payload = {
        "ec_transfer_params": {
            "hash-b": {"transfer_id": "tb", "metadata": {"llm_grid": [[1, 2]]}},
            "hash-a": {"transfer_id": "ta", "metadata": {"llm_grid": [[3, 4]]}},
        }
    }
    outcome = rw.parse_encoder_response(payload, item_uuids=["ua", "ub"], transfer_ids=["ta", "tb"])
    assert outcome.complete
    assert outcome.items[0].mm_hash == "hash-a"
    assert outcome.items[0].uuid == "ua"
    assert outcome.items[1].mm_hash == "hash-b"
    assert outcome.items[1].metadata["llm_grid"] == [[1, 2]]


def test_parse_single_item_without_transfer_id() -> None:
    payload = {"ec_transfer_params": {"hash": {"metadata": {"llm_grid": [[1, 1]]}}}}
    outcome = rw.parse_encoder_response(payload, item_uuids=["u"], transfer_ids=["t"])
    assert outcome.complete
    assert outcome.items[0].transfer_id is None
    assert outcome.items[0].mm_hash == "hash"


def test_parse_reports_missing_items() -> None:
    payload = {"ec_transfer_params": {"hash-a": {"transfer_id": "ta", "metadata": {}}}}
    outcome = rw.parse_encoder_response(payload, item_uuids=["ua", "ub"], transfer_ids=["ta", "tb"])
    assert not outcome.complete
    assert outcome.missing == [1]


def test_parse_without_params_marks_everything_missing() -> None:
    outcome = rw.parse_encoder_response({}, item_uuids=["u"], transfer_ids=["t"])
    assert not outcome.complete
    assert outcome.missing == [0]


def test_rewrite_replaces_media_and_drops_client_handles() -> None:
    body = _body(2)
    original = copy.deepcopy(body)
    rewritten = rw.rewrite_for_decode(body, _outcome(2))

    content = rewritten["messages"][0]["content"]
    assert content[0] == {"type": "text", "text": "describe"}
    assert content[1] == {
        "type": "image_embeds",
        "image_embeds": {"llm_grid": [2, 3]},
        "uuid": "uuid-0",
    }
    assert rewritten["ec_transfer_params"] == {
        "ec_items": [
            {"mm_hash": "hash-0", "transfer_id": "tid-0"},
            {"mm_hash": "hash-1", "transfer_id": "tid-1"},
        ]
    }
    # The encoder body is derived from the original; it must not be mutated.
    assert body == original


def test_rewrite_requires_complete_outcome() -> None:
    outcome = _outcome(2)
    outcome.missing = [1]
    with pytest.raises(ValueError):
        rw.rewrite_for_decode(_body(2), outcome)


def test_strip_ec_params() -> None:
    body = _body(1)
    body["ec_transfer_params"] = {"ec_items": [{"mm_hash": "h", "transfer_id": "t"}]}
    stripped = rw.strip_ec_params(body)
    assert "ec_transfer_params" not in stripped
    assert "ec_transfer_params" in body


def test_encode_metadata_flattens_nested_values() -> None:
    encoded = rw.encode_metadata({"llm_grid": [[2, 3]], "extra": [4]}, rw.META_CODEC_JSON)
    assert encoded == {"llm_grid": [2, 3], "extra": [4]}


def test_encode_metadata_rejects_unknown_codec() -> None:
    with pytest.raises(ValueError):
        rw.encode_metadata({"llm_grid": [1, 1]}, "protobuf")

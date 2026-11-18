# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Encoder-prefill-decode (EPD) control plane for multimodal requests."""

from motor.coordinator.router.epd.client import EpdEncodeClient, EpdEncodeError, PreparedEncode
from motor.coordinator.router.epd.orchestrator import EpdOrchestrator
from motor.coordinator.router.epd.rank import (
    consumer_ip_for_rank,
    consumer_rank,
    consumer_zmq,
    dp_rank_headers,
    resolve_consumer_zmq,
)
from motor.coordinator.router.epd.rewrite import (
    META_CODEC_BASE64_TENSOR,
    META_CODEC_JSON,
    content_uuid,
    encode_metadata,
    extract_mm_items,
    is_multimodal,
    parse_encoder_response,
    rewrite_for_decode,
    strip_ec_params,
)
from motor.coordinator.router.epd.types import EcItemMeta, EncodeOutcome, MmItem

__all__ = [
    "EcItemMeta",
    "EncodeOutcome",
    "EpdEncodeClient",
    "EpdEncodeError",
    "META_CODEC_BASE64_TENSOR",
    "META_CODEC_JSON",
    "MmItem",
    "PreparedEncode",
    "EpdOrchestrator",
    "consumer_ip_for_rank",
    "consumer_rank",
    "consumer_zmq",
    "dp_rank_headers",
    "resolve_consumer_zmq",
    "content_uuid",
    "encode_metadata",
    "extract_mm_items",
    "is_multimodal",
    "parse_encoder_response",
    "rewrite_for_decode",
    "strip_ec_params",
]

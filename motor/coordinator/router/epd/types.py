# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Data types for the encoder-prefill-decode (EPD) control plane."""

from dataclasses import dataclass, field
from typing import Any

# Modalities the encoder can receive. DeepSeek-V4.1 vision currently exposes
# images only; video is rejected before it reaches the encoder.
MM_TYPES = frozenset({"image_url"})

# Content type a media item is rewritten to once its embedding has been
# published out of band by the encoder instance.
EMBEDS_TYPES = {"image_url": "image_embeds"}


@dataclass(frozen=True)
class MmItem:
    """One multimodal item located in the original request body."""

    index: int
    item_type: str
    item: dict[str, Any]


@dataclass
class EcItemMeta:
    """Encoder-side result for a single multimodal item."""

    mm_hash: str
    transfer_id: str | None
    metadata: dict[str, Any]
    uuid: str


@dataclass
class EncodeOutcome:
    """Result of an encoder round trip.

    ``complete`` is False when at least one media item could not be matched to
    an ``ec_transfer_params`` entry. Partial transfer is never rewritten: the
    caller falls back to raw media so the prefill instance encodes locally.
    """

    items: dict[int, EcItemMeta] = field(default_factory=dict)
    missing: list[int] = field(default_factory=list)
    raw_params: dict[str, Any] = field(default_factory=dict)

    @property
    def complete(self) -> bool:
        return not self.missing

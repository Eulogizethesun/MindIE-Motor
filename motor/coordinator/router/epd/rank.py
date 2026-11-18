# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Keep the EC consumer and Prefill request on the same data-parallel rank."""

import hashlib


def consumer_rank(req_id: str, dp_size: int) -> int:
    if dp_size <= 1:
        return 0
    digest = hashlib.sha1(req_id.encode("utf-8"), usedforsecurity=False).digest()
    return int.from_bytes(digest[:4], "big") % dp_size


def resolve_consumer_zmq(*, explicit: str, ip: str, base_port: int, rank: int, tp_size: int) -> str:
    if explicit:
        return explicit
    if not ip:
        raise ValueError("consumer EC ip is required")
    port = base_port + rank * tp_size
    if base_port < 1 or port > 65535:
        raise ValueError("consumer EC port is outside the valid range")
    return f"tcp://{ip}:{port}"


def dp_rank_headers(rank: int | None) -> dict[str, str]:
    return {} if rank is None else {"X-data-parallel-rank": str(rank)}

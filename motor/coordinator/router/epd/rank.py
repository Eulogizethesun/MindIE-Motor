# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Prefill data-parallel rank selection for EPD.

Mooncake EC pushes embeddings to one prefill DP replica, named by the ZMQ
receive address. The same replica must run the request, otherwise prefill
waits for an embedding that will never arrive. The coordinator therefore
derives the rank from the request id once, before encoding, and pins it on
the prefill leg with ``X-data-parallel-rank`` (honored by vLLM).
"""

import hashlib

DP_RANK_HEADER = "X-data-parallel-rank"


def consumer_rank(req_id: str, dp_size: int) -> int:
    """Deterministic rank for ``req_id``; stable across retries."""
    if dp_size <= 1:
        return 0
    digest = hashlib.sha1(req_id.encode("utf-8"), usedforsecurity=False).digest()
    return int.from_bytes(digest[:4], "big") % dp_size


def consumer_zmq(ip: str, base_port: int, rank: int, tp_size: int) -> str:
    """EC receive address of ``(dp_rank=rank, tp_rank=0)``.

    The engine assigns ``ec_port + dp_rank * tp_size + tp_rank``; the connector
    only needs the TP-rank-0 address of the replica that will run prefill.
    """
    if not ip:
        raise ValueError("consumer EC ip is required")
    if base_port <= 0:
        raise ValueError("consumer EC base port must be positive")
    step = max(tp_size, 1)
    return f"tcp://{ip}:{base_port + max(rank, 0) * step}"


def consumer_ip_for_rank(rank: int, dp_size: int, ips: list[str]) -> str:
    """Map a global DP rank to the pod that hosts it.

    A multi-pod prefill instance keeps the engine's port formula
    (``ec_port + rank * tp_size``) but splits ranks across pods, so only the
    address differs. Pods are assumed to own contiguous, equal rank ranges in
    list order.
    """
    if not ips:
        raise ValueError("consumer EC ip list is empty")
    if dp_size <= 1 or len(ips) == 1:
        return ips[0]
    ranks_per_pod = max(dp_size // len(ips), 1)
    index = min(max(rank, 0) // ranks_per_pod, len(ips) - 1)
    return ips[index]


def dp_rank_headers(rank: int | None) -> dict[str, str]:
    """Headers pinning the request to ``rank``; empty for single-DP prefill."""
    if rank is None:
        return {}
    return {DP_RANK_HEADER: str(rank)}


def resolve_consumer_zmq(
    *,
    explicit: str,
    ip: str,
    base_port: int,
    rank: int,
    tp_size: int,
) -> str:
    """Return the configured address, or derive it from ip/port/rank."""
    if explicit:
        return explicit
    return consumer_zmq(ip, base_port, rank, tp_size)

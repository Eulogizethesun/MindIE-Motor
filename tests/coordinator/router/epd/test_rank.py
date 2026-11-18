# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Tests for prefill DP-rank pinning."""

import pytest

from motor.coordinator.router.epd import rank


def test_single_dp_always_rank_zero() -> None:
    assert rank.consumer_rank("req-1", 1) == 0
    assert rank.consumer_rank("req-1", 0) == 0


def test_rank_is_deterministic_and_bounded() -> None:
    first = rank.consumer_rank("req-1", 4)
    assert first == rank.consumer_rank("req-1", 4)
    assert 0 <= first < 4
    # Different requests should not all collapse onto one rank.
    assert len({rank.consumer_rank(f"req-{index}", 4) for index in range(64)}) > 1


def test_consumer_zmq_uses_dp_rank_times_tp_size() -> None:
    assert rank.consumer_zmq("10.0.0.5", 19019, 0, 4) == "tcp://10.0.0.5:19019"
    assert rank.consumer_zmq("10.0.0.5", 19019, 2, 4) == "tcp://10.0.0.5:19027"
    assert rank.consumer_zmq("10.0.0.5", 19019, 3, 1) == "tcp://10.0.0.5:19022"


def test_consumer_zmq_validates_inputs() -> None:
    with pytest.raises(ValueError):
        rank.consumer_zmq("", 19019, 0, 1)
    with pytest.raises(ValueError):
        rank.consumer_zmq("10.0.0.5", 0, 0, 1)


def test_headers_only_when_rank_is_pinned() -> None:
    assert rank.dp_rank_headers(None) == {}
    assert rank.dp_rank_headers(0) == {"X-data-parallel-rank": "0"}
    assert rank.dp_rank_headers(3) == {"X-data-parallel-rank": "3"}


def test_resolve_prefers_explicit_address() -> None:
    assert (
        rank.resolve_consumer_zmq(explicit="tcp://1.1.1.1:1000", ip="10.0.0.5", base_port=19019, rank=1, tp_size=4)
        == "tcp://1.1.1.1:1000"
    )
    assert (
        rank.resolve_consumer_zmq(explicit="", ip="10.0.0.5", base_port=19019, rank=1, tp_size=4)
        == "tcp://10.0.0.5:19023"
    )
    with pytest.raises(ValueError):
        rank.resolve_consumer_zmq(explicit="", ip="", base_port=19019, rank=0, tp_size=1)


def test_consumer_ip_splits_ranks_across_pods() -> None:
    ips = ["10.0.0.1", "10.0.0.2"]
    assert rank.consumer_ip_for_rank(0, 4, ips) == "10.0.0.1"
    assert rank.consumer_ip_for_rank(1, 4, ips) == "10.0.0.1"
    assert rank.consumer_ip_for_rank(2, 4, ips) == "10.0.0.2"
    assert rank.consumer_ip_for_rank(3, 4, ips) == "10.0.0.2"


def test_consumer_ip_single_pod_or_single_dp() -> None:
    assert rank.consumer_ip_for_rank(3, 4, ["10.0.0.9"]) == "10.0.0.9"
    assert rank.consumer_ip_for_rank(0, 1, ["10.0.0.1", "10.0.0.2"]) == "10.0.0.1"


def test_consumer_ip_clamps_out_of_range_rank() -> None:
    assert rank.consumer_ip_for_rank(9, 4, ["10.0.0.1", "10.0.0.2"]) == "10.0.0.2"


def test_consumer_ip_requires_configured_pods() -> None:
    with pytest.raises(ValueError):
        rank.consumer_ip_for_rank(0, 4, [])

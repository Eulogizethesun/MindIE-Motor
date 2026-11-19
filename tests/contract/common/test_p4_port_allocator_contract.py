# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FITNESS FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p4 contract leg: port probe/strict/auto semantics and conflict text."""

from __future__ import annotations

import socket

import pytest

from motor.common.utils.port_allocator import PortAllocator, PortConflictError


def _hold_port() -> tuple[socket.socket, int]:
    sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    # Do not set SO_REUSEADDR on the holder: Winsock only lets a second
    # SO_REUSEADDR bind share the port when the first socket opted in too.
    sock.bind(("127.0.0.1", 0))
    sock.listen(1)
    return sock, sock.getsockname()[1]


def test_probe_and_strict_conflict() -> None:
    sock, busy = _hold_port()
    try:
        assert not PortAllocator.probe_tcp("127.0.0.1", busy)
        with pytest.raises(PortConflictError) as info:
            PortAllocator.allocate_strict("127.0.0.1", busy, "api")
        assert str(info.value) == (
            f"[Port] api port {busy} is in use on 127.0.0.1; this port must be exclusive."
        )
    finally:
        sock.close()


def test_auto_skips_blocked_ports_and_reports_exhaustion() -> None:
    sock, busy = _hold_port()
    try:
        chosen = PortAllocator.allocate_auto(
            "127.0.0.1", busy, "svc", scan_range=100, skip_ports={busy}
        )
        assert chosen > busy
        assert PortAllocator.probe_tcp("127.0.0.1", chosen)
        with pytest.raises(PortConflictError) as info:
            PortAllocator.allocate_auto("127.0.0.1", busy, "svc", scan_range=1)
        assert str(info.value) == f"[Port] svc: no free port in [{busy}, {busy}] on 127.0.0.1."
    finally:
        sock.close()


def test_remote_reachability() -> None:
    sock, port = _hold_port()
    try:
        assert PortAllocator.check_remote_reachable("127.0.0.1", port, timeout=0.2)
    finally:
        sock.close()
    assert not PortAllocator.check_remote_reachable("127.0.0.1", port, timeout=0.05)

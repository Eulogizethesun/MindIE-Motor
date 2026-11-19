# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Deterministic fake Controller surface (instance snapshots only)."""

from __future__ import annotations

from typing import Any


class FakeController:
    """Serve a frozen instance list without etcd or kube-rs."""

    def __init__(self, instances: list[dict[str, Any]] | None = None) -> None:
        self._instances = list(
            instances
            if instances is not None
            else [
                {
                    "instance_id": 1,
                    "endpoints": [{"endpoint_id": 1, "role": "prefill"}],
                    "status": "ready",
                },
                {
                    "instance_id": 2,
                    "endpoints": [{"endpoint_id": 2, "role": "decode"}],
                    "status": "ready",
                },
            ]
        )

    def instances(self) -> list[dict[str, Any]]:
        return [dict(item) for item in self._instances]

    def handle(self, method: str, path: str, body: dict | None = None) -> tuple[int, Any]:
        if method == "GET" and path in ("/instances", "/v1/instances"):
            return 200, {"instances": self.instances()}
        if method == "POST" and path == "/instances/refresh":
            return 200, {"code": 0, "message": "ok"}
        return 404, {"detail": f"unknown fake-controller route {method} {path}"}

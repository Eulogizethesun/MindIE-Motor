# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Deterministic fake kv-conductor query surface (msgpack-shaped JSON)."""

from __future__ import annotations

from typing import Any


class FakeConductor:
    """Answer conductor ``/query`` requests with a frozen shape."""

    def __init__(self, blocks: list[dict[str, Any]] | None = None) -> None:
        self._blocks = list(blocks or [{"block_hash": "ab" * 16, "instance_id": 1, "medium": "cpu"}])

    def query(self, payload: dict[str, Any]) -> dict[str, Any]:
        request_type = payload.get("request_type", "query")
        return {
            "request_type": request_type,
            "request_id": payload.get("request_id", 0),
            "blocks": [dict(item) for item in self._blocks],
            "error": None,
        }

    def handle(self, method: str, path: str, body: dict | None = None) -> tuple[int, Any]:
        if method == "POST" and path == "/query":
            return 200, self.query(body or {})
        return 404, {"detail": f"unknown fake-conductor route {method} {path}"}

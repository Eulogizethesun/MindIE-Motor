# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Deterministic fake inference engine (no NPU, no network)."""

from __future__ import annotations

from typing import Any

MODELS = [{"id": "fake-model", "object": "model", "owned_by": "motor-fake"}]


class FakeEngine:
    """Minimal OpenAI-compatible surface used by contract tests."""

    def __init__(self, model: str = "fake-model") -> None:
        self.model = model
        self.requests: list[dict[str, Any]] = []

    def handle(self, method: str, path: str, body: dict | None = None) -> tuple[int, dict]:
        """Return ``(status, payload)`` for a request; unknown paths are 404."""
        self.requests.append({"method": method, "path": path, "body": body or {}})
        if method == "GET" and path == "/v1/models":
            return 200, {"object": "list", "data": list(MODELS)}
        if method == "POST" and path in ("/v1/completions", "/v1/chat/completions"):
            return 200, self._completion(body or {})
        return 404, {"detail": f"unknown fake-engine route {method} {path}"}

    def _completion(self, body: dict) -> dict:
        prompt = body.get("prompt")
        if prompt is None:
            messages = body.get("messages") or []
            prompt = " ".join(str(item.get("content", "")) for item in messages)
        return {
            "id": "chatcmpl-fake-0001",
            "object": "chat.completion",
            "model": body.get("model", self.model),
            "choices": [
                {
                    "index": 0,
                    "message": {"role": "assistant", "content": f"echo:{prompt}"},
                    "finish_reason": "stop",
                }
            ],
            "usage": {"prompt_tokens": len(prompt.split()), "completion_tokens": 1, "total_tokens": 1},
        }

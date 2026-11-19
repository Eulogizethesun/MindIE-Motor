# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""p1 fake-stack contract: protocol-level payloads, deterministic, no NPU."""

from __future__ import annotations

from tools.fakes.conductor import FakeConductor
from tools.fakes.controller import FakeController
from tools.fakes.engine import FakeEngine


def test_engine_models_and_completion_are_deterministic():
    engine = FakeEngine()
    status, models = engine.handle("GET", "/v1/models")
    assert status == 200
    assert models["data"][0]["id"] == "fake-model"
    status, body = engine.handle(
        "POST",
        "/v1/chat/completions",
        {"model": "fake-model", "messages": [{"role": "user", "content": "hello there"}]},
    )
    assert status == 200
    assert body["choices"][0]["message"]["content"] == "echo:hello there"
    assert engine.requests[-1]["path"] == "/v1/chat/completions"


def test_engine_unknown_route_is_404():
    status, body = FakeEngine().handle("GET", "/nope")
    assert status == 404
    assert "detail" in body


def test_controller_instance_snapshot_is_stable():
    controller = FakeController()
    status, body = controller.handle("GET", "/instances")
    assert status == 200
    assert [item["instance_id"] for item in body["instances"]] == [1, 2]
    body["instances"][0]["instance_id"] = 99
    assert controller.instances()[0]["instance_id"] == 1


def test_conductor_query_shape():
    conductor = FakeConductor()
    status, body = conductor.handle("POST", "/query", {"request_type": "query", "request_id": 7})
    assert status == 200
    assert body["request_type"] == "query"
    assert body["request_id"] == 7
    assert body["blocks"][0]["medium"] == "cpu"
    assert body["error"] is None

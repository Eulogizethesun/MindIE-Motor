# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

import importlib.util
import json
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
CONFIG = ROOT / "model_configs/vllm/models/deepseek_v4.1_flash/A5-DT-Pod"


def _load_module(name):
    spec = importlib.util.spec_from_file_location(name, ROOT / "examples/epd_verify" / (name + ".py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_ttft_ignores_role_only_sse_frames(monkeypatch):
    verify = _load_module("verify_epd")
    clock = [0.0]
    monkeypatch.setattr(verify.time, "monotonic", lambda: clock[0])

    class Response:
        status = 200

        def __enter__(self):
            return self

        def __exit__(self, *args):
            return False

        def __iter__(self):
            clock[0] = 1.0
            yield b'data: {"choices":[{"delta":{"role":"assistant"}}]}\n'
            clock[0] = 3.0
            yield b'data: {"choices":[{"delta":{"content":"ok"}}]}\n'
            clock[0] = 5.0
            yield b'data: [DONE]\n'

    monkeypatch.setattr(verify, "_post", lambda *_args: Response())
    result = verify.chat_stream("http://unused.test", {}, 10)
    assert result["ttft_ms"] == 3000.0
    assert result["total_ms"] == 5000.0
    assert result["text"] == "ok"


def test_failed_requests_remain_in_the_smoke_report(monkeypatch):
    verify = _load_module("verify_epd")

    def fail(*_args):
        raise OSError("encoder unavailable")

    monkeypatch.setattr(verify, "chat_stream", fail)
    results = verify.run_batch("http://unused.test", {}, 3, 1, 10, True)
    summary = verify._summarize(results)
    assert summary["count"] == summary["errors"] == 3
    assert summary["ttft_p50_ms"] is None


@pytest.mark.parametrize("prefill_cards,expected_failures", [(4, False), (8, True)])
def test_a5_preflight_catches_the_seventeenth_card(tmp_path, prefill_cards, expected_failures):
    preflight = _load_module("preflight")
    config = json.loads((CONFIG / "user_config.json").read_text())
    config["motor_deploy_config"]["p_pod_npu_num"] = prefill_cards
    config["motor_engine_prefill_config"]["engine_config"]["data_parallel_size"] = prefill_cards
    config["motor_coordinator_config"]["epd_config"]["p_dp_size"] = prefill_cards
    path = tmp_path / "user_config.json"
    path.write_text(json.dumps(config))
    report = preflight.Report()
    preflight.check_config(str(path), str(CONFIG / "env.json"), "A5", report)
    assert bool(report.failures) is expected_failures
    if expected_failures:
        assert any("17 cards" in message for message in report.failures)

# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p15 contract: token-replay plans (Python reference surface)."""

from __future__ import annotations

import types

import pytest
from fastapi import HTTPException

from motor.coordinator.router.rescheduler.rescheduler import Rescheduler


class _Logger:
    def debug(self, *args, **kwargs):
        pass

    info = warning = error = critical = debug


class _Request:
    def __init__(self, api, prompt_ids, cached_ids):
        self.req_id = "req-1"
        self.api = api
        self.prompt_token_ids = list(prompt_ids)
        self.cached_token_ids = list(cached_ids)
        self.prompt_tokens_details = None
        self.client_expects_chat_shape = False
        self.client_expects_token_ids = False

    def update_token_id_cache(self, chunk_json):
        del chunk_json


def _rescheduler(api="v1/completions", prompt_ids=(1, 2), cached_ids=(3,)):
    return Rescheduler(True, _Request(api, prompt_ids, cached_ids), _Logger())


def test_completions_replay_shrinks_max_tokens():
    rescheduler = _rescheduler()
    body = {"prompt": [1], "max_tokens": 8}
    plan = rescheduler.build_retry_plan(body)
    assert plan is not None
    assert list(plan.prompt_token_ids) == [1, 2, 3]
    assert plan.cached_output_tokens == 1
    replayed, api = Rescheduler.apply_retry_plan(body, plan, prefill=False)
    assert api == "v1/completions"
    assert replayed["prompt"] == [1, 2, 3]
    assert replayed["max_tokens"] == 7


def test_chat_replay_switches_to_completions():
    rescheduler = _rescheduler(api="v1/chat/completions", prompt_ids=(1,), cached_ids=(2,))
    body = {"messages": [{"role": "user", "content": "hi"}], "max_completion_tokens": 9}
    plan = rescheduler.build_retry_plan(body)
    assert plan is not None
    assert plan.api == "v1/completions"
    assert plan.remove_chat_fields is True
    replayed, api = Rescheduler.apply_retry_plan(body, plan, prefill=False)
    assert api == "v1/completions"
    assert "messages" not in replayed
    assert replayed["max_tokens"] == 8


def test_parallel_sampling_is_refused():
    rescheduler = _rescheduler()
    with pytest.raises(HTTPException) as caught:
        rescheduler.build_retry_plan({"prompt": [1], "n": 2})
    assert caught.value.status_code == 502
    assert caught.value.detail == "Rescheduling does not support parallel sampling (n>1)."


def test_chat_tools_are_refused():
    rescheduler = _rescheduler(api="v1/chat/completions")
    with pytest.raises(HTTPException) as caught:
        rescheduler.build_retry_plan({"messages": [], "tools": [{"type": "function"}]})
    assert caught.value.status_code == 502
    assert caught.value.detail.startswith("Rescheduling is not supported for this Chat request")


def test_no_tokens_means_no_plan():
    rescheduler = _rescheduler(prompt_ids=(), cached_ids=())
    assert rescheduler.build_retry_plan({"prompt": [1]}) is None


def test_visible_output_without_token_ids_blocks_resume():
    rescheduler = _rescheduler()
    rescheduler.process_stream_chunk(b'{"choices":[{"text":"hello"}]}')
    assert rescheduler.can_resume_after_visible_output({"prompt": [1]}) is False

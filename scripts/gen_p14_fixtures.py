#!/usr/bin/env python3
# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""Generate p14 router protocol fixtures from the frozen Python reference.

Dev-only (A10/A12): imports the router modules from the working tree
(byte-identical to tag `python-reference` `bed3374c`) and records their output.
Only third-party *plumbing* is stubbed (pydantic/msgspec/httpx/fastapi/
starlette/anyio), never router logic: request bodies, SSE frames, error
branches and cache mutations are executed by the reference code itself.

    python -I scripts/gen_p14_fixtures.py --out-dir fixtures/p14
"""

from __future__ import annotations

import argparse
import asyncio
import hashlib
import importlib.util
import json
import sys
import types
from copy import deepcopy
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
COMMIT = "bed3374ca0bd41b06dba99381a52d90cb5b7c62e"
ROUTER = ROOT / "motor/coordinator/router"


# ---------------------------------------------------------------------------
# Third-party stubs (plumbing only)
# ---------------------------------------------------------------------------


def _module(name: str, **attributes) -> types.ModuleType:
    module = types.ModuleType(name)
    module.__path__ = []
    for key, value in attributes.items():
        setattr(module, key, value)
    sys.modules[name] = module
    return module


def _install_stubs() -> None:
    # pydantic: the two render.models value objects, including their field
    # validators (empty/negative prompt ids, invalid Derender chunks). Misrouting
    # validation would let a reference-negative case record the wrong outcome.
    class BaseModel:
        def __init_subclass__(cls, **kwargs):
            super().__init_subclass__(**kwargs)
            validators = []
            for name, attribute in cls.__dict__.items():
                function = getattr(attribute, "__func__", attribute)
                field = getattr(function, "_validator_field", None)
                if field is not None:
                    validators.append((field, function))
            cls._stub_validators = validators

        @classmethod
        def model_validate(cls, payload):
            if not isinstance(payload, dict):
                raise ValidationError("Input should be a valid dictionary")
            return cls(**payload)

        def __init__(self, **kwargs):
            for field, validator in type(self)._stub_validators:
                if field in kwargs:
                    try:
                        kwargs[field] = validator(type(self), kwargs[field])
                    except ValidationError:
                        raise
                    except ValueError as error:
                        raise ValidationError(str(error)) from error
            for key, value in kwargs.items():
                setattr(self, key, value)

    def field(default=None, default_factory=None, **kwargs):
        del kwargs
        return default_factory() if default_factory is not None else default

    def field_validator(field, mode="before"):
        del mode

        def decorator(function):
            target = function.__func__ if isinstance(function, classmethod) else function
            target._validator_field = field
            return classmethod(target) if isinstance(function, classmethod) else function

        return decorator

    class ValidationError(ValueError):
        pass

    _module(
        "pydantic",
        BaseModel=BaseModel,
        Field=field,
        PrivateAttr=lambda *a, **k: None,
        field_validator=field_validator,
        ValidationError=ValidationError,
    )

    # msgspec.json.encode is compact UTF-8 JSON with document key order.
    class _MsgspecJson:
        @staticmethod
        def encode(value):
            return json.dumps(value, separators=(",", ":"), ensure_ascii=False).encode("utf-8")

    _module("msgspec", json=_MsgspecJson())

    # httpx exception hierarchy used by the error classification.
    class HTTPError(Exception):
        pass

    class RequestError(HTTPError):
        pass

    class TimeoutException(RequestError):
        pass

    class ConnectError(RequestError):
        pass

    class ConnectTimeout(TimeoutException):
        pass

    class PoolTimeout(TimeoutException):
        pass

    class ReadError(RequestError):
        pass

    class ReadTimeout(TimeoutException):
        pass

    class RemoteProtocolError(RequestError):
        pass

    class WriteError(RequestError):
        pass

    class WriteTimeout(TimeoutException):
        pass

    class UnsupportedProtocol(RequestError):
        pass

    class HTTPStatusError(HTTPError):
        def __init__(self, message, *, request=None, response=None):
            super().__init__(message)
            self.request = request
            self.response = response

    _module(
        "httpx",
        HTTPError=HTTPError,
        RequestError=RequestError,
        TimeoutException=TimeoutException,
        ConnectError=ConnectError,
        ConnectTimeout=ConnectTimeout,
        PoolTimeout=PoolTimeout,
        ReadError=ReadError,
        ReadTimeout=ReadTimeout,
        RemoteProtocolError=RemoteProtocolError,
        WriteError=WriteError,
        WriteTimeout=WriteTimeout,
        UnsupportedProtocol=UnsupportedProtocol,
        HTTPStatusError=HTTPStatusError,
    )

    # fastapi / starlette: responses record the ASGI messages the router emits.
    class Response:
        media_type = None
        charset = "utf-8"

        def __init__(self, content=None, status_code=200, headers=None, media_type=None, background=None, **kwargs):
            del kwargs
            if content is None:
                content = b""
            elif isinstance(content, str):
                content = content.encode(self.charset)
            self.body = content
            self.status_code = status_code
            self.headers = dict(headers or {})
            self.raw_headers = [(key.encode(), value.encode()) for key, value in self.headers.items()]
            self.media_type = media_type
            self.background = background
            self.raw_media_type = media_type

        async def __call__(self, scope, receive, send):
            del scope, receive
            await send({"type": "http.response.start", "status": self.status_code, "headers": self.raw_headers})
            await send({"type": "http.response.body", "body": self.body, "more_body": False})

    class JSONResponse(Response):
        media_type = "application/json"

        def __init__(self, content, status_code=200, headers=None, **kwargs):
            body = json.dumps(content, ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode()
            super().__init__(content=body, status_code=status_code, headers=headers, **kwargs)
            self.headers.setdefault("content-type", "application/json")

    class HTTPException(Exception):
        def __init__(self, status_code, detail=None, headers=None):
            self.status_code = status_code
            self.detail = detail
            self.headers = headers
            super().__init__(detail)

    status = types.SimpleNamespace(
        HTTP_200_OK=200,
        HTTP_400_BAD_REQUEST=400,
        HTTP_408_REQUEST_TIMEOUT=408,
        HTTP_413_REQUEST_ENTITY_TOO_LARGE=413,
        HTTP_425_TOO_EARLY=425,
        HTTP_429_TOO_MANY_REQUESTS=429,
        HTTP_500_INTERNAL_SERVER_ERROR=500,
        HTTP_501_NOT_IMPLEMENTED=501,
        HTTP_502_BAD_GATEWAY=502,
        HTTP_503_SERVICE_UNAVAILABLE=503,
        HTTP_504_GATEWAY_TIMEOUT=504,
    )
    fastapi = _module("fastapi", HTTPException=HTTPException, status=status, Request=object)
    fastapi.responses = _module("fastapi.responses", Response=Response, JSONResponse=JSONResponse)

    class CancelScope:
        def __init__(self, *args, **kwargs):
            del args, kwargs

        def __enter__(self):
            return self

        def __exit__(self, *args):
            return False

    _module("anyio", CancelScope=CancelScope)

    class ClientDisconnect(Exception):
        pass

    starlette = _module("starlette")
    starlette.background = _module("starlette.background", BackgroundTask=object)
    starlette.requests = _module("starlette.requests", ClientDisconnect=ClientDisconnect)
    starlette.types = _module("starlette.types", Receive=object, Scope=object, Send=object)

    class _Logger:
        def debug(self, *args, **kwargs):
            pass

        info = warning = error = critical = debug
        exception = debug

    _module("motor.common.logger", get_logger=lambda *args, **kwargs: _Logger())


def _load_router_modules():
    sys.path.insert(0, str(ROOT))
    # `motor.common.http.__init__` pulls the HTTP client (requests, urllib3);
    # only `security_utils` is needed, so register a path-only parent package.
    http_package = types.ModuleType("motor.common.http")
    http_package.__path__ = [str(ROOT / "motor/common/http")]
    sys.modules.setdefault("motor.common.http", http_package)
    # `motor.coordinator.models.__init__` re-exports the full pydantic request
    # graph; only the OpenAI field constants are needed.
    models_package = types.ModuleType("motor.coordinator.models")
    models_package.__path__ = [str(ROOT / "motor/coordinator/models")]
    sys.modules.setdefault("motor.coordinator.models", models_package)
    from motor.common.http.security_utils import sanitize_error_message
    from motor.coordinator.models.constants import OpenAIField
    from motor.coordinator.render.models import TokenizedRequest, TokenizerSource
    from motor.coordinator.router.adapters import completion_to_chat, pd_protocol, stream
    from motor.coordinator.router import stream_response, upstream_error

    return types.SimpleNamespace(
        sanitize_error_message=sanitize_error_message,
        OpenAIField=OpenAIField,
        TokenizedRequest=TokenizedRequest,
        TokenizerSource=TokenizerSource,
        completion_to_chat=completion_to_chat,
        pd_protocol=pd_protocol,
        stream=stream,
        stream_response=stream_response,
        upstream_error=upstream_error,
    )


# ---------------------------------------------------------------------------
# Prefill / decode / tokenized golden
# ---------------------------------------------------------------------------


def _endpoint(host: str, port: int | None = None) -> dict:
    return {"host": host, "bootstrap_port": port}


def _context_document(context) -> dict:
    return {
        "engine_request_id": context.engine_request_id,
        "pair_id": context.pair_id,
        "attempt_seq": context.attempt_seq,
        "api": context.api,
        "endpoint": _endpoint(context.endpoint.host, context.endpoint.bootstrap_port),
        "peer_endpoint": (
            _endpoint(context.peer_endpoint.host, context.peer_endpoint.bootstrap_port)
            if context.peer_endpoint
            else None
        ),
    }


def _context(pd, *, endpoint=None, peer=None, attempt_seq=2, api="/v1/chat/completions"):
    return pd.LegContext(
        engine_request_id="engine-1",
        pair_id="pair-1",
        attempt_seq=attempt_seq,
        api=api,
        endpoint=pd.EngineEndpointMetadata(**_endpoint(*(endpoint or ("prefill.local", 8998)))),
        peer_endpoint=pd.EngineEndpointMetadata(**_endpoint(*peer)) if peer else None,
    )


def _prefill_cases(ref) -> list[dict]:
    pd = ref.pd_protocol
    vllm = pd.VllmProtocolAdapter()
    sglang = pd.SglangProtocolAdapter()
    cases = []

    def record(name, engine, kind, context, expected, payload):
        cases.append(
            {
                "name": name,
                "engine": engine,
                "kind": kind,
                "context": {
                    "engine_request_id": context.engine_request_id,
                    "pair_id": context.pair_id,
                    "attempt_seq": context.attempt_seq,
                    "api": context.api,
                    "endpoint": _endpoint(context.endpoint.host, context.endpoint.bootstrap_port),
                    "peer_endpoint": (
                        _endpoint(context.peer_endpoint.host, context.peer_endpoint.bootstrap_port)
                        if context.peer_endpoint
                        else None
                    ),
                },
                "input": payload,
                "expected": expected,
            }
        )

    chat_request = {
        "model": "glm",
        "messages": [{"role": "user", "content": "hello"}],
        "stream": True,
        "stream_options": {"include_usage": True},
        "max_tokens": 128,
        "max_completion_tokens": 96,
        "request_id": "client-request-id",
        "rid": "wrong-engine-id",
        "extra": {"nested": [1, 2]},
    }
    chat_context = _context(pd)
    built = vllm.build_prefill_request(chat_request, chat_context)
    record("vllm-chat-prefill", "vllm", "build_prefill_request", chat_context, {"api": built.api, "body": built.body}, chat_request)

    completions_request = {
        "model": "glm",
        "prompt": "hello",
        "max_tokens": 32,
        "stream": True,
        "stream_options": {"include_usage": True},
    }
    completions_context = _context(pd, api="/v1/completions")
    built = vllm.build_prefill_request(completions_request, completions_context)
    record(
        "vllm-completions-prefill",
        "vllm",
        "build_prefill_request",
        completions_context,
        {"api": built.api, "body": built.body},
        completions_request,
    )

    responses_request = {
        "max_output_tokens": 32,
        "max_tokens": 16,
        "max_completion_tokens": 8,
        "min_tokens": 2,
        "stream": True,
        "background": True,
        "model": "glm",
    }
    responses_context = _context(pd, api="/v1/responses")
    built = vllm.build_prefill_request(responses_request, responses_context)
    record(
        "vllm-responses-prefill",
        "vllm",
        "build_prefill_request",
        responses_context,
        {"api": built.api, "body": built.body},
        responses_request,
    )

    decode_request = {"stream": True, "max_tokens": 128, "max_completion_tokens": 96, "extra": {"nested": [1]}}
    ticket = {"do_remote_prefill": True, "remote_host": "10.0.0.1", "private": {"blocks": [7]}}
    built = vllm.build_decode_request(
        decode_request, chat_context, pd.PrefillMetadata(handoff_ticket=ticket)
    )
    record(
        "vllm-decode",
        "vllm",
        "build_decode_request",
        chat_context,
        {"api": built.api, "body": built.body},
        {"request": decode_request, "prefill": {"handoff_ticket": ticket}},
    )

    trigger_request = {
        "model": "glm",
        "messages": [{"role": "user", "content": "hello"}],
        "stream": True,
        "max_tokens": 128,
        "rid": "wrong",
    }
    built = vllm.build_trigger_decode_request(trigger_request, chat_context, "http://127.0.0.1:12000/v1/metaserver")
    record(
        "vllm-trigger-decode",
        "vllm",
        "build_trigger_decode_request",
        chat_context,
        {"api": built.api, "body": built.body},
        {"request": trigger_request, "metaserver": "http://127.0.0.1:12000/v1/metaserver"},
    )

    trigger_kv = {
        "request_id": "engine-1",
        "do_remote_decode": True,
        "remote_block_ids": [1, 2],
        "remote_host": "10.0.0.2",
        "metaserver": "http://ignored",
    }
    trigger_prefill_request = {"model": "glm", "messages": [], "stream": True, "max_tokens": 32, "max_completion_tokens": 16}
    built = vllm.build_trigger_prefill_request(trigger_prefill_request, chat_context, trigger_kv)
    record(
        "vllm-trigger-prefill",
        "vllm",
        "build_trigger_prefill_request",
        chat_context,
        {"api": built.api, "body": built.body},
        {"request": trigger_prefill_request, "kv_transfer_params": trigger_kv},
    )

    metadata = {
        "request_id": "render-request",
        "model": "glm",
        "sampling_params": {
            "max_tokens": 8,
            "temperature": 0.2,
            "extra_args": {"render_flag": "keep"},
        },
        "features": {"mm_hashes": {"image": ["hash"]}},
        "kv_transfer_params": {"stale": True},
    }
    prefill_kv = {"do_remote_decode": True, "do_remote_prefill": False}
    decode_kv = {"do_remote_prefill": True, "remote_host": "10.0.0.1"}
    legs = [
        (
            "vllm-tokenized-prefill",
            pd.EngineLegSpec(
                context=chat_context,
                phase=pd.EnginePhase.PREFILL,
                generation=pd.GenerationConstraint(max_tokens=1, min_tokens=1),
                kv_transfer=pd.KVTransferDescriptor(prefill_kv),
            ),
            {"phase": "prefill", "max_tokens": 1, "min_tokens": 1, "stream": False, "kv": prefill_kv},
        ),
        (
            "vllm-tokenized-decode",
            pd.EngineLegSpec(
                context=chat_context,
                phase=pd.EnginePhase.DECODE,
                kv_transfer=pd.KVTransferDescriptor(decode_kv),
            ),
            {"phase": "decode", "max_tokens": None, "min_tokens": None, "stream": False, "kv": decode_kv},
        ),
        (
            "vllm-tokenized-no-kv",
            pd.EngineLegSpec(context=chat_context, phase=pd.EnginePhase.DECODE),
            {"phase": "decode", "max_tokens": None, "min_tokens": None, "stream": False, "kv": None},
        ),
    ]
    for name, leg, leg_spec in legs:
        built = vllm.build_tokenized_request([10, 20], metadata, leg)
        record(
            name,
            "vllm",
            "build_tokenized_request",
            chat_context,
            {"api": built.api, "body": built.body},
            {
                "prompt_token_ids": [10, 20],
                "metadata": metadata,
                "leg": leg_spec,
            },
        )

    for name, api, tokenized in (
        (
            "vllm-inject-render-tokens-chat",
            "/v1/chat/completions",
            [
                ref.TokenizedRequest(
                    prompt_token_ids=[5, 6],
                    engine_prompt_token_ids=[7, 8],
                    tokenizer_source=ref.TokenizerSource.RENDER,
                    metadata={},
                )
            ],
        ),
        (
            "vllm-inject-render-tokens-completions",
            "/v1/completions",
            [
                ref.TokenizedRequest(
                    prompt_token_ids=[5, 6],
                    engine_prompt_token_ids=None,
                    tokenizer_source=ref.TokenizerSource.RENDER,
                    metadata={},
                )
            ],
        ),
    ):
        body = {"model": "glm", "kv_transfer_params": {"keep": True}}
        accepted = vllm.inject_render_prompt_tokens(body, api, tokenized)
        record(
            name,
            "vllm",
            "inject_render_prompt_tokens",
            chat_context,
            {"accepted": accepted, "body": body},
            {
                "api": api,
                "body": {"model": "glm", "kv_transfer_params": {"keep": True}},
                "requests": [
                    {
                        "prompt_token_ids": item.prompt_token_ids,
                        "engine_prompt_token_ids": item.engine_prompt_token_ids,
                        "tokenizer_source": "render",
                    }
                    for item in tokenized
                ],
            },
        )

    sglang_request = {
        "model": "glm",
        "messages": [{"role": "user", "content": "hello"}],
        "stream": True,
        "stream_options": {"include_usage": True},
        "max_tokens": 32,
        "max_completion_tokens": 16,
        "request_id": "wrong-engine-id",
        "rid": "client-request-id",
    }
    prefill_endpoint = ("prefill.local", 8998)
    decode_endpoint = ("2001:db8::1", 65535)
    prefill_context = _context(pd, endpoint=prefill_endpoint, peer=decode_endpoint)
    decode_context = _context(pd, endpoint=decode_endpoint, peer=prefill_endpoint)
    built = sglang.build_prefill_request(sglang_request, prefill_context)
    record(
        "sglang-prefill",
        "sglang",
        "build_prefill_request",
        prefill_context,
        {"api": built.api, "body": built.body},
        sglang_request,
    )
    built = sglang.build_decode_request(sglang_request, decode_context, None)
    record(
        "sglang-decode",
        "sglang",
        "build_decode_request",
        decode_context,
        {"api": built.api, "body": built.body},
        sglang_request,
    )
    abort = sglang.build_abort_request(prefill_context)
    record(
        "sglang-abort",
        "sglang",
        "build_abort_request",
        prefill_context,
        {"api": abort.api, "body": abort.body},
        {},
    )

    # Response parsing (handoff metadata).
    for name, engine, response, expected in (
        (
            "vllm-prefill-response-ok",
            "vllm",
            {
                "kv_transfer_params": {
                    "do_remote_prefill": True,
                    "remote_host": "10.0.0.1",
                    "connector_private": {"blocks": [1, 2]},
                },
                "usage": {"prompt_tokens": 8, "details": {"cached_tokens": 4}},
            },
            None,
        ),
        ("vllm-prefill-response-missing", "vllm", {}, {"error": "Missing kv_transfer_params"}),
        (
            "vllm-prefill-response-false",
            "vllm",
            {"kv_transfer_params": {"do_remote_prefill": False}},
            {"error": "do_remote_prefill must be true"},
        ),
        (
            "sglang-prefill-response",
            "sglang",
            {"usage": {"prompt_tokens": 8, "details": {"cached_tokens": 4}}},
            None,
        ),
        ("sglang-prefill-response-invalid-usage", "sglang", {"usage": "invalid"}, None),
    ):
        adapter = vllm if engine == "vllm" else sglang
        entry = {"name": name, "engine": engine, "kind": "parse_prefill_response", "input": response}
        if expected is not None:
            try:
                adapter.parse_prefill_response(response)
            except pd.EngineProtocolError as error:
                entry["expected"] = {"error": error.message, "phase": error.phase, "engine_type": error.engine_type}
            else:
                raise AssertionError(f"{name} should fail")
        else:
            parsed = adapter.parse_prefill_response(response)
            entry["expected"] = {"handoff_ticket": parsed.handoff_ticket, "usage": parsed.usage}
        cases.append(entry)

    # Negative builders (typed errors at the API level).
    prefill_leg = {
        "phase": "prefill",
        "max_tokens": 1,
        "min_tokens": 1,
        "stream": False,
        "kv": prefill_kv,
    }
    decode_leg = {"phase": "decode", "max_tokens": None, "min_tokens": None, "stream": False, "kv": decode_kv}
    error_cases = []
    for name, payload, call in (
        (
            "sglang-missing-port",
            {"call": "build_prefill_request", "input": {}, "context": _context_document(_context(pd, endpoint=("prefill.local", None)))},
            lambda: sglang.build_prefill_request({}, _context(pd, endpoint=("prefill.local", None))),
        ),
        (
            "sglang-invalid-port",
            {"call": "build_prefill_request", "input": {}, "context": _context_document(_context(pd, endpoint=("prefill.local", 65536)))},
            lambda: sglang.build_prefill_request({}, _context(pd, endpoint=("prefill.local", 65536))),
        ),
        (
            "sglang-empty-host",
            {"call": "build_prefill_request", "input": {}, "context": _context_document(_context(pd, endpoint=("", 8998)))},
            lambda: sglang.build_prefill_request({}, _context(pd, endpoint=("", 8998))),
        ),
        (
            "sglang-missing-decode-peer",
            {"call": "build_decode_request", "input": {}, "context": _context_document(_context(pd))},
            lambda: sglang.build_decode_request({}, _context(pd), None),
        ),
        (
            "vllm-missing-handoff",
            {"call": "build_decode_request", "input": {}, "context": _context_document(_context(pd))},
            lambda: vllm.build_decode_request({}, _context(pd), None),
        ),
        (
            "vllm-tokenized-missing-sampling",
            {
                "call": "build_tokenized_request",
                "prompt_token_ids": [10],
                "metadata": {},
                "leg": prefill_leg,
                "context": _context_document(_context(pd)),
            },
            lambda: vllm.build_tokenized_request(
                [10],
                {},
                pd.EngineLegSpec(
                    context=_context(pd),
                    phase=pd.EnginePhase.PREFILL,
                    generation=pd.GenerationConstraint(max_tokens=1, min_tokens=1),
                    kv_transfer=pd.KVTransferDescriptor(prefill_kv),
                ),
            ),
        ),
        (
            "vllm-tokenized-invalid-extra-args",
            {
                "call": "build_tokenized_request",
                "prompt_token_ids": [10],
                "metadata": {"sampling_params": {"extra_args": []}},
                "leg": decode_leg,
                "context": _context_document(_context(pd)),
            },
            lambda: vllm.build_tokenized_request(
                [10],
                {"sampling_params": {"extra_args": []}},
                pd.EngineLegSpec(
                    context=_context(pd),
                    phase=pd.EnginePhase.DECODE,
                    kv_transfer=pd.KVTransferDescriptor(decode_kv),
                ),
            ),
        ),
    ):
        try:
            call()
        except pd.EngineProtocolError as error:
            error_cases.append(
                {
                    "name": name,
                    "engine": error.engine_type,
                    "kind": "engine_protocol_error",
                    "input": payload,
                    "expected": {"message": error.message, "phase": error.phase, "display": str(error)},
                }
            )
        else:
            raise AssertionError(f"{name} should fail")

    # Token-only decode validation.
    for name, response, valid in (
        ("vllm-decode-response-ok", {"choices": [{"token_ids": [1, 2, 0]}]}, True),
        ("vllm-decode-response-invalid-choices", {"choices": "invalid"}, False),
        ("vllm-decode-response-bool", {"choices": [{"token_ids": [1, True]}]}, False),
        ("vllm-decode-response-negative", {"choices": [{"token_ids": [-1]}]}, False),
    ):
        entry = {
            "name": name,
            "engine": "vllm",
            "kind": "validate_tokenized_decode_response",
            "input": response,
        }
        if valid:
            entry["expected"] = {"body": vllm.validate_tokenized_decode_response(response)}
        else:
            try:
                vllm.validate_tokenized_decode_response(response)
            except pd.EngineProtocolError as error:
                entry["expected"] = {"error": error.message}
            else:
                raise AssertionError(f"{name} should fail")
        cases.append(entry)

    return cases + error_cases


def _request_id_cases(ref) -> list[dict]:
    pd = ref.pd_protocol
    values = [
        "chatcmpl-abc",
        "cmpl-abc-0",
        "cmpl-abc-1",
        "cmpl-abc-12",
        "cmpl-abc-x",
        "generate-tokens-abc#p0",
        "generate-tokens-chatcmpl-abc",
        "raw-id",
        "  padded-id  ",
    ]
    return [{"input": value, "expected": pd.trim_vllm_engine_request_id(value)} for value in values]


# ---------------------------------------------------------------------------
# Stream transcript
# ---------------------------------------------------------------------------


def _stream_cases(ref) -> list[dict]:
    stream = ref.stream
    completion = ref.completion_to_chat
    cases = []

    def add(name, operation, original, *, client_return=False, request_id="req1", expected=True):
        chunk_json = stream.parse_stream_chunk_json(original)
        if chunk_json is None:
            result = stream.strip_stream_chunk_bytes_for_client(
                original, client_return_token_ids=client_return
            )
            cases.append(
                {
                    "name": name,
                    "operation": operation,
                    "client_return_token_ids": client_return,
                    "input": original.decode("utf-8", errors="replace"),
                    "parsed": None,
                    "expected_output": result.decode("utf-8", errors="replace") if expected else None,
                }
            )
            return
        cache = {}
        stream.update_token_id_cache(cache, chunk_json)
        if operation == "adapt_stream":
            state = {}
            completion.adapt_completion_stream_chunk_to_chat(chunk_json, req_id=request_id, stream_state=state)
            output = stream.encode_stream_chunk_bytes(original, chunk_json)
            cases.append(
                {
                    "name": name,
                    "operation": operation,
                    "request_id": request_id,
                    "input": original.decode("utf-8", errors="replace"),
                    "parsed": json.loads(json.dumps(chunk_json)),
                    "stream_state": state,
                    "expected_output": output.decode("utf-8"),
                }
            )
            return
        if operation == "adapt_nonstream":
            body = dict(chunk_json)
            completion.adapt_completion_nonstream_to_chat(body, req_id=request_id)
            cases.append(
                {
                    "name": name,
                    "operation": operation,
                    "request_id": request_id,
                    "input": original.decode("utf-8", errors="replace"),
                    "parsed": json.loads(json.dumps(body)),
                    "expected_output": None,
                }
            )
            return
        output = stream.strip_stream_chunk_bytes_for_client(original, client_return_token_ids=client_return)
        cases.append(
            {
                "name": name,
                "operation": operation,
                "client_return_token_ids": client_return,
                "input": original.decode("utf-8", errors="replace"),
                "parsed": json.loads(json.dumps(chunk_json)),
                "expected_cache": json.loads(json.dumps(cache)),
                "expected_output": output.decode("utf-8"),
            }
        )

    add(
        "strip-chat-token-ids",
        "strip_stream",
        b'data: {"id":"chatcmpl-1","object":"chat.completion.chunk","choices":[{"index":0,'
        b'"delta":{"content":"hi"},"token_ids":[1,2],"prompt_token_ids":[7],"stop_reason":"recomputed"}],'
        b'"prompt_token_ids":[9,9]}\n\n',
    )
    add(
        "strip-chat-keeps-requested-token-ids",
        "strip_stream",
        b'data: {"object":"chat.completion.chunk","choices":[{"index":0,"delta":{},"token_ids":[1],'
        b'"prompt_token_ids":[7],"stop_reason":"recomputed"}]}\n',
        client_return=True,
    )
    add(
        "strip-named-event-frame",
        "strip_stream",
        b"event: response.output_text.delta\ndata: "
        b'{"object":"response.output_text.delta","choices":[{"index":0,"delta":{"content":"x"},'
        b'"token_ids":[3]}]}\n\n',
    )
    add(
        "strip-raw-json-line",
        "strip_stream",
        b'{"object":"chat.completion.chunk","choices":[{"index":0,"delta":{"content":"y"},'
        b'"prompt_token_ids":[4]}]}\r\n',
    )
    add("strip-done-terminator", "strip_stream", b"data: [DONE]\n\n")
    add("strip-invalid-json", "strip_stream", b"data:  not-json\n\n")
    add(
        "strip-completion-chunk",
        "strip_stream",
        b'data: {"object":"text_completion","id":"cmpl-1","choices":[{"index":0,"text":"Hi",'
        b'"token_ids":[11],"finish_reason":"stop"}],"prompt_token_ids":[3,4]}\n\n',
    )
    add(
        "adapt-completion-chunk",
        "adapt_stream",
        b'data: {"object":"text_completion","id":"cmpl-old","choices":[{"index":0,"text":"Hi",'
        b'"finish_reason":null,"prompt_token_ids":[1,2]}]}\n\n',
        request_id="req1",
    )
    add(
        "adapt-completion-chunk-logprobs",
        "adapt_stream",
        b'data: {"object":"text_completion","id":"cmpl-1","choices":[{"index":0,"text":"Hi",'
        b'"logprobs":{"token_logprobs":[-0.1,-0.2],"top_logprobs":[{"token_id:101":-0.1,'
        b'"token_id:102":-0.5},{"token_id:103":-0.2,"token_id:104":-0.6}]}}]}\n\n',
        request_id="req2",
    )
    add(
        "adapt-completion-nonstream",
        "adapt_nonstream",
        b'{"object":"text_completion","id":"cmpl-x","choices":[{"index":0,"text":"Hello",'
        b'"finish_reason":"stop","prompt_token_ids":[9,8],"token_ids":[1],"logprobs":'
        b'{"token_logprobs":[-0.7]}}]}',
        request_id="rid",
    )

    cache_cases = []
    for name, chunk, expected_cache in (
        (
            "cache-chat-content",
            {
                "choices": [
                    {
                        "index": 0,
                        "delta": {"content": "hello"},
                        "token_ids": [1, 2],
                    }
                ]
            },
            {
                "cached_output_token_ids": [1, 2],
                "cached_output_text_chunks": ["hello"],
            },
        ),
        (
            "cache-root-prompt",
            {
                "prompt_token_ids": [7, 8],
                "choices": [{"index": 0, "delta": {"content": ""}, "token_ids": [3]}],
            },
            {
                "cached_prompt_token_ids": [7, 8],
                "cached_output_token_ids": [3],
            },
        ),
        (
            "cache-completion-choice-prompt-fallback",
            {
                "choices": [
                    {"index": 0, "text": "abc", "prompt_token_ids": [5], "token_ids": [9, 10]}
                ]
            },
            {
                "cached_prompt_token_ids": [5],
                "cached_output_token_ids": [9, 10],
                "cached_output_text_chunks": ["abc"],
            },
        ),
    ):
        request_info = {}
        stream.update_token_id_cache(request_info, chunk)
        cache_cases.append(
            {
                "name": name,
                "input": json.dumps(chunk, separators=(",", ":"), ensure_ascii=False),
                "expected_cache": request_info,
            }
        )

    return cases + cache_cases


# ---------------------------------------------------------------------------
# Error matrix
# ---------------------------------------------------------------------------


def _error_objects(ref) -> list[tuple[str, object]]:
    from motor.common.utils import error as cancel_error

    httpx = sys.modules["httpx"]
    upstream = ref.upstream_error
    fastapi = sys.modules["fastapi"]
    errors = [
        (
            "upstream-complete",
            upstream.UpstreamHTTPError(
                status_code=400,
                body=b'{"error": {"message": "bad input", "type": "BadRequestError", "code": 400}}',
                headers={"retry-after": "7", "content-type": "application/json"},
                phase="non-stream",
                truncated=False,
            ),
        ),
        (
            "upstream-truncated",
            upstream.UpstreamHTTPError(
                status_code=500,
                body=b'{"error": {"message": "partial',
                headers={"content-type": "application/json"},
                phase="non-stream",
                truncated=True,
            ),
        ),
        ("transport-connect", httpx.ConnectError("connection refused")),
        ("transport-read-timeout", httpx.ReadTimeout("read timeout")),
        (
            "http-exception",
            fastapi.HTTPException(status_code=429, detail="engine busy", headers={"Retry-After": "5"}),
        ),
        ("timeout", TimeoutError("Streaming request timed out after 30 seconds")),
        ("cancelled-infer-timeout", cancel_error.RequestCancelledError("Infer timeout")),
        ("cancelled-other", cancel_error.RequestCancelledError("Client disconnected")),
        ("value-error", ValueError("/srv/secret/config.json failed")),
    ]
    status_error = httpx.HTTPStatusError(
        "unexpected 418",
        response=types.SimpleNamespace(status_code=418),
    )
    errors.append(("http-status-error", status_error))
    return errors


async def _precommit(ref, error) -> dict:
    stream_response = ref.stream_response
    upstream = ref.upstream_error
    forwarded_body = (
        isinstance(error, upstream.UpstreamHTTPError) and bool(error.body) and not error.truncated
    )

    async def empty_iterator():
        if False:  # pragma: no cover - never iterated
            yield b""

    controller = stream_response.StreamCommitController.requiring({"engine"})
    response = stream_response.CommitAwareStreamingResponse(empty_iterator(), controller)
    messages = []

    async def send(message):
        messages.append(message)

    async def receive():
        return {"type": "http.request"}

    await response._send_precommit_error({"type": "http"}, receive, send, error)
    start = next(message for message in messages if message["type"] == "http.response.start")
    body = next(message for message in messages if message["type"] == "http.response.body")
    headers = {
        name.decode(): value.decode()
        for name, value in start["headers"]
        if forwarded_body
        or not (name.decode().lower() == "content-type" and value.decode() == "application/json")
    }
    return {
        "status_code": start["status"],
        "headers": headers,
        "body": body["body"].decode("utf-8"),
    }


def _error_cases(ref) -> dict:
    upstream = ref.upstream_error
    cases = []
    for name, error in _error_objects(ref):
        entry = {"name": name, "error": _describe_error(error)}
        entry["precommit"] = asyncio.run(_precommit(ref, error))
        entry["committed_chunk"] = ref.stream_response.CommitAwareStreamingResponse._committed_error_chunk(
            error
        ).decode("utf-8")
        entry["retryable"] = upstream.is_retryable_upstream_error(error)
        entry["cb_reportable"] = upstream.is_cb_reportable_failure(error)
        if isinstance(error, upstream.UpstreamHTTPError):
            entry["message"] = str(error)
        entry["infer_timeout"] = (
            type(error).__name__ == "RequestCancelledError" and error.reason == "Infer timeout"
        )
        cases.append(entry)

    sanitize_cases = [
        {"input": "/srv/secret/config.json failed", "expected": ref.sanitize_error_message("/srv/secret/config.json failed")},
        {"input": 'File "/tmp/app.py", line 42, in <module>', "expected": ref.sanitize_error_message('File "/tmp/app.py", line 42, in <module>')},
        {"input": "Traceback (most recent call last):\n  boom", "expected": ref.sanitize_error_message("Traceback (most recent call last):\n  boom")},
        {"input": "   ", "expected": ref.sanitize_error_message("   ")},
        {"input": "x" * 250, "expected": ref.sanitize_error_message("x" * 250)},
        {"input": "C:\\Users\\app\\main.py failed", "expected": ref.sanitize_error_message("C:\\Users\\app\\main.py failed")},
    ]
    return {"cases": cases, "sanitize": sanitize_cases}


def _describe_error(error) -> dict:
    httpx = sys.modules["httpx"]
    upstream_name = type(error).__module__
    del upstream_name
    if type(error).__name__ == "UpstreamHTTPError":
        return {
            "kind": "upstream",
            "status_code": error.status_code,
            "body": error.body.decode("utf-8", errors="replace"),
            "headers": dict(error.headers),
            "phase": error.phase,
            "truncated": error.truncated,
        }
    if isinstance(error, httpx.RequestError) and not isinstance(error, httpx.HTTPStatusError):
        return {"kind": "transport", "type": type(error).__name__, "message": str(error)}
    if type(error).__name__ == "HTTPException":
        return {
            "kind": "http_exception",
            "status_code": error.status_code,
            "detail": error.detail,
            "headers": dict(error.headers or {}),
        }
    if type(error).__name__ == "HTTPStatusError":
        return {
            "kind": "http_status_error",
            "status_code": error.response.status_code,
            "message": str(error),
        }
    if type(error).__name__ == "RequestCancelledError":
        return {"kind": "cancelled", "reason": error.reason}
    if isinstance(error, TimeoutError):
        return {"kind": "timeout", "message": str(error)}
    return {"kind": "other", "type": type(error).__name__, "message": str(error)}


# ---------------------------------------------------------------------------
# Render / Derender golden (p14 batch 2)
# ---------------------------------------------------------------------------


def _install_render_stubs() -> None:
    """Provide the config value objects used by render modules.

    Only configuration *shape* is stubbed (the frozen reference imports plain
    dataclasses from `motor.config.coordinator`); every render/derender decision
    below is executed by the reference code itself.
    """
    from dataclasses import dataclass, field as dataclass_field

    module = types.ModuleType("motor.config.coordinator")
    module.CONTEXT_BUDGET_OFF = "off"
    module.CONTEXT_BUDGET_ON = "on"

    @dataclass
    class RenderEndpointConfig:
        host: str = "127.0.0.1"
        port: int = 8100

    @dataclass
    class RenderConfig:
        enable: bool = False
        enable_token_only_decode: bool = False
        endpoint: RenderEndpointConfig = dataclass_field(default_factory=RenderEndpointConfig)
        timeout_ms: int = 5000
        image_name: str = ""
        launch_args: dict = dataclass_field(default_factory=dict)

    @dataclass
    class TokenObfuscationConfig:
        enable: bool = False
        model_path: str = ""
        vocab_size: int = 0
        token_white_list: tuple = ()
        seed_content: str = ""

    @dataclass
    class ImageObfuscationConfig:
        enable: bool = False
        model_path: str = ""
        patch_size: int = 0
        merge_size: int = 0
        temporal_patch_size: int = 0
        longest_edge: int = 0
        shortest_edge: int = 0

    module.RenderEndpointConfig = RenderEndpointConfig
    module.RenderConfig = RenderConfig
    module.TokenObfuscationConfig = TokenObfuscationConfig
    module.ImageObfuscationConfig = ImageObfuscationConfig
    module.IMAGE_OBFUSCATION_GEOMETRY_FIELDS = (
        "patch_size",
        "merge_size",
        "temporal_patch_size",
        "longest_edge",
        "shortest_edge",
    )
    sys.modules["motor.config.coordinator"] = module


def _load_render_modules(ref) -> types.SimpleNamespace:
    del ref
    _install_render_stubs()
    from motor.coordinator.render import (
        api_spec,
        models,
        response,
        streaming_response,
        tokenization_service,
        vllm_render_client,
    )
    from motor.coordinator.router import token_only

    return types.SimpleNamespace(
        api_spec=api_spec,
        models=models,
        response=response,
        streaming=streaming_response,
        tokenization=tokenization_service,
        vllm=vllm_render_client,
        token_only=token_only,
    )


def _body_text(body) -> str:
    if isinstance(body, (dict, list)):
        return json.dumps(body, separators=(",", ":"), ensure_ascii=False)
    if isinstance(body, bytes):
        return body.decode("utf-8", errors="replace")
    return body


def _script_document(response) -> dict | None:
    if response is None:
        return None
    if "raise" in response:
        return {"raise": response["raise"]}
    return {"status": response.get("status", 200), "body": _body_text(response.get("body", b""))}


def _info_document(info) -> dict:
    return {
        "api": info.api,
        "request": deepcopy(info.req_data),
        "requests": _tokenized_document(info.tokenized_requests),
        "obfuscator": info._token_obfuscation_service is not None,
    }


class _FakeHttpResponse:
    def __init__(self, status_code=200, body=b""):
        if isinstance(body, (dict, list)):
            body = json.dumps(body, separators=(",", ":"), ensure_ascii=False).encode()
        elif isinstance(body, str):
            body = body.encode("utf-8")
        self.status_code = status_code
        self._body = body

    @property
    def is_success(self):
        return 200 <= self.status_code < 300

    @property
    def text(self):
        return self._body.decode("utf-8", errors="replace")

    def json(self):
        return json.loads(self._body)


class _FakeHttp:
    def __init__(self):
        self.responses = []
        self.calls = []

    def push(self, response):
        self.responses.append(response)

    async def post(self, path, json=None, timeout=None):
        self.calls.append({"method": "post", "path": path, "body": deepcopy(json)})
        item = self.responses.pop(0)
        if isinstance(item, BaseException):
            raise item
        return item

    async def get(self, path, timeout=None):
        self.calls.append({"method": "get", "path": path})
        item = self.responses.pop(0)
        if isinstance(item, BaseException):
            raise item
        return item


def _exception(httpx, name: str) -> BaseException:
    if name in {"ConnectError", "ReadTimeout", "ReadError", "RemoteProtocolError"}:
        return getattr(httpx, name)(name)
    raise AssertionError(f"unknown transport exception {name}")


def _tokenized_document(requests) -> list[dict] | None:
    if requests is None:
        return None
    return [
        {
            "prompt_token_ids": list(item.prompt_token_ids),
            "engine_prompt_token_ids": (
                list(item.engine_prompt_token_ids) if item.engine_prompt_token_ids is not None else None
            ),
            "tokenizer_source": item.tokenizer_source.value,
            "metadata": deepcopy(item.metadata),
        }
        for item in requests
    ]


def _render_error_document(error) -> dict:
    document = {"kind": "error", "error": type(error).__name__, "message": str(error)}
    status_code = getattr(error, "status_code", None)
    if status_code is not None:
        document["status_code"] = status_code
    detail = getattr(error, "detail", None)
    if detail is not None:
        document["detail"] = detail
    return document


def _http_exception_document(error) -> dict:
    return {
        "kind": "http_exception",
        "status_code": error.status_code,
        "detail": deepcopy(error.detail),
    }


async def _client_call(client, step):
    operation = step["op"]
    if operation == "render":
        return await client.render(step["api"], step["request"])
    if operation == "derender":
        return await client.derender(step["api"], step["request"])
    if operation == "streaming":
        return await client.derender_stream_chunk(step["api"], step["request"])
    if operation == "health":
        return await client.health()
    raise AssertionError(f"unknown operation {operation}")


def _client_value(render, value) -> dict:
    if isinstance(value, list):
        return {"kind": "ok", "tokenized": _tokenized_document(value)}
    if isinstance(value, render.models.DerenderedStreamChunk):
        return {
            "kind": "ok",
            "chunk": deepcopy(value.chunk),
            "stream_state": deepcopy(value.stream_state),
        }
    return {"kind": "ok", "value": deepcopy(value)}


def _render_client_cases(render) -> list[dict]:
    vllm = render.vllm
    httpx = sys.modules["httpx"]
    clock = {"now": 0.0}
    original_time = vllm.time
    vllm.time = types.SimpleNamespace(monotonic=lambda: clock["now"])

    cases = []

    def run_case(name, steps):
        fake = _FakeHttp()
        client = vllm.VLLMRenderClient(
            vllm.RenderConfig(enable=True, timeout_ms=5000), http_client=fake
        )
        clock["now"] = 0.0
        recorded = []
        for step in steps:
            if step.get("advance_ms"):
                clock["now"] += step["advance_ms"] / 1000
            response = step.get("response")
            if response is not None:
                if "raise" in response:
                    fake.push(_exception(httpx, response["raise"]))
                else:
                    fake.push(
                        _FakeHttpResponse(
                            response.get("status", 200), response.get("body", b"")
                        )
                    )
            try:
                value = asyncio.run(_client_call(client, step))
            except Exception as error:  # noqa: BLE001 - reference error classes
                expected = _render_error_document(error)
            else:
                expected = _client_value(render, value)
            recorded.append(
                {
                    "op": step["op"],
                    "api": step.get("api"),
                    "advance_ms": step.get("advance_ms", 0),
                    "request": deepcopy(step.get("request")),
                    "response": _script_document(step.get("response")),
                    "expected": expected,
                    "circuit_open": (
                        client._circuit_open_until > 0
                        and clock["now"] < client._circuit_open_until
                    ),
                    "probe_in_flight": client._circuit_probe_in_flight,
                }
            )
        cases.append({"name": name, "steps": recorded})

    request = {"model": "glm", "messages": [{"role": "user", "content": "hi"}]}
    run_case(
        "render-success",
        [
            {
                "op": "render",
                "api": "/v1/chat/completions",
                "request": request,
                "response": {
                    "status": 200,
                    "body": [
                        {"token_ids": [1, 2], "sampling_params": {"temperature": 0.1}},
                        {"token_ids": [3], "sampling_params": {}, "features": {"a": 1}},
                    ],
                },
            }
        ],
    )
    run_case(
        "render-single-object",
        [
            {
                "op": "render",
                "api": "v1/completions",
                "request": {"prompt": "hi"},
                "response": {"status": 200, "body": {"token_ids": [4], "sampling_params": {}}},
            }
        ],
    )
    run_case(
        "render-empty",
        [
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"status": 200, "body": []},
            }
        ],
    )
    run_case(
        "render-invalid-sampling-params",
        [
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"status": 200, "body": [{"token_ids": [1], "sampling_params": []}]},
            }
        ],
    )
    run_case(
        "render-invalid-token-ids",
        [
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"status": 200, "body": [{"token_ids": [], "sampling_params": {}}]},
            }
        ],
    )
    run_case(
        "render-item-not-object",
        [
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"status": 200, "body": [1]},
            }
        ],
    )
    run_case(
        "render-invalid-json",
        [
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"status": 200, "body": b"not-json"},
            }
        ],
    )
    run_case(
        "render-scalar-payload",
        [
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"status": 200, "body": '"x"'},
            }
        ],
    )
    run_case(
        "status-400-detail",
        [
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"status": 400, "body": {"detail": "bad input"}},
            }
        ],
    )
    run_case(
        "status-422-error-object",
        [
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {
                    "status": 422,
                    "body": {"error": {"message": "invalid", "type": "ValidationError", "code": 422}},
                },
            }
        ],
    )
    run_case(
        "status-404-structured",
        [
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"status": 404, "body": {"error": {"message": "no route"}}},
            }
        ],
    )
    run_case(
        "status-404-plain",
        [
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"status": 404, "body": {"detail": "not found"}},
            }
        ],
    )
    run_case(
        "status-501",
        [
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"status": 501, "body": b"unsupported"},
            }
        ],
    )
    run_case(
        "status-500-opens-circuit",
        [
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"status": 500, "body": b"boom"},
            }
        ],
    )
    run_case(
        "timeout-opens-circuit",
        [
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"raise": "ReadTimeout"},
            }
        ],
    )
    run_case(
        "connect-error",
        [
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"raise": "ConnectError"},
            }
        ],
    )
    run_case(
        "circuit-skip-and-recover",
        [
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"status": 500, "body": b"boom"},
            },
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": None,
            },
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"status": 200, "body": [{"token_ids": [10], "sampling_params": {}}]},
                "advance_ms": 5000,
            },
            {
                "op": "render",
                "api": "v1/chat/completions",
                "request": request,
                "response": {"status": 200, "body": [{"token_ids": [11], "sampling_params": {}}]},
            },
        ],
    )
    run_case(
        "health",
        [
            {"op": "health", "response": {"status": 200, "body": {}}},
            {"op": "health", "response": {"status": 500, "body": b"down"}},
            {"op": "health", "advance_ms": 5000, "response": {"status": 200, "body": {}}},
        ],
    )
    run_case(
        "derender-invalid-choices",
        [
            {
                "op": "derender",
                "api": "v1/chat/completions",
                "request": {"stream": False},
                "response": {"status": 200, "body": {}},
            }
        ],
    )
    run_case(
        "streaming-chunk-ok",
        [
            {
                "op": "streaming",
                "api": "v1/chat/completions",
                "request": {"generate_chunk": {}},
                "response": {
                    "status": 200,
                    "body": {
                        "chunk": {"choices": [{"index": 0, "delta": {"content": "hi"}}]},
                        "stream_state": {"cursor": 1},
                    },
                },
            }
        ],
    )
    run_case(
        "streaming-chunk-invalid",
        [
            {
                "op": "streaming",
                "api": "v1/chat/completions",
                "request": {"generate_chunk": {}},
                "response": {"status": 200, "body": {"chunk": {}, "stream_state": None}},
            }
        ],
    )
    run_case(
        "streaming-transport-error-opens-circuit",
        [
            {
                "op": "streaming",
                "api": "v1/chat/completions",
                "request": {"generate_chunk": {}},
                "response": {"raise": "ReadError"},
            }
        ],
    )
    run_case(
        "unsupported-apis",
        [
            {"op": "render", "api": "v1/unknown", "request": request, "response": None},
            {"op": "derender", "api": "v1/unknown", "request": {}, "response": None},
        ],
    )

    vllm.time = original_time
    return cases


class _RecordingRenderClient:
    def __init__(self, result=None, error=None):
        self.result = result
        self.error = error
        self.calls = []

    async def render(self, api, request):
        self.calls.append({"api": api, "request": deepcopy(request)})
        if self.error is not None:
            raise self.error
        return self.result


class _FakeLocalTokenizer:
    def __init__(self, chat=None, encode=None, chat_error=None, encode_error=None):
        self.chat_result = list(chat) if chat is not None else [1, 2, 3]
        self.encode_result = list(encode) if encode is not None else [4, 5]
        self.chat_error = chat_error
        self.encode_error = encode_error
        self.calls = []

    def apply_chat_template(self, messages, tools=None, req_data=None):
        self.calls.append(
            {"op": "chat", "messages": deepcopy(messages), "tools": deepcopy(tools)}
        )
        if self.chat_error is not None:
            raise self.chat_error
        return list(self.chat_result)

    def encode(self, prompt):
        self.calls.append({"op": "encode", "prompt": prompt})
        if self.encode_error is not None:
            raise self.encode_error
        return list(self.encode_result)


class _FakeTokenObfuscator:
    def obfuscate(self, token_ids):
        return [token_id + 100 for token_id in token_ids]

    def deobfuscate(self, token_ids):
        return [token_id - 100 for token_id in token_ids]

    def deobfuscate_generate_responses(self, responses):
        restored = deepcopy(responses)
        for response in restored:
            for choice in response.get("choices") or []:
                if isinstance(choice.get("token_ids"), list):
                    choice["token_ids"] = [token_id - 100 for token_id in choice["token_ids"]]
        return restored


class _FakeImageObfuscator:
    def __init__(self):
        self.calls = 0

    def obfuscate_render_features(self, features):
        self.calls += 1
        kwargs_data = features.get("kwargs_data")
        count = len(kwargs_data) if isinstance(kwargs_data, dict) else 0
        features["obfuscated"] = True
        return count


def _render_tokenized(render, token_ids, metadata=None):
    return render.models.TokenizedRequest(
        prompt_token_ids=list(token_ids),
        tokenizer_source=render.models.TokenizerSource.RENDER,
        metadata=deepcopy(metadata) if metadata is not None else {},
    )


def _tokenization_entry(render, name, *, request, api="v1/chat/completions", enable=True,
                        budget="off", render_result=None, render_error=None,
                        client_present=True, token_obfuscator=None, image_obfuscator=None,
                        local=None):
    local = local or _FakeLocalTokenizer()
    client = _RecordingRenderClient(result=render_result, error=render_error)
    service = render.tokenization.TokenizationService(
        render.vllm.RenderConfig(enable=enable, timeout_ms=5000),
        client if client_present else None,
        local,
        context_budget_mode=budget,
        obfuscation_service=token_obfuscator,
        image_obfuscation_service=image_obfuscator,
    )
    request_data = deepcopy(request)
    render_setup = _tokenized_document(render_result)
    entry = {
        "name": name,
        "api": api,
        "enable": enable,
        "context_budget": budget,
        "request": deepcopy(request),
    }
    try:
        result = asyncio.run(service.tokenize("req-1", api, request_data))
    except sys.modules["fastapi"].HTTPException as error:
        entry["expected"] = _http_exception_document(error)
    except Exception as error:  # noqa: BLE001 - reference error classes
        entry["expected"] = _render_error_document(error)
    else:
        entry["expected"] = {
            "kind": "ok",
            "tokenized": _tokenized_document(result) if result else None,
        }
    entry["setup"] = {
        "render_client_present": client_present,
        "render_result": render_setup,
        "render_error": _render_error_document(render_error) if render_error is not None else None,
        "obfuscation": token_obfuscator is not None,
        "image_obfuscation": image_obfuscator is not None,
        "local": {
            "chat_result": list(local.chat_result),
            "encode_result": list(local.encode_result),
            "chat_error": type(local.chat_error).__name__ if local.chat_error else None,
            "encode_error": type(local.encode_error).__name__ if local.encode_error else None,
        },
    }
    entry["render_calls"] = client.calls
    entry["local_calls"] = local.calls
    entry["request_after"] = request_data
    return entry


def _tokenization_cases(render) -> list[dict]:
    chat_request = {
        "model": "glm",
        "messages": [{"role": "user", "content": "hi"}],
        "thinking": {"type": "enabled"},
        "max_completion_tokens": 10,
    }
    render_result = [
        _render_tokenized(
            render,
            [11, 12],
            metadata={
                "sampling_params": {"max_tokens": 8},
                "features": {"kwargs_data": {"a": 1, "b": 2}},
            },
        )
    ]
    cases = [
        _tokenization_entry(
            render,
            "render-chat-defaults-and-budget",
            request=chat_request,
            budget="on",
            render_result=render_result,
            token_obfuscator=_FakeTokenObfuscator(),
            image_obfuscator=_FakeImageObfuscator(),
        ),
        _tokenization_entry(
            render,
            "render-completions-budget",
            request={"model": "glm", "prompt": "hi", "max_tokens": 5},
            api="v1/completions",
            budget="on",
            render_result=[_render_tokenized(render, [21], {"sampling_params": {}})],
        ),
        _tokenization_entry(
            render,
            "render-disabled-local-chat",
            request={"messages": [{"role": "user", "content": "hi"}], "tools": [{"type": "function"}]},
            enable=False,
            client_present=False,
        ),
        _tokenization_entry(
            render,
            "render-unavailable-fallback-local",
            request=chat_request,
            render_error=render.vllm.RenderUnavailableError("down"),
        ),
        _tokenization_entry(
            render,
            "render-unavailable-token-obfuscation",
            request=chat_request,
            render_error=render.vllm.RenderUnavailableError("down"),
            token_obfuscator=_FakeTokenObfuscator(),
        ),
        _tokenization_entry(
            render,
            "render-unavailable-image-obfuscation",
            request=chat_request,
            render_error=render.vllm.RenderUnavailableError("down"),
            image_obfuscator=_FakeImageObfuscator(),
        ),
        _tokenization_entry(
            render,
            "render-client-missing-fallback-local",
            request=chat_request,
            client_present=False,
        ),
        _tokenization_entry(
            render,
            "render-request-error",
            request=chat_request,
            render_error=render.vllm.RenderRequestError("Render", 422, {"detail": "bad"}),
        ),
        _tokenization_entry(
            render,
            "local-prompt-array-ints",
            request={"prompt": [3, 4]},
            api="v1/completions",
            enable=False,
            client_present=False,
        ),
        _tokenization_entry(
            render,
            "local-prompt-array-mixed",
            request={"prompt": ["hello", [7, 8]]},
            api="v1/completions",
            enable=False,
            client_present=False,
        ),
        _tokenization_entry(
            render,
            "local-prompt-array-invalid",
            request={"prompt": [{"x": 1}]},
            api="v1/completions",
            enable=False,
            client_present=False,
        ),
        _tokenization_entry(
            render,
            "local-empty-encode",
            request={"prompt": "hi"},
            api="v1/completions",
            enable=False,
            client_present=False,
            local=_FakeLocalTokenizer(encode=[]),
        ),
        _tokenization_entry(
            render,
            "local-encode-error",
            request={"prompt": "hi"},
            api="v1/completions",
            enable=False,
            client_present=False,
            local=_FakeLocalTokenizer(encode_error=RuntimeError("boom")),
        ),
    ]
    return cases


def _sync_sampling_cases(render) -> list[dict]:
    cases = []
    for name, request, obfuscation, sampling in (
        (
            "sync-chat-uses-max-completion-tokens",
            {"messages": [{"role": "user", "content": "hi"}], "max_completion_tokens": 7, "max_tokens": 3},
            None,
            {"max_tokens": 5},
        ),
        (
            "sync-completions-uses-max-tokens",
            {"prompt": "hi", "max_completion_tokens": 7, "max_tokens": 3},
            None,
            {"max_tokens": 5},
        ),
        (
            "sync-obfuscated-thinking-forces-greedy",
            {"messages": [], "thinking": {"type": "enabled"}},
            _FakeTokenObfuscator(),
            {"max_tokens": 5},
        ),
        (
            "sync-obfuscated-thinking-keeps-temperature",
            {"messages": [], "thinking": {"type": "enabled"}, "temperature": 0.7},
            _FakeTokenObfuscator(),
            {"max_tokens": 5},
        ),
        (
            "sync-thinking-disabled",
            {"messages": [], "reasoning_effort": "none"},
            _FakeTokenObfuscator(),
            {"max_tokens": 5},
        ),
    ):
        service = render.tokenization.TokenizationService(
            render.vllm.RenderConfig(enable=False, timeout_ms=5000),
            None,
            _FakeLocalTokenizer(),
            context_budget_mode="off",
            obfuscation_service=obfuscation,
        )
        results = [
            _render_tokenized(render, [1, 2], {"sampling_params": deepcopy(sampling)})
        ]
        service.sync_sampling_params(deepcopy(request), results)
        cases.append(
            {
                "name": name,
                "request": deepcopy(request),
                "obfuscation": obfuscation is not None,
                "sampling_params": deepcopy(sampling),
                "expected": _tokenized_document(results),
            }
        )
    return cases


class _Info:
    """Request view the reference token-only helpers expect (attributes + one method)."""

    def __init__(self, api, request, requests, req_id="req-1", obfuscator=None):
        self.api = api
        self.req_data = request
        self.tokenized_requests = requests
        self.req_id = req_id
        self._token_obfuscation_service = obfuscator

    def effective_entry_api(self):
        return self.api


class _RetryPlan:
    """Stand-in for the rescheduler's `RetryRequestPlan` (TYPE_CHECKING import)."""

    def __init__(self, cached_output_tokens, prompt_token_ids):
        self.cached_output_tokens = cached_output_tokens
        self.prompt_token_ids = prompt_token_ids


class _TokenOnlyInfo:
    """Duck-typed equivalent of the Rust `TokenOnlyRequestInfo` fixture view."""

    def __init__(self, api, request, requests, req_id="req-1", obfuscator=None):
        self.api = api
        self.req_data = request
        self.tokenized_requests = requests
        self.req_id = req_id
        self._token_obfuscation_service = obfuscator

    def effective_entry_api(self):
        return self.api


def _token_only_cases(ref, render) -> dict:
    token_only = render.token_only
    models = render.models
    cases = []

    def info(api, request, requests, obfuscator=None):
        return _Info(api, request, requests, obfuscator=obfuscator)

    def selection_case(name, info_value, present, allow_streaming, require):
        requests = token_only.select_token_only_requests(
            info_value,
            present,
            allow_streaming=allow_streaming,
            require_render_client=require,
        )
        cases.append(
            {
                "name": name,
                "info": _info_document(info_value),
                "render_client_present": present,
                "allow_streaming": allow_streaming,
                "require_render_client": require,
                "expected": _tokenized_document(requests),
            }
        )

    render_one = [_render_tokenized(render, [5, 6], {"sampling_params": {"max_tokens": 10}})]
    render_two = [
        _render_tokenized(render, [5, 6], {"sampling_params": {"max_tokens": 10}}),
        _render_tokenized(render, [7], {"sampling_params": {"max_tokens": 4}}),
    ]
    local_one = [
        models.TokenizedRequest(
            prompt_token_ids=[5, 6],
            tokenizer_source=models.TokenizerSource.LOCAL,
            metadata={},
        )
    ]
    selection_case(
        "select-chat-single",
        info("/v1/chat/completions", {"stream": False}, render_one),
        True,
        False,
        True,
    )
    selection_case(
        "select-chat-stream-disallowed",
        info("/v1/chat/completions", {"stream": True}, render_one),
        True,
        False,
        True,
    )
    selection_case(
        "select-chat-batch-rejected",
        info("/v1/chat/completions", {}, render_two),
        True,
        False,
        True,
    )
    selection_case(
        "select-completions-batch",
        info("/v1/completions", {}, render_two),
        True,
        True,
        True,
    )
    selection_case(
        "select-local-source-rejected",
        info("/v1/chat/completions", {}, local_one),
        True,
        True,
        True,
    )
    selection_case(
        "select-unknown-api",
        info("/v1/unknown", {}, render_one),
        True,
        True,
        True,
    )
    selection_case(
        "select-without-required-client",
        info("/v1/chat/completions", {}, render_one),
        False,
        True,
        False,
    )

    retry_cases = []
    for name, request_metadata, cached, obfuscator in (
        ("retry-reduces-output-budget", {"sampling_params": {"max_tokens": 10}}, 3, None),
        ("retry-clamps-to-one", {"sampling_params": {"max_tokens": 1}}, 5, None),
        ("retry-ignores-invalid-max-tokens", {"sampling_params": {"max_tokens": "abc"}}, 2, None),
        (
            "retry-obfuscates-replay-prompt",
            {"sampling_params": {"max_tokens": 8}},
            2,
            _FakeTokenObfuscator(),
        ),
    ):
        requests = [_render_tokenized(render, [5, 6], request_metadata)]
        info_value = info("/v1/chat/completions", {}, requests, obfuscator)
        plan = _RetryPlan(cached_output_tokens=cached, prompt_token_ids=[9, 10])
        result = token_only.token_only_requests_for_attempt(
            info_value,
            True,
            allow_streaming=False,
            retry_plan=plan,
            require_render_client=True,
        )
        retry_cases.append(
            {
                "name": name,
                "info": _info_document(info_value),
                "cached_output_tokens": cached,
                "prompt_token_ids": [9, 10],
                "expected": _tokenized_document(result),
            }
        )
    batch_info = info("/v1/completions", {}, render_two)
    retry_cases.append(
        {
            "name": "retry-batch-rejected",
            "info": _info_document(batch_info),
            "cached_output_tokens": 1,
            "prompt_token_ids": [9],
            "expected": _tokenized_document(
                token_only.token_only_requests_for_attempt(
                    info("/v1/completions", {}, render_two),
                    True,
                    allow_streaming=True,
                    retry_plan=_RetryPlan(cached_output_tokens=1, prompt_token_ids=[9]),
                    require_render_client=True,
                )
            ),
        }
    )

    id_cases = [
        {
            "request_id": "rid",
            "prompt_index": prompt_index,
            "attempt_seq": attempt_seq,
            "generation": generation,
            "expected": token_only.token_only_request_id(
                "rid",
                prompt_index=prompt_index,
                attempt_seq=attempt_seq,
                generation=generation,
            ),
        }
        for prompt_index in (None, 0, 3)
        for attempt_seq in (None, 2)
        for generation in (None, 1)
    ]
    parse_values = []
    for value in (
        "plain-id",
        "rid#a2#g1#p3",
        "rid#p0#p1",
        "rid#p",
        "rid#p1#g2#a3",
        "  padded-id  ",
        "x#a12#g0#p7",
    ):
        body, attempt_seq, generation, prompt_index = token_only.parse_token_only_request_id(value)
        parse_values.append(
            {
                "input": value,
                "expected": {
                    "request_id": body,
                    "attempt_seq": attempt_seq,
                    "generation": generation,
                    "prompt_index": prompt_index,
                },
            }
        )

    called = []
    callbacks = token_only.build_response_ready_callbacks(3, lambda: called.append(True))
    ready = []
    for mark in (0, 2, 1, 1):
        before = len(called)
        callbacks[mark]()
        ready.append(len(called) > before)

    unsupported_cases = [
        {
            "status_code": status_code,
            "expected": token_only.is_token_only_unsupported(
                ref.upstream_error.UpstreamHTTPError(
                    status_code=status_code,
                    body=b"",
                    headers={},
                    phase="stream",
                    truncated=False,
                )
            ),
        }
        for status_code in (404, 501, 400, 500)
    ]

    return {
        "select": cases,
        "retry": retry_cases,
        "request_ids": id_cases,
        "parse_ids": parse_values,
        "response_ready": {"marks": [0, 2, 1, 1], "expected": ready, "fired": len(called)},
        "unsupported": unsupported_cases,
    }


class _FakeDerenderClient:
    def __init__(self, response=None, error=None):
        self.response = response
        self.error = error
        self.calls = []

    async def derender(self, api, request):
        self.calls.append({"api": api, "payload": deepcopy(request)})
        if self.error is not None:
            raise self.error
        return deepcopy(self.response)


def _response_cases(render) -> dict:
    response = render.response
    cases = []

    def run_response(name, *, tokenized, generate_responses, request_data, fake_response=None,
                     error=None, api="/v1/chat/completions", model="glm"):
        client = _FakeDerenderClient(response=fake_response, error=error)
        entry = {
            "name": name,
            "api": api,
            "request_id": "req-1",
            "model": model,
            "tokenized": _tokenized_document(tokenized),
            "request_data": deepcopy(request_data),
            "generate_responses": deepcopy(generate_responses),
            "fake_response": deepcopy(fake_response),
            "error": _render_error_document(error) if error is not None else None,
            "operation": "Derender",
        }
        try:
            result = asyncio.run(
                response.derender_response(
                    client,
                    api=api,
                    request_id="req-1",
                    model=model,
                    tokenized_requests=tokenized,
                    request_data=deepcopy(request_data),
                    generate_responses=deepcopy(generate_responses),
                )
            )
        except sys.modules["fastapi"].HTTPException as error_value:
            entry["expected"] = _http_exception_document(error_value)
        except Exception as error_value:  # noqa: BLE001 - reference error classes
            entry["expected"] = _render_error_document(error_value)
        else:
            entry["expected"] = {"kind": "ok", "value": result}
        entry["calls"] = client.calls
        cases.append(entry)

    chat_tokenized = [_render_tokenized(render, [5, 6], {})]
    run_response(
        "chat-single",
        tokenized=chat_tokenized,
        generate_responses=[{"choices": [{"index": 0, "token_ids": [11, 12]}]}],
        request_data={"model": "glm", "messages": [{"role": "user", "content": "hi"}]},
        fake_response={
            "id": "old-id",
            "object": "chat.completion",
            "created": 1,
            "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"}}],
        },
    )
    batch_tokenized = [
        _render_tokenized(render, [5, 6], {}),
        _render_tokenized(render, [7, 8, 9], {}),
    ]
    run_response(
        "completions-batch",
        api="/v1/completions",
        tokenized=batch_tokenized,
        generate_responses=[
            {"choices": [{"index": 0, "token_ids": [11]}, {"index": 1, "token_ids": [12]}]},
            {"choices": [{"index": 0, "token_ids": [13]}]},
        ],
        request_data={"model": "glm", "prompt": ["a", "b"]},
        fake_response={
            "id": "old-id",
            "object": "text_completion",
            "choices": [
                {"index": 0, "text": "a"},
                {"index": 1, "text": "b"},
                {"index": 2, "text": "c"},
            ],
        },
    )
    run_response(
        "chat-batch-rejected",
        tokenized=batch_tokenized,
        generate_responses=[{"choices": []}, {"choices": []}],
        request_data={"messages": []},
        fake_response={"choices": []},
    )
    for name, error in (
        ("error-request", render.vllm.RenderRequestError("Derender", 400, {"detail": "bad"})),
        ("error-timeout", render.vllm.RenderTimeoutError("Derender request timed out")),
        ("error-unsupported", render.vllm.RenderUnsupportedError("Derender returned HTTP 404")),
        ("error-unavailable", render.vllm.RenderUnavailableError("Derender returned HTTP 502")),
        ("error-invalid", render.vllm.RenderInvalidResponseError("Derender response contains invalid choices")),
    ):
        run_response(
            name,
            tokenized=chat_tokenized,
            generate_responses=[{"choices": []}],
            request_data={"messages": []},
            error=error,
        )

    mapping = []
    for name, error in (
        ("request", render.vllm.RenderRequestError("Derender", 422, {"detail": "bad"})),
        ("timeout", render.vllm.RenderTimeoutError("Derender request timed out")),
        ("unsupported", render.vllm.RenderUnsupportedError("Derender returned HTTP 404")),
        ("unavailable", render.vllm.RenderUnavailableError("Derender returned HTTP 502")),
        ("invalid", render.vllm.RenderInvalidResponseError("Derender response contains invalid choices")),
    ):
        mapped = response.derender_http_exception(error)
        mapping.append(
            {"name": name, "status_code": mapped.status_code, "detail": mapped.detail}
        )
    return {"cases": cases, "http_mapping": mapping}


class _FakeStreamingClient:
    def __init__(self, results):
        self.results = list(results)
        self.calls = []

    async def derender_stream_chunk(self, api, request):
        self.calls.append({"api": api, "payload": deepcopy(request)})
        item = self.results.pop(0)
        if isinstance(item, BaseException):
            raise item
        return item


def _derendered(render, chunk, state):
    return render.models.DerenderedStreamChunk(chunk=deepcopy(chunk), stream_state=deepcopy(state))


def _streaming_processor(render, client, *, api="/v1/chat/completions", request=None,
                          token_ids=(5, 6), offset=0, emit=True, obfuscator=None):
    return render.streaming.StreamingDerenderProcessor(
        client,
        api=api,
        request_id="req-1",
        request_data=deepcopy(request or {"model": "glm", "messages": [{"role": "user", "content": "hi"}]}),
        tokenized_request=_render_tokenized(render, token_ids, {}),
        choice_index_offset=offset,
        emit_prompt_token_ids=emit,
        obfuscation_service=obfuscator,
    )


def _stream_steps(render, processor, frames):
    steps = []
    for frame in frames:
        entry = {"input": frame.decode("utf-8", errors="replace")}
        try:
            output = asyncio.run(processor.process(frame))
        except sys.modules["fastapi"].HTTPException as error:
            entry["expected"] = _http_exception_document(error)
        except Exception as error:  # noqa: BLE001 - reference error classes
            entry["expected"] = _render_error_document(error)
        else:
            entry["expected"] = {
                "kind": "ok",
                "output": output.decode("utf-8", errors="replace"),
            }
        steps.append(entry)
    return steps


def _streaming_cases(render) -> dict:
    chunk_one = _derendered(
        render,
        {
            "id": "old-id",
            "object": "chat.completion.chunk",
            "created": 1,
            "choices": [{"index": 0, "delta": {"content": "hi"}}],
        },
        {"cursor": 1},
    )
    chunk_two = _derendered(
        render,
        {
            "id": "old-id",
            "object": "chat.completion.chunk",
            "created": 1,
            "choices": [{"index": 0, "delta": {"content": "!"}}],
        },
        {"cursor": 2},
    )
    frames = [
        b'data: {"choices":[{"index":0,"token_ids":[11,12],"delta":{}}],"created":1}\n\n',
        b'data: {"choices":[{"index":0,"token_ids":[13],"delta":{"content":"!"}}]}\n\n',
        b'data: {"choices":[],"usage":{"prompt_tokens":2,"completion_tokens":2},'
        b'"created":1,"system_fingerprint":"fp"}\n\n',
        b"data: [DONE]\n\n",
        b"data: not-json\n\n",
        b'data: {"choices":"invalid"}\n\n',
        b'data: {"choices":[{"index":0},{"index":1}]}\n\n',
        b'data: {"choices":[{"index":-1}]}\n\n',
    ]
    client = _FakeStreamingClient([chunk_one, chunk_two])
    processor = _streaming_processor(render, client)
    cases = [
        {
            "name": "stream-processor",
            "derender_results": [
                {"chunk": deepcopy(chunk_one.chunk), "stream_state": deepcopy(chunk_one.stream_state)},
                {"chunk": deepcopy(chunk_two.chunk), "stream_state": deepcopy(chunk_two.stream_state)},
            ],
            "api": "/v1/chat/completions",
            "request": {"model": "glm", "messages": [{"role": "user", "content": "hi"}]},
            "prompt_token_ids": [5, 6],
            "choice_index_offset": 0,
            "emit_prompt_token_ids": True,
            "steps": _stream_steps(render, processor, frames),
            "render_calls": client.calls,
            "prompt_ids_emitted": processor._prompt_ids_emitted,
        }
    ]

    offset_client = _FakeStreamingClient(
        [
            _derendered(
                render,
                {
                    "id": "old-id",
                    "object": "text_completion",
                    "choices": [{"index": 0, "text": "x"}],
                },
                {"cursor": 1},
            )
        ]
    )
    offset_processor = _streaming_processor(
        render,
        offset_client,
        api="/v1/completions",
        request={"model": "glm", "prompt": "hi"},
        token_ids=(5, 6),
        offset=3,
        obfuscator=_FakeTokenObfuscator(),
    )
    cases.append(
        {
            "name": "stream-offset-and-obfuscation",
            "derender_results": [
                {
                    "chunk": {
                        "id": "old-id",
                        "object": "text_completion",
                        "choices": [{"index": 0, "text": "x"}],
                    },
                    "stream_state": {"cursor": 1},
                }
            ],
            "api": "/v1/completions",
            "request": {"model": "glm", "prompt": "hi"},
            "prompt_token_ids": [5, 6],
            "choice_index_offset": 3,
            "emit_prompt_token_ids": True,
            "steps": _stream_steps(
                render,
                offset_processor,
                [b'data: {"choices":[{"index":0,"token_ids":[111,112],"text":"x"}]}\n\n'],
            ),
            "render_calls": offset_client.calls,
            "prompt_ids_emitted": offset_processor._prompt_ids_emitted,
        }
    )

    def _frame(text):
        return ("data: " + text + chr(10) + chr(10)).encode()

    simple_cases = [
        (
            "stream-usage-only",
            [_frame('{"choices":[],"usage":{"prompt_tokens":1,"completion_tokens":1}}')],
            [],
            {},
        ),
        (
            "stream-usage-created-only",
            [_frame('{"choices":[],"created":7}')],
            [],
            {},
        ),
        (
            "stream-no-token-ids",
            [_frame('{"choices":[{"index":0,"delta":{"content":"x"}}]}')],
            [
                {
                    "chunk": {"choices": [{"index": 0, "delta": {"content": "x"}}]},
                    "stream_state": None,
                }
            ],
            {},
        ),
        (
            "stream-index-two-with-offset",
            [_frame('{"choices":[{"index":2,"token_ids":[31],"delta":{"content":"z"}}]}')],
            [
                {
                    "chunk": {"choices": [{"index": 2, "delta": {"content": "z"}}]},
                    "stream_state": {"cursor": 9},
                }
            ],
            {"choice_index_offset": 1},
        ),
        (
            "stream-named-event-frame",
            [("event: response.output_text.delta" + chr(10) + "data: " + '{"choices":[{"index":0,"token_ids":[41]}],"object":"o"}' + chr(10) + chr(10)).encode()],
            [
                {
                    "chunk": {"object": "o", "choices": [{"index": 0, "delta": {}}]},
                    "stream_state": None,
                }
            ],
            {},
        ),
        (
            "stream-raw-json-frame",
            [('{"choices":[{"index":0,"token_ids":[51]}],"object":"o"}' + chr(13) + chr(10)).encode()],
            [
                {
                    "chunk": {"object": "o", "choices": [{"index": 0, "delta": {}}]},
                    "stream_state": {"cursor": 2},
                }
            ],
            {},
        ),
        ("stream-done-only", [_frame("[DONE]")], [], {}),
        (
            "stream-invalid-bool-index",
            [_frame('{"choices":[{"index":true}]}')],
            [],
            {},
        ),
        (
            "stream-invalid-choice-not-object",
            [_frame('{"choices":[1]}')],
            [],
            {},
        ),
    ]
    for name, simple_frames, simple_results, options in simple_cases:
        simple_client = _FakeStreamingClient(
            [_derendered(render, item["chunk"], item["stream_state"]) for item in simple_results]
        )
        simple_processor = _streaming_processor(
            render,
            simple_client,
            request={"model": "glm", "prompt": "hi"},
            offset=options.get("choice_index_offset", 0),
        )
        cases.append(
            {
                "name": name,
                "api": "/v1/chat/completions",
                "request": {"model": "glm", "prompt": "hi"},
                "prompt_token_ids": [5, 6],
                "choice_index_offset": options.get("choice_index_offset", 0),
                "emit_prompt_token_ids": True,
                "derender_results": simple_results,
                "steps": _stream_steps(render, simple_processor, simple_frames),
                "render_calls": simple_client.calls,
                "prompt_ids_emitted": simple_processor._prompt_ids_emitted,
            }
        )

    snapshot_client = _FakeStreamingClient([deepcopy(chunk_one), deepcopy(chunk_one)])
    session = render.streaming.StreamingRenderSession(
        snapshot_client,
        api="/v1/chat/completions",
        request_id="req-1",
        request_data={"model": "glm", "messages": [{"role": "user", "content": "hi"}]},
        tokenized_requests=[_render_tokenized(render, [5, 6], {})],
    )
    processor = session.processor(0)
    session.begin_attempt()
    first = asyncio.run(processor.process(frames[0]))
    session.rollback_attempt()
    second = asyncio.run(processor.process(frames[0]))
    session.commit_attempt()
    return {
        "processor_cases": cases,
        "session": {
            "derender_results": [
                {"chunk": deepcopy(chunk_one.chunk), "stream_state": deepcopy(chunk_one.stream_state)},
                {"chunk": deepcopy(chunk_one.chunk), "stream_state": deepcopy(chunk_one.stream_state)},
            ],
            "first": first.decode("utf-8", errors="replace"),
            "after_rollback": second.decode("utf-8", errors="replace"),
            "prompt_ids_emitted": processor._prompt_ids_emitted,
            "render_calls": snapshot_client.calls,
        },
    }


def _merge_case(render) -> dict:
    frames0 = [
        b'data: {"choices":[{"index":0,"token_ids":[11],"delta":{"content":"p0"}}]}\n\n',
        b'data: {"choices":[{"index":0,"token_ids":[12],"delta":{"content":"p0b"}}]}\n\n',
        b'data: {"choices":[],"usage":{"prompt_tokens":2,"completion_tokens":2},'
        b'"created":1,"system_fingerprint":"fp"}\n\n',
    ]
    frames1 = [
        b'data: {"choices":[{"index":0,"token_ids":[21],"delta":{"content":"p1"}}]}\n\n',
        b'data: {"choices":[{"index":0,"token_ids":[22],"delta":{"content":"p1b"}}]}\n\n',
        b'data: {"choices":[],"usage":{"prompt_tokens":1,"completion_tokens":2,"extra":{"a":1,\"b\":2}}}\n\n',
    ]
    clients = [
        _FakeStreamingClient(
            [
                _derendered(
                    render,
                    {
                        "object": "chat.completion.chunk",
                        "choices": [{"index": 0, "delta": {"content": "p0"}}],
                    },
                    {"cursor": 1},
                ),
                _derendered(
                    render,
                    {
                        "object": "chat.completion.chunk",
                        "choices": [{"index": 0, "delta": {"content": "p0b"}}],
                    },
                    {"cursor": 2},
                ),
            ]
        ),
        _FakeStreamingClient(
            [
                _derendered(
                    render,
                    {
                        "object": "chat.completion.chunk",
                        "choices": [{"index": 0, "delta": {"content": "p1"}}],
                    },
                    {"cursor": 1},
                ),
                _derendered(
                    render,
                    {
                        "object": "chat.completion.chunk",
                        "choices": [{"index": 0, "delta": {"content": "p1b"}}],
                    },
                    {"cursor": 2},
                ),
            ]
        ),
    ]
    saved_derender_results = [
        [deepcopy(item) for item in client.results] for client in clients
    ]
    processors = [
        _streaming_processor(
            render,
            clients[0],
            token_ids=[5, 6],
            emit=False,
        ),
        _streaming_processor(
            render,
            clients[1],
            token_ids=[7],
            offset=1,
            emit=False,
        ),
    ]

    logs = []

    class _LoggingQueue(asyncio.Queue):
        async def put(self, item):
            logs.append((item[0], item[1]))
            return await super().put(item)

    async def run_merge():
        async def stream(frames):
            for frame in frames:
                yield frame

        merged = render.streaming.merge_derender_streams(
            [stream(frames0), stream(frames1)],
            processors,
            api="/v1/chat/completions",
            request_id="req-1",
            model="glm",
            prompt_token_ids=[[5, 6], [7]],
            emit_prompt_token_ids=True,
        )
        return [chunk.decode("utf-8", errors="replace") async for chunk in merged]

    original_queue = asyncio.Queue
    asyncio.Queue = _LoggingQueue
    try:
        outputs = asyncio.run(run_merge())
    finally:
        asyncio.Queue = original_queue

    cursor = [0, 0]
    events = []
    for event, index in logs:
        if event == "done":
            continue
        raw = (frames0 if index == 0 else frames1)[cursor[index]]
        cursor[index] += 1
        events.append(
            {"event": event, "stream": index, "raw": raw.decode("utf-8", errors="replace")}
        )
    return {
        "api": "/v1/chat/completions",
        "request_id": "req-1",
        "model": "glm",
        "prompt_token_ids": [[5, 6], [7]],
        "emit_prompt_token_ids": True,
        "outputs": outputs,
        "events": events,
        "render_calls": [client.calls for client in clients],
        "derender_results": [
            [
                {"chunk": deepcopy(item.chunk), "stream_state": deepcopy(item.stream_state)}
                for item in items
            ]
            for items in saved_derender_results
        ],
    }


def _render_cases(ref, render) -> dict:
    return {
        "client": _render_client_cases(render),
        "tokenization": _tokenization_cases(render),
        "sync_sampling": _sync_sampling_cases(render),
        "token_only": _token_only_cases(ref, render),
        "response": _response_cases(render),
        "streaming": _streaming_cases(render),
        "merge": _merge_case(render),
    }


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------


def main(argv) -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out-dir", default="fixtures/p14")
    options = parser.parse_args(argv[1:])
    out_dir = (ROOT / options.out_dir).resolve()

    _install_stubs()
    ref = _load_router_modules()
    render = _load_render_modules(ref)
    render_cases = _render_cases(ref, render)

    documents = {
        "prefill_body_golden.json": {
            "schema": 1,
            "reference_commit": COMMIT,
            "cases": _prefill_cases(ref),
            "request_ids": _request_id_cases(ref),
        },
        "stream_transcript.json": {
            "schema": 1,
            "reference_commit": COMMIT,
            "cases": _stream_cases(ref),
        },
        "error_mapping.json": {
            "schema": 1,
            "reference_commit": COMMIT,
            **_error_cases(ref),
        },
        "render_tokenization.json": {
            "schema": 1,
            "reference_commit": COMMIT,
            **{
                key: value
                for key, value in render_cases.items()
                if key in {"tokenization", "sync_sampling"}
            },
        },
        "derender_stream.json": {
            "schema": 1,
            "reference_commit": COMMIT,
            **{
                key: value
                for key, value in render_cases.items()
                if key in {"streaming", "merge"}
            },
        },
        "render_normalization.json": {
            "schema": 1,
            "reference_commit": COMMIT,
            **{
                key: value
                for key, value in render_cases.items()
                if key in {"response", "client"}
            },
        },
        "token_only.json": {
            "schema": 1,
            "reference_commit": COMMIT,
            **{
                key: value
                for key, value in render_cases.items()
                if key == "token_only"
            },
        },
    }
    out_dir.mkdir(parents=True, exist_ok=True)
    for name, document in documents.items():
        path = out_dir / name
        data = (json.dumps(document, indent=2, ensure_ascii=False) + "\n").encode("utf-8")
        path.write_bytes(data)
        digest = hashlib.sha256(data).hexdigest()
        print(f"{name}\tsha256={digest}\tcases={len(document.get('cases', []))}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))

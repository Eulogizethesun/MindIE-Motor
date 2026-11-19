#!/usr/bin/env python3
# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""Generate the p12 scheduler frame fixture from the frozen Python reference.

Dev-only (A10/A12): loads `motor/coordinator/scheduler/runtime/zmq_protocol.py`
as it exists in the `python-reference` tree (byte-identical to tag `bed3374c`)
and writes `fixtures/p12/frames.json`. For every `SchedulerRequestType` the
sample must serialize to at least two frames (main + zero-copy auxiliary); the
fixture stores both the original msgpack payload and the exact wire frames, so
`cargo test -p motor-scheduler --test msgpack_frames` can assert bytes without a
round trip.

Run with an interpreter that has `msgspec` (the linux-gate venv311 has it; on a
host with a user-site install do **not** pass `-I`, which hides user site):

    python scripts/gen_p12_frames.py --out fixtures/p12/frames.json
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import subprocess
import sys
import types
from pathlib import Path

COMMIT = "bed3374ca0bd41b06dba99381a52d90cb5b7c62e"
REFERENCE_SOURCE = "motor/coordinator/scheduler/runtime/zmq_protocol.py"
ZERO_COPY_THRESHOLD = 1024


def _stub_logger() -> None:
    """`zmq_protocol.py` imports `motor.common.logger`; stub it before loading."""
    if "motor" not in sys.modules:
        motor = types.ModuleType("motor")
        motor.__path__ = []  # mark as a package
        sys.modules["motor"] = motor
    if "motor.common" not in sys.modules:
        common = types.ModuleType("motor.common")
        common.__path__ = []
        sys.modules["motor.common"] = common
    if "motor.common.logger" not in sys.modules:
        logger_module = types.ModuleType("motor.common.logger")

        class _NullLogger:
            def debug(self, *args, **kwargs) -> None:
                return None

            def info(self, *args, **kwargs) -> None:
                return None

            def warning(self, *args, **kwargs) -> None:
                return None

            def error(self, *args, **kwargs) -> None:
                return None

        logger_module.get_logger = lambda *_args, **_kwargs: _NullLogger()
        sys.modules["motor.common.logger"] = logger_module


def load_reference(root: Path):
    _stub_logger()
    path = root / REFERENCE_SOURCE
    spec = importlib.util.spec_from_file_location("p12_zmq_protocol_reference", path)
    if spec is None or spec.loader is None:
        raise SystemExit(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def large_payload() -> dict:
    return {
        "instances": [
            {
                "id": index,
                "endpoint": f"10.0.0.{index % 250}:8000",
                "role": "prefill" if index % 2 else "decode",
            }
            for index in range(64)
        ],
        "version": 7,
    }


def request_cases(module) -> list[dict]:
    cases = []
    for request_type in module.SchedulerRequestType:
        data = {
            "selector": request_type.value,
            "payload": large_payload() if request_type.value.endswith("instances") else [
                {"id": index, "tokens": index * 3} for index in range(96)
            ],
            "sampling": {"candidate_policy": "load_balance", "priority": 1},
        }
        cases.append(
            {
                "name": request_type.value,
                "request_type": request_type.value,
                "request_id": f"req-{request_type.value}",
                "data": data,
            }
        )
    return cases


def response_cases(module) -> list[dict]:
    return [
        {
            "name": "success_null_data",
            "response_type": module.SchedulerResponseType.SUCCESS.value,
            "request_id": "req-success-null",
            "data": None,
            "error": None,
        },
        {
            "name": "error",
            "response_type": module.SchedulerResponseType.ERROR.value,
            "request_id": "req-error",
            "data": None,
            "error": "scheduler rejected the request",
        },
        {
            "name": "success_zero_copy",
            "response_type": module.SchedulerResponseType.SUCCESS.value,
            "request_id": "req-success-zero-copy",
            "data": {"instances": large_payload()["instances"], "version": 9},
            "error": None,
        },
        {
            "name": "success_empty_data",
            "response_type": module.SchedulerResponseType.SUCCESS.value,
            "request_id": "req-success-empty",
            "data": {},
            "error": None,
        },
    ]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=".", help="repository root")
    parser.add_argument("--out", default="fixtures/p12/frames.json")
    args = parser.parse_args(argv)

    root = Path(args.root).resolve()
    module = load_reference(root)
    import msgspec  # noqa: PLC0415 - imported after the reference module

    encoder = msgspec.msgpack.Encoder(enc_hook=module._enc_hook)
    serializer = module.ZMQMessageSerializer()

    requests = []
    for case in request_cases(module):
        request = module.SchedulerRequest(
            request_type=case["request_type"],
            request_id=case["request_id"],
            data=case["data"],
        )
        frames = serializer.serialize_request(request)
        if isinstance(frames, bytes):
            frames = [frames]
        if len(frames) < 2:
            raise SystemExit(
                f"{case['request_type']} serialized to {len(frames)} frame(s); "
                "every request type needs a zero-copy sample"
            )
        requests.append(
            {
                "name": case["name"],
                "request_type": case["request_type"],
                "request_id": case["request_id"],
                "data_msgpack_hex": encoder.encode(case["data"]).hex(),
                "frames_hex": [frame.hex() for frame in frames],
            }
        )

    responses = []
    for case in response_cases(module):
        response = module.SchedulerResponse(
            response_type=case["response_type"],
            request_id=case["request_id"],
            data=case["data"],
            error=case["error"],
        )
        frames = serializer.serialize_response(response)
        if isinstance(frames, bytes):
            frames = [frames]
        responses.append(
            {
                "name": case["name"],
                "response_type": case["response_type"],
                "request_id": case["request_id"],
                "data_msgpack_hex": (
                    None if case["data"] is None else encoder.encode(case["data"]).hex()
                ),
                "error": case["error"],
                "frames_hex": [frame.hex() for frame in frames],
            }
        )

    commit = subprocess.check_output(
        ["git", "-C", str(root), "rev-parse", "python-reference^{commit}"],
        text=True,
        encoding="utf-8",
    ).strip()
    if commit != COMMIT:
        raise SystemExit(
            f"python-reference moved: {commit} != frozen {COMMIT}; "
            "regenerate deliberately, do not silently accept drift"
        )

    fixture = {
        "schema": 1,
        "reference": {
            "git_commit": commit,
            "source": REFERENCE_SOURCE,
            "python_version": sys.version.split()[0],
            "msgspec_version": getattr(msgspec, "__version__", "unknown"),
            "zero_copy_threshold": ZERO_COPY_THRESHOLD,
            "serializer": module.ZMQMessageSerializer.__name__,
        },
        "requests": requests,
        "responses": responses,
    }
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(fixture, indent=2) + "\n", encoding="utf-8", newline="\n")
    print(f"[OK] wrote {out} ({len(requests)} requests, {len(responses)} responses)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

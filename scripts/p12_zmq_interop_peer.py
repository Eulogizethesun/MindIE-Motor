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
"""Python peer for the p12 ZMQ interop gate.

Modes:
  server   ROUTER bind, receive N requests, echo `success` responses, record frames
  client   DEALER connect, replay the frozen request cases, record frames
  compare  cross-check both sides byte for byte and write `out/zmq_interop.json`

The wire serializer is the frozen Python reference
(`python-reference`, byte-identical `zmq_protocol.py`); request cases come from
`scripts/gen_p12_frames.py`, so Rust and Python replay exactly the same payloads.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import sys
import time
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent


def load_module(path: Path, name: str):
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise SystemExit(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


def reference_module():
    generator = load_module(SCRIPT_DIR / "gen_p12_frames.py", "p12_frames_generator")
    return generator, generator.load_reference(REPO_ROOT)


def frames_hex(frames) -> list[str]:
    if isinstance(frames, (bytes, bytearray)):
        frames = [frames]
    return [bytes(frame).hex() for frame in frames]


def run_server(args: argparse.Namespace, generator, module) -> int:
    import zmq  # noqa: PLC0415

    context = zmq.Context()
    socket = context.socket(zmq.ROUTER)
    socket.setsockopt(zmq.LINGER, 0)
    socket.setsockopt(zmq.ROUTER_MANDATORY, 1)
    socket.setsockopt(zmq.RCVTIMEO, int(args.timeout_ms))
    socket.bind(args.address)
    endpoint = socket.getsockopt(zmq.LAST_ENDPOINT).decode()
    Path(args.ready).write_text(endpoint, encoding="utf-8")

    serializer = module.ZMQMessageSerializer()
    records = []
    for _ in range(args.cases):
        parts = socket.recv_multipart()
        if len(parts) < 3:
            raise SystemExit(f"invalid frontend message with {len(parts)} parts")
        client_id, payload = parts[0], module.unpack_recv_payload(parts, 2)
        request = serializer.deserialize_request(payload)
        response = module.SchedulerResponse(
            response_type=module.SchedulerResponseType.SUCCESS.value,
            request_id=request.request_id,
            data=request.data,
            error=None,
        )
        response_frames = serializer.serialize_response(response)
        prefix = [client_id, b""]
        socket.send_multipart(module.pack_send_frames(prefix, response_frames))
        received = payload if isinstance(payload, list) else [payload]
        records.append(
            {
                "name": request.request_type,
                "request_id": request.request_id,
                "sent_frames_hex": frames_hex(response_frames),
                "received_frames_hex": [bytes(frame).hex() for frame in received],
            }
        )
    socket.close()
    context.term()
    Path(args.out).write_text(
        json.dumps({"role": "server", "rust": False, "cases": records}, indent=2) + "\n",
        encoding="utf-8",
    )
    return 0


def run_client(args: argparse.Namespace, generator, module) -> int:
    import zmq  # noqa: PLC0415

    context = zmq.Context()
    socket = context.socket(zmq.DEALER)
    socket.setsockopt(zmq.LINGER, 0)
    socket.setsockopt(zmq.RCVTIMEO, int(args.timeout_ms))
    socket.connect(args.address)
    # DEALER connect is asynchronous; the first send is queued by ZMQ, but give
    # the pipe a moment so the server's ready file is not the only ordering.
    time.sleep(0.05)

    serializer = module.ZMQMessageSerializer()
    records = []
    for case in generator.request_cases(module):
        request = module.SchedulerRequest(
            request_type=case["request_type"],
            request_id=case["request_id"],
            data=case["data"],
        )
        request_frames = serializer.serialize_request(request)
        socket.send_multipart(module.pack_send_frames([b""], request_frames))
        parts = socket.recv_multipart()
        payload = module.unpack_recv_payload(parts)
        received = payload if isinstance(payload, list) else [payload]
        records.append(
            {
                "name": case["request_type"],
                "request_id": case["request_id"],
                "sent_frames_hex": frames_hex(request_frames),
                "received_frames_hex": [bytes(frame).hex() for frame in received],
            }
        )
    socket.close()
    context.term()
    Path(args.out).write_text(
        json.dumps({"role": "client", "rust": False, "cases": records}, indent=2) + "\n",
        encoding="utf-8",
    )
    return 0


def _load_cases(path: str) -> dict:
    data = json.loads(Path(path).read_text(encoding="utf-8"))
    return {case["request_id"]: case for case in data["cases"]}


def _compare_direction(name: str, sender_path: str | None, receiver_path: str | None) -> dict:
    if not sender_path or not receiver_path:
        return {"ok": False, "cases": 0, "mismatches": [f"{name}: missing side"], "min_frames": 0}
    sender = _load_cases(sender_path)
    receiver = _load_cases(receiver_path)
    mismatches = []
    min_frames = None
    for request_id, sent_case in sender.items():
        received_case = receiver.get(request_id)
        if received_case is None:
            mismatches.append(f"{request_id}: missing on receiver")
            continue
        sent = sent_case["sent_frames_hex"]
        received = received_case["received_frames_hex"]
        if sent != received:
            mismatches.append(
                f"{request_id}: request bytes differ ({len(sent)} vs {len(received)} frames)"
            )
        back = received_case["sent_frames_hex"]
        returned = sent_case["received_frames_hex"]
        if back != returned:
            mismatches.append(f"{request_id}: response bytes differ")
        min_frames = len(sent) if min_frames is None else min(min_frames, len(sent))
    if len(receiver) != len(sender):
        mismatches.append(f"case count differs ({len(sender)} vs {len(receiver)})")
    return {
        "ok": not mismatches,
        "cases": len(sender),
        "mismatches": mismatches,
        "min_frames": min_frames or 0,
    }


def run_compare(args: argparse.Namespace) -> int:
    directions = {}
    if args.direction in ("both", "py-to-rs"):
        directions["py_to_rs"] = _compare_direction(
            "py_to_rs", args.py_to_rs_sender, args.py_to_rs_receiver
        )
    if args.direction in ("both", "rs-to-py"):
        directions["rs_to_py"] = _compare_direction(
            "rs_to_py", args.rs_to_py_sender, args.rs_to_py_receiver
        )
    minima = [
        entry["min_frames"]
        for entry in directions.values()
        if entry["cases"] > 0
    ]
    result = {
        "schema": 1,
        **directions,
        "per_request_type_min_frames": min(minima) if minima else 0,
    }
    Path(args.out).write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    ok = all(entry["ok"] for entry in directions.values()) and bool(directions)
    if args.require_bytes:
        ok = ok and result["per_request_type_min_frames"] >= 2
    for key, entry in directions.items():
        print(f"[{'OK' if entry['ok'] else 'FAIL'}] {key}: cases={entry['cases']} "
              f"min_frames={entry['min_frames']} mismatches={len(entry['mismatches'])}")
        for mismatch in entry["mismatches"]:
            print(f"       - {mismatch}")
    print(f"[{'OK' if ok else 'FAIL'}] per_request_type_min_frames="
          f"{result['per_request_type_min_frames']}")
    return 0 if ok else 1


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mode", required=True, choices=["server", "client", "compare"])
    parser.add_argument("--address", default="tcp://127.0.0.1:*")
    parser.add_argument("--ready", default="")
    parser.add_argument("--out", required=True)
    parser.add_argument("--cases", type=int, default=8)
    parser.add_argument("--timeout-ms", type=int, default=30000)
    parser.add_argument("--direction", choices=["both", "py-to-rs", "rs-to-py"], default="both")
    parser.add_argument("--py-to-rs-sender", default=None)
    parser.add_argument("--py-to-rs-receiver", default=None)
    parser.add_argument("--rs-to-py-sender", default=None)
    parser.add_argument("--rs-to-py-receiver", default=None)
    parser.add_argument("--require-bytes", action="store_true")
    args = parser.parse_args(argv)

    if args.mode == "compare":
        return run_compare(args)

    generator, module = reference_module()
    if args.mode == "server":
        if not args.ready:
            raise SystemExit("server mode needs --ready")
        return run_server(args, generator, module)
    return run_client(args, generator, module)


if __name__ == "__main__":
    raise SystemExit(main())

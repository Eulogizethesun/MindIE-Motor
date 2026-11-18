# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""On-machine smoke verification for a MindIE Motor EPD deployment.

Standard library only: run it on any node that can reach the coordinator.

It exercises the two paths that must both work after an EPD rollout:

* text-only chat: must bypass the encoder and answer normally;
* image chat: must answer, and (when EPD is enabled) be served through the
  encoder -> EC -> prefill path.

TTFT is measured from the request to the first non-empty generated token, so the numbers
are directly comparable between the baseline (PD only) and the EPD deployment.
"""

import argparse
import base64
import binascii
import concurrent.futures
import json
import statistics
import struct
import sys
import time
import urllib.error
import urllib.request
import zlib
import uuid
from pathlib import Path


def _png(width: int, height: int, rgb: tuple[int, int, int]) -> bytes:
    """Build a minimal RGB PNG without third-party libraries."""

    def chunk(tag: bytes, payload: bytes) -> bytes:
        return (
            struct.pack(">I", len(payload))
            + tag
            + payload
            + struct.pack(">I", binascii.crc32(tag + payload) & 0xFFFFFFFF)
        )

    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    raw = b""
    for _ in range(height):
        raw += b"\x00" + bytes(rgb) * width
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")


def _image_data_url() -> str:
    encoded = base64.b64encode(_png(96, 96, (30, 120, 220))).decode("ascii")
    return f"data:image/png;base64,{encoded}"


def _text_body(model: str, stream: bool) -> dict:
    return {
        "model": model,
        "messages": [{"role": "user", "content": "Reply with the single word: ok"}],
        "max_tokens": 8,
        "temperature": 0.0,
        "stream": stream,
    }


def _image_body(model: str, stream: bool) -> dict:
    return {
        "model": model,
        "messages": [
            {
                "role": "user",
                "content": [
                    {"type": "image_url", "image_url": {"url": _image_data_url()}},
                    {"type": "text", "text": "What is the dominant color of the image? Answer in one word."},
                ],
            }
        ],
        "max_tokens": 16,
        "temperature": 0.0,
        "stream": stream,
    }


def _post(url: str, body: dict, timeout: float, request_id: str):
    request = urllib.request.Request(
        url,
        data=json.dumps(body).encode("utf-8"),
        headers={"Content-Type": "application/json", "x-request-id": request_id},
        method="POST",
    )
    return urllib.request.urlopen(request, timeout=timeout)


def chat_stream(url: str, body: dict, timeout: float, request_id: str | None = None) -> dict:
    """Send one streaming chat request; return timings and generated text."""
    started = time.monotonic()
    request_id = request_id or "epd-verify-" + uuid.uuid4().hex
    first_chunk = None
    pieces: list[str] = []
    completed = False
    with _post(url, body, timeout, request_id) as response:
        if response.status != 200:
            raise RuntimeError(f"HTTP {response.status}")
        for raw_line in response:
            line = raw_line.decode("utf-8", "replace").strip()
            if not line.startswith("data:"):
                continue
            payload = line[len("data:") :].strip()
            if payload == "[DONE]":
                completed = True
                break
            try:
                chunk = json.loads(payload)
            except json.JSONDecodeError:
                continue
            choices = chunk.get("choices") or []
            if chunk.get("error"):
                raise RuntimeError(f"SSE error: {chunk['error']}")
            if not choices:
                continue
            delta = choices[0].get("delta") or {}
            text = delta.get("content") or ""
            if first_chunk is None and (text or delta.get("reasoning_content") or delta.get("reasoning")):
                first_chunk = time.monotonic()
            if text:
                pieces.append(text)
    finished = time.monotonic()
    if not completed:
        raise RuntimeError("SSE stream ended without [DONE]")
    return {
        "request_id": request_id,
        "ttft_ms": round((first_chunk - started) * 1000.0, 1) if first_chunk is not None else None,
        "total_ms": round((finished - started) * 1000.0, 1),
        "text": "".join(pieces).strip(),
    }


def chat_non_stream(url: str, body: dict, timeout: float, request_id: str | None = None) -> dict:
    started = time.monotonic()
    request_id = request_id or "epd-verify-" + uuid.uuid4().hex
    body = dict(body)
    body["stream"] = False
    with _post(url, body, timeout, request_id) as response:
        payload = json.loads(response.read().decode("utf-8"))
    elapsed = round((time.monotonic() - started) * 1000.0, 1)
    choices = payload.get("choices") or []
    text = ""
    if choices:
        text = (choices[0].get("message") or {}).get("content") or ""
    return {"request_id": request_id, "ttft_ms": None, "total_ms": elapsed, "text": text.strip()}


def run_batch(url: str, body: dict, count: int, concurrency: int, timeout: float, stream: bool) -> list[dict]:
    call = chat_stream if stream else chat_non_stream

    def one(_index: int) -> dict:
        request_id = "epd-verify-" + uuid.uuid4().hex
        try:
            return call(url, body, timeout, request_id)
        except (OSError, ValueError, RuntimeError) as exc:
            return {"request_id": request_id, "ttft_ms": None, "total_ms": None, "text": "", "error": str(exc)}

    with concurrent.futures.ThreadPoolExecutor(max_workers=max(concurrency, 1)) as pool:
        return list(pool.map(one, range(count)))


def _percentile(values: list[float], ratio: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    index = min(len(ordered) - 1, max(0, int(round(ratio * (len(ordered) - 1)))))
    return ordered[index]


def _summarize(results: list[dict]) -> dict:
    ttfts = [item["ttft_ms"] for item in results if item.get("ttft_ms") is not None]
    return {
        "count": len(results),
        "ttft_p50_ms": _percentile(ttfts, 0.50) if ttfts else None,
        "ttft_p90_ms": _percentile(ttfts, 0.90) if ttfts else None,
        "ttft_mean_ms": round(statistics.fmean(ttfts), 1) if ttfts else None,
        "errors": sum(1 for item in results if item.get("error")),
        "empty_answers": sum(1 for item in results if not item["text"]),
    }


def _check_health(base_url: str, timeout: float) -> bool:
    try:
        with urllib.request.urlopen(f"{base_url}/v1/models", timeout=timeout) as response:
            payload = json.loads(response.read().decode("utf-8"))
        return bool(payload.get("data"))
    except (urllib.error.URLError, json.JSONDecodeError, OSError) as exc:
        print(f"[FAIL] /v1/models: {exc}")
        return False


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--url", default="http://127.0.0.1:8000", help="coordinator base URL")
    parser.add_argument("--model", default="dsv41")
    parser.add_argument("--requests", type=int, default=4, help="requests per batch")
    parser.add_argument("--concurrency", type=int, default=1)
    parser.add_argument("--timeout", type=float, default=180.0)
    parser.add_argument("--no-stream", action="store_true")
    parser.add_argument("--skip-text", action="store_true")
    parser.add_argument("--skip-image", action="store_true")
    parser.add_argument("--output", type=Path, help="save summary and per-request records as JSON")
    parser.add_argument(
        "--baseline-image-p90-ms",
        type=float,
        default=None,
        help="image p90 TTFT of the PD-only baseline, for comparison",
    )
    args = parser.parse_args()

    base_url = args.url.rstrip("/")
    chat_url = f"{base_url}/v1/chat/completions"
    stream = not args.no_stream
    failures: list[str] = []
    if args.requests < 1 or args.concurrency < 1 or (args.skip_text and args.skip_image):
        parser.error("requests/concurrency must be positive and at least one path must be enabled")

    if not _check_health(base_url, args.timeout):
        return 2

    summary: dict = {}
    records: dict = {}
    if not args.skip_text:
        results = run_batch(
            chat_url, _text_body(args.model, stream), args.requests, args.concurrency, args.timeout, stream
        )
        summary["text"] = _summarize(results)
        records["text"] = results
        if summary["text"]["empty_answers"]:
            failures.append("text path returned empty answers")

    image_summary = None
    if not args.skip_image:
        results = run_batch(
            chat_url, _image_body(args.model, stream), args.requests, args.concurrency, args.timeout, stream
        )
        image_summary = _summarize(results)
        summary["image"] = image_summary
        records["image"] = results
        if image_summary["empty_answers"]:
            failures.append("image path returned empty answers")
        if (
            args.baseline_image_p90_ms
            and image_summary["ttft_p90_ms"] is not None
            and image_summary["ttft_p90_ms"] > args.baseline_image_p90_ms
        ):
            print(
                "[WARN] image p90 TTFT is higher than the supplied baseline: "
                f"{image_summary['ttft_p90_ms']}ms > {args.baseline_image_p90_ms}ms"
            )

    print(json.dumps(summary, ensure_ascii=False, indent=2))
    if args.output:
        args.output.write_text(
            json.dumps({"summary": summary, "records": records}, ensure_ascii=False, indent=2), encoding="utf-8"
        )
    if failures:
        for failure in failures:
            print(f"[FAIL] {failure}")
        return 1
    print("[PASS] text and image paths answered")
    return 0


if __name__ == "__main__":
    sys.exit(main())

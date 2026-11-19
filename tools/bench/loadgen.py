#!/usr/bin/env python3
# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
"""Open-loop load generator for the p21 fake-engine performance gate.

The generator drives the *coordinator* HTTP surface (not the engine directly)
at a fixed target rate, so the measured end-to-end latency includes routing,
scheduler lookup and the engine leg for both runtimes.

* One keep-alive connection per worker thread (parity between stacks).
* Requests are paced with a monotonic deadline; falling behind shows up as
  ``achieved_rps < target_rps`` (``loadgen_saturated``), never as silent skew.
* ``--internal-count`` measures ``GET /v1/models``: that route is answered by
  the coordinator process itself (no engine round-trip), so its p99 is the
  in-process operation latency compared by the gate.
* ``--warmup`` runs the same loop first and throws the samples away.

The output is a single raw-result JSON consumed by ``tools/bench/summarize.sh``.
"""

from __future__ import annotations

import argparse
import http.client
import json
import math
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from urllib.parse import urlparse

CHAT_PATH = "/v1/chat/completions"
INTERNAL_PATH = "/v1/models"


def percentile(values: list[float], fraction: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    index = max(0, math.ceil(fraction * len(ordered)) - 1)
    return ordered[min(index, len(ordered) - 1)]


class Client:
    """One keep-alive HTTP connection per thread, re-created on failure."""

    def __init__(self, host: str, port: int, timeout: float) -> None:
        self.host = host
        self.port = port
        self.timeout = timeout
        self.local = threading.local()

    def _connection(self) -> http.client.HTTPConnection:
        connection = getattr(self.local, "connection", None)
        if connection is None:
            connection = http.client.HTTPConnection(self.host, self.port, timeout=self.timeout)
            self.local.connection = connection
        return connection

    def reset(self) -> None:
        connection = getattr(self.local, "connection", None)
        if connection is not None:
            try:
                connection.close()
            except OSError:
                pass
            self.local.connection = None

    def request(self, method: str, path: str, body: bytes | None) -> tuple[int, bytes, float]:
        headers = {"Content-Type": "application/json", "Connection": "keep-alive"}
        started = time.monotonic()
        try:
            connection = self._connection()
            connection.request(method, path, body=body, headers=headers)
            response = connection.getresponse()
            payload = response.read()
        except (OSError, http.client.HTTPException):
            self.reset()
            return 0, b"", (time.monotonic() - started) * 1000.0
        return response.status, payload, (time.monotonic() - started) * 1000.0


def completion_tokens(payload: bytes) -> int:
    try:
        document = json.loads(payload)
    except ValueError:
        return 0
    usage = document.get("usage") if isinstance(document, dict) else None
    if not isinstance(usage, dict):
        return 0
    value = usage.get("completion_tokens", usage.get("output_tokens", 0))
    try:
        return max(0, int(value))
    except (TypeError, ValueError):
        return 0


def run_phase(
    client: Client,
    model: str,
    duration_s: float,
    target_rps: float,
    workers: int,
) -> dict:
    body = json.dumps(
        {
            "model": model,
            "messages": [{"role": "user", "content": "Reply with OK."}],
            "max_tokens": 8,
        }
    ).encode()
    latencies: list[float] = []
    tokens = 0
    errors = 0
    lock = threading.Lock()

    def one() -> None:
        nonlocal tokens, errors
        status, payload, latency = client.request("POST", CHAT_PATH, body)
        completed = completion_tokens(payload)
        with lock:
            if status == 200:
                latencies.append(latency)
                tokens += completed
            else:
                errors += 1

    planned = max(1, int(round(duration_s * target_rps)))
    interval = 1.0 / target_rps
    started = time.monotonic()
    with ThreadPoolExecutor(max_workers=workers) as pool:
        for index in range(planned):
            deadline = started + index * interval
            delay = deadline - time.monotonic()
            if delay > 0:
                time.sleep(delay)
            pool.submit(one)
        # Submissions drained; the context manager joins every task.
    elapsed = max(time.monotonic() - started, 1e-9)
    return {
        "latencies": latencies,
        "tokens": tokens,
        "errors": errors,
        "requests": planned,
        "elapsed_s": elapsed,
    }


def internal_phase(client: Client, count: int) -> dict:
    latencies: list[float] = []
    errors = 0
    for _ in range(count):
        status, _payload, latency = client.request("GET", INTERNAL_PATH, None)
        if status == 200:
            latencies.append(latency)
        else:
            errors += 1
    return {"latencies": latencies, "errors": errors, "requests": count}


def main() -> int:
    parser = argparse.ArgumentParser(description="p21 fake-engine load generator")
    parser.add_argument("--endpoint", required=True, help="http://host:port of the coordinator")
    parser.add_argument("--model", required=True)
    parser.add_argument("--warmup", type=float, default=2.0)
    parser.add_argument("--duration", type=float, default=5.0)
    parser.add_argument("--rps", type=float, default=50.0)
    parser.add_argument("--internal-count", type=int, default=100)
    parser.add_argument("--workers", type=int, default=0)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()

    if args.duration <= 0 or args.rps <= 0 or args.warmup < 0:
        print("[FAIL] --duration/--rps must be positive and --warmup non-negative", file=sys.stderr)
        return 2
    parsed = urlparse(args.endpoint)
    if parsed.scheme != "http" or not parsed.hostname or parsed.port is None:
        print("[FAIL] --endpoint must be http://host:port", file=sys.stderr)
        return 2

    workers = args.workers or max(4, min(64, int(math.ceil(args.rps))))
    client = Client(parsed.hostname, int(parsed.port), timeout=60.0)

    if args.warmup > 0:
        run_phase(client, args.model, args.warmup, args.rps, workers)

    internal = internal_phase(client, args.internal_count)
    measured = run_phase(client, args.model, args.duration, args.rps, workers)

    latency = measured["latencies"]
    achieved = len(latency) / measured["elapsed_s"] if latency else 0.0
    report = {
        "schema": 1,
        "endpoint": args.endpoint,
        "model": args.model,
        "target_rps": args.rps,
        "duration_s": args.duration,
        "warmup_s": args.warmup,
        "workers": workers,
        "e2e": {
            "p99_ms": round(percentile(latency, 0.99), 6),
            "p50_ms": round(percentile(latency, 0.50), 6),
            "count": len(latency),
            "errors": measured["errors"],
            "achieved_rps": round(achieved, 6),
            "requested": measured["requests"],
        },
        "internal": {
            "p99_ms": round(percentile(internal["latencies"], 0.99), 6),
            "count": len(internal["latencies"]),
            "errors": internal["errors"],
        },
        "output_tok_s": round(measured["tokens"] / measured["elapsed_s"], 6),
        "loadgen_saturated": achieved < args.rps * 0.98,
    }
    with open(args.out, "w", encoding="utf-8", newline="\n") as handle:
        json.dump(report, handle, indent=2, sort_keys=True)
        handle.write("\n")
    print(
        "LOADGEN p99=%.3fms internal_p99=%.3fms rps=%.2f notes=%d errors=%d tok/s=%.2f"
        % (
            report["e2e"]["p99_ms"],
            report["internal"]["p99_ms"],
            achieved,
            report["e2e"]["count"],
            report["e2e"]["errors"],
            report["output_tok_s"],
        )
    )
    return 0 if report["e2e"]["errors"] == 0 and report["internal"]["errors"] == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())

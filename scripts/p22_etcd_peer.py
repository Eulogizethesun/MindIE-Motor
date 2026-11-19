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
"""Plain-Python reader for the p22 Rust-write -> Python-read etcd leg.

Unlike `scripts/p4_etcd_interop_peer.py` this reader must not import the frozen
`motor` package: p22 deletes it from the worktree. The frozen fixture already
carries the reference checksum for every case, so the read-back is a structural
comparison against that expectation through the etcd v3 JSON gateway.

The Rust half is `crates/motor-rt/examples/etcd_interop.rs` (`rust-write`).
"""

import argparse
import base64
import json
import sys
import urllib.request
from pathlib import Path

MIN_CASES = 200


def post(endpoint, path, payload):
    data = json.dumps(payload).encode("utf-8")
    request = urllib.request.Request(
        endpoint.rstrip("/") + path,
        data=data,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(request, timeout=10) as response:
        body = response.read()
    parsed = json.loads(body or b"{}")
    if "error" in parsed:
        raise RuntimeError("%s: %s" % (path, parsed["error"]))
    return parsed


def encode(value):
    return base64.b64encode(value).decode("ascii")


def decode(value):
    return base64.b64decode(value)


def range_end(prefix):
    data = bytearray(prefix.encode("utf-8"))
    for index in range(len(data) - 1, -1, -1):
        if data[index] < 0xFF:
            data[index] += 1
            return bytes(data)
    return b""


def read_prefix(endpoint, start):
    response = post(
        endpoint,
        "/v3/kv/range",
        {"key": encode(start.encode("utf-8")), "range_end": encode(range_end(start))},
    )
    return [
        (decode(item["key"]), decode(item["value"]))
        for item in response.get("kvs", [])
    ]


def main(argv):
    parser = argparse.ArgumentParser()
    parser.add_argument("--endpoint", required=True)
    parser.add_argument("--namespace", required=True)
    parser.add_argument("--job", default="gate")
    parser.add_argument("--fixture", default="fixtures/p4/etcd_checksum_cases.json")
    parser.add_argument("--out", default="out/p22-etcd-readback.json")
    args = parser.parse_args(argv)

    cases = json.loads(Path(args.fixture).read_text(encoding="utf-8")).get("cases")
    if not isinstance(cases, list) or len(cases) < MIN_CASES:
        raise SystemExit("%s: expected >= %d frozen cases" % (args.fixture, MIN_CASES))
    expected = {case["id"]: case for case in cases}
    start = "%s/%s/cases/" % (args.namespace, args.job)

    pairs = read_prefix(args.endpoint, start)
    mismatches = []
    equal = 0
    for raw_key, raw_value in pairs:
        key = raw_key.decode("utf-8")
        case_id = key[len(start):] if key.startswith(start) else key
        reference = expected.get(case_id)
        if reference is None:
            mismatches.append("%s: not in the frozen fixture" % case_id)
            continue
        try:
            payload = json.loads(raw_value.decode("utf-8"))
        except ValueError as error:
            mismatches.append("%s: unreadable payload: %s" % (case_id, error))
            continue
        problems = []
        if payload.get("checksum") != reference.get("expected_checksum"):
            problems.append(
                "checksum %r != fixture %r"
                % (payload.get("checksum"), reference.get("expected_checksum"))
            )
        for field in ("data", "version"):
            if payload.get(field) != reference.get(field):
                problems.append("%s differs from the fixture" % field)
        try:
            if float(payload.get("timestamp")) != float(reference.get("timestamp")):
                problems.append("timestamp differs from the fixture")
        except (TypeError, ValueError):
            problems.append("timestamp is not numeric")
        if problems:
            mismatches.append("%s: %s" % (case_id, "; ".join(problems)))
        else:
            equal += 1

    document = {
        "direction": "rust-to-python",
        "endpoint": args.endpoint,
        "namespace": args.namespace,
        "job": args.job,
        "count": len(pairs),
        "equal_count": equal,
        "mismatches": mismatches,
    }
    Path(args.out).parent.mkdir(parents=True, exist_ok=True)
    Path(args.out).write_text(
        json.dumps(document, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    if len(pairs) < MIN_CASES or mismatches:
        print(
            "[FAIL] p22-etcd-readback: %d/%d equal, %d mismatch(es); see %s"
            % (equal, len(pairs), len(mismatches), args.out),
            file=sys.stderr,
        )
        return 1
    print("P22_ETCD_CASES=%d" % len(pairs))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

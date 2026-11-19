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

"""
Python reference peer for the p4 live-etcd interop gate (PLAN.md p4-b1).

The Rust half is ``crates/motor-rt/examples/etcd_interop.rs``. Both halves talk
to a real single-node etcd through the v3 JSON gateway; this side computes the
reference ``PersistentState.calculate_checksum`` from the frozen Python source.

Directions
----------
``rust-to-python``
    Rust wrote ``ns/job/cases/<id>`` payloads with its own checksums. Read them
    back, recompute with the reference implementation and compare against both
    the stored checksum and the frozen fixture expectation.
``python-to-rust``
    Write the frozen corpus with reference checksums and emit the manifest the
    Rust side verifies.

The caller (``scripts/p4_etcd_interop.sh``) asserts ``count >= 200`` and an
empty mismatch list.
"""

import argparse
import base64
import json
import sys
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from motor.common.etcd.persistent_state import PersistentState  # noqa: E402


def post(endpoint, path, payload):
    """POST a JSON-gateway request and return the parsed response."""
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
        raise RuntimeError(f"{path}: {parsed['error']}")
    return parsed


def namespaced_key(namespace, job, key):
    """Mirror of the Python reference ``get_key_with_namespace_and_job_name``."""
    prefix = f"{namespace}/{job}/"
    if key.startswith(prefix):
        return key
    return f"{namespace}/{job}{key}"


def prefix_range_end(prefix):
    """Mirror of the Python reference ``_prefix_range_end``."""
    data = bytearray(prefix.encode("utf-8"))
    for index in range(len(data) - 1, -1, -1):
        if data[index] < 0xFF:
            data[index] += 1
            return bytes(data)
    return b""


def encode(value):
    """Base64-encode bytes for the gateway."""
    return base64.b64encode(value).decode("ascii")


def decode(value):
    """Base64-decode a gateway field."""
    return base64.b64decode(value)


def load_fixture(path):
    """Load ``cases`` from the frozen checksum fixture."""
    document = json.loads(Path(path).read_text(encoding="utf-8"))
    cases = document.get("cases")
    if not isinstance(cases, list) or len(cases) < 200:
        raise RuntimeError(f"{path}: expected at least 200 cases")
    return cases


def read_prefix(endpoint, start):
    """Read every key under ``start`` through the v3 range API."""
    response = post(
        endpoint,
        "/v3/kv/range",
        {"key": encode(start.encode("utf-8")), "range_end": encode(prefix_range_end(start))},
    )
    pairs = []
    for item in response.get("kvs", []):
        pairs.append((decode(item["key"]), decode(item["value"])))
    return pairs


def rust_to_python(args):
    """Verify what Rust wrote, using the frozen Python checksum."""
    cases = load_fixture(args.fixture)
    expected = {case["id"]: case["expected_checksum"] for case in cases}
    start = namespaced_key(args.namespace, args.job, "/cases/")
    mismatches = []
    equal = 0
    pairs = read_prefix(args.endpoint, start)
    for raw_key, raw_value in pairs:
        key = raw_key.decode("utf-8")
        case_id = key[len(start):] if key.startswith(start) else key
        try:
            payload = json.loads(raw_value.decode("utf-8"))
            state = PersistentState(
                data=payload["data"],
                version=payload["version"],
                timestamp=payload["timestamp"],
                checksum=payload["checksum"],
            )
            recomputed = state.calculate_checksum()
        except (KeyError, ValueError, TypeError) as error:
            mismatches.append(f"{case_id}: unreadable payload: {error}")
            continue
        reference = expected.get(case_id)
        if reference is None:
            mismatches.append(f"{case_id}: not in the frozen fixture")
        elif recomputed != payload["checksum"]:
            mismatches.append(f"{case_id}: python {recomputed} != rust {payload['checksum']}")
        elif recomputed != reference:
            mismatches.append(f"{case_id}: python {recomputed} != fixture {reference}")
        else:
            equal += 1
    result = {
        "direction": "rust-to-python",
        "endpoint": args.endpoint,
        "namespace": args.namespace,
        "job": args.job,
        "count": len(pairs),
        "equal_count": equal,
        "mismatches": mismatches,
    }
    write_json(args.out, result)
    if len(pairs) < 200 or mismatches:
        raise RuntimeError(
            f"rust-to-python: {equal}/{len(pairs)} equal, {len(mismatches)} mismatch(es); see {args.out}"
        )
    return result


def python_to_rust(args):
    """Write the frozen corpus with reference checksums for Rust to verify."""
    cases = load_fixture(args.fixture)
    manifest = []
    for case in cases:
        state = PersistentState(
            data=case["data"],
            version=case["version"],
            timestamp=case["timestamp"],
            checksum="",
        )
        checksum = state.calculate_checksum()
        payload = {
            "data": case["data"],
            "version": case["version"],
            "timestamp": case["timestamp"],
            "checksum": checksum,
        }
        key = namespaced_key(args.namespace, args.job, f"/cases/{case['id']}")
        post(
            args.endpoint,
            "/v3/kv/put",
            {
                "key": encode(key.encode("utf-8")),
                "value": encode(json.dumps(payload, ensure_ascii=False).encode("utf-8")),
            },
        )
        manifest.append({"id": case["id"], "checksum": checksum})
    document = {
        "direction": "python-to-rust",
        "endpoint": args.endpoint,
        "namespace": args.namespace,
        "job": args.job,
        "count": len(manifest),
        "cases": manifest,
    }
    write_json(args.out, document)
    if len(manifest) < 200:
        raise RuntimeError(f"python-to-rust: only {len(manifest)} cases written; see {args.out}")
    return document


def write_json(path, document):
    """Write one indented JSON artifact."""
    destination = Path(path)
    destination.parent.mkdir(parents=True, exist_ok=True)
    destination.write_text(json.dumps(document, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def main(argv=None):
    """Entry point."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--direction", choices=("rust-to-python", "python-to-rust"), required=True)
    parser.add_argument("--endpoint", required=True)
    parser.add_argument("--namespace", required=True)
    parser.add_argument("--job", required=True)
    parser.add_argument("--fixture", required=True)
    parser.add_argument("--out", required=True)
    args = parser.parse_args(argv)
    result = (
        rust_to_python(args) if args.direction == "rust-to-python" else python_to_rust(args)
    )
    print(f"[OK] {result['direction']}: {result['count']} cases -> {args.out}")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (RuntimeError, OSError, urllib.error.URLError) as error:
        print(f"[FAIL] {error}", file=sys.stderr)
        sys.exit(1)

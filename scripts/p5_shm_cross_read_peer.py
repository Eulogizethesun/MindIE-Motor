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
Cross-language peer for the workload SHM ledger (p5 gate).

Driven by ``crates/motor-conformance/tests/shm_cross_read.rs``. It uses the *shipped* Python
binding (``workload_shm/native.py``, ctypes) - not a re-implementation - so a Rust/Python
layout or ABI drift is caught on the real consumer path. Two directions:

  read  <name> <lib>:   attach with native.py, read header/entries, then parse the raw
                        ``/dev/shm/<name>`` bytes with ``layout.py``'s struct formats and
                        require a field-by-field/bit-exact match (the hexdump comparison).
  write <name> <lib>:   create with native.py, publish a snapshot, CAS one allocation, print
                        what was written, and exit without unlinking so the Rust side can
                        attach to the Python-created segment.

Exit codes: 0 = success, 2 = expected-failure surfaced (e.g. SchemaMismatch), 1 = mismatch.
"""

import importlib.util
import json
import os
import struct
import sys


def repo_root():
    return os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))


def load_native():
    """Load the shipped native.py module without importing the heavy package __init__."""
    root = repo_root()
    if root not in sys.path:
        sys.path.insert(0, root)
    path = os.path.join(root, "tools", "p5", "native.py")
    spec = importlib.util.spec_from_file_location("p5_workload_shm_native", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def load_layout():
    root = repo_root()
    if root not in sys.path:
        sys.path.insert(0, root)
    path = os.path.join(root, "tools", "p5", "layout.py")
    spec = importlib.util.spec_from_file_location("p5_workload_shm_layout", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def dev_shm_path(name):
    return os.path.join("/dev/shm", name.lstrip("/"))


def header_dict(native_shm):
    return dict(native_shm.read_header())


def entries_list(native_shm, count):
    return [dict(row) for row in native_shm.load_entries(count)]


def do_read(name, lib_path):
    native = load_native()
    layout = load_layout()
    lib = native.load_native_library(lib_path)
    try:
        shm = native.WorkloadShm.attach(name, lib=lib)
    except native.NativeWorkloadShmError as err:
        print("P5_CROSS_READ attach failed: %s" % err, file=sys.stderr)
        return 2

    header = header_dict(shm)
    count = int(header["entry_count"])
    entries = entries_list(shm, count)

    with open(dev_shm_path(name), "rb") as handle:
        raw = handle.read()

    problems = []
    expected_size = layout.HEADER_SIZE + layout.parse_max_entries(raw) * layout.ENTRY_SIZE \
        if hasattr(layout, "parse_max_entries") else None
    if expected_size is not None and len(raw) != expected_size:
        problems.append("raw size %d != %d" % (len(raw), expected_size))

    fields = struct.unpack(layout.HEADER_FMT, raw[: layout.HEADER_SIZE])
    (magic, schema, _padding, sequence, entry_count, max_entries, instance_version,
     heartbeat, prefill_seq, decode_seq, hybrid_seq) = fields
    if magic != layout.MAGIC:
        problems.append("raw magic %#x != %#x" % (magic, layout.MAGIC))
    if schema != layout.SCHEMA_VERSION:
        problems.append("raw schema %d != %d" % (schema, layout.SCHEMA_VERSION))
    if sequence != int(header["sequence"]):
        problems.append("raw sequence %d != %d" % (sequence, int(header["sequence"])))
    if entry_count != count:
        problems.append("raw entry_count %d != %d" % (entry_count, count))
    if instance_version != int(header["instance_version"]):
        problems.append("raw instance_version != native")
    if heartbeat != int(header["heartbeat"]):
        problems.append("raw heartbeat != native")
    if len(raw) != layout.HEADER_SIZE + max_entries * layout.ENTRY_SIZE:
        problems.append("raw file size disagrees with max_entries")

    for slot in range(count):
        off = layout.HEADER_SIZE + slot * layout.ENTRY_SIZE
        raw_entry = raw[off:off + layout.ENTRY_SIZE]
        (iid, eid, role, flags, generation, request_count, tokens, total_requests) = \
            struct.unpack(layout.ENTRY_FMT, raw_entry)
        row = entries[slot]
        for field, raw_value in (
            ("instance_id", iid), ("endpoint_id", eid), ("role", role), ("flags", flags),
            ("generation", generation), ("request_count", request_count),
            ("total_requests", total_requests),
        ):
            if int(row[field]) != raw_value:
                problems.append("slot %d %s raw=%r native=%r" % (slot, field, raw_value, row[field]))
        if struct.pack("<d", float(row["active_tokens"])) != raw_entry[16:24]:
            problems.append("slot %d active_tokens bits differ from the hexdump" % slot)

    payload = {
        "direction": "rust->python",
        "schema_version": int(header["schema_version"]),
        "sequence": int(header["sequence"]),
        "entry_count": count,
        "max_entries": max_entries,
        "instance_version": int(header["instance_version"]),
        "heartbeat": int(header["heartbeat"]),
        "entries": entries,
        "raw_hex": raw.hex(),
        "hexdump_ok": not problems,
        "problems": problems,
    }
    print("P5_JSON " + json.dumps(payload))
    shm.close(unlink=False)
    if problems:
        print("P5_CROSS_READ hexdump mismatch: %s" % "; ".join(problems), file=sys.stderr)
        return 1
    return 0


def do_write(name, lib_path):
    native = load_native()
    lib = native.load_native_library(lib_path)
    shm = native.WorkloadShm.create_v4(name, 8, lib=lib)
    shm.write_snapshot_v4(
        [
            (3, 30, native.ROLE_DECODE, 0, native.FLAG_VALID, 0.0),
            (4, 40, native.ROLE_ENCODE, 1, native.FLAG_VALID, 0.0),
        ]
    )
    status, actual = shm.cas_add(3, 30, 0, 0.0, 4.25)
    payload = {
        "direction": "python->rust",
        "create_rc": 0,
        "cas_status": status,
        "cas_actual": actual,
        "header": header_dict(shm),
        "entries": entries_list(shm, 2),
    }
    print("P5_JSON " + json.dumps(payload))
    sys.stdout.flush()
    # Keep the segment alive for the Rust side: skip close()/unlink. The OS unmaps on exit.
    os._exit(0)


def main(argv):
    if len(argv) < 4:
        print("usage: %s <read|write> <name> <lib>" % argv[0], file=sys.stderr)
        return 1
    mode, name, lib_path = argv[1], argv[2], argv[3]
    if mode == "read":
        return do_read(name, lib_path)
    if mode == "write":
        return do_write(name, lib_path)
    print("unknown mode %r" % mode, file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))

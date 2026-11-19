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
"""Generate the p11 standalone-id golden fixture from the frozen reference.

Dev-only (A10/A12): reads `motor/coordinator/register.py` as it exists in the
`python-reference` tree (the file is byte-identical to tag `bed3374c`) and
writes `fixtures/p11/request_id_golden.json`. Consumed by
`cargo test -p motor-conformance --test request_id_golden`.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
from pathlib import Path

CASES = [
    ("prefill", "10.10.0.11:8000"),
    ("prefill", "10.10.0.12:8000,10.10.0.11:8000"),
    ("decode", "10.10.0.12:8000"),
    ("prefill", "127.0.0.1:1"),
    ("decode", "10.10.0.12:8000,10.10.0.13:8001"),
    ("prefill", "0.0.0.0:65535"),
]

COMMIT = "bed3374ca0bd41b06dba99381a52d90cb5b7c62e"


def load_reference(root: Path):
    path = root / "motor" / "coordinator" / "register.py"
    spec = importlib.util.spec_from_file_location("motor_register_reference", path)
    if spec is None or spec.loader is None:
        raise SystemExit(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", default="fixtures/p11/request_id_golden.json")
    args = parser.parse_args(argv)
    root = Path(__file__).resolve().parents[1]
    reference = load_reference(root)
    cases = []
    for role, group in CASES:
        cases.append(
            {
                "role": role,
                "group": group,
                "expected_id": reference.derive_instance_id(role, group),
            }
        )
    payload = {
        "schema": 1,
        "reference_commit": COMMIT,
        "reference_file": "motor/coordinator/register.py",
        "namespace": reference.STANDALONE_ID_NAMESPACE,
        "mask": reference.STANDALONE_ID_MASK,
        "max_id": reference.STANDALONE_ID_NAMESPACE | reference.STANDALONE_ID_MASK,
        "cases": cases,
    }
    out = Path(args.out)
    if not out.is_absolute():
        out = root / out
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(payload, indent=2, sort_keys=False) + "\n", encoding="utf-8")
    print(f"[OK] wrote {out} ({len(cases)} cases)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

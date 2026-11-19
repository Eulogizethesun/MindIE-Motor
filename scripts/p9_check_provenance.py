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
"""Check that a contract run wrote a fresh Controller provenance row.

`tests/contract/controller/ft/` starts the real Controller through the runtime
dispatcher; a leg is only valid when `out/runtime_provenance.json` was rewritten
after the gate started (`mtime >= GATE_START_EPOCH`) and the `controller`
component reports the expected `actual` runtime. The rust leg additionally
requires a non-empty `binary_sha256` and no degradation.

    p9_check_provenance.py <provenance.json> <gate_start_epoch> <component> [--expect rust|python]
"""

from __future__ import annotations

import json
import os
import sys


def main(argv: list[str]) -> int:
    expected = "rust"
    if "--expect" in argv:
        index = argv.index("--expect")
        if index + 1 >= len(argv):
            print("usage: p9_check_provenance.py <provenance> <epoch> <component> [--expect rust|python]", file=sys.stderr)
            return 64
        expected = argv[index + 1]
        del argv[index : index + 2]
    if len(argv) != 3:
        print("usage: p9_check_provenance.py <provenance> <epoch> <component> [--expect rust|python]", file=sys.stderr)
        return 64
    if expected not in ("rust", "python"):
        print(f"[FAIL] unsupported expected runtime {expected!r}", file=sys.stderr)
        return 64
    path, raw_epoch, component = argv
    try:
        epoch = int(raw_epoch)
    except ValueError:
        print(f"[FAIL] gate start epoch {raw_epoch!r} is not an integer", file=sys.stderr)
        return 1
    if not os.path.isfile(path):
        print(f"[FAIL] provenance {path} does not exist", file=sys.stderr)
        return 1
    try:
        mtime = os.stat(path).st_mtime
        document = json.load(open(path, encoding="utf-8"))
    except (OSError, ValueError) as exc:
        print(f"[FAIL] cannot read provenance {path}: {exc}", file=sys.stderr)
        return 1
    if mtime < epoch:
        print(
            f"[FAIL] provenance is stale: mtime={mtime:.0f} < gate start {epoch}",
            file=sys.stderr,
        )
        return 1
    row = (document.get("components") or {}).get(component)
    if not isinstance(row, dict):
        print(f"[FAIL] provenance has no component row {component!r}", file=sys.stderr)
        return 1
    if row.get("actual") != expected:
        print(
            f"[FAIL] provenance {component}.actual={row.get('actual')!r}, expected {expected!r}",
            file=sys.stderr,
        )
        return 1
    if expected == "rust":
        if row.get("degraded"):
            print(f"[FAIL] provenance {component}.degraded is true", file=sys.stderr)
            return 1
        if not row.get("binary_sha256"):
            print(f"[FAIL] provenance {component}.binary_sha256 is empty", file=sys.stderr)
            return 1
    print(
        f"[OK] provenance {component} actual={expected} fresh "
        f"(mtime={mtime:.0f} >= {epoch}, binary_sha256={row.get('binary_sha256')})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

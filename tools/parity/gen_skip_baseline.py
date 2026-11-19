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
"""Freeze the pytest skip set into fixtures/skip-baseline.json (A12 item 9).

The baseline is a **per-nodeid** snapshot taken at p0. Later phases assert
`skipped == 0` or `skipped nodeids subset-of baseline`; anything new is a
failure until it is deliberately added here (with a reason) by a plan change.

Input is a JUnit XML produced by pytest, e.g.:

    python -m pytest tests -q --continue-on-collection-errors \
        --junitxml=out/pytest-skip.xml
    python -I tools/parity/gen_skip_baseline.py --junit out/pytest-skip.xml

Run from the repository root. Never hand-edit the generated file.
"""

from __future__ import annotations

import argparse
import json
import platform
import sys
import xml.etree.ElementTree as ET
from pathlib import Path


def _test_files(root: Path):
    """Posix paths of every pytest module under tests/."""
    return {path.relative_to(root).as_posix() for path in sorted((root / "tests").rglob("test_*.py"))}


def _nodeid(classname: str, name: str, test_files: set[str]) -> tuple[str, bool]:
    parts = [part for part in classname.split(".") if part]
    for size in range(len(parts), 0, -1):
        candidate = "/".join(parts[:size]) + ".py"
        if candidate in test_files:
            classes = parts[size:]
            pieces = [candidate, *classes, name]
            return "::".join(pieces), True
    # Unknown layout: keep the raw identity so the entry is still auditable.
    return "::".join([classname, name]), False


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--junit", required=True, help="pytest --junitxml output")
    parser.add_argument("--out", default="fixtures/skip-baseline.json")
    parser.add_argument(
        "--platform",
        default=sys.platform,
        help="append-only platform shard name (default: sys.platform)",
    )
    args = parser.parse_args()

    root = Path.cwd()
    junit = Path(args.junit)
    if not junit.is_file():
        print(f"[ERROR] missing junit file: {junit}", file=sys.stderr)
        return 2

    test_files = _test_files(root)
    if not test_files:
        print("[ERROR] no tests/**/test_*.py found; run from the repository root", file=sys.stderr)
        return 2

    tree = ET.parse(junit)
    entries = []
    unknown = []
    for case in tree.iter("testcase"):
        skipped = case.find("skipped")
        if skipped is None:
            continue
        nodeid, resolved = _nodeid(case.get("classname", ""), case.get("name", ""), test_files)
        if not resolved:
            unknown.append(nodeid)
        reason = (skipped.get("message") or skipped.get("type") or "").strip()
        reason = " ".join(reason.split())
        entries.append({"nodeid": nodeid, "reason": reason[:200]})

    # Deterministic output: same run -> byte-identical file.
    entries.sort(key=lambda item: item["nodeid"])
    out = Path(args.out)
    platforms: dict[str, dict] = {}
    if out.is_file():
        try:
            existing = json.loads(out.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            existing = {}
        if isinstance(existing.get("platforms"), dict):
            platforms = dict(existing["platforms"])
        elif existing.get("skips") is not None:
            # Schema 1 migration: the legacy file is one implicit platform.
            platforms = {
                existing.get("host_os") or args.platform: {
                    "python_version": existing.get("python_version", "unknown"),
                    "test_files": existing.get("test_files", len(test_files)),
                    "skip_count": existing.get("skip_count", len(existing["skips"])),
                    "skips": existing["skips"],
                }
            }
    # Append-only: replace only the selected platform shard, never other platforms.
    platforms[args.platform] = {
        "python_version": platform.python_version(),
        "test_files": len(test_files),
        "skip_count": len(entries),
        "skips": entries,
    }
    payload = {
        "schema": 2,
        "source": "python -m pytest tests -q --continue-on-collection-errors --junitxml=<run>",
        "platforms": platforms,
    }
    out.parent.mkdir(parents=True, exist_ok=True)
    with out.open("w", encoding="utf-8", newline="\n") as handle:
        json.dump(payload, handle, ensure_ascii=False, indent=2, sort_keys=False)
        handle.write("\n")

    print(f"[OK] {len(entries)} skipped nodeids -> {out} ({args.platform} shard)")
    if unknown:
        for nodeid in unknown:
            print(f"[WARN] could not resolve a tests/ file for {nodeid}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

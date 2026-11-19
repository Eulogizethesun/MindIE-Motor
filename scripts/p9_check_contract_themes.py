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
"""Count the p9 Controller FT contract themes present in a pytest junit file.

A theme is the test module (`test_<theme>_contract`); the p9 gate requires the
three delivered themes and at least ten executed cases. Used by
`scripts/p9_gate.sh` and its `--selftest` counterexample.
"""

from __future__ import annotations

import sys
import xml.etree.ElementTree as ET

REQUIRED_THEMES = {"fault_tolerance_status", "software_fault", "ft_recover"}
MIN_CASES = 10


def themes(document) -> tuple[set[str], int]:
    found: set[str] = set()
    cases = 0
    for case in document.iter("testcase"):
        cases += 1
        classname = case.get("classname", "")
        marker = "tests.contract.controller.ft.test_"
        if marker not in classname:
            continue
        tail = classname.split(marker, 1)[1]
        if "_contract" in tail:
            found.add(tail.split("_contract", 1)[0])
    return found, cases


def main(argv: list[str]) -> int:
    if len(argv) != 1:
        print("usage: p9_check_contract_themes.py <junit.xml>", file=sys.stderr)
        return 64
    try:
        document = ET.parse(argv[0]).getroot()
    except (OSError, ET.ParseError) as exc:
        print(f"[FAIL] cannot read junit {argv[0]}: {exc}", file=sys.stderr)
        return 1
    found, cases = themes(document)
    missing = REQUIRED_THEMES - found
    if missing:
        print(f"[FAIL] missing p9 contract theme(s): {', '.join(sorted(missing))}", file=sys.stderr)
        return 1
    if cases < MIN_CASES:
        print(f"[FAIL] only {cases} contract case(s); p9 requires >= {MIN_CASES}", file=sys.stderr)
        return 1
    print(f"[OK] p9 contract themes {', '.join(sorted(found))} ({cases} cases)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

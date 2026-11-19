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
"""Machine check for `fixtures/p10/strategy_matrix.json` (p10).

Validates the fixture envelope, the frozen reference identity and the full
cross product of the strategy table. Used by `scripts/p10_gate.sh` and its
`--selftest` counterexample.

Exit 0 = valid; 1 = contract violation; 2 = usage/setup error.
"""

from __future__ import annotations

import json
import pathlib
import re
import sys

KNOWN_STRATEGIES = {
    "ScaleP2DStrategy",
    "TokenReinferenceStrategy",
    "EngineRelaunchStrategy",
    "EngineFastRecoveryStrategy",
    "DpScaleDownStrategy",
    "InstanceReconfigurationStrategy",
    "NmSuicideStrategy",
}
LEVELS = list(range(7))
FAULT_CODES = [0, 0x1000001, 0x1000002, 0x81078603, 0x00F1FEF5, 0x08520003, 0x12345678]
ROLE_SCENARIOS = [
    ("prefill", 1),
    ("decode", 1),
    ("union", 1),
    ("union", 2),
    ("encode", 1),
    (None, 0),
]
HARDWARE_TYPES = ["800I_A2", "800I_A3", ""]
FLAG_KEYS = {"enable_scale_p2d", "enable_token_reinference", "enable_engine_relaunch"}
CASE_KEYS = {
    "level",
    "fault_code",
    "role",
    "node_managers",
    "hardware_type",
    "flags",
    "strategy",
}
HEX64 = re.compile(r"^[0-9a-f]{64}$")


def fail(message: str) -> int:
    print("[FAIL] %s" % message, file=sys.stderr)
    return 1


def check(path: pathlib.Path) -> int:
    if not path.is_file():
        return fail("missing fixture %s" % path)
    try:
        document = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        return fail("cannot read %s: %s" % (path, error))
    if document.get("schema") != 1:
        return fail("fixture schema must be 1")
    if document.get("phase") != "p10":
        return fail("fixture phase must be p10")
    reference = document.get("reference") or {}
    if reference.get("tag") != "python-reference":
        return fail("fixture must be bound to the python-reference tag")
    for field in ("strategy_sha256", "base_sha256"):
        if not HEX64.match(str(reference.get(field, ""))):
            return fail("reference.%s must be a 64-hex digest" % field)
    if not re.fullmatch(r"[0-9a-f]{40}", str(reference.get("commit", ""))):
        return fail("reference.commit must be a 40-hex commit id")

    cases = document.get("cases")
    if not isinstance(cases, list) or not cases:
        return fail("cases must be a non-empty list")
    expected_count = (
        len(LEVELS)
        * len(ROLE_SCENARIOS)
        * len(FAULT_CODES)
        * len(HARDWARE_TYPES)
        * 4
    )
    if len(cases) != expected_count:
        return fail("expected %d cases, found %d" % (expected_count, len(cases)))

    seen = set()
    strategies = set()
    for index, case in enumerate(cases):
        if not isinstance(case, dict) or set(case) != CASE_KEYS:
            return fail("case %d does not carry the fixed key set" % index)
        key = (
            case["level"],
            case["role"],
            case["node_managers"],
            case["fault_code"],
            case["hardware_type"],
            tuple(sorted(case["flags"].items())),
        )
        if key in seen:
            return fail("duplicate case at index %d" % index)
        seen.add(key)
        if case["level"] not in LEVELS:
            return fail("case %d has an unknown fault level" % index)
        if (case["role"], case["node_managers"]) not in ROLE_SCENARIOS:
            return fail("case %d has an unknown role scenario" % index)
        if case["hardware_type"] not in HARDWARE_TYPES:
            return fail("case %d has an unknown hardware type" % index)
        if set(case["flags"]) != FLAG_KEYS:
            return fail("case %d flags are incomplete" % index)
        strategy = case["strategy"]
        if strategy is not None:
            if strategy not in KNOWN_STRATEGIES:
                return fail("case %d names an unknown strategy %r" % (index, strategy))
            strategies.add(strategy)

    required = {"ScaleP2DStrategy", "TokenReinferenceStrategy", "EngineRelaunchStrategy", "NmSuicideStrategy"}
    missing = required - strategies
    if missing:
        return fail("fixture never selects %s" % ", ".join(sorted(missing)))
    print(
        "[OK] p10 strategy matrix: %d cases, %d strategies selected"
        % (len(cases), len(strategies))
    )
    return 0


def main(argv: list[str]) -> int:
    if len(argv) != 1:
        print("usage: p10_check_matrix.py <fixture.json>", file=sys.stderr)
        return 2
    return check(pathlib.Path(argv[0]))


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

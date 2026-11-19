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
"""Freeze the controller transition table from the Python reference (p8).

The table is read with `ast` (no import, so no ETCD/client side effects) from
`motor/controller/core/instance_manager.py` at the `python-reference` tag when
git is available, otherwise from the working tree. Output order is the Python
literal order so the Rust table can be diffed cell by cell.
"""

from __future__ import annotations

import argparse
import ast
import json
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
SOURCE = "motor/controller/core/instance_manager.py"
PHASE = "p8"
OUTPUT = ROOT / "fixtures" / "p8" / "state_machine_matrix.json"

STATUS_VALUES = {
    "INITIAL": "initial",
    "INACTIVE": "inactive",
    "ACTIVE": "active",
    "PAUSED": "paused",
    "DELETED": "deleted",
}

EVENT_VALUES = {
    "INSTANCE_INIT": "instance_init",
    "INSTANCE_HEARTBEAT_TIMEOUT": "instance_heartbeat_timeout",
    "INSTANCE_NORMAL": "instance_normal",
    "INSTANCE_ABNORMAL": "instance_abnormal",
    "INSTANCE_PAUSED": "instance_paused",
    "INSTANCE_RESUMED": "instance_resumed",
}


def read_reference() -> tuple[str, str]:
    try:
        tag = subprocess.run(
            ["git", "rev-parse", "python-reference^{commit}"],
            cwd=ROOT,
            check=True,
            capture_output=True,
            text=True,
            encoding="utf-8",
        ).stdout.strip()
        text = subprocess.run(
            ["git", "show", f"{tag}:{SOURCE}"],
            cwd=ROOT,
            check=True,
            capture_output=True,
            text=True,
            encoding="utf-8",
        ).stdout
        return text, tag
    except (subprocess.CalledProcessError, FileNotFoundError):
        return (ROOT / SOURCE).read_text(encoding="utf-8"), ""


def member(node: ast.AST) -> str:
    if isinstance(node, ast.Attribute):
        return node.attr
    raise ValueError(f"expected an enum attribute, got {ast.dump(node)}")


def extract(text: str) -> list[dict[str, str]]:
    module = ast.parse(text)
    manager = next(
        node
        for node in module.body
        if isinstance(node, ast.ClassDef) and node.name == "InstanceManager"
    )
    assignment = None
    for node in ast.walk(manager):
        if isinstance(node, ast.Assign):
            targets = [target for target in node.targets if isinstance(target, ast.Attribute)]
            if any(target.attr == "transitions" for target in targets):
                assignment = node
                break
        elif isinstance(node, ast.AnnAssign):
            target = node.target
            if isinstance(target, ast.Attribute) and target.attr == "transitions":
                assignment = node
                break
    if assignment is None or not isinstance(assignment.value, ast.Dict):
        raise SystemExit("[FAIL] InstanceManager.transitions dict not found")

    transitions = []
    for key, value in zip(assignment.value.keys, assignment.value.values):
        if not isinstance(key, ast.Tuple) or len(key.elts) != 2:
            raise SystemExit(f"[FAIL] unexpected transition key {ast.dump(key)}")
        status = STATUS_VALUES[member(key.elts[0])]
        event = EVENT_VALUES[member(key.elts[1])]
        target = STATUS_VALUES[member(value)]
        transitions.append({"from": status, "event": event, "to": target})
    return transitions


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="verify the checked-in fixture")
    args = parser.parse_args(argv)

    text, commit = read_reference()
    transitions = extract(text)
    payload = {
        "schema": 1,
        "phase": PHASE,
        "reference": SOURCE + ":InstanceManager.transitions",
        "python_reference_commit": commit,
        "transition_count": len(transitions),
        "states": list(STATUS_VALUES.values()),
        "events": list(EVENT_VALUES.values()),
        "transitions": transitions,
    }
    rendered = json.dumps(payload, indent=2) + "\n"
    if args.check:
        existing = OUTPUT.read_text(encoding="utf-8")
        if existing != rendered:
            print(f"[FAIL] fixture drifted: {OUTPUT}", file=sys.stderr)
            return 1
        print(f"[OK] fixture matches the reference ({len(transitions)} transitions)")
        return 0
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    # Repo fixtures are LF-only (`.gitattributes` eol=lf); bypass Windows
    # newline translation so the recorded sha256 matches the git blob.
    OUTPUT.write_bytes(rendered.encode("utf-8"))
    print(f"[OK] wrote {OUTPUT.relative_to(ROOT)} ({len(transitions)} transitions)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

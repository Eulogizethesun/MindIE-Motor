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
"""A12.11: every `--test` target must list at least one test (PLAN.md, 21st revision).

    python -I scripts/check_test_targets.py [--root .]
    python -I scripts/check_test_targets.py --selftest

A named `cargo test -p X --test T` exits 0 even when the target contains zero
tests, so "the gate ran" proves nothing on its own. This helper enumerates every
integration-test target from `cargo metadata` and runs `cargo test ... -- --list`
for it; a target that lists no `: test` entry is a hard failure.

Exit 0 = every test target is non-empty; 1 = an empty target or no targets at all;
2 = setup/metadata error.
"""

from __future__ import annotations

import argparse
import json
import pathlib
import re
import subprocess
import sys

LIST_LINE_RE = re.compile(r":\s*test\s*$")


def count_tests(listing: str) -> int:
    """Count libtest `--list` entries (`<name>: test`)."""
    return sum(1 for line in listing.splitlines() if LIST_LINE_RE.search(line))


def evaluate_counts(targets: list[tuple[str, int]]) -> list[str]:
    errors: list[str] = []
    if not targets:
        errors.append("no integration-test targets found; a crate without tests cannot be green")
    for name, count in targets:
        if count < 1:
            errors.append("%s lists %d test(s); a --test target must list >= 1 (A12.11)" % (name, count))
    return errors


def cargo_metadata(root: pathlib.Path) -> dict:
    raw = subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"],
        cwd=str(root),
    )
    return json.loads(raw)


def list_workspace_targets(root: pathlib.Path) -> list[tuple[str, int]]:
    document = cargo_metadata(root)
    results: list[tuple[str, int]] = []
    for package in document["packages"]:
        package_name = package["name"]
        for target in package["targets"]:
            if "test" not in target["kind"]:
                continue
            command = ["cargo", "test", "-p", package_name, "--test", target["name"], "--locked"]
            required = target.get("required-features") or []
            if required:
                command += ["--features", ",".join(required)]
            command += ["--", "--list"]
            proc = subprocess.run(
                command,
                cwd=str(root),
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                encoding="utf-8",
                errors="replace",
                check=False,
            )
            label = "%s --test %s" % (package_name, target["name"])
            if proc.returncode != 0:
                results.append((label + " (--list failed: rc=%d)" % proc.returncode, -1))
                continue
            results.append((label, count_tests(proc.stdout)))
    return results


def run_selftest() -> int:
    failures = 0
    cases = [
        ("single non-empty target", [("pkg --test t", 3)], True),
        ("empty target", [("pkg --test t", 0)], False),
        ("no targets at all", [], False),
    ]
    for name, targets, want_ok in cases:
        ok = not evaluate_counts(targets)
        if ok != want_ok:
            failures += 1
            print("[FAIL] selftest %r: ok=%s want=%s" % (name, ok, want_ok), file=sys.stderr)
        else:
            print("[OK] selftest %r ok=%s" % (name, ok))
    # The parser must ignore bench entries and non-matching lines.
    listing = "tests::a: test\ntests::b: test\nbenches::bench: bench\n\n3 tests, 1 benchmark\n"
    if count_tests(listing) != 2:
        failures += 1
        print("[FAIL] selftest 'listing parser': want 2 tests", file=sys.stderr)
    else:
        print("[OK] selftest 'listing parser' counts 2 tests")
    if failures:
        print("[FAIL] test-target selftest: %d case(s) wrong" % failures, file=sys.stderr)
        return 1
    print("[OK] test-target selftest: A12.11 counterexamples behaved as specified")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=".", help="repository root")
    parser.add_argument("--selftest", action="store_true", help="run contract counterexamples")
    args = parser.parse_args()

    if args.selftest:
        return run_selftest()
    root = pathlib.Path(args.root)
    try:
        targets = list_workspace_targets(root)
    except (OSError, subprocess.CalledProcessError, ValueError, KeyError) as exc:
        print("[FAIL] cannot enumerate test targets: %s" % exc, file=sys.stderr)
        return 2
    errors = evaluate_counts(targets)
    if errors:
        for message in errors:
            print("[FAIL] %s" % message, file=sys.stderr)
        return 1
    print("[OK] %d test target(s), each lists >= 1 test (A12.11)" % len(targets))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

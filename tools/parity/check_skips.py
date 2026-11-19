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
"""Assert `skip set subset-of the platform shard in fixtures/skip-baseline.json` (A12 item 9).

    python -I tools/parity/check_skips.py --junit out/pytest.xml
    python -I tools/parity/check_skips.py --junit out/pytest.xml --platform linux
    python -I tools/parity/check_skips.py --junit out/pytest.xml \
        --baseline fixtures/skip-baseline.json --platform win32
    python -I tools/parity/check_skips.py --selftest

The baseline is append-only per platform (`platforms.<platform>.skips`). A new
platform first needs its own shard captured from a 0-collection-error run; until
then this gate exits 2 rather than silently accepting every skip.

Exit 0 when every skipped nodeid is frozen in the baseline (or nothing skipped).
Exit 1 when a new skip appears; the fix is to make the test run, not to add it
to the baseline. Exit 2 on setup/parse errors.
"""

from __future__ import annotations

import argparse
import json
import pathlib
import sys
import xml.etree.ElementTree as ET


def _test_files(root: pathlib.Path):
    return {path.relative_to(root).as_posix() for path in sorted((root / "tests").rglob("test_*.py"))}


def _nodeid(classname: str, name: str, test_files: set[str]) -> str:
    parts = [part for part in classname.split(".") if part]
    for size in range(len(parts), 0, -1):
        candidate = "/".join(parts[:size]) + ".py"
        if candidate in test_files:
            return "::".join([candidate, *parts[size:], name])
    return "::".join([classname, name])


def select_shard(baseline: dict, platform: str) -> list[dict]:
    platforms = baseline.get("platforms")
    if isinstance(platforms, dict):
        if platform not in platforms:
            raise ValueError(
                "baseline has no %r platform shard (append one from a 0-collection-error run)"
                % platform
            )
        shard = platforms[platform]
        if not isinstance(shard, dict):
            raise ValueError("platform shard %r must be an object" % platform)
        skips = shard.get("skips")
        if not isinstance(skips, list):
            raise ValueError("platform shard %r has no 'skips' array" % platform)
        declared = shard.get("skip_count")
        if isinstance(declared, int) and declared != len(skips):
            raise ValueError(
                "platform shard %r declares skip_count=%d but lists %d"
                % (platform, declared, len(skips))
            )
        return skips
    # Legacy schema 1: one implicit platform.
    host_os = baseline.get("host_os")
    if host_os and host_os != platform:
        raise ValueError(
            "legacy baseline was captured on %r but --platform is %r; migrate it to platforms{}"
            % (host_os, platform)
        )
    skips = baseline.get("skips")
    if not isinstance(skips, list):
        raise ValueError("legacy baseline has no 'skips' array")
    return skips


def evaluate(junit: pathlib.Path, baseline_path: pathlib.Path, platform: str, root: pathlib.Path) -> tuple[int, list[str]]:
    if not junit.is_file():
        return 2, ["missing junit file: %s" % junit]
    if not baseline_path.is_file():
        return 2, ["missing skip baseline: %s" % baseline_path]
    try:
        baseline = json.loads(baseline_path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        return 2, ["cannot parse %s: %s" % (baseline_path, exc)]
    try:
        skips = select_shard(baseline, platform)
    except ValueError as exc:
        return 2, [str(exc)]
    frozen = {item["nodeid"] for item in skips if isinstance(item, dict) and item.get("nodeid")}
    test_files = _test_files(root)
    try:
        observed = []
        for case in ET.parse(junit).iter("testcase"):
            if case.find("skipped") is None:
                continue
            observed.append(_nodeid(case.get("classname", ""), case.get("name", ""), test_files))
    except (OSError, ET.ParseError) as exc:
        return 2, ["cannot parse %s: %s" % (junit, exc)]

    new_skips = sorted(set(observed) - frozen)
    if new_skips:
        messages = ["skip not in baseline: %s" % nodeid for nodeid in new_skips]
        messages.append(
            "%d new skip(s); fix the test or extend the %s baseline by plan change"
            % (len(new_skips), platform)
        )
        return 1, messages
    return 0, [
        "[OK] %d skipped nodeid(s) are all within %s (%s shard, %d frozen)"
        % (len(observed), baseline_path, platform, len(frozen))
    ]


def run_selftest() -> int:
    import tempfile

    root = pathlib.Path(".")
    test_files = _test_files(root)
    tempdir = pathlib.Path(tempfile.mkdtemp(prefix=".skip-baseline-selftest-"))
    baseline_path = tempdir / "skip-baseline.json"
    baseline = {
        "schema": 2,
        "platforms": {
            "win32": {
                "python_version": "3.14.4",
                "test_files": len(test_files),
                "skip_count": 1,
                "skips": [{"nodeid": "tests/common/utils/test_config_watcher.py::test_skip", "reason": "x"}],
            }
        },
    }
    baseline_path.write_text(json.dumps(baseline), encoding="utf-8")
    failures = 0

    def junit_text(names: list[str]) -> str:
        cases = "".join(
            '<testcase classname="tests.common.utils.test_config_watcher" name="%s"><skipped message="x"/></testcase>'
            % name
            for name in names
        )
        return '<?xml version="1.0" encoding="utf-8"?><testsuites><testsuite name="pytest">%s</testsuite></testsuites>' % cases

    def run(name, names, platform="win32", want=0, document=None):
        nonlocal failures
        candidate = tempdir / "skip.xml"
        candidate.write_text(junit_text(names), encoding="utf-8")
        path = baseline_path
        if document is not None:
            path = tempdir / "other.json"
            path.write_text(json.dumps(document), encoding="utf-8")
        rc, messages = evaluate(candidate, path, platform, root)
        if rc != want:
            failures += 1
            print("[FAIL] selftest %r: rc=%d want=%d: %s" % (name, rc, want, "; ".join(messages)), file=sys.stderr)
        else:
            print("[OK] selftest %r rc=%d" % (name, rc))

    run("frozen skip", ["test_skip"])
    run("new skip", ["test_skip", "test_new"], want=1)
    run("unknown platform", ["test_skip"], platform="linux", want=2)
    run(
        "skip_count mismatch",
        ["test_skip"],
        document={
            "schema": 2,
            "platforms": {"win32": {"skip_count": 2, "skips": [{"nodeid": "tests/common/utils/test_config_watcher.py::test_skip"}]}},
        },
        want=2,
    )
    run(
        "legacy platform mismatch",
        ["test_skip"],
        document={"schema": 1, "host_os": "linux", "skips": []},
        want=2,
    )

    for path in tempdir.glob("*"):
        path.unlink()
    tempdir.rmdir()
    if failures:
        print("[FAIL] skip-baseline selftest: %d case(s) wrong" % failures, file=sys.stderr)
        return 1
    print("[OK] skip-baseline selftest: contract counterexamples behaved as specified")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--junit", help="pytest --junitxml output")
    parser.add_argument("--platform", default=sys.platform, help="platform shard name (default: sys.platform)")
    parser.add_argument("--baseline", default="fixtures/skip-baseline.json")
    parser.add_argument("--selftest", action="store_true", help="run contract counterexamples")
    args = parser.parse_args()

    if args.selftest:
        return run_selftest()
    if not args.junit:
        parser.error("--junit is required unless --selftest is used")
    rc, messages = evaluate(
        pathlib.Path(args.junit), pathlib.Path(args.baseline), args.platform, pathlib.Path.cwd()
    )
    for message in messages:
        stream = sys.stdout if rc == 0 else sys.stderr
        print(message, file=stream)
    return rc


if __name__ == "__main__":
    raise SystemExit(main())

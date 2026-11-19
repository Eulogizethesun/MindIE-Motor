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
"""Assert "no new pytest failure relative to the platform baseline" (PLAN.md A12/G6).

    python -I scripts/check_pytest_baseline.py --junit out/pytest-p0.xml
    python -I scripts/check_pytest_baseline.py --junit out/pytest-p0.xml --platform linux
    python -I scripts/check_pytest_baseline.py --junit out/pytest-p0.xml \
        --baseline parity/baseline/pytest-baseline.win32.json --platform win32
    python -I scripts/check_pytest_baseline.py --selftest

The predicate is *new failures == 0* against the append-only platform shard
`parity/baseline/pytest-baseline.<platform>.json`. An absolute `exit 0` is only
the special case where that platform's `failures` array is empty; a known
platform failure must NOT be required to disappear on Linux.

The JUnit file must also be fresh enough to be evidence: its `testcase` count must
be >= the baseline `total`, and `<testsuite errors>` must be 0. A subset JUnit or
a JUnit with collection errors cannot prove the baseline.

Exit 0 = no new failure; 1 = at least one new failure / stale or invalid JUnit;
2 = setup/parse error.
"""

from __future__ import annotations

import argparse
import json
import pathlib
import re
import sys
import xml.etree.ElementTree as ET

ANSI_RE = re.compile(r"\x1b\[[0-9;]*m")
FAIL_LINE_RE = re.compile(r"(?:^|\s)(?:FAILED|ERROR)\s+(tests/\S+?\.py(?:::[^\s]+)?)")
COUNT_RE = re.compile(r"(\d+)\s+(failed|error|errors)\b")
REQUIRED_FIELDS = ("platform", "python_version", "total", "collection_errors", "failures", "phrase")


def _test_files(root: pathlib.Path) -> set[str]:
    return {path.relative_to(root).as_posix() for path in sorted((root / "tests").rglob("test_*.py"))}


def _nodeid(classname: str, name: str, test_files: set[str]) -> str:
    parts = [part for part in classname.split(".") if part]
    for size in range(len(parts), 0, -1):
        candidate = "/".join(parts[:size]) + ".py"
        if candidate in test_files:
            return "::".join([candidate, *parts[size:], name])
    return "::".join([classname, name])


def parse_legacy_log(path: pathlib.Path) -> dict:
    """Parse the pre-JSON win32 capture (kept only for the migration commit)."""
    text = ANSI_RE.sub("", path.read_text(encoding="utf-8", errors="replace"))
    failures = {match.group(1) for match in FAIL_LINE_RE.finditer(text)}
    counts: dict[str, int] = {}
    for match in COUNT_RE.finditer(text):
        counts[match.group(2)] = counts.get(match.group(2), 0) + int(match.group(1))
    if not failures and not any(counts.values()):
        raise ValueError("baseline contains neither FAILED/ERROR lines nor a failure summary")
    failed = counts.get("failed", 0) + counts.get("error", 0) + counts.get("errors", 0)
    if failed and failed != len(failures):
        raise ValueError(
            "summary declares %d failure(s) but %d distinct nodeid(s) were parsed"
            % (failed, len(failures))
        )
    return {
        "platform": "win32",
        "python_version": "unknown",
        "total": 0,
        "collection_errors": 0,
        "failures": sorted(failures),
        "phrase": text.strip().splitlines()[-1] if text.strip() else "",
    }


def load_baseline(path: pathlib.Path, platform: str) -> dict:
    if path.suffix != ".json":
        document = parse_legacy_log(path)
        if document["platform"] != platform:
            raise ValueError(
                "legacy baseline is %r but --platform is %r" % (document["platform"], platform)
            )
        return document
    document = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(document, dict):
        raise ValueError("baseline must be a JSON object")
    missing = [field for field in REQUIRED_FIELDS if field not in document]
    if missing:
        raise ValueError("baseline is missing field(s): %s" % ", ".join(missing))
    if document["platform"] != platform:
        raise ValueError(
            "baseline platform %r does not match --platform %r"
            % (document["platform"], platform)
        )
    if not isinstance(document["total"], int) or isinstance(document["total"], bool) or document["total"] < 0:
        raise ValueError("baseline total must be a non-negative integer")
    if document["collection_errors"] != 0:
        raise ValueError(
            "baseline collection_errors is %r; a baseline must be captured from a 0-collection-error run"
            % document["collection_errors"]
        )
    if not isinstance(document["failures"], list) or not all(
        isinstance(item, str) and item for item in document["failures"]
    ):
        raise ValueError("baseline failures must be a string array")
    return document


def parse_junit(
    path: pathlib.Path, test_files: set[str], scope: str | None = None
) -> tuple[set[str], int, int]:
    """Return (failing nodeids, testcase count, sum of <testsuite errors>).

    With ``scope`` (A12.10a, 28th revision) only nodeids under that directory prefix
    are counted and compared; the testcase count is the scoped count so the caller
    can require a non-empty scope.
    """
    prefix = scope.rstrip("/") + "/" if scope else None
    tree = ET.parse(path)
    root = tree.getroot()
    failures = set()
    testcases = 0
    suite_errors = 0
    for case in root.iter("testcase"):
        nodeid = _nodeid(case.get("classname", ""), case.get("name", ""), test_files)
        in_scope = prefix is None or nodeid.startswith(prefix)
        if in_scope:
            testcases += 1
        if case.find("failure") is None and case.find("error") is None:
            continue
        if in_scope:
            failures.add(nodeid)
    for suite in root.iter("testsuite"):
        raw = suite.get("errors")
        if raw is None:
            continue
        try:
            suite_errors += int(raw)
        except ValueError:
            raise ValueError("<testsuite errors=%r> is not an integer" % raw)
    return failures, testcases, suite_errors


def _sha256_file(path: pathlib.Path) -> str:
    import hashlib

    return hashlib.sha256(path.read_bytes()).hexdigest()


def _git_head(root: pathlib.Path) -> str | None:
    import subprocess

    try:
        proc = subprocess.run(
            ["git", "rev-parse", "HEAD"],
            cwd=str(root),
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            check=False,
        )
    except OSError:
        return None
    value = proc.stdout.strip()
    return value if proc.returncode == 0 and value else None


META_REQUIRED = ("commit_sha", "platform", "generated_at")


def _parse_iso8601(value: str) -> "datetime.datetime | None":
    """Parse the ``generated_at`` written by tests/run_tests.sh (UTC, ``Z`` suffix)."""
    import datetime

    text = value.strip()
    if not text:
        return None
    if text.endswith("Z"):
        text = text[:-1] + "+00:00"
    try:
        parsed = datetime.datetime.fromisoformat(text)
    except ValueError:
        return None
    if parsed.tzinfo is None:
        parsed = parsed.replace(tzinfo=datetime.timezone.utc)
    return parsed


def _commit_time(root: pathlib.Path, sha: str) -> "datetime.datetime | None":
    """Committer time of ``sha`` as an aware UTC datetime (A12.10 freshness)."""
    import datetime
    import subprocess

    try:
        proc = subprocess.run(
            ["git", "show", "-s", "--format=%ct", sha],
            cwd=str(root),
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            check=False,
        )
    except OSError:
        return None
    if proc.returncode != 0:
        return None
    raw = proc.stdout.strip()
    if not raw.isdigit():
        return None
    return datetime.datetime.fromtimestamp(int(raw), datetime.timezone.utc)


def validate_meta(
    meta_path: pathlib.Path,
    junit_path: pathlib.Path,
    platform: str,
    root: pathlib.Path,
    source_head: str | None,
) -> list[str]:
    """A host JUnit is only evidence when its meta binds it to the tested tree (A12.10)."""
    errors: list[str] = []
    try:
        meta = json.loads(meta_path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        return ["cannot parse meta file %s: %s" % (meta_path, exc)]
    if not isinstance(meta, dict):
        return ["meta file %s must be a JSON object" % meta_path]
    missing = [field for field in META_REQUIRED if field not in meta]
    if missing:
        errors.append("meta is missing field(s): %s" % ", ".join(missing))
    if meta.get("platform") != platform:
        errors.append(
            "meta platform %r does not match --platform %r" % (meta.get("platform"), platform)
        )
    commit_sha = meta.get("commit_sha")
    if not isinstance(commit_sha, str) or not re.fullmatch(r"[0-9a-f]{7,40}", commit_sha or ""):
        errors.append("meta commit_sha %r is not a git sha" % (commit_sha,))
        commit_sha = None
    if source_head:
        if commit_sha and not (commit_sha.startswith(source_head) or source_head.startswith(commit_sha)):
            errors.append(
                "meta commit_sha %s does not match the declared source head %s" % (commit_sha, source_head)
            )
    elif commit_sha and platform == sys.platform:
        head = _git_head(root)
        if head is None:
            errors.append("cannot resolve git HEAD; pass --source-head for a host junit")
        elif not (commit_sha.startswith(head) or head.startswith(commit_sha)):
            errors.append(
                "meta commit_sha %s does not match git HEAD %s (stale junit/meta)" % (commit_sha, head)
            )
    declared_junit = meta.get("junit_sha256")
    if declared_junit:
        actual = _sha256_file(junit_path)
        if declared_junit != actual:
            errors.append(
                "meta junit_sha256 %s does not match %s (%s)" % (declared_junit, junit_path, actual)
            )
    # A12.10 freshness (21st revision, R21-11ii): the JUnit must have been produced
    # after the tested commit exists; an old JUnit re-labelled with a new hash is not
    # evidence. Equality is accepted to keep same-second runs from flaking.
    generated_raw = meta.get("generated_at")
    generated = _parse_iso8601(generated_raw) if isinstance(generated_raw, str) else None
    if generated is None:
        errors.append("meta generated_at %r is not an ISO8601 timestamp" % (generated_raw,))
    elif commit_sha:
        committed = _commit_time(root, commit_sha)
        if committed is None:
            errors.append(
                "meta commit_sha %s cannot be resolved in this repository; "
                "freshness of the JUnit cannot be proven" % commit_sha
            )
        elif generated < committed:
            errors.append(
                "meta generated_at %s predates the tested commit %s (%s); stale junit/meta "
                "(A12.10 freshness)"
                % (generated.isoformat(), commit_sha, committed.isoformat())
            )
    return errors


def evaluate(junit_path: pathlib.Path, baseline_path: pathlib.Path, platform: str, root: pathlib.Path,
             meta_path: pathlib.Path | None = None, source_head: str | None = None,
             scope: str | None = None) -> tuple[int, list[str]]:
    errors: list[str] = []
    if not junit_path.is_file():
        return 2, ["missing junit file: %s" % junit_path]
    if not baseline_path.is_file():
        return 2, ["missing pytest baseline: %s" % baseline_path]
    if meta_path is None and platform == sys.platform:
        return 1, [
            "host junit requires --meta out/pytest-<phase>.meta.json (A12.10): a junit without a "
            "commit binding is not evidence"
        ]
    if meta_path is not None:
        if not meta_path.is_file():
            return 2, ["missing meta file: %s" % meta_path]
        meta_errors = validate_meta(meta_path, junit_path, platform, root, source_head)
        if meta_errors:
            return 1, meta_errors
    try:
        baseline = load_baseline(baseline_path, platform)
    except (OSError, ValueError) as exc:
        return 2, ["cannot parse %s: %s" % (baseline_path, exc)]
    frozen = set(baseline["failures"])
    test_files = _test_files(root)
    try:
        observed, total, suite_errors = parse_junit(junit_path, test_files, scope)
    except (OSError, ET.ParseError, ValueError) as exc:
        return 2, ["cannot parse %s: %s" % (junit_path, exc)]

    if suite_errors != 0:
        errors.append(
            "junit <testsuite errors> is %d; collection errors cannot be used as evidence" % suite_errors
        )
    if scope:
        # A12.10a (28th revision): a scope gate is a superset run restricted to its own
        # delivery directory; the platform total is not a lower bound for it.
        if total < 1:
            errors.append("scope %r contains no testcase" % scope)
    elif total < baseline["total"]:
        errors.append(
            "junit has %d testcase(s) but the %s baseline total is %d (subset junit)"
            % (total, platform, baseline["total"])
        )
    new_failures = sorted(observed - frozen)
    for nodeid in new_failures:
        errors.append("new failure not in baseline: %s" % nodeid)
    if new_failures:
        errors.append(
            "%d new failure(s); fix the regression instead of extending the frozen baseline"
            % len(new_failures)
        )
    if errors:
        return 1, errors
    scope_note = " (scope %s)" % scope if scope else ""
    return 0, [
        "[OK] %d testcase(s) in %s%s, %d failure(s), %d frozen in %s; new failures = 0"
        % (total, junit_path, scope_note, len(observed), len(frozen), baseline_path)
    ]


# ---------------------------------------------------------------------------
# selftest (A12/G9): stale/subset/error JUnit and platform mismatches must FAIL.
# ---------------------------------------------------------------------------

def _junit_text(cases: list[tuple[str, str, bool]], suite_errors: int = 0) -> str:
    items = []
    for classname, name, failing in cases:
        body = "<failure>boom</failure>" if failing else ""
        items.append(
            '<testcase classname="%s" name="%s">%s</testcase>' % (classname, name, body)
        )
    return (
        '<?xml version="1.0" encoding="utf-8"?>'
        '<testsuites><testsuite name="pytest" errors="%d" failures="0" tests="%d">%s</testsuite></testsuites>'
        % (suite_errors, len(cases), "".join(items))
    )


def run_selftest() -> int:
    import datetime
    import tempfile

    root = pathlib.Path(".")
    test_files = _test_files(root)
    failures = 0
    head = _git_head(root)
    committed = _commit_time(root, head) if head else None
    if head is None or committed is None:
        print("[FAIL] pytest-baseline selftest needs a git repository with a commit (freshness)", file=sys.stderr)
        return 2
    fresh_stamp = (committed + datetime.timedelta(seconds=60)).strftime("%Y-%m-%dT%H:%M:%SZ")
    stale_stamp = (committed - datetime.timedelta(seconds=3600)).strftime("%Y-%m-%dT%H:%M:%SZ")
    tempdir = pathlib.Path(tempfile.mkdtemp(prefix=".pytest-baseline-selftest-"))
    baseline_path = tempdir / "pytest-baseline.win32.json"
    baseline = {
        "schema": 1,
        "platform": "win32",
        "python_version": "3.14.4",
        "total": 4,
        "collection_errors": 0,
        "failures": ["tests/common/utils/test_config_watcher.py::test_config_reload_callback"],
        "phrase": "1 failed, 3 passed",
    }
    baseline_path.write_text(json.dumps(baseline), encoding="utf-8")

    good_case = "tests.common.utils.test_config_watcher"
    good = [
        (good_case, "test_config_reload_callback", True),
        (good_case, "test_ok_1", False),
        (good_case, "test_ok_2", False),
        (good_case, "test_ok_3", False),
    ]

    def run(name, cases, suite_errors=0, baseline_doc=None, platform="win32", want=0, meta_doc=None,
            meta_missing=False, scope=None):
        nonlocal failures
        candidate = tempdir / "junit.xml"
        candidate.write_text(_junit_text(cases, suite_errors), encoding="utf-8")
        path = baseline_path
        if baseline_doc is not None:
            path = tempdir / "other.json"
            path.write_text(json.dumps(baseline_doc), encoding="utf-8")
        meta_path = None
        if not meta_missing:
            meta_path = tempdir / ("meta-%s.json" % re.sub(r"\W+", "-", name))
            document = {
                "commit_sha": head,
                "platform": platform,
                "generated_at": fresh_stamp,
                "junit_sha256": _sha256_file(candidate),
                "tested_tree": "tree",
                "argv": "pytest",
                "python_version": "3.11.18",
            }
            if meta_doc is not None:
                document.update(meta_doc)
            meta_path.write_text(json.dumps(document), encoding="utf-8")
        rc, messages = evaluate(candidate, path, platform, root, meta_path, source_head=head, scope=scope)
        if rc != want:
            failures += 1
            print("[FAIL] selftest %r: rc=%d want=%d: %s" % (name, rc, want, "; ".join(messages)), file=sys.stderr)
        else:
            print("[OK] selftest %r rc=%d" % (name, rc))

    run("known failure only", good)
    run("new failure", good + [("tests.common.utils.test_config_watcher", "test_new", True)], want=1)
    run("subset junit", good[:2], want=1)
    run("collection error", good, suite_errors=1, want=1)
    run(
        "platform mismatch",
        good,
        baseline_doc=dict(baseline, platform="linux"),
        platform="win32",
        want=2,
    )
    run(
        "baseline with collection errors",
        good,
        baseline_doc=dict(baseline, collection_errors=2),
        want=2,
    )
    run("host junit without meta", good, platform=sys.platform, meta_missing=True, want=1)
    run("meta commit mismatch", good, meta_doc={"commit_sha": (head[:-1] + ("0" if head[-1] != "0" else "1"))}, want=1)
    run("meta platform mismatch", good, meta_doc={"platform": "linux"}, want=1)
    run("meta junit sha mismatch", good, meta_doc={"junit_sha256": "0" * 64}, want=1)
    run("stale meta (wrong tree)", good, meta_doc={"commit_sha": "1234567"}, want=1)
    # A12.10 freshness (21st revision, R21-11ii): an old JUnit relabelled with a new
    # hash must be rejected; a JUnit produced after the commit is accepted.
    run("meta generated before the tested commit", good, meta_doc={"generated_at": stale_stamp}, want=1)
    run("meta generated_at is not ISO8601", good, meta_doc={"generated_at": "yesterday"}, want=1)
    # A12.10a (28th revision): --scope compares only nodeids under the directory prefix,
    # skips the platform total lower bound and rejects an empty scope.
    run("scope accepts a known failure inside its prefix", good, scope="tests/common/utils", want=0)
    run(
        "scope rejects a new failure inside its prefix",
        good + [("tests.common.utils.test_config_watcher", "test_scope_new", True)],
        scope="tests/common/utils",
        want=1,
    )
    run(
        "scope ignores a failure outside its prefix and the platform total",
        good[:1] + [("tests.common.other.test_x", "test_outside", True)],
        scope="tests/common/utils",
        want=0,
    )
    run("scope with no testcase", good, scope="tests/contract/common", want=1)

    for path in tempdir.glob("*"):
        path.unlink()
    tempdir.rmdir()
    if failures:
        print("[FAIL] pytest-baseline selftest: %d case(s) wrong" % failures, file=sys.stderr)
        return 1
    print("[OK] pytest-baseline selftest: contract counterexamples behaved as specified")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--junit", help="pytest --junitxml output")
    parser.add_argument("--platform", default=sys.platform, help="platform shard name (default: sys.platform)")
    parser.add_argument(
        "--baseline",
        default=None,
        help="platform baseline shard (default: parity/baseline/pytest-baseline.<platform>.json)",
    )
    parser.add_argument("--root", default=".", help="repository root (for tests/**/*.py mapping)")
    parser.add_argument(
        "--meta",
        default=None,
        help="out/pytest-<phase>.meta.json written by tests/run_tests.sh (required for host junit)",
    )
    parser.add_argument("--source-head", default=None, help="tested tree commit (default: git HEAD on host)")
    parser.add_argument(
        "--scope",
        default=None,
        help="restrict the comparison to nodeids under this directory prefix (A12.10a)",
    )
    parser.add_argument("--selftest", action="store_true", help="run contract counterexamples")
    args = parser.parse_args()

    if args.selftest:
        return run_selftest()
    if not args.junit:
        parser.error("--junit is required unless --selftest is used")

    root = pathlib.Path(args.root)
    baseline = pathlib.Path(args.baseline) if args.baseline else (
        root / "parity" / "baseline" / ("pytest-baseline.%s.json" % args.platform)
    )
    rc, messages = evaluate(
        pathlib.Path(args.junit),
        baseline,
        args.platform,
        root,
        pathlib.Path(args.meta) if args.meta else None,
        args.source_head,
        args.scope,
    )
    for message in messages:
        stream = sys.stdout if rc == 0 else sys.stderr
        print(message, file=stream)
    return rc


if __name__ == "__main__":
    raise SystemExit(main())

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
"""Full-suite "zero regression" differential (PLAN.md A12.10b, 13th revision).

    python -I scripts/check_pytest_diff.py \
        --reference out/pytest-ref-full.linux.attempt1.xml \
        --observed out/pytest-p1-full.attempt2.xml \
        --observed2 out/pytest-p1-full.attempt3.xml \
        --skip-reference out/skip-ref.linux.json \
        --out out/pytest-diff-p1.json --skip-out out/pytest-skip-diff-p1.json
    python -I scripts/check_pytest_diff.py --dump-skips out/pytest-ref-full.linux.attempt1.xml \
        --out out/skip-ref.linux.json
    python -I scripts/check_pytest_diff.py --selftest

The predicate is the differential against the *same harness* reference JUnit
(`reference_head=bed3374c`), never a bare pytest rc and never a full-suite
baseline:

* `p1_only == []`            -- no nodeid outside the reference run;
* `fingerprint_mismatch == []` -- common failing nodeids keep the same normalized
  failure fingerprint;
* `ref_only`                 -- reference-only nodeids, each triaged (a `--triage`
  JSON mapping nodeid -> reason makes them non-blocking);
* `p1_only_skips == []`      -- the observed run skips nothing the reference ran;
* `p1_skip_stable == true`   -- skip set identical across the two observed attempts;
* `<testsuite errors> == 0`  -- a reference run with collection errors is invalid.

Exit 0 = differential clean; 1 = regression/drift; 2 = setup/parse error.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import sys
import xml.etree.ElementTree as ET

ANSI_RE = re.compile(r"\x1b\[[0-9;]*m")
HEX_RE = re.compile(r"0x[0-9a-fA-F]+")
ID_RE = re.compile(r"id\s*=\s*'[^']*'")
PATH_TOKEN_RE = re.compile(r"\S*[\\/]\S*")
DIGITS_RE = re.compile(r"\d+")
SPACE_RE = re.compile(r"\s+")

NORM_RULES = [
    "nodeid = junit classname + '::' + name",
    "message: strip ANSI; 0x<hex> and id='...' -> '#'; path-like tokens -> basename; digits -> '#'; collapse whitespace",
    "fingerprint = sha256(normalized message); raw excerpt (first 400 chars) kept for triage",
]

# The reference full-suite JUnit is captured from the frozen Python tree (PLAN A12.10b).
REFERENCE_HEAD = "bed3374c"
REFERENCE_META_REQUIRED = ("commit_sha", "junit_sha256", "generated_at")


def sha256_file(path: pathlib.Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def normalize(text: str) -> str:
    text = ANSI_RE.sub("", text)
    text = HEX_RE.sub("0x#", text)
    text = ID_RE.sub("id='#'", text)

    def replace_path(match: re.Match) -> str:
        token = match.group(0)
        return re.split(r"[\\/]", token.rstrip("\\/"))[-1] or "#"

    text = PATH_TOKEN_RE.sub(replace_path, text)
    text = DIGITS_RE.sub("#", text)
    return SPACE_RE.sub(" ", text).strip()


def fingerprint(case: ET.Element) -> tuple[str, str]:
    node = case.find("failure")
    if node is None:
        node = case.find("error")
    message = ""
    if node is not None:
        message = (node.get("message") or "") + "\n" + (node.text or "")
    normalized = normalize(message)
    return hashlib.sha256(normalized.encode("utf-8")).hexdigest(), normalized[:400]


def parse_junit(path: pathlib.Path) -> dict:
    root = ET.parse(path).getroot()
    failures: dict[str, dict] = {}
    skips: set[str] = set()
    testcases = 0
    suite_errors = 0
    for case in root.iter("testcase"):
        testcases += 1
        nodeid = "%s::%s" % (case.get("classname", ""), case.get("name", ""))
        if case.find("skipped") is not None:
            skips.add(nodeid)
        if case.find("failure") is None and case.find("error") is None:
            continue
        digest, excerpt = fingerprint(case)
        failures[nodeid] = {"fingerprint": digest, "excerpt": excerpt}
    for suite in root.iter("testsuite"):
        raw = suite.get("errors")
        if raw is None:
            continue
        try:
            suite_errors += int(raw)
        except ValueError:
            raise ValueError("<testsuite errors=%r> is not an integer" % raw)
    tests_attr = root.get("tests")
    if tests_attr is None:
        suites = list(root.iter("testsuite"))
        tests_attr = suites[0].get("tests") if suites else None
    try:
        tests_declared = int(tests_attr) if tests_attr is not None else testcases
    except ValueError:
        tests_declared = testcases
    return {
        "path": path.as_posix(),
        "sha256": sha256_file(path),
        "testsuite_errors": suite_errors,
        "tests_attr": tests_declared,
        "testcases": testcases,
        "failures": failures,
        "skips": skips,
    }


def describe(run: dict) -> dict:
    return {key: run[key] for key in ("path", "sha256", "testsuite_errors", "tests_attr", "testcases")}


def validate_reference_meta(path: pathlib.Path, reference: dict,
                            reference_head: str = REFERENCE_HEAD) -> tuple[list[str], dict]:
    """A12.10b (21st revision, R21-11iv): bind the reference JUnit to its own tree.

    The reference run may only be ``reference_head`` == ``bed3374c`` and must carry
    the sha256 of the JUnit actually being diffed; a reference with collection
    errors is not a reference. Without this, any old/new JUnit could play the
    reference role and the differential would be vacuous.
    """
    errors: list[str] = []
    try:
        meta = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        return ["cannot parse reference meta %s: %s" % (path, exc)], {}
    if not isinstance(meta, dict):
        return ["reference meta %s must be a JSON object" % path], {}
    missing = [field for field in REFERENCE_META_REQUIRED if field not in meta]
    if missing:
        errors.append("reference meta is missing field(s): %s" % ", ".join(missing))
    commit_sha = meta.get("commit_sha")
    if not isinstance(commit_sha, str) or not re.fullmatch(r"[0-9a-f]{7,40}", commit_sha or ""):
        errors.append("reference meta commit_sha %r is not a git sha" % (commit_sha,))
    elif not (commit_sha.startswith(reference_head) or reference_head.startswith(commit_sha)):
        errors.append(
            "reference meta commit_sha %s is not the reference tree %s (A12.10b)"
            % (commit_sha, reference_head)
        )
    declared = meta.get("junit_sha256")
    if not isinstance(declared, str) or not re.fullmatch(r"[0-9a-f]{64}", declared or ""):
        errors.append("reference meta junit_sha256 %r is not 64 hex chars" % (declared,))
    elif declared != reference["sha256"]:
        errors.append(
            "reference meta junit_sha256 %s does not match the reference junit %s (%s)"
            % (declared, reference["path"], reference["sha256"])
        )
    if reference["testsuite_errors"] != 0:
        errors.append(
            "reference junit <testsuite errors> is %d; a reference with collection errors is invalid"
            % reference["testsuite_errors"]
        )
    summary = {
        "path": path.as_posix(),
        "commit_sha": commit_sha,
        "junit_sha256": declared,
        "generated_at": meta.get("generated_at"),
        "reference_head": reference_head,
    }
    return errors, summary


def diff(reference: dict, observed: dict, observed2: dict | None, triage: dict) -> tuple[dict, list[str]]:
    errors: list[str] = []
    ref_failures = reference["failures"]
    obs_failures = observed["failures"]

    p1_only = sorted(set(obs_failures) - set(ref_failures))
    ref_only = sorted(set(ref_failures) - set(obs_failures))
    common = sorted(set(ref_failures) & set(obs_failures))
    mismatch = [
        {
            "nodeid": nodeid,
            "reference": ref_failures[nodeid]["fingerprint"],
            "observed": obs_failures[nodeid]["fingerprint"],
        }
        for nodeid in common
        if ref_failures[nodeid]["fingerprint"] != obs_failures[nodeid]["fingerprint"]
    ]
    untriaged = [nodeid for nodeid in ref_only if not triage.get(nodeid)]

    p1_only_skips = sorted(observed["skips"] - reference["skips"])
    ref_only_skips = sorted(reference["skips"] - observed["skips"])
    observed2_only_skips: list[str] = []
    skip_stable = True
    if observed2 is not None:
        observed2_only_skips = sorted(observed2["skips"] - observed["skips"])
        skip_stable = observed["skips"] == observed2["skips"]

    if reference["testsuite_errors"] != 0:
        errors.append(
            "reference junit <testsuite errors> is %d; a reference with collection errors is invalid"
            % reference["testsuite_errors"]
        )
    if observed["testsuite_errors"] != 0:
        errors.append(
            "observed junit <testsuite errors> is %d; collection errors are not evidence"
            % observed["testsuite_errors"]
        )
    if p1_only:
        errors.append("%d nodeid(s) fail only in the observed run: %s" % (len(p1_only), ", ".join(p1_only[:5])))
    if mismatch:
        errors.append(
            "%d common failing nodeid(s) changed fingerprint: %s"
            % (len(mismatch), ", ".join(item["nodeid"] for item in mismatch[:5]))
        )
    if untriaged:
        errors.append("%d reference-only nodeid(s) are untriaged: %s" % (len(untriaged), ", ".join(untriaged[:5])))
    if p1_only_skips:
        errors.append("%d skip(s) appeared only in the observed run: %s" % (len(p1_only_skips), ", ".join(p1_only_skips[:5])))
    if observed2 is not None and not skip_stable:
        errors.append("skip set is not stable across the two observed attempts")

    report = {
        "schema": 1,
        "norm_rules": NORM_RULES,
        "reference": describe(reference),
        "observed": describe(observed),
        "observed2": describe(observed2) if observed2 is not None else None,
        "p1_only": p1_only,
        "ref_only": ref_only,
        "ref_only_untriaged": untriaged,
        "common_nodeids": common,
        "fingerprint_mismatch": mismatch,
        "failures": {
            "reference": sorted(ref_failures),
            "observed": sorted(obs_failures),
        },
        "p1_only_skips": p1_only_skips,
        "ref_only_skips": ref_only_skips,
        "observed2_only_skips": observed2_only_skips,
        "p1_skip_stable": skip_stable,
        "reference_skip_count": len(reference["skips"]),
        "observed_skip_count": len(observed["skips"]),
        "triage": triage,
        "ok": not errors,
        "errors": errors,
    }
    return report, errors


def run_selftest() -> int:
    import tempfile

    failures = 0
    tempdir = pathlib.Path(tempfile.mkdtemp(prefix=".pytest-diff-selftest-"))

    def junit(cases: list[tuple[str, str, str | None, bool]], errors: int = 0) -> pathlib.Path:
        items = []
        for classname, name, message, skipped in cases:
            if skipped:
                body = "<skipped />"
            elif message is not None:
                body = '<failure message="%s">%s</failure>' % (message, message)
            else:
                body = ""
            items.append('<testcase classname="%s" name="%s">%s</testcase>' % (classname, name, body))
        path = tempdir / ("junit-%d.xml" % len(list(tempdir.glob("junit-*.xml"))))
        path.write_text(
            '<testsuites><testsuite name="pytest" errors="%d" failures="0" tests="%d">%s</testsuite></testsuites>'
            % (errors, len(cases), "".join(items)),
            encoding="utf-8",
        )
        return path

    base = [
        ("tests.a.test_x", "test_ok", None, False),
        ("tests.a.test_x", "test_known", "AssertionError: boom at 0xdeadbeef in /tmp/run1/file.py", False),
    ]
    reference = junit(base)
    reference_parsed = parse_junit(reference)

    def check(name: str, observed: dict, want_ok: bool = True, observed2: dict | None = None, triage=None) -> None:
        nonlocal failures
        report, _ = diff(reference_parsed, observed, observed2, triage or {})
        ok = report["ok"]
        if ok != want_ok:
            failures += 1
            print("[FAIL] selftest %r: ok=%s want=%s: %s" % (name, ok, want_ok, "; ".join(report["errors"])), file=sys.stderr)
        else:
            print("[OK] selftest %r ok=%s" % (name, ok))

    check("identical", parse_junit(junit(base)))
    check(
        "new failing nodeid",
        parse_junit(junit(base + [("tests.a.test_x", "test_new", "AssertionError: nope", False)])),
        want_ok=False,
    )
    check(
        "fingerprint drift",
        parse_junit(junit([base[0], ("tests.a.test_x", "test_known", "AssertionError: different", False)])),
        want_ok=False,
    )
    check(
        "new skip",
        parse_junit(junit(base + [("tests.a.test_x", "test_was_run", None, True)])),
        want_ok=False,
    )
    second_skip = parse_junit(junit(base + [("tests.a.test_x", "test_was_run", None, True), ("tests.a.test_x", "test_other", None, True)]))
    check("skip instability", parse_junit(junit(base + [("tests.a.test_x", "test_was_run", None, True)])), False, observed2=second_skip)
    # Separate reference with a collection error.
    bad_reference = parse_junit(junit(base, errors=1))
    report, _ = diff(bad_reference, reference_parsed, None, {})
    if report["ok"]:
        failures += 1
        print("[FAIL] selftest 'collection error reference' should fail", file=sys.stderr)
    else:
        print("[OK] selftest 'collection error reference' ok=False")

    # A12.10b (21st revision, R21-11iv): --reference-meta binds the reference run.
    def check_reference_meta(name: str, document, want_ok: bool) -> None:
        nonlocal failures
        path = tempdir / ("ref-meta-%s.json" % re.sub(r"\W+", "-", name))
        path.write_text(json.dumps(document), encoding="utf-8")
        meta_errors, _ = validate_reference_meta(path, reference_parsed)
        ok = not meta_errors
        if ok != want_ok:
            failures += 1
            print(
                "[FAIL] selftest %r: ok=%s want=%s: %s" % (name, ok, want_ok, "; ".join(meta_errors)),
                file=sys.stderr,
            )
        else:
            print("[OK] selftest %r ok=%s" % (name, ok))

    good_meta = {
        "commit_sha": REFERENCE_HEAD + "0" * 32,
        "junit_sha256": reference_parsed["sha256"],
        "generated_at": "2026-11-16T00:00:00Z",
    }
    check_reference_meta("reference meta bound to bed3374c", good_meta, True)
    check_reference_meta("reference meta wrong head", dict(good_meta, commit_sha="deadbee" + "0" * 33), False)
    check_reference_meta("reference meta junit sha mismatch", dict(good_meta, junit_sha256="0" * 64), False)
    check_reference_meta("reference meta without junit sha", {"commit_sha": good_meta["commit_sha"]}, False)
    # Reference-only nodeid needs triage.
    observed_missing = parse_junit(junit(base[:1]))
    check("ref_only untriaged", parse_junit(junit(base[:1])), want_ok=False)
    report, _ = diff(reference_parsed, observed_missing, None, {"tests.a.test_x::test_known": "same-source env failure"})
    if not report["ok"]:
        failures += 1
        print("[FAIL] selftest 'ref_only triaged' should pass: %s" % "; ".join(report["errors"]), file=sys.stderr)
    else:
        print("[OK] selftest 'ref_only triaged' ok=True")

    import shutil

    shutil.rmtree(tempdir, ignore_errors=True)
    if failures:
        print("[FAIL] pytest-diff selftest: %d case(s) wrong" % failures, file=sys.stderr)
        return 1
    print("[OK] pytest-diff selftest: nodeid/fingerprint/skip differential behaves as specified")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", help="reference full-suite junit")
    parser.add_argument("--reference-meta", help="meta JSON binding --reference to the frozen tree (A12.10b)")
    parser.add_argument("--observed", help="observed full-suite junit")
    parser.add_argument("--observed2", help="second observed attempt (skip stability)")
    parser.add_argument("--skip-reference", help="JSON produced by --dump-skips (declares the reference skip set)")
    parser.add_argument("--triage", help="JSON mapping reference-only nodeid -> triage reason")
    parser.add_argument("--out", help="write the differential report here")
    parser.add_argument("--skip-out", help="write the skip differential report here")
    parser.add_argument("--dump-skips", help="write the skip set of this junit and exit")
    parser.add_argument("--reference-head", help="reference tree commit for --dump-skips")
    parser.add_argument("--selftest", action="store_true", help="run contract counterexamples")
    args = parser.parse_args()

    if args.selftest:
        return run_selftest()
    if args.dump_skips:
        if not args.out:
            parser.error("--dump-skips requires --out")
        try:
            parsed = parse_junit(pathlib.Path(args.dump_skips))
        except (OSError, ET.ParseError, ValueError) as exc:
            print("[FAIL] cannot parse %s: %s" % (args.dump_skips, exc), file=sys.stderr)
            return 2
        document = {
            "junit": parsed["path"],
            "sha256": parsed["sha256"],
            "reference_head": args.reference_head,
            "skip_nodeids": sorted(parsed["skips"]),
            "count": len(parsed["skips"]),
        }
        pathlib.Path(args.out).write_text(json.dumps(document, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        print("[OK] wrote %s (%d skip nodeid(s))" % (args.out, document["count"]))
        return 0
    if not args.reference or not args.observed:
        parser.error("--reference and --observed are required unless --selftest/--dump-skips is used")

    try:
        reference = parse_junit(pathlib.Path(args.reference))
        observed = parse_junit(pathlib.Path(args.observed))
        observed2 = parse_junit(pathlib.Path(args.observed2)) if args.observed2 else None
        if args.skip_reference:
            declared = json.loads(pathlib.Path(args.skip_reference).read_text(encoding="utf-8"))
            expected = set(declared.get("skip_nodeids", []))
            if expected != reference["skips"]:
                print(
                    "[FAIL] --skip-reference does not match the reference junit skip set (%d vs %d)"
                    % (len(expected), len(reference["skips"])),
                    file=sys.stderr,
                )
                return 1
        triage = {}
        if args.triage:
            triage = json.loads(pathlib.Path(args.triage).read_text(encoding="utf-8"))
            if not isinstance(triage, dict):
                raise ValueError("--triage must be a JSON object mapping nodeid -> reason")
    except (OSError, ET.ParseError, ValueError) as exc:
        print("[FAIL] cannot read inputs: %s" % exc, file=sys.stderr)
        return 2

    reference_meta = None
    if args.reference_meta:
        meta_errors, reference_meta = validate_reference_meta(
            pathlib.Path(args.reference_meta), reference
        )
        if meta_errors:
            for message in meta_errors:
                print("[FAIL] %s" % message, file=sys.stderr)
            return 1

    report, errors = diff(reference, observed, observed2, triage)
    if reference_meta is not None:
        report["reference_meta"] = reference_meta
    output = pathlib.Path(args.out or "out/pytest-diff.json")
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    if args.skip_out:
        skip_report = {
            "schema": 1,
            "norm_rules": "nodeid = classname::name; skip sets compared per attempt",
            "reference": {
                "junit": reference["path"],
                "sha256": reference["sha256"],
                "skip_nodeids": sorted(reference["skips"]),
                "count": len(reference["skips"]),
            },
            "observed": {
                "junit": observed["path"],
                "sha256": observed["sha256"],
                "skip_nodeids": sorted(observed["skips"]),
                "count": len(observed["skips"]),
            },
            "p1_only_skips_attempt2": report["p1_only_skips"],
            "ref_only_skips": report["ref_only_skips"],
            "p1_skip_stable": report["p1_skip_stable"],
            "ok": report["ok"],
            "errors": report["errors"],
        }
        pathlib.Path(args.skip_out).write_text(
            json.dumps(skip_report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
        )
    for message in errors:
        print("[FAIL] %s" % message, file=sys.stderr)
    if errors:
        return 1
    print(
        "[OK] pytest differential: %d common failing nodeid(s), p1_only=0, fingerprint_mismatch=0, "
        "ref_only=%d triaged, skip set stable=%s"
        % (len(report["common_nodeids"]), len(report["ref_only"]), report["p1_skip_stable"])
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

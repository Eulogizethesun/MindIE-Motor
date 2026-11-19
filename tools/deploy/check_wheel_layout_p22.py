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
"""p22 wheel layout gate (PLAN §p22 细节 / A27).

The p22 wheel is a pure-data package: `setup.py` keeps ``name="motor"`` and
``packages=[]``, every ``motor-*`` ELF is installed through ``scripts=[...]``
(wheel member ``<dist>-<version>.data/scripts/motor-*``), and no Python module
may be shipped. A ``motor/`` prefix would recreate an importable package in
site-packages (PEP 420 namespace package => ``import motor`` succeeds falsely),
so both the wheel members and the source layout are rejected explicitly.

    python -I tools/deploy/check_wheel_layout_p22.py \
        --setup setup.py --wheel dist \
        --expect capabilities/wheel-expect-p22.json

Marker lines consumed by `record_phase_gate.sh` (one named producer each):

    P22_WHEEL_NO_PY=ok      id p22-wheel-no-py
    P22_FIND_PACKAGES=empty id p22-find-packages

Exit codes: 0 = layout accepted, 1 = violation, 2 = usage/tooling error.
"""

import argparse
import ast
import json
import sys
import zipfile
from pathlib import Path

MARKER_NO_PY = "P22_WHEEL_NO_PY=ok"
MARKER_FIND_PACKAGES = "P22_FIND_PACKAGES=empty"


def load_expect(path):
    document = json.loads(Path(path).read_text(encoding="utf-8"))
    required = document.get("required_members")
    if not isinstance(required, list) or not required:
        raise ValueError("%s: required_members must be a non-empty list (A11)" % path)
    for item in required:
        if not isinstance(item, str) or not item:
            raise ValueError("%s: required_members entry %r is not a path" % (path, item))
    prefixes = document.get("forbidden_member_prefixes") or []
    suffixes = document.get("forbidden_suffixes") or []
    for value in list(prefixes) + list(suffixes):
        if not isinstance(value, str) or not value:
            raise ValueError("%s: bad forbidden prefix/suffix %r" % (path, value))
    return document


def select_wheel(wheel_dir):
    candidates = sorted(Path(wheel_dir).glob("motor-*.whl"))
    if not candidates:
        raise ValueError("no dist/motor-*.whl under %s" % wheel_dir)
    if len(candidates) > 1:
        raise ValueError(
            "expected exactly one dist/motor-*.whl, found %d: %s"
            % (len(candidates), ", ".join(str(item) for item in candidates))
        )
    return candidates[0]


def wheel_members(wheel_path):
    with zipfile.ZipFile(str(wheel_path)) as archive:
        return archive.namelist()


def check_wheel_members(members, expect):
    errors = []
    prefixes = expect.get("forbidden_member_prefixes") or []
    suffixes = expect.get("forbidden_suffixes") or []
    for name in members:
        for prefix in prefixes:
            if name.startswith(prefix):
                errors.append("forbidden member prefix %r matched %s" % (prefix, name))
        for suffix in suffixes:
            if name.endswith(suffix):
                errors.append("forbidden member suffix %r matched %s" % (suffix, name))
    present = set(members)
    for required in expect.get("required_members") or []:
        if required not in present:
            errors.append("required member missing: %s" % required)
    return errors


def _kwarg(call, name):
    for keyword in call.keywords:
        if keyword.arg == name:
            return keyword.value
    return None


def _string_value(node):
    """Literal string value, accepting both AST shapes (3.7 `Str` / 3.8+ `Constant`)."""
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return node.value
    if isinstance(node, ast.Str):  # Python 3.7 host interpreter
        return node.s
    return None


def check_setup_py(path):
    """Static p22 layout assertion for `setup.py`.

    A literal ``packages=[]`` and no ``find_packages`` reference are required.
    ``scripts=[...]`` must carry the ELFs (their exact member paths live in the
    wheel expectation, not here). Executing setup.py is deliberately avoided:
    importing it would make the gate depend on setuptools' discovery again.
    """
    errors = []
    try:
        tree = ast.parse(Path(path).read_text(encoding="utf-8"), filename=str(path))
    except SyntaxError as error:
        return ["%s: not parseable as Python: %s" % (path, error)]

    calls = [
        node
        for node in ast.walk(tree)
        if isinstance(node, ast.Call)
        and isinstance(node.func, ast.Name)
        and node.func.id == "setup"
    ]
    if len(calls) != 1:
        return ["%s: expected exactly one setup(...) call, found %d" % (path, len(calls))]
    call = calls[0]

    name_value = _kwarg(call, "name")
    if _string_value(name_value) != "motor":
        errors.append('%s: setup(name=...) must be the literal "motor"' % path)

    packages = _kwarg(call, "packages")
    if not (isinstance(packages, ast.List) and not packages.elts):
        errors.append("%s: setup(packages=[]) must be a literal empty list (A27)" % path)

    scripts = _kwarg(call, "scripts")
    if scripts is None:
        errors.append("%s: setup(scripts=[...]) is required for the motor-* ELFs" % path)
    elif not (isinstance(scripts, ast.List) and scripts.elts):
        errors.append("%s: setup(scripts=[...]) must be a non-empty literal list" % path)

    for node in ast.walk(tree):
        if isinstance(node, ast.Name) and node.id == "find_packages":
            errors.append(
                "%s: find_packages() must not be referenced; packages is a literal []" % path
            )
            break
        if isinstance(node, ast.Attribute) and node.attr == "find_packages":
            errors.append(
                "%s: find_packages() must not be referenced; packages is a literal []" % path
            )
            break
    return errors


def run(args):
    expect = load_expect(args.expect)
    wheel = select_wheel(args.wheel)
    members = wheel_members(wheel)
    errors = check_wheel_members(members, expect)
    errors.extend(check_setup_py(args.setup))
    if errors:
        for message in errors:
            print("[FAIL] %s" % message, file=sys.stderr)
        return 1
    print("P22_WHEEL=%s" % wheel)
    print("P22_LAYOUT_MEMBERS=%d" % len(members))
    print(MARKER_NO_PY)
    print(MARKER_FIND_PACKAGES)
    return 0


# --- selftest ---------------------------------------------------------------

GOOD_SETUP = """\
from setuptools import setup

setup(
    name="motor",
    version="3.1.0",
    packages=[],
    scripts=["bin/motor-probe"],
)
"""

FIND_PACKAGES_SETUP = """\
from setuptools import find_packages, setup

setup(name="motor", version="3.1.0", packages=find_packages(), scripts=["bin/motor-probe"])
"""


def _write_wheel(path, members):
    with zipfile.ZipFile(str(path), "w") as archive:
        for name in members:
            archive.writestr(name, "")


def _expect_file(root, required):
    document = {
        "schema": 1,
        "required_members": required,
        "forbidden_member_prefixes": ["motor/"],
        "forbidden_suffixes": [".py"],
    }
    path = Path(root) / "expect-p22.json"
    path.write_text(json.dumps(document), encoding="utf-8")
    return str(path)


def selftest():
    import tempfile

    failures = 0
    passed = 0

    def case(name, setup_text, members, expect_ok):
        nonlocal failures, passed
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            dist = root / "dist"
            dist.mkdir()
            setup_path = root / "setup.py"
            setup_path.write_text(setup_text, encoding="utf-8")
            expect = _expect_file(root, ["motor-3.1.0.data/scripts/motor-probe"])
            _write_wheel(dist / "motor-3.1.0-py3-none-any.whl", members)

            class Args:
                pass

            args = Args()
            args.setup = str(setup_path)
            args.wheel = str(dist)
            args.expect = expect
            rc = run(args)
            if (rc == 0) == expect_ok:
                passed += 1
                print("[OK] selftest %r (rc=%d, expected %s)" % (name, rc, "accept" if expect_ok else "reject"))
            else:
                failures += 1
                print(
                    "[FAIL] selftest %r: rc=%d but expected %s"
                    % (name, rc, "accept" if expect_ok else "reject"),
                    file=sys.stderr,
                )

    good_members = [
        "motor-3.1.0.data/scripts/motor-probe",
        "motor-3.1.0.dist-info/METADATA",
        "motor-3.1.0.dist-info/WHEEL",
    ]
    case("pure-data wheel", GOOD_SETUP, good_members, True)
    case(
        "wheel ships a .py member",
        GOOD_SETUP,
        good_members + ["motor_helper.py"],
        False,
    )
    case(
        "wheel recreates a motor/ package",
        GOOD_SETUP,
        good_members + ["motor/__init__.py"],
        False,
    )
    case(
        "wheel drops a required ELF",
        GOOD_SETUP,
        ["motor-3.1.0.dist-info/METADATA"],
        False,
    )
    case(
        "setup.py calls find_packages()",
        FIND_PACKAGES_SETUP,
        good_members,
        False,
    )
    # Two wheels in dist is ambiguous and must be rejected.
    with tempfile.TemporaryDirectory() as raw:
        root = Path(raw)
        dist = root / "dist"
        dist.mkdir()
        (root / "setup.py").write_text(GOOD_SETUP, encoding="utf-8")
        expect = _expect_file(root, ["motor-3.1.0.data/scripts/motor-probe"])
        _write_wheel(dist / "motor-3.1.0-py3-none-any.whl", good_members)
        _write_wheel(dist / "motor-3.1.1-py3-none-any.whl", good_members)
        try:
            select_wheel(str(dist))
        except ValueError:
            passed += 1
            print("[OK] selftest 'two wheels in dist' rejected")
        else:
            failures += 1
            print("[FAIL] selftest 'two wheels in dist' was accepted", file=sys.stderr)
    print("P22_LAYOUT_SELFTEST_PASS=%d" % passed)
    print("P22_LAYOUT_SELFTEST_FAIL=%d" % failures)
    return 0 if failures == 0 else 1


def main(argv):
    parser = argparse.ArgumentParser(add_help=True)
    parser.add_argument("--setup", default="setup.py")
    parser.add_argument("--wheel", default="dist")
    parser.add_argument("--expect", default="capabilities/wheel-expect-p22.json")
    parser.add_argument("--selftest", action="store_true")
    args = parser.parse_args(argv)
    if args.selftest:
        return selftest()
    try:
        return run(args)
    except (OSError, ValueError) as error:
        print("[FAIL] %s" % error, file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

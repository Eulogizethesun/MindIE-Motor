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
"""A15: `anyhow` may only appear in a bin's `main` (PLAN.md, 21st revision R21-11vi).

    python -I scripts/check_lib_anyhow.py [--root .]
    python -I scripts/check_lib_anyhow.py --selftest

Crate code uses `thiserror`; `anyhow` is a bin-only convenience. This scan walks
every package that has a library target, ignores files owned by a bin target and
the `tests/`/`benches/`/`examples/` trees, and rejects a real `anyhow` use in the
remaining (library) source files. Named exceptions belong in
`capabilities/anyhow-allowlist.txt` (one repo-relative path per line).

Exit 0 = no library `anyhow` use; 1 = violation; 2 = setup error.
"""

from __future__ import annotations

import argparse
import json
import pathlib
import re
import subprocess
import sys

ANYHOW_RE = re.compile(r"(^|[^\w])anyhow::|use\s+anyhow\b|extern\s+crate\s+anyhow")
SKIP_DIRS = {"target", "tests", "benches", "examples"}
ALLOWLIST = "capabilities/anyhow-allowlist.txt"


def cargo_metadata(root: pathlib.Path) -> dict:
    raw = subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"],
        cwd=str(root),
    )
    return json.loads(raw)


def load_allowlist(root: pathlib.Path) -> set[str]:
    path = root / ALLOWLIST
    if not path.is_file():
        return set()
    entries = set()
    for line in path.read_text(encoding="utf-8").splitlines():
        text = line.strip()
        if not text or text.startswith("#"):
            continue
        entries.add(text)
    return entries


def scan_tree(package_root: pathlib.Path, bin_sources: set[pathlib.Path],
              allowlist: set[str], repo_root: pathlib.Path) -> list[str]:
    errors: list[str] = []
    for path in sorted(package_root.rglob("*.rs")):
        if any(part in SKIP_DIRS for part in path.relative_to(package_root).parts):
            continue
        resolved = path.resolve()
        if resolved in bin_sources:
            continue
        try:
            relative = path.resolve().relative_to(repo_root.resolve()).as_posix()
        except ValueError:
            relative = path.as_posix()
        if relative in allowlist:
            continue
        try:
            text = path.read_text(encoding="utf-8", errors="replace")
        except OSError as exc:
            errors.append("cannot read %s: %s" % (path, exc))
            continue
        if ANYHOW_RE.search(text):
            errors.append("%s uses anyhow in a library target (A15)" % relative)
    return errors


def run_selftest() -> int:
    import tempfile

    failures = 0
    tempdir = pathlib.Path(tempfile.mkdtemp(prefix=".lib-anyhow-selftest-"))
    try:
        package = tempdir / "pkg"
        (package / "src").mkdir(parents=True)
        (package / "tests").mkdir()
        (package / "src" / "lib.rs").write_text("pub fn ok() {}\n", encoding="utf-8")
        (package / "src" / "main.rs").write_text("use anyhow::Result;\nfn main() {}\n", encoding="utf-8")
        (package / "tests" / "t.rs").write_text("use anyhow::Result;\n", encoding="utf-8")
        bin_sources = {(package / "src" / "main.rs").resolve()}

        def check(name: str, want: list[str]) -> None:
            nonlocal failures
            errors = scan_tree(package, bin_sources, set(), tempdir)
            if bool(errors) != bool(want):
                failures += 1
                print("[FAIL] selftest %r: errors=%s" % (name, errors), file=sys.stderr)
            else:
                print("[OK] selftest %r errors=%d" % (name, len(errors)))

        check("anyhow only in bin main and tests", [])
        (package / "src" / "lib.rs").write_text("use anyhow::Result;\n", encoding="utf-8")
        check("anyhow in the library", ["x"])
        (package / "src" / "lib.rs").write_text("// anyhow is documented but not used here\n", encoding="utf-8")
        check("mere mention in a comment", [])
        # Named allowlist entries are the only escape hatch.
        (package / "src" / "lib.rs").write_text("use anyhow::Result;\n", encoding="utf-8")
        allow = {"pkg/src/lib.rs"}
        errors = scan_tree(package, bin_sources, allow, tempdir)
        if errors:
            failures += 1
            print("[FAIL] selftest 'named allowlist': %s" % errors, file=sys.stderr)
        else:
            print("[OK] selftest 'named allowlist' errors=0")
    finally:
        import shutil

        shutil.rmtree(tempdir, ignore_errors=True)
    if failures:
        print("[FAIL] lib-anyhow selftest: %d case(s) wrong" % failures, file=sys.stderr)
        return 1
    print("[OK] lib-anyhow selftest: A15 counterexamples behaved as specified")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=".", help="repository root")
    parser.add_argument("--selftest", action="store_true", help="run contract counterexamples")
    args = parser.parse_args()

    if args.selftest:
        return run_selftest()
    root = pathlib.Path(args.root).resolve()
    try:
        document = cargo_metadata(root)
    except (OSError, subprocess.CalledProcessError, ValueError) as exc:
        print("[FAIL] cannot read cargo metadata: %s" % exc, file=sys.stderr)
        return 2
    allowlist = load_allowlist(root)
    errors: list[str] = []
    scanned = 0
    for package in document["packages"]:
        if not any(item in ("lib", "rlib") for target in package["targets"] for item in target["kind"]):
            continue
        package_root = pathlib.Path(package["manifest_path"]).parent.resolve()
        bin_sources = {
            pathlib.Path(target["src_path"]).resolve()
            for target in package["targets"]
            if "bin" in target["kind"]
        }
        scanned += 1
        errors.extend(scan_tree(package_root, bin_sources, allowlist, root))
    if errors:
        for message in errors:
            print("[FAIL] %s" % message, file=sys.stderr)
        return 1
    print("[OK] %d library package(s): no anyhow in library sources (A15)" % scanned)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

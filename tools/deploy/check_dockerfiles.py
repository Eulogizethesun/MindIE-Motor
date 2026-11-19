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
"""p22 Dockerfile gate (PLAN §p22 细节).

Contract for every runtime image in ``capabilities/runtime-images.txt``:

* the image installs a **pre-built** ``dist/motor-*.whl``;
* the image must not clone the repository, run ``bash build.sh``, copy the
  Python sources (``COPY motor`` / ``COPY examples``) or install in editable
  mode (``pip install -e``).

The discovered ``docker/**/Dockerfile`` set minus the explicit
``--allow-dev-image`` exceptions must equal the runtime image list. Exceptions
carry a resolvable decision: the path must be named verbatim in a
``decisions/*.md`` file (and, when ``--decision`` is given, in that file).

    python -I tools/deploy/check_dockerfiles.py \
        --root docker/ --runtime-images capabilities/runtime-images.txt \
        --allow-dev-image docker/mindie-motor-vllm/master/Dockerfile

Exit codes: 0 = accepted, 1 = violation, 2 = usage/tooling error.
"""

import argparse
import json
import os
import re
import sys
from pathlib import Path

FORBIDDEN = [
    (re.compile(r"\bgit\s+clone\b"), "git clone"),
    (re.compile(r"\bbash\s+build\.sh\b"), "bash build.sh"),
    (re.compile(r"\bCOPY\s+(?:--[^ ]+\s+)*motor(?:/|\s|$)"), "COPY motor"),
    (re.compile(r"\bCOPY\s+(?:--[^ ]+\s+)*examples(?:/|\s|$)"), "COPY examples"),
    (re.compile(r"\bpip[0-9.]*\s+install\b[^\n]*\s-e\s"), "pip install -e"),
]
WHEEL_INSTALL = re.compile(
    r"\bpip[0-9.]*\s+install\b[^\n]*\b(?:dist/)?motor-[^\s/]*\.whl\b"
)


def discover(root, repo_root):
    """Repository-relative Dockerfile paths under ``root`` (POSIX separators)."""
    base = Path(repo_root).resolve()
    entries = []
    for path in Path(root).rglob("Dockerfile"):
        try:
            relative = path.resolve().relative_to(base)
        except ValueError:
            relative = path
        entries.append(str(relative).replace("\\", "/"))
    return sorted(entries)


def load_runtime_images(path):
    entries = []
    for line in Path(path).read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        entries.append(line)
    return entries


def decision_mentions(repo_root, dockerfile):
    normalized = dockerfile.replace("\\", "/")
    directory = Path(repo_root) / "decisions"
    if not directory.is_dir():
        return []
    hits = []
    for path in sorted(directory.glob("*.md")):
        try:
            text = path.read_text(encoding="utf-8")
        except OSError:
            continue
        if normalized in text:
            hits.append(str(path.relative_to(repo_root)).replace("\\", "/"))
    return hits


def check_file(path, text):
    errors = []
    for pattern, label in FORBIDDEN:
        if pattern.search(text):
            errors.append("%s: forbidden %r (images install the prebuilt wheel)" % (path, label))
    if not WHEEL_INSTALL.search(text):
        errors.append("%s: does not install a prebuilt dist/motor-*.whl" % path)
    return errors


def run(args):
    errors = []
    repo_root = Path(args.repo_root).resolve()
    runtime = load_runtime_images(args.runtime_images)
    exceptions = list(args.allow_dev_image or [])
    discovered = set(discover(args.root, repo_root))
    runtime_set = set(runtime)
    if len(runtime) != len(runtime_set):
        errors.append("%s contains duplicate entries" % args.runtime_images)
    unexpected = sorted(discovered - runtime_set - set(exceptions))
    missing = sorted(runtime_set - discovered)
    stale = sorted(set(exceptions) - discovered)
    if unexpected:
        errors.append(
            "Dockerfile(s) neither runtime images nor exceptions: %s" % ", ".join(unexpected)
        )
    if missing:
        errors.append("runtime image list names missing Dockerfile(s): %s" % ", ".join(missing))
    if stale:
        errors.append("exception path(s) do not exist: %s" % ", ".join(stale))
    for path in runtime:
        if path not in discovered:
            continue
        text = (repo_root / path).read_text(encoding="utf-8", errors="replace")
        errors.extend(check_file(path, text))
    for path in exceptions:
        hits = decision_mentions(repo_root, path)
        if args.decision:
            decision = Path(args.decision)
            if not decision.is_file():
                errors.append("exception %s: decision %s does not exist" % (path, args.decision))
            elif path not in decision.read_text(encoding="utf-8"):
                errors.append(
                    "exception %s: decision %s does not mention the path" % (path, args.decision)
                )
            elif not hits:
                errors.append("exception %s: no decisions/*.md mentions the path" % path)
        elif not hits:
            errors.append(
                "exception %s: no decisions/*.md mentions the path (resolvable decision)" % path
            )
    if errors:
        for message in errors:
            print("[FAIL] %s" % message, file=sys.stderr)
        return 1
    print("P22_DOCKERFILES=%d" % len(runtime))
    print("P22_DOCKERFILE_EXCEPTIONS=%d" % len(exceptions))
    return 0


# --- selftest ---------------------------------------------------------------

GOOD_DOCKERFILE = """\
FROM base
COPY dist/motor-3.1.0-py3-none-any.whl /tmp/
RUN pip install --no-cache-dir /tmp/motor-3.1.0-py3-none-any.whl
"""

CLONE_DOCKERFILE = GOOD_DOCKERFILE + "RUN git clone https://example.invalid/motor.git\n"
COPY_DOCKERFILE = GOOD_DOCKERFILE + "COPY motor ./motor\n"
BUILD_SH_DOCKERFILE = GOOD_DOCKERFILE + "RUN bash build.sh\n"


def selftest():
    import tempfile

    passed = 0
    failed = 0

    def case(name, text, expect_ok, extra_exception=False):
        nonlocal passed, failed
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            image_dir = root / "docker" / "img"
            image_dir.mkdir(parents=True)
            dockerfile = image_dir / "Dockerfile"
            dockerfile.write_text(text, encoding="utf-8")
            runtime = root / "runtime-images.txt"
            relative = str(dockerfile.relative_to(root)).replace("\\", "/")
            if extra_exception:
                runtime.write_text("", encoding="utf-8")
                (root / "decisions").mkdir()
                (root / "decisions" / "p22-dev-image.md").write_text(
                    "dev image exception: %s\n" % relative, encoding="utf-8"
                )
            else:
                runtime.write_text(relative + "\n", encoding="utf-8")

            class Args:
                pass

            args = Args()
            args.repo_root = str(root)
            args.root = str(root / "docker")
            args.runtime_images = str(runtime)
            args.allow_dev_image = [relative] if extra_exception else []
            args.decision = ""
            rc = run(args)
            if (rc == 0) == expect_ok:
                passed += 1
                print("[OK] selftest %r (rc=%d, expected %s)" % (name, rc, "accept" if expect_ok else "reject"))
            else:
                failed += 1
                print(
                    "[FAIL] selftest %r: rc=%d but expected %s"
                    % (name, rc, "accept" if expect_ok else "reject"),
                    file=sys.stderr,
                )

    case("wheel-only image", GOOD_DOCKERFILE, True)
    case("git clone image", CLONE_DOCKERFILE, False)
    case("COPY motor image", COPY_DOCKERFILE, False)
    case("build.sh image", BUILD_SH_DOCKERFILE, False)
    case("dev image exception with decision", CLONE_DOCKERFILE, True, extra_exception=True)
    print("P22_DOCKERFILES_SELFTEST_PASS=%d" % passed)
    print("P22_DOCKERFILES_SELFTEST_FAIL=%d" % failed)
    print("P22_DOCKERFILES_SELFTEST_RC=%d" % (0 if failed == 0 else 1))
    return 0 if failed == 0 else 1


def main(argv):
    parser = argparse.ArgumentParser(add_help=True)
    parser.add_argument("--root", default="docker/")
    parser.add_argument("--runtime-images", default="capabilities/runtime-images.txt")
    parser.add_argument("--allow-dev-image", action="append", default=[])
    parser.add_argument("--decision", default="")
    parser.add_argument("--repo-root", default=".")
    parser.add_argument("--selftest", action="store_true")
    args = parser.parse_args(argv)
    if args.selftest:
        return selftest()
    try:
        return run(args)
    except (OSError, ValueError) as error:
        print("[FAIL] %s" % error, file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

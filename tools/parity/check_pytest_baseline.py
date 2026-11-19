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
"""Forwarder: ``tools/parity/check_pytest_baseline.py`` -> ``scripts/check_pytest_baseline.py``.

PLAN.md names both paths: the deliverable table owns
``scripts/check_pytest_baseline.py`` (p0) while §p0 G6 / §Quality gate spell the
gate command as ``python -I tools/parity/check_pytest_baseline.py --junit ...``.
Like ``tools/parity/write_not_proven.sh`` this is the same contract, not a
re-implementation: it runs the owning script in-process with the argv untouched,
so rc/exit codes and stdout/stderr are identical (A10: p0 may add
``tools/parity/check_*.py``).

    python -I tools/parity/check_pytest_baseline.py --junit out/pytest-p0.xml
"""

from __future__ import annotations

import pathlib
import runpy
import sys

_REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
_TARGET = _REPO_ROOT / "scripts" / "check_pytest_baseline.py"


def main() -> int:
    if not _TARGET.is_file():
        print(f"[FAIL] missing owning script: {_TARGET}", file=sys.stderr)
        return 2
    # Same process, same cwd, same argv: the owning script's contract is preserved.
    runpy.run_path(str(_TARGET), run_name="__main__")
    return 0


if __name__ == "__main__":
    sys.exit(main())

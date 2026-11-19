#!/bin/bash
# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
#
# Feature-gating machine check (A39 / §质量门 feature 覆盖, owner p0 批 2 fix-up).
#
#   bash scripts/check_feature_gating.sh              # verify every [[feature_gate]]
#   bash scripts/check_feature_gating.sh --selftest   # counterexamples must be rejected
#
# For each registered feature with `gates_code` (default true):
#   (i)  the crate root gates at least one `mod`/`pub mod` with
#        `#[cfg(feature = "<feature>")]` (declarations alone are not evidence);
#   (ii) `cargo check -p <crate> --no-default-features --locked` rc0;
#   (iii)`cargo check -p <crate> --features <feature> --locked` rc0.
# `gates_code = false` is only accepted with a non-empty `reason` and
# `review_by_phase` (PLAN A39).
#
# Exit 0 = all gates satisfied; 1 = violation; 2 = usage/setup error.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

MODE="check"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --selftest) MODE="selftest"; shift ;;
        --root) ROOT="${2:?--root requires a path}"; shift 2 ;;
        --help | -h)
            sed -n '12,28p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

PYTHON_BIN=""
for candidate in "${PYTHON_BIN:-}" python3 python; do
    [[ -n "${candidate}" ]] || continue
    command -v "${candidate}" >/dev/null 2>&1 || continue
    if "${candidate}" -c 'import tomllib' >/dev/null 2>&1; then
        PYTHON_BIN="${candidate}"
        break
    fi
done
if [[ -z "${PYTHON_BIN}" ]]; then
    echo "[FAIL] no Python >= 3.11 (tomllib) found" >&2
    exit 2
fi

"${PYTHON_BIN}" -I - "${MODE}" "${ROOT}" <<'PY'
import json
import pathlib
import re
import subprocess
import sys
import tempfile
import tomllib

ROOT = pathlib.Path(sys.argv[2]).resolve()
GATE_RE = re.compile(r"#\[cfg\(\s*feature\s*=\s*\"([^\"]+)\"\s*\)\]\s*(?:pub\s+)?mod\s+[A-Za-z_]")


def fail(message):
    print("[FAIL] %s" % message, file=sys.stderr)


def cargo_check(crate, extra, cwd):
    proc = subprocess.run(
        ["cargo", "check", "-p", crate, *extra],
        cwd=str(cwd),
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        check=False,
    )
    return proc.returncode, proc.stdout


def static_check(crate_root, feature):
    roots = [crate_root / "src" / "lib.rs", crate_root / "src" / "main.rs"]
    texts = []
    for path in roots:
        if path.is_file():
            texts.append(path.read_text(encoding="utf-8", errors="replace"))
    if not texts:
        return "crate root has no src/lib.rs or src/main.rs"
    gated = set()
    for text in texts:
        gated.update(GATE_RE.findall(text))
    if feature not in gated:
        return "crate root does not gate any mod with #[cfg(feature = %r)] (A39)" % feature
    return None


def crate_root_for(crate):
    raw = subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"],
        cwd=str(ROOT),
    )
    for package in json.loads(raw)["packages"]:
        if package["name"] == crate:
            return pathlib.Path(package["manifest_path"]).parent
    return None


def done_phases():
    done = set()
    for number in range(23):
        path = ROOT / "out" / ("gate-p%d.json" % number)
        if not path.is_file():
            continue
        try:
            with path.open("r", encoding="utf-8") as handle:
                if json.load(handle).get("gate_exit") == 0:
                    done.add("p%d" % number)
        except (OSError, ValueError):
            continue
    return done


def check_real():
    allowlist = ROOT / "capabilities" / "deps-allowlist.toml"
    if not allowlist.is_file():
        fail("missing %s" % allowlist)
        return 1
    with allowlist.open("rb") as handle:
        gates = tomllib.load(handle).get("feature_gate", [])
    done = done_phases()
    errors = []
    checked = 0
    for gate in gates:
        crate = gate.get("crate", "")
        feature = gate.get("feature", "")
        gates_code = gate.get("gates_code", True)
        owner = gate.get("owner_phase", "")
        if not crate or not feature:
            errors.append("feature_gate entry needs crate + feature: %r" % gate)
            continue
        if gates_code is False:
            if not gate.get("reason") or not gate.get("review_by_phase"):
                errors.append(
                    "%s/%s has gates_code=false without reason + review_by_phase (A39)"
                    % (crate, feature)
                )
            continue
        if owner and owner not in done:
            print("[NOT-RUN] feature gate %s/%s: owner %s is not done yet" % (crate, feature, owner))
            continue
        checked += 1
        crate_root = crate_root_for(crate)
        if crate_root is None:
            errors.append("feature_gate crate %r is not a workspace member" % crate)
            continue
        static_error = static_check(crate_root, feature)
        if static_error:
            errors.append("%s/%s: %s" % (crate, feature, static_error))
        rc, output = cargo_check(crate, ["--no-default-features", "--locked"], ROOT)
        if rc != 0:
            errors.append("%s/%s: --no-default-features rc=%d" % (crate, feature, rc))
        rc, output = cargo_check(crate, ["--features", feature, "--locked"], ROOT)
        if rc != 0:
            errors.append("%s/%s: --features %s rc=%d" % (crate, feature, feature, rc))
        if not errors:
            print("[OK] feature gate %s/%s" % (crate, feature))
    for message in errors:
        fail(message)
    if errors:
        return 1
    print("[OK] check_feature_gating: %d feature gate(s) checked" % checked)
    return 0


def write_crate(directory, lib_rs, features_toml):
    (directory / "src").mkdir(parents=True)
    (directory / "Cargo.toml").write_text(
        "[package]\nname = \"selftest-feature\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n%s\n"
        % features_toml,
        encoding="utf-8",
    )
    (directory / "src" / "lib.rs").write_text(lib_rs, encoding="utf-8")


def check_temp_crate(directory, feature):
    static_error = static_check(directory, feature)
    if static_error:
        return ["static: " + static_error]
    errors = []
    for extra, label in (
        (["--no-default-features"], "no-default-features"),
        (["--features", feature], "--features %s" % feature),
    ):
        rc, output = cargo_check("selftest-feature", extra, directory)
        if rc != 0:
            errors.append("%s rc=%d" % (label, rc))
    return errors


def selftest():
    feature = "demo"
    failures = 0
    with tempfile.TemporaryDirectory(prefix=".feature-gating-") as tmp:
        base = pathlib.Path(tmp)

        good = base / "good"
        write_crate(good, "#[cfg(feature = \"demo\")]\npub mod gated;\n", "[features]\ndemo = []\n")
        (good / "src" / "gated.rs").write_text("pub fn f() {}\n", encoding="utf-8")
        if check_temp_crate(good, feature):
            failures += 1
            fail("selftest 'gated mod with passing feature checks' should pass")

        bad_static = base / "bad_static"
        write_crate(bad_static, "pub mod ungated;\n", "[features]\ndemo = []\n")
        (bad_static / "src" / "ungated.rs").write_text("pub fn f() {}\n", encoding="utf-8")
        if not check_temp_crate(bad_static, feature):
            failures += 1
            fail("selftest 'mod without cfg gate' should be rejected")

        bad_default = base / "bad_default"
        write_crate(
            bad_default,
            "#[cfg(feature = \"demo\")]\npub mod gated;\n#[cfg(not(feature = \"demo\"))]\ncompile_error!(\"demo required\");\n",
            "[features]\ndefault = [\"demo\"]\ndemo = []\n",
        )
        (bad_default / "src" / "gated.rs").write_text("pub fn f() {}\n", encoding="utf-8")
        if not check_temp_crate(bad_default, feature):
            failures += 1
            fail("selftest '--no-default-features must fail' should be rejected")

    if failures:
        return 1
    print("[OK] check_feature_gating selftest: 3 case(s) behaved as specified")
    return 0


if sys.argv[1] == "selftest":
    sys.exit(selftest())
sys.exit(check_real())
PY

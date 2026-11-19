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
# Reverse self-check for the acceptance harness (A12 rule 3).
#
# Every counterexample below must FAIL. If any of them returns 0, the gate that was
# supposed to catch it is blind and this script exits 1. The count is asserted by the
# summary line; batch 2 of p0 grows the matrix to >=12 classes.
#
#   bash scripts/acceptance_selftest.sh

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

PYTHON_BIN="${PYTHON_BIN:-python3}"
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

# R45-16(i): the base acceptance map has exactly one definition (this script).
# `--dump-base` publishes it as JSON for the sync gate; `--audit` is the live
# read-only audit of committed gates (`git show HEAD:out/gate-pN.json`).
print_base_json() {
    "${PYTHON_BIN}" -I - <<'PY'
import json
import os

BASE = {
    "p9": [
        "p9-k8s-tests", "p9-target-lists", "p9-configmap-golden", "p9-watch-replay",
        "p9-fault-manager", "p9-watch-transport", "p9-fault-runtime-wiring",
        "p9-contract-rust", "p9-contract-python", "p9-contract-themes",
        "p9-provenance-controller", "p9-provenance-python", "p9-env-evidence",
        "p9-features", "p9-not-proven-check", "p9-resolution-audit",
        "p9-deferred-not-proven", "p9-gate-selftest", "p9-rust-ci", "p9-rollback",
    ],
    "p10": [
        "p10-strategy-matrix", "p10-dp-scale-down-txn", "p10-serving-overlay",
        "p10-can-serve-convergence", "p10-target-lists", "p10-fixtures-manifest",
        "p10-contract-rust", "p10-contract-python", "p10-provenance-controller",
        "p10-env-evidence", "p10-not-proven-check", "p10-resolution-audit",
        "p10-rollback", "p10-rust-ci", "p10-gate-selftest",
    ],
    "p11": [
        "p11-domain-tests", "p11-conformance-tests", "p11-purity-tree",
        "p11-purity-direct", "p11-purity-forbid", "p11-resolution-audit",
        "p11-not-proven-check", "p11-gate-selftest", "p11-rollback", "p11-rust-ci",
    ],
    # 55th revision (§p13 细节, R55-7): p13 enters BASE so its committed gate is
    # machine-checked; the 12 ids are fixed and must not be deleted.
    "p13": [
        "p13-policy-replay", "p13-arbitration-replay", "p13-affinity-scoring",
        "p13-dynamic-bucket", "p13-tokenizer-equivalence", "p13-target-lists",
        "p13-fixtures-manifest", "p13-not-proven-check", "p13-resolution-audit",
        "p13-gate-selftest", "p13-rust-ci", "p13-rollback",
    ],
    "p14": [
        "p14-prefill-body-golden", "p14-stream-transcript", "p14-error-mapping",
        "p14-obfuscation-negative", "p14-render-tokenization", "p14-render-client",
        "p14-derender-stream", "p14-render-normalization", "p14-token-only",
        "p14-a3-error-body-reuse", "p14-target-lists", "p14-fixtures-manifest",
        "p14-features", "p14-feature-gating", "p14-rust-ci", "p14-gate-selftest",
        "p14-not-proven-check", "p14-resolution-audit", "p14-rollback",
    ],
    "p12": [
        "p12-zmq-bindings", "p12-msgpack-frames", "p12-shm-binding",
        "p12-instance-version-seq", "p12-lib", "p12-target-lists",
        "p12-zmq-interop", "p12-frozen-refs", "p12-features",
        "p12-feature-gating", "p12-fixtures-manifest", "p12-not-proven-check",
        "p12-resolution-audit", "p12-rollback", "p12-rust-ci",
        "p12-gate-selftest", "p12-purity-tree", "p12-feature-isolation",
        "p12-frozen-tracked", "p12-lib-default", "p12-domain-reuse",
        "p12-metrics-golden", "p12-session-affinity", "p12-agent-hint-lifecycle",
        "p12-agent-hint-metrics", "p12-dp-stats", "p12-kv-usage",
        "p12-scheduler-metrics", "p12-scheduler-client", "p12-scheduler-server",
    ],
    # 70th revision (§p15 细节, PLAN): the 14 fixed ids. p15 enters BASE on its
    # first record; the set is two-way equal with the PLAN block.
    "p15": [
        "p15-crate-tests", "p15-router-selection", "p15-coordination-mode",
        "p15-metaserver-callbacks", "p15-rescheduler-plans",
        "p15-dispatch-replay", "p15-target-lists", "p15-contract-python",
        "p15-features", "p15-rust-ci", "p15-gate-selftest",
        "p15-not-proven-check", "p15-resolution-audit", "p15-rollback",
    ],
    # 67th revision (§p19 细节, PLAN Q): the 17 fixed ids. p19 is audited from
    # its first record; the set is two-way equal with the PLAN block.
    "p19": [
        "p19-crate-tests", "p19-manifest-golden", "p19-port-conflict",
        "p19-config-tool-golden", "p19-target-lists", "p19-contract-rust",
        "p19-contract-python", "p19-provenance", "p19-wheel",
        "p19-wheel-member", "p19-features", "p19-fixtures-manifest",
        "p19-rust-ci", "p19-gate-selftest", "p19-not-proven-check",
        "p19-resolution-audit", "p19-rollback",
    ],
    # 78th revision (§p17 细节): the 23 fixed ids. p17 is audited from its
    # first record; the set is two-way equal with the PLAN block.
    "p17": [
        "p17-crate-tests", "p17-role-bin", "p17-api-surface", "p17-readiness",
        "p17-middleware", "p17-precision-sampling", "p17-register-cli",
        "p17-target-lists", "p17-fixtures-manifest", "p17-contract-obs",
        "p17-contract-mgmt", "p17-contract-python", "p17-provenance-batch-a",
        "p17-provenance-batch-b", "p17-role-supervision-drill", "p17-wheel",
        "p17-wheel-member", "p17-features", "p17-rust-ci",
        "p17-gate-selftest", "p17-not-proven-check", "p17-resolution-audit",
        "p17-rollback",
    ],
    # 90th revision (§p18 细节): the 16 fixed ids (two batches). The set is
    # two-way equal with the PLAN block; p18-provenance stays the final
    # four-role assertion while p18-provenance-batch-a carries the infer row.
    "p18": [
        "p18-crate-tests", "p18-process-topology", "p18-reuseport",
        "p18-role-shm", "p18-shutdown-order", "p18-restart-rate-limit",
        "p18-orphan-ppid", "p18-standalone-smoke", "p18-provenance-batch-a",
        "p18-provenance", "p18-fixtures-manifest", "p18-not-proven-check",
        "p18-resolution-audit", "p18-rust-ci", "p18-gate-selftest",
        "p18-rollback",
    ],
    # 98th revision (§p20 细节): the 15 fixed ids (two batches; p20-wheel joins
    # the batch-A surface). The set is two-way equal with the PLAN block;
    # p20-details owns the per-id markers.
    "p20": [
        "p20-crate-tools", "p20-probe-matrix", "p20-prestop-matrix",
        "p20-pod-hooks", "p20-startup-assets", "p20-configmap-set",
        "p20-role-scripts", "p20-provenance", "p20-wheel", "p20-features",
        "p20-rust-ci", "p20-not-proven-check", "p20-resolution-audit",
        "p20-gate-selftest", "p20-rollback",
    ],
    # 100th revision (§p21 细节): the 14 fixed ids. p21 is audited from its
    # first record; the set is two-way equal with the PLAN block.
    # 100th revision (§p21 细节; 104th plan-audit N02): 16 fixed ids. The
    # rust-ci and venv-bins ids carry the recorded CI and wheel evidence.
    "p21": [
        "p21-provenance", "p21-conformance", "p21-pytest-diff",
        "p21-no-python-process", "p21-perf", "p21-hardware",
        "p21-startup-assets", "p21-route-commitments", "p21-aggregate",
        "p21-gate-summary", "p21-gate-selftest", "p21-not-proven-check",
        "p21-resolution-audit", "p21-rollback", "p21-rust-ci",
        "p21-venv-bins",
    ],
    # 104th plan-audit N07: the nine fixed p22 ids. p22 is not audited against
    # this set by `--audit` (AUDIT_EXEMPT), but the set is fixed here so the
    # recorder and the sync gate compare the same literals.
    "p22": [
        "p22-wheel-import-fail", "p22-pythonpath-staged", "p22-syspath-clean",
        "p22-wheel-no-py", "p22-find-packages", "p22-binaries-no-libpython",
        "p22-binaries-version", "p22-no-python-process", "p22-etcd-readback",
    ],
}
# Selftest hook (70th revision): --dump-base honours an explicit override so
# the BASE-key guard itself can be exercised with positive/negative controls.
_override = os.environ.get("ACCEPTANCE_BASE_OVERRIDE")
if _override:
    BASE = json.loads(_override)
# PLAN §Phases (57th revision): the phase base `B` is a PLAN constant, not
# `commits[0]^` (R57-12). p12/p13/p14 are the literals PLAN lists; p9-p11 are
# the parents of their first delivery commits.
PHASE_BASE = {
    "p9": "4771faed",
    "p10": "d6ff859d",
    "p11": "49d197af",
    "p12": "d32f2583",
    "p13": "da202f74",
    "p14": "f9d0e68a^",
    # p15: parent of the first delivery commit (`e36a203c`, batch 1). The phase
    # base is derived, not a PLAN literal; it lands with BASE["p15"] on the
    # first record (PLAN §p15 细节).
    "p15": "7bc30132994f1ed2d91338a8a22fb99ee0c6290d",
    # p19 batch 1 shard commit's parent (PLAN §p19 细节 R73-3: P19_BASELINE and
    # PHASE_BASE["p19"] are the same literal 40-hex constant).
    "p19": "057450008784a31c5eade505fb201d75f5f07d41",
    # pre-p17 base (the first p17 delivery commit's parent; unchanged by the
    # 85th revision's batch A product baseline e168f15c).
    "p17": "18180b7859497b62ca330b519c918b158d53b8d7",
    # 90th revision (§p18 细节): parent of the first batch A delivery commit
    # cda213cc (process model). Derived value, not a PLAN literal; it lands
    # with BASE["p18"] on the first record.
    "p18": "00fbd2ff9c12f1e0cba1929c3cd2c47613628de4",
    # 90th revision (§p20 细节): parent of the first batch A delivery commit
    # 6bd1dc80 (probe/prestop/pod hooks). Derived value; lands with BASE["p20"].
    "p20": "ed9efae969c245c3c1054a16c204ee460ac9223d",
    # 100th revision (§p21 细节): parent of the first p21 delivery commit
    # 132362c6 (inference routes). Derived value; lands with BASE["p21"].
    "p21": "9dede38b1dea7ce0d89512a3004e75e9a3e3c821",
    # 104th plan-audit N05 / §p22 细节: parent of the first p22 delivery commit
    # (the local cutover tooling batch). Derived value; lands with BASE["p22"]
    # and the nine p22-* markers before `out/gate-p22.json` is recorded.
    "p22": "7364dbc862ef2f04672e54e3f33bf7a1fa9654c3",
}
# Selftest hook (76th revision): the PHASE_BASE guard can be exercised too.
# Applied after the literal so it actually replaces it.
_phase_override = os.environ.get("ACCEPTANCE_PHASE_BASE_OVERRIDE")
if _phase_override:
    PHASE_BASE = json.loads(_phase_override)
# PLAN §Acceptance·质量门 第 1 条 (57th revision): BASE is an independent PLAN
# constant. Dropping or inventing a phase here is a hard failure; rust_ci.sh
# asserts the same enumeration against its own constant (never `--dump-base`).
EXPECTED_BASE_PHASES = ["p9", "p10", "p11", "p12", "p13", "p14"]
# 70th revision (PLAN §Acceptance·质量门): BASE may grow beyond the historical
# six only by these extras. p15 lands together with PHASE_BASE["p15"] on its
# first record; p19 is already recorded under 67th revision. Any other key
# (notably p16, which is grandfathered) is a hard failure.
BASE_EXTRA_PHASES = {"p15", "p17", "p18", "p19", "p20", "p21", "p22"}
# 76th revision (§p15 细节): p15's BASE, PHASE_BASE and marker table land in the
# same commit as `out/gate-p15.json`; a record without them is invalid.
# 90th revision (§p18/§p20 细节): p18 and p20 are required extras with the same obligation.
# 100th revision (§p21 细节): p21 lands its 14-id base with the gate wrapper.
BASE_REQUIRED_EXTRAS = {"p15", "p17", "p18", "p19", "p20", "p21"}
# 67th revision (PLAN §Goal D): `--audit` covers the explicit p9-p21 set.
# p9-p14 keep the historical six-phase artifact; p15-p21 record under the
# then-current audit surface (13 phases from p21 onward; PLAN's "= 12" line
# predates p21 joining AUDITED_PHASES — see decisions/p21-audit-count.md).
EXPECTED_AUDITED_PHASES = ["p%d" % index for index in range(9, 22)]
EXPECTED_AUDIT_PHASES_COUNT = 13
if not set(EXPECTED_BASE_PHASES) <= set(BASE):
    raise SystemExit(
        "[FAIL] BASE keys %r miss a historical phase (R57-1/R70)"
        % (sorted(BASE, key=lambda item: int(item[1:])),)
    )
if not (set(BASE) - set(EXPECTED_BASE_PHASES)) <= BASE_EXTRA_PHASES:
    raise SystemExit(
        "[FAIL] BASE keys %r contain a non-extra phase (R70; p16 is grandfathered)"
        % (sorted(set(BASE) - set(EXPECTED_BASE_PHASES)),)
    )
if not BASE_REQUIRED_EXTRAS <= set(BASE):
    raise SystemExit(
        "[FAIL] BASE keys %r miss required extra %r (R70)"
        % (sorted(BASE, key=lambda item: int(item[1:])), sorted(BASE_REQUIRED_EXTRAS))
    )
if len(EXPECTED_BASE_PHASES) != 6:
    raise SystemExit("[FAIL] historical BASE enumeration is not six phases (R70)")
if PHASE_BASE.get("p16") is not None:
    raise SystemExit("[FAIL] p16 must not gain a PHASE_BASE entry (grandfather, R70)")
# 104th plan-audit N01: the previous assertion compared len(EXPECTED_AUDITED_PHASES)
# with EXPECTED_AUDIT_PHASES_COUNT -- the count was derived from the same set.
# The two independent assertions are: the set equals the literal p9..p21 list and
# the count equals the PLAN constant 13.
if EXPECTED_AUDITED_PHASES != ["p%d" % index for index in range(9, 22)]:
    raise SystemExit("[FAIL] AUDITED_PHASES set is not the literal p9..p21 list (N01)")
if EXPECTED_AUDIT_PHASES_COUNT != 13:
    raise SystemExit("[FAIL] AUDITED_PHASES count is not the PLAN constant 13 (N01)")
# 104th plan-audit N07: p22 is an explicit audit exemption (AUDIT_EXEMPT=p22;
# only evidence-tree/rollback/product-tree are recomputed for it).
if not (set(BASE) - {"p22"}) <= set(EXPECTED_AUDITED_PHASES):
    raise SystemExit("[FAIL] BASE contains a phase outside the audit surface (R67)")
# 76th revision (§p15 细节): every BASE phase needs its phase base, and p15's
# 14-id set is fixed (a deleted id invalidates the record).
BASE_ID_COUNTS = {"p15": 14, "p17": 23, "p18": 16, "p20": 15, "p21": 16, "p22": 9}
for _phase in BASE:
    if _phase not in PHASE_BASE:
        raise SystemExit(
            "[FAIL] BASE[%s] has no PHASE_BASE entry (R76)" % _phase
        )
for _phase, _count in BASE_ID_COUNTS.items():
    if _phase in BASE and len(set(BASE[_phase])) != _count:
        raise SystemExit(
            "[FAIL] BASE[%s] must keep exactly %d ids (R76)" % (_phase, _count)
        )
print(json.dumps(
    {phase: {"ids": ids, "base": PHASE_BASE.get(phase)} for phase, ids in BASE.items()},
    sort_keys=True,
))
PY
}

audit_surfaces() {
    local root="$1"
    ACCEPTANCE_BASE_JSON="$(print_base_json)" "${PYTHON_BIN}" -I - "${root}" <<'PY'
import json
import os
import pathlib
import re
import subprocess
import sys

root = pathlib.Path(sys.argv[1])
BASE = json.loads(os.environ["ACCEPTANCE_BASE_JSON"])
# 67th revision (PLAN §Goal D): the audit surface is the explicit p9-p21 set,
# not just the historical BASE six. Unrecorded phases are visible skips.
AUDITED_PHASES = ["p%d" % index for index in range(9, 22)]


def git(*args):
    return subprocess.run(
        ["git", "-C", str(root)] + list(args),
        capture_output=True,
        text=True,
        encoding="utf-8",
    )


errors = []
progress = root / "PROGRESS.md"
if not progress.is_file():
    print("[FAIL] --audit: missing PROGRESS.md under %s" % root, file=sys.stderr)
    sys.exit(1)
statuses = {}
results = {}
for line in progress.read_text(encoding="utf-8").splitlines():
    stripped = line.strip()
    if not stripped.startswith("|"):
        continue
    cells = [cell.strip() for cell in stripped.strip("|").split("|")]
    if cells and re.fullmatch(r"p\d+", cells[0]) and len(cells) >= 4:
        statuses[cells[0]] = cells[3].strip("` ")
        results[cells[0]] = cells[4] if len(cells) >= 5 else ""

skipped = 0
for phase in sorted(AUDITED_PHASES, key=lambda item: int(item[1:])):
    entry = BASE.get(phase) or {}
    expected = entry.get("ids", []) if isinstance(entry, dict) else entry
    status = statuses.get(phase)
    result = results.get(phase, "")
    ref = "HEAD:out/gate-%s.json" % phase
    tracked = git("cat-file", "-e", ref).returncode == 0
    worktree = root / "out" / ("gate-%s.json" % phase)
    if tracked:
        if not worktree.is_file():
            errors.append("%s: tracked gate missing from the worktree (A9(a))" % phase)
        else:
            porcelain = git("status", "--porcelain", "--", "out/gate-%s.json" % phase).stdout.strip()
            if porcelain:
                errors.append("%s: tracked gate is modified in the worktree (A9(a))" % phase)
    # A9(c) 55th revision: a phase that is in the documented re-record
    # transition is an explicit, visible skip -- its gate is re-recorded in the
    # same phase fix-up and must not be audited against the new BASE yet.
    if tracked and result.startswith("gate-invalid:"):
        print("AUDIT_SKIP=%s reason=gate-invalid-pending-rerecord" % phase)
        skipped += 1
        continue
    if not tracked:
        if status == "done":
            errors.append(
                "%s: done phase has no committed HEAD:out/gate-%s.json (R45-5)" % (phase, phase)
            )
        elif status == "in_progress" and result.startswith("gate-invalid:"):
            errors.append(
                "%s: in_progress phase carries gate-invalid: but has no committed gate (A9(c))"
                % phase
            )
        else:
            # 67th revision: an unrecorded audited phase is a visible skip and
            # never counted as an error (it is not yet a gate record).
            print("AUDIT_SKIP=%s reason=never-recorded" % phase)
            skipped += 1
        continue
    try:
        document = json.loads(git("show", ref).stdout)
    except ValueError as exc:
        errors.append("%s: committed gate is not JSON: %s" % (phase, exc))
        continue
    ids = {
        entry.get("id")
        for entry in document.get("acceptance", [])
        if isinstance(entry, dict)
    }
    missing = [identifier for identifier in expected if identifier not in ids]
    if missing:
        errors.append(
            "%s: committed gate is missing base id(s): %s (R45-5)" % (phase, ", ".join(missing))
        )
    for entry in document.get("acceptance", []):
        identifier = str(entry.get("id", ""))
        evidence = str(entry.get("evidence", ""))
        if re.match(r"^p\d+-(not-proven-check|resolution-audit)$", identifier) and evidence.startswith(
            "host:"
        ):
            errors.append(
                "%s: %s closing evidence must be a linux-gate artifact: (R45-5)"
                % (phase, identifier)
            )
    # R57-11 / R58 P24: every out/*.log the gate points at must still be the
    # committed, unmodified file (evidence-tree; applies to p9-p14 BASE).
    referenced = []
    for entry in document.get("acceptance", []):
        if not isinstance(entry, dict):
            continue
        evidence = str(entry.get("evidence", ""))
        if evidence.startswith(("artifact:", "host:")):
            referenced.append(evidence.split(":", 1)[1].rsplit("@sha256:", 1)[0])
    for row in document.get("evidence", []):
        if not isinstance(row, dict):
            continue
        for artifact in row.get("artifacts") or []:
            if isinstance(artifact, dict) and artifact.get("path"):
                referenced.append(str(artifact["path"]))
    env_row = document.get("env")
    if isinstance(env_row, dict):
        for artifact in env_row.get("artifacts") or []:
            if isinstance(artifact, dict) and artifact.get("path"):
                referenced.append(str(artifact["path"]))
    for segment in document.get("rollback_segments") or []:
        if isinstance(segment, dict) and segment.get("log_artifact"):
            referenced.append(str(segment["log_artifact"]).rsplit("@sha256:", 1)[0])
    rollback_log = document.get("rollback_log")
    if isinstance(rollback_log, dict) and rollback_log.get("path"):
        referenced.append(str(rollback_log["path"]))
    for path in dict.fromkeys(referenced):
        if not path:
            continue
        if git("cat-file", "-e", "HEAD:%s" % path).returncode != 0:
            errors.append(
                "%s: referenced log %s is not committed (evidence-tree, R57-11)"
                % (phase, path)
            )
        elif not (root / path).is_file():
            errors.append(
                "%s: referenced log %s was moved out of the worktree (evidence-tree, R57-11)"
                % (phase, path)
            )
        elif git("status", "--porcelain", "--", path).stdout.strip():
            errors.append(
                "%s: referenced log %s was rewritten in the worktree (evidence-tree, R57-11)"
                % (phase, path)
            )

# 104th plan-audit N05 / PLAN §p22 细节: p22 is AUDIT_EXEMPT (it never joins
# AUDITED_PHASES; the summary stays 13 phases), but the exemption must not turn
# into "no recomputation at all". This independent function re-reads the
# committed p22 gate and recomputes the same three tokens the audit applies to
# the recorded phases:
#   * evidence-tree: every referenced log is committed and unmodified;
#   * product-tree:  `product_tree_equal is true`;
#   * rollback:      non-empty `rollback_reverted[]` and P22_ROLLBACK_MAIN=0.
def _p22_exempt_errors():
    errs = []
    reference = "HEAD:out/gate-p22.json"
    if git("cat-file", "-e", reference).returncode != 0:
        return errs
    try:
        document = json.loads(git("show", reference).stdout)
    except ValueError:
        return ["p22: committed gate is not JSON"]
    entry = BASE.get("p22") or {}
    expected = entry.get("ids", []) if isinstance(entry, dict) else entry
    ids = {
        str(item.get("id"))
        for item in document.get("acceptance", [])
        if isinstance(item, dict)
    }
    missing = [identifier for identifier in expected if identifier not in ids]
    if missing:
        errs.append("p22: committed gate is missing base id(s): %s" % ", ".join(missing))
    # 108th plan-audit G1: commit-set (fourth token) and the PHASE_BASE
    # identity. Both need real history; a synthetic fixture repo (selftest)
    # does not contain the recorded base, so they are skipped there.
    commits = [str(item) for item in document.get("commits") or []]
    extras = [str(item) for item in document.get("rollback_extra_commits") or []]
    # Same literal as the `--dump-base` program above (the audit runs in a
    # separate heredoc, so the constant is repeated; a drift makes the gate fail).
    literal = "7364dbc862ef2f04672e54e3f33bf7a1fa9654c3"
    base_resolves = (
        bool(literal)
        and git("cat-file", "-e", "%s^{commit}" % literal).returncode == 0
    )
    if base_resolves and not commits:
        errs.append("p22: commits[] is empty (commit-set)")
    elif base_resolves:
        parent = git("rev-parse", commits[0] + "^")
        actual = parent.stdout.strip() if parent.returncode == 0 else ""
        if actual != literal:
            errs.append(
                "p22: PHASE_BASE[p22]=%s != commits[0]^=%s (commit-set)"
                % (literal, actual)
            )
        registered = set()
        for sha in commits + extras:
            resolved = git("rev-parse", sha)
            if resolved.returncode == 0:
                registered.add(resolved.stdout.strip())
        window = git("rev-list", "%s..%s" % (literal, commits[-1]))
        if window.returncode == 0:
            for sha in window.stdout.split():
                subject = git("log", "-1", "--format=%s", sha).stdout.strip()
                if subject.startswith("[evidence]"):
                    continue
                if sha not in registered:
                    errs.append(
                        "p22: commit %s is not registered in commits[]/"
                        "rollback_extra_commits[] (commit-set)" % sha[:12]
                    )
    referenced = []
    entries = {}
    for item in document.get("acceptance", []):
        if not isinstance(item, dict):
            continue
        entries[str(item.get("id"))] = str(item.get("evidence", ""))
        evidence = str(item.get("evidence", ""))
        if evidence.startswith(("artifact:", "host:")):
            referenced.append(evidence.split(":", 1)[1].rsplit("@sha256:", 1)[0])
    for row in document.get("evidence", []):
        if not isinstance(row, dict):
            continue
        for artifact in row.get("artifacts") or []:
            if isinstance(artifact, dict) and artifact.get("path"):
                referenced.append(str(artifact["path"]))
    for segment in document.get("rollback_segments") or []:
        if isinstance(segment, dict) and segment.get("log_artifact"):
            referenced.append(str(segment["log_artifact"]).rsplit("@sha256:", 1)[0])
    rollback_log = document.get("rollback_log")
    if isinstance(rollback_log, dict) and rollback_log.get("path"):
        referenced.append(str(rollback_log["path"]))
    for path in dict.fromkeys(referenced):
        if not path:
            continue
        if git("cat-file", "-e", "HEAD:%s" % path).returncode != 0:
            errs.append("p22: referenced log %s is not committed (evidence-tree)" % path)
        elif not (root / path).is_file():
            errs.append("p22: referenced log %s was moved out of the worktree (evidence-tree)" % path)
        elif git("status", "--porcelain", "--", path).stdout.strip():
            errs.append("p22: referenced log %s was rewritten in the worktree (evidence-tree)" % path)
    if document.get("product_tree_equal") is not True:
        errs.append("p22: gate lacks product_tree_equal=true (product-tree)")
    rollback_evidence = entries.get("p22-rollback", "")
    text = ""
    if rollback_evidence.startswith(("artifact:", "host:")):
        relative = rollback_evidence.split(":", 1)[1].rsplit("@sha256:", 1)[0]
        target = root / relative
        if target.is_file():
            text = target.read_text(encoding="utf-8", errors="replace")
    if not rollback_evidence:
        errs.append("p22: gate has no p22-rollback acceptance entry (rollback)")
    elif not document.get("rollback_reverted"):
        errs.append("p22: rollback_reverted is empty (rollback)")
    elif not re.search(r"(?m)^P22_ROLLBACK_MAIN=0$", text):
        errs.append("p22: rollback log lacks P22_ROLLBACK_MAIN=0 (rollback)")
    return errs


errors.extend(_p22_exempt_errors())
for message in errors:
    print("[FAIL] --audit: %s" % message, file=sys.stderr)
print("AUDIT_EXEMPT=p22")
print(
    "AUDIT_SUMMARY phases=%d errors=%d skipped=%d"
    % (len(AUDITED_PHASES), len(errors), skipped)
)
sys.exit(1 if errors else 0)
PY
}

if [[ "${1:-}" == "--dump-base" ]]; then
    print_base_json
    exit 0
fi
if [[ "${1:-}" == "--audit" ]]; then
    shift
    audit_root="${ROOT}"
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --root)
                audit_root="${2:?--audit --root requires a path}"
                shift 2
                ;;
            *)
                echo "usage: $0 [--dump-base | --audit [--root DIR]]" >&2
                exit 2
                ;;
        esac
    done
    audit_surfaces "${audit_root}"
    exit $?
fi
if [[ $# -gt 0 ]]; then
    echo "usage: $0 [--dump-base | --audit [--root DIR]]" >&2
    exit 2
fi

TMP="$(mktemp -d)"
trap 'rm -rf "${TMP}"' EXIT

pass=0
fail=0

expect_fail() {
    local name="$1"
    shift
    if "$@" >"${TMP}/last.log" 2>&1; then
        echo "[FAIL] selftest '${name}': counterexample was ACCEPTED (gate is blind)" >&2
        sed -n '1,5p' "${TMP}/last.log" >&2
        fail=$((fail + 1))
    else
        echo "[OK] selftest '${name}': counterexample rejected"
        pass=$((pass + 1))
    fi
}

expect_pass() {
    local name="$1"
    shift
    if "$@" >"${TMP}/last.log" 2>&1; then
        echo "[OK] selftest '${name}': positive control accepted"
    else
        echo "[FAIL] selftest '${name}': positive control was rejected (gate is always red)" >&2
        sed -n '1,5p' "${TMP}/last.log" >&2
        fail=$((fail + 1))
    fi
}

# --- 1. wheel without the workload-shm cdylib --------------------------------
"${PYTHON_BIN}" -I - "${TMP}/broken.whl" <<'PY'
import sys
import zipfile
with zipfile.ZipFile(sys.argv[1], "w") as archive:
    archive.writestr("motor/__init__.py", "")
PY
expect_fail "wheel missing libmindie_workload_shm.so" \
    bash scripts/wheel_gate.sh --wheel "${TMP}/broken.whl" --expect capabilities/wheel-expect.json

# --- conformance binary -----------------------------------------------------
cargo build -q -p motor-conformance --locked
BIN="target/debug/motor-conformance"
case "$(uname -s)" in
    MINGW* | MSYS* | CYGWIN*) BIN="${BIN}.exe" ;;
esac
if [[ ! -x "${BIN}" ]]; then
    echo "[ERROR] conformance binary not found at ${BIN}" >&2
    exit 1
fi

# --- 2. zero-entry corpus ---------------------------------------------------
mkdir -p "${TMP}/empty/manifests"
printf '%s\n' '{"schema":2,"phase":"p0","corpus":[],"min_corpus":{"config":1}}' \
    > "${TMP}/empty/manifests/p0.json"
"${PYTHON_BIN}" -I - "${TMP}/empty/MANIFEST.json" "${TMP}/empty/manifests/p0.json" <<'PY'
import hashlib
import json
import sys
shard_sha = hashlib.sha256(open(sys.argv[2], "rb").read()).hexdigest()
manifest = {
    "schema": 2,
    "git_commit": "deadbeef",
    "shards": [{"path": "manifests/p0.json", "sha256": shard_sha, "phase": "p0"}],
}
json.dump(manifest, open(sys.argv[1], "w", encoding="utf-8"))
PY
expect_fail "zero fixtures" \
    "${BIN}" --fixtures "${TMP}/empty" --manifest "${TMP}/empty/MANIFEST.json" --strict-required

# --- 3. one-field divergence ------------------------------------------------
mkdir -p "${TMP}/diff/case" "${TMP}/diff/actuals/case" "${TMP}/diff/manifests"
printf '%s\n' '{"a":1,"b":2}' > "${TMP}/diff/case/payload.json"
printf '%s\n' '{"a":1}' > "${TMP}/diff/actuals/case/payload.json"
sha="$("${PYTHON_BIN}" -I -c 'import hashlib,sys;print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "${TMP}/diff/case/payload.json")"
"${PYTHON_BIN}" -I - "${TMP}/diff/MANIFEST.json" "${TMP}/diff/manifests/p0.json" "${sha}" <<'PY'
import hashlib
import json
import sys
shard = {
    "schema": 2,
    "phase": "p0",
    "corpus": [
        {
            "id": "case/payload",
            "component": "config",
            "kind": "config",
            "path": "case/payload.json",
            "expect": "case/payload.json",
            "sha256": sys.argv[3],
            "provenance": "selftest counterexample",
        }
    ],
    "min_corpus": {"config": 1},
}
with open(sys.argv[2], "w", encoding="utf-8") as handle:
    json.dump(shard, handle)
shard_sha = hashlib.sha256(open(sys.argv[2], "rb").read()).hexdigest()
manifest = {
    "schema": 2,
    "git_commit": "deadbeef",
    "shards": [{"path": "manifests/p0.json", "sha256": shard_sha, "phase": "p0"}],
}
with open(sys.argv[1], "w", encoding="utf-8") as handle:
    json.dump(manifest, handle)
PY
expect_fail "one-field divergence" \
    "${BIN}" --fixtures "${TMP}/diff" --manifest "${TMP}/diff/MANIFEST.json" \
    --actuals "${TMP}/diff/actuals" --strict-required

# --- 3b. edited shard (index sha256 no longer matches) ----------------------
cp -R "${TMP}/diff" "${TMP}/drift"
printf '\n' >> "${TMP}/drift/manifests/p0.json"
expect_fail "edited fixture shard" \
    "${BIN}" --fixtures "${TMP}/drift" --manifest "${TMP}/drift/MANIFEST.json" --strict-required

# --- 3c. MANIFEST without git_commit ---------------------------------------
mkdir -p "${TMP}/nocommit/manifests"
cp "${TMP}/diff/manifests/p0.json" "${TMP}/nocommit/manifests/p0.json"
"${PYTHON_BIN}" -I - "${TMP}/nocommit/MANIFEST.json" "${TMP}/nocommit/manifests/p0.json" <<'PY'
import hashlib
import json
import sys
shard_sha = hashlib.sha256(open(sys.argv[2], "rb").read()).hexdigest()
manifest = {
    "schema": 2,
    "shards": [{"path": "manifests/p0.json", "sha256": shard_sha, "phase": "p0"}],
}
json.dump(manifest, open(sys.argv[1], "w", encoding="utf-8"))
PY
expect_fail "MANIFEST without git_commit" \
    "${PYTHON_BIN}" -I tools/parity/record.py --check --manifest "${TMP}/nocommit/MANIFEST.json" \
    --fixtures "${TMP}/nocommit"

# --- 4. recording from Rust output -----------------------------------------
mkdir -p "${TMP}/record"
expect_fail "record against Rust output" \
    env MOTOR_RECORD_SOURCE=rust "${PYTHON_BIN}" -I tools/parity/record.py --write --dev \
    --manifest "${TMP}/record/MANIFEST.json" --fixtures "${TMP}/record/fixtures"

# --- 5. extra HTTP route ----------------------------------------------------
printf '%s\n' '{"routes":["GET /a"]}' > "${TMP}/routes-expected.json"
printf '%s\n' '{"routes":["GET /a","GET /b"]}' > "${TMP}/routes-actual.json"
expect_fail "extra route" \
    bash scripts/check_route_set.sh --expect "${TMP}/routes-expected.json" --actual "${TMP}/routes-actual.json"

# --- 6. importable `motor/` under a sys.path root ----------------------------
mkdir -p "${TMP}/site/motor"
: > "${TMP}/site/motor/__init__.py"
expect_fail "importable motor on sys.path" \
    bash scripts/check_no_importable_motor.sh --root "${TMP}/site"

# --- 7. residual python process --------------------------------------------
printf '%s\n' '{"pid":424242,"comm":"python3","argv":["/usr/bin/python3","-m","motor.coordinator.main"]}' \
    > "${TMP}/processes.jsonl"
expect_fail "residual python process" \
    bash scripts/verify_no_python_process.sh --process-list "${TMP}/processes.jsonl" \
    --allowlist capabilities/python-exempt.txt --strict

# --- 8. new pytest skip outside the frozen baseline -------------------------
"${PYTHON_BIN}" -I - "${TMP}/skip.xml" <<'PY'
import sys
import xml.etree.ElementTree as ET
suite = ET.Element("testsuite", name="pytest")
case = ET.SubElement(
    suite,
    "testcase",
    classname="tests.common.utils.test_config_watcher",
    name="test_unknown_skip",
)
ET.SubElement(case, "skipped", message="new skip")
ET.ElementTree(suite).write(sys.argv[1], encoding="utf-8", xml_declaration=True)
PY
expect_fail "pytest skip outside the frozen baseline" \
    "${PYTHON_BIN}" -I tools/parity/check_skips.py --junit "${TMP}/skip.xml"

# --- 9. not-proven contract (A34) -------------------------------------------
printf '%s\n' '[{"id":"a","phase":"p7","item":"x","closeable_by":"ci","hardware_case_id":null,"status":"open","evidence":"e"}]' \
    > "${TMP}/np-array.json"
expect_fail "not-proven bare array in --check" \
    bash scripts/write_not_proven.sh --phase p7 --check --out "${TMP}/np-array.json"

printf '%s\n' '{"items":[]}' > "${TMP}/np-nophase.json"
expect_fail "not-proven without top-level phase" \
    bash scripts/write_not_proven.sh --phase p7 --check --out "${TMP}/np-nophase.json"

printf '%s\n' '{"phase":"p7","items":[{"id":"a","phase":"p7","item":"x","closeable_by":"hardware","hardware_case_id":null,"status":"open","evidence":"e"}]}' \
    > "${TMP}/np-nohwcase.json"
expect_fail "not-proven hardware without case id" \
    bash scripts/write_not_proven.sh --phase p7 --check --out "${TMP}/np-nohwcase.json"

printf '%s\n' '{"phase":"p7","items":[{"id":"a","phase":"p7","item":"x","closeable_by":"never","hardware_case_id":null,"status":"open","evidence":"waived verbally"}]}' \
    > "${TMP}/np-nodecision.json"
expect_fail "not-proven never without a decision reference" \
    bash scripts/write_not_proven.sh --phase p7 --check --out "${TMP}/np-nodecision.json"

printf '%s\n' '{"phase":"p21","items":[]}' > "${TMP}/np-emptyagg.json"
expect_fail "not-proven empty aggregation without review" \
    bash scripts/write_not_proven.sh --phase p21 --aggregate --check --out "${TMP}/np-emptyagg.json"

# --- 10. gate summary (A9/A32) ----------------------------------------------
"${PYTHON_BIN}" -I - "${TMP}" <<'PY'
import hashlib
import json
import os
import sys

tmp = sys.argv[1]
artifact_dir = os.path.join(tmp, "gate-artifacts")
os.makedirs(artifact_dir, exist_ok=True)
artifacts = {}
rollbacks = {}
for index in range(22):
    phase = "p%d" % index
    path = os.path.join(artifact_dir, "%s.txt" % phase)
    with open(path, "wb") as handle:
        handle.write(("evidence %s\n" % phase).encode("utf-8"))
    artifacts[phase] = (path, hashlib.sha256(open(path, "rb").read()).hexdigest())
    log = os.path.join(artifact_dir, "%s-rollback.log" % phase)
    with open(log, "wb") as handle:
        handle.write(b"revert sha=abcdef0 revert_rc=0\n")
    rollbacks[phase] = (log, hashlib.sha256(open(log, "rb").read()).hexdigest())

variants = {
    "gates-ok": None,
    "gates-missing": "missing",
    "gates-nonbool": "nonbool",
    "gates-legacy": "legacy",
    "gates-schema2": "schema2",
    "gates-reuse": "reuse",
    "gates-hostptr": "hostptr",
    "gates-noacceptance": "noacceptance",
}
for name, mutation in variants.items():
    directory = os.path.join(tmp, name)
    os.makedirs(directory, exist_ok=True)
    for index in range(22):
        phase = "p%d" % index
        if mutation == "missing" and phase == "p12":
            continue
        pointer = "host:%s@sha256:%s" % artifacts[phase]
        document = {
            "schema": 3,
            "phase": phase,
            "gate_exit": 0,
            "rollback_verified": True,
            "rollback_reverted": ["abcdef0"],
            "rollback_verified_for": "abcdef0",
            "rollback_log": {"path": rollbacks[phase][0], "sha256": rollbacks[phase][1]},
            "env": "host",
            "evidence": [{"kind": "host"}],
            "acceptance": [{"id": "a1", "evidence": pointer}],
            "commits": ["abcdef0"],
            "junit_sha256": None,
        }
        if mutation == "nonbool" and phase == "p4":
            document["rollback_verified"] = "yes"
        if mutation == "legacy" and phase == "p3":
            document.pop("schema")
        if mutation == "schema2" and phase == "p9":
            document["schema"] = 2
        if mutation == "reuse" and phase == "p12":
            document["acceptance"] = [{"id": "a1", "evidence": "host:%s@sha256:%s" % artifacts["p0"]}]
        if mutation == "hostptr" and phase == "p11":
            document["evidence"] = [
                {
                    "kind": "linux-gate",
                    "runner": "linux-gate",
                    "host": "139.9.119.219:41842",
                    "rustc": "1.95.0",
                    "source_head": "abcdef0",
                    "snapshot_sha": "abcdef1",
                    "snapshot_tree": "abcdef2",
                    "started_at": "2026-11-16T00:00:00Z",
                    "finished_at": None,
                    "artifacts": [
                        {
                            "path": artifacts[phase][0],
                            "sha256": artifacts[phase][1],
                            "platform": "linux",
                        }
                    ],
                }
            ]
        if mutation == "noacceptance" and phase == "p13":
            document.pop("acceptance")
        with open(os.path.join(directory, "gate-%s.json" % phase), "w", encoding="utf-8") as handle:
            json.dump(document, handle)
PY
printf '%s\n' '{"phase":"p21","items":[]}' > "${TMP}/np-clean.json"
# 100th revision (A33): the PASS branch also requires the p21 result with a
# PASS|DEFERRED hardware verdict and deferred_cases[].
printf '%s\n' '{"hardware_overall":"DEFERRED","deferred_cases":[{"case_id":"standalone"}]}' \
    > "${TMP}/p21-result-ok.json"
expect_pass "gate summary with all 22 schema-3 rows" \
    bash scripts/write_gate_summary.sh --gate-dir "${TMP}/gates-ok" --out "${TMP}/summary-ok.json" \
    --not-proven "${TMP}/np-clean.json" --p21-result "${TMP}/p21-result-ok.json"
expect_fail "gate summary missing a phase row" \
    bash scripts/write_gate_summary.sh --gate-dir "${TMP}/gates-missing" --out "${TMP}/summary.json"
expect_fail "gate summary with non-boolean rollback_verified" \
    bash scripts/write_gate_summary.sh --gate-dir "${TMP}/gates-nonbool" --out "${TMP}/summary.json"
expect_fail "gate summary with legacy row (no schema)" \
    bash scripts/write_gate_summary.sh --gate-dir "${TMP}/gates-legacy" --out "${TMP}/summary.json"
expect_fail "gate summary with schema 2 row" \
    bash scripts/write_gate_summary.sh --gate-dir "${TMP}/gates-schema2" --out "${TMP}/summary.json"
expect_fail "gate summary with cross-phase content reuse" \
    bash scripts/write_gate_summary.sh --gate-dir "${TMP}/gates-reuse" --out "${TMP}/summary.json"
expect_fail "gate summary with host pointer outside a host row" \
    bash scripts/write_gate_summary.sh --gate-dir "${TMP}/gates-hostptr" --out "${TMP}/summary.json"
expect_fail "gate summary without acceptance[]" \
    bash scripts/write_gate_summary.sh --gate-dir "${TMP}/gates-noacceptance" --out "${TMP}/summary.json"

# --- 10b. record_phase_gate A9 counterexamples ------------------------------
HEAD_SHA="$(git rev-parse HEAD)"
PREV_SHA="$(git rev-parse HEAD~1)"
TREE_SHA="$(git rev-parse 'HEAD^{tree}')"
PROBE_DIR="out/.accept-probe"
rm -rf "${PROBE_DIR}"
mkdir -p "${PROBE_DIR}"
printf 'linux-gate: source_head=%s\nlinux-gate: snapshot_tree=%s snapshot_sha=%s\n' \
    "${HEAD_SHA}" "${TREE_SHA}" "${HEAD_SHA}" > "${PROBE_DIR}/lg-good.log"
printf 'plain host output without a gate identity line\n' > "${PROBE_DIR}/lg-no-identity.log"
printf 'linux-gate: source_head=%s\nlinux-gate: snapshot_tree=%s snapshot_sha=%s\n' \
    "${HEAD_SHA}" "${TREE_SHA}" "${HEAD_SHA}" > "${PROBE_DIR}/lg-unversioned.log"
printf 'revert sha=%s revert_rc=0\nrevert sha=%s revert_rc=0\n' "${PREV_SHA}" "${HEAD_SHA}" \
    > "${PROBE_DIR}/rollback-good.log"
record_gate() {
    bash scripts/record_phase_gate.sh --phase p4 --gate-rc 0 --rollback-rc 0 \
        --env linux-gate --runner linux-gate --host 139.9.119.219:41842 --rustc 1.95.0 \
        --source-head "${HEAD_SHA}" --snapshot-sha "${HEAD_SHA}" --snapshot-tree "${TREE_SHA}" \
        --started-at 2026-11-16T00:00:00Z --artifact "$1" \
        --rollback-reverted "${PREV_SHA}" --rollback-verified-for "${PREV_SHA}" \
        --commit "${PREV_SHA}" \
        --rollback-log "${PROBE_DIR}/rollback-good.log" \
        --acceptance "a1=$2" --out "${TMP}/gate-probe.json"
}
git add -f "${PROBE_DIR}/lg-good.log" "${PROBE_DIR}/rollback-good.log"
expect_pass "record_phase_gate accepts a matching identity log" \
    record_gate "${PROBE_DIR}/lg-good.log" "artifact:${PROBE_DIR}/lg-good.log"
expect_fail "record_phase_gate rejects a log without identity" \
    record_gate "${PROBE_DIR}/lg-no-identity.log" "artifact:${PROBE_DIR}/lg-no-identity.log"
expect_fail "record_phase_gate rejects an unversioned acceptance artifact" \
    bash scripts/record_phase_gate.sh --phase p4 --gate-rc 0 --rollback-rc 0 \
        --env linux-gate --runner linux-gate --host 139.9.119.219:41842 --rustc 1.95.0 \
        --source-head "${HEAD_SHA}" --snapshot-sha "${HEAD_SHA}" --snapshot-tree "${TREE_SHA}" \
        --started-at 2026-11-16T00:00:00Z --artifact "${PROBE_DIR}/lg-unversioned.log" \
        --rollback-reverted "${PREV_SHA}" --rollback-verified-for "${PREV_SHA}" \
        --commit "${PREV_SHA}" \
        --rollback-log "${PROBE_DIR}/rollback-good.log" \
        --acceptance "a1=artifact:${PROBE_DIR}/lg-unversioned.log" --out "${TMP}/gate-probe.json"
expect_fail "record_phase_gate rejects a segment base equal to the reverted sha" \
    bash scripts/record_phase_gate.sh --phase p4 --gate-rc 0 --rollback-rc 0 \
        --env host \
        --rollback-reverted "${PREV_SHA}" --rollback-verified-for "${PREV_SHA}" \
        --commit "${PREV_SHA}" \
        --rollback-segment "${PREV_SHA}@${PREV_SHA}@${PROBE_DIR}/rollback-good.log" \
        --acceptance "a1=host:${PROBE_DIR}/lg-good.log" --out "${TMP}/gate-probe.json"
# R78-7b: the short/full mixed spelling must be normalized before the equality
# check; otherwise `base` (40-hex) and `commits[]` (short) slip through.
expect_fail "record_phase_gate rejects a mixed short/full segment base" \
    bash scripts/record_phase_gate.sh --phase p4 --gate-rc 0 --rollback-rc 0 \
        --env host \
        --rollback-reverted "${PREV_SHA:0:12}" --rollback-verified-for "${PREV_SHA:0:12}" \
        --commit "${PREV_SHA:0:12}" \
        --rollback-segment "${PREV_SHA:0:12}@${PREV_SHA}@${PROBE_DIR}/rollback-good.log" \
        --acceptance "a1=host:${PROBE_DIR}/lg-good.log" --out "${TMP}/gate-probe.json"
git rm -r --cached -q "${PROBE_DIR}" >/dev/null 2>&1 || true
rm -rf "${PROBE_DIR}"

# --- 11. feature gate (A5/A39) ----------------------------------------------
mkdir -p "${TMP}/feat"
cat > "${TMP}/feat/allow.toml" <<'TOML'
schema = 1

[packages."demo"]
kind = "production"
phase = "p2"

[allowed]
"demo" = []

[[feature_gate]]
crate = "demo"
feature = "aux"
owner_phase = "p2"
default = false
TOML
"${PYTHON_BIN}" -I - "${TMP}/feat" <<'PY'
import json
import os
import sys

base = {"packages": [{"name": "demo", "features": {"default": [], "aux": []}, "dependencies": []}]}
variants = {
    "meta-ok.json": base,
    "meta-default.json": {"packages": [{"name": "demo", "features": {"default": ["aux"], "aux": []}, "dependencies": []}]},
    "meta-extra.json": {"packages": [{"name": "demo", "features": {"default": [], "aux": [], "extra": []}, "dependencies": []}]},
}
for name, document in variants.items():
    with open(os.path.join(sys.argv[1], name), "w", encoding="utf-8") as handle:
        json.dump(document, handle)
PY
expect_pass "registered feature that is default-off" \
    bash scripts/check_deps_dag.sh --stage features --allowlist "${TMP}/feat/allow.toml" \
    --metadata "${TMP}/feat/meta-ok.json"
expect_fail "feature enabled by default" \
    bash scripts/check_deps_dag.sh --stage features --allowlist "${TMP}/feat/allow.toml" \
    --metadata "${TMP}/feat/meta-default.json"
expect_fail "unregistered crate feature" \
    bash scripts/check_deps_dag.sh --stage features --allowlist "${TMP}/feat/allow.toml" \
    --metadata "${TMP}/feat/meta-extra.json"

# --- 12. undeclared cross-crate re-export (A2) ------------------------------
mkdir -p "${TMP}/reexp/crates/demo/src"
printf '%s\n' 'pub use other::Thing;' > "${TMP}/reexp/crates/demo/src/lib.rs"
cat > "${TMP}/reexp/allow-undeclared.toml" <<'TOML'
schema = 1

[packages."demo"]
kind = "production"
phase = "p2"

[packages."other"]
kind = "production"
phase = "p2"

[allowed]
"demo" = []
"other" = []
TOML
cat > "${TMP}/reexp/allow-registered.toml" <<'TOML'
schema = 1

[packages."demo"]
kind = "production"
phase = "p2"

[packages."other"]
kind = "production"
phase = "p2"

[allowed]
"demo" = []
"other" = []

[[reexport]]
from = "demo"
to = "other"
symbol = "Thing"
reason = "selftest"
owner = "demo"
review_by_phase = "p2"
TOML
expect_fail "undeclared re-export" \
    bash scripts/check_deps_dag.sh --stage reexports --allowlist "${TMP}/reexp/allow-undeclared.toml" \
    --rs-root "${TMP}/reexp"
expect_pass "registered re-export" \
    bash scripts/check_deps_dag.sh --stage reexports --allowlist "${TMP}/reexp/allow-registered.toml" \
    --rs-root "${TMP}/reexp"

# --- 11. wheel gate: G8 bin member + p22 forbidden_suffixes reader -----------
mkdir -p "${TMP}/wheels"
"${PYTHON_BIN}" -I - "${TMP}/wheels" <<'PY'
import json
import sys
import zipfile

out = sys.argv[1]
shm = "motor/coordinator/workload_shm_rs/lib/libmindie_workload_shm.so"
kv = "motor/kv_conductor/bin/motor-kv-conductor"
nm = "motor/node_manager/bin/motor-node-manager"
shim = "motor/node_manager/bin/motor-kv-shim"
ctrl = "motor/controller/bin/motor-controller"
coord = "motor/coordinator/bin/motor-coordinator"
register = "motor/coordinator/bin/motor-register"
dep = "motor/deployer/bin/motor-deploy"
probe = "motor/deployer/bin/motor-probe"
prestop = "motor/deployer/bin/motor-prestop"
tools = "motor/deployer/bin/motor-tools"

with zipfile.ZipFile(out + "/complete.whl", "w") as archive:
    archive.writestr(shm, b"\x7fELF")
    archive.writestr(kv, b"\x7fELF")
    archive.writestr(nm, b"\x7fELF")
    archive.writestr(shim, b"\x7fELF")
    archive.writestr(ctrl, b"\x7fELF")
    archive.writestr(coord, b"\x7fELF")
    archive.writestr(register, b"\x7fELF")
    archive.writestr(dep, b"\x7fELF")
    for _name in (probe, prestop, tools):
        archive.writestr(_name, b"\x7fELF")
with zipfile.ZipFile(out + "/no-kv.whl", "w") as archive:
    archive.writestr(shm, b"\x7fELF")
    archive.writestr(nm, b"\x7fELF")
    archive.writestr(ctrl, b"\x7fELF")
with zipfile.ZipFile(out + "/no-register.whl", "w") as archive:
    archive.writestr(shm, b"\x7fELF")
    archive.writestr(kv, b"\x7fELF")
    archive.writestr(nm, b"\x7fELF")
    archive.writestr(shim, b"\x7fELF")
    archive.writestr(ctrl, b"\x7fELF")
    archive.writestr(coord, b"\x7fELF")
    archive.writestr(dep, b"\x7fELF")
    archive.writestr(prestop, b"\x7fELF")
    archive.writestr(tools, b"\x7fELF")
with zipfile.ZipFile(out + "/no-tools.whl", "w") as archive:
    archive.writestr(shm, b"\x7fELF")
    archive.writestr(kv, b"\x7fELF")
    archive.writestr(nm, b"\x7fELF")
    archive.writestr(shim, b"\x7fELF")
    archive.writestr(ctrl, b"\x7fELF")
    archive.writestr(coord, b"\x7fELF")
    archive.writestr(register, b"\x7fELF")
    archive.writestr(dep, b"\x7fELF")
    archive.writestr(prestop, b"\x7fELF")
    archive.writestr(tools, b"\x7fELF")
with zipfile.ZipFile(out + "/with-py.whl", "w") as archive:
    archive.writestr(kv, b"\x7fELF")
    archive.writestr("motor/legacy.py", b"x = 1\n")

json.dump(
    {"required_members": [kv], "forbidden_suffixes": [".py"]},
    open(out + "/expect-p22.json", "w", encoding="utf-8"),
)
json.dump(
    {"required_members": []},
    open(out + "/expect-empty.json", "w", encoding="utf-8"),
)
PY
expect_pass "wheel with every required member" \
    bash scripts/wheel_gate.sh --wheel "${TMP}/wheels/complete.whl" --expect capabilities/wheel-expect.json
# A1 exception / p0 G8: the renamed bin target is a required wheel member.
expect_fail "wheel missing bin/motor-kv-conductor" \
    bash scripts/wheel_gate.sh --wheel "${TMP}/wheels/no-kv.whl" --expect capabilities/wheel-expect.json
# 81st revision (R81-7): the p17 wheel must carry BOTH role binaries; a wheel
# with motor-coordinator but no motor-register is rejected.
expect_fail "wheel missing bin/motor-register" \
    bash scripts/wheel_gate.sh --wheel "${TMP}/wheels/no-register.whl" --expect capabilities/wheel-expect.json
# 98th revision (PLAN §p20 细节 p20-wheel): the p20 tools members are required.
expect_fail "wheel missing p20 tools member" \
    bash scripts/wheel_gate.sh --wheel "${TMP}/wheels/no-tools.whl" --expect capabilities/wheel-expect.json
# A11: required_members is an exact wheel member path (no '/' suffix fallback).
"${PYTHON_BIN}" -I - "${TMP}/wheels/suffix-only.whl" <<'PY'
import sys
import zipfile
with zipfile.ZipFile(sys.argv[1], "w") as archive:
    archive.writestr("motor/coordinator/workload_shm_rs/lib/libmindie_workload_shm.so", b"\x7fELF")
    archive.writestr("bin/motor-kv-conductor", b"\x7fELF")
PY
expect_fail "wheel with only the bare bin/ suffix" \
    bash scripts/wheel_gate.sh --wheel "${TMP}/wheels/suffix-only.whl" --expect capabilities/wheel-expect.json
# A11: --expect with empty required_members must not silently fall back.
expect_fail "wheel expect with empty required_members" \
    bash scripts/wheel_gate.sh --wheel "${TMP}/wheels/complete.whl" --expect "${TMP}/wheels/expect-empty.json"
# A11: p0 delivers the forbidden_suffixes reader that p22 uses for "zero .py".
expect_fail "wheel containing a forbidden .py member" \
    bash scripts/wheel_gate.sh --wheel "${TMP}/wheels/with-py.whl" --expect "${TMP}/wheels/expect-p22.json"

# --- 12. A26: Cargo.lock tampering must trip the HEAD-relative check --------
mkdir -p "${TMP}/lockrepo"
printf '%s\n' '[[package]]' 'name = "demo"' 'version = "1.0.0"' > "${TMP}/lockrepo/Cargo.lock"
(
    cd "${TMP}/lockrepo"
    git init -q .
    git add Cargo.lock
    git -c user.email=selftest@example.invalid -c user.name=selftest commit -qm "baseline lock"
    # Positive control first: an untouched lock must satisfy the exact gate command.
    git diff --exit-code HEAD -- Cargo.lock
    sed -i 's/1\.0\.0/9.9.9/' Cargo.lock
) >"${TMP}/last.log" 2>&1 || {
    echo "[FAIL] selftest 'Cargo.lock baseline': clean lock did not satisfy git diff --exit-code HEAD" >&2
    sed -n '1,5p' "${TMP}/last.log" >&2
    fail=$((fail + 1))
}
# The tampered lock must fail the A26 command; the non-HEAD form is not evidence.
expect_fail "Cargo.lock tampered against HEAD" \
    bash -c "cd '${TMP}/lockrepo' && git diff --exit-code HEAD -- Cargo.lock"

# --- 13. per-gate harness selftests (A12/G9 categories) ----------------------
# Each harness owns its counterexamples; this script asserts they run and return 0
# (i.e. every counterexample inside the harness was rejected). Categories covered
# here: pytest platform baseline (new failure / subset junit / collection error),
# skip baseline platform shard, not-proven closeable_by=phase, gate schema,
# run-terminal, resolution expiry / empty tree / plan-edges, sync typo paths and
# assertion sets, progress single spelling / removed / Next<->not-proven.
expect_pass "not-proven contract counterexamples" \
    bash scripts/write_not_proven.sh --selftest
expect_pass "gate-summary contract counterexamples" \
    bash scripts/write_gate_summary.sh --selftest
expect_pass "pytest platform baseline counterexamples" \
    "${PYTHON_BIN}" -I scripts/check_pytest_baseline.py --selftest
expect_pass "skip platform baseline counterexamples" \
    "${PYTHON_BIN}" -I tools/parity/check_skips.py --selftest
expect_pass "record_phase_gate structured-evidence counterexamples" \
    bash scripts/record_phase_gate.sh --selftest
# 70th revision: the BASE key guard accepts the historical six + extras only.
# 76th revision: p15 is a required extra from its first record onward.
P15IDS='["p15-crate-tests","p15-router-selection","p15-coordination-mode","p15-metaserver-callbacks","p15-rescheduler-plans","p15-dispatch-replay","p15-target-lists","p15-contract-python","p15-features","p15-rust-ci","p15-gate-selftest","p15-not-proven-check","p15-resolution-audit","p15-rollback"]'
# 78th revision (§p17 细节): the 23 fixed ids.
P17IDS='["p17-crate-tests","p17-role-bin","p17-api-surface","p17-readiness","p17-middleware","p17-precision-sampling","p17-register-cli","p17-target-lists","p17-fixtures-manifest","p17-contract-obs","p17-contract-mgmt","p17-contract-python","p17-provenance-batch-a","p17-provenance-batch-b","p17-role-supervision-drill","p17-wheel","p17-wheel-member","p17-features","p17-rust-ci","p17-gate-selftest","p17-not-proven-check","p17-resolution-audit","p17-rollback"]'
P17IDS_SHORT='["p17-crate-tests","p17-role-bin","p17-api-surface","p17-readiness","p17-middleware","p17-precision-sampling","p17-register-cli","p17-target-lists","p17-fixtures-manifest","p17-contract-obs","p17-contract-mgmt","p17-contract-python","p17-provenance-batch-a","p17-provenance-batch-b","p17-role-supervision-drill","p17-wheel","p17-wheel-member","p17-features","p17-rust-ci","p17-gate-selftest","p17-not-proven-check","p17-resolution-audit"]'
# 90th revision (§p18 细节): the 16 fixed ids.
P18IDS='["p18-crate-tests","p18-process-topology","p18-reuseport","p18-role-shm","p18-shutdown-order","p18-restart-rate-limit","p18-orphan-ppid","p18-standalone-smoke","p18-provenance-batch-a","p18-provenance","p18-fixtures-manifest","p18-not-proven-check","p18-resolution-audit","p18-rust-ci","p18-gate-selftest","p18-rollback"]'
P18IDS_SHORT='["p18-crate-tests","p18-process-topology","p18-reuseport","p18-role-shm","p18-shutdown-order","p18-restart-rate-limit","p18-orphan-ppid","p18-standalone-smoke","p18-provenance-batch-a","p18-provenance","p18-fixtures-manifest","p18-not-proven-check","p18-resolution-audit","p18-rust-ci","p18-gate-selftest"]'
P20IDS='["p20-crate-tools","p20-probe-matrix","p20-prestop-matrix","p20-pod-hooks","p20-startup-assets","p20-configmap-set","p20-role-scripts","p20-provenance","p20-wheel","p20-features","p20-rust-ci","p20-not-proven-check","p20-resolution-audit","p20-gate-selftest","p20-rollback"]'
# 100th revision (§p21 细节): the 16 fixed ids.
P21IDS='["p21-provenance","p21-conformance","p21-pytest-diff","p21-no-python-process","p21-perf","p21-hardware","p21-startup-assets","p21-route-commitments","p21-aggregate","p21-gate-summary","p21-gate-selftest","p21-not-proven-check","p21-resolution-audit","p21-rollback","p21-rust-ci","p21-venv-bins"]'
P21IDS_SHORT='["p21-provenance","p21-conformance","p21-pytest-diff","p21-no-python-process","p21-perf","p21-hardware","p21-startup-assets","p21-route-commitments","p21-aggregate","p21-gate-summary","p21-gate-selftest","p21-not-proven-check","p21-resolution-audit","p21-rollback","p21-rust-ci"]'
expect_pass "BASE historical six + p15/p17/p18/p19 (real guard)" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p15\":${P15IDS},\"p17\":${P17IDS},\"p18\":${P18IDS},\"p19\":[],\"p20\":${P20IDS},\"p21\":${P21IDS}}" \
    bash scripts/acceptance_selftest.sh --dump-base
expect_fail "BASE missing p15" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p17\":${P17IDS},\"p19\":[],\"p20\":${P20IDS},\"p21\":${P21IDS}}" \
    bash scripts/acceptance_selftest.sh --dump-base
expect_fail "BASE missing p19" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p15\":${P15IDS},\"p17\":${P17IDS},\"p20\":${P20IDS},\"p21\":${P21IDS}}" \
    bash scripts/acceptance_selftest.sh --dump-base
# 78th revision: p17 is a required extra from its first record onward; missing
# BASE[p17], a missing PHASE_BASE[p17], a deleted id and an empty id array are
# all invalid.
expect_fail "BASE missing p17" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p15\":${P15IDS},\"p19\":[],\"p20\":${P20IDS},\"p21\":${P21IDS}}" \
    bash scripts/acceptance_selftest.sh --dump-base
expect_fail "BASE p17 without PHASE_BASE[p17]" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p15\":${P15IDS},\"p17\":${P17IDS},\"p19\":[],\"p20\":${P20IDS},\"p21\":${P21IDS}}" \
    ACCEPTANCE_PHASE_BASE_OVERRIDE='{"p9":"4771faed","p10":"d6ff859d","p11":"49d197af","p12":"d32f2583","p13":"da202f74","p14":"f9d0e68a^","p15":"7bc30132994f1ed2d91338a8a22fb99ee0c6290d","p19":"057450008784a31c5eade505fb201d75f5f07d41","p21":"9dede38b1dea7ce0d89512a3004e75e9a3e3c821"}' \
    bash scripts/acceptance_selftest.sh --dump-base
expect_fail "BASE p17 missing an id" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p15\":${P15IDS},\"p17\":${P17IDS_SHORT},\"p19\":[],\"p20\":${P20IDS},\"p21\":${P21IDS}}" \
    bash scripts/acceptance_selftest.sh --dump-base
expect_fail "BASE p17 empty id array" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p15\":${P15IDS},\"p17\":[],\"p19\":[],\"p20\":${P20IDS},\"p21\":${P21IDS}}" \
    bash scripts/acceptance_selftest.sh --dump-base
# 90th revision (§p18 细节): p18 is a required extra from its first record
# onward; missing BASE[p18], a missing PHASE_BASE[p18] and a deleted id are
# invalid.
expect_fail "BASE missing p18" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p15\":${P15IDS},\"p17\":${P17IDS},\"p19\":[],\"p20\":${P20IDS},\"p21\":${P21IDS}}" \
    bash scripts/acceptance_selftest.sh --dump-base
expect_fail "BASE p18 without PHASE_BASE[p18]" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p15\":${P15IDS},\"p17\":${P17IDS},\"p18\":${P18IDS},\"p19\":[],\"p20\":${P20IDS},\"p21\":${P21IDS}}" \
    ACCEPTANCE_PHASE_BASE_OVERRIDE='{"p9":"4771faed","p10":"d6ff859d","p11":"49d197af","p12":"d32f2583","p13":"da202f74","p14":"f9d0e68a^","p15":"7bc30132994f1ed2d91338a8a22fb99ee0c6290d","p17":"18180b7859497b62ca330b519c918b158d53b8d7","p19":"057450008784a31c5eade505fb201d75f5f07d41"}' \
    bash scripts/acceptance_selftest.sh --dump-base
expect_fail "BASE p18 missing an id" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p15\":${P15IDS},\"p17\":${P17IDS},\"p18\":${P18IDS_SHORT},\"p19\":[],\"p20\":${P20IDS},\"p21\":${P21IDS}}" \
    bash scripts/acceptance_selftest.sh --dump-base
expect_fail "BASE p18 empty id array" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p15\":${P15IDS},\"p17\":${P17IDS},\"p18\":[],\"p19\":[],\"p20\":${P20IDS},\"p21\":${P21IDS}}" \
    bash scripts/acceptance_selftest.sh --dump-base
# 100th revision (§p21 细节): p21 is a required extra from its first record
# onward; a missing BASE[p21] or a deleted id is invalid.
expect_fail "BASE missing p21" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p15\":${P15IDS},\"p17\":${P17IDS},\"p18\":${P18IDS},\"p19\":[],\"p20\":${P20IDS}}" \
    bash scripts/acceptance_selftest.sh --dump-base
expect_fail "BASE p21 missing an id" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p15\":${P15IDS},\"p17\":${P17IDS},\"p18\":${P18IDS},\"p19\":[],\"p20\":${P20IDS},\"p21\":${P21IDS_SHORT}}" \
    bash scripts/acceptance_selftest.sh --dump-base
# 76th revision (§p15 细节): PHASE_BASE[p15] and every BASE[p15] id must be
# present; a BASE entry without its phase base or with a deleted id is invalid.
expect_fail "BASE p15 without PHASE_BASE[p15]" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p15\":${P15IDS},\"p17\":${P17IDS},\"p19\":[],\"p20\":${P20IDS},\"p21\":${P21IDS}}" \
    ACCEPTANCE_PHASE_BASE_OVERRIDE='{"p9":"4771faed","p10":"d6ff859d","p11":"49d197af","p12":"d32f2583","p13":"da202f74","p14":"f9d0e68a^","p17":"18180b7859497b62ca330b519c918b158d53b8d7","p19":"057450008784a31c5eade505fb201d75f5f07d41"}' \
    bash scripts/acceptance_selftest.sh --dump-base
expect_fail "BASE p15 missing an id" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p15\":[\"p15-crate-tests\",\"p15-router-selection\",\"p15-coordination-mode\",\"p15-metaserver-callbacks\",\"p15-rescheduler-plans\",\"p15-dispatch-replay\",\"p15-target-lists\",\"p15-contract-python\",\"p15-features\",\"p15-rust-ci\",\"p15-gate-selftest\",\"p15-not-proven-check\",\"p15-resolution-audit\"],\"p17\":${P17IDS},\"p19\":[],\"p20\":${P20IDS},\"p21\":${P21IDS}}" \
    bash scripts/acceptance_selftest.sh --dump-base
expect_fail "BASE with grandfathered p16" \
    env ACCEPTANCE_BASE_OVERRIDE="{\"p9\":[],\"p10\":[],\"p11\":[],\"p12\":[],\"p13\":[],\"p14\":[],\"p16\":[],\"p15\":${P15IDS},\"p17\":${P17IDS},\"p19\":[],\"p20\":${P20IDS},\"p21\":${P21IDS}}" \
    bash scripts/acceptance_selftest.sh --dump-base
expect_pass "TOKEN_PHASES in sync with PLAN/schema" \
    bash scripts/rust_ci.sh --selfcheck-token-phases "p12 p13 p14 p15 p17 p18 p19 p20"
expect_fail "TOKEN_PHASES missing p15" \
    bash scripts/rust_ci.sh --selfcheck-token-phases "p12 p13 p14 p17 p18 p19 p20"
expect_fail "TOKEN_PHASES missing p17" \
    bash scripts/rust_ci.sh --selfcheck-token-phases "p12 p13 p14 p15 p18 p19 p20"
expect_fail "TOKEN_PHASES missing p18" \
    bash scripts/rust_ci.sh --selfcheck-token-phases "p12 p13 p14 p15 p17 p19 p20"
expect_fail "TOKEN_PHASES missing p19" \
    bash scripts/rust_ci.sh --selfcheck-token-phases "p12 p13 p14 p15 p17 p18 p20"
expect_fail "TOKEN_PHASES missing p20" \
    bash scripts/rust_ci.sh --selfcheck-token-phases "p12 p13 p14 p15 p17 p18 p19"
expect_pass "run-terminal counterexamples" \
    bash scripts/record_run_terminal.sh --selftest
expect_pass "deps DAG counterexamples (resolution expiry / empty tree / plan edges)" \
    bash scripts/check_deps_dag.sh --selftest
expect_pass "plan/roadmap sync counterexamples (typo path / assertions / banned tokens)" \
    bash scripts/check_plan_roadmap_sync.sh --selftest
# 35th revision (AM-20(vi)): the new blind spots are exercised end to end.
expect_pass "synced-roadmap counterexamples (Phase 8 tokens / missing decision / batch drift / grep -q bin/)" \
    bash scripts/check_plan_roadmap_sync.sh --selftest
expect_pass "feature-gating counterexamples (no cfg / --no-default-features fails)" \
    bash scripts/check_feature_gating.sh --selftest
expect_pass "p6 gate dispatcher classifier counterexamples" \
    bash scripts/p6_gate.sh --selftest
expect_pass "p7 gate missing-capability probe counterexamples" \
    bash scripts/p7_gate.sh --selftest
expect_pass "p8 gate explicit theme set / etcd version / append parser counterexamples" \
    bash scripts/p8_gate.sh --selftest
expect_pass "p9 gate fault-evidence theme counterexamples" \
    bash scripts/p9_gate.sh --selftest
expect_pass "p10 gate strategy-matrix counterexamples" \
    bash scripts/p10_gate.sh --selftest
expect_pass "p11 gate closing-artifact / rc propagation counterexamples" \
    bash scripts/p11_gate.sh --selftest
expect_pass "p12 gate interop-json / frozen-refs counterexamples" \
    bash scripts/p12_gate.sh --selftest
expect_pass "progress schema counterexamples (in_progress spelling / removed / Next)" \
    bash scripts/check_progress_schema.sh --selftest
expect_pass "pytest differential counterexamples (nodeid / fingerprint / skip stability)" \
    "${PYTHON_BIN}" -I scripts/check_pytest_diff.py --selftest
expect_pass "manifest append-only counterexamples (rewrite / order / min_corpus / allowlist / cross-shard)" \
    "${PYTHON_BIN}" -I scripts/check_manifest_append_only.py --selftest
# 21st revision (R21-11): empty `--test` targets, library `anyhow`, and the A33
# rc mapping each own their counterexamples in the helper that implements them.
expect_pass "test-target counterexamples (0-test target / no targets / listing parser)" \
    "${PYTHON_BIN}" -I scripts/check_test_targets.py --selftest
expect_pass "library anyhow counterexamples (lib use / bin main / named allowlist)" \
    "${PYTHON_BIN}" -I scripts/check_lib_anyhow.py --selftest
expect_pass "smoke-suite counterexamples (A33 rc mapping 0/3/3/1/1)" \
    bash tools/deploy/run_smoke_suite.sh --selftest
expect_pass "p5 gate clean-build / sha match / purity counterexamples" \
    bash scripts/p5_gate.sh --selftest
# 57th revision (§p13/§p14 细节): p13/p14 gate wrappers must have their
# `--selftest` executed here too; a wrapper that exists but is never invoked is
# the extended `gate-wrapper` invalidity.
expect_pass "p13 gate fixture-refresh / marker counterexamples" \
    bash scripts/p13_gate.sh --selftest
expect_pass "p14 gate negative-control / marker counterexamples" \
    bash scripts/p14_gate.sh --selftest
expect_pass "p15 gate target-list / rollback-predicate counterexamples" \
    bash scripts/p15_gate.sh --selftest
expect_pass "p15 rollback segment / main-predicate counterexamples" \
    bash scripts/p15_rollback.sh --selftest
# 65th revision (R65-2): the rollback producer owns conflict purity and must be
# invoked here, not only by its own wrapper.
expect_pass "p14 rollback conflict purity / main predicate counterexamples" \
    bash scripts/p14_rollback.sh --selftest
# 67th revision (PLAN Q, p16 gate-invalid): the restored p16 wrapper and its
# rollback producer must execute their counterexamples here; a wrapper that is
# never invoked is the extended `gate-wrapper` invalidity.
expect_pass "p16 gate target-list / closing / pinned-revert counterexamples" \
    bash scripts/p16_gate.sh --selftest
expect_pass "p16 rollback member / upstream / synthetic-base counterexamples" \
    bash scripts/p16_rollback.sh --selftest
# 70th revision (PLAN §p19 细节): the p19 wrapper and its rollback producer own
# their counterexamples here; a wrapper that is never invoked is the extended
# `gate-wrapper` invalidity.
expect_pass "p19 gate target-list / provenance / manifest / wheel counterexamples" \
    bash scripts/p19_gate.sh --selftest
expect_pass "p19 rollback member / upstream / main-predicate counterexamples" \
    bash scripts/p19_rollback.sh --selftest
# 78th revision (PLAN §p17 细节): the p17 wrapper and its rollback producer own
# their counterexamples here; a wrapper that is never invoked is the extended
# `gate-wrapper` invalidity.
expect_pass "p17 gate target-list / provenance / drill / wheel counterexamples" \
    bash scripts/p17_gate.sh --selftest
# 90th revision (PLAN §p18 细节): the p18 wrapper's counterexamples are part of
# the gate-wrapper invalidity predicate; the two-batch shape is asserted here.
expect_pass "p18 gate target-list / provenance / smoke / s2 rollback counterexamples" \
    bash scripts/p18_gate.sh --selftest
# 98th revision (PLAN §p20 细节): the p20 wrapper owns the rows-recompute / A17 /
# segment-coverage / wheel-member / not-proven-field counterexamples.
expect_pass "p20 gate rows / A17 / segment coverage / wheel / not-proven counterexamples" \
    bash scripts/p20_gate.sh --selftest
# 100th revision (§p21 细节): the p21 gate wrapper lives on the deployer path and
# its rollback producer owns the revert / pre-p21 route counterexamples. A
# wrapper whose `--selftest` is never invoked is the extended gate-wrapper
# invalidity (check_progress_schema.sh maps p21 to tools/deploy/p21_gate.sh).
expect_pass "p21 gate marker / result-document counterexamples" \
    bash tools/deploy/p21_gate.sh --selftest
expect_pass "p21 rollback revert / route-pre21 / main-predicate counterexamples" \
    bash scripts/p21_rollback.sh --selftest
# 104th plan-audit N05 (§p22 细节): the cutover gate's predicates (sys.path
# cleanliness, libpython text, missing-tool local-open) own counterexamples.
expect_pass "p22 cutover syspath / libpython / local-open counterexamples" \
    bash tools/deploy/cutover_gate.sh --selftest
expect_pass "p22 wheel layout no-py / package-prefix / find_packages counterexamples" \
    "${PYTHON_BIN}" -I tools/deploy/check_wheel_layout_p22.py --selftest
expect_pass "p22 Dockerfile clone / COPY / wheel-only counterexamples" \
    "${PYTHON_BIN}" -I tools/deploy/check_dockerfiles.py --selftest
# R83-7: "delete the whole batch-order predicate" and "delete only the
# wall-clock comparison" both keep rc=0; only the positive marker tells them
# apart, so it must be printed by the wrapper selftest itself.
P17_SELFTEST_LOG="${TMP}/p17-gate-selftest.log"
if bash scripts/p17_gate.sh --selftest >"${P17_SELFTEST_LOG}" 2>&1; then
    if grep -qx 'P17_SELFTEST_BATCH_ORDER_LATE_START=ok' "${P17_SELFTEST_LOG}"; then
        echo "[OK] selftest 'p17 batch-order positive marker': present"
    else
        echo "[FAIL] selftest 'p17 batch-order positive marker': P17_SELFTEST_BATCH_ORDER_LATE_START=ok missing" >&2
        fail=$((fail + 1))
    fi
else
    echo "[FAIL] selftest 'p17 batch-order positive marker': p17_gate.sh --selftest failed" >&2
    fail=$((fail + 1))
fi
expect_pass "p17 rollback main-predicate counterexamples" \
    bash scripts/p17_rollback.sh --selftest
# 65th revision (R65-1): both execution faces must use the same title literal.
expect_pass "R65-1 phase fix-up regex is identical in both harness scripts" \
    bash -c 'a="$(grep -m1 "^PHASE_FIXUP_TITLE_RE = " scripts/record_phase_gate.sh)" && b="$(grep -m1 "^PHASE_FIXUP_TITLE_RE = " scripts/check_progress_schema.sh)" && [ -n "$a" ] && [ "$a" = "$b" ]'

# --- 14. A34.10: phase / run / p21-PASS predicates stay independent ---------
# A phase commitment must not block phase-level done, must not enter run `T`,
# while p21 PASS still rejects any open phase item (covered by the harness selftest).
mkdir -p "${TMP}/np-phase"
cat > "${TMP}/np-phase/not-proven-p0.json" <<'JSON'
{
  "phase": "p0",
  "items": [
    {
      "id": "p0-phase-only",
      "phase": "p0",
      "item": "decoder semantics proven by the p7 Python fixture",
      "closeable_by": "phase",
      "close_by_phase": "p7",
      "owner": "demo-owner",
      "hardware_case_id": null,
      "status": "open",
      "evidence": "gate: p7"
    }
  ]
}
JSON
expect_pass "phase-level check accepts an open phase commitment" \
    bash scripts/write_not_proven.sh --phase p0 --check --out "${TMP}/np-phase/not-proven-p0.json"
env RB_RUN_ID=selftest RB_ITERATION=1 bash scripts/record_run_terminal.sh --record-history \
    --history "${TMP}/np-phase/history.json" --not-proven-dir "${TMP}/np-phase" \
    --out "${TMP}/np-phase/run-terminal.json" >/dev/null
env RB_RUN_ID=selftest RB_ITERATION=2 bash scripts/record_run_terminal.sh --record-history \
    --history "${TMP}/np-phase/history.json" --not-proven-dir "${TMP}/np-phase" \
    --out "${TMP}/np-phase/run-terminal.json" >/dev/null
expect_fail "run termination refuses a phase-only T (A34.10)" \
    env RB_RUN_ID=selftest RB_ITERATION=2 bash scripts/record_run_terminal.sh \
    --status TERMINATED_BLOCKED --reason "phase commitment only" \
    --history "${TMP}/np-phase/history.json" --not-proven-dir "${TMP}/np-phase" \
    --out "${TMP}/np-phase/run-terminal.json" --iteration 2

# --- 15. R38-2/R38-3: deferred cross-consumer + dirty-harness counterexample --
# R42-(v): inline minimal deferred item; do not read any live out/not-proven-pN.json.
mkdir -p "${TMP}/np-deferred"
"${PYTHON_BIN}" -I - "${TMP}/np-deferred/not-proven-p0.json" "${TMP}/np-deferred/probe.log" <<'PY'
import hashlib
import json
import sys

probe = sys.argv[2]
open(probe, "w", encoding="utf-8").write("source_head: selftest\nsnapshot_sha: selftest\n")
digest = hashlib.sha256(open(probe, "rb").read()).hexdigest()
pointer = "artifact:%s@sha256:%s" % (probe, digest)
item = {
    "id": "p0-b9",
    "phase": "p0",
    "item": "selftest: minimal deferred local item (R42-(v))",
    "closeable_by": "local",
    "close_by_phase": None,
    "owner": "p0",
    "hardware_case_id": None,
    "status": "deferred",
    "evidence": pointer + "; command: bash scripts/p0_pytest_gate.sh (rc=0)",
    "missing": ["k8s-cluster"],
    "rerun_predicate": "集群可用时执行 bash workflow/linux-gate.sh --exec scripts/p0_host_checks.sh，并追加 out/p0-probe.log 证据",
    "executed_rc": 0,
    "probe_artifact": pointer,
    "deferred": {
        "decision_id": "be09b59a:decisions/2026-11-16-defer-npu-image.md",
        "decided_at": "2026-11-16T00:00:00Z",
        "probe_artifact": pointer,
        "rerun_predicate": "集群可用时执行 bash workflow/linux-gate.sh --exec scripts/p0_host_checks.sh，并追加 out/p0-probe.log 证据",
        "owner": "p0",
    },
}
json.dump({"phase": "p0", "items": [item]}, open(sys.argv[1], "w", encoding="utf-8"))
PY
expect_pass "not-proven accepts a legal deferred item (A34.3f)" \
    bash scripts/write_not_proven.sh --phase p0 --check \
    --out "${TMP}/np-deferred/not-proven-p0.json"
expect_pass "record_run_terminal accepts the deferred item write_not_proven accepted (R38-3)" \
    env RB_RUN_ID=selftest RB_ITERATION=1 bash scripts/record_run_terminal.sh --record-history \
    --history "${TMP}/np-deferred/history.json" --not-proven-dir "${TMP}/np-deferred" \
    --out "${TMP}/np-deferred/run-terminal.json"

DIRTY_PROBE="scripts/r38_dirty_probe.tmp"
: > "${DIRTY_PROBE}"
expect_fail "dirty scripts/ tree refuses --record-history (R38-2)" \
    env RB_RUN_ID=selftest RB_ITERATION=99 bash scripts/record_run_terminal.sh --record-history \
    --history "${TMP}/np-phase/dirty-history.json" --not-proven-dir "${TMP}/np-phase" \
    --out "${TMP}/np-phase/dirty-terminal.json"
rm -f "${DIRTY_PROBE}"
if [ -e "${TMP}/np-phase/dirty-history.json" ]; then
    expect_fail "dirty-tree refusal must not append a history row (R38-2)" \
        test -s "${TMP}/np-phase/dirty-history.json"
else
    echo "[OK] dirty-tree refusal wrote no history file (R38-2)"
fi

# --- R42-(x) / R45-5: base set ⊆ gate acceptance[].id -----------------------
# The self-test never reads live `out/gate-*.json` (a moved or truncated gate
# could otherwise turn the check green). Synthetic fixtures only; the live
# read-only audit is `acceptance_selftest.sh --audit`.
BASE_JSON="$(print_base_json)"
# R58 (P12(viii).1): the dumped base map has exactly one shape, so a consumer
# can never silently iterate a dict and compare phase names.
cat > "${TMP}/check_base_shape.py" <<'PY2'
import json
import sys

raw = json.loads(sys.argv[1])
errors = []
if not isinstance(raw, dict) or not raw:
    errors.append("base map is not a non-empty object")
else:
    for phase, entry in raw.items():
        if not isinstance(entry, dict) or set(entry) != {"ids", "base"}:
            errors.append(
                "%s: entry must have exactly {ids,base}, got %r"
                % (phase, sorted(entry) if isinstance(entry, dict) else entry)
            )
            continue
        ids = entry.get("ids")
        if (
            not isinstance(ids, list)
            or not ids
            or not all(isinstance(item, str) and item for item in ids)
        ):
            errors.append("%s: ids is not a non-empty string array" % phase)
for message in errors:
    print("[FAIL] %s" % message, file=sys.stderr)
sys.exit(1 if errors else 0)
PY2
expect_pass "dump-base shape {ids,base}"     "${PYTHON_BIN}" -I "${TMP}/check_base_shape.py" "${BASE_JSON}"
BAD_BASE_KEYS="$("${PYTHON_BIN}" -I -c '
import json, sys
raw = json.loads(sys.argv[1])
phase = sorted(raw)[0]
raw[phase] = {"base": raw[phase]["base"], "identifiers": raw[phase]["ids"]}
print(json.dumps(raw))
' "${BASE_JSON}")"
expect_fail "dump-base wrong key set rejected"     "${PYTHON_BIN}" -I "${TMP}/check_base_shape.py" "${BAD_BASE_KEYS}"
BAD_BASE_IDS="$("${PYTHON_BIN}" -I -c '
import json, sys
raw = json.loads(sys.argv[1])
phase = sorted(raw)[0]
raw[phase]["ids"] = "p0-rust-ci"
print(json.dumps(raw))
' "${BASE_JSON}")"
expect_fail "dump-base non-array ids rejected"     "${PYTHON_BIN}" -I "${TMP}/check_base_shape.py" "${BAD_BASE_IDS}"
mkdir -p "${TMP}/gates-synthetic"
"${PYTHON_BIN}" -I - "${TMP}/gates-synthetic" "${BASE_JSON}" <<'PY2'
import json
import os
import sys

target, base_json = sys.argv[1], sys.argv[2]
BASE = json.loads(base_json)
os.makedirs(target, exist_ok=True)
for phase, entry in BASE.items():
    ids = entry["ids"] if isinstance(entry, dict) else entry
    document = {
        "schema": 3,
        "phase": phase,
        "gate_exit": 0,
        "acceptance": [{"id": identifier, "evidence": "gate: p0"} for identifier in sorted(ids)],
    }
    with open(os.path.join(target, "gate-%s.json" % phase), "w", encoding="utf-8") as handle:
        json.dump(document, handle)
PY2
cat > "${TMP}/check_acceptance_sets.py" <<'PY2'
import json
import os
import sys

BASE = json.loads(sys.argv[2])
gate_dir = sys.argv[1]
errors = []
for phase, entry in BASE.items():
    expected = entry["ids"] if isinstance(entry, dict) else entry
    path = os.path.join(gate_dir, "gate-%s.json" % phase)
    if not os.path.isfile(path):
        continue
    try:
        doc = json.load(open(path, encoding="utf-8"))
    except (OSError, ValueError) as exc:
        errors.append("%s: cannot parse: %s" % (path, exc))
        continue
    actual = {entry.get("id") for entry in doc.get("acceptance", []) if isinstance(entry, dict)}
    # R58: `{base,ids}` as ids is the old list-vs-dict iteration bug; never let
    # it masquerade as a valid acceptance set.
    if actual & {"base", "ids"}:
        errors.append(
            "%s acceptance ids %s look like a dict-iteration bug"
            % (path, sorted(actual & {"base", "ids"}))
        )
        continue
    missing = [identifier for identifier in expected if identifier not in actual]
    if missing:
        errors.append("%s is missing base acceptance id(s): %s" % (path, ", ".join(missing)))
for message in errors:
    print("[FAIL] %s" % message, file=sys.stderr)
sys.exit(1 if errors else 0)
PY2
expect_pass "gate acceptance base set (synthetic fixture)"     "${PYTHON_BIN}" -I "${TMP}/check_acceptance_sets.py" "${TMP}/gates-synthetic" "${BASE_JSON}"
mkdir -p "${TMP}/gates-truncated"
"${PYTHON_BIN}" -I - "${TMP}/gates-synthetic/gate-p10.json" "${TMP}/gates-truncated/gate-p10.json" <<'PY2'
import json
import sys

source = json.load(open(sys.argv[1], encoding="utf-8"))
source["acceptance"] = [
    entry for entry in source.get("acceptance", []) if entry.get("id") != "p10-rollback"
]
json.dump(source, open(sys.argv[2], "w", encoding="utf-8"))
PY2
expect_fail "gate acceptance base set drops an id (R42-(x))"     "${PYTHON_BIN}" -I "${TMP}/check_acceptance_sets.py" "${TMP}/gates-truncated" "${BASE_JSON}"

# R58: a gate whose acceptance ids are the dict keys {base,ids} is the old
# list/dict iteration bug and must never satisfy the base-set check.
mkdir -p "${TMP}/gates-dict-bug"
"${PYTHON_BIN}" -I - "${TMP}/gates-dict-bug/gate-p10.json" <<'PY2'
import json
import sys

document = {
    "schema": 3,
    "phase": "p10",
    "acceptance": [
        {"id": "base", "evidence": "gate: p0"},
        {"id": "ids", "evidence": "gate: p0"},
    ],
}
json.dump(document, open(sys.argv[1], "w", encoding="utf-8"))
PY2
expect_fail "gate acceptance ids are dict keys rejected"     "${PYTHON_BIN}" -I "${TMP}/check_acceptance_sets.py" "${TMP}/gates-dict-bug" "${BASE_JSON}"

# R45-5: `--audit` reads committed objects (HEAD) and rejects missing,
# truncated, or worktree-moved tracked gates.
AUDIT_REPO="${TMP}/audit-repo"
mkdir -p "${AUDIT_REPO}/out"
printf 'P11_CLOSING=ok\n' > "${AUDIT_REPO}/out/p11-closing-a.attempt1.log"
cat > "${AUDIT_REPO}/PROGRESS.md" <<'MD'
## Phases

| Phase | 名称 | Wave | 状态 | 验证结果 | commit_sha | rollback_verified | skip_baseline | not_proven_status | Next |
|---|---|---|---|---|---|---|---|---|---|
| p11 | demo | W4 | done | ok | - | - | - | - | - |
MD
"${PYTHON_BIN}" -I - "${AUDIT_REPO}/out/gate-p11.json" "${BASE_JSON}" <<'PY2'
import json
import sys

entry = json.loads(sys.argv[2])["p11"]
base = entry["ids"] if isinstance(entry, dict) else entry
document = {
    "schema": 3,
    "phase": "p11",
    "gate_exit": 0,
    "acceptance": [
        {"id": identifier, "evidence": "artifact:out/p11-closing-a.attempt1.log@sha256:" + "0" * 64}
        for identifier in sorted(base)
    ],
}
json.dump(document, open(sys.argv[1], "w", encoding="utf-8"))
PY2
(
    cd "${AUDIT_REPO}" || exit 1
    git init -q .
    git config user.email selftest@example.com
    git config user.name selftest
    git add PROGRESS.md out/gate-p11.json out/p11-closing-a.attempt1.log
    git commit -qm "audit fixture"
) >/dev/null 2>&1
expect_pass "acceptance --audit accepts a committed compliant gate"     bash scripts/acceptance_selftest.sh --audit --root "${AUDIT_REPO}"

cp -r "${AUDIT_REPO}" "${TMP}/audit-missing"
(
    cd "${TMP}/audit-missing" || exit 1
    git rm -q out/gate-p11.json
    git -c user.email=selftest@example.com -c user.name=selftest commit -qm "drop gate"
) >/dev/null 2>&1
expect_fail "acceptance --audit rejects a done phase without a committed gate"     bash scripts/acceptance_selftest.sh --audit --root "${TMP}/audit-missing"

cp -r "${AUDIT_REPO}" "${TMP}/audit-truncated"
"${PYTHON_BIN}" -I - "${TMP}/audit-truncated/out/gate-p11.json" <<'PY2'
import json
import sys

path = sys.argv[1]
document = json.load(open(path, encoding="utf-8"))
document["acceptance"] = [
    entry for entry in document["acceptance"] if entry.get("id") != "p11-rust-ci"
]
json.dump(document, open(path, "w", encoding="utf-8"))
PY2
(
    cd "${TMP}/audit-truncated" || exit 1
    git add out/gate-p11.json
    git -c user.email=selftest@example.com -c user.name=selftest commit -qm "drop id"
) >/dev/null 2>&1
expect_fail "acceptance --audit rejects a committed gate missing a base id"     bash scripts/acceptance_selftest.sh --audit --root "${TMP}/audit-truncated"

cp -r "${AUDIT_REPO}" "${TMP}/audit-moved"
rm -f "${TMP}/audit-moved/out/gate-p11.json"
expect_fail "acceptance --audit rejects a tracked gate moved out of the worktree"     bash scripts/acceptance_selftest.sh --audit --root "${TMP}/audit-moved"

# R57-11 / R58 P24: referenced logs are part of the evidence tree.
cp -r "${AUDIT_REPO}" "${TMP}/audit-rewritten"
printf 'tampered\n' > "${TMP}/audit-rewritten/out/p11-closing-a.attempt1.log"
expect_fail "acceptance --audit rejects a rewritten referenced log"     bash scripts/acceptance_selftest.sh --audit --root "${TMP}/audit-rewritten"

cp -r "${AUDIT_REPO}" "${TMP}/audit-log-deleted"
(
    cd "${TMP}/audit-log-deleted" || exit 1
    git rm -q out/p11-closing-a.attempt1.log
    git -c user.email=selftest@example.com -c user.name=selftest commit -qm "drop log"
) >/dev/null 2>&1
expect_fail "acceptance --audit rejects a deleted referenced log"     bash scripts/acceptance_selftest.sh --audit --root "${TMP}/audit-log-deleted"

cp -r "${AUDIT_REPO}" "${TMP}/audit-log-untracked"
printf 'new\n' > "${TMP}/audit-log-untracked/out/p11-new.attempt1.log"
"${PYTHON_BIN}" -I - "${TMP}/audit-log-untracked/out/gate-p11.json" <<'PY2'
import json
import sys

path = sys.argv[1]
document = json.load(open(path, encoding="utf-8"))
for entry in document["acceptance"]:
    if entry.get("id") == "p11-rust-ci":
        entry["evidence"] = "artifact:out/p11-new.attempt1.log@sha256:" + "0" * 64
json.dump(document, open(path, "w", encoding="utf-8"))
PY2
(
    cd "${TMP}/audit-log-untracked" || exit 1
    git add out/gate-p11.json
    git -c user.email=selftest@example.com -c user.name=selftest commit -qm "point at untracked log"
) >/dev/null 2>&1
expect_fail "acceptance --audit rejects an untracked referenced log"     bash scripts/acceptance_selftest.sh --audit --root "${TMP}/audit-log-untracked"

# R48-9: `in_progress` with a never-recorded gate must be an explicit, visible
# skip — `AUDIT_SKIP` plus the mandatory `AUDIT_SUMMARY` on every run.
AUDIT_INPROGRESS="${TMP}/audit-in-progress"
mkdir -p "${AUDIT_INPROGRESS}/out"
cat > "${AUDIT_INPROGRESS}/PROGRESS.md" <<'MD'
## Phases

| Phase | 名称 | Wave | 状态 | 验证结果 | commit_sha | rollback_verified | skip_baseline | not_proven_status | Next |
|---|---|---|---|---|---|---|---|---|---|
| p11 | demo | W4 | in_progress | batch 1 only | - | - | - | - | batch 2 |
MD
(
    cd "${AUDIT_INPROGRESS}" || exit 1
    git init -q .
    git config user.email selftest@example.com
    git config user.name selftest
    git add PROGRESS.md
    git commit -qm "in-progress fixture"
) >/dev/null 2>&1
expect_pass "acceptance --audit accepts an unrecorded in_progress phase"     bash scripts/acceptance_selftest.sh --audit --root "${AUDIT_INPROGRESS}"
bash scripts/acceptance_selftest.sh --audit --root "${AUDIT_INPROGRESS}" \
    >"${TMP}/audit-in-progress.out" 2>&1 || true
cat > "${TMP}/check_audit_output.py" <<'PY2'
import sys

text = open(sys.argv[1], encoding="utf-8").read()
missing = [marker for marker in ("AUDIT_SKIP=p11 reason=never-recorded", "AUDIT_SUMMARY phases=") if marker not in text]
for marker in missing:
    print("[FAIL] audit output is missing %r (A9(c))" % marker, file=sys.stderr)
sys.exit(1 if missing else 0)
PY2
expect_pass "audit output carries AUDIT_SKIP and AUDIT_SUMMARY"     "${PYTHON_BIN}" -I "${TMP}/check_audit_output.py" "${TMP}/audit-in-progress.out"
grep -v '^AUDIT_SKIP=\|^AUDIT_SUMMARY ' "${TMP}/audit-in-progress.out" >"${TMP}/audit-silent.out" 2>/dev/null || true
expect_fail "audit output without AUDIT_SKIP/AUDIT_SUMMARY"     "${PYTHON_BIN}" -I "${TMP}/check_audit_output.py" "${TMP}/audit-silent.out"

# `in_progress` with a committed gate is validated in full: dropping a base id
# must still fail.
cp -r "${AUDIT_REPO}" "${TMP}/audit-inprogress-truncated"
"${PYTHON_BIN}" -I - "${TMP}/audit-inprogress-truncated" <<'PY2'
import json
import pathlib

root = pathlib.Path(__import__("sys").argv[1])
progress = root / "PROGRESS.md"
progress.write_text(
    progress.read_text(encoding="utf-8").replace("| done |", "| in_progress |"),
    encoding="utf-8",
)
path = root / "out/gate-p11.json"
document = json.loads(path.read_text(encoding="utf-8"))
document["acceptance"] = [
    entry for entry in document["acceptance"] if entry.get("id") != "p11-rollback"
]
path.write_text(json.dumps(document), encoding="utf-8")
PY2
(
    cd "${TMP}/audit-inprogress-truncated" || exit 1
    git add PROGRESS.md out/gate-p11.json
    git -c user.email=selftest@example.com -c user.name=selftest commit -qm "in-progress truncated gate"
) >/dev/null 2>&1
expect_fail "acceptance --audit rejects an in_progress ready gate missing a base id"     bash scripts/acceptance_selftest.sh --audit --root "${TMP}/audit-inprogress-truncated"

# 104th plan-audit N05: p22 is audit-exempt, so its three tokens come from the
# independent `_p22_exempt_errors()`. A complete gate passes; dropping
# `product_tree_equal` or emptying `rollback_reverted` must FAIL.
AUDIT_P22="${TMP}/audit-p22"
mkdir -p "${AUDIT_P22}/out"
cat > "${AUDIT_P22}/out/p22.log" <<'LOG'
P22_WHEEL_IMPORT_FAIL=ok
P22_PYTHONPATH_STAGED=ok
P22_SYSPATH_CLEAN=ok
P22_WHEEL_NO_PY=ok
P22_FIND_PACKAGES=empty
P22_BINARIES_NO_LIBPYTHON=ok
P22_BINARIES_VERSION=ok
P22_NO_PYTHON_PROCESS=ok
P22_ETCD_READBACK=ok
P22_ETCD_CASES=208
P22_ROLLBACK_MAIN=0
LOG
cat > "${AUDIT_P22}/PROGRESS.md" <<'MD'
## Phases

| Phase | 名称 | Wave | 状态 | 验证结果 | commit_sha | rollback_verified | skip_baseline | not_proven_status | Next |
|---|---|---|---|---|---|---|---|---|---|
| p22 | cutover | W11 | in_progress | local gate recorded | - | - | - | - | record |
MD
ACCEPTANCE_BASE_JSON="${BASE_JSON}" "${PYTHON_BIN}" -I - "${AUDIT_P22}" <<'PY2'
import hashlib
import json
import os
import sys

root = sys.argv[1]
base = json.loads(os.environ["ACCEPTANCE_BASE_JSON"])["p22"]["ids"]
log = os.path.join(root, "out", "p22.log")
digest = hashlib.sha256(open(log, "rb").read()).hexdigest()
document = {
    "schema": 3,
    "phase": "p22",
    "gate_exit": 0,
    "product_tree_equal": True,
    "rollback_reverted": ["7364dbc862ef2f04672e54e3f33bf7a1fa9654c3"],
    "acceptance": [
        {"id": identifier, "evidence": "artifact:out/p22.log@sha256:" + digest}
        for identifier in sorted(base)
    ] + [{"id": "p22-rollback", "evidence": "artifact:out/p22.log@sha256:" + digest}],
}
json.dump(document, open(os.path.join(root, "out", "gate-p22.json"), "w", encoding="utf-8"))
PY2
(
    cd "${AUDIT_P22}" || exit 1
    git init -q .
    git config user.email selftest@example.com
    git config user.name selftest
    git add PROGRESS.md out/gate-p22.json out/p22.log
    git commit -qm "p22 audit fixture"
) >/dev/null 2>&1
expect_pass "acceptance --audit accepts a complete p22 exempt gate"     bash scripts/acceptance_selftest.sh --audit --root "${AUDIT_P22}"

cp -r "${AUDIT_P22}" "${TMP}/audit-p22-no-product-tree"
"${PYTHON_BIN}" -I - "${TMP}/audit-p22-no-product-tree/out/gate-p22.json" <<'PY2'
import json
import sys

path = sys.argv[1]
document = json.load(open(path, encoding="utf-8"))
document.pop("product_tree_equal", None)
json.dump(document, open(path, "w", encoding="utf-8"))
PY2
(
    cd "${TMP}/audit-p22-no-product-tree" || exit 1
    git add out/gate-p22.json
    git -c user.email=selftest@example.com -c user.name=selftest commit -qm "drop product_tree_equal"
) >/dev/null 2>&1
expect_fail "acceptance --audit rejects a p22 gate lacking product_tree_equal"     bash scripts/acceptance_selftest.sh --audit --root "${TMP}/audit-p22-no-product-tree"

cp -r "${AUDIT_P22}" "${TMP}/audit-p22-no-rollback"
"${PYTHON_BIN}" -I - "${TMP}/audit-p22-no-rollback/out/gate-p22.json" <<'PY2'
import json
import sys

path = sys.argv[1]
document = json.load(open(path, encoding="utf-8"))
document["rollback_reverted"] = []
json.dump(document, open(path, "w", encoding="utf-8"))
PY2
(
    cd "${TMP}/audit-p22-no-rollback" || exit 1
    git add out/gate-p22.json
    git -c user.email=selftest@example.com -c user.name=selftest commit -qm "empty rollback"
) >/dev/null 2>&1
expect_fail "acceptance --audit rejects a p22 gate with an empty rollback_reverted"     bash scripts/acceptance_selftest.sh --audit --root "${TMP}/audit-p22-no-rollback"

# --- summary ----------------------------------------------------------------
echo
if [[ "${fail}" -ne 0 ]]; then
    echo "[FAIL] acceptance self-test: ${fail} counterexample(s) were accepted, ${pass} rejected." >&2
    exit 1
fi
if [[ "${pass}" -lt 12 ]]; then
    echo "[FAIL] acceptance self-test: only ${pass} counterexample class(es) exercised; PLAN.md requires >=12." >&2
    exit 1
fi
echo "[OK] acceptance self-test: all ${pass} counterexamples rejected."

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
# PLAN <-> roadmap sync gate (PLAN.md A40.3/A40.5/A40.6, p0 G10, T8).
#
#   bash scripts/check_plan_roadmap_sync.sh
#   bash scripts/check_plan_roadmap_sync.sh --plan PLAN.md --roadmap openspec/.../roadmap.md
#   bash scripts/check_plan_roadmap_sync.sh --check-allowlist-edges
#   bash scripts/check_plan_roadmap_sync.sh --selftest
#
# The check is a machine list, not prose review:
#   1. every `A<n>` anchor in PLAN.md exists in the roadmap and vice versa;
#   2. PLAN's required command fragments for an anchor appear in the roadmap;
#   3. roadmap commands for the changed phases carry the PLAN fragments;
#   4. old/drifted tokens that PLAN.md invalidates do not appear anywhere;
#   5. every repo path in a roadmap command block exists, or is registered as a
#      future deliverable in PLAN.md's "交付脚本与 owner" table (typo = FAIL);
#   6. p21/p22 command blocks carry the PLAN assertion tokens
#      (`fixtures_missing`, `min_corpus_ok`, `motor-kv-conductor`);
#   7. PLAN A2 edges == capabilities/deps-allowlist.toml [allowed]
#      (delegated to `check_deps_dag.sh --stage plan-edges`).
#
# Exit 0 = in sync; 1 = drift; 2 = setup/usage error.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

MODE="check"
PLAN="PLAN.md"
ROADMAP="openspec/changes/mindie-motor-master/roadmap.md"
CHECK_EDGES="0"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --plan) PLAN="${2:?--plan requires a path}"; shift 2 ;;
        --plan=*) PLAN="${1#--plan=}"; shift ;;
        --roadmap) ROADMAP="${2:?--roadmap requires a path}"; shift 2 ;;
        --roadmap=*) ROADMAP="${1#--roadmap=}"; shift ;;
        --check-allowlist-edges) CHECK_EDGES="1"; shift ;;
        --selftest) MODE="selftest"; shift ;;
        --help | -h)
            sed -n '12,32p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

if [[ "${MODE}" == "check" && "${CHECK_EDGES}" == "1" ]]; then
    bash scripts/check_deps_dag.sh --stage plan-edges || exit $?
fi

PYTHON_BIN=""
for candidate in "${PYTHON_BIN:-}" python3 python; do
    [[ -n "${candidate}" ]] || continue
    command -v "${candidate}" >/dev/null 2>&1 || continue
    if "${candidate}" -c 'import sys; raise SystemExit(0 if sys.version_info >= (3, 8) else 1)' >/dev/null 2>&1; then
        PYTHON_BIN="${candidate}"
        break
    fi
done
if [[ -z "${PYTHON_BIN}" ]]; then
    echo "[FAIL] no Python >= 3.8 found; set PYTHON_BIN" >&2
    exit 2
fi

"${PYTHON_BIN}" -I - "${MODE}" "${PLAN}" "${ROADMAP}" <<'PY'
import copy
import json
import pathlib
import re
import subprocess
import sys

for _stream in (sys.stdout, sys.stderr):
    if hasattr(_stream, "reconfigure"):
        _stream.reconfigure(encoding="utf-8", errors="replace")

ANCHOR_RE = re.compile(r"\*\*(A\d+(?:/A\d+)*)\b[^*]*\*\*")
CODE_BLOCK_RE = re.compile(r"```[a-zA-Z]*\n(.*?)```", re.DOTALL)
REPO_PATH_RE = re.compile(
    r"(?:scripts|tools|capabilities|fixtures|crates|workflow|tests)/[A-Za-z0-9_./${}<>*-]+"
)

# Command fragments PLAN.md owns and the roadmap must repeat verbatim. Only
# machine-checkable fragments are listed: A40.1 forbids restating contracts in the
# roadmap, so the tokens are commands / field names that appear in gate commands.
ANCHOR_TOKENS = {
    "A1": ["cargo metadata"],
    "A2": [
        "check_deps_dag.sh --stage cargo-exact",
        "--stage reexports",
        "--stage resolution-audit",
        "--stage plan-edges",
        "--allow-empty-python",
    ],
    "A3": ["motor-types", "motor-protocol", "dto_golden", "config_defaults"],
    "A5": ["--stage features"],
    "A8": ["MOTOR_RUNTIME_STRICT=1", "scripts/motor-run"],
    "A9": ["record_phase_gate.sh", "evidence", "junit_sha256", "run-terminal.json", "linux-gate", "source_head", "snapshot_sha", "artifact",
           "record_run_terminal.sh", "--record-history", "--clear-terminal", "not-proven-run.json",
           "acceptance", "rollback_reverted", "rollback_segments", "snapshot_tree",
           "host:", "revert_rc=0", "rollback_log"],
    "A10": ["record.py"],
    "A11": ["--expect", "wheel-expect.json", "motor/kv_conductor/bin/motor-kv-conductor"],
    "A12": [
        "check_skips.py",
        "fixtures/manifests/p0.json",
        "python-reference^{commit}",
        "check_pytest_baseline.py",
        "pytest-baseline.",
        "fixtures/manifests/pN.json",
        "check_manifest_append_only.py",
        "git_commit",
        "cmd",
        "--phase p",
    ],
    "A16": ["scripts/motor-run"],
    "A17": ["capabilities/python-exempt.txt"],
    "A18": ["--require-motor-binary"],
    "A26": ["git diff --exit-code HEAD -- Cargo.lock", "stable", "1.95.0"],
    "A33": ["DEFERRED", "deferred_probe"],
    "A34": ["write_not_proven.sh", "--from-smoke", "--aggregate", "closeable_by=phase", "closeable_by=local", "open local", "--not-proven",
            "not-proven-run.json", "deferred", "phase_commitments"],
    "A39": ["--no-default-features", "--features tools,kafka"],
    "A40": ["check_plan_roadmap_sync.sh", "--check-allowlist-edges"],
}

# Per-phase Success Criteria fragments that the audited revision changed.
PHASE_TOKENS = {
    "Phase 0:": [
        "G12",
        "fixtures/manifests/p0.json",
        "acceptance_selftest.sh",
        "resolution-audit",
        "plan-edges",
        "record_run_terminal.sh",
        "pytest-baseline.",
        "record_phase_gate.sh",
        "linux-gate",
        "snapshot_sha",
    ],
    "Phase 1:": ["dispatcher_contract", "MOTOR_RUNTIME_COORDINATOR_ROLE=bogus"],
    "Phase 2:": [
        "check_manifest_append_only.py",
        "--phase p2",
        "cargo tree -p motor-types",
        "cargo-exact",
        "resolution-audit",
        "统一回滚验证谓词",
    ],
    "Phase 3:": [
        "fixtures/manifests/p3.json",
        "check_manifest_append_only.py",
        "config_parity",
        "role_shm_constants",
        "check_skips.py",
        "contract/config",
        "统一回滚验证谓词",
    ],
    "Phase 4:": [
        "cargo-exact",
        "resolution-audit",
        "p4-crate-map",
        "fixtures/manifests/p4.json",
        "check_manifest_append_only.py",
    ],
    "Phase 14:": [
        "scripts/p14_gate.sh",
        "scripts/p14_rollback.sh",
        "fixtures/manifests/p14.json",
        "check_manifest_append_only.py",
        "render_tokenization",
        "render_client",
        "derender_stream",
        "render_normalization",
        "token_only",
        "prefill_body_golden",
        "stream_transcript",
        "error_mapping",
        "--list",
        "p14-target-lists",
        "p14-fixtures-manifest",
        "p14-obfuscation-negative",
        "p14-a3-error-body-reuse",
        "p14-rust-ci",
        "p14-gate-selftest",
        "p14-rollback",
        "P14_ROLLBACK_MAIN=0",
        "motor_protocol::http_error",
        "obfuscation-reject",
        "统一回滚验证谓词",
    ],
    # 76th revision (PLAN §p15 细节 + roadmap sync): the Phase 15 block must
    # carry the gate wrapper, the five named targets, the python contract leg
    # and the per-id gate records; the runtime-env guard is separate.
    "Phase 15:": [
        "scripts/p15_gate.sh",
        "router_selection",
        "coordination_mode",
        "metaserver_callbacks",
        "rescheduler_plans",
        "dispatch_replay",
        "tests/contract/coordinator/router/",
        "check_pytest_baseline",
        "check_skips",
        "p15-target-lists",
        "p15-rust-ci",
        "p15-gate-selftest",
        "p15-rollback",
        "P15_ROLLBACK_MAIN",
    ],
    "Phase 13:": [
        "scripts/p13_gate.sh",
        "policy_replay",
        "arbitration_replay",
        "affinity_scoring",
        "dynamic_bucket",
        "tokenizer_equivalence",
        "--list",
        "p13-target-lists",
        "p13-fixtures-manifest",
        "p13-rust-ci",
        "p13-gate-selftest",
        "p13-rollback",
        "fixtures/manifests/p13.json",
    ],
    "Phase 7:": [
        "vllm_event_map_golden",
        "wheel_gate",
        "build.sh",
        "--features aux",
        "setup.py",
        "motor/node_manager/bin/motor-kv-shim",
        "check_pytest_baseline.py",
        "scripts/p7_gate.sh",
        "motor/node_manager/bin/motor-kv-shim",
        "--env-evidence",
    ],
    "Phase 8:": [
        "wheel_gate",
        "tests/contract/controller/",
        "check_pytest_baseline",
        "fixtures/manifests/p8.json",
        "etcd_restore",
        "motor/controller/bin/motor-controller",
        "scripts/p8_gate.sh",
    ],
    "Phase 9:": [
        "--features k8s",
        "tests/contract/controller/ft/",
        "watch_transport",
        "fault_runtime_wiring",
        "scripts/p9_gate.sh",
        "--list",
        "--meta",
        "--scope",
        "check_pytest_baseline",
        "check_skips",
        "--env-evidence",
    ],
    "Phase 10:": [
        "strategy_matrix",
        "dp_scale_down_txn",
        "serving_overlay",
        "can_serve_convergence",
        "scripts/p10_gate.sh",
        "--list",
        "--meta",
        "--scope",
        "check_pytest_baseline",
        "check_skips",
        "write_not_proven",
        "--env-evidence",
    ],
    "Phase 11:": [
        "scripts/p11_gate.sh",
        "p11-purity-tree",
        "p11-purity-direct",
        "p11-purity-forbid",
        "p11-rust-ci",
        "p11-gate-selftest",
        "p11-rollback",
        "check_pytest_baseline",
    ],
    "Phase 12:": [
        "scripts/p12_gate.sh",
        "--list",
        "zmq_interop",
        "check_frozen_refs",
        "fixtures/manifests/p12.json",
        "check_deps_dag.sh --stage features --current-phase p12",
        "p12-purity-tree",
        "p12-feature-isolation",
        "p12-frozen-tracked",
        "p12-lib-default",
        "p12-domain-reuse",
        "p12-metrics-golden",
        "session_affinity",
        "agent_hint_lifecycle",
        "agent_hint_metrics",
        "dp_stats",
        "kv_usage",
        "scheduler_metrics",
        "scheduler_client",
        "scheduler_server",
        "P12_BASELINE",
        "P12_LIST",
        "p12-feature-gating",
        "closing",
    ],
    # 78th revision (R78-6): Phase 17 is "commands + rollback + reference".
    "Phase 17:": [
        "scripts/p17_gate.sh",
        "scripts/p17_rollback.sh",
        "role_supervision_drill.sh",
        "MOTOR_RUNTIME_COORDINATOR_ROLE=python",
        "§p17 细节",
        "A8.4",
    ],
    "Phase 19:": [
        "--no-default-features",
        "manifest_golden",
        "port_conflict",
        "config_tool_golden",
        "tests/contract/deployer/",
        "motor/deployer/bin/motor-deploy",
        "scripts/p19_gate.sh",
        "check_pytest_baseline",
        "check_skips",
        "--list",
    ],
    "Phase 20:": ["--features tools,kafka"],
    "Phase 21:": [
        "p21_gate.sh",
        "--require-motor-binary",
        "--from-smoke",
        "fixtures_missing",
        "min_corpus_ok",
        "motor-kv-conductor",
    ],
    "Phase 22:": [
        "cutover_gate.sh",
        "linux-gate.sh --exec",
        "--require-motor-binary",
        "wheel-expect-p22.json",
        "fixtures_missing",
        "min_corpus_ok",
        "motor-kv-conductor",
        "P22_ROLLBACK_MAIN=0",
    ],
}

# 81st revision (A40 ⑯ / R81-11): Phase 17 detail tokens live on the PLAN side.
# The roadmap keeps only the six command/rollback fragments in PHASE_TOKENS;
# the normative details are checked against `### §p17 细节` in PLAN.md.
PLAN_PHASE_TOKENS = {
    "p17": [
        "scripts/p17_gate.sh",
        "--batch a",
        "--batch b",
        "--final",
        "P17_BATCH_A_SOURCE_HEAD",
        "P17_BATCH_A_PRODUCT_TREE",
        "P17_BATCH_A_PRODUCT_TREE_CLEAN",
        "P17_BATCH_B_DELIVERY",
        "P17_BATCH_A_EVIDENCE_READY=1",
        "P17_LIST",
        "p17-target-lists",
        "p17-fixtures-manifest",
        "P17_MANIFEST_BASELINE=",
        "P17_MANIFEST_APPENDED",
        "P17_MIN_CORPUS_OK=1",
        "tests/contract/coordinator/obs/",
        "tests/contract/coordinator/mgmt/",
        "check_pytest_baseline.py",
        "check_skips.py",
        "--junitxml",
        "--meta",
        "P17_CONTRACT_PY_OBS_BASELINE=ok",
        "P17_CONTRACT_PY_MGMT_BASELINE=ok",
        "P17_CONTRACT_PY_LEGS=2",
        "wheel_gate",
        "build.sh",
        "motor/coordinator/bin/motor-coordinator",
        "motor/coordinator/bin/motor-register",
        "P17_WHEEL_MEMBER motor/",
        "P17_ROLLBACK_MAIN=0",
        "scripts/p17_rollback.sh",
        "--env-evidence",
        "P17_BASELINE=18180b7859497b62ca330b519c918b158d53b8d7",
        "p17-gate-selftest",
        "closing",
    ],
}

# Tokens the audited PLAN.md invalidates. They must not survive in the roadmap.
FORBIDDEN = [
    "--expect-entries",
    "rev-parse HEAD",
    ".git_sha",
    "7 类反例",
    "三态输出",
    "--from out/smoke.json",
    "scripts/gate_summary.sh",
    "git diff --exit-code -- fixtures/",
    "unmapped_required==0",
    "--ci-job",
    "Rust_CI",
    "UT_Job",
    "pytest-pip-freeze-ci",
    'kind":"ci"',
    "closeable_by=ci",
    "open ci",
    "CI 证据",
    "build job",
    "--profile ci",
]
FORBIDDEN_RE = [
    re.compile(r"p0[^\n]{0,10}断言[^\n]{0,10}find_packages\(\)==\[\]"),
]

# A40.13 (13th revision) forbidden tokens: job/prose remnants of the retired
# pipeline model and commands a host without `jq` cannot run.
FORBIDDEN += ["打包 job", "仅在打包 job", "parity job", "多 job", "jq -e", "质量门（CI）"]

# A40.14 (14th revision) forbidden tokens: the retired v1 termination predicate.
# The roadmap must not restate the new contract either (ANCHOR_TOKENS absent).
FORBIDDEN += ["hash 只取 open 条目", "同一 not-proven open 集合连续"]

# A40.14 (27th revision) and A40.15 (28th revision) forbidden tokens. The
# roadmap may only carry phase commands, rollback actions and `A<n>` refs; the
# retired waiver-only channel and the shell idioms that yield false greens are
# not allowed to survive.
FORBIDDEN += [
    "文件上限",
    "唯一放行通道",
    "非 PASS 分支写",
    "docker run --rm --entrypoint",
    "test $? -ne 0",
    "PYTHONPATH=/opt/motor python3 -c",
    "(?!",
    "grep -c",
]
FORBIDDEN_RE += [
    re.compile(r"grep\s+-q\s+bin/", re.IGNORECASE),
    re.compile(r"(^|[|;&(]\s*)jq(\s|$)", re.MULTILINE),
    # 81st revision (A40 ⑯ / R81-11): the roadmap must not write normative
    # Phase 17 prose back; these three phrases are PLAN-side detail only.
    re.compile(r"每开关一行"),
    re.compile(r"action=set"),
    re.compile(r"15\s*参数表"),
]

PHASE_TABLE_ROW_RE = re.compile(r"^\|\s*(p\d+)\s*\|\s*([^|]+?)\s*\|", re.MULTILINE)
PHASE_HEADING_RE = re.compile(r"^### Phase (\d+): (.+?)\s*$", re.MULTILINE)
RUST_RUNTIME_RE = re.compile(
    r"(?<![A-Z_])MOTOR_RUNTIME(?:_(?:COORDINATOR|CONTROLLER|NODEMANAGER|DEPLOYER)(?:_[A-Z]+)?)?=rust(?![A-Za-z_])"
)
BASH_BLOCK_RE = re.compile(r"```(?:bash|sh|shell)\n(.*?)```", re.DOTALL)


def normalize_name(text):
    return re.sub(r"\s+", " ", text.replace("**", "").replace("`", "")).strip()


def phase_table_names(text, start_marker, end_marker):
    start = text.find(start_marker)
    if start < 0:
        return {}
    end = text.find(end_marker, start + len(start_marker))
    block = text[start:end if end >= 0 else None]
    return {
        match.group(1): normalize_name(match.group(2))
        for match in PHASE_TABLE_ROW_RE.finditer(block)
    }


def title_errors(plan_text, roadmap_text):
    """A40.10: PLAN name column == roadmap table name == `### Phase N:` heading."""
    errors = []
    plan_names = phase_table_names(plan_text, "## Phases", "### 交付脚本与 owner")
    roadmap_names = phase_table_names(roadmap_text, "### Phase 表", "### Phase 0:")
    headings = {
        "p%s" % match.group(1): normalize_name(match.group(2))
        for match in PHASE_HEADING_RE.finditer(roadmap_text)
    }
    for phase in sorted(set(plan_names) | set(roadmap_names), key=lambda item: int(item[1:])):
        plan_name = plan_names.get(phase)
        roadmap_name = roadmap_names.get(phase)
        heading = headings.get(phase)
        if plan_name is None:
            errors.append("roadmap phase table has %s, PLAN.md does not" % phase)
            continue
        if roadmap_name is None:
            errors.append("roadmap phase table is missing %s" % phase)
        elif roadmap_name != plan_name:
            errors.append(
                "%s roadmap table name %r != PLAN name %r (A40.10 verbatim)"
                % (phase, roadmap_name, plan_name)
            )
        if heading is None:
            errors.append("roadmap is missing the '### Phase %s:' heading" % phase[1:])
        elif heading != plan_name:
            errors.append(
                "%s heading %r != PLAN name %r (A40.10 verbatim)" % (phase, heading, plan_name)
            )
    if re.search(r"^### Phase 0:[^\n]*\bCI\b", roadmap_text, re.MULTILINE):
        errors.append("Phase 0 heading still contains bare 'CI'; it must say 门禁执行面 (A40.10)")
    if re.search(r"\bCI\b", roadmap_names.get("p0", "")):
        errors.append("p0 phase-table name still contains bare 'CI'; it must say 门禁执行面 (A40.10)")
    return errors


def strict_errors(roadmap_text):
    """A40.11: a command that selects a rust runtime must pin MOTOR_RUNTIME_STRICT=1."""
    errors = []
    for block in BASH_BLOCK_RE.findall(roadmap_text):
        for line in block.splitlines():
            if "MOTOR_RUNTIME_STRICT=0" in line:
                # Deliberate WARN+fallback negative control (p1 STRICT three-state).
                continue
            if RUST_RUNTIME_RE.search(line) and "MOTOR_RUNTIME_STRICT=1" not in line:
                errors.append(
                    "roadmap bash command selects a rust runtime without MOTOR_RUNTIME_STRICT=1: %s"
                    % line.strip()
                )
    return errors


def phase_runtime_env_errors(roadmap_text):
    """R76-16: Phase 15 ships no coordinator binary, so its contract leg must be
    the python runtime. A rust-only command (or STRICT=1) in the Phase 15 block
    contradicts PLAN §p15 细节 even though the generic strict rule would accept
    the STRICT form."""
    errors = []
    block = phase_block(roadmap_text, "### Phase 15:")
    if block is None:
        return errors
    for line in block.splitlines():
        if "MOTOR_RUNTIME_COORDINATOR=rust" in line:
            errors.append(
                "roadmap Phase 15 must use MOTOR_RUNTIME_COORDINATOR=python; "
                "p15 ships no bin/motor-coordinator (PLAN §p15 细节): %s" % line.strip()
            )
        if "MOTOR_RUNTIME_STRICT=1" in line:
            errors.append(
                "roadmap Phase 15 must not run under MOTOR_RUNTIME_STRICT=1 "
                "(PLAN §p15 细节): %s" % line.strip()
            )
    return errors


def command_block_errors(roadmap_text):
    """A40.12: every bash block must parse; a literal backslash-n is rejected."""
    errors = []
    for index, block in enumerate(BASH_BLOCK_RE.findall(roadmap_text), start=1):
        if "\\n" in block:
            errors.append("roadmap bash block #%d contains a literal \\n (A40.12)" % index)
        try:
            # Bytes, not text: text mode would rewrite "\n" to "\r\n" on Windows
            # and bash would reject every block for a phantom CR.
            proc = subprocess.run(
                ["bash", "-n"],
                input=block.encode("utf-8"),
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=20,
                check=False,
            )
        except (OSError, subprocess.TimeoutExpired) as exc:
            errors.append("roadmap bash block #%d could not be parsed: %s" % (index, exc))
            continue
        if proc.returncode != 0:
            details = proc.stderr.decode("utf-8", "replace").strip().splitlines()
            errors.append(
                "roadmap bash block #%d fails `bash -n`: %s"
                % (index, details[-1] if details else "syntax error")
            )
    return errors


def p0_batch_note_errors(roadmap_text):
    """A40.14: Phase 0 must document the PLAN-revision fix-up exception."""
    block = phase_block(roadmap_text, "### Phase 0:")
    if block is None:
        return []
    errors = []
    if "fix-up" not in block:
        errors.append("Phase 0 batch note must mention the PLAN-revision fix-up exception (A40.14)")
    if "不新增批次" not in block:
        errors.append("Phase 0 batch note must state that fix-up commits do not add a batch (A40.14)")
    return errors


def decision_ref_errors(plan_text, root):
    """A40.16(iii): every `decisions/<file>.md` reference must resolve at HEAD."""
    errors = []
    referenced = set()
    for line in plan_text.splitlines():
        # `--selftest` counterexamples deliberately name a missing file.
        if "反例" in line or "--selftest" in line:
            continue
        referenced.update(re.findall(r"decisions/[A-Za-z0-9_.-]+\.md", line))
    for relpath in sorted(referenced):
        proc = subprocess.run(
            ["git", "-C", str(root), "cat-file", "-e", "HEAD:%s" % relpath],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
        )
        if proc.returncode != 0:
            errors.append(
                "PLAN.md references %s, which is not versioned at HEAD (A40.16(iii))" % relpath
            )
    return errors


def plan_batch_phases(plan_text):
    """PLAN §Phases batch convention: p0 3 batches, the listed phases have two.

    70th revision (PLAN amendment S): the second enumeration under the phase
    dependency notes is gone, so scan every `双批` line instead of parsing one
    fixed sentence; any slash-list immediately preceding `双批` contributes.
    """
    double = set()
    for line in plan_text.splitlines():
        if "双批" not in line:
            continue
        for match in re.finditer(r"((?:p\d+/)+p\d+)\s*的?双批", line):
            double.update(
                token.strip()
                for token in match.group(1).split("/")
                if re.fullmatch(r"p\d+", token.strip())
            )
    return double


def roadmap_batch_shape(block):
    if block is None:
        return set()
    # 90th revision: p0 documents three batches and may still mention "两批"
    # in its fix-up note; the three-batch shape wins.
    if "3 批" in block or "三批" in block:
        return {"triple"}
    if "两批" in block or "双批" in block:
        return {"double"}
    if "批 A" in block and "批 B" in block:
        return {"double"}
    if "批 1" in block and "批 2" in block:
        return {"double"}
    if "单批" in block:
        return {"single"}
    return set()


def roadmap_double_phases(roadmap_text):
    """Derive the double-batch phase set from roadmap `### Phase N:` blocks."""
    phases = set()
    for match in re.finditer(r"^### Phase (\d+):", roadmap_text, re.MULTILINE):
        if match.group(1) == "0":
            continue
        start = match.start()
        following = re.search(r"^### Phase \d+:", roadmap_text[start + 1 :], re.MULTILINE)
        end = start + 1 + following.start() if following else len(roadmap_text)
        if "double" in roadmap_batch_shape(roadmap_text[start:end]):
            phases.add("p" + match.group(1))
    return phases


def batch_errors(plan_text, roadmap_text):
    """A40.16(iv): PLAN batch convention vs the roadmap phase blocks (bidirectional)."""
    errors = []
    double = plan_batch_phases(plan_text)
    if not double:
        errors.append("PLAN §Phases batch convention is unparseable (A40.16(iv))")
    roadmap_double = roadmap_double_phases(roadmap_text)
    if not roadmap_double:
        errors.append("roadmap double-batch phase set is unparseable (A40.16(iv))")
    for phase in sorted(double | roadmap_double, key=lambda item: int(item[1:])):
        if phase not in double:
            errors.append(
                "roadmap declares %s as a double-batch phase but PLAN §Phases does not list it (A40.16(iv))"
                % phase
            )
        if phase not in roadmap_double:
            errors.append(
                "%s is listed as a double-batch phase in PLAN but roadmap Phase %s is not (A40.16(iv))"
                % (phase, phase[1:])
            )
    p0_block = phase_block(roadmap_text, "### Phase 0:")
    if p0_block is not None and not ("3 批" in p0_block or "三批" in p0_block):
        errors.append("roadmap Phase 0 must document the three batches (A40.16(iv))")
    # A40.16(i)/(vi) names these phases explicitly; the PLAN enumeration must
    # keep them and the roadmap must keep their double-batch shape.
    for phase in ("p6", "p7", "p8", "p10"):
        if phase not in double:
            errors.append(
                "PLAN §Phases batch convention no longer lists %s as a double-batch phase (A40.16(iv))" % phase
            )
            continue
        block = phase_block(roadmap_text, "### Phase %s:" % phase[1:])
        if block is None or "double" not in roadmap_batch_shape(block):
            errors.append(
                "%s roadmap Phase %s must declare two batches (A40.16(iv))" % (phase, phase[1:])
            )
    # 70th revision (PLAN §p19 细节 / amendment I): the wheel wiring, gate and
    # rollback scripts and the contract directory live in p19 batch 1; p15's
    # rollback uses two segments, not a single sha.
    p19_block = phase_block(roadmap_text, "### Phase 19:")
    if p19_block is None:
        errors.append("roadmap Phase 19 block is missing (A40.16(iv))")
    elif not re.search(r"批 1（[^）]*wheel 接线", p19_block):
        errors.append(
            "roadmap Phase 19 batch 1 must carry the wheel wiring and the gate/"
            "rollback/contract entries (PLAN §p19 细节)"
        )
    p15_block = phase_block(roadmap_text, "### Phase 15:")
    if p15_block is not None:
        if "out/p15-rollback-seg{1,2}" not in p15_block or "rollback_segments[]" not in p15_block:
            errors.append(
                "roadmap Phase 15 rollback must use two segments and "
                "rollback_segments[] (PLAN amendment I)"
            )
        if "git revert --no-edit <p15-sha>" in p15_block:
            errors.append(
                "roadmap Phase 15 rollback still uses the single-sha form "
                "(PLAN amendment I)"
            )
    return errors


# 90th revision (AMEND-13): the §pN detail heading is the PLAN-side batch
# declaration; it must agree with the roadmap Phase block (AC-F7 / VR-F2).
PHASE_DETAIL_HEADING_RE = re.compile(r"(?m)^### §(p\d+) 细节([^\n]*)$")
FORBIDDEN += ["<fake-model>", "<fixed-p>", "<fixed-d>", "由 p1 冻结"]


def detail_batch_shape(heading_text):
    if "三批" in heading_text or "3 批" in heading_text:
        return "triple"
    if "两批" in heading_text or "双批" in heading_text:
        return "double"
    if "单批" in heading_text:
        return "single"
    return None


def detail_batch_errors(plan_text, roadmap_text):
    """Compare every `### §pN 细节` heading shape with its roadmap block."""
    errors = []
    for match in PHASE_DETAIL_HEADING_RE.finditer(plan_text):
        phase = match.group(1)
        shape = detail_batch_shape(match.group(0))
        if shape is None:
            continue
        block = phase_block(roadmap_text, "### Phase %s:" % phase[1:])
        if block is None:
            errors.append(
                "%s §pN detail is missing its roadmap Phase %s block (AMEND-13)"
                % (phase, phase[1:])
            )
            continue
        roadmap_shape = roadmap_batch_shape(block)
        if not roadmap_shape:
            errors.append(
                "roadmap Phase %s batch shape is unparseable (AMEND-13)" % phase[1:]
            )
            continue
        if shape not in roadmap_shape:
            errors.append(
                "%s detail heading declares %r but roadmap Phase %s declares %r "
                "(AMEND-13)" % (phase, shape, phase[1:], sorted(roadmap_shape))
            )
    return errors


BASE_MARKER_RE = re.compile(
    # 100th revision (§p21 细节): PLAN writes the p21 base as `BASE[p21]`（…固定…）
    # — unquoted, unlike `BASE["p13"]`. Accept both spellings; dropping the p21
    # form would silently skip the two-way BASE comparison.
    r'基础集合（[^）]*固定|BASE\["?p\d+"?\]`?（[^）]*固定'
)
BASE_ID_RE = re.compile(r"(p\d+)-([a-z0-9]+(?:-[a-z0-9]+)*)")


def plan_base_sets(plan_text):
    """R45-16(ii): §pN base acceptance sets, keyed by phase.

    A base set is the `acceptance id 基础集合（…固定…）：` paragraph; the ids are
    the next three lines (the definition wraps at most twice).
    """
    lines = plan_text.splitlines()
    sets = {}
    for index, line in enumerate(lines):
        if not BASE_MARKER_RE.search(line):
            continue
        # 100th revision: stop at the next block marker. The p21 marker is
        # followed by a `**逐 id 行首 marker**` paragraph whose prose names
        # `out/p21-result.json`; a fixed 7-line window would parse that path as
        # an acceptance id (`p21-result`).
        chunk_lines = [line]
        for following in lines[index + 1 : index + 7]:
            stripped = following.strip()
            if not stripped or stripped.startswith(("**", "- ", "#", "|", "```")):
                break
            chunk_lines.append(following)
        chunk = "\n".join(chunk_lines)
        for match in BASE_ID_RE.finditer(chunk):
            sets.setdefault(match.group(1), set()).add(match.group(0))
    return sets


def harness_base_sets(root):
    try:
        output = subprocess.check_output(
            ["bash", "scripts/acceptance_selftest.sh", "--dump-base"],
            cwd=str(root),
            text=True,
            encoding="utf-8",
        )
    except (subprocess.CalledProcessError, OSError):
        return None
    try:
        raw = json.loads(output)
    except ValueError:
        return None
    return {
        phase: set(entry.get("ids") if isinstance(entry, dict) else entry)
        for phase, entry in raw.items()
    }


def rerun_predicate_errors(plan_text, roadmap_text, root):
    """R55-13: a `rerun_predicate` naming a scripts/ entry must be resolvable.

    Only lines that literally mention `rerun_predicate` are scanned; prose that
    merely names the field carries no entry. Missing entries are a note-level
    violation, not a new acceptance id.
    """
    errors = []
    if root is None:
        return errors
    sources = [("PLAN.md", plan_text), ("roadmap", roadmap_text)]
    progress = pathlib.Path(root) / "PROGRESS.md"
    if progress.is_file():
        sources.append(("PROGRESS.md", progress.read_text(encoding="utf-8")))
    for name, text in sources:
        for line in text.splitlines():
            if "rerun_predicate" not in line:
                continue
            for match in re.finditer(r"rerun_predicate", line):
                # Only the field value counts: stop at the first clause
                # delimiter so unrelated paths later on the same long line
                # (PROGRESS rows are one cell per line) are not attributed.
                window = re.split(r"[；;。]", line[match.end(): match.end() + 260], maxsplit=1)[0]
                for path in re.findall(r"scripts/[A-Za-z0-9_.-]+\.sh", window):
                    check = subprocess.run(
                        ["git", "-C", str(root), "cat-file", "-e", "HEAD:%s" % path],
                        capture_output=True,
                    )
                    if check.returncode != 0:
                        errors.append(
                            "%s rerun_predicate references %s, which HEAD does not contain (R55-13)"
                            % (name, path)
                        )
    return errors


def acceptance_base_errors(plan_text, root, harness=None):
    """R45-16(ii): BASE[pN] in acceptance_selftest.sh == PLAN §pN base set.

    PLAN.md is the single contract source (A40), so the harness may neither drop
    nor invent an id. The live harness is read through `--dump-base`; the
    selftest injects synthetic maps to prove both directions of the comparison.
    """
    if root is None:
        return []
    expected = plan_base_sets(plan_text)
    actual = harness if harness is not None else harness_base_sets(root)
    if actual is None:
        return ["acceptance_selftest.sh --dump-base did not produce a JSON base map (R45-16(ii))"]
    errors = []
    for phase in sorted(actual, key=lambda item: int(item[1:])):
        if phase not in expected:
            errors.append("PLAN.md has no §%s base acceptance set (R45-16(ii))" % phase)
            continue
        missing = sorted(expected[phase] - actual[phase])
        extra = sorted(actual[phase] - expected[phase])
        if missing:
            errors.append(
                "acceptance_selftest.sh BASE[%s] is missing PLAN id(s): %s (R45-16(ii))"
                % (phase, ", ".join(missing))
            )
        if extra:
            errors.append(
                "acceptance_selftest.sh BASE[%s] carries id(s) not in PLAN: %s (R45-16(ii))"
                % (phase, ", ".join(extra))
            )
    # 70th revision (PLAN amendment F/K): §p15 declares BASE[p15] but the
    # harness entry lands in the same commit as the first p15 record, which is
    # still pending; do not force the harness to invent a PHASE_BASE yet.
    pending_extra = {"p15"}
    for phase in sorted(expected, key=lambda item: int(item[1:])):
        if phase not in actual:
            if phase in pending_extra:
                continue
            errors.append("acceptance_selftest.sh BASE has no %s entry (R45-16(ii))" % phase)
    return errors


def gate_script_registration_errors(plan_text, roadmap_text, root):
    """R40-9: every tree/referenced `scripts/pN_gate.sh` is registered.

    The delivery table is the only registry; a gate wrapper that exists on disk
    or is referenced by a PLAN/roadmap gate command but has no table row with an
    owner and purpose is a violation.
    """
    errors = []
    start = plan_text.find("| 脚本 | owner phase | 用途 | 首次作为门禁 |")
    if start < 0:
        return ["PLAN delivery table is missing the gate-script header (R40-9)"]
    end = plan_text.find("\n\n", start)
    table = plan_text[start:end if end >= 0 else None]
    registered = set(re.findall(r"`(scripts/[A-Za-z0-9_.-]+\.sh)`", table))
    # `scripts/pN_gate.sh` is the generic placeholder and `p99_gate.sh` is the
    # selftest mutation example; neither denotes a deliverable.
    placeholders = {"scripts/pN_gate.sh", "scripts/p99_gate.sh"}
    referenced = {
        path
        for path in re.findall(r"scripts/[A-Za-z0-9_.-]+\.sh", plan_text + "\n" + roadmap_text)
        if path not in placeholders
    }
    tree = set()
    if root is not None:
        try:
            listing = subprocess.check_output(
                ["git", "-C", str(root), "ls-files", "scripts/"],
                text=True,
                encoding="utf-8",
            )
        except (subprocess.CalledProcessError, OSError):
            listing = ""
        tree = {
            path
            for path in listing.splitlines()
            if re.fullmatch(r"scripts/[A-Za-z0-9_.-]+\.sh", path)
        }
    gate_tree = {path for path in tree if re.fullmatch(r"scripts/p\d+_gate\.sh", path)}
    for script in sorted(referenced | gate_tree):
        if script not in registered and script not in tree:
            errors.append(
                "%s is referenced but neither registered in the delivery table nor present in the tree (R40-9/R42-xiii)"
                % script
            )
        elif re.fullmatch(r"scripts/p\d+_gate\.sh", script) and script not in registered:
            errors.append(
                "%s is not registered in the delivery table (R40-9)" % script
            )
    return errors


def key_path_errors(roadmap_text):
    """A40.16(vii) / R38-8: critical-path and batch-inventory blind spots.

    The Controller branch p4 → p8 and the p11 closure (which needs p8's
    `motor-controller`) must appear in the critical-path line, and the phase
    gap row must enumerate every double-batch phase declared by the roadmap.
    """
    errors = []
    path_lines = [line for line in roadmap_text.splitlines() if "关键路径" in line]
    if not path_lines:
        errors.append("roadmap is missing the 关键路径 line (A40.16(vii))")
    else:
        path_text = "\n".join(path_lines)
        if not re.search(r"p4\s*→\s*p8", path_text):
            errors.append("roadmap 关键路径 does not contain p4→p8 (A40.16(vii))")
        tokens = re.findall(r"p\d+", path_text)
        if "p8" not in tokens or "p11" not in tokens:
            errors.append("roadmap 关键路径 must list both p8 and p11 (A40.16(vii))")
        elif tokens.index("p11") < tokens.index("p8"):
            errors.append("roadmap 关键路径 places p11 before p8 (A40.16(vii))")
    batch_lines = [
        line
        for line in roadmap_text.splitlines()
        if "批结构" in line and re.search(r"\bC8\b", line)
    ]
    if not batch_lines:
        errors.append("roadmap is missing the C8 批结构 inventory line (A40.16(vii))")
    else:
        # The description cell is the inventory; the trailing owner column repeats
        # the phase list, so scanning the whole line would hide a removed phase.
        descriptions = []
        for line in batch_lines:
            cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
            descriptions.append(cells[1] if len(cells) > 1 else line)
        batch_text = "\n".join(descriptions)
        missing = [
            phase
            for phase in sorted(roadmap_double_phases(roadmap_text), key=lambda item: int(item[1:]))
            if not re.search(r"\b%s\b" % phase, batch_text)
        ]
        if missing:
            errors.append(
                "roadmap C8 批结构 inventory is missing %s (A40.16(vii))"
                % ", ".join(missing)
            )
    return errors


def dep_set(cell):
    return {token for token in re.findall(r"p\d+", cell)}


def depends_errors(plan_text, roadmap_text):
    """A40.14: PLAN §Phases Depends column == roadmap Phase table 依赖 column."""
    errors = []
    plan_start = plan_text.find("| Phase | Goal |")
    plan_end = plan_text.find("### 交付脚本与 owner", plan_start)
    plan_block = plan_text[plan_start:plan_end if plan_end >= 0 else None]
    road_start = roadmap_text.find("| Phase | 名称 | Wave | 依赖 |")
    road_end = roadmap_text.find("### Phase 0:", road_start)
    road_block = roadmap_text[road_start:road_end if road_end >= 0 else None]

    dep_cell_re = re.compile(r"\| ((?:p\d+)(?: p\d+)*)(?:（[^|]*）)? \|")

    def table_deps(block):
        """Extract the Depends cell as the last `| pN pN |` cell in the row.

        Markdown code spans inside Goal/Acceptance cells may contain unescaped
        pipes, so positional splitting is unreliable. The phase's own id is the
        first candidate; the dependency cell (if any) is the last one.
        """
        result = {}
        for line in block.splitlines():
            if not line.startswith("| p"):
                continue
            line = line.replace("\\|", "|")
            candidates = [match.group(1) for match in dep_cell_re.finditer(line)]
            phase = line.split("|")[1].strip()
            result[phase] = dep_set(candidates[-1]) if len(candidates) >= 2 else set()
        return result

    plan_deps = table_deps(plan_block)
    road_deps = table_deps(road_block)
    for phase in sorted(set(plan_deps) | set(road_deps), key=lambda item: int(item[1:])):
        if phase not in plan_deps:
            errors.append("roadmap phase table has %s, PLAN.md does not" % phase)
            continue
        if phase not in road_deps:
            errors.append("roadmap phase table is missing %s" % phase)
            continue
        if plan_deps[phase] != road_deps[phase]:
            errors.append(
                "%s Depends %s != PLAN %s (A40.14)"
                % (phase, sorted(road_deps[phase]), sorted(plan_deps[phase]))
            )
    return errors


def constraint_cell_errors(roadmap_text):
    """A40.14: normative constraint cells must carry an `A<n>` reference."""
    start = roadmap_text.find("## 跨 phase 架构约束")
    if start < 0:
        return []
    end = roadmap_text.find("\n## ", start + 1)
    block = roadmap_text[start:end if end >= 0 else None]
    errors = []
    normative = re.compile(r"必须|禁止|上限|默认")
    for line in block.splitlines():
        if not line.startswith("|"):
            continue
        if "---" in line:
            continue
        if normative.search(line) and not re.search(r"A\d+", line):
            errors.append(
                "constraint table row uses normative wording without an A<n> reference: %s"
                % line.strip()[:120]
            )
    return errors


def anchors(text):
    found = set()
    for match in ANCHOR_RE.finditer(text):
        for item in match.group(1).split("/"):
            found.add(item)
    return found


def phase_block(text, heading):
    index = text.find(heading)
    if index < 0:
        return None
    rest = text[index + len(heading) :]
    match = re.search(r"\n### ", rest)
    return rest[: match.start()] if match else rest


def plan_phase_tokens_errors(plan_text):
    """81st revision (A40 ⑯ / R81-11): PLAN-side phase detail token check."""
    errors = []
    headings = {"p17": "### §p17 细节"}
    for phase, tokens in sorted(PLAN_PHASE_TOKENS.items()):
        heading = headings.get(phase, "### §%s 细节" % phase)
        block = phase_block(plan_text, heading)
        if block is None:
            errors.append("PLAN.md is missing %r" % heading)
            continue
        for token in tokens:
            if token not in block:
                errors.append(
                    "%s PLAN section %r is missing required fragment %r"
                    % (phase, heading, token)
                )
        # R83-7a/R83-12: the retired wall-clock marker may not return.  Prose
        # may mention the name; only a marker-shaped line is illegal.
        if phase == "p17" and re.search(r"(?m)^P17_BATCH_A_BEFORE_B(?:=|$)", block):
            errors.append(
                "%s PLAN section %r re-introduces the retired marker "
                "P17_BATCH_A_BEFORE_B (R83-7a)" % (phase, heading)
            )
    return errors


def registered_deliverables(plan_text):
    """Paths registered in PLAN.md's '交付脚本与 owner' table (future deliverables).

    A table row may list several scripts in one cell (``a.sh`` / ``b.sh``); the
    latter are bare basenames, so a roadmap path is also accepted when its basename
    matches a registered name.
    """
    start = plan_text.find("### 交付脚本与 owner")
    if start < 0:
        return set(), set()
    end = plan_text.find("\n### ", start + 1)
    block = plan_text[start:end if end >= 0 else None]
    tokens = set(re.findall(r"`([^`]+)`", block))
    # 67th revision (A40 ④): a directory token keeps its full path; its
    # basename is empty and must never enter the basename set.
    basenames = {
        token.rsplit("/", 1)[-1]
        for token in tokens
        if token and not token.startswith("[") and token.rsplit("/", 1)[-1]
    }
    return tokens, basenames


def crate_registered(allowlist_path, name):
    try:
        import tomllib
    except ModuleNotFoundError:
        return False
    try:
        with open(allowlist_path, "rb") as handle:
            data = tomllib.load(handle)
    except (OSError, ValueError):
        return False
    return name in data.get("packages", {})


def command_paths(roadmap_text):
    paths = []
    for block in CODE_BLOCK_RE.findall(roadmap_text):
        for match in REPO_PATH_RE.finditer(block):
            raw = match.group(0).rstrip(".,;:)]}\"'")
            # Skip shell variables / globs / placeholders; they are not repo paths.
            if any(char in raw for char in "$*{}<>") or "..." in raw:
                continue
            paths.append(raw)
    return sorted(set(paths))


def path_errors(roadmap_text, root, plan_text, allowlist_path):
    errors = []
    registered, registered_basenames = registered_deliverables(plan_text)
    # 67th revision (A40 ④): directory paths match the registered token exactly
    # after dropping the trailing slash; basename matching is file-only.
    registered_dirs = {
        token.rstrip("/") for token in registered if token.endswith("/")
    }
    for path in command_paths(roadmap_text):
        if (root / path).exists():
            continue
        if path in registered:
            continue
        if path.endswith("/"):
            if path[:-1] in registered_dirs:
                continue
        elif path.rsplit("/", 1)[-1] in registered_basenames:
            continue
        if path.startswith("crates/"):
            crate = path.split("/")[1] if len(path.split("/")) > 1 else ""
            if crate and crate_registered(allowlist_path, crate):
                continue
        errors.append(
            "roadmap command references a missing path %r (typo or unregistered future deliverable)"
            % path
        )
    return errors


def validate(plan_text, roadmap_text, root=None, allowlist_path=None):
    errors = []
    plan_anchors = anchors(plan_text)
    roadmap_anchors = anchors(roadmap_text)
    if not plan_anchors:
        errors.append("PLAN.md contains no A<n> anchors")
    if not roadmap_anchors:
        errors.append("roadmap contains no A<n> anchors")
    for anchor in sorted(plan_anchors - roadmap_anchors, key=lambda item: int(item[1:])):
        errors.append("anchor %s is in PLAN.md but missing from the roadmap" % anchor)
    for anchor in sorted(roadmap_anchors - plan_anchors, key=lambda item: int(item[1:])):
        errors.append("anchor %s is in the roadmap but not in PLAN.md" % anchor)

    for anchor, tokens in sorted(ANCHOR_TOKENS.items()):
        if anchor not in plan_anchors:
            errors.append("token manifest references %s, which PLAN.md does not define" % anchor)
            continue
        for token in tokens:
            if token not in roadmap_text:
                errors.append("%s: roadmap is missing required command fragment %r" % (anchor, token))

    for heading, tokens in sorted(PHASE_TOKENS.items()):
        block = phase_block(roadmap_text, heading)
        if block is None:
            errors.append("roadmap is missing %r" % heading)
            continue
        for token in tokens:
            if token not in block:
                errors.append("%s roadmap section is missing %r" % (heading, token))

    errors.extend(plan_phase_tokens_errors(plan_text))

    for token in FORBIDDEN:
        if token in roadmap_text:
            errors.append("roadmap still carries invalidated token %r" % token)
    for pattern in FORBIDDEN_RE:
        if pattern.search(roadmap_text):
            errors.append("roadmap still carries invalidated pattern %r" % pattern.pattern)

    errors.extend(title_errors(plan_text, roadmap_text))
    errors.extend(strict_errors(roadmap_text))
    errors.extend(phase_runtime_env_errors(roadmap_text))
    errors.extend(command_block_errors(roadmap_text))
    errors.extend(p0_batch_note_errors(roadmap_text))
    errors.extend(batch_errors(plan_text, roadmap_text))
    errors.extend(detail_batch_errors(plan_text, roadmap_text))
    errors.extend(key_path_errors(roadmap_text))
    errors.extend(gate_script_registration_errors(plan_text, roadmap_text, root))
    errors.extend(acceptance_base_errors(plan_text, root))
    errors.extend(rerun_predicate_errors(plan_text, roadmap_text, root))
    errors.extend(depends_errors(plan_text, roadmap_text))
    errors.extend(constraint_cell_errors(roadmap_text))

    if root is not None:
        errors.extend(decision_ref_errors(plan_text, root))
    if root is not None and allowlist_path is not None:
        errors.extend(path_errors(roadmap_text, root, plan_text, allowlist_path))
    return errors


def run_selftest(plan_path, roadmap_path):
    plan_text = plan_path.read_text(encoding="utf-8")
    roadmap_text = roadmap_path.read_text(encoding="utf-8")
    root = plan_path.parent
    allowlist = root / "capabilities" / "deps-allowlist.toml"
    failures = 0

    if validate(plan_text, roadmap_text, root, allowlist):
        # The real pair is allowed to be red while a session is mid-sync; the
        # selftest only asserts that mutations are detected.
        print("[INFO] current PLAN/roadmap pair is not yet in sync")

    def _p18_single(text):
        start = text.index("### Phase 18:")
        end = text.index("### Phase 19:")
        block = (
            text[start:end]
            .replace("两批", "单批")
            .replace("批 A", "批次一")
            .replace("批 B", "批次二")
        )
        return text[:start] + block + text[end:]

    mutations = [
        ("missing A40 anchor", re.sub(r"\*\*A40\*\*[^\n]*", "", roadmap_text)),
        ("stale .git_sha token", roadmap_text + "\n- fixtures/MANIFEST.json.git_sha\n"),
        ("missing phase fragment", re.sub(r"p21_gate\.sh", "p21_gate", roadmap_text)),
        ("missing A34 aggregate", roadmap_text.replace("--aggregate", "")),
        ("extra anchor", roadmap_text + "\n- **A99** invented\n"),
        ("typo repo path", roadmap_text + "\n```bash\nbash scripts/definitely_missing.sh\n```\n"),
        ("unmapped_required==0", roadmap_text + "\n- `.unmapped_required==0`\n"),
        ("p0 find_packages assertion", roadmap_text + "\n- p0 断言 `find_packages()==[]`\n"),
        ("p22 missing motor-kv-conductor", roadmap_text.replace("motor-kv-conductor", "motor-kv")),
        ("p22 missing fixtures_missing", roadmap_text.replace("fixtures_missing", "fixtures")),
        ("roadmap --ci-job Rust_CI", roadmap_text + "\n- --ci-job Rust_CI\n"),
        ("roadmap open ci", roadmap_text + "\n- open ci == 0\n"),
        ("roadmap kind ci object", roadmap_text + '\n- {"kind":"ci"}\n'),
        ("roadmap closeable_by=ci", roadmap_text + "\n- closeable_by=ci\n"),
        ("roadmap pytest-pip-freeze-ci", roadmap_text + "\n- out/pytest-pip-freeze-ci.txt\n"),
        ("roadmap --profile ci", roadmap_text + "\n- --profile ci\n"),
        ("roadmap 打包 job", roadmap_text + "\n- 打包 job\n"),
        ("roadmap jq -e", roadmap_text + "\n- jq -e '.x'\n"),
        ("roadmap 质量门（CI）", roadmap_text + "\n- 质量门（CI）\n"),
        ("roadmap old v1 hash predicate", roadmap_text + "\n- hash 只取 open 条目\n"),
        ("roadmap old v1 open-set predicate", roadmap_text + "\n- 同一 not-proven open 集合连续两轮\n"),
        ("phase heading drift", re.sub(r"(### Phase 2: ).*", r"\1drifted title", roadmap_text)),
        ("phase table name drift", re.sub(r"(\| p2 \| )[^|]+(\|)", r"\1drifted name\2", roadmap_text)),
        (
            "rust command without STRICT",
            roadmap_text + "\n```bash\nMOTOR_RUNTIME_COORDINATOR=rust bash tests/run_tests.sh\n```\n",
        ),
        (
            "literal backslash-n in bash block",
            roadmap_text + "\n```bash\nbash x.sh --env linux-gate \\n --commit abc\n```\n",
        ),
        ("p0 batch note without fix-up", re.sub(r"fix-up", "fixup", roadmap_text)),
        # A40.16 (35th revision) blind-spot counterexamples.
        ("Phase 8 missing tests/contract/controller/", roadmap_text.replace("tests/contract/controller/", "tests/contract/ctr/")),
        ("Phase 8 missing wheel_gate", roadmap_text.replace("wheel_gate", "wheelgate")),
        # 108th plan-audit AM-15/G9: p22 must keep the single linux-gate entry.
        ("Phase 22 missing single linux-gate entry", roadmap_text.replace(
            "linux-gate.sh --exec", "linux-gate.sh old-exec"
        )),
        ("Phase 8 missing scripts/p8_gate.sh", roadmap_text.replace("scripts/p8_gate.sh", "scripts/gate.sh")),
        # R58 (P12(viii).5): Phase 13/14 token coverage.
        ("Phase 13 missing scripts/p13_gate.sh", roadmap_text.replace(
            "scripts/p13_gate.sh", "scripts/p13gate.sh"
        )),
        ("Phase 14 missing scripts/p14_gate.sh", roadmap_text.replace(
            "scripts/p14_gate.sh", "scripts/p14gate.sh"
        )),
        ("Phase 14 missing derender_stream token", roadmap_text.replace(
            "derender_stream", "derenderstream"
        )),
        ("roadmap grep -q bin/ substring", roadmap_text + "\n```bash\nunzip -l dist/motor-*.whl | grep -q bin/motor-controller\n```\n"),
        ("roadmap 文件上限 token", roadmap_text + "\n- 文件上限 40\n"),
        ("roadmap bash block jq -r", roadmap_text + "\n```bash\njq -r .x out/gate-p0.json\n```\n"),
        ("constraint cell without A ref", roadmap_text.replace(
            "## 跨 phase 架构约束",
            "## 跨 phase 架构约束\n\n| 项 | 说明 |\n|---|---|\n| 规则 | 必须保持 |\n",
            1,
        )),
        ("batch mismatch (Phase 8 single)", roadmap_text.replace(
            "两批——批 1（InstanceManager + Observer + EventPusher + API）、批 2（ETCD 持久化 + 主备 + observability/recovery + bin）。",
            "单批。",
        )),
        ("depends drift (p20 loses p19)", re.sub(
            r"(\| p20 \|[^|]*\|[^|]*\| )p3 p4 p19",
            r"\1p3 p4",
            roadmap_text,
            count=1,
        )),
        # A40.16(vii) / R38-8 key-path and batch-inventory counterexamples.
        ("roadmap critical path without p4→p8", roadmap_text.replace("p4→p8→", "p4→", 1)),
        ("roadmap critical path places p11 before p8", roadmap_text.replace(
            "p4→p8→p9→p10→p11", "p4→p11→p9→p10→p8", 1
        )),
        ("roadmap C8 batch inventory loses p6", roadmap_text.replace(
            "p3/p4/p6/p7/p8/p9/p10/p11/p12/p14/p15/p17/p18/p19/p20",
            "p3/p4/p7/p8/p9/p10/p11/p12/p14/p15/p17/p18/p19/p20",
            1,
        )),
        ("unregistered gate wrapper reference", roadmap_text
         + "\n```bash\nbash scripts/p98_gate.sh\n```\n"),
        # R42-(xii) bidirectional batch inventory and R42-(xiii) table-cell
        # script registration counterexamples.
        ("roadmap declares p11 double but PLAN omits it", roadmap_text.replace(
            "p3/p4/p6/p7/p8/p9/p10/p11/p12/p14/p15/p17/p18/p19/p20",
            "p3/p4/p6/p7/p8/p9/p10/p12/p14/p15/p17/p18/p19/p20",
            1,
        )),
        ("roadmap C8 inventory loses p12", roadmap_text.replace(
            "p3/p4/p6/p7/p8/p9/p10/p11/p12/p14/p15/p17/p18/p19/p20",
            "p3/p4/p6/p7/p8/p9/p10/p11/p14/p15/p17/p18/p19/p20",
            1,
        )),
        ("table cell references unregistered script", roadmap_text
         + "\n| 未登记脚本 | 说明 | `scripts/definitely_unregistered.sh` | x |\n"),
        # R55-13: a rerun_predicate naming a scripts/ entry must resolve in HEAD.
        ("rerun_predicate names a missing entry", roadmap_text
         + "\n- rerun_predicate: bash scripts/definitely_missing.sh\n"),
        # 67th revision (A40 ④): a directory path must match the registered
        # token exactly; its empty basename may not smuggle it through.
        ("unregistered contract directory path", roadmap_text
         + "\n```bash\nls tests/contract/p99/\n```\n"),
        # 73rd revision: p19 batch re-boundary and p15 two-segment rollback.
        ("Phase 19 wheel moved to batch 2", roadmap_text.replace(
            "config_tool + wheel 接线 +", "config_tool +", 1,
        ).replace(
            "批 2（docker/slurm deploy + lib 工具族；批 2 只留 docker/slurm/lib）。",
            "批 2（docker/slurm deploy + lib 工具族 + wheel 接线；批 2 只留 docker/slurm/lib）。",
            1,
        )),
        ("Phase 15 rollback still single-sha", roadmap_text.replace(
            "`bash scripts/p15_rollback.sh --segment {1,2}` 按批逆序产出",
            "`git revert --no-edit <p15-sha>`",
            1,
        )),
        # 76th revision: p15's contract leg is python-only; a rust runtime (even
        # with STRICT=1) contradicts PLAN §p15 细节 and must be rejected.
        ("Phase 15 rust-only contract command", roadmap_text.replace(
            "MOTOR_RUNTIME_COORDINATOR=python bash tests/run_tests.sh tests/config tests/common tests/contract/coordinator/router/",
            "MOTOR_RUNTIME_COORDINATOR=rust MOTOR_RUNTIME_STRICT=1 bash tests/run_tests.sh tests/config tests/common tests/contract/coordinator/router/",
            1,
        )),
        ("Phase 15 loses dispatch_replay", roadmap_text.replace(
            "dispatch_replay", "replay_removed",
        )),
        # 81st revision (A40 ⑯ / R81-11): Phase 17 roadmap keeps six tokens.
        ("Phase 17 missing scripts/p17_gate.sh", roadmap_text.replace(
            "scripts/p17_gate.sh", "scripts/p17gate.sh"
        )),
        ("Phase 17 missing §p17 细节", roadmap_text.replace(
            "§p17 细节", "§p17-details"
        )),
        ("Phase 17 writes normative prose", roadmap_text
         + "\n- 每开关一行\n"),
        # 90th revision (AMEND-13): the §pN detail heading and the roadmap
        # Phase block must declare the same batch shape, and the retired
        # placeholders must not come back.
        ("roadmap Phase 18 declares single batch", _p18_single(roadmap_text)),
        ("roadmap p18 placeholder returns", roadmap_text + "\n- `<fixed-p>`\n"),
    ]
    for name, mutated in mutations:
        if not validate(plan_text, mutated, root, allowlist):
            failures += 1
            print("[FAIL] selftest %r should be rejected" % name, file=sys.stderr)
        else:
            print("[OK] selftest %r rejected" % name)

    plan_mutations = [
        ("PLAN decision reference missing", plan_text + "\n- decisions/definitely-missing.md\n", roadmap_text),
        ("PLAN depends drift (p20 loses p19)", re.sub(
            r"\| p3 p4 p19（[^|]*） \|",
            "| p3 p4 |",
            plan_text,
            count=1,
        ), roadmap_text),
        ("PLAN batch convention loses p8", re.sub(
            r"p3/p4/p6/p7/p8/p9/p10/p11/p12/p14/p15/p17/p18/p19/p20",
            "p3/p4/p6/p7/p9/p10/p11/p12/p14/p15/p17/p18/p19/p20",
            plan_text,
            count=1,
        ), roadmap_text),
        ("PLAN batch convention omits p11 while roadmap double", re.sub(
            r"p3/p4/p6/p7/p8/p9/p10/p11/p12/p14/p15/p17/p18/p19/p20",
            "p3/p4/p6/p7/p8/p9/p10/p12/p14/p15/p17/p18/p19/p20",
            plan_text,
            count=1,
        ), roadmap_text),
        # 70th revision (amendment S): every `双批` line contributes; a stray
        # phase in any of them must break the two-way comparison.
        ("PLAN stray double-batch phase", plan_text + "\n- p5/p21 双批\n", roadmap_text),
        # 81st revision (R81-11): PLAN-side §p17 detail tokens are checked too.
        ("PLAN §p17 loses --meta", plan_text.replace("--meta", "METAFLAG"), roadmap_text),
        # 90th revision (AMEND-13): the §p18 heading is the PLAN-side batch
        # declaration; a single-batch heading against the roadmap must fail.
        ("PLAN §p18 heading single batch", plan_text.replace(
            "### §p18 细节（四角色翻转 + daemon 接管；两批；",
            "### §p18 细节（四角色翻转 + daemon 接管；单批；",
        ), roadmap_text),
        # R83-12: the old wall-clock token is gone; its replacement must be
        # present, and re-introducing the retired marker is a hard failure.
        ("PLAN §p17 loses P17_BATCH_A_PRODUCT_TREE_CLEAN", plan_text.replace(
            "P17_BATCH_A_PRODUCT_TREE_CLEAN", "P17_BATCH_A_TREE_CLEAN"
        ), roadmap_text),
        ("PLAN §p17 re-introduces P17_BATCH_A_BEFORE_B", plan_text.replace(
            "### §p17 细节（角色级翻转、两批、23 项基础集合与逐 id marker）\n",
            "### §p17 细节（角色级翻转、两批、23 项基础集合与逐 id marker）\n"
            "P17_BATCH_A_BEFORE_B=0438f5b22f767d2b18ec94bfa3a52ac1e6301ec2\n",
            1,
        ), roadmap_text),
    ]
    for name, mutated_plan, base_roadmap in plan_mutations:
        if not validate(mutated_plan, base_roadmap, root, allowlist):
            failures += 1
            print("[FAIL] selftest %r should be rejected" % name, file=sys.stderr)
        else:
            print("[OK] selftest %r rejected" % name)

    # R45-16(ii): the harness BASE map must equal PLAN §pN, both directions.
    harness = harness_base_sets(root)
    if harness is None:
        failures += 1
        print(
            "[FAIL] selftest dependency: acceptance_selftest.sh --dump-base failed",
            file=sys.stderr,
        )
    else:
        harness_mutations = [
            ("harness drops one p11 id", "p11-drop"),
            ("harness invents one p11 id", "p11-add"),
            # R57: dropping an entire phase from BASE must fail closed.
            ("harness drops the whole p14 phase", "p14-drop"),
        ]
        for name, action in harness_mutations:
            mutated = copy.deepcopy(harness)
            if action == "p11-drop":
                mutated.get("p11", set()).discard("p11-rust-ci")
            elif action == "p14-drop":
                mutated.pop("p14", None)
            else:
                mutated.setdefault("p11", set()).add("p11-invented-id")
            if not acceptance_base_errors(plan_text, root, harness=mutated):
                failures += 1
                print("[FAIL] selftest %r should be rejected" % name, file=sys.stderr)
            else:
                print("[OK] selftest %r rejected" % name)

    if failures:
        print("[FAIL] plan/roadmap sync selftest: %d case(s) wrong" % failures, file=sys.stderr)
        return 1
    print("[OK] plan/roadmap sync selftest: %d mutation(s) rejected" % len(mutations))
    return 0


def main(argv):
    mode, plan_path, roadmap_path = argv[0], pathlib.Path(argv[1]), pathlib.Path(argv[2])
    if not plan_path.is_file():
        print("[FAIL] missing %s" % plan_path, file=sys.stderr)
        return 2
    if not roadmap_path.is_file():
        print("[FAIL] missing %s" % roadmap_path, file=sys.stderr)
        return 2
    if mode == "selftest":
        return run_selftest(plan_path, roadmap_path)
    errors = validate(
        plan_path.read_text(encoding="utf-8"),
        roadmap_path.read_text(encoding="utf-8"),
        plan_path.parent,
        plan_path.parent / "capabilities" / "deps-allowlist.toml",
    )
    if errors:
        for message in errors:
            print("[FAIL] %s" % message, file=sys.stderr)
        return 1
    print("[OK] PLAN.md anchors, command fragments, paths and p21/p22 assertions are in sync with the roadmap")
    return 0


sys.exit(main(sys.argv[1:]))
PY

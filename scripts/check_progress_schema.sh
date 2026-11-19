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
# PROGRESS schema gate (PLAN.md §Acceptance "PROGRESS schema", p0 G11, 11th revision).
#
#   bash scripts/check_progress_schema.sh                 # validate PROGRESS.md
#   bash scripts/check_progress_schema.sh --file PATH     # validate another board
#   bash scripts/check_progress_schema.sh --selftest      # schema counterexamples must FAIL
#
# Assertions:
#   1. the `## Phases` table header is exactly the ten columns frozen by PLAN.md;
#   2. every status cell is one of pending|in_progress|blocked|done
#      (single spelling; `in-progress` and `removed` must FAIL);
#   3. at most one row is in progress;
#   4. the phase column covers exactly p0..p22 with no duplicates;
#   5. free text is rejected in the status column;
#   6. a `blocked` row's Next cell enumerates exactly the open ids of
#      out/not-proven-<phase>.json; a `done` row must not have open items.
#
# Exit 0 = valid; 1 = violation; 2 = setup/usage error.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

MODE="check"
FILE="PROGRESS.md"
NOT_PROVEN_DIR="out"
ROOT_OVERRIDE=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --file)
            FILE="${2:?--file requires a path}"
            shift 2
            ;;
        --file=*)
            FILE="${1#--file=}"
            shift
            ;;
        --not-proven-dir)
            NOT_PROVEN_DIR="${2:?--not-proven-dir requires a path}"
            shift 2
            ;;
        --not-proven-dir=*)
            NOT_PROVEN_DIR="${1#--not-proven-dir=}"
            shift
            ;;
        --root)
            ROOT_OVERRIDE="${2:?--root requires a path}"
            shift 2
            ;;
        --root=*)
            ROOT_OVERRIDE="${1#--root=}"
            shift
            ;;
        --selftest) MODE="selftest"; shift ;;
        --help | -h)
            sed -n '12,31p' "${BASH_SOURCE[0]}"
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
    if "${candidate}" -c 'import sys; raise SystemExit(0 if sys.version_info >= (3, 8) else 1)' >/dev/null 2>&1; then
        PYTHON_BIN="${candidate}"
        break
    fi
done
if [[ -z "${PYTHON_BIN}" ]]; then
    echo "[FAIL] no Python >= 3.8 found; set PYTHON_BIN" >&2
    exit 2
fi

ACCEPTANCE_BASE_JSON="$(bash "${ROOT}/scripts/acceptance_selftest.sh" --dump-base 2>/dev/null || true)"
export ACCEPTANCE_BASE_JSON
if [[ -n "${ROOT_OVERRIDE}" ]]; then
    cd "${ROOT_OVERRIDE}" || exit 2
fi
export PROGRESS_ROOT="$PWD"

"${PYTHON_BIN}" -I - "${MODE}" "${FILE}" "${NOT_PROVEN_DIR}" <<'PY'
import hashlib
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile

COLUMNS = [
    "Phase",
    "名称",
    "Wave",
    "状态",
    "验证结果",
    "commit_sha",
    "rollback_verified",
    "skip_baseline",
    "not_proven_status",
    "Next",
]
STATUSES = {"pending", "in_progress", "blocked", "done"}
# PLAN §Acceptance·质量门 第 1 条 (57th revision): BASE is the fixed enum
# {p9,p10,p11,p12,p13,p14}; the count is a constant, never --dump-base's len().
EXPECTED_BASE_PHASE_COUNT = 6
# 67th revision (PLAN §Goal D): explicit audit sets, written in the same commit
# as PLAN and the other three execution faces. BASE keeps the historical six
# phases; the wrapper / commit-set / recompute surfaces are the full sets.
AUDITED_PHASES = {"p%d" % index for index in range(9, 22)}
PRODUCT_TREE_PHASES = {"p18", "p20", "p21", "p22"}
# 104th plan-audit N04/N08: the rollback token also covers p21/p22 (p12-p20
# already carry it through TOKEN_PHASES). A p21/p22 gate must carry a non-empty
# `rollback_reverted[]` and a `PN_ROLLBACK_MAIN=0` line.
ROLLBACK_RECOMPUTE_PHASES = {"p21", "p22"}
WRAPPER_PHASES = AUDITED_PHASES
COMMIT_SET_PHASES = {"p%d" % index for index in range(12, 22)}
AUDIT_PHASES_COUNT = {
    # 104th plan-audit N01: historical values stay valid, a missing key is
    # fail-closed (never fall back to the historical six).
    **{"p%d" % index: {6, 13} for index in range(9, 15)},
    **{"p%d" % index: {12, 13} for index in range(15, 21)},
    "p21": {13},
}
# 67th revision: the `AUDIT_SUMMARY phases=<n> errors=0` equality has been part
# of the recording surface since the 55th revision; p9-p11 gates predate it and
# keep the grandfather check (`[OK] rust_ci.sh completed` only).
AUDIT_SUMMARY_PHASES = {"p%d" % index for index in range(12, 22)}
# PLAN §p0 57th fix-up (ii) + §p14 (58th revision): phase → *all* owner
# features. The p14 reject leg is a clippy gate and must be present too.
OWNER_FEATURE_GATES = {
    "p12": ["motor-scheduler/runtime"],
    "p14": ["motor-router/obfuscation-sdk", "motor-router/obfuscation-reject"],
}
IN_PROGRESS = {"in_progress"}
PHASE_RE = re.compile(r"^p(?:[0-9]|1[0-9]|2[0-2])$")
EXPECTED_PHASES = {"p%d" % index for index in range(23)}
SEPARATOR_RE = re.compile(r"^:?-{3,}:?$")
OPEN_ID_RE = re.compile(r"\bp(?:[0-9]|1[0-9]|2[0-2])-(?:b|c)[0-9]+\b")
PHASE_FILE_RE = re.compile(r"^not-proven-p(?:[0-9]|1[0-9]|2[0-2])\.json$")
BOARD_NEXT_RE = re.compile(r"^\s*[-*]?\s*Next\s*[:：]\s*(.*)$")
GATE_INVALID_RE = re.compile(
    r"^gate-invalid: acceptance (\d+)/(\d+) missing ([a-z0-9,-]+); closing (artifact|host)"
    r"(?=$|[。;；\s])",
    re.S,
)
# 55th revision (R55-4): ids are complete but the evidence/record itself is
# invalid. The token set is a closed vocabulary and must equal the recompute.
GATE_INVALID_EVIDENCE_RE = re.compile(
    r"^gate-invalid: evidence ([a-z,-]+); closing (artifact|host)(?=$|[。;；\s])",
    re.S,
)
EVIDENCE_TOKENS = {
    "rollback",
    "feature-gating",
    "fixtures-manifest",
    "target-lists",
    "commit-set",
    "rust-ci",
    "harness",
    "evidence-tree",
    "gate-wrapper",
    # 104th plan-audit N08: p18/p20/p21/p22 must prove the tested product tree.
    "product-tree",
}
HARNESS_FILES = {
    "scripts/record_phase_gate.sh",
    "scripts/acceptance_selftest.sh",
    "scripts/check_progress_schema.sh",
    "scripts/check_plan_roadmap_sync.sh",
    "scripts/write_not_proven.sh",
    "scripts/write_gate_summary.sh",
    "scripts/record_run_terminal.sh",
    "scripts/p0_host_checks.sh",
    "scripts/rust_ci.sh",
    # 63rd revision: the per-phase gate producers are harness too — a change
    # here invalidates the recorded gate exactly like the scripts above.
    "scripts/p12_gate.sh",
    "scripts/p13_gate.sh",
    "scripts/p14_gate.sh",
    "scripts/p14_rollback.sh",
    # 100th revision (p21 first batch): the A33 hardware suite is harness too; a
    # change to its state machine invalidates p0's acceptance surface.
    "tools/deploy/run_smoke_suite.sh",
    # 100th revision (§p21 细节): the p21 single gate entry and its rollback
    # producer are phase harness; a change here invalidates p0's audit surface
    # exactly like the scripts/ entries above.
    "tools/deploy/p21_gate.sh",
    "scripts/p21_rollback.sh",
    # 108th plan-audit AM-12 (PLAN §p0 (v) p22 sentence): the p22 first delivery
    # adds these two so a change to the process sampler or the DAG empty-tree
    # branch invalidates p0 exactly like the other harness entries.
    "scripts/verify_no_python_process.sh",
    "scripts/check_deps_dag.sh",
}
# The token recompute only applies to the phases whose §pN details fix per-id
# evidence shapes (PLAN §Goal, 55th revision); p0 contributes `harness` only.
TOKEN_PHASES = {"p12", "p13", "p14", "p15", "p17", "p18", "p19", "p20"}
# PLAN §Acceptance·质量门 第 1 条 (57th revision): the fixed BASE enum. The
# evidence-tree judgment covers every BASE phase (R58 P24), even those without
# per-id token shapes.
BASE_PHASES = {"p%d" % index for index in range(9, 15)}
TARGET_SETS = {
    "p12": {
        "zmq_bindings", "msgpack_frames", "shm_binding", "instance_version_seq",
        "session_affinity", "agent_hint_lifecycle", "agent_hint_metrics",
        "dp_stats", "kv_usage", "scheduler_metrics", "scheduler_client",
        "scheduler_server",
    },
    "p13": {
        "policy_replay", "arbitration_replay", "affinity_scoring",
        "dynamic_bucket", "tokenizer_equivalence",
    },
    "p14": {
        "prefill_body_golden", "stream_transcript", "error_mapping",
        "render_tokenization", "render_client", "derender_stream",
        "render_normalization", "token_only",
    },
    # 73rd revision (§p19 细节 R73-4): five fixed named targets, no more no less.
    "p19": {
        "manifest_golden", "port_conflict", "config_tool_golden",
        "engine_golden", "nodeport_allocator",
    },
    # 70th revision (§p15 细节): five named targets; dispatch_replay runs on
    # motor-conformance (PLAN H2).
    "p15": {
        "router_selection", "coordination_mode", "metaserver_callbacks",
        "rescheduler_plans", "dispatch_replay",
    },
    # 78th revision (§p17 细节): five fixed named targets, no more no less.
    "p17": {
        "api_surface", "readiness", "middleware", "precision_sampling",
        "register_cli",
    },
    # 90th revision (§p18 细节): five fixed named targets carried by
    # `p18-crate-tests` (no `p18-target-lists` id).
    "p18": {
        "process_topology", "reuseport", "role_shm", "shutdown_order",
        "restart_rate_limit",
    },
}
TRIVIAL_COMMIT_PREFIXES = ("out/", "workflow/", "decisions/", "openspec/", "scripts/")
TRIVIAL_COMMIT_FILES = {"PROGRESS.md", "PLAN.md"}
_BASE_CACHE = None


def base_map():
    global _BASE_CACHE
    if _BASE_CACHE is None:
        try:
            _BASE_CACHE = json.loads(os.environ.get("ACCEPTANCE_BASE_JSON") or "{}")
        except ValueError:
            _BASE_CACHE = {}
    return _BASE_CACHE


def base_entry(phase):
    entry = base_map().get(phase)
    if isinstance(entry, dict):
        return entry
    if isinstance(entry, list):
        return {"ids": entry}
    return {"ids": [], "base": ""}


def base_ids(phase):
    return list(base_entry(phase).get("ids") or [])


def base_sha(phase):
    return str(base_entry(phase).get("base") or "")


def repo_git(*args):
    root = os.environ.get("PROGRESS_ROOT", ".")
    return subprocess.run(
        ["git", "-C", root] + list(args),
        capture_output=True,
        text=True,
        encoding="utf-8",
    )


def gate_evidence_errors(phase, status, result_cell):
    """R45-16(iii): tracked gate tree state, done-record, gate-invalid reason.

    A tracked ``out/gate-pN.json`` must exist in the worktree and be unmodified
    (A9(a)); a ``done`` phase must carry a committed record; and a
    ``gate-invalid:`` reason must agree with the committed gate against
    ``BASE[pN]`` (R45-6).
    """
    errors = []
    root = pathlib.Path(os.environ.get("PROGRESS_ROOT", "."))
    relative = "out/gate-%s.json" % phase
    reference = "HEAD:%s" % relative
    tracked = repo_git("cat-file", "-e", reference).returncode == 0
    worktree = root / relative
    if tracked:
        if not worktree.is_file():
            errors.append(
                "phase %s: tracked %s is missing from the worktree (A9(a))" % (phase, relative)
            )
        else:
            porcelain = repo_git("status", "--porcelain", "--", relative).stdout.strip()
            if porcelain:
                errors.append(
                    "phase %s: tracked %s was modified in the worktree (A9(a)): %s"
                    % (phase, relative, porcelain[:80])
                )
    if status == "done" and not tracked:
        errors.append(
            "phase %s is done but %s is not recorded in HEAD (R45-16(iii))" % (phase, reference)
        )
    if result_cell.strip().startswith("gate-invalid:"):
        reason = result_cell.strip()
        if reason.startswith("gate-invalid: evidence "):
            # R55-4: the evidence-token form is validated by evidence_state_errors
            # against the recomputed invalidity set.
            if phase == "p0":
                # P01 (58th revision): p0 has no closing-prefix pair in BASE, so
                # its closing token is fixed to `artifact` in both forms.
                match = GATE_INVALID_EVIDENCE_RE.match(reason)
                if match is None:
                    errors.append(
                        "phase p0: gate-invalid evidence reason must end with "
                        "'closing <artifact|host>' (R58 P01)"
                    )
                elif match.group(2) != "artifact":
                    errors.append(
                        "phase p0: closing must be 'artifact', got %r (R58 P01)"
                        % match.group(2)
                    )
            return errors
        match = GATE_INVALID_RE.match(reason)
        if match is None:
            errors.append(
                "phase %s: gate-invalid reason must be 'gate-invalid: acceptance <k>/<n> "
                "missing <id,...>; closing <artifact|host>' (R45-6)" % phase
            )
            return errors
        count, total, listed_text, closing = match.groups()
        if phase == "p0" and closing != "artifact":
            errors.append(
                "phase p0: closing must be 'artifact', got %r (R58 P01)" % closing
            )
        base = set(base_ids(phase))
        if not base:
            errors.append("phase %s: no BASE map entry for the gate-invalid reason (R45-6)" % phase)
            return errors
        if int(total) != len(base):
            errors.append(
                "phase %s: gate-invalid total %s does not match BASE[%s]=%d (R45-6)"
                % (phase, total, phase, len(base))
            )
        head_ids = set()
        closing_host = False
        if tracked:
            try:
                document = json.loads(repo_git("show", reference).stdout)
            except ValueError:
                document = {}
            head_ids = {
                entry.get("id")
                for entry in document.get("acceptance", [])
                if isinstance(entry, dict)
            }
            for entry in document.get("acceptance", []):
                identifier = entry.get("id")
                if identifier in ("%s-not-proven-check" % phase, "%s-resolution-audit" % phase):
                    if str(entry.get("evidence", "")).startswith("host:"):
                        closing_host = True
        missing = sorted(identifier for identifier in base if identifier not in head_ids)
        listed = sorted(item for item in listed_text.split(",") if item)
        if listed != missing:
            errors.append(
                "phase %s: gate-invalid missing list %r != committed difference %r (R45-6)"
                % (phase, listed, missing)
            )
        covered = len(base) - len(missing)
        if int(count) != covered:
            errors.append(
                "phase %s: gate-invalid count %s != %d covered id(s) (R45-6)"
                % (phase, count, covered)
            )
        expected_closing = "host" if closing_host else "artifact"
        if tracked and closing != expected_closing:
            errors.append(
                "phase %s: gate-invalid closing token %r != committed evidence form %r (R45-6)"
                % (phase, closing, expected_closing)
            )
    return errors



def _artifact_text(pointer):
    """Read the log behind an `artifact:`/`host:` pointer (None when absent).

    63rd revision harness fix-up: a bare `out/...log` path (the `rollback_log`
    object carries `path` separately from its `sha256` field) is readable too;
    the old `return None` made every single-segment p13 gate look invalid.
    """
    text = str(pointer or "")
    if text.startswith(("artifact:", "host:")):
        text = text.split(":", 1)[1]
    path = text.rsplit("@sha256:", 1)[0] if "@sha256:" in text else text
    if not path:
        return None
    try:
        return pathlib.Path(path).read_text(encoding="utf-8", errors="replace")
    except OSError:
        return None


def _gate_document(phase):
    result = repo_git("show", "HEAD:out/gate-%s.json" % phase)
    if result.returncode != 0:
        return None
    try:
        return json.loads(result.stdout)
    except ValueError:
        return None


def _commit_paths(sha):
    result = repo_git("show", "--pretty=format:", "--name-only", sha)
    if result.returncode != 0:
        return None
    return [line.strip() for line in result.stdout.splitlines() if line.strip()]


def _commit_subject(sha):
    result = repo_git("log", "-1", "--format=%s", sha)
    if result.returncode != 0:
        return ""
    return result.stdout.strip()


def _trivial_commit(sha):
    if _commit_subject(sha).startswith("[evidence]"):
        return True
    paths = _commit_paths(sha)
    if paths is None:
        return True
    for path in paths:
        if path in TRIVIAL_COMMIT_FILES or path.startswith(TRIVIAL_COMMIT_PREFIXES):
            continue
        if "/" not in path and path.endswith(".md"):
            continue
        return False
    return True


def harness_files_errors(plan_text):
    """§p0 (v) (106th plan-audit N09): PLAN's 16-item list == HARNESS_FILES.

    The PLAN list is the single enumeration; the schema set must be
    bidirectionally equal (a missing or an extra entry is a hard failure).
    """
    match = re.search(
        r"触及下列 (\d+) 项 `HARNESS_FILES` 任一[^\n]*：\n(.*?)⇒",
        plan_text,
        re.S,
    )
    if match is None:
        return ["§p0 (v): the HARNESS_FILES enumeration is missing from PLAN.md (N09)"]
    count = int(match.group(1))
    listed = set(re.findall(r"`([^`]+)`", match.group(2)))
    if count != len(listed):
        return [
            "§p0 (v): PLAN declares %d HARNESS_FILES but lists %d (N09)"
            % (count, len(listed))
        ]
    # 108th plan-audit AM-12: the p0 enumeration stays 16, and the same PLAN
    # sentence extends it with the two p22 harness files. Recognise that
    # extension only when the sentence names both paths verbatim.
    p22_extras = set()
    if re.search(
        r"p22 首批提交必须把 `scripts/verify_no_python_process\.sh` 与 "
        r"`scripts/check_deps_dag\.sh` 加入 `HARNESS_FILES`",
        plan_text,
    ):
        p22_extras = {
            "scripts/verify_no_python_process.sh",
            "scripts/check_deps_dag.sh",
        }
    effective = listed | p22_extras
    if effective != HARNESS_FILES:
        return [
            "§p0 (v): HARNESS_FILES != PLAN list (missing=%s extra=%s, N09)"
            % (sorted(effective - HARNESS_FILES), sorted(HARNESS_FILES - effective))
        ]
    return []


def _harness_changed():
    """§p0 第 52 轮 fix-up (v): did scripts/ touch a harness file after the p0 gate?"""
    document = _gate_document("p0")
    if not document:
        return False
    commits = document.get("commits") or []
    if not commits:
        return False
    last = str(commits[-1])
    result = repo_git("log", "%s..HEAD" % last, "--format=%h", "--name-only", "--", "scripts/", "tools/deploy/")
    if result.returncode != 0:
        return False
    for line in result.stdout.splitlines():
        line = line.strip()
        if line in HARNESS_FILES:
            return True
    return False


def _sha256_file(path):
    import hashlib

    try:
        return hashlib.sha256(pathlib.Path(path).read_bytes()).hexdigest()
    except OSError:
        return ""


# 57th revision (§p0 fix-up (vi)): only the phases whose records are refreshed
# under the new rules must keep one canonical summary whose numbers match the
# committed gate JSON. p1-p11 keep their historical prose.
SUMMARY_PHASES = {"p0", "p12", "p13", "p14"}


def progress_summary_errors(phase, result_cell):
    errors = []
    if phase not in SUMMARY_PHASES:
        return errors
    if result_cell.count("out/gate-%s.json" % phase) > 1:
        errors.append(
            "phase %s: 验证结果 mentions out/gate-%s.json more than once; keep one summary (R57-10)"
            % (phase, phase)
        )
    if result_cell.count("gate_exit=") > 1:
        errors.append(
            "phase %s: 验证结果 mentions gate_exit= more than once; keep one summary (R57-10)"
            % phase
        )
    reference = repo_git("show", "HEAD:out/gate-%s.json" % phase)
    if reference.returncode != 0:
        return errors
    try:
        document = json.loads(reference.stdout)
    except ValueError:
        return errors
    for field, pattern in (
        ("commits", r"commits (\d+)"),
        ("rollback_segments", r"rollback_segments (\d+)"),
    ):
        literals = re.findall(pattern, result_cell)
        if not literals:
            continue
        actual = len(document.get(field) or [])
        if int(literals[-1]) != actual:
            errors.append(
                "phase %s: 验证结果 says %s %s but HEAD:out/gate-%s.json has %d (R57-10)"
                % (phase, field, literals[-1], phase, actual)
            )
    return errors


CONFLICT_RESOLVED_RE = re.compile(
    r"^CONFLICT_RESOLVED sha=([0-9a-f]{7,40}) path=(\S+) strategy=(theirs|ours|rm) decision=(\S+)$"
)
_CONFLICT_FORBIDDEN_PREFIXES = (
    "crates/", "fixtures/", "capabilities/", "parity/", "tests/", "motor/",
)
_CONFLICT_FORBIDDEN_FILES = {"build.sh", "setup.py"}


def _conflict_purity_ok(text):
    """goal F3 (63rd revision): every CONFLICT_RESOLVED line is machine-checkable.

    A product-path resolution invalidates the attempt; the decision pointer must
    resolve in HEAD. Mirrors `record_phase_gate.sh` (same closed set).
    """
    for line in text.splitlines():
        if "CONFLICT_RESOLVED" not in line:
            continue
        match = CONFLICT_RESOLVED_RE.match(line)
        if match is None:
            return False
        _sha, path, _strategy, decision = match.groups()
        if path.startswith(_CONFLICT_FORBIDDEN_PREFIXES) or path in _CONFLICT_FORBIDDEN_FILES:
            return False
        decision_path = decision.split("#", 1)[0].split(":", 1)[-1]
        if repo_git("cat-file", "-e", "HEAD:%s" % decision_path).returncode != 0:
            return False
    return True


def _segment_errors(document):
    """R57-4: accept either (s2) rollback_segments or (s1) a single rollback_log."""
    if document.get("rollback_verified") is not True or document.get("rollback_exit") != 0:
        return ["rollback"]
    commits = [str(item) for item in document.get("commits") or []]
    verified_for = str(document.get("rollback_verified_for") or "")
    segments = document.get("rollback_segments") or []
    if not segments:
        # (s1) single-segment form: PLAN §p13 has one drill log, not two batches.
        rollback_log = document.get("rollback_log")
        if not isinstance(rollback_log, dict):
            return ["rollback"]
        path = str(rollback_log.get("path") or "")
        digest = str(rollback_log.get("sha256") or "")
        if not path:
            return ["rollback"]
        if repo_git("ls-files", "--error-unmatch", path).returncode != 0:
            return ["rollback"]
        if digest and _sha256_file(path) != digest:
            return ["rollback"]
        if not commits or verified_for != commits[-1]:
            return ["rollback"]
        text = _artifact_text(path)
        if text is None:
            return ["rollback"]
        if not _conflict_purity_ok(text):
            return ["rollback"]
        lines = text.splitlines()
        for sha in document.get("rollback_reverted") or []:
            if not any(str(sha) in line and "revert_rc=0" in line for line in lines):
                return ["rollback"]
        return []
    # R65-2(d): the segmented form binds rollback_verified_for to commits[-1]
    # exactly like the single-segment form above.
    if not commits or verified_for != commits[-1]:
        return ["rollback"]
    for segment in segments:
        pointer = str(segment.get("log_artifact", ""))
        path = pointer.rsplit("@sha256:", 1)[0]
        text = _artifact_text(pointer)
        if text is None:
            return ["rollback"]
        if not _conflict_purity_ok(text):
            return ["rollback"]
        if repo_git("ls-files", "--error-unmatch", path).returncode != 0:
            return ["rollback"]
        commits = [str(item) for item in segment.get("commits") or []]
        base = str(segment.get("base", ""))
        # R78-7b: normalize both sides to 40-hex before the equality check;
        # a short sha on one side and a full sha on the other must not slip by.
        if not commits or _full_sha(base) in {_full_sha(item) for item in commits}:
            return ["rollback"]
        # R65-2(d): rollback_segments[].commits ⊆ commits[] (both directions).
        document_commits = {_full_sha(str(item)) for item in document.get("commits") or []}
        if not {_full_sha(str(item)) for item in commits} <= document_commits:
            return ["rollback"]
        # PLAN §Phases (arch F5): base must be an ancestor of every reverted
        # commit; equal-to-a-reverted-sha is already rejected above.
        for sha in commits:
            if repo_git("merge-base", "--is-ancestor", base, sha).returncode != 0:
                return ["rollback"]
        lines = text.splitlines()
        for sha in commits:
            if not any(sha in line and "revert_rc=0" in line for line in lines):
                return ["rollback"]
    # R65-2(c): the main predicate artifact is part of the conflict purity check.
    # It may be an acceptance pointer (`p12-rollback`) or a plain evidence
    # artifact (`p14-rollback-main.attemptN.log`), so scan both shapes.
    main_pointers = set()
    for item in document.get("acceptance") or []:
        evidence = str(item.get("evidence") or "")
        if "rollback-main" in evidence:
            main_pointers.add(evidence.split("artifact:", 1)[-1])
    for row in document.get("evidence") or []:
        for artifact in row.get("artifacts") or []:
            path = str(artifact.get("path") or "")
            if "rollback-main" in path:
                main_pointers.add(path)
    for pointer in sorted(main_pointers):
        text = _artifact_text(pointer)
        if text is None or not _conflict_purity_ok(text):
            return ["rollback"]
    return []


def _full_sha(sha):
    result = repo_git("rev-parse", "%s^{commit}" % sha)
    if result.returncode != 0:
        return str(sha)
    return result.stdout.strip()


PRODUCT_PREFIXES = ("crates/", "fixtures/", "capabilities/", "parity/", "tests/")
PRODUCT_FILES = {"build.sh", "setup.py"}
# PLAN §Phases (57th revision): `scripts/**` is NOT trivial; only evidence/doc
# trees are excluded from the candidate set.
CAND_EXEMPT_PREFIXES = ("out/", "workflow/", "decisions/", "openspec/")
CAND_EXEMPT_FILES = {"PROGRESS.md", "PLAN.md"}
_COMMIT_SET_TARGET = None


def _is_product_path(path):
    return path in PRODUCT_FILES or path.startswith(PRODUCT_PREFIXES)


def _commit_owner(subject):
    """`[pN]` / `[fix-up] pN` / `[fixup] pN` / `[feat] pN` → 'pN' (PLAN §Phases 尾窗定界)."""
    match = re.match(r"^\[p(\d+)\]", subject)
    if match:
        return "p%s" % match.group(1)
    match = re.match(r"^\[(?:fix-up|fixup)\]\s+p(\d+)\b", subject)
    if match:
        return "p%s" % match.group(1)
    match = re.match(r"^\[feat\]\s*p(\d+)\b", subject)
    if match:
        return "p%s" % match.group(1)
    return None


def _cand_exempt(sha):
    if _commit_subject(sha).startswith("[evidence]"):
        return True
    paths = _commit_paths(sha)
    if paths is None:
        return False
    for path in paths:
        if path in CAND_EXEMPT_FILES or path.startswith(CAND_EXEMPT_PREFIXES):
            continue
        if "/" not in path and path.endswith(".md"):
            continue
        return False
    return True


RULE_LANDING_TITLE_RE = re.compile(r"(?i)^\[(?:fix-?up|docs)\]\s*(?:第\s*\d+\s*轮|iteration\s+\d+)[^\n]*plan-audit")
RULE_LANDING_PREFIXES = ("scripts/", "decisions/", "openspec/changes/mindie-motor-master/")
RULE_LANDING_FILES = {"PLAN.md", "PROGRESS.md", "out/not-proven-history.json"}
RULE_LANDING_RE = re.compile(r"^out/not-proven-p\d+\.json$")
RULE_LANDING_FORBIDDEN_PREFIXES = (
    "crates/", "fixtures/", "capabilities/", "parity/", "tests/", "motor/",
)
RULE_LANDING_FORBIDDEN_FILES = {"build.sh", "setup.py"}

# R65-1 (PLAN §Phases, 65th revision): same literal and closed set as
# `record_phase_gate.sh::extra_commit_path_errors`.
PHASE_FIXUP_TITLE_RE = re.compile(r"^\[(?:fix-?up|fixup)\]\s+p(\d+)\b")
PHASE_FIXUP_PREFIXES = ("scripts/", "out/", "decisions/")


def _phase_fixup_path_ok(path):
    if path.startswith(PHASE_FIXUP_PREFIXES):
        return True
    return "/" not in path and path.endswith(".md")


def _rule_landing_path_ok(path):
    if path.startswith(RULE_LANDING_PREFIXES):
        return True
    if path in RULE_LANDING_FILES or RULE_LANDING_RE.match(path):
        return True
    return "/" not in path and path.endswith(".md")


def _extra_path_ok(phase, sha):
    """R38-12 + R58-1 + R65-1: extras are scripts/decisions/top-level md, a
    rule-landing fix-up over the closed plan/roadmap/harness set, or a
    phase-owned gate/evidence fix-up over {scripts,out,decisions,top-level md}."""
    paths = _commit_paths(sha)
    if not paths:
        return False
    subject = _commit_subject(sha)
    fixup = PHASE_FIXUP_TITLE_RE.match(subject)
    if fixup is not None:
        owner = "p%s" % fixup.group(1)
        if owner != phase:
            return False
        return all(_phase_fixup_path_ok(path) for path in paths)
    if RULE_LANDING_TITLE_RE.match(subject):
        return all(
            _rule_landing_path_ok(path)
            and not path.startswith(RULE_LANDING_FORBIDDEN_PREFIXES)
            and path not in RULE_LANDING_FORBIDDEN_FILES
            for path in paths
        )
    for path in paths:
        if path.startswith(("scripts/", "decisions/")):
            continue
        if "/" not in path and path.endswith(".md"):
            continue
        return False
    return True


def _extra_entry_errors(phase, entry, commit_shas, head_shas):
    """R65-1: one extra entry needs a non-empty reason, a decision that resolves
    in HEAD, no dual registration in commits[], and a path in the closed set."""
    sha = str(entry.get("sha"))
    full = _full_sha(sha)
    if full in commit_shas:
        return ["dual"]
    if not str(entry.get("reason") or "").strip():
        return ["reason"]
    decision_path = str(entry.get("decision") or "").split("#", 1)[0]
    if not decision_path or repo_git("cat-file", "-e", decision_path).returncode != 0:
        return ["decision"]
    if full not in head_shas or not _extra_path_ok(phase, sha):
        return ["path"]
    return []


def _commit_set_errors(phase, document):
    commits = [str(item) for item in document.get("commits") or []]
    if not commits:
        return ["commit-set"]
    extra_entries = [
        item
        for item in document.get("rollback_extra_commits") or []
        if isinstance(item, dict)
    ]
    extras = [str(item.get("sha")) for item in extra_entries]
    base = str(base_sha(phase))
    if not base:
        # 67th revision (§Goal D): p12-p14 carry PLAN literals; p15-p20 derive
        # the base from the parent of their first delivery commit, following
        # `record_phase_gate.sh` (otherwise every p15+ gate would be a
        # permanent `commit-set` token and could never clear).
        resolved = repo_git("rev-parse", "%s^" % commits[0])
        if resolved.returncode != 0:
            return ["commit-set"]
        base = resolved.stdout.strip()
    base = _full_sha(base)
    if repo_git("rev-parse", "%s^{commit}" % base).returncode != 0:
        return ["commit-set"]
    result = repo_git("rev-list", "%s..%s" % (base, commits[-1]))
    if result.returncode != 0:
        return ["commit-set"]
    range_shas = [sha for sha in result.stdout.split() if sha]
    registered = {_full_sha(item) for item in commits + extras}
    if not {_full_sha(item) for item in commits} <= set(range_shas):
        return ["commit-set"]
    # (i) CAND ⊆ commits ∪ extras; `scripts/`-only fix-ups are not trivial.
    # R58-2 (P08): a continuous range carries later phases' product commits;
    # only this phase's own (or unattributed) commits must be registered.
    unregistered = []
    for sha in range_shas:
        owner = _commit_owner(_commit_subject(sha))
        if owner is not None and owner != phase:
            continue
        if sha not in registered and not _cand_exempt(sha):
            unregistered.append(sha)
    if unregistered:
        return ["commit-set"]
    # R58-2 reverse ban: a foreign phase's commit in commits[] would make the
    # rollback revert another phase's product code.
    for sha in commits:
        owner = _commit_owner(_commit_subject(_full_sha(sha)))
        if owner is not None and owner != phase:
            return ["commit-set"]
    head_range = repo_git("rev-list", "%s..HEAD" % base)
    if head_range.returncode != 0:
        return ["commit-set"]
    head_shas = set(head_range.stdout.split())
    for entry in extra_entries:
        if _extra_entry_errors(
            phase,
            entry,
            {_full_sha(item) for item in commits},
            head_shas,
        ):
            return ["commit-set"]
    # (iv) tail window: only this phase's owned product commits invalidate it.
    tail = repo_git("rev-list", "%s..HEAD" % commits[-1])
    if tail.returncode != 0:
        return ["commit-set"]
    for sha in tail.stdout.split():
        paths = _commit_paths(sha)
        if not paths or not any(_is_product_path(path) for path in paths):
            continue
        owner = _commit_owner(_commit_subject(sha))
        if owner == phase:
            return ["commit-set"]
        if owner is None and phase == _COMMIT_SET_TARGET:
            return ["commit-set"]
    return []


def _referenced_logs(document):
    """Every out/*.log a committed gate points at (PLAN §Goal evidence-tree)."""
    paths = []
    for entry in document.get("acceptance") or []:
        if not isinstance(entry, dict):
            continue
        evidence = str(entry.get("evidence", ""))
        if evidence.startswith(("artifact:", "host:")):
            paths.append(evidence.split(":", 1)[1].rsplit("@sha256:", 1)[0])
    for row in document.get("evidence") or []:
        if not isinstance(row, dict):
            continue
        for artifact in row.get("artifacts") or []:
            if isinstance(artifact, dict) and artifact.get("path"):
                paths.append(str(artifact["path"]))
    env = document.get("env")
    if isinstance(env, dict):
        for artifact in env.get("artifacts") or []:
            if isinstance(artifact, dict) and artifact.get("path"):
                paths.append(str(artifact["path"]))
    for segment in document.get("rollback_segments") or []:
        if isinstance(segment, dict) and segment.get("log_artifact"):
            paths.append(str(segment["log_artifact"]).rsplit("@sha256:", 1)[0])
    log = document.get("rollback_log")
    if isinstance(log, dict) and log.get("path"):
        paths.append(str(log["path"]))
    return [path for path in dict.fromkeys(paths) if path]


def _referenced_log_errors(phase, document):
    """R57-11 / R58 P24: a referenced log is rewritten / moved / deleted / untracked."""
    errors = []
    root = pathlib.Path(os.environ.get("PROGRESS_ROOT", "."))
    for path in _referenced_logs(document):
        tracked = repo_git("cat-file", "-e", "HEAD:%s" % path).returncode == 0
        if not tracked:
            errors.append(
                "phase %s: referenced log %s is not recorded in HEAD (evidence-tree)"
                % (phase, path)
            )
            continue
        worktree = root / path
        if not worktree.is_file():
            errors.append(
                "phase %s: referenced log %s was moved out of the worktree (evidence-tree)"
                % (phase, path)
            )
            continue
        porcelain = repo_git("status", "--porcelain", "--", path).stdout.strip()
        if porcelain:
            errors.append(
                "phase %s: referenced log %s was rewritten in the worktree (evidence-tree): %s"
                % (phase, path, porcelain[:80])
            )
    return errors


def _manifest_markers_ok(phase, text):
    """PLAN §pN fixtures-manifest markers (P12 MODE is stage-checked)."""
    if phase == "p12":
        # 58th revision (P13-a): a committed p12 gate is necessarily a
        # re-record, so MODE must be `refresh`; a missing MODE is a token.
        return all(
            re.search(pattern, text)
            for pattern in (
                r"(?m)^P12_BASELINE=[0-9a-f]{7,40}$",
                r"(?m)^P12_MANIFEST_ANCESTOR=ok$",
                r"(?m)^P12_MANIFEST_APPENDED=[1-9]\d*$",
                r"(?m)^P12_MANIFEST_MODE=refresh$",
            )
        )
    if phase == "p13":
        return all(
            re.search(pattern, text)
            for pattern in (
                r"(?m)^P13_BASELINE=[0-9a-f]{7,40}$",
                r"(?m)^P13_MANIFEST_ANCESTOR=ok$",
                r"(?m)^P13_MANIFEST_APPENDED=[1-9]\d*$",
                r"(?m)^P13_MANIFEST_MODE=refresh$",
            )
        )
    if phase == "p19":
        # 73rd revision (§p19 逐 id marker): MODE is first|refresh; APPENDED
        # must be a positive count, the pinned 40-hex baseline must be echoed
        # and the kind-level min_corpus equality is asserted by
        # scripts/p19_gate.sh (marker replayed here).
        return all(
            re.search(pattern, text)
            for pattern in (
                r"(?m)^P19_MANIFEST_BASELINE=057450008784a31c5eade505fb201d75f5f07d41$",
                r"(?m)^P19_MANIFEST_APPENDED=[1-9]\d*$",
                r"(?m)^P19_MANIFEST_MODE=(first|refresh)$",
                r"(?m)^P19_MIN_CORPUS_OK=1$",
            )
        )
    if phase == "p18":
        # 90th revision (§p18 逐 id marker): `p18-crate-tests` carries the
        # exact-5 list plus the whole-crate case count; the manifest id echoes
        # the fixture digest and the per-kind min_corpus equality.
        return all(
            re.search(pattern, text)
            for pattern in (
                r"(?m)^P18_MANIFEST_MODE=(first|refresh)$",
                r"(?m)^P18_MANIFEST_APPENDED=[1-9]\d*$",
                r"(?m)^P18_MANIFEST_ANCESTOR=ok$",
                r"(?m)^P18_FIXTURE_SHA256=[0-9a-f]{64}$",
                r"(?m)^P18_MIN_CORPUS_OK=1$",
            )
        )
    if phase == "p17":
        # 81st revision (§p17 逐 id marker): the pinned pre-batch baseline is
        # literal, APPENDED must be positive, MODE is first|refresh and the
        # per-kind min_corpus equality is asserted by scripts/p17_gate.sh.
        return all(
            re.search(pattern, text)
            for pattern in (
                r"(?m)^P17_MANIFEST_BASELINE=18180b7859497b62ca330b519c918b158d53b8d7$",
                r"(?m)^P17_MANIFEST_APPENDED=[1-9]\d*$",
                r"(?m)^P17_MANIFEST_MODE=(first|refresh)$",
                r"(?m)^P17_MIN_CORPUS_OK=1$",
            )
        )
    return bool(re.search(r"(?m)^P14_MANIFEST_MODE=(first|refresh)$", text)) and bool(
        re.search(r"(?m)^P14_MANIFEST_APPENDED=[1-9]\d*$", text)
    )


def _feature_gate_ok(phase, text):
    """All owner features of this phase must carry a line-start `[OK]`."""
    expected_features = OWNER_FEATURE_GATES.get(phase)
    if expected_features:
        ok = all(
            re.search(r"(?m)^\[OK\] feature gate %s$" % re.escape(feature), text)
            for feature in expected_features
        )
        if phase == "p12" and not re.search(
            r"(?m)^P12_STEP_RC feature-gating=0$", text
        ):
            ok = False
        return ok
    return bool(re.search(r"(?m)^\[OK\] feature gate ", text))


def _skip_form_invalid(form, skips, prefixed):
    """PLAN §质量门 第 3 条 (63rd revision): form marker wins over the prefix.

    `first` = exactly one `never-recorded`; `rerecord` = exactly one
    `gate-invalid-pending-rerecord`; `final` = zero self-skips. A historical
    gate without the field (`form is None`) keeps the grandfather rule.
    """
    if form is None:
        allowed = "gate-invalid-pending-rerecord" if prefixed else "never-recorded"
        return any(reason != allowed for reason in skips) or len(skips) > 1
    if form == "final":
        return bool(skips)
    if form in ("first", "rerecord"):
        expected = (
            "never-recorded" if form == "first" else "gate-invalid-pending-rerecord"
        )
        return skips != [expected]
    return True


def _earlier_base_rerecord(phase, forms):
    """A4(ii): a successor BASE record is invalid while a prior BASE is rerecord."""
    return any(
        forms.get("p%d" % index) == "rerecord" for index in range(9, int(phase[1:]))
    )


def _tokens_for_phase(phase, status, result_cell):
    """Recompute the `gate-invalid: evidence <token>` set (PLAN §Goal).

    Applies to p0 (`harness`) and the phases with per-id evidence shapes
    (p12/p13/p14). `evidence-tree` also applies to every recorded row.
    """
    tokens = set()
    # 67th revision (§Goal D): the recompute covers every recorded gate in
    # `AUDITED_PHASES` (p9-p20); an unrecorded phase contributes nothing (the
    # caller's `AUDIT_SKIP`/`never-recorded` path is not a FAIL).
    if phase != "p0" and phase not in AUDITED_PHASES:
        return tokens
    root = pathlib.Path(os.environ.get("PROGRESS_ROOT", "."))
    reference = "HEAD:out/gate-%s.json" % phase
    tracked = repo_git("cat-file", "-e", reference).returncode == 0
    worktree = root / ("out/gate-%s.json" % phase)
    if status in ("done", "in_progress"):
        if not tracked:
            if status == "done":
                tokens.add("evidence-tree")
        else:
            porcelain = repo_git("status", "--porcelain", "--", "out/gate-%s.json" % phase).stdout.strip()
            if porcelain or not worktree.is_file():
                tokens.add("evidence-tree")
    if not tracked:
        return tokens
    document = _gate_document(phase)
    if document is None:
        return tokens | {"evidence-tree"}
    if _referenced_log_errors(phase, document):
        tokens.add("evidence-tree")
    if phase == "p0" and _harness_changed():
        tokens.add("harness")
    # 67th revision (§Goal D): the wrapper and rust-ci judgments apply to every
    # recorded gate in WRAPPER_PHASES / AUDITED_PHASES (p9-p20), not just the
    # per-id phases. The remaining per-id shapes are defined only for
    # TOKEN_PHASES (p12-p14) and stay bounded by those definitions.
    if phase in PRODUCT_TREE_PHASES:
        # N08: p18/p20/p21/p22 record `product_tree_equal`; its absence is an
        # evidence token, never a silent skip.
        if document.get("product_tree_equal") is not True:
            tokens.add("product-tree")
    if phase in WRAPPER_PHASES:
        # 100th revision: p21's registered entry is tools/deploy/p21_gate.sh
        # (PLAN §p21 细节 "唯一入口"), not scripts/pN_gate.sh.
        if phase == "p21":
            gate_script = "tools/deploy/p21_gate.sh"
            selftest_pattern = r"bash\s+tools/deploy/p21_gate\.sh\s+--selftest"
        else:
            gate_script = "scripts/%s_gate.sh" % phase
            selftest_pattern = r"bash\s+scripts/%s_gate\.sh\s+--selftest" % re.escape(phase)
        wrapper_tracked = repo_git("cat-file", "-e", "HEAD:%s" % gate_script).returncode == 0
        selftest_called = False
        if wrapper_tracked:
            # 57th revision (§p14 细节): a wrapper that exists but whose
            # `--selftest` is never executed by acceptance_selftest.sh is the
            # extended gate-wrapper invalidity.
            harness = repo_git("show", "HEAD:scripts/acceptance_selftest.sh")
            if harness.returncode == 0:
                selftest_called = bool(re.search(selftest_pattern, harness.stdout))
        if not wrapper_tracked or not selftest_called:
            tokens.add("gate-wrapper")
    entries = {
        str(entry.get("id")): str(entry.get("evidence", ""))
        for entry in document.get("acceptance", [])
        if isinstance(entry, dict)
    }
    if phase in ROLLBACK_RECOMPUTE_PHASES:
        rollback_id = "%s-rollback" % phase
        text = _artifact_text(entries.get(rollback_id, "")) or ""
        if rollback_id not in entries:
            tokens.add("rollback")
        elif not document.get("rollback_reverted"):
            tokens.add("rollback")
        elif not re.search(
            r"(?m)^%s_ROLLBACK_MAIN=0$" % phase.upper(), text
        ):
            tokens.add("rollback")
    rust_ci = entries.get("%s-rust-ci" % phase)
    if rust_ci is not None:
        text = _artifact_text(rust_ci) or ""
        # PLAN §Acceptance·质量门 第 1 条 (57th revision): independent equality.
        if "[OK] rust_ci.sh completed" not in text:
            tokens.add("rust-ci")
        elif phase not in AUDIT_SUMMARY_PHASES:
            # 67th revision grandfather: p9-p11 predate the equality line.
            pass
        elif phase not in AUDIT_PHASES_COUNT:
            # N01: missing key is fail-closed.
            tokens.add("rust-ci")
        elif not re.search(
            r"(?m)^AUDIT_SUMMARY phases=(?:%s) errors=0 skipped=\d+$"
            % "|".join(str(value) for value in sorted(AUDIT_PHASES_COUNT[phase])),
            text,
        ):
            tokens.add("rust-ci")
        else:
            # 63rd revision (A4/A5): the self-skip is bound to the form marker
            # written by record_phase_gate.sh, never inferred from the prefix.
            # Historical gates without the field keep the grandfather rule.
            form = document.get("audit_skip_form")
            skips = []
            for line in text.splitlines():
                skip = re.match(
                    r"^AUDIT_SKIP=%s reason=(\S+)$" % re.escape(phase), line
                )
                if skip:
                    skips.append(skip.group(1))
            if _skip_form_invalid(
                form, skips, result_cell.strip().startswith("gate-invalid:")
            ):
                tokens.add("rust-ci")
    # 63rd revision (A4(ii)): a successor BASE phase may not record while an
    # earlier BASE phase is still in `rerecord` form (p13 needs p12 final;
    # p14 needs p13 final).
    if phase in BASE_PHASES:
        prior_forms = {}
        for prior in ["p%d" % index for index in range(9, int(phase[1:]))]:
            prior_doc = _gate_document(prior)
            if prior_doc is not None:
                prior_forms[prior] = prior_doc.get("audit_skip_form")
        if _earlier_base_rerecord(phase, prior_forms):
            tokens.add("rust-ci")
    target_lists = entries.get("%s-target-lists" % phase)
    if phase == "p18":
        crate_tests = entries.get("p18-crate-tests")
        text = _artifact_text(crate_tests) or ""
        seen = {
            match.group(1)
            for match in re.finditer(r"(?m)^P18_LIST ([A-Za-z0-9_]+)=[1-9]\d*$", text)
        }
        if seen != TARGET_SETS["p18"] or not re.search(
            r"(?m)^P18_CRATE_TESTS=[1-9]\d*$", text
        ):
            tokens.add("target-lists")
    elif target_lists is not None and phase in TOKEN_PHASES:
        text = _artifact_text(target_lists) or ""
        seen = {
            match.group(1)
            for match in re.finditer(r"(?m)^P\d+_LIST ([A-Za-z0-9_]+)=[1-9]\d*$", text)
        }
        if seen != TARGET_SETS[phase]:
            tokens.add("target-lists")
        elif phase == "p14":
            # 57th revision (§p14 细节): recompute the golden sha lines and the
            # frozen negative control in addition to the target set.
            golden = set(
                match.group(1)
                for match in re.finditer(
                    r"(?m)^P14_GOLDEN ([A-Za-z0-9_]+)=\S+@sha256:[0-9a-f]{64}$", text
                )
            )
            if golden != TARGET_SETS["p14"]:
                tokens.add("target-lists")
            negative = entries.get("p14-obfuscation-negative")
            # The frozen control's markers live in the gate log while the id may
            # bind the cargo transcript; scan every artifact of the phase and
            # require the control to be recorded somewhere in the evidence set.
            combined = "\n".join(
                _artifact_text(pointer) or "" for pointer in entries.values()
            )
            if negative is None or not all(
                re.search(pattern, combined)
                for pattern in (
                    r"(?m)^P14_NEG_RC=86$",
                    r"(?m)^P14_NEG_MSG=ok$",
                    r"(?m)^P14_NEG_LIST=1$",
                    r"obfuscation-reject: fail-closed negative test "
                    r"\(ai-asset-obfuscate has no Rust implementation\)",
                )
            ):
                tokens.add("target-lists")
    manifest = entries.get("%s-fixtures-manifest" % phase)
    if manifest is not None and phase in TOKEN_PHASES:
        text = _artifact_text(manifest) or ""
        if not _manifest_markers_ok(phase, text):
            tokens.add("fixtures-manifest")
    feature_gating = entries.get("%s-feature-gating" % phase)
    if feature_gating is not None and phase in TOKEN_PHASES:
        text = _artifact_text(feature_gating) or ""
        if not _feature_gate_ok(phase, text):
            tokens.add("feature-gating")
    if phase in ("p12", "p13", "p14", "p15", "p17", "p18", "p19", "p20"):
        tokens.update(_segment_errors(document))
    # 67th revision (§Goal D): the commit-set window now covers p12-p20.
    if phase in COMMIT_SET_PHASES:
        tokens.update(_commit_set_errors(phase, document))
    return tokens


def evidence_state_errors(phase, status, result_cell):
    """R55-5(ii): BASE coverage + recomputed invalidity set vs the row.

    Returns errors and the (missing, tokens) recompute for the caller.
    """
    errors = []
    base = set(base_ids(phase))
    document = _gate_document(phase)
    head_ids = set()
    if document is not None:
        head_ids = {
            str(entry.get("id"))
            for entry in document.get("acceptance", [])
            if isinstance(entry, dict)
        }
    missing = sorted(base - head_ids) if base else []
    tokens = sorted(_tokens_for_phase(phase, status, result_cell)) if document is not None else []
    reason = result_cell.strip()
    evidenced = reason.startswith("gate-invalid:")
    # 67th revision: an audited phase without a recorded gate is a visible skip
    # (the audit surface), never a "missing base ids" violation.
    if document is None:
        return errors
    if status == "done" and evidenced:
        errors.append(
            "phase %s is done while 验证结果 still carries the gate-invalid: prefix (R55-6)" % phase
        )
        return errors
    if status == "done" and (missing or tokens):
        errors.append(
            "phase %s is done but its committed gate is invalid (missing=%s tokens=%s); "
            "the row must be in_progress with a gate-invalid: prefix (R55-6)"
            % (phase, ",".join(missing) or "-", ",".join(tokens) or "-")
        )
        return errors
    if status != "in_progress":
        return errors
    if missing:
        match = GATE_INVALID_RE.match(reason)
        if match is None:
            errors.append(
                "phase %s is in_progress with an invalid committed gate (missing=%s) but "
                "carries no 'gate-invalid: acceptance <k>/<n> missing <ids>; closing <t>' "
                "prefix (R55-6)" % (phase, ",".join(missing))
            )
            return errors
        count, total, listed_text, _closing = match.groups()
        listed = sorted(item for item in listed_text.split(",") if item)
        if int(total) != len(base) or int(count) != len(base) - len(missing) or listed != missing:
            errors.append(
                "phase %s: gate-invalid acceptance %s/%s missing %s does not match the "
                "recomputed %d/%d missing %s (R55-6)"
                % (phase, count, total, listed_text, len(base) - len(missing), len(base), ",".join(missing))
            )
        return errors
    if not tokens:
        if evidenced:
            errors.append(
                "phase %s carries a gate-invalid: prefix but the recomputed invalidity set is "
                "empty (R55-6)" % phase
            )
        return errors
    match = GATE_INVALID_EVIDENCE_RE.match(reason)
    if match is None:
        errors.append(
            "phase %s is in_progress with an invalid committed gate (tokens=%s) but carries "
            "no 'gate-invalid: evidence <token,...>; closing <t>' prefix (R55-6)"
            % (phase, ",".join(tokens))
        )
        return errors
    listed_text, _closing = match.groups()
    listed = sorted(item for item in listed_text.split(",") if item)
    unknown = [item for item in listed if item not in EVIDENCE_TOKENS]
    if unknown:
        errors.append(
            "phase %s: unknown gate-invalid token(s) %s (closed set: %s)"
            % (phase, ",".join(unknown), ",".join(sorted(EVIDENCE_TOKENS)))
        )
    elif listed != tokens:
        errors.append(
            "phase %s: gate-invalid token list %s != recomputed %s (R55-6)"
            % (phase, ",".join(listed), ",".join(tokens))
        )
    return errors


def split_row(line):
    text = line.strip()
    if not text.startswith("|"):
        return None
    text = text[1:]
    if text.endswith("|"):
        text = text[:-1]
    return [cell.strip() for cell in text.split("|")]


def phases_section(text):
    lines = text.splitlines()
    start = None
    for index, line in enumerate(lines):
        if line.strip() == "## Phases":
            start = index + 1
            break
    if start is None:
        return None
    section = []
    for line in lines[start:]:
        if line.startswith("## "):
            break
        section.append(line)
    return section


def phase_stage_lines(text, phase):
    """The lines of the `### pN ...` stage section (67th board self-consistency)."""
    lines = text.splitlines()
    collected = []
    active = False
    for line in lines:
        stripped = line.strip()
        if stripped.startswith("### "):
            active = bool(re.match(r"^###\s+%s\b" % re.escape(phase), stripped))
            continue
        if stripped.startswith("## ") and not stripped.startswith("### "):
            active = False
            continue
        if active:
            collected.append(line)
    return collected


# 67th revision (§Acceptance quality gate): a phase row that still points at a
# `gate-invalid` clearing action while no row carries the prefix is stale.
STALE_GATE_INVALID_RE = re.compile(r"待[^|]{0,120}gate-invalid[^|]{0,60}清偿")
STAGE_IN_PROGRESS_RE = re.compile(r"\|\s*`?in_progress`?\s*\|")


def load_open_ids(not_proven_dir, phase):
    path = pathlib.Path(not_proven_dir) / ("not-proven-%s.json" % phase)
    if not path.is_file():
        return None, "blocked phase %s has no %s" % (phase, path)
    try:
        document = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        return None, "cannot parse %s: %s" % (path, exc)
    if not isinstance(document, dict) or not isinstance(document.get("items"), list):
        return None, "%s is not a not-proven object with items[]" % path
    return {
        item.get("id")
        for item in document["items"]
        if isinstance(item, dict) and item.get("status") == "open" and item.get("id")
    }, None


def load_blocking_ids(not_proven_dir, phase):
    """Open items that block `done` (PLAN.md §Goal 12th revision).

    local/hardware/never open items always block. An open phase promise blocks
    only when its close_by_phase is not in the future (> pN).
    """
    path = pathlib.Path(not_proven_dir) / ("not-proven-%s.json" % phase)
    if not path.is_file():
        return "blocked phase %s has no %s" % (phase, path)
    try:
        document = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        return "cannot parse %s: %s" % (path, exc)
    if not isinstance(document, dict) or not isinstance(document.get("items"), list):
        return "%s is not a not-proven object with items[]" % path
    current = int(phase[1:])
    blocking = set()
    for item in document["items"]:
        if not isinstance(item, dict) or item.get("status") != "open" or not item.get("id"):
            continue
        kind = item.get("closeable_by")
        if kind in ("local", "hardware", "never"):
            blocking.add(item["id"])
        elif kind == "phase":
            target = item.get("close_by_phase")
            try:
                future = int(str(target)[1:]) > current
            except (TypeError, ValueError):
                future = False
            if not future:
                blocking.add(item["id"])
    return blocking


def board_next_line(text):
    """Board-level Next (a `- Next：…` bullet outside the Phases table)."""
    for line in text.splitlines():
        if line.lstrip().startswith("|"):
            continue
        match = BOARD_NEXT_RE.match(line)
        if match:
            return match.group(1).strip()
    return None


def cross_phase_blocking_ids(not_proven_dir, phase):
    """A34.3d(iii) / R38-5: open promises whose closing phase is `phase`.

    `close_by_phase` names the phase that must close the promise, so a done row
    is blocked by every *other* not-proven file carrying an open item with
    `close_by_phase == phase`. Only canonical `not-proven-pN.json` names count;
    look-alike copies stay invisible (same rule as the run-terminal collector).
    """
    root = pathlib.Path(not_proven_dir)
    blocking = set()
    errors = []
    for path in sorted(root.glob("not-proven-p*.json")):
        if not PHASE_FILE_RE.match(path.name):
            continue
        try:
            document = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError) as exc:
            errors.append("cannot parse %s: %s" % (path, exc))
            continue
        if not isinstance(document, dict) or not isinstance(document.get("items"), list):
            errors.append("%s is not a not-proven object with items[]" % path)
            continue
        for item in document["items"]:
            if not isinstance(item, dict) or item.get("status") != "open":
                continue
            if item.get("closeable_by") != "phase" or not item.get("id"):
                continue
            if str(item.get("close_by_phase")) == phase:
                blocking.add(item["id"])
    return blocking, errors


def check_gate_mirror(phase, commit_cell):
    """A9 (19th revision): PROGRESS.commit_sha mirrors out/gate-pN.json.commits[].

    The cell may carry annotations, but its sha-like tokens must be exactly the
    gate's commit list in the same (time) order.
    """
    path = pathlib.Path("out") / ("gate-%s.json" % phase)
    if not path.is_file():
        return []
    try:
        document = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        return ["%s cannot be parsed for the commit_sha mirror: %s" % (path, exc)]
    commits = document.get("commits")
    if not isinstance(commits, list) or not commits:
        return ["%s has no commits[] to mirror" % path]
    tokens = re.findall(r"(?<![0-9a-f])[0-9a-f]{7,40}(?![0-9a-f])", commit_cell)
    if len(tokens) != len(commits):
        return [
            "phase %s commit_sha cell lists %d sha token(s) but %s.commits[] has %d"
            % (phase, len(tokens), path, len(commits))
        ]
    errors = []
    for index, (token, sha) in enumerate(zip(tokens, commits)):
        if not (str(sha).startswith(token) or token.startswith(str(sha))):
            errors.append(
                "phase %s commit_sha[%d] %s does not mirror %s.commits[%d]=%s"
                % (phase, index, token, path, index, sha)
            )
    return errors


def validate(text, not_proven_dir=None, strict_gate=False):
    errors = []
    section = phases_section(text)
    if section is None:
        return ["missing `## Phases` section"]

    rows = []
    header = None
    for line in section:
        cells = split_row(line)
        if cells is None:
            continue
        if header is None:
            if cells and cells[0] == "Phase":
                header = cells
            continue
        if all(SEPARATOR_RE.match(cell) for cell in cells if cell):
            continue
        if cells:
            rows.append(cells)

    if header is None:
        return ["missing `## Phases` table header row"]
    if header != COLUMNS:
        errors.append("header mismatch: expected %r, got %r" % (COLUMNS, header))

    if not rows:
        errors.append("`## Phases` table has no data rows")

    # PLAN §Phases (57th revision): an unattributed product commit in a tail
    # window fails closed into the unique delivery slot, or the lowest-numbered
    # non-done phase when no slot exists.
    global _COMMIT_SET_TARGET
    _COMMIT_SET_TARGET = None
    delivery = [
        cells
        for cells in rows
        if len(cells) == len(COLUMNS)
        and cells[3].strip().strip("`").strip() == "in_progress"
        and not cells[4].strip().startswith("gate-invalid:")
    ]
    if len(delivery) == 1:
        _COMMIT_SET_TARGET = delivery[0][0].strip("` ")
    elif rows:
        open_rows = [
            cells[0].strip("` ")
            for cells in rows
            if len(cells) == len(COLUMNS)
            and cells[3].strip().strip("`").strip() != "done"
            and PHASE_RE.match(cells[0].strip("` "))
            # R58 (P09): only phases whose commit-set is machine-checked can
            # receive an unattributed product commit; p0 has no such check.
            and cells[0].strip("` ") in COMMIT_SET_PHASES
        ]
        if open_rows:
            _COMMIT_SET_TARGET = min(open_rows, key=lambda item: int(item[1:]))

    seen = {}
    in_progress = []
    gate_invalid_rows = []
    for cells in rows:
        if len(cells) != len(COLUMNS):
            errors.append("row has %d cells, expected %d: %r" % (len(cells), len(COLUMNS), cells))
            continue
        phase = cells[0].strip("` ")
        if not PHASE_RE.match(phase):
            errors.append("invalid phase id %r" % cells[0])
            continue
        if phase in seen:
            errors.append("duplicate phase row %r" % phase)
        seen[phase] = cells

        status = cells[3].strip().strip("`").strip()
        result_cell = cells[4].strip()
        errors.extend(progress_summary_errors(phase, result_cell))
        gate_invalid = result_cell.startswith("gate-invalid:")
        if status not in STATUSES:
            errors.append(
                "phase %s has status %r; allowed: %s (single spelling; removed is illegal)"
                % (phase, cells[3], "|".join(sorted(STATUSES)))
            )
        elif status in IN_PROGRESS:
            if gate_invalid:
                gate_invalid_rows.append(phase)
            else:
                in_progress.append(phase)
        if status == "done" and gate_invalid:
            errors.append(
                "phase %s is done while 验证结果 still carries the gate-invalid: prefix (R42-(xi))"
                % phase
            )
        if strict_gate:
            errors.extend(gate_evidence_errors(phase, status, result_cell))
            errors.extend(evidence_state_errors(phase, status, result_cell))

        commit_cell = cells[5].strip()
        if commit_cell and commit_cell != "-":
            errors.extend(check_gate_mirror(phase, commit_cell))

        if not_proven_dir is not None:
            next_cell = cells[9]
            if status == "blocked":
                open_ids, load_error = load_open_ids(not_proven_dir, phase)
                if load_error:
                    errors.append(load_error)
                    continue
                mentioned = set(OPEN_ID_RE.findall(next_cell))
                missing = sorted(open_ids - mentioned)
                extra = sorted(mentioned - open_ids)
                if missing:
                    errors.append(
                        "phase %s Next is missing open not-proven id(s): %s"
                        % (phase, ", ".join(missing))
                    )
                if extra:
                    errors.append(
                        "phase %s Next mentions id(s) that are not open in not-proven: %s"
                        % (phase, ", ".join(extra))
                    )
            elif status == "done":
                blocking = load_blocking_ids(not_proven_dir, phase)
                cross, cross_errors = cross_phase_blocking_ids(not_proven_dir, phase)
                errors.extend(cross_errors)
                if isinstance(blocking, str):
                    errors.append(blocking)
                else:
                    blocking = set(blocking) | cross
                    if blocking:
                        errors.append(
                            "phase %s is done but not-proven still has blocking open item(s): %s"
                            % (phase, ", ".join(sorted(blocking)))
                        )

    if len(in_progress) > 1:
        errors.append("more than one in_progress phase: %s" % ", ".join(in_progress))

    if not_proven_dir is not None:
        # R42-(vi): a done row must not hide a verified rollback behind "-".
        for phase, cells in seen.items():
            if cells[3].strip().strip("`").strip() != "done":
                continue
            gate_path = pathlib.Path(not_proven_dir) / ("gate-%s.json" % phase)
            if not gate_path.is_file():
                continue
            try:
                gate_doc = json.loads(gate_path.read_text(encoding="utf-8"))
            except (OSError, ValueError):
                continue
            if gate_doc.get("rollback_verified") is True and cells[6].strip() in ("", "-"):
                errors.append(
                    "phase %s is done with rollback_verified '-' but %s says true (R42-(vi))"
                    % (phase, gate_path)
                )

    # PLAN §Goal (57th revision): single-value Next. TARGET = first of
    # blocked > gate-invalid > in_progress > pending (numbered ascending within
    # a tier). The first phase named in the board-level Next must equal TARGET;
    # a blocked row removes the requirement to name gate-invalid phases.
    tiers = [
        [
            phase
            for phase, cells in seen.items()
            if cells[3].strip().strip("`").strip() == "blocked"
        ],
        list(gate_invalid_rows),
        list(in_progress),
        [
            phase
            for phase, cells in seen.items()
            if cells[3].strip().strip("`").strip() == "pending"
        ],
    ]
    target = None
    for tier in tiers:
        if tier:
            target = min(tier, key=lambda item: int(item[1:]))
            break
    if target is not None:
        next_text = board_next_line(text)
        named = re.findall(r"\bp\d+\b", next_text or "")
        if next_text is None:
            errors.append("board-level Next is missing while TARGET is %s (R57-6)" % target)
        elif not named:
            errors.append(
                "board-level Next names no phase; TARGET is %s (R57-6): %r"
                % (target, next_text[:120])
            )
        elif named[0] != target:
            errors.append(
                "board-level Next's first named phase %s != TARGET %s (R57-6): %r"
                % (named[0], target, next_text[:120])
            )

    # R58 P04: an in_progress row's inline Next must name the clearing action
    # and start with the same TARGET; "无/已清偿/完成/done" is not acceptable.
    for phase, cells in seen.items():
        status = cells[3].strip().strip("`").strip()
        if status != "in_progress":
            continue
        inline = cells[9].strip()
        if re.search(r"无|已清偿|完成|\bdone\b", inline):
            errors.append(
                "phase %s is in_progress but its inline Next is %r; it must name "
                "the clearing action (R58 P04)" % (phase, inline[:80])
            )
            continue
        inline_named = re.findall(r"\bp\d+\b", inline)
        if target is not None and (not inline_named or inline_named[0] != target):
            errors.append(
                "phase %s inline Next's first named phase %s != TARGET %s (R58 P04): %r"
                % (phase, inline_named[0] if inline_named else "<none>", target, inline[:120])
            )

    # 67th revision (§Acceptance quality gate): board self-consistency.
    # (i) a `done` phase's stage table must not keep an in_progress row;
    # (ii) with no `gate-invalid:` row, no done/pending row may still say the
    # clearing action is pending.
    for phase, cells in seen.items():
        status = cells[3].strip().strip("`").strip()
        if status == "done" and any(
            STAGE_IN_PROGRESS_RE.search(line)
            for line in phase_stage_lines(text, phase)
        ):
            errors.append(
                "phase %s is done but its `### %s` stage table still has an "
                "in_progress row (67th board self-consistency)" % (phase, phase)
            )
    if not gate_invalid_rows:
        for phase, cells in seen.items():
            status = cells[3].strip().strip("`").strip()
            if status not in ("done", "pending"):
                continue
            for label, value in (("验证结果", cells[4]), ("Next", cells[9] if len(cells) > 9 else "")):
                if STALE_GATE_INVALID_RE.search(value):
                    errors.append(
                        "phase %s %s still waits for a `gate-invalid` clearing "
                        "action but no row carries the prefix (67th board "
                        "self-consistency): %r" % (phase, label, value[:120])
                    )

    missing = sorted(EXPECTED_PHASES - set(seen), key=lambda item: int(item[1:]))
    extra = sorted(set(seen) - EXPECTED_PHASES)
    if missing:
        errors.append("missing phase row(s): %s" % ", ".join(missing))
    if extra:
        errors.append("unexpected phase row(s): %s" % ", ".join(extra))
    if strict_gate:
        try:
            plan_text = pathlib.Path("PLAN.md").read_text(encoding="utf-8")
        except OSError:
            errors.append("§p0 (v): cannot read PLAN.md for the HARNESS_FILES check (N09)")
        else:
            errors.extend(harness_files_errors(plan_text))
    return errors


def run_selftest():
    tempdir = pathlib.Path(tempfile.mkdtemp(prefix=".progress-schema-selftest-"))
    (tempdir / "not-proven-p0.json").write_text(
        json.dumps(
            {
                "phase": "p0",
                "items": [
                    {"id": "p0-b1", "phase": "p0", "status": "open", "closeable_by": "local"}
                ],
            }
        ),
        encoding="utf-8",
    )
    (tempdir / "not-proven-p5.json").write_text(
        json.dumps({"phase": "p5", "items": []}),
        encoding="utf-8",
    )

    good_header = "| " + " | ".join(COLUMNS) + " |"
    divider = "|" + "|".join(["---"] * len(COLUMNS)) + "|"

    def board(
        override_status=None,
        drop=None,
        duplicate=False,
        extra_row=None,
        two_progress=False,
        next_cell=None,
        blocked_phase="p0",
        blocked_id=None,
        board_next=None,
        result_cell=None,
        rollback_verified="-",
        gate_invalid_rows=(),
        inline_next=None,
        inline_next_map=None,
    ):
        default_id = blocked_id or ("p0-b1" if blocked_phase == "p0" else "p11-c1")
        board_next_value = board_next if board_next is not None else blocked_phase
        lines = [
            "# board",
            "",
            "- Next：%s" % board_next_value,
            "",
            "## Phases",
            "",
            good_header,
            divider,
        ]
        for index in range(23):
            phase = "p%d" % index
            if phase == drop:
                continue
            status = "pending"
            if phase == blocked_phase:
                status = "blocked"
            if override_status and phase == override_status[0]:
                status = override_status[1]
            if two_progress and phase in ("p1", "p2"):
                status = "in_progress"
            if phase in gate_invalid_rows:
                status = "in_progress"
            next_value = "-"
            if phase == blocked_phase:
                next_value = next_cell if next_cell is not None else "HUMAN_REQUIRED %s" % default_id
            if phase in gate_invalid_rows:
                next_value = (
                    inline_next
                    if inline_next is not None
                    else "%s 重记" % board_next_value
                )
            if inline_next_map and phase in inline_next_map:
                next_value = inline_next_map[phase]
            row_result = ""
            if phase in gate_invalid_rows:
                row_result = "gate-invalid: selftest gap"
            if result_cell is not None and override_status and phase == override_status[0]:
                row_result = result_cell
            row = [phase, "name", "W0", status, row_result, "-", rollback_verified, "-", "-", next_value]
            lines.append("| " + " | ".join(row) + " |")
            if duplicate and phase == "p3":
                lines.append("| " + " | ".join(row) + " |")
        if extra_row:
            lines.append(extra_row)
        return "\n".join(lines) + "\n"

    valid = [("canonical board", board())]
    valid.append(
        ("multiple gate-invalid in_progress rows", board(
            gate_invalid_rows=("p0", "p1"), board_next="p0"
        ))
    )
    valid.append(
        ("done row inline Next may be 无", board(
            override_status=("p5", "done"), inline_next_map={"p5": "无"}
        ))
    )
    invalid = [
        ("missing column", board().replace("| skip_baseline |", "| baseline |")),
        ("status outside enum", board(override_status=("p5", "doing"))),
        ("hyphen spelling", board(override_status=("p5", "in-progress"))),
        ("removed status", board(override_status=("p5", "removed"))),
        ("free-text status", board(override_status=("p5", "in_progress (批 2)"))),
        ("two in_progress rows", board(two_progress=True)),
        ("duplicate phase row", board(duplicate=True)),
        ("missing phase row", board(drop="p12")),
        (
            "missing phases section",
            "# board\n\n| Phase | 名称 |\n|---|---|\n| p0 | x |\n",
        ),
        ("blocked Next missing open id", board(next_cell="HUMAN_REQUIRED")),
        ("blocked Next has a foreign id", board(next_cell="p0-b1 p0-b9")),
        ("done row carries gate-invalid prefix", board(
            override_status=("p0", "done"), result_cell="gate-invalid: leftover"
        )),
        ("gate-invalid phase not named in Next", board(
            gate_invalid_rows=("p0",), board_next="p12"
        )),
        ("done row hides verified rollback behind '-'", board(
            override_status=("p0", "done"), rollback_verified="-"
        )),
        ("in_progress inline Next says 已清偿", board(
            gate_invalid_rows=("p0",), board_next="p0", inline_next="无（已清偿）"
        )),
        ("in_progress inline Next names another phase", board(
            gate_invalid_rows=("p0",), board_next="p0", inline_next="p12 重记"
        )),
        # 67th revision board self-consistency counterexamples.
        (
            "done phase stage table keeps in_progress",
            board(override_status=("p5", "done"))
            + "\n### p5 stages\n\n| # | Stage | 状态 | 证据 | Next |\n"
            "|---|---|---|---|---|\n| 1 | x | in_progress | - | - |\n",
        ),
        (
            "stale gate-invalid clearing text without prefix",
            board(inline_next_map={"p15": "待 p12 的 gate-invalid 清偿后开工"}),
        ),
    ]

    failures = 0
    for name, text in valid:
        errors = validate(text, str(tempdir))
        if errors:
            failures += 1
            print("[FAIL] selftest %r should pass: %s" % (name, "; ".join(errors)), file=sys.stderr)
        else:
            print("[OK] selftest %r accepted" % name)
    for name, text in invalid:
        if not validate(text, str(tempdir)):
            failures += 1
            print("[FAIL] selftest %r should be rejected" % name, file=sys.stderr)
        else:
            print("[OK] selftest %r rejected" % name)

    # A done row with an open local not-proven item must fail.
    done_text = board(override_status=("p0", "done"), rollback_verified="yes")
    if not validate(done_text, str(tempdir)):
        failures += 1
        print("[FAIL] selftest 'done with open item' should be rejected", file=sys.stderr)
    else:
        print("[OK] selftest 'done with open item' rejected")

    # A done row with an open phase promise owned by a later phase must pass.
    # (R57: the board-level Next must name the single TARGET phase, which is p1
    # once p0 is done and every later phase is still pending.)
    done_text = board(
        override_status=("p0", "done"), rollback_verified="yes", board_next="p1"
    )
    promise_dir = pathlib.Path(tempfile.mkdtemp(prefix=".progress-schema-promise-"))
    (promise_dir / "not-proven-p0.json").write_text(
        json.dumps(
            {
                "phase": "p0",
                "items": [
                    {
                        "id": "p0-b6",
                        "phase": "p0",
                        "status": "open",
                        "closeable_by": "phase",
                        "close_by_phase": "p7",
                        "owner": "motor-conductor",
                    }
                ],
            }
        ),
        encoding="utf-8",
    )
    if validate(done_text, str(promise_dir)):
        failures += 1
        print("[FAIL] selftest 'done with future phase promise' should be accepted", file=sys.stderr)
    else:
        print("[OK] selftest 'done with future phase promise' accepted")
    for path in promise_dir.glob("*"):
        path.unlink()
    promise_dir.rmdir()

    # A34.3d c-style ids (e.g. p11-c1) must be recognised in the blocked Next cell.
    (tempdir / "not-proven-p0.json").write_text(
        json.dumps(
            {
                "phase": "p0",
                "items": [
                    {
                        "id": "p0-c1",
                        "phase": "p0",
                        "status": "open",
                        "closeable_by": "local",
                        "close_by_phase": None,
                        "owner": None,
                    }
                ],
            }
        ),
        encoding="utf-8",
    )
    if validate(board(next_cell="HUMAN_REQUIRED p0-c1"), str(tempdir)):
        failures += 1
        print("[FAIL] selftest 'blocked Next with c-style id' should pass", file=sys.stderr)
    else:
        print("[OK] selftest 'blocked Next with c-style id' accepted")
    if not validate(board(next_cell="HUMAN_REQUIRED p0-b1"), str(tempdir)):
        failures += 1
        print("[FAIL] selftest 'blocked Next missing c-style id' should be rejected", file=sys.stderr)
    else:
        print("[OK] selftest 'blocked Next missing c-style id' rejected")

    # R38-5: an open promise owned by another phase blocks `done` when its
    # close_by_phase equals this phase (cross-file blocking set).
    cross_dir = pathlib.Path(tempfile.mkdtemp(prefix=".progress-schema-cross-"))
    (cross_dir / "not-proven-p0.json").write_text(
        json.dumps(
            {
                "phase": "p0",
                "items": [
                    {"id": "p0-b1", "phase": "p0", "status": "open", "closeable_by": "local"}
                ],
            }
        ),
        encoding="utf-8",
    )
    (cross_dir / "not-proven-p8.json").write_text(
        json.dumps({"phase": "p8", "items": []}), encoding="utf-8"
    )
    (cross_dir / "not-proven-p11.json").write_text(
        json.dumps(
            {
                "phase": "p11",
                "items": [
                    {
                        "id": "p11-c1",
                        "phase": "p11",
                        "status": "open",
                        "closeable_by": "phase",
                        "close_by_phase": "p8",
                        "owner": "motor-controller",
                    }
                ],
            }
        ),
        encoding="utf-8",
    )
    done_p8 = board(override_status=("p8", "done"), rollback_verified="yes")
    if not validate(done_p8, str(cross_dir)):
        failures += 1
        print(
            "[FAIL] selftest 'p8 done + p11-c1 open (close_by_phase=p8)' should be rejected",
            file=sys.stderr,
        )
    else:
        print("[OK] selftest 'p8 done + p11-c1 open (close_by_phase=p8)' rejected")
    (cross_dir / "not-proven-p11.json").write_text(
        json.dumps(
            {
                "phase": "p11",
                "items": [
                    {
                        "id": "p11-c1",
                        "phase": "p11",
                        "status": "open",
                        "closeable_by": "phase",
                        "close_by_phase": "p11",
                        "owner": "motor-controller",
                    }
                ],
            }
        ),
        encoding="utf-8",
    )
    if validate(done_p8, str(cross_dir)):
        failures += 1
        print(
            "[FAIL] selftest 'p8 done + p11-c1 open (close_by_phase=p11)' should be accepted",
            file=sys.stderr,
        )
    else:
        print("[OK] selftest 'p8 done + p11-c1 open (close_by_phase=p11)' accepted")
    for path in cross_dir.glob("*"):
        path.unlink()
    cross_dir.rmdir()

    # R38-10: while p11 is blocked (and unlockable), Next must name p11, not p9.
    priority_dir = pathlib.Path(tempfile.mkdtemp(prefix=".progress-schema-priority-"))
    (priority_dir / "not-proven-p0.json").write_text(
        json.dumps({"phase": "p0", "items": []}), encoding="utf-8"
    )
    (priority_dir / "not-proven-p11.json").write_text(
        json.dumps(
            {
                "phase": "p11",
                "items": [
                    {
                        "id": "p11-c1",
                        "phase": "p11",
                        "status": "open",
                        "closeable_by": "phase",
                        "close_by_phase": "p11",
                        "owner": "motor-controller",
                    }
                ],
            }
        ),
        encoding="utf-8",
    )
    if not validate(
        board(
            blocked_phase="p11",
            next_cell="HUMAN_REQUIRED p11-c1",
            board_next="p9 batch 2",
        ),
        str(priority_dir),
    ):
        failures += 1
        print(
            "[FAIL] selftest 'p11 unlockable + board Next points p9' should be rejected",
            file=sys.stderr,
        )
    else:
        print("[OK] selftest 'p11 unlockable + board Next points p9' rejected")
    if validate(
        board(
            blocked_phase="p11",
            next_cell="HUMAN_REQUIRED p11-c1",
            board_next="p11 closing (not-proven check + resolution-audit)",
        ),
        str(priority_dir),
    ):
        failures += 1
        print(
            "[FAIL] selftest 'p11 unlockable + board Next points p11' should be accepted",
            file=sys.stderr,
        )
    else:
        print("[OK] selftest 'p11 unlockable + board Next points p11' accepted")
    for path in priority_dir.glob("*"):
        path.unlink()
    priority_dir.rmdir()

    # R45-16(iii): tracked gate tree state, done-record and gate-invalid reason.
    base_p11 = list(base_ids("p11"))
    if not base_p11:
        failures += 1
        print("[FAIL] selftest dependency: no BASE map for p11", file=sys.stderr)
    else:
        fixture = tempdir / "gate-repo"
        (fixture / "out").mkdir(parents=True)
        # 67th revision: p9-p20 are WRAPPER_PHASES, so the fixture must carry a
        # tracked wrapper whose `--selftest` is executed by the harness.
        (fixture / "scripts").mkdir()
        (fixture / "scripts" / "p11_gate.sh").write_text(
            "#!/bin/bash\nexit 0\n", encoding="utf-8"
        )
        (fixture / "scripts" / "acceptance_selftest.sh").write_text(
            "bash scripts/p11_gate.sh --selftest\n", encoding="utf-8"
        )
        gate_doc = {
            "schema": 3,
            "phase": "p11",
            "gate_exit": 0,
            "rollback_verified": False,
            "acceptance": [
                {
                    "id": identifier,
                    "evidence": (
                        "artifact:out/p11-rust-ci.attempt1.log@sha256:" + "0" * 64
                        if identifier.endswith("-rust-ci")
                        else "artifact:out/p11-closing-a.attempt1.log@sha256:" + "0" * 64
                    ),
                }
                for identifier in sorted(base_p11)
            ],
        }
        (fixture / "out" / "gate-p11.json").write_text(json.dumps(gate_doc), encoding="utf-8")
        (fixture / "out" / "p11-closing-a.attempt1.log").write_text(
            "P11_CLOSING=ok\n", encoding="utf-8"
        )
        (fixture / "out" / "p11-rust-ci.attempt1.log").write_text(
            "[OK] rust_ci.sh completed\nAUDIT_SUMMARY phases=6 errors=0 skipped=1\n",
            encoding="utf-8",
        )
        (fixture / "out" / "not-proven-p11.json").write_text(
            json.dumps({"phase": "p11", "items": []}), encoding="utf-8"
        )
        (fixture / "out" / "not-proven-p0.json").write_text(
            json.dumps(
                {
                    "phase": "p0",
                    "items": [
                        {
                            "id": "p0-b1",
                            "phase": "p0",
                            "status": "open",
                            "closeable_by": "local",
                        }
                    ],
                }
            ),
            encoding="utf-8",
        )
        strict_board = board(override_status=("p11", "done"))
        (fixture / "PROGRESS.md").write_text(strict_board, encoding="utf-8")

        def fixture_git(*args):
            environment = dict(os.environ)
            environment.update(
                {
                    "GIT_AUTHOR_NAME": "selftest",
                    "GIT_AUTHOR_EMAIL": "selftest@example.com",
                    "GIT_COMMITTER_NAME": "selftest",
                    "GIT_COMMITTER_EMAIL": "selftest@example.com",
                }
            )
            return subprocess.run(
                ["git", "-C", str(fixture)] + list(args),
                capture_output=True,
                text=True,
                env=environment,
            )

        fixture_git("init", "-q", ".")
        fixture_git("add", "-A")
        fixture_git("commit", "-qm", "gate fixture")

        previous_root = os.environ.get("PROGRESS_ROOT")
        os.environ["PROGRESS_ROOT"] = str(fixture)
        try:
            if validate(strict_board, str(fixture / "out"), strict_gate=True):
                failures += 1
                print(
                    "[FAIL] selftest 'tracked gate evidence (strict)' should be accepted",
                    file=sys.stderr,
                )
            else:
                print("[OK] selftest 'tracked gate evidence (strict)' accepted")

            moved = tempdir / "gate-repo-moved"
            shutil.copytree(fixture, moved)
            (moved / "out" / "gate-p11.json").unlink()
            os.environ["PROGRESS_ROOT"] = str(moved)
            if not validate(strict_board, str(moved / "out"), strict_gate=True):
                failures += 1
                print(
                    "[FAIL] selftest 'tracked gate moved out of the worktree' should be rejected",
                    file=sys.stderr,
                )
            else:
                print("[OK] selftest 'tracked gate moved out of the worktree' rejected")

            missing = tempdir / "gate-repo-missing"
            shutil.copytree(fixture, missing)
            os.environ["PROGRESS_ROOT"] = str(missing)
            subprocess.run(
                ["git", "-C", str(missing), "rm", "-q", "out/gate-p11.json"],
                capture_output=True,
                text=True,
                env={
                    **os.environ,
                    "GIT_AUTHOR_NAME": "selftest",
                    "GIT_AUTHOR_EMAIL": "selftest@example.com",
                    "GIT_COMMITTER_NAME": "selftest",
                    "GIT_COMMITTER_EMAIL": "selftest@example.com",
                },
            )
            subprocess.run(
                ["git", "-C", str(missing), "commit", "-qm", "drop gate"],
                capture_output=True,
                text=True,
                env={
                    **os.environ,
                    "GIT_AUTHOR_NAME": "selftest",
                    "GIT_AUTHOR_EMAIL": "selftest@example.com",
                    "GIT_COMMITTER_NAME": "selftest",
                    "GIT_COMMITTER_EMAIL": "selftest@example.com",
                },
            )
            if not validate(strict_board, str(missing / "out"), strict_gate=True):
                failures += 1
                print(
                    "[FAIL] selftest 'done phase without a committed gate' should be rejected",
                    file=sys.stderr,
                )
            else:
                print("[OK] selftest 'done phase without a committed gate' rejected")

            os.environ["PROGRESS_ROOT"] = str(fixture)
            bad_reason = "gate-invalid: acceptance 9/10 missing p11-rust-ci; closing artifact"
            invalid_reason_board = board(
                override_status=("p11", "in_progress"), result_cell=bad_reason
            )
            if not validate(invalid_reason_board, str(fixture / "out"), strict_gate=True):
                failures += 1
                print(
                    "[FAIL] selftest 'gate-invalid reason mismatches the committed gate' "
                    "should be rejected",
                    file=sys.stderr,
                )
            else:
                print(
                    "[OK] selftest 'gate-invalid reason mismatches the committed gate' rejected"
                )
        finally:
            if previous_root is None:
                os.environ.pop("PROGRESS_ROOT", None)
            else:
                os.environ["PROGRESS_ROOT"] = previous_root

    # R55-5(ii)/R55-6: harness / gate-wrapper / token-set recompute.
    token_fixture = tempdir / "token-repo"
    (token_fixture / "out").mkdir(parents=True)
    (token_fixture / "scripts").mkdir()
    token_env = {
        "GIT_AUTHOR_NAME": "selftest",
        "GIT_AUTHOR_EMAIL": "selftest@example.com",
        "GIT_COMMITTER_NAME": "selftest",
        "GIT_COMMITTER_EMAIL": "selftest@example.com",
    }

    def token_git(*args):
        return subprocess.run(
            ["git", "-C", str(token_fixture)] + list(args),
            capture_output=True,
            text=True,
            env={**os.environ, **token_env},
        )

    token_git("init", "-q", ".")
    (token_fixture / "scripts" / "rust_ci.sh").write_text("one\n", encoding="utf-8")
    (token_fixture / "out" / "gate-p0.json").write_text(
        json.dumps({"phase": "p0", "gate_exit": 0, "rollback_verified": True,
                    "rollback_exit": 0, "commits": []}),
        encoding="utf-8",
    )
    token_git("add", "-A")
    token_git("commit", "-qm", "base")
    p0_base = token_git("rev-parse", "HEAD").stdout.strip()
    (token_fixture / "out" / "gate-p0.json").write_text(
        json.dumps({"phase": "p0", "gate_exit": 0, "rollback_verified": True,
                    "rollback_exit": 0, "commits": [p0_base]}),
        encoding="utf-8",
    )
    token_git("add", "-A")
    token_git("commit", "-qm", "gate record")
    p0_gate = token_git("rev-parse", "HEAD").stdout.strip()
    (token_fixture / "scripts" / "rust_ci.sh").write_text("two\n", encoding="utf-8")
    token_git("add", "-A")
    token_git("commit", "-qm", "harness fix-up")

    previous_root = os.environ.get("PROGRESS_ROOT")
    os.environ["PROGRESS_ROOT"] = str(token_fixture)
    try:
        harness_text = board(override_status=("p0", "done"), rollback_verified="yes")
        if not validate(harness_text, str(token_fixture / "out"), strict_gate=True):
            failures += 1
            print(
                "[FAIL] selftest 'harness changed but p0 stays done' should be rejected",
                file=sys.stderr,
            )
        else:
            print("[OK] selftest 'harness changed but p0 stays done' rejected")

        accepted_prefix = (
            "gate-invalid: evidence harness; closing artifact"
        )
        if validate(
            board(
                override_status=("p0", "in_progress"),
                result_cell=accepted_prefix,
                board_next="p0",
                rollback_verified="yes",
            ),
            str(token_fixture / "out"),
            strict_gate=True,
        ):
            failures += 1
            print(
                "[FAIL] selftest 'harness prefix on p0' should be accepted",
                file=sys.stderr,
            )
        else:
            print("[OK] selftest 'harness prefix on p0' accepted")

        if not validate(
            board(
                override_status=("p0", "in_progress"),
                result_cell=accepted_prefix,
                board_next="p12",
                rollback_verified="yes",
            ),
            str(token_fixture / "out"),
            strict_gate=True,
        ):
            failures += 1
            print(
                "[FAIL] selftest 'harness prefix with Next skipping p0' should be rejected",
                file=sys.stderr,
            )
        else:
            print("[OK] selftest 'harness prefix with Next skipping p0' rejected")

        if not validate(
            board(
                override_status=("p0", "in_progress"),
                result_cell="gate-invalid: evidence rust-ci; closing artifact",
                board_next="p0",
                rollback_verified="yes",
            ),
            str(token_fixture / "out"),
            strict_gate=True,
        ):
            failures += 1
            print(
                "[FAIL] selftest 'harness token set mismatch' should be rejected",
                file=sys.stderr,
            )
        else:
            print("[OK] selftest 'harness token set mismatch' rejected")

        # gate-wrapper: a recorded p12 gate without scripts/p12_gate.sh.
        base_p12 = sorted(base_ids("p12"))
        p12_tokens = (
            "commit-set,evidence-tree,feature-gating,fixtures-manifest,gate-wrapper,"
            "rollback,rust-ci,target-lists"
        )
        (token_fixture / "out" / "gate-p12.json").write_text(
            json.dumps(
                {
                    "phase": "p12",
                    "gate_exit": 0,
                    "rollback_verified": False,
                    "rollback_exit": 1,
                    "commits": [p0_gate],
                    "acceptance": [
                        {"id": identifier, "evidence": "artifact:out/none.log@sha256:" + "0" * 64}
                        for identifier in base_p12
                    ],
                }
            ),
            encoding="utf-8",
        )
        token_git("add", "-A")
        token_git("commit", "-qm", "p12 gate")
        gate_wrapper_board = board(
            blocked_phase="p12",
            override_status=("p12", "in_progress"),
            result_cell="gate-invalid: evidence %s; closing artifact" % p12_tokens,
            board_next="p12",
            next_cell="HUMAN_REQUIRED p12-c1",
            rollback_verified="yes",
        )
        gate_wrapper_errors = validate(
            gate_wrapper_board, str(token_fixture / "out"), strict_gate=True
        )
        if gate_wrapper_errors:
            failures += 1
            print(
                "[FAIL] selftest 'gate-wrapper token set' should be accepted: %s"
                % "; ".join(gate_wrapper_errors),
                file=sys.stderr,
            )
        else:
            print("[OK] selftest 'gate-wrapper token set' accepted")

        without_wrapper = p12_tokens.replace("gate-wrapper,", "")
        if not validate(
            board(
                blocked_phase="p12",
                override_status=("p12", "in_progress"),
                result_cell="gate-invalid: evidence %s; closing artifact" % without_wrapper,
                board_next="p12",
                next_cell="HUMAN_REQUIRED p12-c1",
                rollback_verified="yes",
            ),
            str(token_fixture / "out"),
            strict_gate=True,
        ):
            failures += 1
            print(
                "[FAIL] selftest 'missing scripts/p12_gate.sh without gate-wrapper' "
                "should be rejected",
                file=sys.stderr,
            )
        else:
            print(
                "[OK] selftest 'missing scripts/p12_gate.sh without gate-wrapper' rejected"
            )
    finally:
        if previous_root is None:
            os.environ.pop("PROGRESS_ROOT", None)
        else:
            os.environ["PROGRESS_ROOT"] = previous_root

    # R58 P01: p0 has no BASE closing pair, so its closing token is fixed to
    # `artifact` in both gate-invalid forms.
    for reason in (
        "gate-invalid: acceptance 11/12 missing p0-rust-ci; closing host",
        "gate-invalid: evidence harness; closing host",
    ):
        issues = gate_evidence_errors("p0", "in_progress", reason)
        if any("closing must be 'artifact'" in message for message in issues):
            print("[OK] selftest 'p0 closing host rejected' rejected")
        else:
            failures += 1
            print(
                "[FAIL] selftest 'p0 closing host' should be rejected: %r" % (issues,),
                file=sys.stderr,
            )

    # R58 P13-a/P20: p12 MODE and the p14 reject feature are mandatory.
    p12_manifest_ok = (
        "P12_BASELINE=d32f2583\nP12_MANIFEST_ANCESTOR=ok\n"
        "P12_MANIFEST_APPENDED=3\nP12_MANIFEST_MODE=refresh\n"
    )
    if _manifest_markers_ok("p12", p12_manifest_ok) and not _manifest_markers_ok(
        "p12", p12_manifest_ok.replace("P12_MANIFEST_MODE=refresh\n", "")
    ):
        print("[OK] selftest 'p12 manifest mode required' accepted")
    else:
        failures += 1
        print("[FAIL] selftest 'p12 manifest mode' rejected wrongly", file=sys.stderr)
    p14_features_ok = (
        "[OK] feature gate motor-router/obfuscation-sdk\n"
        "[OK] feature gate motor-router/obfuscation-reject\n"
    )
    if _feature_gate_ok("p14", p14_features_ok) and not _feature_gate_ok(
        "p14", p14_features_ok.replace(
            "[OK] feature gate motor-router/obfuscation-reject\n", ""
        )
    ):
        print("[OK] selftest 'p14 reject feature leg required' accepted")
    else:
        failures += 1
        print("[FAIL] selftest 'p14 reject feature leg' rejected wrongly", file=sys.stderr)

    # R58 P24: a gate's referenced log must be committed, present and unmodified.
    evidence_repo = pathlib.Path(tempfile.mkdtemp(prefix=".progress-schema-evidence-"))
    (evidence_repo / "out").mkdir()
    evidence_log = evidence_repo / "out" / "x.log"
    evidence_log.write_text("ok\n", encoding="utf-8")
    for command in (["init", "-q"], ["add", "out/x.log"]):
        subprocess.run(["git", "-C", str(evidence_repo)] + command, check=False)
    subprocess.run(
        [
            "git", "-C", str(evidence_repo), "-c", "user.email=selftest@example.com",
            "-c", "user.name=selftest", "commit", "-qm", "log",
        ],
        check=False,
    )
    evidence_doc = {
        "acceptance": [
            {"id": "x", "evidence": "artifact:out/x.log@sha256:" + "0" * 64}
        ]
    }
    previous_evidence_root = os.environ.get("PROGRESS_ROOT")
    os.environ["PROGRESS_ROOT"] = str(evidence_repo)
    try:
        clean_issues = _referenced_log_errors("p12", evidence_doc)
        evidence_log.write_text("tampered\n", encoding="utf-8")
        rewrite_issues = _referenced_log_errors("p12", evidence_doc)
        evidence_log.unlink()
        missing_issues = _referenced_log_errors("p12", evidence_doc)
        untracked = evidence_repo / "out" / "y.log"
        untracked.write_text("new\n", encoding="utf-8")
        untracked_doc = {
            "rollback_log": {"path": "out/y.log", "sha256": "0" * 64}
        }
        untracked_issues = _referenced_log_errors("p12", untracked_doc)
    finally:
        if previous_evidence_root is None:
            os.environ.pop("PROGRESS_ROOT", None)
        else:
            os.environ["PROGRESS_ROOT"] = previous_evidence_root
    if not clean_issues and rewrite_issues and missing_issues and untracked_issues:
        print("[OK] selftest 'evidence-tree referenced log' accepted")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'evidence-tree referenced log': clean=%r rewrite=%r "
            "missing=%r untracked=%r"
            % (clean_issues, rewrite_issues, missing_issues, untracked_issues),
            file=sys.stderr,
        )
    shutil.rmtree(evidence_repo, ignore_errors=True)

    # 63rd revision harness fix-up: a bare path (rollback_log.path) is readable.
    bare_log = tempdir / "bare.log"
    bare_log.write_text("REVERT_OK sha=abc revert_rc=0\n", encoding="utf-8")
    if (
        _artifact_text(str(bare_log)) is not None
        and _artifact_text(str(tempdir / "missing.log")) is None
    ):
        print("[OK] selftest 'artifact text accepts bare path' accepted")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'artifact text accepts bare path' rejected wrongly",
            file=sys.stderr,
        )

    # 73rd revision (PLAN §p19/§p15 细节): shared token predicates.
    p19_manifest_ok = (
        "P19_MANIFEST_BASELINE=057450008784a31c5eade505fb201d75f5f07d41\n"
        "P19_MANIFEST_APPENDED=5\nP19_MANIFEST_MODE=first\nP19_MIN_CORPUS_OK=1\n"
    )
    p19_bad_manifests = (
        p19_manifest_ok.replace("P19_MIN_CORPUS_OK=1\n", ""),
        p19_manifest_ok.replace("P19_MANIFEST_APPENDED=5", "P19_MANIFEST_APPENDED=0"),
        p19_manifest_ok.replace("P19_MANIFEST_MODE=first\n", ""),
        p19_manifest_ok.replace(
            "P19_MANIFEST_BASELINE=057450008784a31c5eade505fb201d75f5f07d41",
            "P19_MANIFEST_BASELINE=05745000",
        ),
    )
    # 81st revision (§p17 逐 id marker): missing MODE / APPENDED=0 must surface
    # as the `fixtures-manifest` token.
    p17_manifest_ok = (
        "P17_MANIFEST_BASELINE=18180b7859497b62ca330b519c918b158d53b8d7\n"
        "P17_MANIFEST_APPENDED=2\nP17_MANIFEST_MODE=first\nP17_MIN_CORPUS_OK=1\n"
    )
    p17_bad_manifests = (
        p17_manifest_ok.replace("P17_MANIFEST_MODE=first\n", ""),
        p17_manifest_ok.replace("P17_MANIFEST_APPENDED=2", "P17_MANIFEST_APPENDED=0"),
    )
    p18_manifest_ok = (
        "P18_FIXTURE_SHA256=%s\nP18_MANIFEST_APPENDED=1\n"
        "P18_MANIFEST_ANCESTOR=ok\nP18_MANIFEST_MODE=first\nP18_MIN_CORPUS_OK=1\n"
        % ("a" * 64)
    )
    p18_bad_manifests = (
        p18_manifest_ok.replace("P18_MANIFEST_MODE=first\n", ""),
        p18_manifest_ok.replace("P18_MANIFEST_APPENDED=1", "P18_MANIFEST_APPENDED=0"),
        p18_manifest_ok.replace("P18_FIXTURE_SHA256=" + "a" * 64, "P18_FIXTURE_SHA256=xyz"),
    )
    plan_text = pathlib.Path("PLAN.md").read_text(encoding="utf-8")
    plan_token_match = re.search(r"PLAN 常量，当前 `\{([^}]*)\}`", plan_text)
    plan_token_phases = (
        {item.strip() for item in plan_token_match.group(1).split(",")}
        if plan_token_match
        else set()
    )
    token_sets_ok = (
        _manifest_markers_ok("p19", p19_manifest_ok)
        and not any(_manifest_markers_ok("p19", text) for text in p19_bad_manifests)
        and _manifest_markers_ok("p17", p17_manifest_ok)
        and not any(_manifest_markers_ok("p17", text) for text in p17_bad_manifests)
        and _manifest_markers_ok("p18", p18_manifest_ok)
        and not any(_manifest_markers_ok("p18", text) for text in p18_bad_manifests)
        and TARGET_SETS["p18"]
        == {
            "process_topology",
            "reuseport",
            "role_shm",
            "shutdown_order",
            "restart_rate_limit",
        }
        and TARGET_SETS["p19"]
        == {
            "manifest_golden",
            "port_conflict",
            "config_tool_golden",
            "engine_golden",
            "nodeport_allocator",
        }
        and TARGET_SETS["p15"]
        == {
            "router_selection",
            "coordination_mode",
            "metaserver_callbacks",
            "rescheduler_plans",
            "dispatch_replay",
        }
        and TARGET_SETS["p17"]
        == {
            "api_surface",
            "readiness",
            "middleware",
            "precision_sampling",
            "register_cli",
        }
        and TOKEN_PHASES == plan_token_phases
        and TOKEN_PHASES != plan_token_phases - {"p15"}
        and TOKEN_PHASES != plan_token_phases - {"p17"}
        and TOKEN_PHASES != plan_token_phases - {"p19"}
    )
    if token_sets_ok:
        print("[OK] selftest 'p19/p15 token sets match PLAN' accepted")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'p19/p15 token sets': manifest_ok=%r "
            "plan=%r schema=%r"
            % (
                _manifest_markers_ok("p19", p19_manifest_ok),
                sorted(plan_token_phases),
                sorted(TOKEN_PHASES),
            ),
            file=sys.stderr,
        )

    # 70th revision: s1 (p19 single drill log) and s2 (p15 two segments).
    rb_repo = pathlib.Path(tempfile.mkdtemp(prefix=".progress-schema-rollback-"))
    (rb_repo / "out").mkdir(parents=True)

    def rb_git(*args):
        return subprocess.run(
            [
                "git", "-C", str(rb_repo),
                "-c", "user.email=selftest@example.com",
                "-c", "user.name=selftest",
                *args,
            ],
            capture_output=True, text=True, check=False,
        )

    rb_git("init", "-q")
    (rb_repo / "a.txt").write_text("a\n", encoding="utf-8")
    rb_git("add", "a.txt")
    rb_git("commit", "-qm", "base")
    rb_base = rb_git("rev-parse", "HEAD").stdout.strip()
    (rb_repo / "b.txt").write_text("b\n", encoding="utf-8")
    rb_git("add", "b.txt")
    rb_git("commit", "-qm", "head")
    rb_head = rb_git("rev-parse", "HEAD").stdout.strip()

    def rb_log(name, body):
        path = rb_repo / "out" / name
        path.write_text(body, encoding="utf-8")
        rb_git("add", "out/" + name)
        rb_git("commit", "-qm", name)
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        return path, digest

    _, rb19_digest = rb_log(
        "rb19.log", "REVERT_OK sha=%s revert_rc=0\nP19_ROLLBACK_MAIN=0\n" % rb_head
    )
    _, rb19_bad_digest = rb_log(
        "rb19-bad.log", "P19_ROLLBACK_MAIN=0\n"
    )
    _, rb15_digest = rb_log(
        "rb15.log", "REVERT_OK sha=%s revert_rc=0\nP15_ROLLBACK_MAIN=0\n" % rb_head
    )
    _, rb15_bad_digest = rb_log(
        "rb15-bad.log", "P15_ROLLBACK_MAIN=0\n"
    )
    previous_rollback_root = os.environ.get("PROGRESS_ROOT")
    previous_cwd = os.getcwd()
    os.environ["PROGRESS_ROOT"] = str(rb_repo)
    os.chdir(rb_repo)
    try:
        p19_ok = _segment_errors(
            {
                "rollback_verified": True,
                "rollback_exit": 0,
                "commits": [rb_head],
                "rollback_verified_for": rb_head,
                "rollback_reverted": [rb_head],
                "rollback_log": {"path": "out/rb19.log", "sha256": rb19_digest},
            }
        )
        p19_bad = _segment_errors(
            {
                "rollback_verified": True,
                "rollback_exit": 0,
                "commits": [rb_head],
                "rollback_verified_for": rb_head,
                "rollback_reverted": [rb_head],
                "rollback_log": {"path": "out/rb19-bad.log", "sha256": rb19_bad_digest},
            }
        )
        p15_ok = _segment_errors(
            {
                "rollback_verified": True,
                "rollback_exit": 0,
                "commits": [rb_head],
                "rollback_verified_for": rb_head,
                "rollback_segments": [
                    {
                        "commits": [rb_head],
                        "base": rb_base,
                        "log_artifact": "out/rb15.log@sha256:" + rb15_digest,
                    }
                ],
            }
        )
        p15_bad = _segment_errors(
            {
                "rollback_verified": True,
                "rollback_exit": 0,
                "commits": [rb_head],
                "rollback_verified_for": rb_head,
                "rollback_segments": [
                    {
                        "commits": [rb_head],
                        "base": rb_base,
                        "log_artifact": "out/rb15-bad.log@sha256:" + rb15_bad_digest,
                    }
                ],
            }
        )
        # R78-7b: the same equality spelled with a short commit and the full
        # base must still be rejected (normalize before comparing).
        p15_mixed = _segment_errors(
            {
                "rollback_verified": True,
                "rollback_exit": 0,
                "commits": [rb_head],
                "rollback_verified_for": rb_head,
                "rollback_segments": [
                    {
                        "commits": [rb_head[:12]],
                        "base": rb_head,
                        "log_artifact": "out/rb15.log@sha256:" + rb15_digest,
                    }
                ],
            }
        )
    finally:
        os.chdir(previous_cwd)
        if previous_rollback_root is None:
            os.environ.pop("PROGRESS_ROOT", None)
        else:
            os.environ["PROGRESS_ROOT"] = previous_rollback_root
    if not p19_ok and p19_bad and not p15_ok and p15_bad and p15_mixed:
        print("[OK] selftest 'p19/p15 rollback revert_rc required' accepted")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'p19/p15 rollback': p19_ok=%r p19_bad=%r "
            "p15_ok=%r p15_bad=%r p15_mixed=%r"
            % (p19_ok, p19_bad, p15_ok, p15_bad, p15_mixed),
            file=sys.stderr,
        )
    shutil.rmtree(rb_repo, ignore_errors=True)

    # 63rd revision (A4/A5): the self-skip is bound to audit_skip_form, and a
    # successor BASE phase may not record while an earlier one is `rerecord`.
    form_cases = (
        ("done+rerecord legal skip", "rerecord", ["gate-invalid-pending-rerecord"], True, False),
        ("final with self-skip", "final", ["never-recorded"], False, True),
        ("first with rerecord reason", "first", ["gate-invalid-pending-rerecord"], False, True),
        ("rerecord with two skips", "rerecord",
         ["gate-invalid-pending-rerecord", "never-recorded"], True, True),
        ("historical gate grandfather", None, ["never-recorded"], False, False),
        ("historical gate two skips", None,
         ["never-recorded", "never-recorded"], True, True),
    )
    form_ok = True
    for name, form, skips, prefixed, want_invalid in form_cases:
        is_invalid = _skip_form_invalid(form, list(skips), prefixed)
        if is_invalid != want_invalid:
            form_ok = False
            print(
                "[FAIL] selftest 'audit_skip_form %s': got invalid=%r want %r"
                % (name, is_invalid, want_invalid),
                file=sys.stderr,
            )
    prior_ok = (
        _earlier_base_rerecord("p13", {"p12": "rerecord"})
        and not _earlier_base_rerecord("p13", {"p12": "final"})
        and _earlier_base_rerecord("p12", {"p11": "rerecord"})
        and not _earlier_base_rerecord("p12", {"p11": "final", "p10": "final"})
    )
    if form_ok and prior_ok:
        print("[OK] selftest 'audit_skip_form binding' accepted")
    else:
        failures += 1
        if not prior_ok:
            print(
                "[FAIL] selftest 'p12 rerecord must invalidate p13 record'",
                file=sys.stderr,
            )

    # R65-1 (65th revision): phase-owned gate/evidence fix-up extras.
    r65_extra_cases = (
        ("phase-owned gate fix-up", "p14", "e8833f98", True),
        ("phase-owned evidence fix-up", "p14", "657b04ef", True),
        ("phase-owned gate snapshot", "p14", "748c5fc6", True),
        ("foreign phase", "p13", "e8833f98", False),
        ("product path", "p14", "85cbc79a", False),
    )
    r65_ok = True
    for label, phase, sha, want in r65_extra_cases:
        got = _extra_path_ok(phase, sha)
        if got != want:
            r65_ok = False
            print(
                "[FAIL] selftest 'R65-1 %s': _extra_path_ok(%r, %r)=%r want %r"
                % (label, phase, sha, got, want),
                file=sys.stderr,
            )
    literal_ok = (
        PHASE_FIXUP_TITLE_RE.pattern == r"^\[(?:fix-?up|fixup)\]\s+p(\d+)\b"
        and PHASE_FIXUP_TITLE_RE.match("[fixup] p14：x") is not None
        and PHASE_FIXUP_TITLE_RE.match("[fix-up]p14：x") is None
    )
    purity_ok = (
        _conflict_purity_ok(
            "CONFLICT_RESOLVED sha=1234567890ab path=PROGRESS.md strategy=theirs "
            "decision=decisions/p12-rollback-conflicts.md\n"
        )
        and not _conflict_purity_ok("CONFLICT_RESOLVED sha=1234567890ab take=reverted-side\n")
        and not _conflict_purity_ok(
            "CONFLICT_RESOLVED sha=1234567890ab path=fixtures/MANIFEST.json "
            "strategy=theirs decision=decisions/p12-rollback-conflicts.md\n"
        )
    )
    # R65-1: an extra entry still needs reason + resolvable decision and must
    # never be registered twice.
    r65_head = {_full_sha("e8833f98")}
    r65_good = {
        "sha": "e8833f98",
        "reason": "gate script/evidence fix-up",
        "decision": "HEAD:decisions/p12-rollback-conflicts.md",
    }
    entry_ok = (
        _extra_entry_errors("p14", r65_good, set(), r65_head) == []
        and _extra_entry_errors("p14", r65_good, {_full_sha("e8833f98")}, r65_head) != []
        and _extra_entry_errors(
            "p14", dict(r65_good, reason=""), set(), r65_head
        ) != []
        and _extra_entry_errors(
            "p14", dict(r65_good, decision=""), set(), r65_head
        ) != []
    )
    if r65_ok and literal_ok and purity_ok and entry_ok:
        print("[OK] selftest 'R65-1 phase fix-up extras' accepted")
    else:
        failures += 1
        if not literal_ok:
            print("[FAIL] selftest 'R65-1 title literal'", file=sys.stderr)
        if not purity_ok:
            print("[FAIL] selftest 'R65-1 conflict purity'", file=sys.stderr)
        if not entry_ok:
            print("[FAIL] selftest 'R65-1 extra entry admission'", file=sys.stderr)

    # 106th plan-audit N09: PLAN's §p0 (v) enumeration and HARNESS_FILES must be
    # bidirectionally equal; a missing/extra entry or a wrong declared count is
    # rejected.
    plan_path = pathlib.Path("PLAN.md")
    if plan_path.is_file():
        plan_text = plan_path.read_text(encoding="utf-8")
        if harness_files_errors(plan_text):
            failures += 1
            print("[FAIL] selftest 'PLAN HARNESS_FILES matches schema'", file=sys.stderr)
        else:
            print("[OK] selftest 'PLAN HARNESS_FILES matches schema' accepted")
        if not harness_files_errors(
            plan_text.replace(
                "`tools/deploy/run_smoke_suite.sh`/`tools/deploy/p21_gate.sh`",
                "`tools/deploy/run_smoke_suite.sh`/`tools/deploy/other.sh`",
                1,
            )
        ):
            failures += 1
            print("[FAIL] selftest 'PLAN HARNESS_FILES miss' should be rejected", file=sys.stderr)
        else:
            print("[OK] selftest 'PLAN HARNESS_FILES miss' rejected")
        if not harness_files_errors(
            plan_text.replace("下列 16 项", "下列 15 项", 1)
        ):
            failures += 1
            print("[FAIL] selftest 'PLAN HARNESS_FILES count' should be rejected", file=sys.stderr)
        else:
            print("[OK] selftest 'PLAN HARNESS_FILES count' rejected")

    shutil.rmtree(tempdir, ignore_errors=True)
    if failures:
        print("[FAIL] progress-schema selftest: %d case(s) wrong" % failures, file=sys.stderr)
        return 1
    print("[OK] progress-schema selftest: %d positive accepted, %d negative rejected" % (len(valid), len(invalid) + 1))
    return 0


def main(argv):
    mode = argv[0]
    if mode == "selftest":
        return run_selftest()
    path = pathlib.Path(argv[1])
    if not path.is_file():
        print("[FAIL] missing %s" % path, file=sys.stderr)
        return 2
    errors = validate(path.read_text(encoding="utf-8"), argv[2], strict_gate=True)
    if errors:
        for message in errors:
            print("[FAIL] %s" % message, file=sys.stderr)
        return 1
    print("[OK] %s matches the PROGRESS schema (10 columns, p0..p22, single in_progress spelling, Next<->not-proven)" % path)
    return 0


sys.exit(main(sys.argv[1:]))
PY

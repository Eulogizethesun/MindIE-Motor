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
# not-proven data contract harness (A34). Generates or validates the
# `out/not-proven-p<N>.json` evidence file consumed by p21 aggregation.
#
#   bash scripts/write_not_proven.sh --phase p7                       # skeleton at out/not-proven-p7.json
#   bash scripts/write_not_proven.sh --phase p7 --from out/items.json # import entries and validate
#   bash scripts/write_not_proven.sh --phase p7 --check               # validate out/not-proven-p7.json
#   bash scripts/write_not_proven.sh --phase p21 --from-smoke out/smoke.json
#                                                                     # one item per non-PASS hardware case
#   bash scripts/write_not_proven.sh --phase p21 --aggregate \
#       --from out/not-proven-p0.json ... --from out/not-proven-p21.json \
#       --p21-status PASS|BLOCKED --out out/not-proven.json
#   bash scripts/write_not_proven.sh --selftest                       # contract counterexamples must FAIL
#
# Contract per item: id / phase / item / closeable_by (local|hardware|phase|never) /
# close_by_phase / owner / hardware_case_id / status (open|closed|waived|deferred) / evidence.
# p21 sub-contract (A34.1-A34.8):
#   * `--from-smoke` maps each non-PASS case to a hardware item with `<file>#<case_id>`;
#     case statuses are the A33 six (PASS|DEFERRED|BLOCKED|NOT_RUN|FAIL|RESTORATION_FAILED);
#     DEFERRED becomes a deferred/hardware item carrying the register's five-field probe;
#     FAIL/RESTORATION_FAILED stay open even when a probe is present (never absorbed);
#   * `--aggregate` requires a source file for every phase p0..p21 (missing = FAIL);
#   * an empty aggregation needs `--reviewed-by` and `--empty-reason`;
#   * `--p21-status PASS` rejects any open local / phase / hardware item; BLOCKED does not;
#   * `closeable_by=phase` requires `close_by_phase` + `owner`; closing it
#     (`status=closed`) requires `out/gate-<close_by_phase>.json` with `gate_exit == 0`
#     (an open promise must not fail the owning phase's own `--check`);
#     exception: `close_by_phase=p21` closes with the current run's `probe_artifact`,
#     because `out/gate-p21.json` cannot exist before p21 is recorded;
#   * `closed` items need a machine-readable evidence pointer, not prose;
#   * `--check` requires the top-level `phase` and rejects a bare array.
# Exit 0 = written or valid; 1 = contract violation; 2 = usage/setup error.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

MODE="write"
PHASE=""
OUT=""
AGGREGATE="false"
SOURCES=()
SMOKE=""
REGISTER=""
P21_STATUS=""
REVIEWED_BY=""
EMPTY_REASON=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --phase)
            PHASE="${2:?--phase requires pN}"
            shift 2
            ;;
        --phase=*)
            PHASE="${1#--phase=}"
            shift
            ;;
        --from)
            SOURCES+=("${2:?--from requires a path}")
            shift 2
            ;;
        --from=*)
            SOURCES+=("${1#--from=}")
            shift
            ;;
        --from-smoke)
            SMOKE="${2:?--from-smoke requires a path}"
            shift 2
            ;;
        --from-smoke=*)
            SMOKE="${1#--from-smoke=}"
            shift
            ;;
        --smoke)
            SMOKE="${2:?--smoke requires a path}"
            shift 2
            ;;
        --smoke=*)
            SMOKE="${1#--smoke=}"
            shift
            ;;
        --from-register)
            REGISTER="${2:?--from-register requires a path}"
            shift 2
            ;;
        --from-register=*)
            REGISTER="${1#--from-register=}"
            shift
            ;;
        --out)
            OUT="${2:?--out requires a path}"
            shift 2
            ;;
        --out=*)
            OUT="${1#--out=}"
            shift
            ;;
        --p21-status)
            P21_STATUS="${2:?--p21-status requires PASS|BLOCKED|FAIL|INVALID|NOT_RUN}"
            shift 2
            ;;
        --p21-status=*)
            P21_STATUS="${1#--p21-status=}"
            shift
            ;;
        --reviewed-by)
            REVIEWED_BY="${2:?--reviewed-by requires a name}"
            shift 2
            ;;
        --reviewed-by=*)
            REVIEWED_BY="${1#--reviewed-by=}"
            shift
            ;;
        --empty-reason)
            EMPTY_REASON="${2:?--empty-reason requires text}"
            shift 2
            ;;
        --empty-reason=*)
            EMPTY_REASON="${1#--empty-reason=}"
            shift
            ;;
        --check) MODE="check"; shift ;;
        --selftest) MODE="selftest"; shift ;;
        --require-zero-deferred) export RB_REQUIRE_ZERO_DEFERRED=1; shift ;;
        --aggregate) AGGREGATE="true"; shift ;;
        --help | -h)
            sed -n '12,35p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

# Prefer an interpreter new enough for the harness; the Windows Store `python3`
# shim is 3.7, which is old but still usable here. Probe instead of trusting PATH.
PYTHON_BIN=""
for candidate in "${PYTHON_BIN:-}" python3 python; do
    [[ -n "${candidate}" ]] || continue
    command -v "${candidate}" >/dev/null 2>&1 || continue
    if "${candidate}" -c 'import sys; raise SystemExit(0 if sys.version_info >= (3, 7) else 1)' >/dev/null 2>&1; then
        PYTHON_BIN="${candidate}"
        break
    fi
done
if [[ -z "${PYTHON_BIN}" ]]; then
    echo "[FAIL] no Python >= 3.7 found; set PYTHON_BIN" >&2
    exit 2
fi

if [[ "${MODE}" != "selftest" ]]; then
    if [[ -z "${PHASE}" ]]; then
        echo "[FAIL] --phase pN is required" >&2
        exit 2
    fi
    if [[ -z "${OUT}" ]]; then
        OUT="out/not-proven-${PHASE}.json"
    fi
fi

# Paths are passed as positional argv (not env vars) so MSYS/Git Bash converts
# them to native paths on Windows before Python sees them.
"${PYTHON_BIN}" -I - "${MODE}" "${PHASE}" "${OUT}" "${AGGREGATE}" "${P21_STATUS}" \
    "${REVIEWED_BY}" "${EMPTY_REASON}" "${SMOKE}" "${REGISTER}" "${SOURCES[@]:-}" <<'PY'
import datetime
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile

PHASE_RE = re.compile(r"^p(?:[0-9]|1[0-9]|2[0-2])$")
COVERAGE_PHASES = ["p%d" % index for index in range(22)]  # p0..p21
ITEM_FIELDS = [
    "id",
    "phase",
    "item",
    "closeable_by",
    "close_by_phase",
    "owner",
    "hardware_case_id",
    "status",
    "evidence",
]
OPTIONAL_FIELDS = ["missing", "rerun_predicate", "executed_rc", "waiver", "deferred", "probe_artifact"]
ITEM_ALLOWED = set(ITEM_FIELDS) | set(OPTIONAL_FIELDS)
VAGUE_DEPENDENCY_RE = re.compile(r"等第三方依赖|等依赖|等等|and others|etc\.")
VAGUE_DEFER_RE = re.compile(r"等硬件可用|等集群可用|when hardware is available|待硬件|待集群", re.IGNORECASE)
PACKAGE_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.+!-]*$")
WAIVER_SIGNERS = {"maintainer", "release", "ops"}
TOP_ALLOWED = {"phase", "items", "source", "generated_at", "reviewed_by", "empty_reason", "p21_status", "counts"}
CLOSEABLE_BY = {"local", "hardware", "phase", "never"}
STATUSES = {"open", "closed", "waived", "deferred"}
P21_STATUSES = {"PASS", "BLOCKED", "FAIL", "INVALID", "NOT_RUN"}
# A33 (p21 first batch): case-level status has six values; the p21 overall
# status keeps its five-value enum (`--p21-status` unchanged).
CASE_STATUSES = {"PASS", "DEFERRED", "FAIL", "BLOCKED", "NOT_RUN", "RESTORATION_FAILED"}
# The smoke report overall may be DEFERRED (A33), while `--p21-status` accepts
# only the five gate verdicts (DEFERRED maps to PASS for p22 authorization).
SMOKE_OVERALL_STATUSES = P21_STATUSES | {"DEFERRED"}
DECISION_RE = re.compile(r"decision(?:[ _-]?(?:id|ref))?\s*[:=]|decisions\.jsonl", re.IGNORECASE)
# A34.5: closed items must point at machine-readable evidence, not prose.
CLOSED_EVIDENCE_RE = re.compile(
    r"artifact:\S+@sha256:[0-9a-f]{64}|gate\s*[-:]?\s*p(?:[0-9]|1[0-9]|2[0-2])(?:\.json)?",
    re.IGNORECASE,
)
# A34.3e/3f: `artifact:<path>@sha256:<64hex>` pointers (no whitespace after the colon; R42-(iii)).
ARTIFACT_RE = re.compile(r"artifact:(\S+?)@sha256:([0-9a-f]{64})")
ISO8601_RE = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z$")
DEFERRED_FIELDS = ["decision_id", "decided_at", "probe_artifact", "rerun_predicate", "owner"]
DEFER_COMMAND_RE = re.compile(r"(bash|cargo|python3?|workflow/linux-gate\.sh|scripts/|tools/)")
GATE_DIR = os.environ.get("RB_NOT_PROVEN_GATE_DIR", "out")
REQUIRE_ZERO_DEFERRED = os.environ.get("RB_REQUIRE_ZERO_DEFERRED") == "1"


def fail(message):
    print("[FAIL] %s" % message, file=sys.stderr)


def load_json(path):
    with open(path, "r", encoding="utf-8") as handle:
        return json.load(handle)


def resolve_decision(identifier):
    """A34.2/3f: decision_id must resolve to a versioned object at HEAD."""
    if not isinstance(identifier, str) or not identifier.strip():
        return "decision_id must be a non-empty string"
    path = identifier.split(":", 1)[1] if ":" in identifier else identifier
    if not path.startswith("decisions/") or not path.endswith(".md"):
        return "decision_id %r must point at decisions/<file>.md" % identifier
    # N08: a `<sha>:` prefix must name an ancestor of HEAD, not an arbitrary
    # object; without a prefix only the file's presence at HEAD is required.
    if ":" in identifier:
        prefix = identifier.split(":", 1)[0]
        if not re.fullmatch(r"[0-9a-f]{7,40}", prefix):
            return "decision_id %r has an invalid commit prefix" % identifier
        ancestor = subprocess.run(
            ["git", "merge-base", "--is-ancestor", prefix, "HEAD"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
        )
        if ancestor.returncode != 0:
            return "decision_id %r does not name an ancestor of HEAD (N08)" % identifier
    proc = subprocess.run(
        ["git", "cat-file", "-e", "HEAD:%s" % path],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if proc.returncode != 0:
        return "decision_id %r does not resolve at HEAD (A34.3f)" % identifier
    return None


def artifact_problem(value):
    """Validate an `artifact:<path>@sha256:<hex>` pointer and its digest."""
    if not isinstance(value, str):
        return "artifact pointer must be a string"
    match = ARTIFACT_RE.fullmatch(value.strip())
    if not match:
        return "artifact pointer %r must be artifact:<path>@sha256:<64hex>" % value
    path, digest = match.groups()
    if not os.path.isfile(path):
        return "artifact %r does not exist" % path
    with open(path, "rb") as handle:
        actual = hashlib.sha256(handle.read()).hexdigest()
    if actual != digest:
        return "artifact %r sha256 %s != declared %s" % (path, actual, digest)
    return None


def artifact_sha(value):
    match = ARTIFACT_RE.fullmatch((value or "").strip())
    return match.group(2) if match else None


def gate_functional_shas(phase, gate_dir):
    """Artifact shas a phase already used as functional acceptance evidence."""
    path = os.path.join(gate_dir, "gate-%s.json" % phase)
    if not os.path.isfile(path):
        return set()
    try:
        gate = load_json(path)
    except (OSError, ValueError):
        return set()
    shas = set()
    for artifact in gate.get("artifacts", []):
        if isinstance(artifact, dict) and isinstance(artifact.get("sha256"), str):
            shas.add(artifact["sha256"])
    if isinstance(gate.get("junit_sha256"), str):
        shas.add(gate["junit_sha256"])
    for acceptance in gate.get("acceptance", []):
        if not isinstance(acceptance, dict):
            continue
        for key in ("artifact", "pointer", "evidence"):
            value = acceptance.get(key)
            digest = artifact_sha(value) if isinstance(value, str) else None
            if digest:
                shas.add(digest)
    return shas


def tree_binding_problem(path):
    """A34.3e(c): the probe artifact must carry a snapshot or source identity."""
    try:
        with open(path, "r", encoding="utf-8", errors="replace") as handle:
            text = handle.read()
    except OSError as exc:
        return "cannot read %s: %s" % (path, exc)
    if "source_head" in text and "snapshot_sha" in text:
        return None
    return "artifact %r has no source_head/snapshot_sha identity line (A34.3e(c))" % path


def merge_sources(documents):
    """Merge array / {"items": []} / {"not_proven": []} documents into one list."""
    merged = []
    for document in documents:
        if isinstance(document, list):
            merged.extend(document)
        elif isinstance(document, dict):
            items = document.get("items", document.get("not_proven"))
            if items is None:
                raise ValueError("source object must carry an 'items' array")
            if not isinstance(items, list):
                raise ValueError("source 'items' value must be an array")
            merged.extend(items)
        else:
            raise ValueError("source must be a JSON array or an object with 'items'")
    return merged


def validate(raw_items, phase, authoritative_phase, aggregate):
    """Return (canonical_items, errors). authoritative_phase is the file-level phase."""
    errors = []
    if not PHASE_RE.match(phase):
        errors.append("invalid phase %r (expected p0..p22)" % phase)
    if not isinstance(raw_items, list):
        return [], errors + ["items must be a JSON array"]

    seen = set()
    items = []
    for index, item in enumerate(raw_items):
        where = "items[%d]" % index
        if not isinstance(item, dict):
            errors.append("%s must be an object" % where)
            continue
        extra = sorted(set(item) - ITEM_ALLOWED)
        if extra:
            errors.append("%s has unknown key(s): %s" % (where, ", ".join(extra)))
        missing = [key for key in ITEM_FIELDS if key not in item]
        if missing:
            errors.append("%s is missing required key(s): %s" % (where, ", ".join(missing)))
            continue

        item_id = item["id"]
        if not isinstance(item_id, str) or not item_id.strip():
            errors.append("%s.id must be a non-empty string" % where)
        elif item_id in seen:
            errors.append("%s.id %r is duplicated" % (where, item_id))
        else:
            seen.add(item_id)

        item_phase = item["phase"]
        if not isinstance(item_phase, str) or not PHASE_RE.match(item_phase):
            errors.append("%s.phase %r must be a phase id (p0..p22)" % (where, item_phase))
        elif not aggregate and item_phase != phase:
            errors.append("%s.phase %r must equal %r (use --aggregate for p21)" % (where, item_phase, phase))

        if not isinstance(item["item"], str) or not item["item"].strip():
            errors.append("%s.item must be a non-empty string" % where)

        closeable_by = item["closeable_by"]
        if closeable_by not in CLOSEABLE_BY:
            errors.append(
                "%s.closeable_by must be one of local|hardware|phase|never (got %r)" % (where, closeable_by)
            )

        close_by_phase = item["close_by_phase"]
        owner = item["owner"]
        if closeable_by == "phase":
            if not isinstance(close_by_phase, str) or not PHASE_RE.match(close_by_phase):
                errors.append(
                    "%s.close_by_phase %r must be a phase id when closeable_by==phase"
                    % (where, close_by_phase)
                )
            if not isinstance(owner, str) or not owner.strip():
                errors.append(
                    "%s.owner must be a non-empty string when closeable_by==phase" % where
                )
        else:
            if close_by_phase is not None and close_by_phase != "":
                errors.append(
                    "%s.close_by_phase must be null unless closeable_by==phase" % where
                )
            if owner is not None and owner != "" and not isinstance(owner, str):
                errors.append("%s.owner must be null or a string" % where)

        status = item["status"]
        if status not in STATUSES:
            errors.append("%s.status must be one of open|closed|waived (got %r)" % (where, status))

        case_id = item["hardware_case_id"]
        if closeable_by == "hardware":
            if not isinstance(case_id, str) or not case_id.strip():
                errors.append(
                    "%s.hardware_case_id must be a non-empty string when closeable_by==hardware"
                    % where
                )
        elif case_id is not None and (not isinstance(case_id, str) or not case_id.strip()):
            errors.append("%s.hardware_case_id must be null or a non-empty string" % where)

        evidence = item["evidence"]
        if not isinstance(evidence, str) or not evidence.strip():
            errors.append("%s.evidence must be a non-empty string" % where)
        elif closeable_by == "never" and not DECISION_RE.search(evidence):
            errors.append(
                "%s.evidence must carry a decision reference (e.g. 'decision: abc123') "
                "when closeable_by==never" % where
            )
        elif status == "closed" and not CLOSED_EVIDENCE_RE.search(evidence):
            errors.append(
                "%s.evidence must point at machine-readable evidence "
                "(artifact:<path>@sha256:<64hex> or gate: pN) when status==closed (A34.5)" % where
            )

        if closeable_by == "local" and status == "open":
            missing_packages = item.get("missing")
            if not isinstance(missing_packages, list) or not missing_packages:
                errors.append("%s.missing must be a non-empty array for an open local item (A34.3b)" % where)
            else:
                for package in missing_packages:
                    if not isinstance(package, str) or not PACKAGE_RE.match(package):
                        errors.append(
                            "%s.missing entry %r must be a single dependency name (A34.3b)" % (where, package)
                        )
            rerun = item.get("rerun_predicate")
            if not isinstance(rerun, str) or not rerun.strip():
                errors.append("%s.rerun_predicate must be an executable predicate (A34.3b)" % where)
            if VAGUE_DEPENDENCY_RE.search(item["item"]):
                errors.append(
                    "%s.item must name the exact dependency; vague phrases such as "
                    "'等第三方依赖' are not allowed (A34.3b)" % where
                )
            executed_rc = item.get("executed_rc")
            if executed_rc is not None:
                if not isinstance(executed_rc, int) or isinstance(executed_rc, bool):
                    errors.append("%s.executed_rc must be an integer or null" % where)
                elif executed_rc != 0:
                    errors.append(
                        "%s is closeable_by=local but the gate command already ran with rc=%d; "
                        "triage it as phase/never or fix and rerun (A34.3b)" % (where, executed_rc)
                    )
            if not CLOSED_EVIDENCE_RE.search(evidence):
                errors.append(
                    "%s.evidence must carry a meta/snapshot-bound junit pointer or 'gate: pN' (A34.3b)"
                    % where
                )
        if closeable_by == "local" and status == "closed":
            # A34.3e: the missing capability must be gone, a *new* probe artifact
            # (not a functional acceptance artifact) must exist, and it must be
            # bound to the tested tree.
            missing_packages = item.get("missing")
            if not isinstance(missing_packages, list):
                errors.append("%s.missing[] is required for a closed local item (A34.3e)" % where)
            elif missing_packages:
                errors.append(
                    "%s.missing[] must be empty when a local item is closed (A34.3e(a))" % where
                )
            probe = item.get("probe_artifact")
            if not isinstance(probe, str) or not probe.strip():
                errors.append(
                    "%s.probe_artifact is required for a closed local item (A34.3e(a))" % where
                )
            else:
                problem = artifact_problem(probe)
                if problem:
                    errors.append("%s.probe_artifact: %s" % (where, problem))
                else:
                    digest = artifact_sha(probe)
                    functional = gate_functional_shas(item_phase if isinstance(item_phase, str) else phase, GATE_DIR)
                    if digest in functional:
                        errors.append(
                            "%s.probe_artifact reuses a functional acceptance artifact sha256 (A34.3e(b))"
                            % where
                        )
                    path_match = ARTIFACT_RE.fullmatch(probe.strip())
                    if path_match:
                        binding = tree_binding_problem(path_match.group(1))
                        if binding:
                            errors.append("%s.probe_artifact: %s" % (where, binding))
        if status == "deferred":
            if closeable_by not in ("local", "hardware"):
                errors.append(
                    "%s: deferred is only allowed for closeable_by=local|hardware (A34.3f(i))" % where
                )
            if item.get("waiver") is not None:
                errors.append("%s: deferred and waiver are mutually exclusive (A34)" % where)
            deferred = item.get("deferred")
            if not isinstance(deferred, dict):
                errors.append("%s.deferred is required for a deferred item (A34.3f(ii))" % where)
            else:
                absent = [
                    key for key in DEFERRED_FIELDS
                    if not isinstance(deferred.get(key), str) or not deferred.get(key, "").strip()
                ]
                if absent:
                    errors.append(
                        "%s.deferred is missing non-empty field(s): %s (A34.3f(ii))"
                        % (where, ", ".join(absent))
                    )
                decision_error = resolve_decision(deferred.get("decision_id"))
                if decision_error:
                    errors.append("%s.deferred.%s" % (where, decision_error))
                decided_at = deferred.get("decided_at", "")
                if isinstance(decided_at, str) and decided_at.strip() and not ISO8601_RE.match(decided_at):
                    errors.append(
                        "%s.deferred.decided_at %r is not ISO8601 (A34.3f(ii))" % (where, decided_at)
                    )
                probe = deferred.get("probe_artifact")
                problem = artifact_problem(probe)
                if problem:
                    errors.append("%s.deferred.probe_artifact: %s" % (where, problem))
                else:
                    digest = artifact_sha(probe)
                    functional = gate_functional_shas(item_phase if isinstance(item_phase, str) else phase, GATE_DIR)
                    if digest in functional:
                        errors.append(
                            "%s.deferred.probe_artifact points at a functional acceptance artifact (A34.3f(iii))"
                            % where
                        )
                rerun = deferred.get("rerun_predicate")
                if isinstance(rerun, str):
                    if VAGUE_DEFER_RE.search(rerun) or not DEFER_COMMAND_RE.search(rerun):
                        errors.append(
                            "%s.deferred.rerun_predicate must give machine + command + expected artifact (A34.3f(iv))"
                            % where
                        )
            if closeable_by == "local":
                missing_packages = item.get("missing")
                if not isinstance(missing_packages, list) or not missing_packages:
                    errors.append(
                        "%s.missing must be a non-empty array for a deferred local item (A34.3f(i))" % where
                    )
                else:
                    for package in missing_packages:
                        if not isinstance(package, str) or not PACKAGE_RE.match(package):
                            errors.append(
                                "%s.missing entry %r must be a single dependency name (A34.3f(i))"
                                % (where, package)
                            )
            executed_rc = item.get("executed_rc")
            if isinstance(executed_rc, int) and not isinstance(executed_rc, bool) and executed_rc not in (0, 126, 127):
                errors.append(
                    "%s: a command that already failed with rc=%d cannot be deferred (A34.3f(v))"
                    % (where, executed_rc)
                )
            if re.search(r"RESTORATION_FAILED|FAIL:", item["item"] + " " + evidence):
                errors.append("%s: FAIL/RESTORATION_FAILED cannot be deferred (A34.3f(v))" % where)
            if not CLOSED_EVIDENCE_RE.search(evidence):
                errors.append(
                    "%s.evidence must carry a machine-readable pointer for a deferred item (A34)" % where
                )
        if status == "waived":
            if closeable_by not in ("hardware", "never"):
                errors.append("%s: waived is only allowed for hardware/never items (A34)" % where)
            waiver = item.get("waiver")
            if not isinstance(waiver, dict):
                errors.append("%s.waiver is required for a waived item (A34)" % where)
            else:
                if not isinstance(waiver.get("decision_id"), str) or not waiver.get("decision_id", "").strip():
                    errors.append("%s.waiver.decision_id must be a non-empty string" % where)
                signers = waiver.get("signed_by")
                if (
                    not isinstance(signers, list)
                    or len({str(item_signer) for item_signer in signers}) < 2
                    or not set(str(item_signer) for item_signer in signers) <= WAIVER_SIGNERS
                ):
                    errors.append(
                        "%s.waiver.signed_by must be two distinct roles from %s"
                        % (where, sorted(WAIVER_SIGNERS))
                    )
                cases = waiver.get("case_ids")
                if not isinstance(cases, list) or not cases or not all(isinstance(case, str) and case for case in cases):
                    errors.append("%s.waiver.case_ids must be a non-empty string array" % where)
                if not isinstance(waiver.get("decided_at"), str) or not waiver.get("decided_at", "").strip():
                    errors.append("%s.waiver.decided_at must be a non-empty string" % where)

        canonical = {key: item[key] for key in ITEM_FIELDS}
        for key in OPTIONAL_FIELDS:
            if key in item:
                canonical[key] = item[key]
        items.append(canonical)

    # The file-level phase must be the authoritative one.
    if authoritative_phase is not None and authoritative_phase != phase:
        errors.append(
            "file phase %r does not match --phase %r" % (authoritative_phase, phase)
        )
    return items, errors


def coverage_errors(documents):
    """Aggregation must carry exactly one source document per phase p0..p21."""
    errors = []
    seen = {}
    for document in documents:
        if not isinstance(document, dict):
            errors.append("aggregate source must be an object with a top-level phase")
            continue
        phase = document.get("phase")
        if not isinstance(phase, str) or not PHASE_RE.match(phase):
            errors.append("aggregate source has no valid top-level phase")
            continue
        if phase in seen:
            errors.append("aggregate source for %s is duplicated" % phase)
        seen[phase] = document
    missing = [phase for phase in COVERAGE_PHASES if phase not in seen]
    if missing:
        errors.append("aggregate is missing phase file(s): %s" % ", ".join(missing))
    return errors


def smoke_items(path):
    """A34.1: one open hardware item per non-PASS smoke case."""
    document = load_json(path)
    if not isinstance(document, dict):
        raise ValueError("smoke report must be a JSON object")
    overall = document.get("overall")
    if overall not in SMOKE_OVERALL_STATUSES:
        raise ValueError("smoke report must carry overall in %s" % "|".join(sorted(SMOKE_OVERALL_STATUSES)))
    cases = document.get("cases", document.get("results"))
    if not isinstance(cases, list):
        raise ValueError("smoke report must carry a 'cases' array")
    items = []
    for index, case in enumerate(cases):
        if not isinstance(case, dict):
            raise ValueError("cases[%d] must be an object" % index)
        case_id = case.get("case_id")
        status = case.get("status")
        if not isinstance(case_id, str) or not case_id.strip():
            raise ValueError("cases[%d].case_id must be a non-empty string" % index)
        if status not in CASE_STATUSES:
            raise ValueError("cases[%d].status %r is not an A33 case status" % (index, status))
        if status == "PASS":
            continue
        if status == "DEFERRED":
            probe = case.get("deferred_probe")
            if not isinstance(probe, dict):
                raise ValueError(
                    "cases[%d] is DEFERRED but carries no deferred_probe (A34.1/A33 register)" % index
                )
            items.append(
                {
                    "id": "p21-hw-%s" % re.sub(r"[^A-Za-z0-9_.-]+", "-", case_id),
                    "phase": "p21",
                    "item": "hardware case %s deferred by a versioned probe" % case_id,
                    "closeable_by": "hardware",
                    "close_by_phase": None,
                    "owner": probe.get("owner"),
                    "hardware_case_id": case_id,
                    "status": "deferred",
                    "evidence": "%s#%s" % (probe.get("probe_artifact"), case_id),
                    "missing": case.get("missing", probe.get("missing_capabilities")),
                    "deferred": {
                        "decision_id": probe.get("decision_id"),
                        "decided_at": probe.get("decided_at"),
                        "probe_artifact": probe.get("probe_artifact"),
                        "rerun_predicate": probe.get("rerun_predicate"),
                        "owner": probe.get("owner"),
                    },
                }
            )
            continue
        items.append(
            {
                "id": "p21-hw-%s" % re.sub(r"[^A-Za-z0-9_.-]+", "-", case_id),
                "phase": "p21",
                "item": "hardware case %s ended %s" % (case_id, status),
                "closeable_by": "hardware",
                "close_by_phase": None,
                "owner": None,
                "hardware_case_id": case_id,
                "status": "open",
                "evidence": "%s#%s" % (path, case_id),
            }
        )
    return items


def invariant_errors(items, p21_status, aggregate):
    errors = []
    if REQUIRE_ZERO_DEFERRED:
        deferred = [item["id"] for item in items if item.get("status") == "deferred"]
        if deferred:
            errors.append(
                "--require-zero-deferred requires zero deferred item(s); found: %s"
                % ", ".join(deferred)
            )
    if aggregate and p21_status == "PASS":
        for kind in ("local", "phase", "hardware"):
            open_items = [
                item["id"]
                for item in items
                if item.get("closeable_by") == kind and item.get("status") == "open"
            ]
            if open_items:
                errors.append(
                    "--p21-status PASS requires zero open %s item(s); found: %s"
                    % (kind, ", ".join(open_items))
                )
    return errors


def phase_gate_errors(items, gate_dir):
    """A34.3: closing a closeable_by=phase item requires gate-<phase>.json gate_exit==0.

    An *open* phase item is a promise ("this item closes when p7 is green"); it
    must not fail the owning phase's `--check` before that phase has run. The gate
    is therefore required at **closure** time (status==closed).

    p21 exception (PLAN §p21): p21 records itself, so `out/gate-p21.json` cannot
    exist while p21 closes items with `close_by_phase=p21`. Those items are closed
    by the probe artifact emitted by the current p21 run instead.
    """
    errors = []
    for item in items:
        if item.get("closeable_by") != "phase" or item.get("status") != "closed":
            continue
        close_phase = item.get("close_by_phase")
        if not isinstance(close_phase, str) or not PHASE_RE.match(close_phase):
            continue  # already reported by validate()
        if close_phase == "p21":
            probe = item.get("probe_artifact")
            if not isinstance(probe, str) or not probe.strip():
                errors.append(
                    "%s: close_by_phase=p21 requires a probe_artifact from the current p21 run "
                    "(out/gate-p21.json cannot exist before p21 is recorded)"
                    % item.get("id", "?")
                )
                continue
            problem = artifact_problem(probe)
            if problem:
                errors.append("%s.probe_artifact: %s" % (item.get("id", "?"), problem))
            continue
        path = os.path.join(gate_dir, "gate-%s.json" % close_phase)
        if not os.path.isfile(path):
            errors.append(
                "%s: closeable_by=phase requires %s; the gate is not recorded"
                % (item.get("id", "?"), path)
            )
            continue
        try:
            gate = load_json(path)
        except (OSError, ValueError) as exc:
            errors.append("%s: cannot read %s: %s" % (item.get("id", "?"), path, exc))
            continue
        if gate.get("gate_exit") != 0:
            errors.append(
                "%s: %s gate_exit is %r (must be 0 to close a phase item)"
                % (item.get("id", "?"), path, gate.get("gate_exit"))
            )
    return errors


def empty_aggregate_error(items, aggregate, reviewed_by, empty_reason):
    if aggregate and not items and not (reviewed_by and empty_reason):
        return "empty aggregation needs --reviewed-by and --empty-reason (A34.2)"
    return None


def write_json(path, phase, items, reviewed_by, empty_reason):
    payload = {"phase": phase, "items": items}
    if reviewed_by:
        payload["reviewed_by"] = reviewed_by
    if empty_reason:
        payload["empty_reason"] = empty_reason
    text = json.dumps(payload, indent=2, ensure_ascii=False) + "\n"
    directory = os.path.dirname(os.path.abspath(path))
    os.makedirs(directory, exist_ok=True)
    handle_fd, tmp_path = tempfile.mkstemp(dir=directory, prefix=".not-proven-", suffix=".tmp")
    try:
        with os.fdopen(handle_fd, "w", encoding="utf-8", newline="\n") as handle:
            handle.write(text)
        os.replace(tmp_path, path)
    finally:
        if os.path.exists(tmp_path):
            os.unlink(tmp_path)


def _item(**overrides):
    base = {
        "id": "id-1",
        "phase": "p7",
        "item": "x",
        "closeable_by": "local",
        "close_by_phase": None,
        "owner": None,
        "hardware_case_id": None,
        "status": "open",
        "evidence": "gate: p7",
        "missing": ["opentelemetry-sdk"],
        "rerun_predicate": "covered scope new failures==0 on the linux platform shard",
        "executed_rc": None,
    }
    base.update(overrides)
    return base


def run_selftest():
    global GATE_DIR
    gate_dir = tempfile.mkdtemp(prefix=".not-proven-gates-")
    GATE_DIR = gate_dir

    probe_dir = tempfile.mkdtemp(prefix=".not-proven-probes-")
    probe_path = os.path.join(probe_dir, "missing-probe.log")
    with open(probe_path, "w", encoding="utf-8") as handle:
        handle.write("source_head: abcdef\nsnapshot_sha: 123456\ncommand -v npu-smi: not found\n")
    with open(probe_path, "rb") as handle:
        probe_sha = hashlib.sha256(handle.read()).hexdigest()
    probe_ptr = "artifact:%s@sha256:%s" % (probe_path, probe_sha)

    functional_path = os.path.join(probe_dir, "functional.log")
    with open(functional_path, "w", encoding="utf-8") as handle:
        handle.write("source_head: abcdef\nsnapshot_sha: 123456\ncargo test --features aux\n")
    with open(functional_path, "rb") as handle:
        functional_sha = hashlib.sha256(handle.read()).hexdigest()
    functional_ptr = "artifact:%s@sha256:%s" % (functional_path, functional_sha)

    deferred_ok = {
        "decision_id": "decisions/2026-11-16-defer-npu-image.md",
        "decided_at": "2026-11-16T00:00:00Z",
        "probe_artifact": probe_ptr,
        "rerun_predicate": "NPU 910B 机器 → bash workflow/linux-gate.sh --exec scripts/p7_gate.sh → out/gate-p7.json",
        "owner": "p7",
    }

    def accepted(name, items, phase="p7", authoritative=None, aggregate=False, p21_status=None, check_gates=False):
        canonical, errors = validate(items, phase, authoritative, aggregate)
        errors += invariant_errors(canonical, p21_status, aggregate)
        if check_gates:
            errors += phase_gate_errors(canonical, gate_dir)
        if errors:
            print("[FAIL] selftest %r should pass: %s" % (name, "; ".join(errors)), file=sys.stderr)
            return 1
        print("[OK] selftest %r accepted" % name)
        return 0

    def rejected(name, items, phase="p7", authoritative=None, aggregate=False, p21_status=None, check_gates=False):
        canonical, errors = validate(items, phase, authoritative, aggregate)
        errors += invariant_errors(canonical, p21_status, aggregate)
        if check_gates:
            errors += phase_gate_errors(canonical, gate_dir)
        if not errors:
            print("[FAIL] selftest %r should be rejected" % name, file=sys.stderr)
            return 1
        print("[OK] selftest %r rejected" % name)
        return 0

    failures = 0
    failures += accepted("empty skeleton", [], phase="p7", authoritative="p7")
    failures += accepted("local item", [_item()], authoritative="p7")
    failures += accepted(
        "hardware item",
        [_item(closeable_by="hardware", hardware_case_id="kv-shim-npu")],
        authoritative="p7",
    )
    failures += accepted(
        "never with decision",
        [_item(closeable_by="never", evidence="decision: 4f2a1c (waived by plan)")],
        authoritative="p7",
    )
    failures += accepted(
        "aggregate across phases",
        [_item(phase="p7", closeable_by="hardware", hardware_case_id="case-1")],
        phase="p21",
        authoritative="p21",
        aggregate=True,
    )
    failures += accepted(
        "aggregate empty with review",
        [],
        phase="p21",
        authoritative="p21",
        aggregate=True,
    )

    failures += rejected(
        "missing id",
        [{key: value for key, value in _item().items() if key != "id"}],
    )
    failures += rejected("bad closeable_by", [_item(closeable_by="maybe")])
    failures += rejected("hardware without case id", [_item(closeable_by="hardware")])
    failures += rejected("bad status", [_item(status="done")])
    failures += rejected("duplicate id", [_item(), _item()])
    failures += rejected("unknown item key", [dict(_item(), extra=1)])
    failures += rejected("phase mismatch", [_item(phase="p8")])
    failures += rejected("items not an array", {"nope": True})
    failures += rejected(
        "local without missing[]",
        [{key: value for key, value in _item().items() if key != "missing"}],
    )
    failures += rejected(
        "local without rerun_predicate",
        [{key: value for key, value in _item().items() if key != "rerun_predicate"}],
    )
    failures += rejected(
        "local vague dependency",
        [_item(item="missing kubernetes 等第三方依赖")],
    )
    failures += rejected(
        "local already executed with rc!=0",
        [_item(executed_rc=47)],
    )
    failures += rejected(
        "local without machine evidence pointer",
        [_item(evidence="waiting for the runner")],
    )
    failures += rejected(
        "waived non-hardware",
        [_item(status="waived", closeable_by="phase", close_by_phase="p9", owner="o")],
    )
    failures += rejected(
        "waived without double sign",
        [_item(status="waived", closeable_by="hardware", hardware_case_id="case-1",
               waiver={"decision_id": "d1", "signed_by": ["maintainer"],
                       "case_ids": ["case-1"], "decided_at": "2026-11-16T00:00:00Z"})],
    )
    failures += accepted(
        "waived hardware with double sign",
        [_item(status="waived", closeable_by="hardware", hardware_case_id="case-1",
               waiver={"decision_id": "d1", "signed_by": ["maintainer", "release"],
                       "case_ids": ["case-1"], "decided_at": "2026-11-16T00:00:00Z"})],
        authoritative="p7",
    )

    failures += rejected(
        "non-aggregate foreign phase",
        [_item(phase="p7")],
        phase="p21",
        authoritative="p21",
    )
    failures += rejected(
        "never without decision",
        [_item(closeable_by="never", evidence="looks fine")],
    )
    failures += rejected(
        "PASS with open hardware",
        [_item(closeable_by="hardware", hardware_case_id="case-1")],
        phase="p21",
        authoritative="p21",
        aggregate=True,
        p21_status="PASS",
    )
    failures += rejected("foreign authoritative phase", [_item()], authoritative="p8")

    # closeable_by=phase (A34.3/A34.7): close_by_phase + owner + a green owning gate.
    green_gate = os.path.join(gate_dir, "gate-p7.json")
    with open(green_gate, "w", encoding="utf-8") as handle:
        json.dump(
            {
                "phase": "p7",
                "gate_exit": 0,
                "artifacts": [{"path": functional_path, "sha256": functional_sha}],
            },
            handle,
        )
    red_gate = os.path.join(gate_dir, "gate-p8.json")
    with open(red_gate, "w", encoding="utf-8") as handle:
        json.dump({"phase": "p8", "gate_exit": 1}, handle)

    failures += accepted(
        "open phase item with no gate yet",
        [_item(closeable_by="phase", close_by_phase="p9", owner="o")],
        check_gates=True,
    )
    failures += accepted(
        "closed phase item with green gate",
        [_item(closeable_by="phase", close_by_phase="p7", owner="motor-conductor", status="closed",
                evidence="gate: p7")],
        check_gates=True,
    )
    failures += rejected(
        "phase item missing close_by_phase",
        [_item(closeable_by="phase", owner="o")],
    )
    failures += rejected(
        "phase item missing owner",
        [_item(closeable_by="phase", close_by_phase="p7")],
    )
    failures += rejected(
        "closed phase item without a recorded gate",
        [_item(closeable_by="phase", close_by_phase="p9", owner="o", status="closed",
                evidence="gate: p9")],
        check_gates=True,
    )
    failures += rejected(
        "closed phase item with a red gate",
        [_item(closeable_by="phase", close_by_phase="p8", owner="o", status="closed",
                evidence="gate: p8")],
        check_gates=True,
    )
    # p21 exception (PLAN §p21): p21 closes its own items with a probe artifact
    # from the current run; `out/gate-p21.json` does not exist yet at closure.
    p21_probe_ptr = "artifact:%s@sha256:%s" % (probe_path, probe_sha)
    failures += accepted(
        "closed p21 phase item with a run probe artifact",
        [_item(closeable_by="phase", close_by_phase="p21", owner="p21", status="closed",
                probe_artifact=p21_probe_ptr, missing=[],
                evidence="artifact:out/p21-routes.json@sha256:" + "b" * 64)],
        check_gates=True,
    )
    failures += rejected(
        "closed p21 phase item without a probe artifact",
        [_item(closeable_by="phase", close_by_phase="p21", owner="p21", status="closed",
                missing=[], evidence="artifact:out/p21-routes.json@sha256:" + "b" * 64)],
        check_gates=True,
    )
    failures += rejected(
        "closed p21 phase item with a missing probe artifact",
        [_item(closeable_by="phase", close_by_phase="p21", owner="p21", status="closed",
                probe_artifact="artifact:%s/nope.log@sha256:%s" % (probe_dir, "c" * 64),
                missing=[], evidence="artifact:out/p21-routes.json@sha256:" + "b" * 64)],
        check_gates=True,
    )
    failures += accepted(
        "closed item with machine evidence",
        [_item(status="closed", missing=[], probe_artifact=probe_ptr,
               evidence="artifact:out/rust-ci.log@sha256:" + "a" * 64)],
    )
    failures += rejected(
        "closed item with a space after artifact:",
        [_item(status="closed", missing=[], probe_artifact=probe_ptr,
               evidence="artifact: out/rust-ci.log@sha256:" + "a" * 64)],
    )
    failures += rejected(
        "closed local with non-empty missing[]",
        [_item(status="closed", missing=["npu-smi"], probe_artifact=probe_ptr,
               evidence="artifact: out/rust-ci.log@sha256:" + "a" * 64)],
    )
    failures += rejected(
        "closed local without probe artifact",
        [_item(status="closed", missing=[], evidence="artifact: out/rust-ci.log@sha256:" + "a" * 64)],
    )
    failures += rejected(
        "closed local reusing functional acceptance artifact",
        [_item(status="closed", missing=[], probe_artifact=functional_ptr,
               evidence="artifact: out/rust-ci.log@sha256:" + "a" * 64)],
    )
    failures += rejected(
        "closed local probe with bad digest",
        [_item(status="closed", missing=[], probe_artifact="artifact:%s@sha256:%s" % (probe_path, "0" * 64),
               evidence="artifact: out/rust-ci.log@sha256:" + "a" * 64)],
    )
    failures += accepted(
        "local deferred with versioned probe",
        [_item(status="deferred", missing=["npu-smi"], deferred=deferred_ok, evidence=probe_ptr)],
        authoritative="p7",
    )
    failures += rejected(
        "deferred local without missing[]",
        [_item(status="deferred", missing=[], deferred=deferred_ok, evidence=probe_ptr)],
    )
    failures += rejected(
        "deferred local reusing functional artifact",
        [_item(status="deferred", missing=["npu-smi"],
               deferred=dict(deferred_ok, probe_artifact=functional_ptr), evidence=functional_ptr)],
    )
    failures += rejected(
        "deferred with unresolvable decision",
        [_item(status="deferred", missing=["npu-smi"],
               deferred=dict(deferred_ok, decision_id="decisions/definitely-missing.md"), evidence=probe_ptr)],
    )
    failures += rejected(
        "deferred with vague rerun predicate",
        [_item(status="deferred", missing=["npu-smi"],
               deferred=dict(deferred_ok, rerun_predicate="等硬件可用"), evidence=probe_ptr)],
    )
    failures += rejected(
        "deferred on closeable_by=never",
        [_item(status="deferred", closeable_by="never", missing=["npu-smi"],
               deferred=deferred_ok, evidence=probe_ptr)],
    )
    failures += rejected(
        "deferred plus waiver",
        [_item(status="deferred", closeable_by="hardware", hardware_case_id="case-1",
               deferred=deferred_ok, evidence=probe_ptr,
               waiver={"decision_id": "d1", "signed_by": ["maintainer", "release"],
                       "case_ids": ["case-1"], "decided_at": "2026-11-16T00:00:00Z"})],
    )
    if REQUIRE_ZERO_DEFERRED:
        print("[INFO] zero-deferred mode already requested by the environment")
    os.environ["RB_REQUIRE_ZERO_DEFERRED"] = "1"
    globals()["REQUIRE_ZERO_DEFERRED"] = True
    failures += rejected(
        "require-zero-deferred rejects a deferred item",
        [_item(status="deferred", missing=["npu-smi"], deferred=deferred_ok, evidence=probe_ptr)],
    )
    globals()["REQUIRE_ZERO_DEFERRED"] = False
    failures += rejected(
        "closed item with prose evidence",
        [_item(status="closed", evidence="looks fixed now")],
    )
    failures += rejected(
        "closed item with unversioned artifact",
        [_item(status="closed", evidence="artifact: out/rust-ci.log")],
    )
    failures += rejected(
        "closeable_by=ci is illegal",
        [_item(closeable_by="ci")],
    )
    failures += rejected(
        "PASS with open local",
        [_item(closeable_by="local")],
        phase="p21",
        authoritative="p21",
        aggregate=True,
        p21_status="PASS",
    )
    failures += rejected(
        "PASS with open phase",
        [_item(closeable_by="phase", close_by_phase="p7", owner="o")],
        phase="p21",
        authoritative="p21",
        aggregate=True,
        p21_status="PASS",
    )

    # File-level checks that only `--check` can make (A34.4): bare array and the
    # missing top-level phase must both be rejected.
    def rejected_file(name, document, phase="p7", aggregate=False, p21_status=None):
        tmp_path = os.path.join(tempfile.gettempdir(), ".not-proven-file-selftest.json")
        try:
            with open(tmp_path, "w", encoding="utf-8") as handle:
                json.dump(document, handle)
            rc = check_file(phase, tmp_path, aggregate, p21_status)
        finally:
            if os.path.exists(tmp_path):
                os.unlink(tmp_path)
        if rc == 0:
            print("[FAIL] selftest %r should be rejected" % name, file=sys.stderr)
            return 1
        print("[OK] selftest %r rejected" % name)
        return 0

    failures += rejected_file("bare array in --check", [_item()])
    failures += rejected_file("missing top-level phase", {"items": [_item()]})
    failures += rejected_file(
        "empty aggregate file without review",
        {"phase": "p21", "items": []},
        phase="p21",
        aggregate=True,
    )

    if empty_aggregate_error([], True, "", ""):
        print("[OK] selftest 'empty aggregate needs review' rejected")
    else:
        print("[FAIL] selftest 'empty aggregate needs review' should be rejected", file=sys.stderr)
        failures += 1
    if empty_aggregate_error([], True, "reviewer", "nothing was waived"):
        print("[FAIL] selftest 'empty aggregate with review' should pass", file=sys.stderr)
        failures += 1
    else:
        print("[OK] selftest 'empty aggregate with review' accepted")

    missing_coverage = [{"phase": phase, "items": []} for phase in COVERAGE_PHASES if phase != "p5"]
    if not coverage_errors(missing_coverage):
        print("[FAIL] selftest 'aggregate missing p5' should be rejected", file=sys.stderr)
        failures += 1
    else:
        print("[OK] selftest 'aggregate missing p5' rejected")
    full_coverage = [{"phase": phase, "items": []} for phase in COVERAGE_PHASES]
    if coverage_errors(full_coverage):
        print("[FAIL] selftest 'aggregate full coverage' should pass: %s" % "; ".join(coverage_errors(full_coverage)), file=sys.stderr)
        failures += 1
    else:
        print("[OK] selftest 'aggregate full coverage' accepted")

    # --from-smoke mapping (A34.1)
    smoke = {
        "overall": "BLOCKED",
        "cases": [
            {"case_id": "standalone", "profile": "ci", "status": "PASS"},
            {"case_id": "routing", "profile": "ci", "status": "BLOCKED"},
        ],
    }
    tmp_path = os.path.join(tempfile.gettempdir(), ".not-proven-smoke-selftest.json")
    try:
        with open(tmp_path, "w", encoding="utf-8") as handle:
            json.dump(smoke, handle)
        generated = smoke_items(tmp_path)
    finally:
        if os.path.exists(tmp_path):
            os.unlink(tmp_path)
    if len(generated) != 1 or generated[0]["hardware_case_id"] != "routing":
        print("[FAIL] selftest 'smoke mapping' produced %r" % generated, file=sys.stderr)
        failures += 1
    else:
        print("[OK] selftest 'smoke mapping' accepted")

    # A33 six-state (p21 first batch): DEFERRED maps to deferred/hardware with
    # the five-field probe; FAIL carrying a probe must stay open (never absorbed).
    probe = {
        "decision_id": "decisions/2026-11-16-defer-npu-image.md",
        "decided_at": "2026-11-16T00:00:00Z",
        "probe_artifact": "artifact:out/p21-hw-probe.log@sha256:%s" % ("a" * 64),
        "rerun_predicate": "NPU 910B host → bash tools/deploy/p21_gate.sh --rerun-case standalone",
        "owner": "p21",
        "missing_capabilities": ["npu"],
        "detail": "npu-smi is absent",
    }
    smoke_deferred = {
        "overall": "DEFERRED",
        "counts": {"DEFERRED": 1, "FAIL": 1},
        "cases": [
            {"case_id": "standalone", "profile": "gate", "status": "DEFERRED", "raw_status": "BLOCKED", "deferred_probe": probe},
            {"case_id": "routing", "profile": "gate", "status": "FAIL", "raw_status": "FAIL", "deferred_probe": probe},
        ],
    }
    try:
        with open(tmp_path, "w", encoding="utf-8") as handle:
            json.dump(smoke_deferred, handle)
        deferred_items = {item["hardware_case_id"]: item for item in smoke_items(tmp_path)}
    finally:
        if os.path.exists(tmp_path):
            os.unlink(tmp_path)
    standalone = deferred_items.get("standalone", {})
    routing = deferred_items.get("routing", {})
    if standalone.get("status") != "deferred" or not isinstance(standalone.get("deferred"), dict):
        print("[FAIL] selftest 'DEFERRED case maps to deferred item' got %r" % standalone, file=sys.stderr)
        failures += 1
    elif set(standalone["deferred"]) != set(DEFERRED_FIELDS):
        print("[FAIL] selftest 'DEFERRED five fields' got %r" % standalone["deferred"], file=sys.stderr)
        failures += 1
    else:
        print("[OK] selftest 'DEFERRED case maps to deferred item'")
    if routing.get("status") != "open":
        print("[FAIL] selftest 'FAIL case with probe stays open' got %r" % routing.get("status"), file=sys.stderr)
        failures += 1
    else:
        print("[OK] selftest 'FAIL case with probe stays open'")

    if failures:
        print("[FAIL] not-proven selftest: %d case(s) wrong" % failures, file=sys.stderr)
        return 1
    for name in os.listdir(gate_dir):
        os.unlink(os.path.join(gate_dir, name))
    os.rmdir(gate_dir)
    print("[OK] not-proven selftest: all contract cases behaved as specified")
    return 0


def check_file(phase, out_path, aggregate, p21_status, smoke=""):
    if not os.path.isfile(out_path):
        fail("%s does not exist; run --phase %s first" % (out_path, phase))
        return 2
    try:
        document = load_json(out_path)
    except (OSError, ValueError) as exc:
        fail("cannot parse %s: %s" % (out_path, exc))
        return 1
    if isinstance(document, list):
        fail("%s is a bare array; the top-level phase is required (A34.4)" % out_path)
        return 1
    if not isinstance(document, dict):
        fail("%s must contain an object with 'items'" % out_path)
        return 1
    extra = sorted(set(document) - TOP_ALLOWED)
    if extra:
        fail("%s has unknown top-level key(s): %s" % (out_path, ", ".join(extra)))
        return 1
    file_phase = document.get("phase")
    if not isinstance(file_phase, str) or not PHASE_RE.match(file_phase):
        fail("%s has no valid top-level phase (A34.4)" % out_path)
        return 1
    raw_items = document.get("items", document.get("not_proven"))
    if raw_items is None:
        fail("%s must carry an 'items' array" % out_path)
        return 1
    items, errors = validate(raw_items, phase, file_phase, aggregate)
    errors += invariant_errors(items, p21_status, aggregate)
    errors += phase_gate_errors(items, GATE_DIR)
    if phase == "p21":
        errors += p21_smoke_errors(items, smoke)
    if aggregate and not items and not (document.get("reviewed_by") and document.get("empty_reason")):
        errors.append(
            "%s is an empty aggregation without reviewed_by + empty_reason (A34.2)" % out_path
        )
    if errors:
        for message in errors:
            fail(message)
        return 1
    print("[OK] %s matches A34 schema (%d item(s))" % (out_path, len(raw_items)))
    return 0


CASE_IDS = ["standalone", "routing", "pd", "recovery", "scale", "restore"]
THROUGHPUT_CASE_ID = "real-device-throughput"
TERMINAL_CASE_STATUSES = {"FAIL", "RESTORATION_FAILED", "BLOCKED", "NOT_RUN"}


def register_items(path):
    """N06: the throughput deferred item comes from the versioned register."""
    document = load_json(path)
    if not isinstance(document, dict):
        raise ValueError("register must be a JSON object")
    cases = document.get("cases")
    if not isinstance(cases, list):
        raise ValueError("register must carry a 'cases' array")
    items = []
    for case in cases:
        if not isinstance(case, dict):
            raise ValueError("register cases must be objects")
        case_id = case.get("case_id")
        if case_id in CASE_IDS:
            continue
        probe = case.get("deferred_probe")
        if not isinstance(probe, dict):
            raise ValueError("register case %r has no deferred_probe" % case_id)
        identifier = (
            "p21-real-device-throughput"
            if case_id == THROUGHPUT_CASE_ID
            else "p21-hw-%s" % re.sub(r"[^A-Za-z0-9_.-]+", "-", case_id)
        )
        items.append(
            {
                "id": identifier,
                "phase": "p21",
                "item": "hardware case %s deferred by a versioned probe" % case_id,
                "closeable_by": "hardware",
                "close_by_phase": None,
                "owner": probe.get("owner"),
                "hardware_case_id": case_id,
                "status": "deferred",
                "evidence": "%s#%s" % (probe.get("probe_artifact"), case_id),
                "missing": probe.get("missing_capabilities"),
                "deferred": {
                    "decision_id": probe.get("decision_id"),
                    "decided_at": probe.get("decided_at"),
                    "probe_artifact": probe.get("probe_artifact"),
                    "rerun_predicate": probe.get("rerun_predicate"),
                    "owner": probe.get("owner"),
                },
            }
        )
    return items


def p21_smoke_errors(items, smoke_path):
    """N06: p21-hw-* ids and the smoke DEFERRED cases are two-way equal."""
    if not smoke_path:
        return ["p21 requires --smoke out/smoke.json for --check/--aggregate (N06)"]
    try:
        document = load_json(smoke_path)
    except (OSError, ValueError) as exc:
        return ["cannot read %s: %s" % (smoke_path, exc)]
    cases = document.get("cases") or []
    deferred = {
        case.get("case_id")
        for case in cases
        if isinstance(case, dict) and case.get("status") == "DEFERRED"
    }
    terminal = {
        case.get("case_id")
        for case in cases
        if isinstance(case, dict) and case.get("status") in TERMINAL_CASE_STATUSES
    }
    errors = []
    absorbed = sorted(terminal & deferred)
    if absorbed:
        errors.append("terminal case(s) absorbed as deferred: %s" % ", ".join(absorbed))
    item_cases = {
        item.get("hardware_case_id")
        for item in items
        if str(item.get("id", "")).startswith("p21-hw-")
    }
    if item_cases != deferred:
        errors.append(
            "p21-hw-* case set %r != smoke DEFERRED set %r (N06)"
            % (sorted(item_cases), sorted(deferred))
        )
    return errors


def main(argv):
    if not argv:
        fail("missing harness arguments")
        return 2
    mode = argv[0]
    if mode == "selftest":
        return run_selftest()
    if len(argv) < 8:
        fail("missing harness arguments")
        return 2

    phase = argv[1]
    out_path = argv[2]
    aggregate = argv[3] == "true"
    p21_status = argv[4] or None
    reviewed_by = argv[5]
    empty_reason = argv[6]
    smoke = argv[7]
    register = argv[8]
    sources = [source for source in argv[9:] if source]

    if p21_status is not None and p21_status not in P21_STATUSES:
        fail("--p21-status %r is outside %s" % (p21_status, "|".join(sorted(P21_STATUSES))))
        return 2
    if aggregate and phase != "p21":
        fail("--aggregate is the p21 aggregation step; --phase must be p21 (got %r)" % phase)
        return 2
    if mode == "check":
        return check_file(phase, out_path, aggregate, p21_status, smoke)

    if mode != "write":
        fail("unknown mode %r" % mode)
        return 2

    documents = []
    for source in sources:
        if not os.path.isfile(source):
            fail("--from %s does not exist" % source)
            return 2
        try:
            documents.append(load_json(source))
        except (OSError, ValueError) as exc:
            fail("cannot parse %s: %s" % (source, exc))
            return 2

    # N06: in --aggregate mode `--smoke` is a cross-check input, never the item
    # source; the sources stay authoritative.
    if aggregate:
        try:
            raw_items = merge_sources(documents) if documents else []
        except ValueError as exc:
            fail(str(exc))
            return 1
    elif smoke:
        if not os.path.isfile(smoke):
            fail("--from-smoke %s does not exist" % smoke)
            return 2
        try:
            raw_items = smoke_items(smoke)
        except (OSError, ValueError) as exc:
            fail("cannot map %s: %s" % (smoke, exc))
            return 1
    else:
        try:
            raw_items = merge_sources(documents) if documents else []
        except ValueError as exc:
            fail(str(exc))
            return 1

    if register:
        if not os.path.isfile(register):
            fail("--from-register %s does not exist" % register)
            return 2
        try:
            existing = {item.get("id") for item in raw_items if isinstance(item, dict)}
            raw_items = list(raw_items) + [
                item for item in register_items(register) if item["id"] not in existing
            ]
        except (OSError, ValueError) as exc:
            fail("cannot map %s: %s" % (register, exc))
            return 1

    if aggregate:
        errors = coverage_errors(documents)
        if not documents:
            errors.append("--aggregate requires --from for every phase p0..p21")
        if errors:
            for message in errors:
                fail(message)
            return 1

    items, errors = validate(raw_items, phase, None, aggregate)
    errors += invariant_errors(items, p21_status, aggregate)
    if phase == "p21" and (mode == "check" or aggregate):
        errors += p21_smoke_errors(items, smoke)
        if aggregate and p21_status == "PASS":
            if not any(item.get("id") == "p21-real-device-throughput" for item in items):
                errors.append(
                    "--p21-status PASS requires p21-real-device-throughput from --from-register (N06)"
                )
    empty_error = empty_aggregate_error(items, aggregate, reviewed_by, empty_reason)
    if empty_error:
        errors.append(empty_error)
    if errors:
        for message in errors:
            fail(message)
        return 1
    try:
        write_json(out_path, phase, items, reviewed_by, empty_reason)
    except OSError as exc:
        fail("cannot write %s: %s" % (out_path, exc))
        return 2
    print("[OK] wrote %s (%d item(s)); A34 schema valid" % (out_path, len(items)))
    return 0


sys.exit(main(sys.argv[1:]))
PY

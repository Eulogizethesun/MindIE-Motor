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
# Run terminal writer (PLAN.md A9/A27/A34, 14th revision: termination set `T`).
#
#   bash scripts/record_run_terminal.sh --record-history            # first action of every round
#   bash scripts/record_run_terminal.sh --backfill --iteration 15 --from-ref <sha>
#   bash scripts/record_run_terminal.sh --status TERMINATED_BLOCKED --reason "..." --out out/run-terminal.json
#   bash scripts/record_run_terminal.sh --status DONE --reason "p0..p22 green"
#   bash scripts/record_run_terminal.sh --clear-terminal --reason "stale v1 predicate product"
#   bash scripts/record_run_terminal.sh --migrate-predicate --decision "<sha>:PLAN.md" --plan-commit <sha> \
#       --rounds-same-before 13
#   bash scripts/record_run_terminal.sh --selftest
#
# Termination input is ONLY the termination set `T` (PLAN §Goal):
#   (a) open phase items with closeable_by in {local, hardware, never};
#   (b) open run-level items in out/not-proven-run.json with an obtainable pointer;
#   (c) an explicit user decision passed via --terminate-by-decision <id>.
# `closeable_by=phase` never enters `T`; `waived` never enters `T`.
# `T` empty => no termination condition: --status TERMINATED_BLOCKED rc!=0 and no file.
# `out/run-terminal.json` exists <=> the termination condition holds. A stale file is
# removed only through --clear-terminal (history row first, then unlink).
#
# History is append-only v2: {schema, run_id, iteration, event, predicate_version,
# open_hash, eligible_count, terminal_ids, previous_open_hash, rounds_same,
# generated_at, migration}. Rows are deduplicated by iteration; the counter never
# takes `+1`, and legacy rows without predicate_version do not continue a v2 run.
#
# Exit codes: 0 written/ok; 1 contract violation (nothing written); 2 usage/setup;
# 4 stale out/run-terminal.json detected by --record-history (history not appended).

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

MODE="write"
STATUS=""
REASON=""
OUT="out/run-terminal.json"
NOT_PROVEN_DIR="out"
GATE_DIR="out"
ROUNDS_SAME=""
COMMITS=()
HISTORY="out/not-proven-history.json"
RECORD_HISTORY="false"
BACKFILL="false"
BACKFILL_GENERATED_AT=""
BACKFILL_REF="HEAD"
RUN_LEVELS=()
RUN_ID="${RB_RUN_ID:-unknown}"
ITERATION="${RB_ITERATION:-unknown}"
TERMINATE_BY_DECISION=""
PLAN_COMMIT=""
ROUNDS_SAME_BEFORE=""
MIGRATION_DECISION=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --status) STATUS="${2:?--status requires DONE|TERMINATED_BLOCKED}"; shift 2 ;;
        --status=*) STATUS="${1#--status=}"; shift ;;
        --reason) REASON="${2:?--reason requires text}"; shift 2 ;;
        --reason=*) REASON="${1#--reason=}"; shift ;;
        --out) OUT="${2:?--out requires a path}"; shift 2 ;;
        --out=*) OUT="${1#--out=}"; shift ;;
        --not-proven-dir) NOT_PROVEN_DIR="${2:?--not-proven-dir requires a path}"; shift 2 ;;
        --not-proven-dir=*) NOT_PROVEN_DIR="${1#--not-proven-dir=}"; shift ;;
        --gate-dir) GATE_DIR="${2:?--gate-dir requires a path}"; shift 2 ;;
        --gate-dir=*) GATE_DIR="${1#--gate-dir=}"; shift ;;
        --history) HISTORY="${2:?--history requires a path}"; shift 2 ;;
        --history=*) HISTORY="${1#--history=}"; shift ;;
        --record-history) RECORD_HISTORY="true"; shift ;;
        --backfill) BACKFILL="true"; MODE="backfill"; shift ;;
        --generated-at) BACKFILL_GENERATED_AT="${2:?--generated-at requires an ISO8601 timestamp}"; shift 2 ;;
        --generated-at=*) BACKFILL_GENERATED_AT="${1#--generated-at=}"; shift ;;
        --from-ref) BACKFILL_REF="${2:?--from-ref requires a commit}"; shift 2 ;;
        --from-ref=*) BACKFILL_REF="${1#--from-ref=}"; shift ;;
        --clear-terminal) MODE="clear"; shift ;;
        --migrate-predicate) MODE="migrate"; shift ;;
        --decision) MIGRATION_DECISION="${2:?--decision requires <commit>:<path>}"; shift 2 ;;
        --decision=*) MIGRATION_DECISION="${1#--decision=}"; shift ;;
        --plan-commit) PLAN_COMMIT="${2:?--plan-commit requires a sha}"; shift 2 ;;
        --plan-commit=*) PLAN_COMMIT="${1#--plan-commit=}"; shift ;;
        --rounds-same-before) ROUNDS_SAME_BEFORE="${2:?--rounds-same-before requires an integer}"; shift 2 ;;
        --rounds-same-before=*) ROUNDS_SAME_BEFORE="${1#--rounds-same-before=}"; shift ;;
        --terminate-by-decision) TERMINATE_BY_DECISION="${2:?--terminate-by-decision requires <commit>:<path>}"; shift 2 ;;
        --terminate-by-decision=*) TERMINATE_BY_DECISION="${1#--terminate-by-decision=}"; shift ;;
        --run-level) RUN_LEVELS+=("${2:?--run-level requires text}"); shift 2 ;;
        --run-level=*) RUN_LEVELS+=("${1#--run-level=}"); shift ;;
        --run-id) RUN_ID="${2:?--run-id requires a value}"; shift 2 ;;
        --run-id=*) RUN_ID="${1#--run-id=}"; shift ;;
        --iteration) ITERATION="${2:?--iteration requires a value}"; shift 2 ;;
        --iteration=*) ITERATION="${1#--iteration=}"; shift ;;
        --rounds-same) ROUNDS_SAME="${2:?--rounds-same requires an integer}"; shift 2 ;;
        --rounds-same=*) ROUNDS_SAME="${1#--rounds-same=}"; shift ;;
        --commit) COMMITS+=("${2:?--commit requires a sha}"); shift 2 ;;
        --commit=*) COMMITS+=("${1#--commit=}"); shift ;;
        --selftest) MODE="selftest"; shift ;;
        --help | -h)
            sed -n '12,42p' "${BASH_SOURCE[0]}"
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

RB_RUN_TERMINAL_HISTORY="${HISTORY}" RB_RUN_TERMINAL_RECORD_HISTORY="${RECORD_HISTORY}" \
RB_RUN_TERMINAL_BACKFILL_GENERATED_AT="${BACKFILL_GENERATED_AT}" \
RB_RUN_TERMINAL_BACKFILL_REF="${BACKFILL_REF}" \
RB_RUN_TERMINAL_RUN_LEVEL="$(printf '%s\n' "${RUN_LEVELS[@]:-}")" \
RB_RUN_TERMINAL_RUN_ID="${RUN_ID}" RB_RUN_TERMINAL_ITERATION="${ITERATION}" \
RB_RUN_TERMINAL_PLAN_COMMIT="${PLAN_COMMIT}" \
RB_RUN_TERMINAL_ROUNDS_SAME_BEFORE="${ROUNDS_SAME_BEFORE}" \
RB_RUN_TERMINAL_MIGRATION_DECISION="${MIGRATION_DECISION}" \
RB_RUN_TERMINAL_TERMINATE_BY_DECISION="${TERMINATE_BY_DECISION}" \
"${PYTHON_BIN}" -I - "${MODE}" "${STATUS}" "${REASON}" "${OUT}" "${NOT_PROVEN_DIR}" \
    "${GATE_DIR}" "${ROUNDS_SAME}" "${COMMITS[@]:-}" <<'PY'
import datetime
import glob
import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile

STATUSES = {"DONE", "TERMINATED_BLOCKED"}
PREDICATE_VERSION = "run-terminal-v2"
SCHEMA_VERSION = 2
GATE_PHASES = ["p%d" % index for index in range(23)]  # p0..p22
PHASE_ITEMS_RE = re.compile(r"^not-proven-p(?:[0-9]|1[0-9]|2[0-2])\.json$")
CLOSEABLE_BY = {"local", "hardware", "phase", "never"}
TERMINATING_CLOSEABLE = {"local", "hardware", "never"}
ITEM_STATUS = {"open", "closed", "waived", "deferred"}
RUN_STATUS = {"open", "decided", "waived"}
PHASE_RE = re.compile(r"^p(?:[0-9]|1[0-9]|2[0-2])$")
ARTIFACT_RE = re.compile(r"artifact:\s*(\S+)@sha256:([0-9a-f]{64})")
DECISION_RE = re.compile(r"decision:\s*(\S+)")
# A34.3f(ii) deferred{} five fields; A34.3f(iv) rerun predicate shape.
DEFERRED_FIELDS = ["decision_id", "decided_at", "probe_artifact", "rerun_predicate", "owner"]
DEFER_COMMAND_RE = re.compile(r"(bash|cargo|python3?|workflow/linux-gate\.sh|scripts/|tools/)")
VAGUE_DEFER_RE = re.compile(r"等硬件可用|等集群可用|when hardware is available|待硬件|待集群", re.IGNORECASE)
ISO8601_RE = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z$")
NON_PRODUCTION_SENTENCE = "非生产就绪；deferred/waived 清零前不得上生产"


def fail(message):
    print("[FAIL] %s" % message, file=sys.stderr)


def utc_now():
    return (
        datetime.datetime.now(datetime.timezone.utc)
        .replace(microsecond=0)
        .isoformat()
        .replace("+00:00", "Z")
    )


def load_json(path):
    with open(path, "r", encoding="utf-8") as handle:
        return json.load(handle)


def git_text(*args):
    try:
        proc = subprocess.run(
            ["git", *args],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
    except OSError:
        return None
    return proc.stdout if proc.returncode == 0 else None


def decision_resolves(identifier):
    """`<commit>:<path>` or `<commit>:<path>#<anchor>`; must resolve in git."""
    if not isinstance(identifier, str) or not identifier.strip():
        return False
    spec, _, anchor = identifier.strip().partition("#")
    try:
        proc = subprocess.run(
            ["git", "cat-file", "-e", spec],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        )
    except OSError:
        return False
    if proc.returncode != 0:
        return False
    if anchor:
        blob = git_text("show", spec)
        return blob is not None and anchor in blob
    return True


def artifact_obtainable(path, digest):
    try:
        with open(path, "rb") as handle:
            actual = hashlib.sha256(handle.read()).hexdigest()
    except OSError:
        return False
    return actual == digest


def pointer_obtainable(pointer):
    """True when the pointer names evidence available now."""
    if not isinstance(pointer, str) or not pointer.strip():
        return False
    artifact = ARTIFACT_RE.search(pointer)
    if artifact:
        return artifact_obtainable(artifact.group(1), artifact.group(2))
    decision = DECISION_RE.search(pointer)
    if decision:
        return decision_resolves(decision.group(1))
    return False


def validate_item(item, origin):
    errors = []
    if not isinstance(item, dict):
        return ["%s contains a non-object item" % origin]
    item_id = item.get("id")
    if not isinstance(item_id, str) or not item_id.strip():
        errors.append("%s item without id" % origin)
    if item.get("closeable_by") not in CLOSEABLE_BY:
        errors.append("%s item %r has illegal closeable_by %r" % (origin, item_id, item.get("closeable_by")))
    if item.get("status") not in ITEM_STATUS:
        errors.append("%s item %r has illegal status %r" % (origin, item_id, item.get("status")))
    if item.get("closeable_by") == "phase":
        close_by = item.get("close_by_phase")
        if not isinstance(close_by, str) or not PHASE_RE.match(close_by):
            errors.append(
                "%s item %r: closeable_by=phase requires close_by_phase (schema violation, A34.3d)"
                % (origin, item_id)
            )
        if not isinstance(item.get("owner"), str) or not item.get("owner", "").strip():
            errors.append(
                "%s item %r: closeable_by=phase requires owner (schema violation, A34.3d)"
                % (origin, item_id)
            )
    if item.get("closeable_by") == "never":
        evidence = item.get("evidence")
        if not isinstance(evidence, str) or not DECISION_RE.search(evidence):
            errors.append("%s item %r: closeable_by=never requires a decision reference" % (origin, item_id))
    if item.get("closeable_by") == "local" and item.get("status") == "open":
        missing = item.get("missing")
        if not isinstance(missing, list) or not missing:
            errors.append("%s item %r: open local requires a non-empty missing[] (A34.3b)" % (origin, item_id))
        if not isinstance(item.get("rerun_predicate"), str) or not item.get("rerun_predicate", "").strip():
            errors.append("%s item %r: open local requires rerun_predicate (A34.3b)" % (origin, item_id))
        prose = str(item.get("item", ""))
        if "等第三方依赖" in prose:
            errors.append("%s item %r: open local item must name exact dependencies (A34.3b)" % (origin, item_id))
    if item.get("status") == "deferred":
        # A34.3f: deferred only for local/hardware, five fields, resolvable
        # decision, obtainable probe artifact, machine rerun predicate.
        kind = item.get("closeable_by")
        if kind not in {"local", "hardware"}:
            errors.append("%s item %r: deferred requires closeable_by=local|hardware (A34.3f(i))" % (origin, item_id))
        if item.get("waiver") is not None:
            errors.append("%s item %r: deferred and waiver are mutually exclusive (A34)" % (origin, item_id))
        deferred = item.get("deferred")
        if not isinstance(deferred, dict):
            errors.append("%s item %r: deferred{} is required (A34.3f(ii))" % (origin, item_id))
        else:
            absent = [
                key for key in DEFERRED_FIELDS
                if not isinstance(deferred.get(key), str) or not deferred.get(key, "").strip()
            ]
            if absent:
                errors.append(
                    "%s item %r: deferred{} missing non-empty field(s): %s (A34.3f(ii))"
                    % (origin, item_id, ", ".join(absent))
                )
            if not decision_resolves(deferred.get("decision_id")):
                errors.append(
                    "%s item %r: deferred.decision_id must resolve in git (A34.3f(ii))" % (origin, item_id)
                )
            decided_at = deferred.get("decided_at", "")
            if isinstance(decided_at, str) and decided_at.strip() and not ISO8601_RE.match(decided_at):
                errors.append(
                    "%s item %r: deferred.decided_at %r is not ISO8601 (A34.3f(ii))"
                    % (origin, item_id, decided_at)
                )
            probe = deferred.get("probe_artifact")
            match = ARTIFACT_RE.search(probe) if isinstance(probe, str) else None
            if not match:
                errors.append(
                    "%s item %r: deferred.probe_artifact must be artifact:<path>@sha256:<hex> (A34.3f(iii))"
                    % (origin, item_id)
                )
            elif not artifact_obtainable(match.group(1), match.group(2)):
                errors.append(
                    "%s item %r: deferred.probe_artifact is not obtainable at the recorded sha256 (A34.3f(iii))"
                    % (origin, item_id)
                )
            rerun = deferred.get("rerun_predicate")
            if isinstance(rerun, str):
                if VAGUE_DEFER_RE.search(rerun) or not DEFER_COMMAND_RE.search(rerun):
                    errors.append(
                        "%s item %r: deferred.rerun_predicate must give machine + command + expected artifact (A34.3f(iv))"
                        % (origin, item_id)
                    )
        if kind == "local" and (not isinstance(item.get("missing"), list) or not item.get("missing")):
            errors.append(
                "%s item %r: deferred local requires a non-empty missing[] (A34.3f(i))" % (origin, item_id)
            )
    if item.get("status") == "waived":
        waiver = item.get("waiver")
        if item.get("closeable_by") not in {"hardware", "never"}:
            errors.append("%s item %r: waived requires closeable_by=hardware|never" % (origin, item_id))
        if not isinstance(waiver, dict):
            errors.append("%s item %r: waived requires waiver{}" % (origin, item_id))
        else:
            signed = waiver.get("signed_by")
            if not isinstance(signed, list) or len(signed) != 2:
                errors.append("%s item %r: waived requires a double signature" % (origin, item_id))
            if not decision_resolves(str(waiver.get("decision_id", "")) if ":" in str(waiver.get("decision_id", "")) else ""):
                errors.append("%s item %r: waiver decision_id must resolve in git" % (origin, item_id))
    return errors


def load_phase_items(directory):
    items = []
    errors = []
    # A34.3d (21st revision): only the canonical `not-proven-p<0..22>.json` files
    # are phase item documents. A look-alike such as `not-proven-p4.items.json`
    # used to be read too and doubled the T set (eligible_count=2 for one id).
    for path in sorted(glob.glob(os.path.join(directory, "not-proven-p*.json"))):
        if not PHASE_ITEMS_RE.match(os.path.basename(path)):
            continue
        try:
            document = load_json(path)
        except (OSError, ValueError) as exc:
            errors.append("cannot parse %s: %s" % (path, exc))
            continue
        if not isinstance(document, dict) or not isinstance(document.get("items"), list):
            errors.append("%s is not a not-proven object with items[]" % path)
            continue
        for item in document["items"]:
            errors.extend(validate_item(item, path))
            if isinstance(item, dict):
                items.append(item)
    return items, errors


def load_run_items(directory):
    path = os.path.join(directory, "not-proven-run.json")
    if not os.path.isfile(path):
        return [], []
    try:
        document = load_json(path)
    except (OSError, ValueError) as exc:
        return [], ["cannot parse %s: %s" % (path, exc)]
    if not isinstance(document, dict) or not isinstance(document.get("items"), list):
        return [], ["%s is not a run-level not-proven object with items[]" % path]
    items = []
    errors = []
    for item in document["items"]:
        if not isinstance(item, dict):
            errors.append("%s contains a non-object item" % path)
            continue
        item_id = item.get("id")
        if not isinstance(item_id, str) or not item_id.strip():
            errors.append("%s item without id" % path)
        if item.get("closeable_by") not in {"local", "hardware", "never"}:
            errors.append("%s item %r has illegal closeable_by %r" % (path, item_id, item.get("closeable_by")))
        if item.get("status") not in RUN_STATUS:
            errors.append("%s item %r has illegal status %r" % (path, item_id, item.get("status")))
        pointer = item.get("evidence_pointer")
        if item.get("status") == "open":
            if not pointer_obtainable(pointer):
                errors.append(
                    "%s item %r: open run-level item needs an obtainable pointer "
                    "(artifact:<path>@sha256:<hex> or decision:<id>); use status=decided otherwise"
                    % (path, item_id)
                )
        elif item.get("status") == "decided":
            decision = item.get("decision")
            if not decision_resolves(decision):
                errors.append("%s item %r: decided requires a decision resolvable in git" % (path, item_id))
        items.append(item)
    return items, errors


def pointer_of(item):
    evidence = item.get("evidence_pointer")
    if isinstance(evidence, str) and evidence.strip():
        return evidence.strip()
    raw = item.get("evidence")
    if not isinstance(raw, str):
        return ""
    pointers = [match.group(0).strip() for match in re.finditer(
        r"artifact\s*:\s*\S+@sha256:[0-9a-f]{64}|gate\s*[-:]?\s*p(?:[0-9]|1[0-9]|2[0-2])(?:\.json)?|"
        r"decision\s*:\s*\S+",
        raw,
        re.IGNORECASE,
    )]
    return " | ".join(pointers)


def hash_entry(item, origin):
    return {
        "id": item.get("id"),
        "status": item.get("status"),
        "closeable_by": item.get("closeable_by"),
        "close_by_phase": item.get("close_by_phase"),
        "hardware_case_id": item.get("hardware_case_id"),
        "evidence_pointer": pointer_of(item),
        "origin": origin,
    }


def normalized_hash(entries):
    payload = sorted(
        json.dumps(entry, sort_keys=True, ensure_ascii=False) for entry in entries
    )
    return hashlib.sha256("\n".join(payload).encode("utf-8")).hexdigest()


def collect(directory, decision_id=""):
    """Build the termination set `T`, deferred commitments and waived entries."""
    phase_items, errors = load_phase_items(directory)
    run_items, run_errors = load_run_items(directory)
    errors.extend(run_errors)

    terminating = []
    phase_commitments = []
    deferred = []
    waived = []
    for item in phase_items:
        status = item.get("status")
        if status == "waived":
            waived.append(item)
            continue
        if status == "deferred":
            # A34.10: status=deferred never enters T; listed separately.
            deferred.append(item)
            continue
        if status != "open":
            continue
        kind = item.get("closeable_by")
        if kind in TERMINATING_CLOSEABLE:
            terminating.append(hash_entry(item, "phase"))
        elif kind == "phase":
            phase_commitments.append(item)
    for item in run_items:
        if item.get("status") == "waived":
            waived.append(item)
        elif item.get("status") == "open":
            terminating.append(hash_entry(item, "run"))
    if decision_id:
        if not decision_resolves(decision_id):
            errors.append("--terminate-by-decision %r does not resolve in git" % decision_id)
        else:
            terminating.append(
                {
                    "id": "run:user-decision",
                    "status": "open",
                    "closeable_by": "never",
                    "close_by_phase": None,
                    "hardware_case_id": None,
                    "evidence_pointer": "decision: %s" % decision_id,
                    "origin": "decision",
                }
            )
    terminating.sort(key=lambda entry: str(entry.get("id")))
    for entry in terminating:
        entry.pop("origin", None)
    return {
        "terminating": terminating,
        "phase_commitments": phase_commitments,
        "deferred": deferred,
        "waived": waived,
        "hash": normalized_hash(terminating),
        "eligible_count": len(terminating),
        "errors": errors,
    }


def load_history(path):
    if not os.path.isfile(path):
        return []
    try:
        with open(path, "r", encoding="utf-8") as handle:
            document = json.load(handle)
    except (OSError, ValueError):
        return []
    return document if isinstance(document, list) else document.get("entries", [])


def write_json_atomic(path, payload):
    directory = os.path.dirname(os.path.abspath(path))
    os.makedirs(directory, exist_ok=True)
    handle_fd, tmp_path = tempfile.mkstemp(dir=directory, prefix=".run-terminal-", suffix=".tmp")
    try:
        with os.fdopen(handle_fd, "w", encoding="utf-8", newline="\n") as handle:
            handle.write(json.dumps(payload, indent=2, ensure_ascii=False) + "\n")
        os.replace(tmp_path, path)
    finally:
        if os.path.exists(tmp_path):
            os.unlink(tmp_path)


def round_rows(history, predicate_version):
    rows = []
    for entry in history:
        if not isinstance(entry, dict):
            continue
        if entry.get("event", "round") != "round":
            continue
        if entry.get("predicate_version") != predicate_version:
            continue
        rows.append(entry)
    rows.sort(key=lambda row: int(str(row.get("iteration", "0"))) if str(row.get("iteration", "")).isdigit() else 0)
    return rows


def dedup_rows(rows):
    by_iteration = {}
    for row in rows:
        by_iteration[str(row.get("iteration"))] = row
    return by_iteration


def walk_rounds(by_iteration, start, open_hash):
    if start is None:
        return 0
    count = 0
    expected = start
    while str(expected) in by_iteration:
        row = by_iteration[str(expected)]
        if row.get("open_hash") != open_hash:
            break
        if int(row.get("eligible_count", 0)) < 1:
            break
        count += 1
        expected -= 1
    return count


def rounds_for(history, predicate_version, iteration, open_hash, hypothetical=False):
    """Distinct consecutive iterations with this hash, including the current one."""
    rows = dedup_rows(round_rows(history, predicate_version))
    current = str(iteration)
    if current in rows and rows[current].get("open_hash") == open_hash:
        return walk_rounds(rows, int(iteration), open_hash)
    if hypothetical and str(iteration).isdigit():
        return walk_rounds(rows, int(iteration) - 1, open_hash) + 1
    return None


def previous_open_hash(history, iteration):
    rows = []
    for entry in history:
        if not isinstance(entry, dict):
            continue
        if entry.get("event", "round") != "round":
            continue
        raw = str(entry.get("iteration", ""))
        if raw.isdigit() and int(raw) < int(iteration):
            rows.append((int(raw), entry.get("open_hash")))
    if not rows:
        return None
    rows.sort(key=lambda pair: pair[0])
    return rows[-1][1]


def append_history(path, row):
    entries = load_history(path)
    entries.append(row)
    write_json_atomic(path, entries)


HARNESS_ENFORCE = True
HARNESS_PATH = "scripts/record_run_terminal.sh"


def harness_identity():
    """R38-2: history binds a committed harness; a dirty scripts/ tree is not evidence."""
    status = subprocess.run(
        ["git", "status", "--porcelain", "--", "scripts/"],
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
        check=False,
    )
    dirty = bool(status.stdout.strip()) if status.returncode == 0 else True
    proc = subprocess.run(
        ["git", "rev-parse", "HEAD:%s" % HARNESS_PATH],
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
        check=False,
    )
    value = proc.stdout.strip() if proc.returncode == 0 else ""
    sha = value if re.match(r"^[0-9a-f]{40}$", value) else None
    return sha, dirty


def find_iteration_row(history, iteration):
    matches = [
        entry
        for entry in history
        if isinstance(entry, dict)
        and entry.get("event", "round") == "round"
        and str(entry.get("iteration")) == str(iteration)
    ]
    return matches


def record_history(history_path, run_id, iteration, state, generated_at=None, extra=None,
                   predicate_version=PREDICATE_VERSION, backfilled_from_ref=None):
    """Append one v2 round row; dedupe by iteration; rc 1 on conflicting hash."""
    if not str(iteration).isdigit():
        fail("iteration %r is not an integer" % iteration)
        return 1
    if HARNESS_ENFORCE:
        harness_sha, harness_dirty = harness_identity()
        if harness_dirty:
            fail(
                "scripts/ is dirty; R38-2 requires --record-history/--backfill on a committed "
                "harness (history not appended)"
            )
            return 1
        if harness_sha is None:
            fail("cannot resolve HEAD:%s (history not appended)" % HARNESS_PATH)
            return 1
    else:
        harness_sha, harness_dirty = "0" * 40, False
    history = load_history(history_path)
    matches = find_iteration_row(history, iteration)
    if matches:
        if any(row.get("open_hash") == state["hash"] for row in matches):
            print("[OK] history already records iteration=%s open_hash=%s (no-op)" % (iteration, state["hash"]))
            return 0
        fail(
            "history already records iteration=%s with a different open_hash; refusing to overwrite"
            % iteration
        )
        return 1
    rounds = rounds_for(history, predicate_version, iteration, state["hash"], hypothetical=False)
    if rounds is None:
        rounds = rounds_for(history, predicate_version, iteration, state["hash"], hypothetical=True)
    row = {
        "schema": SCHEMA_VERSION,
        "run_id": run_id,
        "iteration": str(iteration),
        "event": "round",
        "predicate_version": predicate_version,
        "open_hash": state["hash"],
        "eligible_count": state["eligible_count"],
        "terminal_ids": [entry.get("id") for entry in state["terminating"]],
        "previous_open_hash": previous_open_hash(history, iteration),
        "rounds_same": rounds if state["eligible_count"] else 0,
        "generated_at": generated_at or utc_now(),
        "harness_sha": harness_sha,
        "harness_dirty": harness_dirty,
    }
    if extra:
        row.update(extra)
    if backfilled_from_ref:
        row["backfilled_from_ref"] = backfilled_from_ref
    append_history(history_path, row)
    print(
        "[OK] recorded %s: iteration=%s event=round eligible=%d open_hash=%s previous=%s rounds_same=%d"
        % (
            history_path,
            iteration,
            state["eligible_count"],
            state["hash"],
            row["previous_open_hash"],
            row["rounds_same"],
        )
    )
    return 0


def termination_holds(state, rounds):
    return state["eligible_count"] > 0 and rounds is not None and rounds >= 2


def stale_terminal(out_path, run_id, iteration, state, predicate_version=PREDICATE_VERSION):
    """True when out/run-terminal.json exists without a termination condition."""
    if not os.path.exists(out_path):
        return False, "no terminal file"
    history = load_history(os.environ.get("RB_RUN_TERMINAL_HISTORY", "out/not-proven-history.json"))
    rounds = rounds_for(history, predicate_version, iteration, state["hash"], hypothetical=True)
    if termination_holds(state, rounds):
        return False, "termination condition holds (rounds_same=%s)" % rounds
    return True, "termination condition no longer holds (T empty=%s, rounds_same=%s)" % (
        state["eligible_count"] == 0,
        rounds,
    )


def required_evidence(state, run_levels):
    out = list(run_levels)
    for entry in state["terminating"]:
        kind = entry.get("closeable_by")
        item_id = entry.get("id", "?")
        if kind == "local":
            out.append("%s: local execution-surface evidence (artifact:<path>@sha256:<hex> or gate: pN)" % item_id)
        elif kind == "hardware":
            out.append("%s: hardware case %s" % (item_id, entry.get("hardware_case_id") or "<unknown>"))
        elif kind == "never":
            out.append("%s: operator decision reference (%s)" % (item_id, entry.get("evidence_pointer") or "<missing>"))
        else:
            out.append("%s: unknown closeable_by %r" % (item_id, kind))
    return out


def gate_errors(gate_dir):
    errors = []
    for phase in GATE_PHASES:
        path = os.path.join(gate_dir, "gate-%s.json" % phase)
        if not os.path.isfile(path):
            errors.append("missing %s for DONE" % path)
            continue
        try:
            row = load_json(path)
        except (OSError, ValueError) as exc:
            errors.append("cannot parse %s: %s" % (path, exc))
            continue
        if row.get("gate_exit") != 0:
            errors.append("%s gate_exit=%r" % (path, row.get("gate_exit")))
        if row.get("rollback_verified") is not True:
            errors.append("%s rollback_verified is not true" % path)
    return errors


def done_errors(gate_dir):
    """A9/§终态判定 (19th revision): machine-readable DONE inputs.

    DONE iff ``gate-summary.json.all_green==true`` AND
    ``gate-p22.json.gate_exit==0`` AND ``p21_status==PASS`` AND the aggregate
    ``not-proven.json`` has zero open ``local`` and zero open ``phase`` items.
    """
    errors = []
    summary_path = os.path.join(gate_dir, "gate-summary.json")
    if not os.path.isfile(summary_path):
        errors.append("DONE requires %s with all_green==true" % summary_path)
    else:
        try:
            summary = load_json(summary_path)
        except (OSError, ValueError) as exc:
            errors.append("cannot parse %s: %s" % (summary_path, exc))
            summary = {}
        if summary.get("all_green") is not True:
            errors.append("%s all_green is not true" % summary_path)
        if summary.get("p21_status") != "PASS":
            errors.append("%s p21_status is %r, not PASS" % (summary_path, summary.get("p21_status")))
    p22_path = os.path.join(gate_dir, "gate-p22.json")
    if not os.path.isfile(p22_path):
        errors.append("DONE requires %s" % p22_path)
    else:
        try:
            p22 = load_json(p22_path)
        except (OSError, ValueError) as exc:
            errors.append("cannot parse %s: %s" % (p22_path, exc))
            p22 = {}
        if p22.get("gate_exit") != 0:
            errors.append("%s gate_exit=%r (DONE needs 0)" % (p22_path, p22.get("gate_exit")))
    aggregate_path = os.path.join(gate_dir, "not-proven.json")
    if not os.path.isfile(aggregate_path):
        errors.append("DONE requires the aggregate %s" % aggregate_path)
    else:
        try:
            aggregate = load_json(aggregate_path)
        except (OSError, ValueError) as exc:
            errors.append("cannot parse %s: %s" % (aggregate_path, exc))
            aggregate = {}
        items = aggregate.get("items") if isinstance(aggregate, dict) else None
        if not isinstance(items, list):
            errors.append("%s must be an object with items[]" % aggregate_path)
            items = []
        open_local = [
            item
            for item in items
            if isinstance(item, dict) and item.get("status") == "open" and item.get("closeable_by") == "local"
        ]
        open_phase = [
            item
            for item in items
            if isinstance(item, dict) and item.get("status") == "open" and item.get("closeable_by") == "phase"
        ]
        if open_local or open_phase:
            errors.append(
                "%s still has open local=%d / phase=%d item(s) at DONE"
                % (aggregate_path, len(open_local), len(open_phase))
            )
    return errors


def items_at_ref(ref):
    listing = git_text("ls-tree", "-r", "--name-only", ref, "--", "out")
    if listing is None:
        raise RuntimeError("cannot list out/ at %s" % ref)
    items = []
    errors = []
    for path in sorted(item.strip() for item in listing.splitlines() if item.strip()):
        base = os.path.basename(path)
        if not (base.startswith("not-proven-p") and base.endswith(".json")) and base != "not-proven-run.json":
            continue
        raw = git_text("show", "%s:%s" % (ref, path))
        if raw is None:
            errors.append("cannot read %s at %s" % (path, ref))
            continue
        try:
            document = json.loads(raw)
        except ValueError as exc:
            errors.append("cannot parse %s at %s: %s" % (path, ref, exc))
            continue
        if not isinstance(document, dict) or not isinstance(document.get("items"), list):
            errors.append("%s at %s is not a not-proven object with items[]" % (path, ref))
            continue
        for item in document["items"]:
            errors.extend(validate_item(item, "%s@%s" % (path, ref)))
            if isinstance(item, dict):
                items.append((path, item))
    terminating = []
    for path, item in items:
        if item.get("status") != "open":
            continue
        if path.endswith("not-proven-run.json"):
            if not pointer_obtainable(item.get("evidence_pointer")):
                errors.append("%s item %r at %s needs an obtainable pointer" % (path, item.get("id"), ref))
                continue
            terminating.append(hash_entry(item, "run"))
        elif item.get("closeable_by") in TERMINATING_CLOSEABLE:
            terminating.append(hash_entry(item, "phase"))
    terminating.sort(key=lambda entry: str(entry.get("id")))
    for entry in terminating:
        entry.pop("origin", None)
    return terminating, errors


def ref_timestamp(ref):
    raw = git_text("show", "-s", "--format=%cI", ref)
    if not raw or not raw.strip():
        return None
    try:
        stamp = datetime.datetime.fromisoformat(raw.strip())
    except ValueError:
        return None
    return stamp.astimezone(datetime.timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z")


def legacy_rounds_before(history):
    """Largest consecutive same-hash count among legacy (no predicate_version) rows."""
    rows = [entry for entry in history if isinstance(entry, dict) and "predicate_version" not in entry]
    rows.sort(key=lambda row: int(str(row.get("iteration", "0"))) if str(row.get("iteration", "")).isdigit() else 0)
    if not rows:
        return 0, None, []
    last = rows[-1]
    hash_value = last.get("open_hash")
    # Audit count: every legacy row (duplicates included) with the same hash,
    # so the value matches what the v1 implementation reported.
    count = 0
    for row in reversed(rows):
        if row.get("open_hash") != hash_value:
            break
        count += 1
    duplicates = []
    seen = {}
    for row in rows:
        raw = str(row.get("iteration"))
        seen[raw] = seen.get(raw, 0) + 1
    for raw in sorted(seen, key=lambda value: int(value) if value.isdigit() else 0):
        if seen[raw] > 1:
            duplicates.append(raw)
    return count, hash_value, duplicates


def build_status(history_path, status, reason, out_path, state, gate_dir, rounds_raw, commits,
                 run_id, iteration, run_levels):
    errors = list(state["errors"])
    if status not in STATUSES:
        errors.append("--status %r must be DONE or TERMINATED_BLOCKED" % status)
    if not isinstance(reason, str) or not reason.strip():
        errors.append("--reason must be a non-empty string")
    history = load_history(history_path)
    rounds = rounds_for(history, PREDICATE_VERSION, iteration, state["hash"], hypothetical=False)
    if rounds is None:
        errors.append(
            "current iteration %s is not recorded in %s with open_hash=%s; run --record-history first"
            % (iteration, history_path, state["hash"])
        )
        rounds = 0
    if rounds_raw:
        try:
            declared = int(rounds_raw, 10)
        except ValueError:
            errors.append("--rounds-same %r is not an integer" % rounds_raw)
        else:
            if declared != rounds:
                errors.append("--rounds-same %d does not match %s (%d)" % (declared, history_path, rounds))
    if status == "TERMINATED_BLOCKED":
        if state["eligible_count"] == 0:
            errors.append(
                "TERMINATED_BLOCKED rejected: termination set T is empty "
                "(closeable_by=phase never terminates a run; PLAN §Goal)"
            )
        if rounds < 2:
            errors.append(
                "TERMINATED_BLOCKED requires T's stable hash on >= 2 distinct consecutive iterations (got %d)"
                % rounds
            )
    elif status == "DONE":
        # A34.10 (28th/35th revision): deferred and waived may stay non-empty
        # when fully listed; phase commitments (open closeable_by=phase) may not.
        if state["eligible_count"] or state["phase_commitments"]:
            errors.append(
                "DONE requires T==0 and phase_commitments==0 (T=%d, phase_commitments=%d)"
                % (state["eligible_count"], len(state["phase_commitments"]))
            )
        if (state["deferred"] or state["waived"]) and NON_PRODUCTION_SENTENCE not in reason:
            errors.append(
                "DONE with deferred/waived items requires reason to contain %r (A34.10)"
                % NON_PRODUCTION_SENTENCE
            )
        errors.extend(gate_errors(gate_dir))
        errors.extend(done_errors(gate_dir))
    if errors:
        return None, errors
    payload = {
        "status": status,
        "reason": reason,
        "predicate_version": PREDICATE_VERSION,
        "eligible_count": state["eligible_count"],
        "open_not_proven": [
            {
                "id": entry.get("id"),
                "closeable_by": entry.get("closeable_by"),
                "close_by_phase": entry.get("close_by_phase"),
                "hardware_case_id": entry.get("hardware_case_id"),
                "evidence": entry.get("evidence_pointer"),
            }
            for entry in state["terminating"]
        ],
        "phase_commitments": [
            {
                "id": item.get("id"),
                "close_by_phase": item.get("close_by_phase"),
                "owner": item.get("owner"),
            }
            for item in sorted(state["phase_commitments"], key=lambda entry: str(entry.get("id")))
        ],
        "deferred_not_proven": [
            {
                "id": item.get("id"),
                "closeable_by": item.get("closeable_by"),
                "missing": list(item.get("missing") or []),
                "executed_rc": item.get("executed_rc"),
                "probe_artifact": item.get("probe_artifact"),
                "deferred": item.get("deferred"),
            }
            for item in sorted(state["deferred"], key=lambda entry: str(entry.get("id")))
        ],
        "waived_not_proven": [
            {"id": item.get("id"), "closeable_by": item.get("closeable_by")}
            for item in sorted(state["waived"], key=lambda entry: str(entry.get("id")))
        ],
        "required_evidence": required_evidence(state, run_levels),
        "run_level": list(run_levels),
        "open_hash": state["hash"],
        "previous_open_hash": previous_open_hash(history, iteration),
        "rounds_same": rounds,
        "decided_at": utc_now(),
        "commits": commits,
    }
    return payload, []


def clear_terminal(history_path, out_path, reason, run_id, iteration, state):
    if not isinstance(reason, str) or not reason.strip():
        fail("--clear-terminal requires --reason <text>")
        return 1
    if not os.path.exists(out_path):
        print("[OK] %s does not exist; nothing to clear" % out_path)
        return 0
    rounds = rounds_for(load_history(history_path), PREDICATE_VERSION, iteration, state["hash"], hypothetical=True)
    if termination_holds(state, rounds):
        fail("termination condition holds (rounds_same=%s); --clear-terminal refuses to unlink" % rounds)
        return 1
    history = load_history(history_path)
    row = {
        "schema": SCHEMA_VERSION,
        "run_id": run_id,
        "iteration": str(iteration),
        "event": "terminal_invalidated",
        "predicate_version": PREDICATE_VERSION,
        "open_hash": state["hash"],
        "eligible_count": state["eligible_count"],
        "terminal_ids": [entry.get("id") for entry in state["terminating"]],
        "previous_open_hash": previous_open_hash(history, iteration),
        "rounds_same": 0,
        "reason": reason,
        "generated_at": utc_now(),
    }
    append_history(history_path, row)
    os.unlink(out_path)
    print("[OK] appended event=terminal_invalidated and removed %s (reason=%s)" % (out_path, reason))
    return 0


def migrate(history_path, decision, plan_commit, rounds_before, run_id, iteration, state):
    errors = []
    if not decision_resolves(decision):
        errors.append("--decision %r does not resolve in git" % decision)
    if not plan_commit:
        errors.append("--plan-commit is required")
    elif not decision_resolves("%s:PLAN.md" % plan_commit):
        errors.append("--plan-commit %r does not resolve as <sha>:PLAN.md" % plan_commit)
    history = load_history(history_path)
    if any(isinstance(entry, dict) and entry.get("event") == "migration"
           and entry.get("predicate_version") == PREDICATE_VERSION for entry in history):
        print("[OK] migration to %s already recorded (no-op)" % PREDICATE_VERSION)
        return 0
    legacy_count, legacy_hash, duplicates = legacy_rounds_before(history)
    if rounds_before:
        try:
            declared = int(rounds_before, 10)
        except ValueError:
            errors.append("--rounds-same-before %r is not an integer" % rounds_before)
        else:
            if declared != legacy_count:
                errors.append(
                    "--rounds-same-before %d does not match legacy history (%d)" % (declared, legacy_count)
                )
    if errors:
        for message in errors:
            fail(message)
        return 1
    row = {
        "schema": SCHEMA_VERSION,
        "run_id": run_id,
        "iteration": str(iteration),
        "event": "migration",
        "predicate_version": PREDICATE_VERSION,
        "open_hash": state["hash"],
        "eligible_count": state["eligible_count"],
        "terminal_ids": [],
        "previous_open_hash": legacy_hash,
        "rounds_same": 0,
        "migration": {
            "from_predicate": "run-terminal-v1",
            "previous_open_hash": legacy_hash,
            "rounds_same_before": legacy_count,
            "decision": decision,
            "plan_commit": plan_commit,
            "deduped_iterations": duplicates,
        },
        "generated_at": utc_now(),
    }
    append_history(history_path, row)
    print(
        "[OK] appended event=migration predicate_version=%s rounds_same_before=%d deduped=%s"
        % (PREDICATE_VERSION, legacy_count, ",".join(duplicates) or "-")
    )
    return 0


def run_selftest():
    global HARNESS_ENFORCE
    # The selftest exercises the history state machine in-process; production
    # callers keep the R38-2 clean-harness enforcement (HARNESS_ENFORCE=True).
    HARNESS_ENFORCE = False
    tempdir = pathlib.Path(tempfile.mkdtemp(prefix=".run-terminal-selftest-"))
    history_path = str(tempdir / "history.json")
    os.environ["RB_RUN_TERMINAL_HISTORY"] = history_path
    np_dir = tempdir / "not-proven"
    gate_dir = tempdir / "gates"
    out_path = tempdir / "run-terminal.json"
    np_dir.mkdir()
    gate_dir.mkdir()
    failures = 0

    def check(name, condition, detail=""):
        nonlocal failures
        if condition:
            print("[OK] selftest %r" % name)
        else:
            failures += 1
            print("[FAIL] selftest %r %s" % (name, detail), file=sys.stderr)

    def write_phase(name, items):
        (np_dir / name).write_text(json.dumps({"phase": name[11:-5], "items": items}), encoding="utf-8")

    def local_item(item_id="p0-b1", status="open"):
        return {
            "id": item_id,
            "phase": "p0",
            "item": "cargo check --workspace failed on host",
            "closeable_by": "local",
            "close_by_phase": None,
            "owner": None,
            "hardware_case_id": None,
            "status": status,
            "missing": ["rustc 1.95.0 linux target"],
            "rerun_predicate": "linux-gate rust_ci.sh rc=0",
            "evidence": "artifact: out/gate.log@sha256:" + "0" * 64,
        }

    def phase_commit(item_id="p0-b6"):
        return {
            "id": item_id,
            "phase": "p0",
            "item": "decoder semantics proven by p7 fixture",
            "closeable_by": "phase",
            "close_by_phase": "p7",
            "owner": "motor-conductor",
            "hardware_case_id": None,
            "status": "open",
            "evidence": "gate: p7",
        }

    # 1. Only a phase commitment => T empty, TERMINATED_BLOCKED rejected.
    write_phase("not-proven-p0.json", [phase_commit()])
    state = collect(str(np_dir))
    check("phase-only T is empty", state["eligible_count"] == 0 and not state["errors"], str(state["errors"]))
    record_history(history_path, "selftest", 1, state)
    harness_rows = find_iteration_row(load_history(history_path), 1)
    check(
        "history row binds harness_sha and harness_dirty=false (R38-2)",
        bool(harness_rows)
        and bool(re.match(r"^[0-9a-f]{40}$", str(harness_rows[0].get("harness_sha", ""))))
        and harness_rows[0].get("harness_dirty") is False,
        repr(harness_rows),
    )
    record_history(history_path, "selftest", 2, state)
    payload, errors = build_status(history_path, "TERMINATED_BLOCKED", "x", str(out_path), state,
                                   str(gate_dir), None, ["abcdef0"], "selftest", 2, [])
    check("phase-only never terminates", payload is None and any("T is empty" in item for item in errors), str(errors))

    # 2. T empty across many rounds still refuses.
    for iteration in range(3, 6):
        record_history(history_path, "selftest", iteration, state)
    payload, errors = build_status(history_path, "TERMINATED_BLOCKED", "x", str(out_path), state,
                                   str(gate_dir), None, ["abcdef0"], "selftest", 5, [])
    check("empty T across 5 rounds refuses", payload is None, str(errors))

    # 3. One local item across two distinct iterations terminates.
    if os.path.exists(history_path):
        os.unlink(history_path)
    if out_path.exists():
        out_path.unlink()
    write_phase("not-proven-p0.json", [local_item()])
    state = collect(str(np_dir))
    check("local item enters T", state["eligible_count"] == 1 and not state["errors"], str(state["errors"]))
    # A34.3d (21st revision): a look-alike file must not be read as a phase document.
    duplicate = np_dir / "not-proven-p0.items.json"
    duplicate.write_text(json.dumps({"phase": "p0", "items": [local_item()]}), encoding="utf-8")
    state = collect(str(np_dir))
    check(
        "look-alike not-proven file does not duplicate T",
        state["eligible_count"] == 1 and [entry["id"] for entry in state["terminating"]] == ["p0-b1"],
        "%s %s" % (state["eligible_count"], [entry.get("id") for entry in state["terminating"]]),
    )
    duplicate.unlink()
    record_history(history_path, "selftest", 10, state)
    record_history(history_path, "selftest", 11, state)
    payload, errors = build_status(history_path, "TERMINATED_BLOCKED", "x", str(out_path), state,
                                   str(gate_dir), None, ["abcdef0"], "selftest", 11, [])
    check("local item 2 rounds terminates", payload is not None and payload["rounds_same"] == 2, str(errors))
    if payload is not None:
        write_json_atomic(str(out_path), payload)

    # 4. Duplicate rows for one iteration count once.
    history = load_history(history_path)
    history.append(dict(history[-1]))
    write_json_atomic(history_path, history)
    rounds = rounds_for(load_history(history_path), PREDICATE_VERSION, 11, state["hash"])
    check("duplicate iteration counts once", rounds == 2, "rounds=%r" % rounds)

    # 5. Same iteration with a different hash is refused.
    other = dict(state)
    other["hash"] = "f" * 64
    code = record_history(history_path, "selftest", 11, other)
    check("same iteration different hash refused", code == 1)

    # 6. Non-consecutive iterations do not continue the count.
    if os.path.exists(history_path):
        os.unlink(history_path)
    record_history(history_path, "selftest", 20, state)
    record_history(history_path, "selftest", 22, state)
    rounds = rounds_for(load_history(history_path), PREDICATE_VERSION, 22, state["hash"])
    check("non-consecutive iterations rejected", rounds == 1, "rounds=%r" % rounds)
    payload, errors = build_status(history_path, "TERMINATED_BLOCKED", "x", str(out_path), state,
                                   str(gate_dir), None, ["abcdef0"], "selftest", 22, [])
    check("non-consecutive cannot terminate", payload is None, str(errors))

    # 7. Migration row keeps the legacy count for audit without extending or resetting.
    if os.path.exists(history_path):
        os.unlink(history_path)
    legacy_state = dict(state)
    legacy_rows = [
        {"run_id": "selftest", "iteration": str(iteration), "open_hash": legacy_state["hash"], "generated_at": utc_now()}
        for iteration in (8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13, 14, 14)
    ]
    write_json_atomic(history_path, legacy_rows)
    empty_state = {"hash": normalized_hash([]), "eligible_count": 0, "terminating": []}
    code = migrate(history_path, "HEAD:PLAN.md", git_text("rev-parse", "HEAD").strip(), "13", "selftest", 15, empty_state)
    check("migration recorded with legacy count", code == 0)
    rounds = rounds_for(load_history(history_path), PREDICATE_VERSION, 15, legacy_state["hash"])
    check("migration row does not extend legacy count", rounds in (None, 0), "rounds=%r" % rounds)

    # 8. B5 decided never enters the hash.
    if os.path.exists(history_path):
        os.unlink(history_path)
    run_doc = {
        "schema": 1,
        "items": [
            {
                "id": "B5",
                "item": "driver cargo test -q is red on host (platform)",
                "closeable_by": "never",
                "status": "decided",
                "evidence_pointer": "decision: HEAD:PLAN.md",
                "decision": "HEAD:PLAN.md",
                "owner": "p0",
                "missing": [],
                "rerun_predicate": "n/a",
            }
        ],
    }
    (np_dir / "not-proven-run.json").write_text(json.dumps(run_doc), encoding="utf-8")
    state_with_b5 = collect(str(np_dir))
    check("decided B5 stays out of T", state_with_b5["eligible_count"] == 1 and not state_with_b5["errors"],
          str(state_with_b5["errors"]))

    # 9. Open run-level item without an obtainable pointer is a schema violation.
    run_doc["items"][0]["status"] = "open"
    run_doc["items"][0]["evidence_pointer"] = "artifact: out/definitely-missing.bin@sha256:" + "0" * 64
    (np_dir / "not-proven-run.json").write_text(json.dumps(run_doc), encoding="utf-8")
    bad_state = collect(str(np_dir))
    check("open run item without pointer rejected", bool(bad_state["errors"]), str(bad_state["errors"]))
    (np_dir / "not-proven-run.json").unlink()

    # 10. Stale terminal file makes --record-history rc=4 (history unchanged).
    write_phase("not-proven-p0.json", [phase_commit()])
    write_json_atomic(str(out_path), {"status": "TERMINATED_BLOCKED"})
    if os.path.exists(history_path):
        os.unlink(history_path)
    stale_state = collect(str(np_dir))
    stale, reason = stale_terminal(str(out_path), "selftest", 30, stale_state)
    check("stale terminal detected", stale, reason)
    before = load_history(history_path)
    code = 4 if stale else record_history(history_path, "selftest", 30, stale_state)
    check("stale record-history returns 4 without history row", code == 4 and len(load_history(history_path)) == len(before))

    # 11. --clear-terminal removes the file and appends a history row.
    code = clear_terminal(history_path, str(out_path), "stale v1 product", "selftest", 30, stale_state)
    events = [entry.get("event") for entry in load_history(history_path)]
    check("clear-terminal unlinks with audit row", code == 0 and not out_path.exists()
          and events.count("terminal_invalidated") == 1, "events=%r" % events)

    # 12. --clear-terminal refuses when the termination condition holds.
    write_phase("not-proven-p0.json", [local_item()])
    state = collect(str(np_dir))
    if os.path.exists(history_path):
        os.unlink(history_path)
    record_history(history_path, "selftest", 40, state)
    record_history(history_path, "selftest", 41, state)
    write_json_atomic(str(out_path), {"status": "TERMINATED_BLOCKED"})
    code = clear_terminal(history_path, str(out_path), "should refuse", "selftest", 41, state)
    check("clear-terminal refuses live terminal", code == 1 and out_path.exists())

    # 13. Unresolvable user decision is rejected.
    bad_decision_state = collect(str(np_dir), decision_id="deadbeef:missing.md")
    check("unresolvable decision rejected", bool(bad_decision_state["errors"]))
    good_decision_state = collect(str(np_dir), decision_id="HEAD:PLAN.md")
    check("resolvable decision enters T", good_decision_state["eligible_count"] == 2, str(good_decision_state["errors"]))

    # 14. Run-level prose does not change the hash; only pointers do.
    base_hash = state["hash"]
    payload_a, _ = build_status(history_path, "TERMINATED_BLOCKED", "x", str(out_path), state,
                                str(gate_dir), None, ["abcdef0"], "selftest", 41, [])
    payload_b, _ = build_status(history_path, "TERMINATED_BLOCKED", "y", str(out_path), state,
                                str(gate_dir), None, ["abcdef0"], "selftest", 41,
                                ["run-level note that must not enter the hash"])
    check("required_evidence prose never enters hash", payload_a is not None and payload_b is not None
          and payload_a["open_hash"] == base_hash == payload_b["open_hash"])

    # 15. DONE requires every gate and no open items.
    empty_dir = tempdir / "empty2"
    empty_dir.mkdir()
    for index in range(23):
        (gate_dir / ("gate-p%d.json" % index)).write_text(
            json.dumps({"phase": "p%d" % index, "gate_exit": 0, "rollback_verified": True}),
            encoding="utf-8",
        )
    empty_state = collect(str(empty_dir))
    for iteration in (50, 51):
        record_history(history_path, "selftest", iteration, empty_state)
    (gate_dir / "gate-summary.json").write_text(
        json.dumps({"all_green": True, "p21_status": "PASS"}), encoding="utf-8"
    )
    (gate_dir / "not-proven.json").write_text(json.dumps({"items": []}), encoding="utf-8")
    payload, errors = build_status(history_path, "DONE", "done", str(out_path), empty_state,
                                   str(gate_dir), None, ["abcdef0"], "selftest", 51, [])
    check("DONE accepted with all gates green", payload is not None, str(errors))
    payload, errors = build_status(history_path, "DONE", "done", str(out_path), state,
                                   str(gate_dir), None, ["abcdef0"], "selftest", 51, [])
    check("DONE rejected with open local", payload is None, str(errors))
    (gate_dir / "gate-summary.json").write_text(
        json.dumps({"all_green": False, "p21_status": "PASS"}), encoding="utf-8"
    )
    payload, errors = build_status(history_path, "DONE", "done", str(out_path), empty_state,
                                   str(gate_dir), None, ["abcdef0"], "selftest", 51, [])
    check("DONE rejected when gate-summary all_green is false", payload is None, str(errors))
    (gate_dir / "gate-summary.json").write_text(
        json.dumps({"all_green": True, "p21_status": "BLOCKED"}), encoding="utf-8"
    )
    payload, errors = build_status(history_path, "DONE", "done", str(out_path), empty_state,
                                   str(gate_dir), None, ["abcdef0"], "selftest", 51, [])
    check("DONE rejected when p21 is not PASS", payload is None, str(errors))
    (gate_dir / "gate-summary.json").write_text(
        json.dumps({"all_green": True, "p21_status": "PASS"}), encoding="utf-8"
    )
    p22_path = gate_dir / "gate-p22.json"
    p22_document = p22_path.read_text(encoding="utf-8")
    p22_path.write_text(
        json.dumps({"phase": "p22", "gate_exit": 1, "rollback_verified": True}), encoding="utf-8"
    )
    payload, errors = build_status(history_path, "DONE", "done", str(out_path), empty_state,
                                   str(gate_dir), None, ["abcdef0"], "selftest", 51, [])
    check("DONE rejected when gate-p22 is not green", payload is None, str(errors))
    p22_path.write_text(p22_document, encoding="utf-8")
    (gate_dir / "not-proven.json").write_text(
        json.dumps({"items": [{"id": "p0-b1", "status": "open", "closeable_by": "local"}]}),
        encoding="utf-8",
    )
    payload, errors = build_status(history_path, "DONE", "done", str(out_path), empty_state,
                                   str(gate_dir), None, ["abcdef0"], "selftest", 51, [])
    check("DONE rejected when aggregate has an open local", payload is None, str(errors))
    (gate_dir / "not-proven.json").write_text(json.dumps({"items": []}), encoding="utf-8")

    # 16. A34.10 field split: phase_commitments / deferred_not_proven / waived_not_proven.
    defer_dir = tempdir / "deferred"
    defer_dir.mkdir()
    probe_path = tempdir / "probe.log"
    probe_path.write_text("execution-layer probe\n", encoding="utf-8")
    probe_digest = hashlib.sha256(probe_path.read_bytes()).hexdigest()
    probe_pointer = "artifact:%s@sha256:%s" % (probe_path, probe_digest)

    def deferred_item(item_id="p7-b1", probe=None):
        return {
            "id": item_id,
            "phase": "p7",
            "item": "NPU virtual inference requires the 910B board",
            "closeable_by": "local",
            "close_by_phase": None,
            "owner": "p7",
            "hardware_case_id": None,
            "status": "deferred",
            "evidence": "artifact: out/gate.log@sha256:" + "0" * 64,
            "missing": ["npu-smi"],
            "rerun_predicate": "bash workflow/linux-gate.sh --exec scripts/p7_gate.sh on 910B",
            "executed_rc": 0,
            "probe_artifact": probe if probe is not None else probe_pointer,
            "deferred": {
                "decision_id": "HEAD:PLAN.md",
                "decided_at": "2026-11-16T00:00:00Z",
                "probe_artifact": probe if probe is not None else probe_pointer,
                "rerun_predicate": "bash workflow/linux-gate.sh --exec scripts/p7_gate.sh",
                "owner": "p7",
            },
        }

    def waived_item(item_id="p7-b9", signed=True):
        return {
            "id": item_id,
            "phase": "p7",
            "item": "hardware-only observation waived by operators",
            "closeable_by": "never",
            "close_by_phase": None,
            "owner": "p7",
            "hardware_case_id": None,
            "status": "waived",
            "evidence": "decision: HEAD:PLAN.md",
            "waiver": {
                "signed_by": ["operator-a", "operator-b"] if signed else ["operator-a"],
                "decision_id": "HEAD:PLAN.md",
            },
        }

    (defer_dir / "not-proven-p7.json").write_text(
        json.dumps({"phase": "p7", "items": [deferred_item()]}), encoding="utf-8"
    )
    deferred_state = collect(str(defer_dir))
    check(
        "legal deferred stays out of T and is listed",
        not deferred_state["errors"] and deferred_state["eligible_count"] == 0
        and [item.get("id") for item in deferred_state["deferred"]] == ["p7-b1"],
        str(deferred_state["errors"]),
    )
    if os.path.exists(history_path):
        os.unlink(history_path)
    record_history(history_path, "selftest", 60, deferred_state)
    done_reason = "complete; " + NON_PRODUCTION_SENTENCE
    payload, errors = build_status(history_path, "DONE", done_reason, str(out_path), deferred_state,
                                   str(gate_dir), None, ["abcdef0"], "selftest", 60, [])
    check(
        "DONE accepted with legal deferred listed",
        payload is not None and len(payload["deferred_not_proven"]) == 1
        and payload["phase_commitments"] == [],
        str(errors),
    )
    bad_probe = deferred_item()
    del bad_probe["deferred"]["probe_artifact"]
    (defer_dir / "not-proven-p7.json").write_text(
        json.dumps({"phase": "p7", "items": [bad_probe]}), encoding="utf-8"
    )
    bad_state = collect(str(defer_dir))
    check(
        "deferred missing probe_artifact is rejected",
        any("probe_artifact" in message for message in bad_state["errors"]),
        str(bad_state["errors"]),
    )
    (defer_dir / "not-proven-p7.json").write_text(
        json.dumps({"phase": "p7", "items": [waived_item()]}), encoding="utf-8"
    )
    waived_state = collect(str(defer_dir))
    check(
        "legal waived stays out of T and is listed",
        not waived_state["errors"] and waived_state["eligible_count"] == 0
        and [item.get("id") for item in waived_state["waived"]] == ["p7-b9"],
        str(waived_state["errors"]),
    )
    if os.path.exists(history_path):
        os.unlink(history_path)
    record_history(history_path, "selftest", 61, waived_state)
    payload, errors = build_status(history_path, "DONE", done_reason, str(out_path), waived_state,
                                   str(gate_dir), None, ["abcdef0"], "selftest", 61, [])
    check(
        "DONE accepted with legal waived listed",
        payload is not None and len(payload["waived_not_proven"]) == 1,
        str(errors),
    )
    (defer_dir / "not-proven-p7.json").write_text(
        json.dumps({"phase": "p7", "items": [waived_item(signed=False)]}), encoding="utf-8"
    )
    unsigned_state = collect(str(defer_dir))
    check(
        "waived without double signature is rejected",
        any("double signature" in message for message in unsigned_state["errors"]),
        str(unsigned_state["errors"]),
    )
    (defer_dir / "not-proven-p7.json").write_text(
        json.dumps({"phase": "p7", "items": [phase_commit("p0-b6")]}), encoding="utf-8"
    )
    commitment_state = collect(str(defer_dir))
    if os.path.exists(history_path):
        os.unlink(history_path)
    record_history(history_path, "selftest", 62, commitment_state)
    payload, errors = build_status(history_path, "DONE", "done", str(out_path), commitment_state,
                                   str(gate_dir), None, ["abcdef0"], "selftest", 62, [])
    check(
        "open phase commitment blocks DONE",
        payload is None and any("phase_commitments" in message for message in errors),
        str(errors),
    )
    # DONE without the fixed sentence is rejected when deferred/waived are listed.
    if os.path.exists(history_path):
        os.unlink(history_path)
    (defer_dir / "not-proven-p7.json").write_text(
        json.dumps({"phase": "p7", "items": [deferred_item()]}), encoding="utf-8"
    )
    deferred_state = collect(str(defer_dir))
    record_history(history_path, "selftest", 63, deferred_state)
    payload, errors = build_status(history_path, "DONE", "done", str(out_path), deferred_state,
                                   str(gate_dir), None, ["abcdef0"], "selftest", 63, [])
    check(
        "DONE without the non-production sentence is rejected",
        payload is None and any(NON_PRODUCTION_SENTENCE in message for message in errors),
        str(errors),
    )

    for path in sorted(tempdir.rglob("*"), reverse=True):
        if path.is_file():
            path.unlink()
        elif path.is_dir():
            path.rmdir()
    tempdir.rmdir()
    if failures:
        print("[FAIL] run-terminal selftest: %d case(s) wrong" % failures, file=sys.stderr)
        return 1
    print("[OK] run-terminal selftest: v2 termination predicate counterexamples behaved as specified")
    return 0


def main(argv):
    mode = argv[0]
    if mode == "selftest":
        return run_selftest()
    history_path = os.environ.get("RB_RUN_TERMINAL_HISTORY", "out/not-proven-history.json")
    run_id = os.environ.get("RB_RUN_TERMINAL_RUN_ID", "unknown")
    iteration = os.environ.get("RB_RUN_TERMINAL_ITERATION", "unknown")
    decision = os.environ.get("RB_RUN_TERMINAL_TERMINATE_BY_DECISION", "")
    np_dir = argv[4] if len(argv) > 4 else "out"

    if mode == "clear":
        state = collect(np_dir)
        if state["errors"]:
            for message in state["errors"]:
                fail(message)
            return 1
        return clear_terminal(history_path, argv[3], argv[2], run_id, iteration, state)

    if mode == "migrate":
        state = collect(np_dir)
        return migrate(
            history_path,
            os.environ.get("RB_RUN_TERMINAL_MIGRATION_DECISION", ""),
            os.environ.get("RB_RUN_TERMINAL_PLAN_COMMIT", ""),
            os.environ.get("RB_RUN_TERMINAL_ROUNDS_SAME_BEFORE", ""),
            run_id,
            iteration,
            state,
        )

    if mode == "backfill":
        if iteration in ("", "unknown"):
            fail("--backfill requires --iteration <round>")
            return 2
        ref = os.environ.get("RB_RUN_TERMINAL_BACKFILL_REF", "HEAD") or "HEAD"
        try:
            terminating, errors = items_at_ref(ref)
        except RuntimeError as exc:
            fail(str(exc))
            return 2
        if errors:
            for message in errors:
                fail(message)
            return 1
        state = {"terminating": terminating, "hash": normalized_hash(terminating),
                 "eligible_count": len(terminating), "phase_commitments": [], "deferred": [],
                 "waived": [], "errors": []}
        existing = [entry for entry in load_history(history_path)
                    if isinstance(entry, dict) and str(entry.get("iteration")) == str(iteration)]
        if existing:
            if any(entry.get("open_hash") == state["hash"] for entry in existing):
                print("[OK] history already records iteration=%s open_hash=%s (no-op)" % (iteration, state["hash"]))
                return 0
            fail("history already records iteration=%s with a different hash" % iteration)
            return 1
        max_iteration = 0
        for entry in load_history(history_path):
            if isinstance(entry, dict) and str(entry.get("iteration", "")).isdigit():
                max_iteration = max(max_iteration, int(entry["iteration"]))
        if int(iteration) != max_iteration + 1:
            fail("--backfill iteration %s must be max+1 (%d) or already recorded" % (iteration, max_iteration + 1))
            return 1
        generated_at = os.environ.get("RB_RUN_TERMINAL_BACKFILL_GENERATED_AT") or ref_timestamp(ref)
        return record_history(history_path, run_id, iteration, state, generated_at=generated_at,
                              backfilled_from_ref=ref)

    state = collect(np_dir, decision_id=decision)

    if os.environ.get("RB_RUN_TERMINAL_RECORD_HISTORY") == "true":
        if state["errors"]:
            for message in state["errors"]:
                fail(message)
            return 1
        stale, reason = stale_terminal(argv[3], run_id, iteration, state)
        if stale:
            fail("stale out/run-terminal.json: %s; run --clear-terminal first (history not appended)" % reason)
            return 4
        return record_history(history_path, run_id, iteration, state)

    status, reason, out_path, _, gate_dir, rounds_raw = argv[1:7]
    commits = [item for item in argv[7:] if item]
    run_levels = [
        line
        for line in os.environ.get("RB_RUN_TERMINAL_RUN_LEVEL", "").splitlines()
        if line.strip()
    ]
    if state["errors"]:
        for message in state["errors"]:
            fail(message)
        return 1
    # Every --status run records this iteration first (idempotent, same hash = no-op).
    code = record_history(history_path, run_id, iteration, state)
    if code != 0:
        return code
    payload, errors = build_status(history_path, status, reason, out_path, state, gate_dir,
                                   rounds_raw, commits, run_id, iteration, run_levels)
    if errors:
        for message in errors:
            fail(message)
        return 1
    write_json_atomic(out_path, payload)
    print(
        "[OK] wrote %s: status=%s T=%d deferred=%d waived=%d rounds_same=%d"
        % (
            out_path,
            payload["status"],
            payload["eligible_count"],
            len(payload["deferred_not_proven"]),
            len(payload["waived_not_proven"]),
            payload["rounds_same"],
        )
    )
    return 0


sys.exit(main(sys.argv[1:]))
PY

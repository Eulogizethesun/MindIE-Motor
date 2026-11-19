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
# Phase gate aggregation (PLAN.md §Acceptance "每 phase 证据必须机读", first gate at p21).
#
#   bash scripts/write_gate_summary.sh --out out/gate-summary.json \
#       --not-proven out/not-proven.json --p21-result out/p21-result.json
#   bash scripts/write_gate_summary.sh --out out/gate-summary.json --p21-status BLOCKED
#   bash scripts/write_gate_summary.sh --selftest
#
# Reads out/gate-p0.json .. out/gate-p21.json (produced by
# scripts/record_phase_gate.sh) and writes one machine-readable summary. A missing
# phase row is a failure: the summary is never synthesized from prose or from a
# subset. `--p21-status BLOCKED` keeps the p21 row out of `all_green`; a p21 row can
# therefore record an honest BLOCKED without pretending the run is green.
#
# 11th revision: a CI evidence row must carry a job and at least one artifact with
# a sha256; host evidence must never be marked CI. On the PASS branch `all_green`
# additionally reads the not-proven aggregation (`--not-proven out/not-proven.json`)
# and requires zero open `ci`, `phase` and `hardware` items.
#
# 100th revision (p21 first batch): the PASS branch also reads
# `out/p21-result.json` and publishes `p21_hardware_overall` / `deferred_count`.
# A PASS without a result file, or with hardware_overall outside {PASS, DEFERRED},
# is invalid; `deferred_count` must equal `deferred_cases[]` length (A33).
#
# Exit 0 = summary written; 1 = invalid/missing evidence (nothing written); 2 = usage.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

MODE="write"
OUT="out/gate-summary.json"
GATE_DIR="out"
P21_STATUS=""
NOT_PROVEN=""
P21_RESULT="out/p21-result.json"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --out) OUT="${2:?--out requires a path}"; shift 2 ;;
        --out=*) OUT="${1#--out=}"; shift ;;
        --gate-dir) GATE_DIR="${2:?--gate-dir requires a path}"; shift 2 ;;
        --gate-dir=*) GATE_DIR="${1#--gate-dir=}"; shift ;;
        --not-proven) NOT_PROVEN="${2:?--not-proven requires a path}"; shift 2 ;;
        --not-proven=*) NOT_PROVEN="${1#--not-proven=}"; shift ;;
        --p21-result) P21_RESULT="${2:?--p21-result requires a path}"; shift 2 ;;
        --p21-result=*) P21_RESULT="${1#--p21-result=}"; shift ;;
        --p21-status) P21_STATUS="${2:?--p21-status requires a value}"; shift 2 ;;
        --p21-status=*) P21_STATUS="${1#--p21-status=}"; shift ;;
        --selftest) MODE="selftest"; shift ;;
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

PYTHON_BIN=""
for candidate in "${PYTHON_BIN:-}" python3 python; do
    [[ -n "${candidate}" ]] || continue
    command -v "${candidate}" >/dev/null 2>&1 || continue
    if "${candidate}" -c 'import sys; raise SystemExit(0 if sys.version_info >= (3, 9) else 1)' >/dev/null 2>&1; then
        PYTHON_BIN="${candidate}"
        break
    fi
done
if [[ -z "${PYTHON_BIN}" ]]; then
    echo "[FAIL] no Python >= 3.9 found; set PYTHON_BIN" >&2
    exit 2
fi

"${PYTHON_BIN}" -I - "${MODE}" "${OUT}" "${GATE_DIR}" "${P21_STATUS}" "${NOT_PROVEN}" "${P21_RESULT}" <<'PY'
import datetime
import hashlib
import json
import os
import re
import sys
import tempfile

PHASES = ["p%d" % index for index in range(22)]  # p0..p21
# 104th plan-audit: p0-p11 gates predate the linux-gate artifact rule (A9(c)
# grandfather). Their rows are still required, but their historical evidence
# pointers are not re-hashed against a reconstructed worktree.
HISTORICAL_PHASES = {"p%d" % index for index in range(0, 12)}
PHASE_RE = re.compile(r"^p(?:[0-9]|1[0-9]|2[0-1])$")
JOB_RE = re.compile(r"^[A-Za-z0-9_.-]+$")
SHA_RE = re.compile(r"^[0-9a-f]{64}$")
P21_STATUSES = {"PASS", "BLOCKED", "FAIL", "INVALID", "NOT_RUN"}
# A33: the hardware gate may conclude PASS or DEFERRED; both start p22.
P21_HARDWARE_STATUSES = {"PASS", "DEFERRED"}


def fail(message):
    print("[FAIL] %s" % message, file=sys.stderr)


LG_REQUIRED = ("runner", "host", "rustc", "source_head", "snapshot_sha", "snapshot_tree", "started_at")
ARTIFACT_PLATFORMS = {"win32", "linux"}


def validate_linux_gate_object(value, where):
    errors = []
    if not isinstance(value, dict):
        return ["%s must be a linux-gate object or 'host'" % where]
    if value.get("kind") != "linux-gate":
        errors.append("%s.kind must be 'linux-gate'" % where)
    for key in LG_REQUIRED:
        if not isinstance(value.get(key), str) or not value.get(key):
            errors.append("%s.%s is required for a linux-gate row" % (where, key))
    if value.get("finished_at") is not None and not isinstance(value.get("finished_at"), str):
        errors.append("%s.finished_at must be a string or null" % where)
    artifacts = value.get("artifacts")
    if not isinstance(artifacts, list) or not artifacts:
        errors.append("%s: a linux-gate row requires at least one artifact" % where)
    else:
        for index, artifact in enumerate(artifacts):
            if not isinstance(artifact, dict) or not isinstance(artifact.get("path"), str):
                errors.append("%s.artifacts[%d] needs a path" % (where, index))
                continue
            if not isinstance(artifact.get("sha256"), str) or not SHA_RE.match(artifact["sha256"]):
                errors.append("%s.artifacts[%d].sha256 must be a 64-hex digest" % (where, index))
            if artifact.get("platform") not in ARTIFACT_PLATFORMS:
                errors.append("%s.artifacts[%d].platform must be win32 or linux" % (where, index))
    return errors


def validate_row(document, path):
    errors = []
    if not isinstance(document, dict):
        return ["%s must contain a JSON object" % path]
    phase = document.get("phase")
    if not isinstance(phase, str) or not PHASE_RE.match(phase):
        errors.append("%s: invalid or missing phase" % path)
    gate_exit = document.get("gate_exit")
    if not isinstance(gate_exit, int) or isinstance(gate_exit, bool):
        errors.append("%s: gate_exit must be an integer" % path)
    rollback = document.get("rollback_verified")
    if not isinstance(rollback, bool):
        errors.append("%s: rollback_verified must be a boolean" % path)
    env = document.get("env")
    if env != "host":
        errors.extend(validate_linux_gate_object(env, "%s.env" % path))
    evidence = document.get("evidence")
    if not isinstance(evidence, list) or not evidence:
        errors.append("%s: evidence must be a non-empty array" % path)
    else:
        for index, row in enumerate(evidence):
            if row == "host" or (isinstance(row, dict) and row.get("kind") == "host"):
                continue
            errors.extend(validate_linux_gate_object(row, "%s.evidence[%d]" % (path, index)))
    if isinstance(env, dict):
        if isinstance(evidence, list):
            snapshots = {
                row.get("snapshot_sha")
                for row in evidence
                if isinstance(row, dict) and row.get("kind") == "linux-gate"
            }
            if env.get("snapshot_sha") not in snapshots:
                errors.append("%s: env.snapshot_sha is absent from evidence[]" % path)
    commits = document.get("commits")
    if not isinstance(commits, list) or not commits or not all(isinstance(item, str) and item for item in commits):
        errors.append("%s: commits must be a non-empty string array" % path)
    if "junit_sha256" not in document:
        errors.append("%s: junit_sha256 is required (null is allowed)" % path)
    elif document["junit_sha256"] is not None and not (
        isinstance(document["junit_sha256"], str) and SHA_RE.match(document["junit_sha256"])
    ):
        errors.append("%s: junit_sha256 must be null or a 64-hex digest" % path)
    if isinstance(gate_exit, int) and not isinstance(gate_exit, bool) and gate_exit != 0:
        failures = document.get("failure_artifacts")
        if not isinstance(failures, list) or not failures:
            errors.append(
                "%s: gate_exit=%d requires failure_artifacts[] (the run that decided the rc, A9)"
                % (path, gate_exit)
            )
        else:
            for index, artifact in enumerate(failures):
                where = "%s.failure_artifacts[%d]" % (path, index)
                if not isinstance(artifact, dict) or not isinstance(artifact.get("path"), str) or not artifact["path"]:
                    errors.append("%s needs a path" % where)
                elif not isinstance(artifact.get("sha256"), str) or not SHA_RE.match(artifact["sha256"]):
                    errors.append("%s.sha256 must be a 64-hex digest" % where)
    linux_junits = []
    sources = []
    if isinstance(env, dict):
        sources.append(env)
    if isinstance(evidence, list):
        sources.extend(row for row in evidence if isinstance(row, dict))
    for source in sources:
        for artifact in source.get("artifacts", []) or []:
            if (
                isinstance(artifact, dict)
                and artifact.get("platform") == "linux"
                and str(artifact.get("path", "")).endswith(".xml")
            ):
                linux_junits.append(artifact.get("path"))
    if linux_junits and document.get("junit_sha256") is not None:
        errors.append(
            "%s: artifacts[] carries a linux junit (%s); junit_sha256 must be null (A9)"
            % (path, linux_junits[0])
        )
    if linux_junits and document.get("junit_commit") is not None:
        errors.append(
            "%s: artifacts[] carries a linux junit (%s); junit_commit must be null (A9)"
            % (path, linux_junits[0])
        )
    schema = document.get("schema")
    if not isinstance(schema, int) or isinstance(schema, bool) or schema < 3:
        errors.append(
            "%s: schema must be an integer >= 3 (legacy gates are invalid; re-record with A9, 19th revision)"
            % path
        )
    else:
        errors.extend(validate_acceptance(document.get("acceptance"), path, document))
        errors.extend(validate_rollback_registration(document, path))
    return errors


def _pointer_digest(pointer):
    if "@sha256:" not in pointer:
        return None, None
    return tuple(pointer.rsplit("@sha256:", 1))


def validate_acceptance(acceptance, path, document):
    """A9 (19th revision): every gate row binds acceptance pointers.

    ``host:`` pointers must belong to a host evidence row; ``artifact:``
    pointers must be listed by a linux-gate row. Both must exist and match their
    content sha256.
    """
    errors = []
    if not isinstance(acceptance, list) or not acceptance:
        return ["%s: schema>=3 requires acceptance:[{id,evidence}] (A9)" % path]
    rows = document.get("evidence") if isinstance(document.get("evidence"), list) else []
    host_rows = [row for row in rows if isinstance(row, dict) and row.get("kind") == "host"]
    linux_paths = {
        artifact.get("path")
        for row in rows
        if isinstance(row, dict) and row.get("kind") == "linux-gate"
        for artifact in row.get("artifacts", []) or []
        if isinstance(artifact, dict)
    }
    historical = document.get("phase") in HISTORICAL_PHASES
    for index, entry in enumerate(acceptance):
        where = "%s.acceptance[%d]" % (path, index)
        if not isinstance(entry, dict) or not entry.get("id"):
            errors.append("%s needs an id" % where)
            continue
        evidence = entry.get("evidence")
        if not isinstance(evidence, str) or not evidence:
            errors.append("%s needs an evidence pointer" % where)
            continue
        if historical:
            continue
        if evidence.startswith("artifact:") or evidence.startswith("host:"):
            kind, pointer = evidence.split(":", 1)
            artifact_path, digest = _pointer_digest(pointer)
            if artifact_path is None:
                errors.append("%s evidence must be %s:<path>@sha256:<hex>" % (where, kind))
                continue
            if not os.path.isfile(artifact_path):
                errors.append("%s artifact does not exist: %s" % (where, artifact_path))
                continue
            if not SHA_RE.match(digest):
                errors.append("%s sha256 must be 64 hex chars" % where)
                continue
            actual = None
            try:
                digest_hasher = hashlib.sha256()
                with open(artifact_path, "rb") as handle:
                    for chunk in iter(lambda: handle.read(1024 * 1024), b""):
                        digest_hasher.update(chunk)
                actual = digest_hasher.hexdigest()
            except OSError as exc:
                errors.append("%s cannot hash %s: %s" % (where, artifact_path, exc))
                continue
            if actual != digest:
                errors.append("%s artifact %s sha256 mismatch" % (where, artifact_path))
            if kind == "host" and not host_rows:
                errors.append("%s host pointer has no host evidence row (A9)" % where)
            if kind == "artifact" and artifact_path not in linux_paths:
                errors.append(
                    "%s artifact pointer %s is not listed by a linux-gate evidence row (A9)"
                    % (where, artifact_path)
                )
            continue
        if evidence.startswith("gate:"):
            gate_phase = evidence[len("gate:"):].strip()
            gate_path = os.path.join("out", "gate-%s.json" % gate_phase)
            if not os.path.isfile(gate_path):
                errors.append("%s gate pointer %s does not exist" % (where, gate_path))
                continue
            try:
                with open(gate_path, "r", encoding="utf-8") as handle:
                    gate_doc = json.load(handle)
            except (OSError, ValueError) as exc:
                errors.append("%s cannot parse %s: %s" % (where, gate_path, exc))
                continue
            if gate_doc.get("gate_exit") != 0:
                errors.append("%s gate pointer %s is not green" % (where, gate_path))
            continue
        errors.append(
            "%s evidence must be artifact:<path>@sha256:<hex>, host:<path>@sha256:<hex> or gate: pN" % where
        )
    return errors


def validate_rollback_registration(document, path):
    """A9 (16th revision): reverse-order coverage and segmented drills."""
    # 104th plan-audit: p0-p11 gates are grandfather for the log/artifact hash
    # rules; their registration shape was accepted at record time.
    if document.get("phase") in HISTORICAL_PHASES:
        return []
    errors = []
    commits = document.get("commits")
    reverted = document.get("rollback_reverted")
    if not isinstance(commits, list) or not commits:
        return errors
    if not isinstance(reverted, list):
        return ["%s: rollback_reverted must be an array" % path]
    if document.get("rollback_verified_for") != commits[-1]:
        errors.append("%s: rollback_verified_for must equal commits[-1]" % path)
    segments = document.get("rollback_segments")
    reuse = document.get("rollback_reuse_decision")
    if reverted != list(reversed(commits)):
        missing = [sha for sha in commits if sha not in reverted]
        allowed_missing = [commits[-1]] if isinstance(reuse, str) and reuse else []
        missing = [sha for sha in missing if sha not in allowed_missing]
        if missing and (not isinstance(segments, list) or not segments):
            errors.append(
                "%s: rollback_reverted must equal commits[] in reverse order (or register rollback_segments)"
                % path
            )
        elif missing and isinstance(segments, list) and segments:
            covered = [sha for segment in segments if isinstance(segment, dict) for sha in segment.get("commits", [])]
            missing = [sha for sha in missing if sha not in covered]
            if missing:
                errors.append("%s: rollback_segments miss commits: %s" % (path, ", ".join(missing)))
    extras = document.get("rollback_extra_commits")
    if isinstance(extras, list):
        for index, entry in enumerate(extras):
            where = "%s.rollback_extra_commits[%d]" % (path, index)
            if not isinstance(entry, dict) or not entry.get("sha") or not entry.get("reason") or not entry.get("decision"):
                errors.append("%s needs sha/reason/decision" % where)
    if document.get("rollback_verified") is True:
        rollback_log = document.get("rollback_log")
        segments = document.get("rollback_segments") if isinstance(document.get("rollback_segments"), list) else []
        segment_logs = [
            segment.get("log_artifact")
            for segment in segments
            if isinstance(segment, dict) and isinstance(segment.get("log_artifact"), str)
        ]
        if not rollback_log and not segment_logs:
            errors.append(
                "%s: rollback_verified=true requires rollback_log or rollback_segments[].log_artifact (A9)"
                % path
            )
        log_pointers = ([rollback_log] if isinstance(rollback_log, str) else []) + segment_logs
        for pointer in log_pointers:
            log_path, digest = _pointer_digest(pointer)
            if log_path is None or not os.path.isfile(log_path):
                errors.append("%s: rollback log %r does not exist" % (path, pointer))
                continue
            actual = None
            try:
                digest_hasher = hashlib.sha256()
                with open(log_path, "rb") as handle:
                    for chunk in iter(lambda: handle.read(1024 * 1024), b""):
                        digest_hasher.update(chunk)
                actual = digest_hasher.hexdigest()
            except OSError as exc:
                errors.append("%s: cannot hash rollback log %s: %s" % (path, log_path, exc))
                continue
            if digest != actual:
                errors.append("%s: rollback log %s sha256 mismatch" % (path, log_path))
    return errors


def validate_cross_phase_reuse(rows):
    """A9 (19th revision): the same content sha256 may not serve two phases."""
    errors = []
    seen = {}
    for phase, document in rows.items():
        if not isinstance(document, dict):
            continue
        digests = {}
        for row in document.get("evidence", []) or []:
            if not isinstance(row, dict):
                continue
            for artifact in row.get("artifacts", []) or []:
                if isinstance(artifact, dict) and SHA_RE.match(str(artifact.get("sha256", ""))):
                    digests.setdefault(artifact["sha256"], artifact.get("path"))
        for entry in document.get("acceptance", []) or []:
            if not isinstance(entry, dict):
                continue
            pointer = str(entry.get("evidence", ""))
            log_path, digest = _pointer_digest(pointer)
            if digest and SHA_RE.match(digest):
                digests.setdefault(digest, log_path)
        for digest, artifact_path in digests.items():
            if digest in seen and seen[digest][0] != phase:
                errors.append(
                    "artifact content %s (%s) is gate evidence for both %s and %s (A9 reuse key = content sha256)"
                    % (digest, artifact_path, seen[digest][0], phase)
                )
            else:
                seen.setdefault(digest, (phase, artifact_path))
    return errors


def validate_not_proven(document):
    errors = []
    if not isinstance(document, dict) or not isinstance(document.get("items"), list):
        return ["not-proven aggregation must be an object with items[]"]
    for index, item in enumerate(document["items"]):
        if not isinstance(item, dict):
            errors.append("not-proven items[%d] must be an object" % index)
            continue
        if item.get("status") == "open" and item.get("closeable_by") in ("local", "phase", "hardware"):
            errors.append(
                "not-proven has an open %s item: %s"
                % (item.get("closeable_by"), item.get("id"))
            )
    return errors


def validate_p21_result(document, where):
    """A33: PASS requires out/p21-result.json with a PASS|DEFERRED hardware verdict."""
    errors = []
    if not isinstance(document, dict):
        return ["%s must be a JSON object" % where]
    hardware = document.get("hardware_overall")
    if hardware not in P21_HARDWARE_STATUSES:
        errors.append(
            "%s.hardware_overall must be PASS or DEFERRED (got %r)" % (where, hardware)
        )
    if not isinstance(document.get("deferred_cases"), list):
        errors.append("%s.deferred_cases must be an array" % where)
    return errors


def load_p21_result(path):
    if not path or not os.path.isfile(path):
        return None, ["--p21-status PASS requires --p21-result %s (A33)" % path]
    try:
        with open(path, "r", encoding="utf-8") as handle:
            return json.load(handle), []
    except (OSError, ValueError) as exc:
        return None, ["cannot parse %s: %s" % (path, exc)]


def load_not_proven(path):
    if not path:
        return None, []
    if not os.path.isfile(path):
        return None, ["--not-proven does not exist: %s" % path]
    try:
        with open(path, "r", encoding="utf-8") as handle:
            return json.load(handle), []
    except (OSError, ValueError) as exc:
        return None, ["cannot parse %s: %s" % (path, exc)]


def build(rows, p21_status, not_proven=None, p21_result=None, p21_result_path="out/p21-result.json"):
    errors = []
    present = {}
    for phase, document in rows.items():
        row_errors = validate_row(document, "gate-%s.json" % phase)
        errors.extend(row_errors)
        if not row_errors:
            present[phase] = document
    # N03: a PASS run may supply the p21 row through `--p21-result`; the
    # recorded gate JSON is asserted separately by DONE, so it is not required
    # here. Every p0..p20 row is still a hard requirement.
    synthetic_p21 = bool(
        "p21" not in present and p21_status == "PASS" and p21_result is not None
    )
    missing = [
        phase for phase in PHASES
        if phase not in present and not (phase == "p21" and synthetic_p21)
    ]
    if missing:
        errors.append("missing gate row(s): %s" % ", ".join(missing))
    errors.extend(validate_cross_phase_reuse(present))

    if p21_status is None:
        if "p21" in present:
            p21_status = "PASS" if present["p21"]["gate_exit"] == 0 else "BLOCKED"
        else:
            p21_status = "BLOCKED"
    if p21_status not in P21_STATUSES:
        errors.append("--p21-status %r is outside %s" % (p21_status, "|".join(sorted(P21_STATUSES))))
    not_proven_ok = True
    hardware_overall = None
    deferred_count = 0
    if p21_status == "PASS":
        if not_proven is None:
            errors.append("--p21-status PASS requires --not-proven <aggregate> (A34.8)")
        else:
            aggregate_errors = validate_not_proven(not_proven)
            if aggregate_errors:
                not_proven_ok = False
                errors.extend(aggregate_errors)
        if p21_result is None:
            errors.append("--p21-status PASS requires %s with hardware_overall (A33)" % p21_result_path)
        else:
            result_errors = validate_p21_result(p21_result, p21_result_path)
            errors.extend(result_errors)
            if not result_errors:
                hardware_overall = p21_result["hardware_overall"]
                deferred_count = len(p21_result["deferred_cases"])
    if errors:
        return None, errors

    rows_by_phase = dict(present)
    if "p21" not in rows_by_phase:
        rows_by_phase["p21"] = {
            "phase": "p21",
            "gate_exit": 0 if p21_status in ("PASS", "DEFERRED") else 1,
            "rollback_verified": False,
            "env": "result",
            "evidence": [{"kind": "p21-result", "path": p21_result_path}],
            "commits": ["p21"],
            "junit_sha256": None,
            "source": "p21-result",
        }
    ordered = [rows_by_phase[phase] for phase in PHASES]
    # N03: all_green = p0-p20 rows green AND p21 status PASS AND the not-proven
    # invariant. The p21 row's rollback/evidence live in gate-p21.json (DONE).
    green_rows = ordered[:-1]
    all_green = (
        p21_status == "PASS"
        and not_proven_ok
        and all(row["gate_exit"] == 0 and row["rollback_verified"] for row in green_rows)
    )
    summary = {
        "schema": 2,
        "generated_at": datetime.datetime.now(datetime.timezone.utc)
        .replace(microsecond=0)
        .isoformat()
        .replace("+00:00", "Z"),
        "p21_status": p21_status,
        "p21_hardware_overall": hardware_overall,
        "deferred_count": deferred_count,
        "all_green": all_green,
        "not_proven_checked": p21_status == "PASS",
        "phases": [
            {
                "phase": row["phase"],
                "gate_exit": row["gate_exit"],
                "rollback_verified": row["rollback_verified"],
                "env": row["env"],
                "evidence": row["evidence"],
                "commits": row["commits"],
                "junit_sha256": row["junit_sha256"],
            }
            for row in ordered
        ],
    }
    return summary, []


def load_gate_dir(directory):
    rows = {}
    for phase in PHASES:
        path = os.path.join(directory, "gate-%s.json" % phase)
        if not os.path.isfile(path):
            continue
        try:
            with open(path, "r", encoding="utf-8") as handle:
                rows[phase] = json.load(handle)
        except (OSError, ValueError) as exc:
            fail("cannot parse %s: %s" % (path, exc))
            rows[phase] = None
    return rows


def run_selftest():
    tempdir = tempfile.mkdtemp(prefix=".gate-summary-selftest-")
    artifacts = {}
    rollbacks = {}
    for phase in PHASES:
        path = os.path.join(tempdir, "%s.txt" % phase)
        with open(path, "wb") as handle:
            handle.write(("evidence for %s\n" % phase).encode("utf-8"))
        artifacts[phase] = (path, hashlib.sha256(open(path, "rb").read()).hexdigest())
        log = os.path.join(tempdir, "%s-rollback.log" % phase)
        with open(log, "wb") as handle:
            handle.write(b"revert sha=abcdef0 revert_rc=0\n")
        rollbacks[phase] = (log, hashlib.sha256(open(log, "rb").read()).hexdigest())

    block_path = "scripts/write_gate_summary.sh"
    block_digest = hashlib.sha256(open(block_path, "rb").read()).hexdigest()

    def row(phase, gate_exit=0, rollback=True, env="host", commits=None, evidence=None, junit=None):
        if evidence is None:
            evidence = [{"kind": "host"}] if env == "host" else [env]
        pointer = (
            "host:%s@sha256:%s" % artifacts[phase]
            if env == "host"
            else "artifact:%s@sha256:%s" % artifacts[phase]
        )
        return {
            "schema": 3,
            "phase": phase,
            "gate_exit": gate_exit,
            "rollback_verified": rollback,
            "env": env,
            "evidence": evidence,
            "commits": commits if commits is not None else ["abcdef0"],
            "rollback_reverted": list(reversed(commits if commits is not None else ["abcdef0"])),
            "rollback_verified_for": (commits if commits is not None else ["abcdef0"])[-1] if (commits if commits is not None else ["abcdef0"]) else None,
            "junit_sha256": junit,
            "rollback_log": {"path": rollbacks[phase][0], "sha256": rollbacks[phase][1]},
            "acceptance": [{"id": "a1", "evidence": pointer}],
            "failure_artifacts": (
                [{"path": "out/failure.log", "sha256": "a" * 64}]
                if isinstance(gate_exit, int) and not isinstance(gate_exit, bool) and gate_exit != 0
                else []
            ),
        }

    def lg(with_artifacts=True):
        return {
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
                {"path": block_path, "sha256": block_digest, "platform": "linux"}
            ] if with_artifacts else [],
        }

    def linux_row(phase, **kwargs):
        env = lg()
        return dict(
            row(phase, env=env, **kwargs),
            acceptance=[{"id": "a1", "evidence": "artifact:%s@sha256:%s" % (block_path, block_digest)}],
        )

    clean_not_proven = {"phase": "p21", "items": []}
    open_local_not_proven = {
        "phase": "p21",
        "items": [{"id": "p0-b1", "closeable_by": "local", "status": "open"}],
    }
    open_hardware_not_proven = {
        "phase": "p21",
        "items": [{"id": "p21-hw-pd", "closeable_by": "hardware", "status": "open"}],
    }
    deferred_result = {
        "hardware_overall": "DEFERRED",
        "deferred_cases": [{"case_id": "standalone"}],
    }
    valid = [
        ("all green", {phase: row(phase) for phase in PHASES}, None, clean_not_proven, True, deferred_result),
        (
            "p21 blocked",
            {phase: row(phase) for phase in PHASES if phase != "p21"} | {"p21": row("p21", gate_exit=3)},
            "BLOCKED",
            None,
            False,
            None,
        ),
        (
            "linux-gate evidence row",
            {phase: row(phase) for phase in PHASES if phase != "p3"} | {"p3": linux_row("p3")},
            None,
            clean_not_proven,
            True,
            deferred_result,
        ),
    ]
    invalid = [
        ("missing phase row", {phase: row(phase) for phase in PHASES if phase != "p12"}, None, clean_not_proven),
        (
            "non-boolean rollback_verified",
            {phase: row(phase) for phase in PHASES if phase != "p4"} | {"p4": row("p4", rollback="yes")},
            None,
            clean_not_proven,
        ),
        ("status outside enum", {phase: row(phase) for phase in PHASES}, "MAYBE", clean_not_proven),
        (
            "non-integer gate_exit",
            {phase: row(phase) for phase in PHASES if phase != "p2"} | {"p2": row("p2", gate_exit="0")},
            None,
            clean_not_proven,
        ),
        (
            "empty commit list",
            {phase: row(phase) for phase in PHASES if phase != "p1"} | {"p1": row("p1", commits=[])},
            None,
            clean_not_proven,
        ),
        (
            "failed gate without failure artifact",
            {phase: row(phase) for phase in PHASES if phase != "p2"}
            | {"p2": dict(row("p2", gate_exit=1), failure_artifacts=[])},
            None,
            clean_not_proven,
        ),
        (
            "linux junit artifact with host junit fields",
            {phase: row(phase) for phase in PHASES if phase != "p7"}
            | {
                "p7": dict(
                    row("p7", env=lg(), junit="b" * 64),
                    evidence=[dict(lg(), artifacts=[{"path": "out/pytest-linux.xml", "sha256": "a" * 64, "platform": "linux"}])],
                    acceptance=[{"id": "a1", "evidence": "artifact:%s@sha256:%s" % (block_path, block_digest)}],
                )
            },
            None,
            clean_not_proven,
        ),
        (
            "linux-gate row without artifacts",
            {phase: row(phase) for phase in PHASES if phase != "p5"}
            | {
                "p5": dict(
                    row("p5", env=lg(with_artifacts=False)),
                    evidence=[lg(with_artifacts=False)],
                    acceptance=[{"id": "a1", "evidence": "host:%s@sha256:%s" % artifacts["p5"]}],
                )
            },
            None,
            clean_not_proven,
        ),
        (
            "missing junit_sha256",
            {phase: row(phase) for phase in PHASES if phase != "p6"} | {
                "p6": {key: value for key, value in row("p6").items() if key != "junit_sha256"}
            },
            None,
            clean_not_proven,
        ),
        (
            "legacy gate without schema",
            {phase: row(phase) for phase in PHASES if phase != "p8"} | {
                "p8": {key: value for key, value in row("p8").items() if key != "schema"}
            },
            None,
            clean_not_proven,
        ),
        (
            "schema 2 gate",
            {phase: row(phase) for phase in PHASES if phase != "p9"} | {
                "p9": dict(row("p9"), schema=2)
            },
            None,
            clean_not_proven,
        ),
        (
            "gate without acceptance",
            {phase: row(phase) for phase in PHASES if phase != "p10"} | {
                "p10": {key: value for key, value in row("p10").items() if key != "acceptance"}
            },
            None,
            clean_not_proven,
        ),
        (
            "host pointer without host row",
            {phase: row(phase) for phase in PHASES if phase != "p11"} | {
                "p11": dict(
                    linux_row("p11"),
                    acceptance=[{"id": "a1", "evidence": "host:%s@sha256:%s" % artifacts["p11"]}],
                )
            },
            None,
            clean_not_proven,
        ),
        (
            "cross-phase reuse by content sha",
            {phase: row(phase) for phase in PHASES if phase != "p12"}
            | {
                "p12": dict(
                    row("p12"),
                    acceptance=[{"id": "a1", "evidence": "host:%s@sha256:%s" % artifacts["p0"]}],
                )
            },
            None,
            clean_not_proven,
        ),
        (
            "rollback_verified without log",
            {phase: row(phase) for phase in PHASES if phase != "p13"} | {
                "p13": {key: value for key, value in row("p13").items() if key != "rollback_log"}
            },
            None,
            clean_not_proven,
        ),
        (
            "PASS with open local in not-proven",
            {phase: row(phase) for phase in PHASES},
            "PASS",
            open_local_not_proven,
            deferred_result,
        ),
        (
            "PASS with open hardware in not-proven",
            {phase: row(phase) for phase in PHASES},
            "PASS",
            open_hardware_not_proven,
            deferred_result,
        ),
        (
            "PASS without not-proven aggregate",
            {phase: row(phase) for phase in PHASES},
            "PASS",
            None,
            deferred_result,
        ),
        (
            "PASS without p21 result",
            {phase: row(phase) for phase in PHASES},
            "PASS",
            clean_not_proven,
            None,
        ),
        (
            "PASS with INVALID hardware overall",
            {phase: row(phase) for phase in PHASES},
            "PASS",
            clean_not_proven,
            {"hardware_overall": "INVALID", "deferred_cases": []},
        ),
    ]

    failures = 0
    for entry in valid:
        name, rows, status, aggregate, expected_green = entry[:5]
        result = entry[5] if len(entry) > 5 else None
        summary, errors = build(rows, status, aggregate, result)
        if errors:
            failures += 1
            print("[FAIL] selftest %r should pass: %s" % (name, "; ".join(errors)), file=sys.stderr)
        elif expected_green is not None and summary["all_green"] is not expected_green:
            failures += 1
            print("[FAIL] selftest %r: all_green=%r expected %r" % (name, summary["all_green"], expected_green), file=sys.stderr)
        else:
            print("[OK] selftest %r accepted" % name)
    for entry in invalid:
        name, rows, status, aggregate = entry[:4]
        result = entry[4] if len(entry) > 4 else None
        summary, errors = build(rows, status, aggregate, result)
        if summary is not None:
            failures += 1
            print("[FAIL] selftest %r should be rejected" % name, file=sys.stderr)
        else:
            print("[OK] selftest %r rejected" % name)

    import shutil

    shutil.rmtree(tempdir, ignore_errors=True)
    if failures:
        print("[FAIL] gate-summary selftest: %d case(s) wrong" % failures, file=sys.stderr)
        return 1
    print("[OK] gate-summary selftest: %d positive accepted, %d negative rejected" % (len(valid), len(invalid)))
    return 0


def main(argv):
    mode, out_path, gate_dir = argv[0], argv[1], argv[2]
    p21_status, not_proven_path, p21_result_path = (argv[3] or None), argv[4], argv[5]
    if mode == "selftest":
        return run_selftest()
    rows = load_gate_dir(gate_dir)
    not_proven, aggregate_errors = load_not_proven(not_proven_path)
    if aggregate_errors:
        for message in aggregate_errors:
            fail(message)
        return 1
    p21_result, _ = load_p21_result(p21_result_path)
    summary, errors = build(rows, p21_status, not_proven, p21_result, p21_result_path)
    if errors:
        for message in errors:
            fail(message)
        return 1
    directory = os.path.dirname(os.path.abspath(out_path))
    os.makedirs(directory, exist_ok=True)
    handle_fd, tmp_path = tempfile.mkstemp(dir=directory, prefix=".gate-summary-", suffix=".tmp")
    try:
        with os.fdopen(handle_fd, "w", encoding="utf-8", newline="\n") as handle:
            handle.write(json.dumps(summary, indent=2, ensure_ascii=False) + "\n")
        os.replace(tmp_path, out_path)
    finally:
        if os.path.exists(tmp_path):
            os.unlink(tmp_path)
    print(
        "[OK] wrote %s: p21_status=%s all_green=%s rows=%d"
        % (out_path, summary["p21_status"], str(summary["all_green"]).lower(), len(summary["phases"]))
    )
    return 0


sys.exit(main(sys.argv[1:]))
PY

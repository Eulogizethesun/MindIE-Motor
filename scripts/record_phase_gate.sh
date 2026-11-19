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
# Machine-readable phase evidence writer (PLAN.md A9/A32, 12th revision: local execution surface).
#
#   bash scripts/record_phase_gate.sh --phase p0 --gate-rc 0 --rollback-rc 0 \
#       --env host --junit out/pytest-p0.xml --junit-commit <sha> \
#       --rollback-reverted <sha> --rollback-verified-for <sha> \
#       --commit <p0-b1> --commit <p0-b2> --commit <p0-b3>
#   bash scripts/record_phase_gate.sh --phase p0 --gate-rc 1 --rollback-rc 0 \
#       --env linux-gate --rustc 1.95.0 --source-head <sha> --snapshot-sha <sha> \
#       --snapshot-tree <tree> --started-at 2026-11-16T00:00:00Z \
#       --artifact out/linux-gate-rust-ci.log@sha256:<hex> \
#       --rollback-reverted <sha> --rollback-verified-for <sha> --commit <sha>
#   bash scripts/record_phase_gate.sh --selftest
#
# Writes out/gate-pN.json:
#   {phase, gate_exit, rollback_verified, rollback_exit, rollback_reverted,
#    rollback_verified_for, env, evidence[], commits[], junit_sha256,
#    junit_commit, generated_at}
# * `env` is the literal `host` or a structured linux-gate object; `evidence[]`
#   may carry host and linux-gate rows together (p0 spans both surfaces).
# * A linux-gate row requires runner/host/rustc/source_head/snapshot_sha/
#   snapshot_tree/started_at and at least one artifact whose file exists and
#   whose sha256 matches (or is computed when omitted). Host rows must not
#   carry artifacts.
# * CI evidence (--ci-job/--ci-run-id/--ci-commit) is a usage error (rc=2):
#   the repository has no CI pipeline (2026-11-16 operator ruling).
# * `snapshot_sha` is the tested snapshot commit and must NOT appear in
#   `commits[]`; commits[] is only the phase commit set.
# * `rollback_reverted[]` must cover commits[] (at least commits[-1]) and
#   `rollback_verified_for == commits[-1]`.
#
# Exit 0 = recorded and the phase is green (gate_rc == 0 and rollback_rc == 0);
#      1 = recorded, but gate or rollback failed (the phase is NOT done);
#      2 = usage/setup error (nothing recorded).

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

PHASE=""
GATE_RC=""
ROLLBACK_RC=""
OUT=""
COMMITS=()
ROLLBACK_REVERTED=()
ROLLBACK_VERIFIED_FOR=""
JUNIT=""
JUNIT_COMMIT=""
META=""
MODE="record"
ACCEPTANCE=()
ENV_EVIDENCE=()
ROLLBACK_EXTRA=()
ROLLBACK_SEGMENTS=()
EVIDENCE_COMMITS=()
ROLLBACK_LOG=""
ROLLBACK_REUSE=""

# Evidence DSL lines:
#   HOST
#   LG<TAB>runner<TAB>host<TAB>rustc<TAB>source_head<TAB>snapshot_sha<TAB>snapshot_tree<TAB>started_at<TAB>finished_at
#   ART<TAB>path<TAB>sha256<TAB>platform
EVIDENCE_DSL=""
LG_FIELDS=()

while [[ $# -gt 0 ]]; do
    case "$1" in
        --phase) PHASE="${2:?--phase requires pN}"; shift 2 ;;
        --phase=*) PHASE="${1#--phase=}"; shift ;;
        --gate-rc) GATE_RC="${2:?--gate-rc requires an integer}"; shift 2 ;;
        --gate-rc=*) GATE_RC="${1#--gate-rc=}"; shift ;;
        --rollback-rc) ROLLBACK_RC="${2:?--rollback-rc requires an integer}"; shift 2 ;;
        --rollback-rc=*) ROLLBACK_RC="${1#--rollback-rc=}"; shift ;;
        --rollback-reverted) ROLLBACK_REVERTED+=("${2:?--rollback-reverted requires a sha}"); shift 2 ;;
        --rollback-reverted=*) ROLLBACK_REVERTED+=("${1#--rollback-reverted=}"); shift ;;
        --rollback-verified-for) ROLLBACK_VERIFIED_FOR="${2:?--rollback-verified-for requires a sha}"; shift 2 ;;
        --rollback-verified-for=*) ROLLBACK_VERIFIED_FOR="${1#--rollback-verified-for=}"; shift ;;
        --env)
            case "${2:?--env requires host or linux-gate}" in
                host) EVIDENCE_DSL+=$'HOST\n' ;;
                linux-gate)
                    EVIDENCE_DSL+="LG"$'\t'"linux-gate"$'\t'"139.9.119.219:41842"$'\t'"1.95.0"$'\t'"-"$'\t'"-"$'\t'"-"$'\t'"-"$'\t'"-"$'\n'
                    LG_FIELDS+=("$(printf '%s\n' "${EVIDENCE_DSL}" | grep -c '^LG')")
                    ;;
                *)
                    echo "[FAIL] --env must be 'host' or 'linux-gate'" >&2
                    exit 2
                    ;;
            esac
            shift 2
            ;;
        --env=*)
            case "${1#--env=}" in
                host) EVIDENCE_DSL+=$'HOST\n' ;;
                linux-gate)
                    EVIDENCE_DSL+="LG"$'\t'"linux-gate"$'\t'"139.9.119.219:41842"$'\t'"1.95.0"$'\t'"-"$'\t'"-"$'\t'"-"$'\t'"-"$'\t'"-"$'\n'
                    LG_FIELDS+=("$(printf '%s\n' "${EVIDENCE_DSL}" | grep -c '^LG')")
                    ;;
                *)
                    echo "[FAIL] --env must be 'host' or 'linux-gate'" >&2
                    exit 2
                    ;;
            esac
            shift
            ;;
        --runner|--host) EVIDENCE_DSL+="META"$'\t'"${1#--}"$'\t'"${2:?requires a value}"$'\n'; shift 2 ;;
        --runner=*|--host=*) EVIDENCE_DSL+="META"$'\t'"${1%%=*}"$'\t'"${1#*=}"$'\n'; shift ;;
        --rustc) EVIDENCE_DSL+="META"$'\t'"rustc"$'\t'"${2:?--rustc requires a value}"$'\n'; shift 2 ;;
        --rustc=*) EVIDENCE_DSL+="META"$'\t'"rustc"$'\t'"${1#--rustc=}"$'\n'; shift ;;
        --source-head) EVIDENCE_DSL+="META"$'\t'"source_head"$'\t'"${2:?--source-head requires a sha}"$'\n'; shift 2 ;;
        --source-head=*) EVIDENCE_DSL+="META"$'\t'"source_head"$'\t'"${1#--source-head=}"$'\n'; shift ;;
        --snapshot-sha) EVIDENCE_DSL+="META"$'\t'"snapshot_sha"$'\t'"${2:?--snapshot-sha requires a sha}"$'\n'; shift 2 ;;
        --snapshot-sha=*) EVIDENCE_DSL+="META"$'\t'"snapshot_sha"$'\t'"${1#--snapshot-sha=}"$'\n'; shift ;;
        --snapshot-tree) EVIDENCE_DSL+="META"$'\t'"snapshot_tree"$'\t'"${2:?--snapshot-tree requires a tree}"$'\n'; shift 2 ;;
        --snapshot-tree=*) EVIDENCE_DSL+="META"$'\t'"snapshot_tree"$'\t'"${1#--snapshot-tree=}"$'\n'; shift ;;
        --started-at) EVIDENCE_DSL+="META"$'\t'"started_at"$'\t'"${2:?--started-at requires an ISO8601 timestamp}"$'\n'; shift 2 ;;
        --started-at=*) EVIDENCE_DSL+="META"$'\t'"started_at"$'\t'"${1#--started-at=}"$'\n'; shift ;;
        --finished-at) EVIDENCE_DSL+="META"$'\t'"finished_at"$'\t'"${2:?--finished-at requires a timestamp}"$'\n'; shift 2 ;;
        --finished-at=*) EVIDENCE_DSL+="META"$'\t'"finished_at"$'\t'"${1#--finished-at=}"$'\n'; shift ;;
        --artifact) EVIDENCE_DSL+="ART"$'\t'"${2:?--artifact requires a path}"$'\t'"-"$'\t'"linux"$'\n'; shift 2 ;;
        --artifact=*) EVIDENCE_DSL+="ART"$'\t'"${1#--artifact=}"$'\t'"-"$'\t'"linux"$'\n'; shift ;;
        --artifact-platform) EVIDENCE_DSL+="PLAT"$'\t'"${2:?--artifact-platform requires win32 or linux}"$'\n'; shift 2 ;;
        --artifact-platform=*) EVIDENCE_DSL+="PLAT"$'\t'"${1#--artifact-platform=}"$'\n'; shift ;;
        --failure-artifact) EVIDENCE_DSL+="FART"$'\t'"${2:?--failure-artifact requires path[@sha256:<hex>]}"$'\n'; shift 2 ;;
        --failure-artifact=*) EVIDENCE_DSL+="FART"$'\t'"${1#--failure-artifact=}"$'\n'; shift ;;
        --meta) META="${2:?--meta requires a path}"; shift 2 ;;
        --meta=*) META="${1#--meta=}"; shift ;;
        --host-command) EVIDENCE_DSL+="HMETA"$'\t'"command"$'\t'"${2:?--host-command requires a command}"; EVIDENCE_DSL+=$'\n'; shift 2 ;;
        --host-command=*) EVIDENCE_DSL+="HMETA"$'\t'"command"$'\t'"${1#--host-command=}"; EVIDENCE_DSL+=$'\n'; shift ;;
        --command) EVIDENCE_DSL+="CMD"$'\t'"${2:?--command requires a value}"$'\n'; shift 2 ;;
        --command=*) EVIDENCE_DSL+="CMD"$'\t'"${1#--command=}"$'\n'; shift ;;
        --host-rc) EVIDENCE_DSL+="HMETA"$'\t'"rc"$'\t'"${2:?--host-rc requires an integer}"; EVIDENCE_DSL+=$'\n'; shift 2 ;;
        --host-rc=*) EVIDENCE_DSL+="HMETA"$'\t'"rc"$'\t'"${1#--host-rc=}"; EVIDENCE_DSL+=$'\n'; shift ;;
        --host-head) EVIDENCE_DSL+="HMETA"$'\t'"head"$'\t'"${2:?--host-head requires a sha}"; EVIDENCE_DSL+=$'\n'; shift 2 ;;
        --host-head=*) EVIDENCE_DSL+="HMETA"$'\t'"head"$'\t'"${1#--host-head=}"; EVIDENCE_DSL+=$'\n'; shift ;;
        --commit) COMMITS+=("${2:?--commit requires a sha}"); shift 2 ;;
        --commit=*) COMMITS+=("${1#--commit=}"); shift ;;
        --junit) JUNIT="${2:?--junit requires a path}"; shift 2 ;;
        --junit=*) JUNIT="${1#--junit=}"; shift ;;
        --junit-commit) JUNIT_COMMIT="${2:?--junit-commit requires a sha}"; shift 2 ;;
        --junit-commit=*) JUNIT_COMMIT="${1#--junit-commit=}"; shift ;;
        --out) OUT="${2:?--out requires a path}"; shift 2 ;;
        --out=*) OUT="${1#--out=}"; shift ;;
        --ci-job|--ci-job=*|--ci-run-id|--ci-run-id=*|--ci-commit|--ci-commit=*)
            echo "[FAIL] CI evidence is disabled: this repository has no CI pipeline (2026-11-16 operator ruling)" >&2
            exit 2
            ;;
        --acceptance) ACCEPTANCE+=("${2:?--acceptance requires id=evidence}"); shift 2 ;;
        --acceptance=*) ACCEPTANCE+=("${1#--acceptance=}"); shift ;;
        # A9 / R21-11(i): env evidence sits beside acceptance[] and must be resolvable.
        --env-evidence) ENV_EVIDENCE+=("${2:?--env-evidence requires VAR=VALUE}"); shift 2 ;;
        --env-evidence=*) ENV_EVIDENCE+=("${1#--env-evidence=}"); shift ;;
        --rollback-extra-commit) ROLLBACK_EXTRA+=("${2:?--rollback-extra-commit requires sha=reason=decision}"); shift 2 ;;
        --rollback-extra-commit=*) ROLLBACK_EXTRA+=("${1#--rollback-extra-commit=}"); shift ;;
        --rollback-segment) ROLLBACK_SEGMENTS+=("${2:?--rollback-segment requires commits@base@log_artifact}"); shift 2 ;;
        --rollback-segment=*) ROLLBACK_SEGMENTS+=("${1#--rollback-segment=}"); shift ;;
        --evidence-commit) EVIDENCE_COMMITS+=("${2:?--evidence-commit requires sha=reason}"); shift 2 ;;
        --evidence-commit=*) EVIDENCE_COMMITS+=("${1#--evidence-commit=}"); shift ;;
        --rollback-log) ROLLBACK_LOG="${2:?--rollback-log requires path[@sha256:<hex>]}"; shift 2 ;;
        --rollback-log=*) ROLLBACK_LOG="${1#--rollback-log=}"; shift ;;
        --rollback-reuse-decision) ROLLBACK_REUSE="${2:?--rollback-reuse-decision requires a decision}"; shift 2 ;;
        --rollback-reuse-decision=*) ROLLBACK_REUSE="${1#--rollback-reuse-decision=}"; shift ;;
        --selftest) MODE="selftest"; shift ;;
        --help | -h)
            sed -n '12,45p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

# A9 / R21-11(i): `--acceptance env:VAR=VALUE` is a shorthand for --env-evidence so
# that "在 acceptance 旁写 env:MOTOR_RUNTIME_STRICT=1" parses without widening the
# acceptance grammar itself.
REBUILT_ACCEPTANCE=()
for item in "${ACCEPTANCE[@]:-}"; do
    [[ -n "${item}" ]] || continue
    if [[ "${item}" == env:* ]]; then
        ENV_EVIDENCE+=("${item#env:}")
    else
        REBUILT_ACCEPTANCE+=("${item}")
    fi
done
ACCEPTANCE=("${REBUILT_ACCEPTANCE[@]:-}")

if [[ "${MODE}" != "selftest" ]]; then
    if [[ -z "${PHASE}" || -z "${GATE_RC}" || -z "${ROLLBACK_RC}" || -z "${EVIDENCE_DSL}" ]]; then
        echo "[FAIL] --phase, --gate-rc, --rollback-rc and --env are required" >&2
        exit 2
    fi
    if [[ -z "${OUT}" ]]; then
        OUT="out/gate-${PHASE}.json"
    fi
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

# Positional argv (not env) so MSYS converts paths before Python sees them.
REVERTED_CSV=""
if [[ "${#ROLLBACK_REVERTED[@]}" -gt 0 ]]; then
    REVERTED_CSV="$(IFS=,; echo "${ROLLBACK_REVERTED[*]}")"
fi
ACCEPTANCE_JOINED=""
for item in "${ACCEPTANCE[@]:-}"; do
    [[ -n "${item}" ]] && ACCEPTANCE_JOINED+="${item}"$'\n'
done
EXTRA_JOINED=""
for item in "${ROLLBACK_EXTRA[@]:-}"; do
    [[ -n "${item}" ]] && EXTRA_JOINED+="${item}"$'\n'
done
SEGMENTS_JOINED=""
for item in "${ROLLBACK_SEGMENTS[@]:-}"; do
    [[ -n "${item}" ]] && SEGMENTS_JOINED+="${item}"$'\n'
done
ENV_EVIDENCE_JOINED=""
for item in "${ENV_EVIDENCE[@]:-}"; do
    [[ -n "${item}" ]] && ENV_EVIDENCE_JOINED+="${item}"$'\n'
done
EVIDENCE_COMMITS_JOINED=""
for item in "${EVIDENCE_COMMITS[@]:-}"; do
    [[ -n "${item}" ]] && EVIDENCE_COMMITS_JOINED+="${item}"$'\n'
done
RB_GATE_ROLLBACK_REVERTED="${REVERTED_CSV}" \
RB_GATE_ACCEPTANCE="${ACCEPTANCE_JOINED}" \
RB_GATE_ROLLBACK_EXTRA="${EXTRA_JOINED}" \
RB_GATE_ROLLBACK_SEGMENTS="${SEGMENTS_JOINED}" \
RB_GATE_ROLLBACK_LOG="${ROLLBACK_LOG}" \
RB_GATE_ROLLBACK_REUSE="${ROLLBACK_REUSE}" \
RB_GATE_ENV_EVIDENCE="${ENV_EVIDENCE_JOINED}" \
RB_GATE_EVIDENCE_COMMITS="${EVIDENCE_COMMITS_JOINED}" \
"${PYTHON_BIN}" -I - "${MODE}" "${PHASE}" "${GATE_RC}" "${ROLLBACK_RC}" "${EVIDENCE_DSL}" \
    "${OUT}" "${JUNIT}" "${JUNIT_COMMIT}" "${ROLLBACK_VERIFIED_FOR}" "${META}" "${COMMITS[@]:-}" <<'PY'
import datetime
import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile

PHASE_RE = re.compile(r"^p(?:[0-9]|1[0-9]|2[0-2])$")
SHA_RE = re.compile(r"^[0-9a-f]{7,40}$")
HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
ISO_RE = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$")
LG_REQUIRED = ("runner", "host", "rustc", "source_head", "snapshot_sha", "snapshot_tree", "started_at")
ARTIFACT_PLATFORMS = {"win32", "linux"}
# 90th revision (PLAN AMEND-13): phases the roadmap declares as two-batch may
# not record a single-segment (s1) rollback.  p6/p7/p8/p10/p12/p14/p15/p17/p19
# recorded their s1/s2 gates before this predicate landed and are grandfathered
# (PROMPT 4.6); the set governs new records (p18, p20 onward).
MULTI_BATCH_PHASES = {"p18", "p20"}


def fail(message):
    print("[FAIL] %s" % message, file=sys.stderr)


def parse_rc(raw, name):
    try:
        value = int(raw, 10)
    except ValueError:
        fail("%s %r is not an integer" % (name, raw))
        return None
    if value < 0:
        fail("%s %r must be >= 0" % (name, raw))
        return None
    return value


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def split_artifact(value):
    if "@sha256:" in value:
        path, digest = value.rsplit("@sha256:", 1)
        return path, digest
    return value, None


def parse_evidence_dsl(text):
    """DSL -> (rows, failure_artifacts). HOST starts a host row; LG a linux-gate row.

    META/ART/PLAT attach to the most recent LG row; FART is the failing run that
    decided a non-zero gate rc (A9, 13th revision).
    """
    rows = []
    failure_artifacts = []
    errors = []
    for lineno, raw in enumerate(text.splitlines(), start=1):
        if not raw:
            continue
        parts = raw.split("\t")
        tag = parts[0]
        if tag == "HOST":
            rows.append({"kind": "host"})
            continue
        if tag == "HMETA":
            if not rows or rows[-1].get("kind") != "host":
                errors.append("line %d: %s must follow --env host" % (lineno, tag))
                continue
            key = parts[1] if len(parts) > 1 else ""
            value = parts[2] if len(parts) > 2 else ""
            if key not in ("command", "rc", "head"):
                errors.append("line %d: unknown host field %r" % (lineno, key))
            else:
                rows[-1][key] = value
            continue
        if tag == "FART":
            path, digest = split_artifact(parts[1] if len(parts) > 1 else "")
            if digest is None and len(parts) > 2 and parts[2] not in ("", "-"):
                digest = parts[2]
            if not path:
                errors.append("line %d: --failure-artifact requires a path" % lineno)
                continue
            failure_artifacts.append({"path": path, "sha256": digest})
            continue
        if tag == "LG":
            while len(parts) < 9:
                parts.append("-")
            rows.append(
                {
                    "kind": "linux-gate",
                    "runner": parts[1],
                    "host": parts[2],
                    "rustc": parts[3],
                    "source_head": parts[4],
                    "snapshot_sha": parts[5],
                    "snapshot_tree": parts[6],
                    "started_at": parts[7],
                    "finished_at": None if parts[8] in ("", "-") else parts[8],
                    "artifacts": [],
                }
            )
            continue
        if not rows or rows[-1].get("kind") != "linux-gate":
            errors.append("line %d: %s must follow --env linux-gate" % (lineno, tag))
            continue
        row = rows[-1]
        if tag == "META":
            key = parts[1] if len(parts) > 1 else ""
            value = parts[2] if len(parts) > 2 else ""
            if key not in LG_REQUIRED + ("finished_at",):
                errors.append("line %d: unknown linux-gate field %r" % (lineno, key))
            else:
                row[key] = value
        elif tag == "ART":
            path, digest = split_artifact(parts[1] if len(parts) > 1 else "")
            if digest is None and len(parts) > 2 and parts[2] not in ("", "-"):
                digest = parts[2]
            platform = parts[3] if len(parts) > 3 and parts[3] not in ("", "-") else "linux"
            row["artifacts"].append({"path": path, "sha256": digest, "platform": platform})
        elif tag == "PLAT":
            if not row["artifacts"]:
                errors.append("line %d: --artifact-platform must follow --artifact" % lineno)
            else:
                row["artifacts"][-1]["platform"] = parts[1] if len(parts) > 1 else ""
        elif tag == "CMD":
            row["command"] = parts[1] if len(parts) > 1 else ""
        else:
            errors.append("line %d: unknown evidence tag %r" % (lineno, tag))
    return rows, failure_artifacts, errors


def validate_evidence(rows, checksums=True):
    errors = []
    normalized = []
    if not isinstance(rows, list) or not rows:
        return [], ["evidence must be a non-empty array"]
    for index, row in enumerate(rows):
        where = "evidence[%d]" % index
        if not isinstance(row, dict):
            errors.append("%s must be an object" % where)
            continue
        kind = row.get("kind")
        if kind == "host":
            if row.get("job") or row.get("artifacts"):
                errors.append("%s: host evidence must not carry artifacts" % where)
            clean_host = {"kind": "host"}
            command = row.get("command")
            if not isinstance(command, str) or not command.strip():
                errors.append(
                    "%s: a host row must declare the command it ran (--host-command, A9)" % where
                )
            else:
                clean_host["command"] = command
            rc_value = row.get("rc")
            try:
                clean_host["rc"] = int(str(rc_value), 10)
            except (TypeError, ValueError):
                errors.append("%s: a host row must declare the exit code (--host-rc, A9)" % where)
            head_value = row.get("head")
            if not isinstance(head_value, str) or not SHA_RE.match(head_value):
                errors.append("%s: a host row must declare HEAD (--host-head, A9)" % where)
            else:
                clean_host["head"] = head_value
                if git_capture("cat-file", "-e", "%s^{commit}" % head_value) is None:
                    errors.append("%s: host HEAD %s is not a commit in this repository" % (where, head_value))
            normalized.append(clean_host)
            continue
        if kind != "linux-gate":
            errors.append("%s.kind must be 'host' or 'linux-gate' (got %r)" % (where, kind))
            continue
        clean = {"kind": "linux-gate"}
        for field in LG_REQUIRED:
            value = row.get(field)
            if not isinstance(value, str) or value in ("", "-"):
                errors.append("%s.%s is required for a linux-gate row (A9)" % (where, field))
            clean[field] = value
        if clean.get("source_head") and not SHA_RE.match(clean["source_head"]):
            errors.append("%s.source_head %r is not a git sha" % (where, clean["source_head"]))
        if clean.get("snapshot_sha") and not SHA_RE.match(clean["snapshot_sha"]):
            errors.append("%s.snapshot_sha %r is not a git sha" % (where, clean["snapshot_sha"]))
        if clean.get("snapshot_tree") and not SHA_RE.match(clean["snapshot_tree"]):
            errors.append("%s.snapshot_tree %r is not a tree sha" % (where, clean["snapshot_tree"]))
        if clean.get("started_at") and not ISO_RE.match(clean["started_at"]):
            errors.append("%s.started_at %r is not an ISO8601 UTC timestamp" % (where, clean["started_at"]))
        finished = row.get("finished_at")
        if finished not in (None, "", "-") and not ISO_RE.match(str(finished)):
            errors.append("%s.finished_at %r is not an ISO8601 UTC timestamp" % (where, finished))
        clean["finished_at"] = None if finished in (None, "", "-") else finished
        command = row.get("command")
        if command is not None and not isinstance(command, str):
            errors.append("%s.command must be a string" % where)
            command = None
        clean["command"] = None if command in (None, "", "-") else command
        artifacts = row.get("artifacts")
        if not isinstance(artifacts, list) or not artifacts:
            errors.append("%s: a linux-gate row requires at least one --artifact (A9)" % where)
            artifacts = []
        clean_artifacts = []
        for artifact in artifacts:
            if not isinstance(artifact, dict) or not isinstance(artifact.get("path"), str):
                errors.append("%s.artifacts entries need a path" % where)
                continue
            path = artifact["path"]
            platform = artifact.get("platform")
            if platform not in ARTIFACT_PLATFORMS:
                errors.append("%s: artifact platform %r must be win32 or linux" % (where, platform))
            if checksums:
                if not os.path.isfile(path):
                    errors.append("%s: artifact does not exist: %s" % (where, path))
                    continue
                actual = sha256_file(path)
                declared = artifact.get("sha256")
                if declared not in (None, "-"):
                    if not HEX64_RE.match(declared):
                        errors.append("%s: declared sha256 %r is not 64 hex chars" % (where, declared))
                        continue
                    if declared != actual:
                        errors.append(
                            "%s: artifact %s sha256 mismatch (declared %s, actual %s)"
                            % (where, path, declared, actual)
                        )
                        continue
                clean_artifacts.append(
                    {
                        "path": path,
                        "sha256": actual,
                        "platform": platform,
                        "source_head": clean.get("source_head"),
                        "snapshot_sha": clean.get("snapshot_sha"),
                        "snapshot_tree": clean.get("snapshot_tree"),
                    }
                )
            else:
                clean_artifacts.append(
                    {
                        "path": path,
                        "sha256": artifact.get("sha256"),
                        "platform": platform,
                        "source_head": clean.get("source_head"),
                        "snapshot_sha": clean.get("snapshot_sha"),
                        "snapshot_tree": clean.get("snapshot_tree"),
                    }
                )
        clean["artifacts"] = clean_artifacts
        normalized.append(clean)
    return normalized, errors


def git_capture(*args):
    try:
        proc = subprocess.run(
            ["git", *args],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
    except OSError:
        return None
    return proc.stdout.strip() if proc.returncode == 0 else None


def full_sha(sha):
    """R78-7b: normalize a short/full sha to 40-hex before comparing."""
    resolved = git_capture("rev-parse", "%s^{commit}" % sha)
    return resolved or str(sha)


def commit_paths(sha):
    text = git_capture("show", "--format=", "--name-only", sha)
    return [line.strip() for line in (text or "").splitlines() if line.strip()]


def path_allowed_for_extra(path):
    """R38-12: extra commits may touch only scripts/**, decisions/** and top-level *.md."""
    return (
        path.startswith("scripts/")
        or path.startswith("decisions/")
        or ("/" not in path and path.endswith(".md"))
    )


# R58-1 (PLAN §Phases R58-1, 58th revision; 63rd revision adds the `[docs]
# iteration N … plan-audit` form): a "rule landing" commit only writes
# plan/roadmap/harness text and never product code. It may be registered as a
# rollback extra even though its path set includes openspec/** and
# PLAN.md/PROGRESS.md/out/not-proven-*.json.
RULE_LANDING_TITLE_RE = re.compile(r"(?i)^\[(?:fix-?up|docs)\]\s*(?:第\s*\d+\s*轮|iteration\s+\d+)[^\n]*plan-audit")
RULE_LANDING_PREFIXES = (
    "scripts/",
    "decisions/",
    "openspec/changes/mindie-motor-master/",
)
RULE_LANDING_FILES = {
    "PLAN.md",
    "PROGRESS.md",
    "out/not-proven-history.json",
}
RULE_LANDING_RE = re.compile(r"^out/not-proven-p\d+\.json$")
RULE_LANDING_FORBIDDEN_PREFIXES = (
    "crates/",
    "fixtures/",
    "capabilities/",
    "parity/",
    "tests/",
    "motor/",
)
RULE_LANDING_FORBIDDEN_FILES = {"build.sh", "setup.py"}


def _rule_landing_path_ok(path):
    if path.startswith(RULE_LANDING_PREFIXES):
        return True
    if path in RULE_LANDING_FILES or RULE_LANDING_RE.match(path):
        return True
    return "/" not in path and path.endswith(".md")


# R65-1 (PLAN §Phases, 65th revision): a phase-owned gate/evidence fix-up may be
# registered as a rollback extra. Same title literal as `_commit_owner`, same
# closed path set as `check_progress_schema.sh::_extra_path_ok`.
PHASE_FIXUP_TITLE_RE = re.compile(r"^\[(?:fix-?up|fixup)\]\s+p(\d+)\b")
PHASE_FIXUP_PREFIXES = ("scripts/", "out/", "decisions/")


def _phase_fixup_path_ok(path):
    if path.startswith(PHASE_FIXUP_PREFIXES):
        return True
    return "/" not in path and path.endswith(".md")


def extra_commit_path_errors(sha, phase=None):
    paths = commit_paths(sha)
    if not paths:
        return [
            "rollback extra commit %s has no resolvable file list (R38-12)" % sha
        ]
    subject = _commit_subject(sha)
    fixup = PHASE_FIXUP_TITLE_RE.match(subject)
    if fixup is not None:
        # R65-1: phase-owned gate/evidence fix-up. Matching this class is
        # closed: a foreign phase or a product path fails here and never falls
        # back to R38-12/R58-1.
        owner = "p%s" % fixup.group(1)
        if phase is None or owner != phase:
            return [
                "rollback extra commit %s is a phase-owned fix-up for %s but is "
                "registered on %s (R65-1)" % (sha, owner, phase or "<unset>")
            ]
        forbidden = sorted({path for path in paths if not _phase_fixup_path_ok(path)})
        if forbidden:
            return [
                "rollback extra commit %s is a phase-owned fix-up but touches %s "
                "outside scripts/**, out/**, decisions/** and top-level *.md (R65-1)"
                % (sha, ", ".join(forbidden[:5]))
            ]
        return []
    if RULE_LANDING_TITLE_RE.match(subject):
        # Rule-landing class (R58-1): closed path set, and never product paths.
        forbidden = sorted(
            {
                path
                for path in paths
                if not _rule_landing_path_ok(path)
                or path.startswith(RULE_LANDING_FORBIDDEN_PREFIXES)
                or path in RULE_LANDING_FORBIDDEN_FILES
            }
        )
        if forbidden:
            return [
                "rollback extra commit %s is a rule-landing fix-up but touches %s "
                "outside the closed plan/roadmap/harness set (R58-1)"
                % (sha, ", ".join(forbidden[:5]))
            ]
        return []
    forbidden = sorted({path for path in paths if not path_allowed_for_extra(path)})
    if forbidden:
        return [
            "rollback extra commit %s touches %s outside scripts/**, decisions/** and "
            "top-level *.md (R38-12)"
            % (sha, ", ".join(forbidden[:5]))
        ]
    return []


def pick_extra_commit(exclude, want_allowed):
    """Selftest fixture picker: newest commit whose extra verdict matches.

    67th revision: apply the full admission rule for the selftest phase `p4`
    (path set **and** phase-owned fix-up titles / rule-landing set), not just
    the path set. Otherwise a recent `[fix-up] pN` commit or a rule-landing
    commit is picked as a "positive" fixture and rejected for reasons unrelated
    to the rule under test.
    """
    text = git_capture("log", "--format=%H", "-n", "400") or ""
    for sha in text.splitlines():
        if sha in exclude:
            continue
        paths = commit_paths(sha)
        if not paths:
            continue
        admits = not extra_commit_path_errors(sha, "p4")
        if admits == want_allowed:
            return sha
    return None


# PLAN §Phases (57th revision): phase base `B` is a PLAN literal for p12-p14;
# other phases use the parent of their first delivery commit.
PHASE_BASE_LITERALS = {"p12": "d32f2583", "p13": "da202f74", "p14": "f9d0e68a^"}
# R58 (P09) / 67th revision: only these phases run the commit-set machine check;
# an unattributed product commit must fail closed into the lowest non-done phase
# in this list. The set is {p12..p20} per PLAN §Goal D.
COMMIT_SET_CHECK_PHASES = tuple("p%d" % index for index in range(12, 21))
PRODUCT_PREFIXES = ("crates/", "fixtures/", "capabilities/", "parity/", "tests/")
PRODUCT_FILES = {"build.sh", "setup.py"}
EVIDENCE_ONLY_PREFIXES = ("out/", "workflow/", "decisions/", "openspec/")
EVIDENCE_ONLY_FILES = {"PROGRESS.md"}


def _is_product_path(path):
    return path in PRODUCT_FILES or path.startswith(PRODUCT_PREFIXES)


def _commit_subject(sha):
    return git_capture("log", "-1", "--format=%s", sha) or ""


def _commit_owner(subject):
    """`[pN]` / `[fix-up] pN` / `[fixup] pN` / `[feat] pN` → 'pN' (63rd revision)."""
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


def _evidence_only_commit(sha):
    if _commit_subject(sha).startswith("[evidence]"):
        return True
    paths = commit_paths(sha)
    if not paths:
        return False
    for path in paths:
        if path in EVIDENCE_ONLY_FILES or path.startswith(EVIDENCE_ONLY_PREFIXES):
            continue
        if "/" not in path and path.endswith(".md"):
            continue
        return False
    return True


def _board_phase_result_cell(phase):
    """Return the 验证结果 cell of the board row for `phase` (63rd revision)."""
    try:
        lines = pathlib.Path("PROGRESS.md").read_text(encoding="utf-8").splitlines()
    except OSError:
        return None
    for line in lines:
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if len(cells) < 5:
            continue
        if cells[0].strip("` ") == phase:
            return cells[4]
    return None


def audit_skip_form_for(phase):
    """PLAN §质量门 第 3 条 (63rd revision): two signals, never one.

    No committed/worktree gate JSON before this record ⇒ `first`; gate exists
    and the board row still carries the `gate-invalid:` prefix ⇒ `rerecord`;
    gate exists and the row is prefix-free ⇒ `final`.
    """
    gate_path = "out/gate-%s.json" % phase
    if not os.path.isfile(gate_path):
        return "first"
    cell = _board_phase_result_cell(phase)
    if cell is not None and cell.strip("` ").startswith("gate-invalid:"):
        return "rerecord"
    return "final"


def _board_target_phase():
    """PLAN §Phases (iv): unique delivery slot, else lowest non-done phase."""
    try:
        lines = pathlib.Path("PROGRESS.md").read_text(encoding="utf-8").splitlines()
    except OSError:
        return None
    delivery = []
    open_rows = []
    for line in lines:
        cells = [cell.strip() for cell in line.strip().strip("|").split("|")]
        if not cells or not re.fullmatch(r"p\d+", cells[0]) or len(cells) < 4:
            continue
        phase = cells[0]
        status = cells[3].strip("` ")
        if status == "in_progress" and not cells[4].startswith("gate-invalid:"):
            delivery.append(phase)
        if status != "done":
            open_rows.append(phase)
    if len(delivery) == 1:
        return delivery[0]
    # R58 (P09): an unattributed product commit fails closed into the
    # lowest-numbered phase that actually runs the commit-set machine check.
    # p0 has no commit-set check, so landing there would be a silent pass.
    checked = [
        phase for phase in open_rows if phase in COMMIT_SET_CHECK_PHASES
    ]
    if checked:
        return min(checked, key=lambda item: int(item[1:]))
    return None


def commit_set_errors(phase, commits, extras):
    """PLAN §Phases「提交集合的派生、尾窗与双向机检」(57th revision)."""
    if not commits:
        return ["commit-set: no commits[]"]
    head = commits[-1]
    literal = PHASE_BASE_LITERALS.get(phase)
    if literal:
        base = literal
    else:
        base = git_capture("rev-parse", "%s^" % commits[0])
    if not base:
        return ["commit-set: phase base for %s is unresolvable" % phase]
    if git_capture("rev-parse", "%s^{commit}" % base) is None:
        return ["commit-set: phase base %s does not resolve" % base]
    range_text = git_capture("rev-list", "%s..%s" % (base, head))
    if range_text is None:
        return ["commit-set: cannot derive CAND for %s" % phase]
    cand = [
        sha
        for sha in range_text.splitlines()
        if sha and not _evidence_only_commit(sha)
    ]
    # R58-2 (P08): CAND is a continuous range, so a later phase's product
    # commits fall inside it. Only this phase's own (or unattributed) commits
    # must be registered; foreign owners are reported and skipped.
    cand_fail = []
    for sha in cand:
        owner = _commit_owner(_commit_subject(sha))
        if owner is not None and owner != phase:
            print(
                "CAND_FOREIGN=%s owner=%s" % (git_capture("rev-parse", "--short", sha) or sha, owner)
            )
            continue
        cand_fail.append(sha)
    registered = {git_capture("rev-parse", item) for item in list(commits) + list(extras)}
    errors = []
    missing = [
        sha for sha in cand_fail if git_capture("rev-parse", sha) not in registered
    ]
    if missing:
        errors.append(
            "commit-set: CAND commit(s) not registered in commits[]/extras: %s"
            % ", ".join(sorted(missing))
        )
    cand_set = set(cand)
    outside = [
        sha
        for sha in commits
        if git_capture("rev-parse", sha) not in cand_set
    ]
    if outside:
        errors.append(
            "commit-set: commits[] contains sha(s) outside CAND: %s"
            % ", ".join(sorted(outside))
        )
    # R58-2 reverse ban: a foreign phase's product commit in commits[] would
    # make the phase's rollback revert another phase's code.
    for sha in commits:
        full = git_capture("rev-parse", sha)
        owner = _commit_owner(_commit_subject(full))
        if owner is not None and owner != phase:
            errors.append(
                "commit-set: commits[] includes %s owned by %s (reverse pollution)"
                % (full, owner)
            )
    head_range = (git_capture("rev-list", "%s..HEAD" % base) or "").splitlines()
    for sha in extras:
        full = git_capture("rev-parse", sha)
        if full not in head_range:
            errors.append("commit-set: extra %s is outside %s..HEAD" % (sha, base))
            continue
        errors.extend(extra_commit_path_errors(sha, phase))
    target = _board_target_phase()
    tail_text = git_capture("rev-list", "%s..HEAD" % head)
    if tail_text is None:
        errors.append("commit-set: cannot derive TAIL for %s" % phase)
        return errors
    for sha in tail_text.splitlines():
        paths = commit_paths(sha)
        if not paths or not any(_is_product_path(path) for path in paths):
            continue
        owner = _commit_owner(_commit_subject(sha))
        if owner == phase:
            errors.append(
                "commit-set: TAIL carries a %s-owned product commit %s; re-record with it in commits[]"
                % (phase, sha)
            )
        elif owner is None and phase == target:
            errors.append(
                "commit-set: unattributed product commit %s in TAIL (fail-closed to %s)"
                % (sha, target)
            )
    return errors


def validate_failure_artifacts(entries):
    errors = []
    clean = []
    for entry in entries:
        path = entry.get("path") or ""
        if not os.path.isfile(path):
            errors.append("--failure-artifact does not exist: %s" % path)
            continue
        actual = sha256_file(path)
        declared = entry.get("sha256")
        if declared and declared != actual:
            errors.append("--failure-artifact %s sha256 %s != %s" % (path, declared, actual))
            continue
        clean.append({"path": path, "sha256": actual})
    return clean, errors


def validate_junit_binding(phase, junit_path, junit_commit, evidence, meta_path):
    """A9 (13th revision): host junit must be bound by meta; linux junit excludes host fields."""
    errors = []
    linux_junits = [
        artifact
        for row in evidence
        if row.get("kind") == "linux-gate"
        for artifact in row.get("artifacts", [])
        if artifact.get("platform") == "linux" and str(artifact.get("path", "")).endswith(".xml")
    ]
    if linux_junits and (junit_path or junit_commit):
        errors.append(
            "artifacts[] contains a linux junit (%s); junit_sha256/junit_commit must be null"
            % linux_junits[0]["path"]
        )
        return errors
    if not (junit_path or junit_commit):
        return errors
    path = pathlib.Path(meta_path or ("out/pytest-%s.meta.json" % phase))
    if not path.is_file():
        return [
            "host junit requires %s (--meta); a junit without a commit binding is not evidence" % path
        ]
    try:
        meta = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        return ["cannot parse meta file %s: %s" % (path, exc)]
    if not isinstance(meta, dict):
        return ["meta file %s must be a JSON object" % path]
    commit = meta.get("commit_sha")
    if not isinstance(commit, str) or not SHA_RE.match(commit or ""):
        errors.append("meta %s commit_sha %r is not a git sha" % (path, commit))
        return errors
    linux_head = next(
        (row.get("source_head") for row in evidence if row.get("kind") == "linux-gate"),
        None,
    )
    expected = linux_head if linux_head and linux_head != "-" else git_capture("rev-parse", "HEAD")
    if expected is None:
        errors.append("cannot resolve the tested tree; pass a linux-gate row or run inside the repository")
    elif not (commit.startswith(expected) or expected.startswith(commit)):
        errors.append(
            "meta commit_sha %s does not match the tested tree %s (stale junit/meta)" % (commit, expected)
        )
    if meta.get("junit_sha256") and junit_path and os.path.isfile(junit_path):
        if meta["junit_sha256"] != sha256_file(junit_path):
            errors.append("meta junit_sha256 does not match --junit %s" % junit_path)
    return errors


def validate_snapshot_binding(commits, evidence):
    """A9: at least one tested snapshot must contain the last phase commit.

    A multi-batch phase may carry one evidence row per batch tree (19th
    revision); older rows bind their own batch, and the phase tip must be
    contained by at least one row so the final code is actually tested.
    """
    errors = []
    if not commits:
        return errors
    last = commits[-1]
    rows = [row for row in evidence if row.get("kind") == "linux-gate"]
    if not rows:
        return errors
    contained = False
    checked = False
    for row in rows:
        source_head = row.get("source_head")
        snapshot = row.get("snapshot_sha")
        if source_head == last:
            contained = True
            continue
        if not snapshot or not SHA_RE.match(snapshot):
            continue
        if git_capture("cat-file", "-e", "%s^{commit}" % snapshot) is None:
            errors.append("snapshot_sha %s is not a commit in this repository" % snapshot)
            checked = True
            continue
        checked = True
        if git_capture("merge-base", "--is-ancestor", last, snapshot) is not None:
            contained = True
    if checked and not contained:
        errors.append(
            "no tested snapshot contains commits[-1]=%s (source_heads=%s)"
            % (last, ", ".join(str(row.get("source_head")) for row in rows))
        )
    return errors


ACCEPTANCE_ID_RE = re.compile(r"^[A-Za-z0-9_.:-]+$")

# PLAN §执行面 (87th revision): from p18 onward a recorded gate must prove the
# tested product tree is reproducible from commits[-1].  linux-gate builds the
# snapshot with `git add -A`, so a clean checkout is no evidence by itself.
# The identity is the *product* subtree (PRODUCT_TREE_PATHS), not the full
# tree: §执行面 mandates excluding `workflow/` from the snapshot, while
# `workflow/linux-gate.sh` and `workflow/bootstrap/decision.md` are tracked in
# `commits[-1]`, so full-tree hashes can never be equal.  The product paths
# must still be byte-identical between commits[-1] and the snapshot, and the
# logged `snapshot_tree` must describe `snapshot_sha` itself.
PRODUCT_TREE_PATHS = (
    "crates", "fixtures", "capabilities", "parity", "tests", "build.sh", "setup.py",
)
# 108th plan-audit AM-02: p22 also deletes/moves `motor/**` Python and
# `examples/deployer/**` Python, so the cutover tree identity must cover both
# directories; p18/p20/p21 keep the seven-path set.
PRODUCT_TREE_PATHS_P22 = PRODUCT_TREE_PATHS + ("motor", "examples")
PRODUCT_TREE_PHASES = {"p18", "p20", "p21", "p22"}


def product_tree_paths(phase):
    return PRODUCT_TREE_PATHS_P22 if phase == "p22" else PRODUCT_TREE_PATHS


def _git_at(root, *args):
    command = ["git"]
    if root:
        command += ["-C", str(root)]
    command += list(args)
    try:
        return subprocess.run(
            command,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
    except OSError:
        return None


def _product_subtree(rev, root=None, phase=None):
    """40-hex tree id of `rev` restricted to the phase product paths (or None).

    NUL-delimited plumbing keeps Windows CRLF/quoted-path output from leaking
    into the index entry names.
    """
    listing = _git_at(
        root, "ls-tree", "-r", "-z", rev, "--", *product_tree_paths(phase)
    )
    if listing is None or listing.returncode != 0:
        return None
    entries = [item for item in listing.stdout.split("\x00") if item]
    index_file = tempfile.NamedTemporaryFile(prefix="rb-product-index.", delete=False)
    index_path = index_file.name
    index_file.close()

    def run_git(*args, stdin_text=None):
        command = ["git"]
        if root:
            command += ["-C", str(root)]
        command += list(args)
        try:
            return subprocess.run(
                command,
                input=stdin_text,
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                text=True,
                encoding="utf-8",
                errors="replace",
                env=dict(os.environ, GIT_INDEX_FILE=index_path),
                check=False,
            )
        except OSError:
            return None

    try:
        empty = run_git("read-tree", "--empty")
        if empty is None or empty.returncode != 0:
            return None
        if entries:
            update = run_git(
                "update-index", "-z", "--index-info",
                stdin_text="\x00".join(entries) + "\x00",
            )
            if update is None or update.returncode != 0:
                return None
        written = run_git("write-tree")
        if written is None or written.returncode != 0:
            return None
        tree = written.stdout.strip()
        return tree if re.fullmatch(r"[0-9a-f]{40}", tree or "") else None
    finally:
        try:
            os.unlink(index_path)
        except OSError:
            pass


def product_tree_status(phase, commits, evidence, root=None):
    """(product_tree_sha, product_tree_equal, errors) for p18+ records.

    Older phases keep the historical artifact: both values are None and no
    error is emitted (PLAN: "只此一次实现，不追溯 p0–p17").
    """
    if phase not in PRODUCT_TREE_PHASES:
        return None, None, []
    if not commits:
        return None, False, ["product_tree: commits[] is empty"]
    rows = [row for row in evidence if row.get("kind") == "linux-gate"]
    shas = {str(row.get("snapshot_sha") or "") for row in rows} - {""}
    trees = {str(row.get("snapshot_tree") or "") for row in rows} - {""}
    if len(shas) != 1 or len(trees) != 1:
        return None, False, [
            "product_tree: exactly one snapshot_sha and one snapshot_tree are "
            "required among linux-gate rows (got %d/%d)" % (len(shas), len(trees))
        ]
    snapshot_sha = next(iter(shas))
    snapshot_tree = next(iter(trees))
    if not SHA_RE.match(snapshot_sha):
        return None, False, [
            "product_tree: snapshot_sha %r is not a git sha" % snapshot_sha
        ]
    exists = _git_at(root, "cat-file", "-e", "%s^{commit}" % snapshot_sha)
    if exists is None or exists.returncode != 0:
        return None, False, [
            "product_tree: snapshot_sha %s is not a commit in this repository"
            % snapshot_sha
        ]
    tree_proc = _git_at(root, "rev-parse", "%s^{tree}" % snapshot_sha)
    logged_tree = tree_proc.stdout.strip() if tree_proc is not None and tree_proc.returncode == 0 else ""
    if logged_tree != snapshot_tree:
        return None, False, [
            "product_tree: snapshot_sha %s resolves to tree %s, but the log "
            "declares snapshot_tree %s" % (snapshot_sha, logged_tree or "<none>", snapshot_tree)
        ]
    product_tree_sha = _product_subtree(commits[-1], root=root, phase=phase)
    if product_tree_sha is None:
        return None, False, [
            "product_tree: cannot resolve the product tree of commits[-1]=%s"
            % commits[-1]
        ]
    snapshot_product_tree = _product_subtree(snapshot_sha, root=root, phase=phase)
    if snapshot_product_tree is None:
        return None, False, [
            "product_tree: cannot resolve the product tree of snapshot_sha %s"
            % snapshot_sha
        ]
    if product_tree_sha != snapshot_product_tree:
        return product_tree_sha, False, [
            "product_tree: product_tree_sha %s != snapshot product tree %s "
            "(the tested product tree is not the commits[-1] product tree)"
            % (product_tree_sha, snapshot_product_tree)
        ]
    diff = _git_at(
        root, "diff", "--quiet", commits[-1], snapshot_sha, "--",
        *product_tree_paths(phase)
    )
    if diff is None or diff.returncode != 0:
        return product_tree_sha, False, [
            "product_tree: git diff --quiet %s %s -- <product paths> is not clean "
            "(product_tree_equal=false)" % (commits[-1], snapshot_sha)
        ]
    return product_tree_sha, True, []


def validate_acceptance(entries, checksums=True, phase="", evidence=None, commits=None,
                        require_versioned=False):
    """A9 (19th revision): acceptance pointers share the evidence-group checks.

    * ``artifact:`` pointers must exist, match their sha256, and — when the file
      is a linux-gate log — parse the same identity line as the row that owns it
      (or, if the row does not list it, as exactly one linux-gate row). A host
      log without a gate identity line must use ``host:`` instead.
    * ``host:`` pointers require at least one host evidence row (host-only
      assertion, no tree identity).
    * ``snapshot_tree`` of the owning row must contain ``commits[-1]`` (the row
      level check already asserts it; pointers inherit the row).
    """
    errors = []
    clean = []
    evidence = list(evidence or [])
    commits = list(commits or [])
    linux_rows = [row for row in evidence if row.get("kind") == "linux-gate"]
    host_rows = [row for row in evidence if row.get("kind") == "host"]

    def owning_linux_rows(path):
        return [
            row
            for row in linux_rows
            for artifact in row.get("artifacts", []) or []
            if artifact.get("path") == path
        ]

    def check_artifact_pointer(identifier, path, digest, host_only):
        if not os.path.isfile(path):
            return None, "acceptance %s: artifact does not exist: %s" % (identifier, path)
        if require_versioned and git_capture("ls-files", "--error-unmatch", path) is None:
            return None, (
                "acceptance %s: artifact %s is not git-tracked "
                "(run `git add -f` before recording; R42-(ix))" % (identifier, path)
            )
        actual = sha256_file(path) if checksums else (digest or "")
        if digest is not None:
            if not HEX64_RE.match(digest):
                return None, "acceptance %s: sha256 %r is not 64 hex chars" % (identifier, digest)
            if checksums and digest != actual:
                return None, (
                    "acceptance %s: artifact %s sha256 mismatch (declared %s, actual %s)"
                    % (identifier, path, digest, actual)
                )
        if host_only:
            if not host_rows:
                return None, (
                    "acceptance %s: host pointer %s has no host evidence row to belong to (A9)"
                    % (identifier, path)
                )
            return ("host:%s@sha256:%s" % (path, actual)), None
        if not linux_rows:
            return None, (
                "acceptance %s: artifact pointer %s needs a linux-gate evidence row" % (identifier, path)
            )
        owners = owning_linux_rows(path)
        if path.endswith(".log"):
            parsed = identity_line_values(path)
            if parsed is None:
                return None, "acceptance %s: cannot read %s" % (identifier, path)
            trees, heads = parsed
            if not trees or not heads:
                return None, (
                    "acceptance %s: log %s has no linux-gate identity line; "
                    "host logs must use host:<path>@sha256:<hex> (A9)" % (identifier, path)
                )
            if len(trees) != 1 or len(heads) != 1:
                return None, "acceptance %s: log %s carries multiple identity sets" % (identifier, path)
            matching = [
                row
                for row in (owners or linux_rows)
                if row.get("snapshot_tree") == trees[0] and row.get("source_head") == heads[0]
            ]
            if not matching:
                return None, (
                    "acceptance %s: log %s identity (tree=%s head=%s) matches no evidence row"
                    % (identifier, path, trees[0], heads[0])
                )
            if len(matching) > 1 and not owners:
                return None, (
                    "acceptance %s: log %s identity is ambiguous across %d evidence rows"
                    % (identifier, path, len(matching))
                )
        elif not owners:
            if len(linux_rows) > 1:
                return None, (
                    "acceptance %s: non-log artifact %s is not listed by exactly one evidence row"
                    % (identifier, path)
                )
        return ("artifact:%s@sha256:%s" % (path, actual)), None

    for raw in entries:
        if "=" not in raw:
            errors.append("--acceptance %r must be id=evidence" % raw)
            continue
        identifier, evidence_value = raw.split("=", 1)
        identifier = identifier.strip()
        evidence_value = evidence_value.strip()
        if not identifier or not ACCEPTANCE_ID_RE.match(identifier):
            errors.append("--acceptance id %r is invalid" % identifier)
            continue
        if re.match(r"^p\d+-(not-proven-check|resolution-audit)$", identifier) and evidence_value.startswith("host:"):
            errors.append(
                "acceptance %s: closing (a)/(c) must be a linux-gate artifact: (R40-12/R42)" % identifier
            )
            continue
        if evidence_value.startswith("artifact:"):
            path, digest = split_artifact(evidence_value[len("artifact:"):])
            pointer, error = check_artifact_pointer(identifier, path, digest, host_only=False)
            if error:
                errors.append(error)
                continue
            clean.append({"id": identifier, "evidence": pointer})
            continue
        if evidence_value.startswith("host:"):
            path, digest = split_artifact(evidence_value[len("host:"):])
            pointer, error = check_artifact_pointer(identifier, path, digest, host_only=True)
            if error:
                errors.append(error)
                continue
            clean.append({"id": identifier, "evidence": pointer})
            continue
        if evidence_value.startswith("gate:"):
            gate_phase = evidence_value[len("gate:"):].strip()
            if not PHASE_RE.match(gate_phase):
                errors.append("acceptance %s: %r is not a gate phase" % (identifier, gate_phase))
                continue
            if phase and gate_phase == phase:
                errors.append(
                    "acceptance %s: gate: %s is self-referential for phase %s (R42-(viii))"
                    % (identifier, gate_phase, phase)
                )
                continue
            gate_path = "out/gate-%s.json" % gate_phase
            if not os.path.isfile(gate_path):
                errors.append("acceptance %s: %s does not exist" % (identifier, gate_path))
                continue
            try:
                with open(gate_path, "r", encoding="utf-8") as handle:
                    gate_doc = json.load(handle)
            except (OSError, ValueError) as exc:
                errors.append("acceptance %s: cannot parse %s: %s" % (identifier, gate_path, exc))
                continue
            if gate_doc.get("gate_exit") != 0:
                errors.append("acceptance %s: %s gate_exit != 0" % (identifier, gate_path))
                continue
            clean.append({"id": identifier, "evidence": "gate: %s" % gate_phase})
            continue
        errors.append(
            "acceptance %s: evidence must be artifact:<path>@sha256:<hex>, "
            "host:<path>@sha256:<hex> or gate: pN" % identifier
        )
    if phase == "p0":
        ids = [entry["id"] for entry in clean]
        expected = ["G%d" % index for index in range(1, 13)]
        if sorted(ids) != sorted(expected) or len(ids) != len(expected):
            errors.append(
                "p0 acceptance[] must be exactly G1..G12 (got %s)" % ", ".join(ids or ["<empty>"])
            )
    return clean, errors


IDENTITY_TREE_RE = re.compile(r"snapshot_tree[=:]\s*([0-9a-f]{7,40})")
IDENTITY_HEAD_RE = re.compile(r"source_head[=:]\s*([0-9a-f]{7,40})")

# R45-16(iv): per-id evidence markers. An acceptance id promises a shape, not
# just a filename; these markers are checked against the bound artifact.
ACCEPTANCE_MARKERS = {
    "rust-ci": [re.compile(r"\[OK\] rust_ci\.sh completed")],
    "gate-selftest": [re.compile(r"P\d+_SELFTEST_RC=0")],
    "rollback": [
        re.compile(r"REVERT_OK"),
        re.compile(r"revert_rc="),
        re.compile(r"[A-Z0-9]+_STEP_RC[^\n]*=\s*0"),
        re.compile(r"contract-python\s*=\s*0"),
        re.compile(r"P\d+_ROLLBACK_[A-Z_]+=0"),
    ],
    "deferred-not-proven": [re.compile(r"[A-Z0-9]+_DEFERRED_COUNT")],
}

# R48-11(iii): p12 promises per-id marker shapes (PLAN §p12 细节). Keyed by the
# full acceptance id because suffixes such as "purity-tree" are shared with p11.
P12_TARGET_IDS = {
    "p12-session-affinity": "session_affinity",
    "p12-agent-hint-lifecycle": "agent_hint_lifecycle",
    "p12-agent-hint-metrics": "agent_hint_metrics",
    "p12-dp-stats": "dp_stats",
    "p12-kv-usage": "kv_usage",
    "p12-scheduler-metrics": "scheduler_metrics",
    "p12-scheduler-client": "scheduler_client",
    "p12-scheduler-server": "scheduler_server",
}
# PLAN §p12 (58th revision): the 12-target exact set for `p12-target-lists`.
P12_TARGETS = [
    "zmq_bindings", "msgpack_frames", "shm_binding", "instance_version_seq",
    "session_affinity", "agent_hint_lifecycle", "agent_hint_metrics",
    "dp_stats", "kv_usage", "scheduler_metrics", "scheduler_client",
    "scheduler_server",
]
P12_MARKERS = {
    "p12-target-lists": [re.compile(r"P12_LIST \S+=[1-9]\d*")],
    "p12-lib": [re.compile(r"P12_STEP_RC lib=0")],
    "p12-lib-default": [
        re.compile(r"P12_STEP_RC lib-default=0"),
        re.compile(r"P12_DEFAULT_TARGETS=ok"),
    ],
    "p12-purity-tree": [re.compile(r"P12_PURITY_TREE=ok")],
    "p12-feature-isolation": [re.compile(r"P12_FEATURE_ISOLATION=ok")],
    "p12-frozen-tracked": [re.compile(r"P12_FROZEN_TRACKED=[1-9]\d*")],
    "p12-domain-reuse": [re.compile(r"P12_DOMAIN_REUSE=ok")],
    "p12-metrics-golden": [
        re.compile(r"P12_METRICS_GOLDEN=ok"),
        re.compile(r"fixtures/p12/metrics-golden\.json@sha256:[0-9a-f]{64}"),
        re.compile(r"P12_STEP_RC metrics-agent_hint_metrics=0"),
        re.compile(r"P12_STEP_RC metrics-dp_stats=0"),
        re.compile(r"P12_STEP_RC metrics-kv_usage=0"),
        re.compile(r"P12_STEP_RC metrics-scheduler_metrics=0"),
    ],
    "p12-fixtures-manifest": [
        re.compile(r"P12_BASELINE=[0-9a-f]{7,40}"),
        re.compile(r"P12_MANIFEST_ANCESTOR=ok"),
        re.compile(r"P12_MANIFEST_APPENDED=[1-9]\d*"),
    ],
    "p12-zmq-interop": [re.compile(r"P12_INTEROP_JSON=ok")],
    "p12-feature-gating": [
        re.compile(r"P12_STEP_RC feature-gating=0"),
        re.compile(r"\[(?:OK|NOT-RUN)\] feature gate motor-scheduler/runtime"),
    ],
    "p12-features": [re.compile(r"P12_STEP_RC features=0")],
    "p12-rollback": [
        re.compile(r"P12_ROLLBACK_MAIN=0"),
        re.compile(r"P12_ROLLBACK_SEG1=out/p12-rollback-seg1\.attempt\d+\.log@sha256:[0-9a-f]{64}"),
        re.compile(r"P12_ROLLBACK_SEG2=out/p12-rollback-seg2\.attempt\d+\.log@sha256:[0-9a-f]{64}"),
    ],
}
for _identifier, _target in P12_TARGET_IDS.items():
    P12_MARKERS[_identifier] = [
        re.compile(r"P12_LIST %s=[1-9]\d*" % re.escape(_target)),
        re.compile(r"P12_STEP_RC %s=0" % re.escape(_target)),
    ]

# 57th revision: PLAN §p13 细节 (4). Every p13 id promises a conjunction.
P13_TARGETS = [
    "policy_replay",
    "arbitration_replay",
    "affinity_scoring",
    "dynamic_bucket",
    "tokenizer_equivalence",
]
P13_MARKERS = {
    "p13-target-lists": [re.compile(r"(?m)^P13_LIST \S+=[1-9]\d*$")],
    "p13-fixtures-manifest": [
        re.compile(r"(?m)^P13_BASELINE=[0-9a-f]{7,40}$"),
        re.compile(r"(?m)^P13_MANIFEST_ANCESTOR=ok$"),
        re.compile(r"(?m)^P13_MANIFEST_APPENDED=[1-9]\d*$"),
        re.compile(r"(?m)^P13_MANIFEST_MODE=(?:first|refresh)$"),
    ],
    "p13-gate-selftest": [re.compile(r"(?m)^P13_SELFTEST_RC=0$")],
    "p13-scheduler-tests": [re.compile(r"(?m)^P13_SCHEDULER_TESTS_RC=0$")],
    "p13-rollback": [re.compile(r"(?m)^P13_ROLLBACK_MAIN=0$")],
}
_P13_ID_FOR_TARGET = {
    "policy_replay": "p13-policy-replay",
    "arbitration_replay": "p13-arbitration-replay",
    "affinity_scoring": "p13-affinity-scoring",
    "dynamic_bucket": "p13-dynamic-bucket",
    "tokenizer_equivalence": "p13-tokenizer-equivalence",
}
for _target, _identifier in _P13_ID_FOR_TARGET.items():
    P13_MARKERS[_identifier] = [
        re.compile(r"(?m)^P13_LIST %s=[1-9]\d*$" % re.escape(_target)),
        re.compile(r"(?m)^P13_STEP_RC %s=0$" % re.escape(_target)),
    ]

# 57th revision: PLAN §p14 细节. Eight positive targets; the negative control is
# covered by P14_NEG_* and never by P14_LIST.
P14_TARGETS = [
    "prefill_body_golden",
    "stream_transcript",
    "error_mapping",
    "render_tokenization",
    "render_client",
    "derender_stream",
    "render_normalization",
    "token_only",
]
P14_MARKERS = {
    "p14-target-lists": [re.compile(r"(?m)^P14_LIST \S+=[1-9]\d*$")],
    "p14-obfuscation-negative": [
        re.compile(r"(?m)^P14_NEG_RC=86$"),
        re.compile(r"(?m)^P14_NEG_MSG=ok$"),
        re.compile(r"(?m)^P14_NEG_LIST=1$"),
        re.compile(
            r"obfuscation-reject: fail-closed negative test "
            r"\(ai-asset-obfuscate has no Rust implementation\)"
        ),
    ],
    "p14-a3-error-body-reuse": [re.compile(r"(?m)^P14_A3_ERROR_BODY_REUSE=ok$")],
    "p14-fixtures-manifest": [
        re.compile(r"(?m)^P14_BASELINE=[0-9a-f]{7,40}$"),
        re.compile(r"(?m)^P14_MANIFEST_ANCESTOR=ok$"),
        re.compile(r"(?m)^P14_MANIFEST_APPENDED=[1-9]\d*$"),
        re.compile(r"(?m)^P14_MANIFEST_MODE=(?:first|refresh)$"),
    ],
    "p14-gate-selftest": [re.compile(r"(?m)^P14_SELFTEST_RC=0$")],
    "p14-features": [re.compile(r"(?m)^P14_STEP_RC features=0$")],
    "p14-feature-gating": [
        re.compile(r"feature gate motor-router/obfuscation-sdk")
    ],
    "p14-rollback": [
        re.compile(r"(?m)^P14_ROLLBACK_MAIN=0$"),
        re.compile(
            r"(?m)^P14_ROLLBACK_SEG1=out/p14-rollback-seg1\.attempt\d+\.log@sha256:[0-9a-f]{64}$"
        ),
        re.compile(
            r"(?m)^P14_ROLLBACK_SEG2=out/p14-rollback-seg2\.attempt\d+\.log@sha256:[0-9a-f]{64}$"
        ),
    ],
}
_P14_ID_FOR_TARGET = {target: "p14-" + target.replace("_", "-") for target in P14_TARGETS}
for _target, _identifier in _P14_ID_FOR_TARGET.items():
    P14_MARKERS[_identifier] = [
        re.compile(r"(?m)^P14_LIST %s=[1-9]\d*$" % re.escape(_target)),
        re.compile(r"(?m)^P14_STEP_RC %s=0$" % re.escape(_target)),
        re.compile(
            r"(?m)^P14_GOLDEN %s=\S+@sha256:[0-9a-f]{64}$" % re.escape(_target)
        ),
    ]

# 73rd revision (PLAN §p19 逐 id marker 表): every id needs at least one
# content marker; `p19-crate-tests` requires both the crate-test rc and the
# clean product tree, and `p19-wheel` requires the build prerequisite.
# `p19-rust-ci` is covered by rust_ci_equality_errors.
P19_TARGETS = [
    "manifest_golden",
    "port_conflict",
    "config_tool_golden",
    "engine_golden",
    "nodeport_allocator",
]
P19_MARKERS = {
    "p19-crate-tests": [
        re.compile(r"(?m)^P19_STEP_RC crate-tests=0$"),
        re.compile(r"(?m)^P19_CLEAN_PRODUCT_TREE=1$"),
    ],
    "p19-manifest-golden": [
        re.compile(r"(?m)^P19_STEP_RC manifest-golden=0$"),
        re.compile(r"(?m)^P19_LIST manifest_golden=[1-9]\d*$"),
    ],
    "p19-port-conflict": [
        re.compile(r"(?m)^P19_STEP_RC port-conflict=0$"),
        re.compile(r"(?m)^P19_LIST port_conflict=[1-9]\d*$"),
    ],
    "p19-config-tool-golden": [
        re.compile(r"(?m)^P19_STEP_RC config-tool-golden=0$"),
        re.compile(r"(?m)^P19_LIST config_tool_golden=[1-9]\d*$"),
    ],
    "p19-target-lists": [re.compile(r"(?m)^P19_LIST \S+=[1-9]\d*$")],
    "p19-contract-rust": [re.compile(r"(?m)^P19_STEP_RC contract-rust=0$")],
    "p19-contract-python": [
        re.compile(r"(?m)^P19_STEP_RC contract-python=0$"),
        re.compile(r"(?m)^P19_CONTRACT_PY_BASELINE=ok$"),
        re.compile(r"(?m)^P19_CONTRACT_PY_SKIPS=ok$"),
    ],
    "p19-provenance": [
        re.compile(r"(?m)^P19_STEP_RC provenance=0$"),
        re.compile(r"(?m)^P19_PROVENANCE_FRESH=ok$"),
        re.compile(
            r"(?m)^P19_PROVENANCE_COMPONENTS=controller,coordinator,deployer,node-manager$"
        ),
    ],
    "p19-wheel": [
        re.compile(r"(?m)^P19_STEP_RC build=0$"),
        re.compile(r"(?m)^P19_STEP_RC wheel=0$"),
    ],
    "p19-wheel-member": [
        re.compile(r"(?m)^P19_STEP_RC wheel-member=0$"),
        re.compile(
            r"(?m)^P19_WHEEL_MEMBER motor/deployer/bin/motor-deploy=present$"
        ),
    ],
    "p19-features": [re.compile(r"(?m)^P19_STEP_RC features=0$")],
    "p19-fixtures-manifest": [
        re.compile(
            r"(?m)^P19_MANIFEST_BASELINE=057450008784a31c5eade505fb201d75f5f07d41$"
        ),
        re.compile(r"(?m)^P19_MANIFEST_APPENDED=[1-9]\d*$"),
        re.compile(r"(?m)^P19_MANIFEST_MODE=(?:first|refresh)$"),
        re.compile(r"(?m)^P19_MIN_CORPUS_OK=1$"),
    ],
    "p19-gate-selftest": [re.compile(r"(?m)^P19_SELFTEST_RC=0$")],
    "p19-not-proven-check": [re.compile(r"(?m)^P19_STEP_RC not-proven-check=0$")],
    "p19-resolution-audit": [re.compile(r"(?m)^P19_STEP_RC resolution-audit=0$")],
    "p19-rollback": [re.compile(r"(?m)^P19_ROLLBACK_MAIN=0$")],
}
_P19_ID_FOR_TARGET = {
    target: "p19-" + target.replace("_", "-") for target in P19_TARGETS
}

# 70th revision (PLAN §p15 逐 id marker 表): five named targets. `dispatch_replay`
# runs on motor-conformance; the marker shape is identical.
P15_TARGETS = [
    "router_selection",
    "coordination_mode",
    "metaserver_callbacks",
    "rescheduler_plans",
    "dispatch_replay",
]
P15_MARKERS = {
    "p15-crate-tests": [re.compile(r"(?m)^P15_STEP_RC crate-tests=0$")],
    "p15-target-lists": [re.compile(r"(?m)^P15_LIST \S+=[1-9]\d*$")],
    "p15-contract-python": [
        re.compile(r"(?m)^P15_STEP_RC contract-python=0$"),
        re.compile(r"(?m)^P15_CONTRACT_PY_BASELINE=ok$"),
        re.compile(r"(?m)^P15_CONTRACT_PY_SKIPS=ok$"),
    ],
    "p15-features": [re.compile(r"(?m)^P15_STEP_RC features=0$")],
    "p15-gate-selftest": [re.compile(r"(?m)^P15_SELFTEST_RC=0$")],
    "p15-not-proven-check": [re.compile(r"(?m)^P15_STEP_RC not-proven-check=0$")],
    "p15-resolution-audit": [re.compile(r"(?m)^P15_STEP_RC resolution-audit=0$")],
    "p15-rollback": [
        re.compile(r"(?m)^P15_ROLLBACK_MAIN=0$"),
        re.compile(
            r"(?m)^P15_ROLLBACK_SEG1=out/p15-rollback-seg1\.attempt\d+\.log@sha256:[0-9a-f]{64}$"
        ),
        re.compile(
            r"(?m)^P15_ROLLBACK_SEG2=out/p15-rollback-seg2\.attempt\d+\.log@sha256:[0-9a-f]{64}$"
        ),
    ],
}
for _target in P15_TARGETS:
    P15_MARKERS["p15-" + _target.replace("_", "-")] = [
        re.compile(r"(?m)^P15_LIST %s=[1-9]\d*$" % re.escape(_target)),
        re.compile(r"(?m)^P15_STEP_RC %s=0$" % re.escape(_target)),
    ]
# 76th revision (§p15 细节): the replay corpus is an external shard registered
# append-only; the assertion lives inside `p15-dispatch-replay` (no 15th id).
P15_MARKERS["p15-dispatch-replay"].extend([
    re.compile(r"(?m)^P15_STEP_RC manifest-append-only=0$"),
    re.compile(r"(?m)^P15_MANIFEST_APPENDED=[1-9]\d*$"),
])

PHASE_MARKERS = dict(P12_MARKERS)
PHASE_MARKERS.update(P13_MARKERS)
PHASE_MARKERS.update(P14_MARKERS)
PHASE_MARKERS.update(P19_MARKERS)
PHASE_MARKERS.update(P15_MARKERS)
# 78th revision (PLAN §p17 逐 id marker 表): 23 fixed ids.  The five named
# targets carry a list count and an execution rc; the two contract legs each
# carry the superset/baseline/skips triple; batch provenance is two rows whose
# conjunction is A8.4.
P17_TARGETS = [
    "api_surface",
    "readiness",
    "middleware",
    "precision_sampling",
    "register_cli",
]
P17_MARKERS = {
    "p17-crate-tests": [re.compile(r"(?m)^P17_STEP_RC crate-tests=0$")],
    "p17-role-bin": [
        re.compile(r"(?m)^P17_STEP_RC build=0$"),
        re.compile(r"(?m)^P17_ROLE_BIN=\S+$"),
        re.compile(r"(?m)^P17_ROLE_BIN_FRESH=1$"),
    ],
    "p17-target-lists": [re.compile(r"(?m)^P17_LIST \S+=[1-9]\d*$")],
    "p17-fixtures-manifest": [
        re.compile(
            r"(?m)^P17_MANIFEST_BASELINE=18180b7859497b62ca330b519c918b158d53b8d7$"
        ),
        re.compile(r"(?m)^P17_MANIFEST_MODE=(?:first|refresh)$"),
        re.compile(r"(?m)^P17_MIN_CORPUS_OK=1$"),
        re.compile(r"(?m)^P17_STEP_RC manifest-append-only=0$"),
        re.compile(r"(?m)^P17_STEP_RC manifest-history=0$"),
        re.compile(r"(?m)^P17_MANIFEST_APPENDED=[1-9]\d*$"),
    ],
    "p17-contract-obs": [
        re.compile(r"(?m)^P17_STEP_RC contract-obs=0$"),
        re.compile(r"(?m)^P17_CONTRACT_OBS_SUPERSET=ok$"),
        re.compile(r"(?m)^P17_CONTRACT_OBS_BASELINE=ok$"),
        re.compile(r"(?m)^P17_CONTRACT_OBS_SKIPS=ok$"),
    ],
    "p17-contract-mgmt": [
        re.compile(r"(?m)^P17_STEP_RC contract-mgmt=0$"),
        re.compile(r"(?m)^P17_CONTRACT_MGMT_SUPERSET=ok$"),
        re.compile(r"(?m)^P17_CONTRACT_MGMT_BASELINE=ok$"),
        re.compile(r"(?m)^P17_CONTRACT_MGMT_SKIPS=ok$"),
    ],
    "p17-contract-python": [
        re.compile(r"(?m)^P17_STEP_RC contract-python-obs=0$"),
        re.compile(r"(?m)^P17_CONTRACT_PY_OBS_SUPERSET=ok$"),
        re.compile(r"(?m)^P17_CONTRACT_PY_OBS_BASELINE=ok$"),
        re.compile(r"(?m)^P17_CONTRACT_PY_OBS_SKIPS=ok$"),
        re.compile(r"(?m)^P17_STEP_RC contract-python-mgmt=0$"),
        re.compile(r"(?m)^P17_CONTRACT_PY_MGMT_SUPERSET=ok$"),
        re.compile(r"(?m)^P17_CONTRACT_PY_MGMT_BASELINE=ok$"),
        re.compile(r"(?m)^P17_CONTRACT_PY_MGMT_SKIPS=ok$"),
        re.compile(r"(?m)^P17_CONTRACT_PY_LEGS=2$"),
    ],
    "p17-provenance-batch-a": [
        re.compile(r"(?m)^P17_PROVENANCE_FRESH=ok$"),
        re.compile(r"(?m)^P17_STEP_RC provenance-batch-a=0$"),
        re.compile(r"(?m)^P17_IDENTITY_BASIS=snapshot$"),
        re.compile(r"(?m)^P17_BATCH_A_EVIDENCE_READY=1$"),
        re.compile(r"(?m)^P17_BATCH_A_SOURCE_HEAD=[0-9a-f]{40}$"),
        re.compile(r"(?m)^P17_BATCH_A_PRODUCT_TREE=[0-9a-f]{64}$"),
        re.compile(r"(?m)^P17_BATCH_A_PRODUCT_TREE_CLEAN=1$"),
    ],
    "p17-provenance-batch-b": [
        re.compile(r"(?m)^P17_PROVENANCE_FRESH=ok$"),
        re.compile(r"(?m)^P17_STEP_RC provenance-batch-b=0$"),
        re.compile(r"(?m)^P17_IDENTITY_BASIS=snapshot$"),
        re.compile(r"(?m)^P17_BATCH_B_DELIVERY=[0-9a-f]{40}$"),
        re.compile(r"(?m)^P17_BATCH_A_SOURCE_HEAD=[0-9a-f]{40}$"),
        re.compile(r"(?m)^P17_BATCH_A_PRODUCT_TREE_CLEAN=1$"),
        re.compile(r"(?m)^P17_BATCH_A_EVIDENCE=\S+@sha256:[0-9a-f]{64}$"),
    ],
    "p17-role-supervision-drill": [
        re.compile(r"(?m)^P17_DRILL_RESTART_OK=1$"),
        re.compile(r"(?m)^P17_DRILL_RESTART_COUNT=[1-9]\d*$"),
        re.compile(
            r"(?m)^P17_DRILL_LOG=\S+@sha256:[0-9a-f]{64}$"
        ),
    ],
    "p17-wheel": [
        re.compile(r"(?m)^P17_STEP_RC wheel-build=0$"),
        re.compile(r"(?m)^P17_STEP_RC wheel=0$"),
    ],
    "p17-wheel-member": [
        re.compile(
            r"(?m)^P17_WHEEL_MEMBER motor/coordinator/bin/motor-coordinator=present$"
        ),
        re.compile(
            r"(?m)^P17_WHEEL_MEMBER motor/coordinator/bin/motor-register=present$"
        ),
        re.compile(r"(?m)^P17_WHEEL_SHA256=[0-9a-f]{64}$"),
    ],
    "p17-features": [re.compile(r"(?m)^P17_STEP_RC features=0$")],
    "p17-gate-selftest": [re.compile(r"(?m)^P17_SELFTEST_RC=0$")],
    "p17-not-proven-check": [
        re.compile(r"(?m)^P17_STEP_RC not-proven-check=0$")
    ],
    "p17-resolution-audit": [
        re.compile(r"(?m)^P17_STEP_RC resolution-audit=0$")
    ],
    "p17-rollback": [re.compile(r"(?m)^P17_ROLLBACK_MAIN=0$")],
}
for _target in P17_TARGETS:
    P17_MARKERS["p17-" + _target.replace("_", "-")] = [
        re.compile(r"(?m)^P17_LIST %s=[1-9]\d*$" % re.escape(_target)),
        re.compile(r"(?m)^P17_STEP_RC %s=0$" % re.escape(_target)),
    ]
PHASE_MARKERS.update(P17_MARKERS)

# 90th revision (PLAN §p18 逐 id marker 表): 16 fixed ids (two batches).
# Batch A carries the five named targets plus the crate-level orphan list and
# the infer provenance row; batch B carries the four-role final provenance,
# the standalone smoke set and the s2 rollback.  `p18-crate-tests` also owns
# the exact-5 P18_LIST set (no `p18-target-lists` id, PLAN AMEND-4).
P18_TARGETS = [
    "process_topology",
    "reuseport",
    "role_shm",
    "shutdown_order",
    "restart_rate_limit",
]
P18_MARKERS = {
    "p18-crate-tests": [
        re.compile(r"(?m)^P18_STEP_RC crate-tests=0$"),
        re.compile(r"(?m)^P18_CRATE_TESTS=[1-9]\d*$"),
    ],
    "p18-orphan-ppid": [
        re.compile(r"(?m)^P18_STEP_RC orphan-ppid=0$"),
        re.compile(r"(?m)^P18_ORPHAN_LIST=[1-9]\d*$"),
    ],
    "p18-standalone-smoke": [
        re.compile(r"(?m)^P18_SMOKE_RC=0$"),
        re.compile(r"(?m)^P18_SMOKE_REQS=[1-9]\d*$"),
        re.compile(r"(?m)^P18_SMOKE_ROUTES=\d+$"),
        re.compile(r"(?m)^P18_SMOKE_PIDS=(?:[5-9]|[1-9]\d+)$"),
        re.compile(r"(?m)^P18_SMOKE_ROLES=daemon=1,obs=1,mgmt=1,infer=[1-9]\d*$"),
        re.compile(r"(?m)^P18_SMOKE_EXE=motor-coordinator$"),
        re.compile(r"(?m)^P18_SMOKE_MODEL=\S+$"),
        re.compile(r"(?m)^P18_NO_PYTHON_COORDINATOR=1$"),
        re.compile(r"(?m)^P18_DAEMON_EXE=motor-coordinator$"),
        re.compile(r"(?m)^P18_INFER_501=.*$"),
    ],
    "p18-provenance-batch-a": [
        re.compile(r"(?m)^P18_PROVENANCE_BATCH_A=ok$"),
        re.compile(r"(?m)^P18_BATCH_A_SOURCE_HEAD=[0-9a-f]{40}$"),
        re.compile(r"(?m)^P18_BATCH_A_PRODUCT_TREE=[0-9a-f]{64}$"),
        re.compile(r"(?m)^P18_BATCH_A_EVIDENCE=\S+@sha256:[0-9a-f]{64}$"),
        re.compile(r"(?m)^P18_BATCH_A_EVIDENCE_TRACKED=1$"),
    ],
    "p18-provenance": [
        re.compile(r"(?m)^P18_PROVENANCE_FRESH=ok$"),
        re.compile(r"(?m)^P18_ROLE_BIN=\S+$"),
        re.compile(r"(?m)^P18_ROLE_BIN_FRESH=1$"),
        re.compile(r"(?m)^P18_PROVENANCE_ROLES=daemon,obs,mgmt,infer$"),
    ],
    "p18-fixtures-manifest": [
        re.compile(r"(?m)^P18_MANIFEST_BASELINE=[0-9a-f]{40}$"),
        re.compile(r"(?m)^P18_MANIFEST_MODE=(?:first|refresh)$"),
        re.compile(r"(?m)^P18_MANIFEST_APPENDED=[1-9]\d*$"),
        re.compile(r"(?m)^P18_MANIFEST_ANCESTOR=ok$"),
        re.compile(r"(?m)^P18_FIXTURE_SHA256=[0-9a-f]{64}$"),
        re.compile(r"(?m)^P18_MIN_CORPUS_OK=1$"),
    ],
    "p18-not-proven-check": [
        re.compile(r"(?m)^P18_STEP_RC not-proven-check=0$"),
        re.compile(r"(?m)^P18_NOT_PROVEN_FIELDS=ok$"),
    ],
    "p18-resolution-audit": [
        re.compile(r"(?m)^P18_STEP_RC resolution-audit=0$")
    ],
    "p18-rust-ci": [re.compile(r"(?m)^AUDIT_SUMMARY phases=12")],
    "p18-gate-selftest": [re.compile(r"(?m)^P18_SELFTEST_RC=0$")],
    "p18-rollback": [re.compile(r"(?m)^P18_ROLLBACK_MAIN=0$")],
}
for _target in P18_TARGETS:
    P18_MARKERS["p18-" + _target.replace("_", "-")] = [
        re.compile(r"(?m)^P18_LIST %s=[1-9]\d*$" % re.escape(_target)),
        re.compile(r"(?m)^P18_STEP_RC %s=0$" % re.escape(_target)),
    ]
# `p18-crate-tests` owns the exact-5 list set: all five named targets must be
# present in the same artifact (the wrapper asserts set equality; the marker
# table pins the five line-start shapes).
P18_MARKERS["p18-crate-tests"].extend(
    re.compile(r"(?m)^P18_LIST %s=[1-9]\d*$" % re.escape(_target))
    for _target in P18_TARGETS
)
PHASE_MARKERS.update(P18_MARKERS)

# 90th revision (PLAN §p20 逐 id marker 表): 14 fixed ids (two batches).
# Batch A owns the exit matrices, pod hooks, startup inventory, ConfigMap set,
# role scripts and the three-component provenance; batch B owns the long-tail
# tools (`P20_STEP_RC batch-b=0`, with the `P20_CCA_EXEMPT` row deciding which
# cargo command was legal) and the batch-order binding.  The rollback id
# requires both segment rc lines and the python main predicate in the same
# final artifact.
P20_MARKERS = {
    "p20-crate-tools": [
        re.compile(r"(?m)^P20_STEP_RC crate-tools=0$"),
        re.compile(r"(?m)^P20_FEATURES=tools$"),
    ],
    "p20-probe-matrix": [re.compile(r"(?m)^P20_PROBE_MATRIX=ok$")],
    "p20-prestop-matrix": [re.compile(r"(?m)^P20_PRESTOP_MATRIX=ok$")],
    "p20-pod-hooks": [re.compile(r"(?m)^P20_STEP_RC pod-hooks=0$")],
    "p20-startup-assets": [
        re.compile(r"(?m)^P20_STARTUP_ASSETS=\d+$"),
        re.compile(r"(?m)^P20_STARTUP_ASSETS_ROWS=\d+$"),
        re.compile(r"(?m)^P20_A17_EXEMPT_VALID=ok$"),
    ],
    "p20-configmap-set": [re.compile(r"(?m)^P20_CONFIGMAP_SET=equal$")],
    "p20-role-scripts": [re.compile(r"(?m)^P20_ROLE_SCRIPTS=ok$")],
    "p20-provenance": [
        re.compile(r"(?m)^P20_PROVENANCE_FRESH=ok$"),
        re.compile(r"(?m)^P20_PROVENANCE_COMPONENTS=deployer,probe,prestop$"),
    ],
    # 98th revision (§p20 细节): the p20 wheel members must be in the wheel, the
    # wheel-expect manifest and setup.py from the same commit.
    "p20-wheel": [
        re.compile(r"(?m)^P20_STEP_RC wheel-build=0$"),
        re.compile(r"(?m)^P20_STEP_RC wheel=0$"),
        re.compile(r"(?m)^P20_WHEEL_MEMBER motor/deployer/bin/motor-probe=present$"),
        re.compile(r"(?m)^P20_WHEEL_MEMBER motor/deployer/bin/motor-prestop=present$"),
        re.compile(r"(?m)^P20_WHEEL_MEMBER motor/deployer/bin/motor-tools=present$"),
    ],
    "p20-features": [
        re.compile(r"(?m)^P20_STEP_RC features=0$"),
        re.compile(r"(?m)^P20_STEP_RC batch-b=0$"),
        re.compile(r"(?m)^P20_CCA_EXEMPT=(?:scope-residual:\S+|none)$"),
    ],
    "p20-rust-ci": [re.compile(r"(?m)^AUDIT_SUMMARY phases=12")],
    "p20-not-proven-check": [
        re.compile(r"(?m)^P20_STEP_RC not-proven-check=0$"),
        re.compile(r"(?m)^P20_NOT_PROVEN_FIELDS=ok$"),
    ],
    "p20-resolution-audit": [
        re.compile(r"(?m)^P20_STEP_RC resolution-audit=0$")
    ],
    "p20-gate-selftest": [re.compile(r"(?m)^P20_SELFTEST_RC=0$")],
    "p20-rollback": [
        re.compile(r"(?m)^P20_ROLLBACK_MAIN=0$"),
        re.compile(r"(?m)^P20_ROLLBACK_SEG1_CHECK_RC=0$"),
        re.compile(r"(?m)^P20_ROLLBACK_SEG2_CHECK_RC=0$"),
        re.compile(r"(?m)^P20_SEGMENT_COVERAGE=ok$"),
    ],
}
PHASE_MARKERS.update(P20_MARKERS)

# 100th revision (PLAN §p21 细节 逐 id marker 表): the 14 fixed ids. Every id is
# a single-artifact row; the gate writes one attempt log per step and the
# rollback producer writes `out/p21-rollback-main.attempt<N>.log`.
P21_MARKERS = {
    "p21-provenance": [
        re.compile(r"(?m)^P21_PROVENANCE_FRESH=ok$"),
        re.compile(r"(?m)^P21_ROLES=all-rust$"),
    ],
    "p21-conformance": [re.compile(r"(?m)^P21_CONFORMANCE=zero$")],
    "p21-pytest-diff": [re.compile(r"(?m)^P21_PYTEST_DIFF=ok$")],
    "p21-no-python-process": [
        re.compile(r"(?m)^P21_NO_PYTHON=ok$"),
        re.compile(r"(?m)^P21_MOTOR_BINARY_PIDS=[1-9][0-9]*$"),
    ],
    "p21-perf": [
        re.compile(r"(?m)^P21_PERF=ok$"),
        re.compile(r"(?m)^P21_RPS=[0-9]+(\.[0-9]+)?$"),
    ],
    "p21-hardware": [
        re.compile(r"(?m)^P21_HARDWARE_OVERALL=(PASS|DEFERRED)$"),
        re.compile(r"(?m)^P21_DEFERRED_CASES=[0-9]+$"),
    ],
    "p21-startup-assets": [re.compile(r"(?m)^P21_STARTUP_ASSETS=ok$")],
    "p21-route-commitments": [
        re.compile(r"(?m)^P21_ROUTE_COMMITMENTS=7/7$"),
        re.compile(r"(?m)^P21_ROUTE_COUNT=7$"),
        re.compile(r"(?m)^P21_ROUTES_SHA256=[0-9a-f]{64}$"),
    ],
    "p21-aggregate": [re.compile(r"(?m)^P21_AGGREGATE_COVERAGE=22/22$")],
    "p21-gate-summary": [re.compile(r"(?m)^P21_GATE_SUMMARY=ok$")],
    "p21-gate-selftest": [re.compile(r"(?m)^P21_SELFTEST_RC=0$")],
    "p21-venv-bins": [re.compile(r"(?m)^P21_VENV_BINS=ok$")],
    "p21-rust-ci": [
        re.compile(r"(?m)^AUDIT_SUMMARY phases=13 errors=0 skipped=\d+$"),
    ],
    "p21-not-proven-check": [re.compile(r"(?m)^P21_STEP_RC not-proven-check=0$")],
    "p21-resolution-audit": [re.compile(r"(?m)^P21_STEP_RC resolution-audit=0$")],
    "p21-rollback": [
        re.compile(r"(?m)^P21_ROLLBACK_MAIN=0$"),
        re.compile(r"(?m)^REVERT_OK sha=[0-9a-f]{7,40} revert_rc=0$"),
    ],
}
PHASE_MARKERS.update(P21_MARKERS)

# 104th plan-audit N05 / PLAN §p22 细节: the nine fixed p22 ids each own a named
# producer and a line-start marker. p22 is AUDIT_EXEMPT (the audit surface stays
# p9-p21 = 13 phases); these markers are re-checked by the recorder and by the
# independent `_p22_exempt_errors()` in `acceptance_selftest.sh --audit`.
#   p22-wheel-import-fail      tools/deploy/cutover_gate.sh --local-only
#   p22-pythonpath-staged      tools/deploy/cutover_gate.sh --local-only
#   p22-syspath-clean          tools/deploy/cutover_gate.sh --local-only
#   p22-wheel-no-py            tools/deploy/check_wheel_layout_p22.py
#   p22-find-packages          tools/deploy/check_wheel_layout_p22.py
#   p22-binaries-no-libpython  tools/deploy/cutover_gate.sh --local-only
#   p22-binaries-version       tools/deploy/cutover_gate.sh --local-only
#   p22-no-python-process      scripts/verify_no_python_process.sh --strict
#   p22-etcd-readback          scripts/p22_etcd_readback.sh
P22_MARKERS = {
    "p22-wheel-import-fail": [re.compile(r"(?m)^P22_WHEEL_IMPORT_FAIL=ok$")],
    "p22-pythonpath-staged": [re.compile(r"(?m)^P22_PYTHONPATH_STAGED=ok$")],
    "p22-syspath-clean": [re.compile(r"(?m)^P22_SYSPATH_CLEAN=ok$")],
    "p22-wheel-no-py": [re.compile(r"(?m)^P22_WHEEL_NO_PY=ok$")],
    "p22-find-packages": [re.compile(r"(?m)^P22_FIND_PACKAGES=empty$")],
    "p22-binaries-no-libpython": [re.compile(r"(?m)^P22_BINARIES_NO_LIBPYTHON=ok$")],
    "p22-binaries-version": [
        re.compile(r"(?m)^P22_BINARIES_VERSION=ok$"),
        re.compile(r"(?m)^P22_BINARIES_MEMBERS=exact$"),
    ],
    "p22-no-python-process": [
        re.compile(r"(?m)^P22_NO_PYTHON_PROCESS=ok:strict=1:require_motor=1$"),
    ],
    "p22-etcd-readback": [
        re.compile(r"(?m)^P22_ETCD_READBACK=ok$"),
        re.compile(r"(?m)^P22_ETCD_CASES=[1-9][0-9]*$"),
    ],
    # 108th plan-audit AM-17: the rollback log is an additional (not BASE)
    # acceptance item; `_p22_exempt_errors()` also requires it.
    "p22-rollback": [re.compile(r"(?m)^P22_ROLLBACK_MAIN=0$")],
}
PHASE_MARKERS.update(P22_MARKERS)

# 70th revision (PLAN §p15 细节): p15/p17/p18/p20 may not record before their
# §pN details land as BASE[pN] + PHASE_BASE[pN] + PHASE_MARKERS[pN] in the
# same commit (76th revision added p15; 104th added p22).
DETAIL_PREREQ_PHASES = {"p15", "p17", "p18", "p20", "p21", "p22"}


def detail_prereq_errors(phase, base_map=None, markers=None):
    """Reject a first record without the phase's BASE, PHASE_BASE and markers."""
    if phase not in DETAIL_PREREQ_PHASES:
        return []
    errors = []
    if base_map is None:
        result = subprocess.run(
            ["bash", "scripts/acceptance_selftest.sh", "--dump-base"],
            capture_output=True, text=True, check=False,
        )
        try:
            base_map = json.loads(result.stdout)
        except ValueError:
            base_map = {}
    entry = base_map.get(phase)
    # `--dump-base` publishes {ids, base}; the selftest also uses bare id lists.
    ids = entry.get("ids") if isinstance(entry, dict) else entry
    phase_base = entry.get("base") if isinstance(entry, dict) else None
    if entry is None:
        errors.append(
            "%s: BASE[%s] is missing; the §pN details and BASE[pN] must land in "
            "the same commit as out/gate-%s.json (PLAN §p15 细节)" % (phase, phase, phase)
        )
    elif not ids:
        # 76th revision: an empty id array is a missing base, not a vacuous pass.
        errors.append(
            "%s: BASE[%s] has no acceptance ids; an empty array is treated as "
            "missing (PLAN §p15 细节)" % (phase, phase)
        )
    elif isinstance(entry, dict) and not phase_base:
        errors.append(
            "%s: PHASE_BASE[%s] is missing; the phase base must land in the same "
            "commit as out/gate-%s.json (PLAN §p15 细节)" % (phase, phase, phase)
        )
    table = PHASE_MARKERS if markers is None else markers
    phase_ids = {
        str(key): patterns
        for key, patterns in table.items()
        if str(key).startswith(phase + "-")
    }
    if not phase_ids:
        errors.append(
            "%s: PHASE_MARKERS[%s] is missing; add the per-id marker table before "
            "recording (PLAN §p15 细节)" % (phase, phase)
        )
    # 78th revision (PLAN §p17 细节): an id whose marker array is empty is a
    # missing marker, not a vacuous pass.
    empty_ids = sorted(key for key, patterns in phase_ids.items() if not patterns)
    if empty_ids:
        errors.append(
            "%s: PHASE_MARKERS[%s] has empty marker arrays for %s; an empty "
            "array is treated as missing (PLAN §p17 细节)"
            % (phase, phase, empty_ids)
        )
    return errors
# Exact-set ids: the log's list markers must cover exactly the fixed set.
EXACT_LIST_TARGETS = {
    "p12-target-lists": ("P12_LIST", set(P12_TARGETS)),
    "p13-target-lists": ("P13_LIST", set(P13_TARGETS)),
    "p14-target-lists": ("P14_LIST", set(P14_TARGETS)),
    "p19-target-lists": ("P19_LIST", set(P19_TARGETS)),
    "p15-target-lists": ("P15_LIST", set(P15_TARGETS)),
    "p17-target-lists": ("P17_LIST", set(P17_TARGETS)),
}


# R83-7 (85th revision: product baseline e168f15c): the batch-A replay tree
# commit `S` is bound by structure, not by a literal equality: S must be a child
# of `e168f15c`, reachable from the replay ref, touching only scripts/** and
# must predate (not descend from) batch B.
P17_BATCH_A_REPLAY_BASE = "e168f15cda70f4f6d4b0265b79d79575bb90acf3"
P17_BATCH_A_REPLAY_REF = "refs/heads/p17-batch-a-replay"
P17_BATCH_B_DELIVERY = "0438f5b22f767d2b18ec94bfa3a52ac1e6301ec2"
P17_RETIRED_MARKER_RE = re.compile(r"(?m)^P17_BATCH_A_BEFORE_B(?:=|$)")
P17_BATCH_A_SOURCE_MARKER_RE = re.compile(
    r"(?m)^P17_BATCH_A_SOURCE_HEAD=([0-9a-f]{40})$"
)
P17_BATCH_A_EVIDENCE_RE = re.compile(
    r"(?m)^P17_BATCH_A_EVIDENCE=(\S+)@sha256:([0-9a-f]{64})$"
)
P17_BATCH_A_RUN_FILE = "out/p17-batch-a-run.json"
P17_RUST_CI_NEEDLE = "[OK] rust_ci.sh completed"
P17_GATE_SELFTEST_NEEDLE = "P17_SELFTEST_RC=0"


def p17_artifact_texts(row):
    """Return the readable artifact texts of one evidence row."""
    texts = []
    for artifact in row.get("artifacts") or []:
        path = artifact.get("path") if isinstance(artifact, dict) else None
        if not path or not os.path.isfile(path):
            continue
        try:
            with open(path, "r", encoding="utf-8", errors="replace") as handle:
                texts.append(handle.read())
        except OSError:
            continue
    return texts


def p17_batch_a_replay_errors(head, texts, git_runner=None):
    """R83-7b (ii): record-side independent re-verification of the replay tree.

    ``head`` is the batch A gate row's source_head; it must equal the row
    artifact's ``P17_BATCH_A_SOURCE_HEAD``.  The git checks prove S is the
    ``scripts/**``-only child of ``e8c06400`` created by the replay worktree,
    exposed through ``refs/heads/p17-batch-a-replay`` and *not* a descendant of
    the batch B delivery commit.
    """
    runner = git_runner or git_capture
    markers = []
    for text in texts or []:
        markers.extend(P17_BATCH_A_SOURCE_MARKER_RE.findall(text))
    markers = sorted(set(markers))
    errors = []
    if len(markers) != 1:
        errors.append(
            "p17: batch A gate row artifacts must carry exactly one distinct "
            "P17_BATCH_A_SOURCE_HEAD marker (found %r)" % markers
        )
        if not markers:
            return errors
    replay_sha = markers[0] if len(markers) == 1 else (
        head if head in markers else markers[0]
    )
    if head != replay_sha:
        errors.append(
            "p17: batch A gate row source_head %r != its artifact marker "
            "P17_BATCH_A_SOURCE_HEAD %s (S)" % (head, replay_sha)
        )
    if runner("cat-file", "-e", "%s^{commit}" % replay_sha) is None:
        errors.append("p17: batch A replay commit S=%s is not in this repository" % replay_sha)
        return errors
    ref_sha = runner("rev-parse", P17_BATCH_A_REPLAY_REF)
    if ref_sha != replay_sha:
        errors.append(
            "p17: %s points at %r, not at the batch A replay commit S=%s"
            % (P17_BATCH_A_REPLAY_REF, ref_sha, replay_sha)
        )
    parent = runner("rev-parse", "%s^" % replay_sha)
    if parent != P17_BATCH_A_REPLAY_BASE:
        errors.append(
            "p17: batch A replay commit S=%s parent %r != e8c06400 replay base %s"
            % (replay_sha, parent, P17_BATCH_A_REPLAY_BASE)
        )
    diff_text = runner("diff", "--name-only", P17_BATCH_A_REPLAY_BASE, replay_sha)
    changed = [path for path in (diff_text or "").splitlines() if path.strip()]
    if not changed:
        errors.append(
            "p17: git diff %s..S is empty; the replay overlay must touch scripts/**"
            % P17_BATCH_A_REPLAY_BASE
        )
    bad = [path for path in changed if not path.startswith("scripts/")]
    if bad:
        errors.append(
            "p17: batch A replay S=%s changes non-scripts paths: %s"
            % (replay_sha, ", ".join(bad[:5]))
        )
    if runner("merge-base", "--is-ancestor", P17_BATCH_B_DELIVERY, replay_sha) is not None:
        errors.append(
            "p17: batch A replay commit S=%s descends from the batch B delivery %s "
            "(A must be replayed on the pre-delivery product tree)"
            % (replay_sha, P17_BATCH_B_DELIVERY)
        )
    return errors


def p17_batch_a_evidence_errors(text, run_file=None):
    """R83-7/PLAN §p17 (iv): dereference ``P17_BATCH_A_EVIDENCE``.

    The marker must point at a file whose on-disk sha256 equals both the run
    file's ``sha256`` and the marker hex.  Shape matching alone is a false-green
    surface; a missing run file is a failure, never a skip.
    """
    matches = P17_BATCH_A_EVIDENCE_RE.findall(text or "")
    if not matches:
        return []
    if len(matches) != 1:
        return [
            "p17: expected exactly one P17_BATCH_A_EVIDENCE marker, found %d"
            % len(matches)
        ]
    path, declared = matches[0]
    errors = []
    if not os.path.isfile(path):
        errors.append(
            "p17: P17_BATCH_A_EVIDENCE points at a missing artifact: %s" % path
        )
        return errors
    actual = sha256_file(path)
    if actual != declared:
        errors.append(
            "p17: P17_BATCH_A_EVIDENCE sha256 %s != on-disk artifact %s sha256 %s"
            % (declared, path, actual)
        )
    run_path = run_file or P17_BATCH_A_RUN_FILE
    if not os.path.isfile(run_path):
        errors.append("p17: P17_BATCH_A_EVIDENCE names %s but %s is missing" % (path, run_path))
        return errors
    try:
        with open(run_path, "r", encoding="utf-8") as handle:
            run_doc = json.load(handle)
    except (OSError, ValueError) as exc:
        errors.append("p17: cannot parse %s: %s" % (run_path, exc))
        return errors
    run_sha = run_doc.get("sha256") if isinstance(run_doc, dict) else None
    if run_sha != declared:
        errors.append(
            "p17: run file %s sha256 %r != P17_BATCH_A_EVIDENCE hex %s"
            % (run_path, run_sha, declared)
        )
    return errors


def p17_batch_row_errors(phase, evidence, git_runner=None, gate_rc=None):
    """R81-1/R83-7b/85th revision: structural assertions for the p17 gate rows.

    (i) exactly three p17 gate main rows, one per mode (--batch a / --batch b /
    --final; --selftest rows never count), with batch A's snapshot_tree
    different from the recording tree and batch B's equal to --final's;
    (ii) the batch A row's source_head equals its artifact's
    P17_BATCH_A_SOURCE_HEAD (S), independently re-verified through git;
    (iii) every main artifact proves a snapshot run (`P17_IDENTITY_BASIS=
    snapshot`, never `direct`) and carries exactly one OVERALL_RC=0; when the
    caller claims gate_exit==0 no artifact may carry OVERALL_RC=1;
    (iv) rows carrying p17-rust-ci / p17-gate-selftest compiled a source_head
    that descends from the batch B delivery commit.
    """
    if phase != "p17":
        return []
    gate_rows = []
    linux_rows = [
        row
        for row in evidence or []
        if isinstance(row, dict) and row.get("kind") == "linux-gate"
    ]
    if not linux_rows:
        # Marker-shape unit payloads use host rows; the real p17 record always
        # carries linux-gate rows (enforced by the wrapper/artifact checks).
        return []
    for index, row in enumerate(linux_rows):
        command = str(row.get("command") or "")
        if "scripts/p17_gate.sh" not in command:
            continue
        # `--selftest` is harness self-checking, not a gate main row.
        if "--selftest" in command:
            continue
        gate_rows.append((index, command, str(row.get("snapshot_tree") or "")))
    errors = []
    if len(gate_rows) != 3:
        errors.append(
            "p17: expected exactly three gate main rows (--batch a, --batch b, "
            "--final), found %d" % len(gate_rows)
        )
        return errors

    def _mode(command):
        if "--batch a" in command:
            return "a"
        if "--batch b" in command:
            return "b"
        if "--final" in command:
            return "final"
        return ""

    by_mode = {}
    for item in gate_rows:
        mode = _mode(item[1])
        if not mode:
            errors.append(
                "p17: gate main row command must name --batch a/--batch b/--final: %r"
                % item[1]
            )
            continue
        by_mode.setdefault(mode, []).append(item)
    if errors:
        return errors
    if set(by_mode) != {"a", "b", "final"} or any(
        len(rows) != 1 for rows in by_mode.values()
    ):
        errors.append(
            "p17: gate main rows must be exactly one --batch a, one --batch b and "
            "one --final (commands: %r)" % [row[1] for row in gate_rows]
        )
        return errors
    tree_a = by_mode["a"][0][2]
    tree_b = by_mode["b"][0][2]
    tree_final = by_mode["final"][0][2]
    if not tree_a or tree_a == tree_final:
        errors.append(
            "p17: the batch A and --final gate rows must carry different "
            "snapshot_tree values (got %r)" % [tree_a, tree_final]
        )
    if tree_b != tree_final:
        errors.append(
            "p17: --batch b and --final must run on the same recording tree "
            "(snapshot_tree %r != %r)" % (tree_b, tree_final)
        )

    # (iii) snapshot identity and a single zero overall rc, read back from the
    # artifacts themselves.
    for mode in ("a", "b", "final"):
        index, command, _tree = by_mode[mode][0]
        texts = p17_artifact_texts(linux_rows[index])
        body = "\n".join(texts)
        if not body:
            errors.append("p17: %s gate row has no readable artifact" % mode)
            continue
        if re.search(r"(?m)^P17_IDENTITY_BASIS=direct$", body):
            errors.append(
                "p17: %s gate artifact proves a direct run (P17_IDENTITY_BASIS=direct); "
                "evidence rows require a linux-gate snapshot run" % mode
            )
        if not re.search(r"(?m)^P17_IDENTITY_BASIS=snapshot$", body):
            errors.append(
                "p17: %s gate artifact lacks P17_IDENTITY_BASIS=snapshot" % mode
            )
        zeros = len(re.findall(r"(?m)^P17_GATE_OVERALL_RC=0$", body))
        ones = len(re.findall(r"(?m)^P17_GATE_OVERALL_RC=1$", body))
        if zeros != 1:
            errors.append(
                "p17: %s gate artifact must carry exactly one "
                "P17_GATE_OVERALL_RC=0 (found %d)" % (mode, zeros)
            )
        if gate_rc == 0 and ones:
            errors.append(
                "p17: %s gate artifact carries P17_GATE_OVERALL_RC=1 while "
                "gate_exit==0" % mode
            )

    batch_a_row = linux_rows[by_mode["a"][0][0]]
    batch_a_head = str(batch_a_row.get("source_head") or "")
    errors.extend(
        p17_batch_a_replay_errors(
            batch_a_head,
            p17_artifact_texts(batch_a_row),
            git_runner=git_runner,
        )
    )
    ancestry_runner = git_runner or git_capture
    for row in linux_rows:
        texts = p17_artifact_texts(row)
        carries_rust_ci = any(P17_RUST_CI_NEEDLE in text for text in texts)
        carries_gate_selftest = any(P17_GATE_SELFTEST_NEEDLE in text for text in texts)
        if not (carries_rust_ci or carries_gate_selftest):
            continue
        head = str(row.get("source_head") or "")
        if not head:
            continue
        if ancestry_runner(
            "merge-base", "--is-ancestor", P17_BATCH_B_DELIVERY, head
        ) is None:
            errors.append(
                "p17: rust-ci/gate-selftest row source_head %s does not descend from the "
                "batch B delivery commit %s (the rust_ci did not compile batch B)"
                % (head, P17_BATCH_B_DELIVERY)
            )
    return errors

# PLAN §Acceptance·质量门 第 1 条: rust-ci equality never derives its
# expectation from the audited set. 67th revision: p9-p14 keep the historical
# six-phase artifact; p15 onward record under the then-current audit surface.
# 100th revision: p21 joins AUDITED_PHASES, so its artifact carries phases=13
# (the 12-phase surface predates p21; see decisions/p21-audit-count.md).
EXPECTED_BASE_PHASE_COUNT = 6
# 104th plan-audit N01: the audit surface grew from 12 to 13 when p21 joined.
# Historical gates keep their recorded value, so a phase accepts both; a
# missing key is fail-closed (no fallback to the historical six).
AUDIT_PHASES_COUNT = {
    **{"p%d" % index: {6, 13} for index in range(9, 15)},
    **{"p%d" % index: {12, 13} for index in range(15, 21)},
    "p21": {13},
}


def marker_patterns(identifier):
    """Return (patterns, require_all) or None.

    p12/p13/p14 ids promise a conjunction of markers (§pN 细节); the older
    suffix rules are alternatives (e.g. a rollback log may carry any one
    predicate).
    """
    if identifier in PHASE_MARKERS:
        return PHASE_MARKERS[identifier], True
    for suffix, patterns in ACCEPTANCE_MARKERS.items():
        if identifier.endswith("-" + suffix):
            return patterns, False
    return None


def rust_ci_equality_errors(phase, text, gate_exists, form=None):
    """PLAN §Acceptance·质量门 第 3 条 (58th revision; 63rd revision: form).

    The expectation is the fixed BASE cardinality 6, never the audited set's
    length. The self-skip must match ``audit_skip_form``: `first` = exactly one
    ``never-recorded``, `rerecord` = exactly one
    ``gate-invalid-pending-rerecord``, `final` = zero self-skips. A historical
    gate without the field (`form is None`) keeps the pre-revision check.
    """
    if int(phase[1:]) < 9:
        return []
    errors = []
    if "[OK] rust_ci.sh completed" not in text:
        errors.append("rust-ci: log lacks '[OK] rust_ci.sh completed'")
    allowed = AUDIT_PHASES_COUNT.get(phase)
    if allowed is None:
        errors.append("rust-ci: AUDIT_PHASES_COUNT has no entry for %s (fail-closed)" % phase)
        return errors
    expected = "|".join(str(value) for value in sorted(allowed))
    if not re.search(
        r"(?m)^AUDIT_SUMMARY phases=(?:%s) errors=0 skipped=\d+$" % expected,
        text,
    ):
        errors.append(
            "rust-ci: log lacks the line-start AUDIT_SUMMARY phases=(%s) errors=0 skipped=<m>"
            % expected
        )
    skips = []
    for line in text.splitlines():
        match = re.match(r"^AUDIT_SKIP=%s reason=(\S+)$" % re.escape(phase), line)
        if match:
            skips.append(match.group(1))
    if form is None:
        # Grandfather (pre-63rd revision gates): bound by existence, ≤1 skip.
        allowed = "gate-invalid-pending-rerecord" if gate_exists else "never-recorded"
        for reason in skips:
            if reason != allowed:
                errors.append(
                    "rust-ci: %s self-skip reason %r is invalid for a %s record "
                    "(allowed: %s)"
                    % (phase, reason, "re-record" if gate_exists else "first", allowed)
                )
        if len(skips) > 1:
            errors.append(
                "rust-ci: %s carries %d self-skip line(s); at most one is allowed"
                % (phase, len(skips))
            )
        return errors
    if form == "final":
        if skips:
            errors.append(
                "rust-ci: %s is recorded as audit_skip_form=final but the artifact "
                "carries %d self-skip line(s); final must be skip-free" % (phase, len(skips))
            )
        return errors
    expected_reason = {
        "first": "never-recorded",
        "rerecord": "gate-invalid-pending-rerecord",
    }.get(form)
    if expected_reason is None:
        errors.append(
            "rust-ci: %s has unknown audit_skip_form %r (expected first/rerecord/final)"
            % (phase, form)
        )
        return errors
    if len(skips) != 1:
        errors.append(
            "rust-ci: %s audit_skip_form=%s requires exactly one self-skip line "
            "(got %d)" % (phase, form, len(skips))
        )
    elif skips[0] != expected_reason:
        errors.append(
            "rust-ci: %s self-skip reason %r does not match audit_skip_form=%s "
            "(expected %s)" % (phase, skips[0], form, expected_reason)
        )
    return errors


def p14_feature_errors(identifier, text, gate_exists):
    """PLAN §p14 细节: first record uses [NOT-RUN]; a re-record uses both [OK]."""
    errors = []
    if not gate_exists:
        if not re.search(
            r"(?m)^\[NOT-RUN\] feature gate motor-router/obfuscation-sdk(:.*)?$", text
        ):
            errors.append(
                "%s: first record needs '[NOT-RUN] feature gate motor-router/obfuscation-sdk'"
                % identifier
            )
        if not re.search(r"(?m)^P14_STEP_RC feature-gating=0$", text):
            errors.append("%s: first record needs P14_STEP_RC feature-gating=0" % identifier)
        return errors
    for feature in ("motor-router/obfuscation-sdk", "motor-router/obfuscation-reject"):
        if not re.search(r"(?m)^\[OK\] feature gate %s$" % re.escape(feature), text):
            errors.append("%s: re-record needs '[OK] feature gate %s'" % (identifier, feature))
    if not re.search(r"(?m)^P14_STEP_RC features=0$", text):
        errors.append("%s: re-record needs P14_STEP_RC features=0" % identifier)
    return errors


def p12_feature_errors(identifier, text, gate_exists):
    """PLAN §p12 细节 (58th revision): stage-selected feature-gating markers."""
    errors = []
    if not gate_exists:
        if not re.search(
            r"(?m)^\[NOT-RUN\] feature gate motor-scheduler/runtime(:.*)?$", text
        ):
            errors.append(
                "%s: first record needs '[NOT-RUN] feature gate motor-scheduler/runtime'"
                % identifier
            )
        if re.search(r"(?m)^\[OK\] feature gate motor-scheduler/runtime$", text):
            errors.append(
                "%s: first record must not carry '[OK] feature gate motor-scheduler/runtime'"
                % identifier
            )
        if not re.search(r"(?m)^P12_STEP_RC feature-gating=0$", text):
            errors.append("%s: first record needs P12_STEP_RC feature-gating=0" % identifier)
        return errors
    if not re.search(r"(?m)^\[OK\] feature gate motor-scheduler/runtime$", text):
        errors.append(
            "%s: re-record needs '[OK] feature gate motor-scheduler/runtime'" % identifier
        )
    if not re.search(r"(?m)^P12_STEP_RC feature-gating=0$", text):
        errors.append("%s: re-record needs P12_STEP_RC feature-gating=0" % identifier)
    return errors


def p12_manifest_mode_errors(identifier, text, gate_exists):
    """PLAN §p12 (58th revision): MODE is selected by the recording stage."""
    expected = "refresh" if gate_exists else "first"
    match = re.search(r"(?m)^P12_MANIFEST_MODE=(first|refresh)$", text)
    if match is None:
        return ["%s: needs P12_MANIFEST_MODE=<first|refresh>" % identifier]
    if match.group(1) != expected:
        return [
            "%s: P12_MANIFEST_MODE=%s but the %s record requires %s"
            % (identifier, match.group(1), "re-record" if gate_exists else "first", expected)
        ]
    return []


def acceptance_marker_errors(entries, gate_exists=None, audit_skip_form=None):
    errors = []
    for entry in entries or []:
        identifier = entry.get("id", "")
        matched = marker_patterns(identifier)
        if matched is None:
            continue
        patterns, require_all = matched
        kind = identifier
        # 78th revision (PLAN §p17 细节): `patterns == []` is a FAIL, never a
        # vacuous pass.
        if not patterns:
            errors.append(
                "acceptance %s: empty marker array is treated as missing (PLAN §p17 细节)"
                % identifier
            )
            continue
        pointer = str(entry.get("evidence", ""))
        if not pointer.startswith(("artifact:", "host:")):
            errors.append(
                "acceptance %s: marker check needs an artifact/host log, got %r (R45-16(iv))"
                % (identifier, pointer)
            )
            continue
        path = pointer.split(":", 1)[1].rsplit("@sha256:", 1)[0]
        try:
            with open(path, "r", encoding="utf-8", errors="replace") as handle:
                text = handle.read()
        except OSError:
            errors.append("acceptance %s: cannot read marker log %s" % (identifier, path))
            continue
        phase = identifier.split("-", 1)[0]
        exists = gate_exists if gate_exists is not None else os.path.isfile(
            "out/gate-%s.json" % phase
        )
        if phase == "p17":
            # R83-7a: the retired wall-clock marker must never come back, and
            # the batch A evidence pointer is dereferenced (shape is not proof).
            if P17_RETIRED_MARKER_RE.search(text):
                errors.append(
                    "acceptance %s: retired marker P17_BATCH_A_BEFORE_B must not appear "
                    "(R83-7a; the batch-order predicate no longer claims wall-clock order)"
                    % identifier
                )
            errors.extend(
                "acceptance %s: %s" % (identifier, message)
                for message in p17_batch_a_evidence_errors(text)
            )
        if identifier.endswith("-rust-ci"):
            errors.extend(
                "acceptance %s: %s" % (identifier, message)
                for message in rust_ci_equality_errors(phase, text, exists, audit_skip_form)
            )
        if identifier in ("p14-features", "p14-feature-gating"):
            errors.extend(p14_feature_errors(identifier, text, exists))
            continue
        if identifier in ("p12-features", "p12-feature-gating"):
            errors.extend(p12_feature_errors(identifier, text, exists))
            continue
        if identifier == "p12-fixtures-manifest":
            errors.extend(p12_manifest_mode_errors(identifier, text, exists))
        if identifier in EXACT_LIST_TARGETS:
            marker, expected = EXACT_LIST_TARGETS[identifier]
            seen = {
                match.group(1)
                for match in re.finditer(
                    r"(?m)^%s ([A-Za-z0-9_]+)=[1-9]\d*$" % re.escape(marker), text
                )
            }
            if seen != expected:
                errors.append(
                    "acceptance %s: %s target set %s != §pN fixed set %s"
                    % (identifier, marker, sorted(seen), sorted(expected))
                )
                continue
        if require_all:
            found = all(pattern.search(text) for pattern in patterns)
        else:
            found = any(pattern.search(text) for pattern in patterns)
        if not found:
            errors.append(
                "acceptance %s: %s log %s has none of the required marker(s) (R45-16(iv))"
                % (identifier, kind, path)
            )
    return errors


EVIDENCE_PATH_ALLOWED_EXACT = {"PROGRESS.md"}
EVIDENCE_PATH_PREFIXES = ("out/", "workflow/")


def evidence_commit_errors(entries, _override=None):
    """R45-14: `[evidence]` commits are path-restricted and never code commits.

    ``_override`` is the selftest hook: ``(title, paths)`` replaces the git
    lookup so the path-set and title counterexamples are exercised without
    creating commits in the real repository.
    """
    errors = []
    clean = []
    for raw in entries or []:
        parts = str(raw).split("=", 1)
        if len(parts) != 2:
            errors.append("--evidence-commit %r must be sha=reason" % raw)
            continue
        sha, reason = parts[0].strip(), parts[1].strip()
        if not SHA_RE.match(sha):
            errors.append("evidence commit %r is not a git sha" % sha)
            continue
        if not reason:
            errors.append("evidence commit %s needs a reason" % sha)
            continue
        if _override is not None:
            title, paths = _override
        else:
            title = git_capture("log", "-1", "--format=%s", sha)
            if title is None:
                errors.append("evidence commit %s is not resolvable" % sha)
                continue
            paths = git_capture("diff-tree", "--no-commit-id", "--name-only", "-r", sha) or ""
        if not str(title).strip().startswith("[evidence]"):
            errors.append(
                "evidence commit %s title must start with [evidence] (R45-14): %r"
                % (sha, str(title).strip()[:80])
            )
            continue
        bad = []
        path_list = paths if isinstance(paths, list) else str(paths).splitlines()
        for path in path_list:
            if path.startswith(EVIDENCE_PATH_PREFIXES) or path in EVIDENCE_PATH_ALLOWED_EXACT:
                continue
            if path.endswith(".md") and "/" not in path:
                continue
            bad.append(path)
        if bad:
            errors.append(
                "evidence commit %s touches non-evidence path(s): %s (R45-14)"
                % (sha, ", ".join(bad[:5]))
            )
            continue
        clean.append({"sha": sha, "reason": reason})
    return clean, errors

ENV_EVIDENCE_RE = re.compile(r"^([A-Z][A-Z0-9_]*)=([A-Za-z0-9_.:/-]+)$")


def validate_env_evidence(entries, evidence):
    """A9 / R21-11(i): a declared environment variable must be recorded by the evidence.

    Declaring ``env:MOTOR_RUNTIME_STRICT=1`` (or ``--env-evidence``) is only useful
    when some artifact/host command actually shows that variable took effect;
    otherwise the declaration is free-text and the record is invalid.
    """
    errors = []
    clean = []
    for raw in entries or []:
        match = ENV_EVIDENCE_RE.match(str(raw).strip())
        if not match:
            errors.append("--env-evidence %r must be VAR=VALUE" % (raw,))
            continue
        token = "%s=%s" % (match.group(1), match.group(2))
        if token in clean:
            continue
        resolvable = False
        for row in evidence or []:
            if row.get("kind") == "host" and token in (row.get("command") or ""):
                resolvable = True
            for artifact in row.get("artifacts", []) or []:
                path = artifact.get("path")
                if not path or not os.path.isfile(path):
                    continue
                try:
                    with open(path, "r", encoding="utf-8", errors="replace") as handle:
                        if token in handle.read():
                            resolvable = True
                except OSError:
                    continue
        if not resolvable:
            errors.append(
                "env evidence %s is declared but no evidence artifact/host command records it "
                "(A9 21st revision, R21-11i)" % token
            )
            continue
        clean.append(token)
    return clean, errors


def rust_only_env_errors(phase, evidence, env_evidence):
    """A40.15 / AM-20(ii): p7+ rust-only gates must declare their env evidence.

    If any artifact or host command selects a rust runtime, the record is invalid
    unless ``MOTOR_RUNTIME_STRICT=1`` is both declared and resolvable in evidence.
    """
    try:
        number = int(phase[1:])
    except (ValueError, IndexError):
        return []
    if number < 7:
        return []
    selects_rust = False
    pattern = re.compile(r"MOTOR_RUNTIME(?:_[A-Z]+)*=rust(?![A-Za-z_])")
    for row in evidence or []:
        if pattern.search(row.get("command") or ""):
            selects_rust = True
        for artifact in row.get("artifacts", []) or []:
            path = artifact.get("path")
            if not path or not os.path.isfile(path):
                continue
            try:
                with open(path, "r", encoding="utf-8", errors="replace") as handle:
                    if pattern.search(handle.read()):
                        selects_rust = True
            except OSError:
                continue
    if selects_rust and "MOTOR_RUNTIME_STRICT=1" not in (env_evidence or []):
        return [
            "%s selects a rust runtime but --env-evidence MOTOR_RUNTIME_STRICT=1 is missing "
            "(A40.15/AM-20(ii))" % phase
        ]
    return []


def identity_line_values(path):
    """Return (trees, heads) parsed from the whole log (A9 19th revision).

    Identity lines are parsed over the full artifact, not a fixed prefix, so an
    identity block that drifted past line 30 can never pass silently.
    """
    try:
        with open(path, "r", encoding="utf-8", errors="replace") as handle:
            text = handle.read()
    except OSError:
        return None
    return sorted(set(IDENTITY_TREE_RE.findall(text))), sorted(set(IDENTITY_HEAD_RE.findall(text)))


def validate_artifact_headers(evidence):
    """A9 (19th revision): every log artifact must parse exactly one identity set.

    Logs (``.log``) must print exactly one ``snapshot_tree`` and one
    ``source_head`` value over the full text, and both must equal the evidence
    row. Missing identity is a hard failure. Non-log artifacts (junit XML, JSON)
    carry no gate identity line and are bound through the artifact record fields.
    """
    errors = []
    for index, row in enumerate(evidence):
        if row.get("kind") != "linux-gate":
            continue
        for artifact in row.get("artifacts", []):
            path = artifact.get("path") or ""
            if not os.path.isfile(path) or not path.endswith(".log"):
                continue
            parsed = identity_line_values(path)
            if parsed is None:
                errors.append("evidence[%d] artifact %s cannot be read for identity parsing" % (index, path))
                continue
            trees, heads = parsed
            if not trees or not heads:
                errors.append(
                    "evidence[%d] artifact %s has no linux-gate identity line "
                    "(source_head/snapshot_tree) in the full log; logs must carry one"
                    % (index, path)
                )
                continue
            if len(trees) != 1 or len(heads) != 1:
                errors.append(
                    "evidence[%d] artifact %s carries multiple identity sets (trees=%s heads=%s)"
                    % (index, path, ",".join(trees), ",".join(heads))
                )
                continue
            if trees[0] != row.get("snapshot_tree"):
                errors.append(
                    "evidence[%d] artifact %s header snapshot_tree %s != %s"
                    % (index, path, trees[0], row.get("snapshot_tree"))
                )
            if heads[0] != row.get("source_head"):
                errors.append(
                    "evidence[%d] artifact %s header source_head %s != %s"
                    % (index, path, heads[0], row.get("source_head"))
                )
    return errors


def _gate_artifact_digests(document):
    digests = {}
    for row in document.get("evidence", []) or []:
        if not isinstance(row, dict):
            continue
        for artifact in row.get("artifacts", []) or []:
            digest = artifact.get("sha256")
            if digest:
                digests.setdefault(digest, artifact.get("path", "?"))
    for entry in document.get("acceptance", []) or []:
        if not isinstance(entry, dict):
            continue
        pointer = str(entry.get("evidence", ""))
        if "@sha256:" in pointer:
            digest = pointer.rsplit("@sha256:", 1)[1]
            if HEX64_RE.match(digest):
                digests.setdefault(digest, pointer.rsplit("@sha256:", 1)[0])
    return digests


def validate_artifact_reuse(phase, evidence, acceptance):
    """A9 (19th revision): reuse is keyed by content sha256, not path@sha256.

    The same bytes may not be gate evidence for two different phases; re-run the
    assertion on the phase's own tree instead. A cross-phase reuse registration
    is deliberately not offered here: the audit contract requires a fresh
    artifact (or an explicit decision that the old one cannot be re-run, in
    which case the pointer must not be the only evidence on either side).
    """
    errors = []
    current = {}
    for row in evidence:
        if row.get("kind") != "linux-gate":
            continue
        for artifact in row.get("artifacts", []) or []:
            digest = artifact.get("sha256")
            if digest:
                current.setdefault(digest, artifact.get("path", "?"))
    for entry in acceptance or []:
        pointer = str(entry.get("evidence", ""))
        if "@sha256:" in pointer:
            digest = pointer.rsplit("@sha256:", 1)[1]
            if HEX64_RE.match(digest):
                current.setdefault(digest, pointer.rsplit("@sha256:", 1)[0])
    if not current:
        return errors
    for gate_path in sorted(pathlib.Path("out").glob("gate-p*.json")):
        if gate_path.name == "gate-%s.json" % phase:
            continue
        try:
            document = json.loads(gate_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            continue
        others = _gate_artifact_digests(document)
        shared = sorted(set(current) & set(others))
        for digest in shared:
            errors.append(
                "artifact content %s (%s) is already gate evidence in %s for %s; "
                "re-run the assertion on this phase's own tree (A9 reuse key = content sha256)"
                % (digest, current[digest], gate_path.name, others[digest])
            )
    return errors


def validate_rollback_registration(commits, rollback_reverted, extra_entries, segment_entries, reuse="", phase=None):
    """A9 (16th revision): reverse-order coverage, extra commits, segmented drills."""
    errors = []
    extra = []
    for raw in extra_entries:
        parts = raw.split("=", 2)
        if len(parts) != 3:
            errors.append("--rollback-extra-commit %r must be sha=reason=decision" % raw)
            continue
        sha, reason, decision = (item.strip() for item in parts)
        if not SHA_RE.match(sha):
            errors.append("rollback extra commit %r is not a git sha" % sha)
            continue
        if sha in commits:
            errors.append("rollback extra commit %s is already in commits[]" % sha)
            continue
        if not reason:
            errors.append("rollback extra commit %s needs a reason" % sha)
            continue
        decision_path = decision.split("#", 1)[0]
        if git_capture("cat-file", "-e", decision_path) is None:
            errors.append("rollback extra commit %s decision %r is not resolvable" % (sha, decision))
            continue
        path_errors = extra_commit_path_errors(sha, phase)
        if path_errors:
            errors.extend(path_errors)
            continue
        extra.append({"sha": sha, "reason": reason, "decision": decision})
    unknown = [sha for sha in rollback_reverted if sha not in commits]
    for sha in unknown:
        if not any(item["sha"] == sha for item in extra):
            errors.append(
                "rollback_reverted %s is not in commits[]; register --rollback-extra-commit with a decision"
                % sha
            )
    segments = []
    for raw in segment_entries:
        parts = raw.split("@", 2)
        if len(parts) != 3:
            errors.append("--rollback-segment %r must be commits@base@log_artifact" % raw)
            continue
        commit_list = [item for item in parts[0].split(",") if item]
        base = parts[1].strip()
        path, digest = split_artifact(parts[2].strip())
        if not commit_list or any(not SHA_RE.match(item) for item in commit_list):
            errors.append("--rollback-segment %r commit list is invalid" % raw)
            continue
        if git_capture("cat-file", "-e", "%s^{commit}" % base) is None:
            errors.append("--rollback-segment base %r is not a commit" % base)
            continue
        if full_sha(base) in {full_sha(item) for item in commit_list}:
            errors.append(
                "--rollback-segment base %s equals a reverted sha in its own segment "
                "(A9: base must contain, not be, the reverted commit)" % base
            )
            continue
        # 85th revision: p17's gate JSON records a real ancestor, never the
        # synthetic drill base (a child of the tip with the same tree).  Older
        # phases keep their historical synthetic bases (PROMPT 4.6: no
        # retroactive invalidation).
        if phase == "p17":
            not_ancestor = [
                sha for sha in commit_list
                if git_capture("merge-base", "--is-ancestor", base, sha) is None
            ]
            if not_ancestor:
                errors.append(
                    "--rollback-segment base %s is not an ancestor of %s "
                    "(p17 gate JSON records the real base; synthetic drill bases stay in the log)"
                    % (base, ", ".join(not_ancestor))
                )
                continue
        if not os.path.isfile(path):
            errors.append("--rollback-segment log artifact does not exist: %s" % path)
            continue
        actual = sha256_file(path)
        if digest is not None and digest != actual:
            errors.append("--rollback-segment log artifact %s sha256 mismatch" % path)
            continue
        segments.append(
            {
                "commits": commit_list,
                "base": base,
                "log_artifact": "%s@sha256:%s" % (path, actual),
            }
        )
    if segments and commits:
        # R65-2(d): segments are slices of commits[] in both directions.
        commit_set = set(commits)
        for segment in segments:
            outside = [sha for sha in segment["commits"] if sha not in commit_set]
            if outside:
                errors.append(
                    "rollback segment commit(s) %s are not in commits[]"
                    % ", ".join(outside)
                )
    if commits:
        expected = list(reversed(commits))
        extra_shas = {item["sha"] for item in extra}
        core = [sha for sha in rollback_reverted if sha not in extra_shas]
        if core != expected:
            if reuse and expected[1:] == core:
                pass
            elif segments:
                covered = [sha for segment in segments for sha in segment["commits"]]
                missing = [sha for sha in commits if sha not in covered]
                if missing:
                    errors.append(
                        "rollback_segments do not cover commits[]; missing: %s" % ", ".join(missing)
                    )
            else:
                errors.append(
                    "rollback_reverted must equal commits[] in reverse order %s (got %s); "
                    "use --rollback-segment for a segmented drill" % (expected, rollback_reverted)
                )
        # 90th revision (PLAN AMEND-13): a two-batch phase records s2 only.
        if not segments and not reuse and phase in MULTI_BATCH_PHASES:
            errors.append(
                "%s is a two-batch phase: a single-segment (s1) rollback is "
                "invalid, use --rollback-segment for each batch (PLAN AMEND-13)"
                % phase
            )
    return extra, segments, errors


def _log_has_revert_ok(path, shas):
    try:
        text = pathlib.Path(path).read_text(encoding="utf-8", errors="replace")
    except OSError:
        return False, ["rollback log cannot be read: %s" % path]
    errors = []
    lines = text.splitlines()
    for sha in shas:
        if not any(sha in line and "revert_rc=0" in line for line in lines):
            errors.append("rollback log %s has no %s revert_rc=0 line" % (path, sha))
    return not errors, errors


def rollback_reuse_errors(decision):
    """A9: a no-code fix-up may reuse the previous drill, but only with a decision."""
    if not decision:
        return []
    path = decision.split("#", 1)[0]
    if git_capture("ls-files", "--error-unmatch", path) is None:
        return ["--rollback-reuse-decision %r is not a git-tracked decision" % decision]
    return []


def validate_rollback_log(rollback_rc, rollback_log, rollback_reverted, segments, reuse_decision="",
                          require_versioned=False):
    """A9 (19th revision): a verified rollback needs an original green attempt log.

    Each reverted commit must appear on a line carrying ``revert_rc=0``. For a
    segmented drill, every segment's log is checked over its own commit list.
    A no-code fix-up may reuse the previous drill when
    ``--rollback-reuse-decision`` names a resolvable decision (PLAN A9); the log
    still has to exist and match its declared sha256.
    """
    errors = []
    clean = None
    if rollback_rc != 0:
        return clean, errors
    if segments:
        for segment in segments:
            path = segment["log_artifact"].rsplit("@sha256:", 1)[0]
            if not os.path.isfile(path):
                errors.append("rollback segment log does not exist: %s" % path)
                continue
            if require_versioned and git_capture("ls-files", "--error-unmatch", path) is None:
                errors.append(
                    "rollback segment log %s is not git-tracked (R42-(ix))" % path
                )
                continue
            if reuse_decision:
                continue
            ok, segment_errors = _log_has_revert_ok(path, segment["commits"])
            errors.extend(segment_errors)
        return clean, errors
    if not rollback_log:
        errors.append(
            "rollback_rc=0 requires --rollback-log <path>[@sha256:<hex>] "
            "(or --rollback-segment with log artifacts); a boolean alone is not evidence"
        )
        return clean, errors
    path, digest = split_artifact(rollback_log)
    if not os.path.isfile(path):
        errors.append("--rollback-log does not exist: %s" % path)
        return clean, errors
    if require_versioned and git_capture("ls-files", "--error-unmatch", path) is None:
        errors.append("--rollback-log %s is not git-tracked (R42-(ix))" % path)
        return clean, errors
    actual = sha256_file(path)
    if digest is not None:
        if not HEX64_RE.match(digest):
            errors.append("--rollback-log sha256 %r is not 64 hex chars" % digest)
            return clean, errors
        if digest != actual:
            errors.append("--rollback-log sha256 mismatch (declared %s, actual %s)" % (digest, actual))
            return clean, errors
    if not reuse_decision:
        ok, log_errors = _log_has_revert_ok(path, rollback_reverted)
        errors.extend(log_errors)
        if not ok:
            return clean, errors
    clean = {"path": path, "sha256": actual}
    return clean, errors


CONFLICT_RESOLVED_RE = re.compile(
    r"^CONFLICT_RESOLVED sha=([0-9a-f]{7,40}) path=(\S+) strategy=(theirs|ours|rm) "
    r"decision=(\S+)$"
)
ROLLBACK_CONFLICT_PREFIXES = ("scripts/", "decisions/")
ROLLBACK_CONFLICT_FILES = {"Cargo.lock", "PROGRESS.md", "out/not-proven-history.json"}
ROLLBACK_CONFLICT_RE = re.compile(r"^out/not-proven-p\d+\.json$")
ROLLBACK_CONFLICT_PRODUCT_PREFIXES = (
    "crates/", "fixtures/", "capabilities/", "parity/", "tests/", "motor/",
)
ROLLBACK_CONFLICT_PRODUCT_FILES = {"build.sh", "setup.py"}


def _rollback_conflict_path_ok(path):
    """PLAN §p12 (58th revision): the closed conflict-resolution path set."""
    if path.startswith(ROLLBACK_CONFLICT_PREFIXES):
        return True
    return path in ROLLBACK_CONFLICT_FILES or bool(ROLLBACK_CONFLICT_RE.match(path))


def _rollback_conflict_is_product(path):
    return path.startswith(ROLLBACK_CONFLICT_PRODUCT_PREFIXES) or path in (
        ROLLBACK_CONFLICT_PRODUCT_FILES
    )


def rollback_conflict_errors(path):
    """Every CONFLICT_RESOLVED line must be machine-checkable (PLAN §p12)."""
    errors = []
    try:
        text = pathlib.Path(path).read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ["rollback log cannot be read for conflict check: %s" % path]
    for line in text.splitlines():
        if "CONFLICT_RESOLVED" not in line:
            continue
        match = CONFLICT_RESOLVED_RE.match(line)
        if match is None:
            errors.append(
                "%s: malformed CONFLICT_RESOLVED line %r (needs sha/path/strategy/decision)"
                % (path, line[:120])
            )
            continue
        _sha, conflict_path, strategy, decision = match.groups()
        if _rollback_conflict_is_product(conflict_path):
            errors.append(
                "%s: CONFLICT_RESOLVED on product path %s invalidates the attempt"
                % (path, conflict_path)
            )
            continue
        if not _rollback_conflict_path_ok(conflict_path):
            errors.append(
                "%s: CONFLICT_RESOLVED path %s is outside the closed set "
                "(Cargo.lock/scripts/**/PROGRESS.md/out/not-proven-*.json/decisions/**)"
                % (path, conflict_path)
            )
        if conflict_path == "Cargo.lock" and strategy != "theirs":
            errors.append(
                "%s: Cargo.lock conflict must resolve with strategy=theirs, got %s"
                % (path, strategy)
            )
        decision_path = decision.split(":", 1)[-1]
        if git_capture("cat-file", "-e", "HEAD:%s" % decision_path) is None:
            errors.append(
                "%s: CONFLICT_RESOLVED decision %r does not resolve in HEAD"
                % (path, decision)
            )
    return errors


def rollback_main_conflict_errors(main_log_raw, acceptance):
    """R65-2(c): the P12–P14 main predicate log is part of the conflict purity
    check, whether it arrives via --rollback-main-log or as an acceptance
    artifact pointer."""
    pointers = set()
    if main_log_raw:
        pointers.add(split_artifact(main_log_raw)[0])
    for item in acceptance:
        for match in re.finditer(r"artifact:(out/[^\s\"@]*rollback-main[^\s\"@]*)", json.dumps(item)):
            pointers.add(match.group(1))
    errors = []
    for path in sorted(pointers):
        if not os.path.isfile(path):
            errors.append("rollback-main: main predicate log does not exist: %s" % path)
            continue
        errors.extend(rollback_conflict_errors(path))
    return errors


def p12_rollback_errors(commits, segments, main_log_raw, require_tracked=True):
    """PLAN §p12 (58th revision): P12_ROLLBACK_HEAD binds the main predicate log."""
    errors = []
    if not main_log_raw:
        return [
            "p12-rollback: --rollback-main-log <path>[@sha256:<hex>] is required; "
            "the main predicate log carries P12_ROLLBACK_HEAD"
        ]
    path, digest = split_artifact(main_log_raw)
    if not os.path.isfile(path):
        return ["p12-rollback: main log does not exist: %s" % path]
    actual = sha256_file(path)
    if digest is not None and digest != actual:
        return ["p12-rollback: main log sha256 mismatch (declared %s, actual %s)" % (digest, actual)]
    if require_tracked and git_capture("ls-files", "--error-unmatch", path) is None:
        return ["p12-rollback: main log %s is not git-tracked" % path]
    try:
        text = pathlib.Path(path).read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ["p12-rollback: cannot read main log %s" % path]
    if not re.search(r"(?m)^P12_ROLLBACK_MAIN=0$", text):
        errors.append("p12-rollback: main log lacks the line-start P12_ROLLBACK_MAIN=0")
    match = re.search(r"(?m)^P12_ROLLBACK_HEAD=([0-9a-f]{7,40})$", text)
    if match is None:
        errors.append("p12-rollback: main log lacks P12_ROLLBACK_HEAD=<sha>")
    else:
        head_full = git_capture("rev-parse", "%s^{commit}" % match.group(1))
        target_full = git_capture("rev-parse", "%s^{commit}" % commits[-1])
        if not head_full or not target_full or head_full != target_full:
            errors.append(
                "p12-rollback: P12_ROLLBACK_HEAD=%s does not resolve to commits[-1]=%s"
                % (match.group(1), commits[-1])
            )
    errors.extend(rollback_conflict_errors(path))
    for segment in segments:
        segment_path = segment["log_artifact"].rsplit("@sha256:", 1)[0]
        errors.extend(rollback_conflict_errors(segment_path))
    return errors


def build_payload(phase, gate_raw, rollback_raw, evidence_dsl, commits, junit_path,
                  junit_commit="", rollback_verified_for="", rollback_reverted=None,
                  checksums=True, meta_path="", acceptance=None, rollback_extra=None,
                  rollback_segments=None, strict_acceptance=False, rollback_log_raw="",
                  rollback_reuse="", env_evidence=None, evidence_commits=None,
                  require_versioned=False, commit_set_check=False,
                  gate_exists_override=None, rollback_main_log_raw="",
                  audit_skip_form="__auto__"):
    errors = []
    rollback_reverted = list(rollback_reverted or [])
    acceptance = list(acceptance or [])
    rollback_extra = list(rollback_extra or [])
    rollback_segments = list(rollback_segments or [])
    if not PHASE_RE.match(phase):
        errors.append("invalid phase %r (expected p0..p22)" % phase)
    gate_rc = parse_rc(gate_raw, "--gate-rc")
    rollback_rc = parse_rc(rollback_raw, "--rollback-rc")
    if gate_rc is None or rollback_rc is None:
        errors.append("gate/rollback rc must be integers")
    rows, failure_raw, dsl_errors = parse_evidence_dsl(evidence_dsl or "")
    errors.extend(dsl_errors)
    evidence, evidence_errors = validate_evidence(rows, checksums)
    errors.extend(evidence_errors)
    # 90th revision (PLAN §执行面): p18+ records must carry the reproducible
    # product-tree identity; p0–p17 keep the grandfathered artifact.
    product_tree_sha, product_tree_equal, product_tree_errors_list = (
        product_tree_status(phase, commits, evidence)
    )
    errors.extend(product_tree_errors_list)
    errors.extend(p17_batch_row_errors(phase, evidence, gate_rc=gate_rc))
    failure_artifacts, failure_errors = validate_failure_artifacts(failure_raw)
    errors.extend(failure_errors)
    if gate_rc not in (None, 0) and not failure_artifacts:
        errors.append(
            "gate_exit=%r requires --failure-artifact <path>@sha256:<hex> (the run that decided the rc)"
            % gate_rc
        )
    if not commits:
        errors.append(
            "at least one --commit is required; a phase without a commit must use "
            "the operator-authorized dirty-manifest mode (PLAN.md §4 提交模型)"
        )
    seen = set()
    for sha in commits:
        if not SHA_RE.match(sha):
            errors.append("--commit %r is not a git sha (7-40 hex chars)" % sha)
        elif sha in seen:
            errors.append("--commit %r is duplicated" % sha)
        seen.add(sha)
    snapshot_shas = {row.get("snapshot_sha") for row in evidence if row.get("kind") == "linux-gate"}
    for sha in commits:
        if sha in snapshot_shas:
            errors.append("--commit %r is a snapshot sha; snapshot_sha must not enter commits[]" % sha)
    if commits:
        if rollback_verified_for != commits[-1]:
            errors.append(
                "rollback_verified_for %r must equal commits[-1] %r"
                % (rollback_verified_for or "<unset>", commits[-1])
            )
        missing = [sha for sha in commits if sha not in rollback_reverted]
        if rollback_reuse and commits and commits[-1] in missing:
            # A9: a no-code fix-up commit may be excluded when a decision says so.
            missing = [sha for sha in missing if sha != commits[-1]]
        if missing:
            errors.append("rollback_reverted must cover commits[]; missing: %s" % ", ".join(missing))
        errors.extend(validate_snapshot_binding(commits, evidence))
        extra, segments, rollback_errors = validate_rollback_registration(
            commits, rollback_reverted, rollback_extra, rollback_segments,
            reuse=rollback_reuse, phase=phase,
        )
        errors.extend(rollback_errors)
    else:
        extra, segments = [], []
    if commit_set_check and commits:
        errors.extend(
            commit_set_errors(phase, commits, [item["sha"] for item in extra])
        )
    if phase == "p12" and commit_set_check and commits:
        errors.extend(p12_rollback_errors(commits, segments, rollback_main_log_raw))
    errors.extend(validate_artifact_headers(evidence))
    clean_acceptance, acceptance_errors = validate_acceptance(
        acceptance, checksums, phase=phase, evidence=evidence, commits=commits,
        require_versioned=require_versioned,
    )
    errors.extend(acceptance_errors)
    if commit_set_check and phase in ("p13", "p14"):
        errors.extend(rollback_main_conflict_errors(rollback_main_log_raw, clean_acceptance))
    if audit_skip_form == "__auto__":
        audit_skip_form = audit_skip_form_for(phase)
    errors.extend(
        acceptance_marker_errors(clean_acceptance, gate_exists_override, audit_skip_form)
    )
    clean_evidence_commits, evidence_commit_errors_list = evidence_commit_errors(evidence_commits)
    errors.extend(evidence_commit_errors_list)
    errors.extend(validate_artifact_reuse(phase, evidence, clean_acceptance))
    clean_env_evidence, env_evidence_errors = validate_env_evidence(env_evidence, evidence)
    errors.extend(env_evidence_errors)
    errors.extend(rust_only_env_errors(phase, evidence, clean_env_evidence))
    errors.extend(rollback_reuse_errors(rollback_reuse))
    rollback_log, rollback_log_errors = validate_rollback_log(
        rollback_rc, rollback_log_raw, rollback_reverted, segments, rollback_reuse,
        require_versioned=require_versioned,
    )
    errors.extend(rollback_log_errors)
    if strict_acceptance and not clean_acceptance:
        errors.append("at least one --acceptance id=evidence is required (A9 16th revision)")
    junit_sha = None
    if junit_path:
        if not os.path.isfile(junit_path):
            errors.append("--junit does not exist: %s" % junit_path)
        else:
            junit_sha = sha256_file(junit_path)
    if junit_commit and not SHA_RE.match(junit_commit):
        errors.append("--junit-commit %r is not a git sha" % junit_commit)
    errors.extend(validate_junit_binding(phase, junit_path, junit_commit, evidence, meta_path))
    if errors:
        return None, errors

    linux_rows = [row for row in evidence if row["kind"] == "linux-gate"]
    env = linux_rows[0] if linux_rows else "host"
    payload = {
        "schema": 3,
        "phase": phase,
        "gate_exit": gate_rc,
        "rollback_verified": rollback_rc == 0,
        "rollback_exit": rollback_rc,
        "rollback_reverted": rollback_reverted,
        "rollback_verified_for": rollback_verified_for or None,
        "rollback_extra_commits": extra,
        "evidence_commits": clean_evidence_commits,
        "rollback_segments": segments,
        "rollback_log": rollback_log,
        "rollback_reuse_decision": rollback_reuse or None,
        "audit_skip_form": audit_skip_form,
        "acceptance": clean_acceptance,
        "env_evidence": clean_env_evidence,
        "env": env,
        "evidence": evidence,
        "commits": commits,
        "product_tree_sha": product_tree_sha,
        "product_tree_equal": product_tree_equal,
        "junit_sha256": junit_sha,
        "junit_commit": junit_commit or None,
        "failure_artifacts": failure_artifacts,
        "generated_at": datetime.datetime.now(datetime.timezone.utc)
        .replace(microsecond=0)
        .isoformat()
        .replace("+00:00", "Z"),
    }
    return payload, []


def write_identity_log(path, source_head, snapshot_sha, snapshot_tree, extra=""):
    path.write_text(
        "linux-gate: source_head=%s\nlinux-gate: exclusions=.omc\n"
        "linux-gate: snapshot_tree=%s snapshot_sha=%s\n%s"
        % (source_head, snapshot_tree, snapshot_sha, extra),
        encoding="utf-8",
    )


def run_selftest():
    global P17_BATCH_A_RUN_FILE
    tempdir = pathlib.Path(tempfile.mkdtemp(prefix=".record-gate-selftest-"))
    failures = 0

    head = git_capture("rev-parse", "HEAD")
    previous = git_capture("rev-parse", "HEAD~1")
    tree = git_capture("rev-parse", "HEAD^{tree}")
    if not head or not previous or not tree:
        print("[FAIL] selftest requires a git repository with >=2 commits", file=sys.stderr)
        return 2

    # R83-7/PLAN §p17 (iv): the batch A evidence marker is dereferenced against
    # the gate's run file.  The selftest redirects that lookup to a temp file so
    # the real out/ state is untouched; production keeps the gate path.
    p17_evidence_log = tempdir / "p17-batch-a.attempt1.log"
    p17_evidence_log.write_text("P17_BATCH_A_EVIDENCE_READY=1\n", encoding="utf-8")
    p17_evidence_sha = sha256_file(p17_evidence_log)
    P17_BATCH_A_RUN_FILE = str(tempdir / "p17-batch-a-run.json")
    pathlib.Path(P17_BATCH_A_RUN_FILE).write_text(
        json.dumps(
            {
                "started_at": "2026-11-17T00:00:00Z",
                "log": str(p17_evidence_log),
                "sha256": p17_evidence_sha,
            }
        ),
        encoding="utf-8",
    )

    artifact = tempdir / "evidence.log"
    write_identity_log(artifact, head, head, tree)
    no_identity = tempdir / "host-only.log"
    no_identity.write_text("host command output\n", encoding="utf-8")
    late_identity = tempdir / "late.log"
    late_identity.write_text(
        "".join("warning line %d\n" % index for index in range(54))
        + "linux-gate: source_head=%s\nlinux-gate: snapshot_tree=%s snapshot_sha=%s\n" % (head, tree, head),
        encoding="utf-8",
    )
    double_identity = tempdir / "double.log"
    write_identity_log(
        double_identity,
        head,
        head,
        tree,
        "linux-gate: snapshot_tree=%s snapshot_sha=%s\n" % (previous, previous),
    )
    junit_host = tempdir / "junit-host.xml"
    junit_host.write_text("<testsuites/>", encoding="utf-8")
    junit_linux = tempdir / "junit-linux.xml"
    junit_linux.write_text("<testsuites/>", encoding="utf-8")
    rollback_green = tempdir / "rollback.log"
    rollback_green.write_text(
        "revert sha=%s revert_rc=0\nrevert sha=%s revert_rc=0\n" % (previous, head),
        encoding="utf-8",
    )
    # R38-12: pick real commits that satisfy / violate the extra-commit admission
    # rule so the selftest does not depend on the shape of HEAD itself.
    allowed_extra = pick_extra_commit({previous, head}, True)
    mixed_extra = pick_extra_commit({previous, head, allowed_extra}, False)
    with open(rollback_green, "a", encoding="utf-8") as handle:
        for sha in (allowed_extra, mixed_extra):
            if sha:
                handle.write("revert sha=%s revert_rc=0\n" % sha)
    rollback_red = tempdir / "rollback-red.log"
    rollback_red.write_text("revert sha=%s revert_rc=1\n" % previous, encoding="utf-8")

    meta_ok = tempdir / "meta-ok.json"
    meta_ok.write_text(
        json.dumps(
            {
                "commit_sha": head,
                "platform": "win32",
                "generated_at": "2026-11-16T00:00:00Z",
                "junit_sha256": sha256_file(junit_host),
            }
        ),
        encoding="utf-8",
    )
    meta_stale = tempdir / "meta-stale.json"
    meta_stale.write_text(
        json.dumps(dict(json.loads(meta_ok.read_text(encoding="utf-8")), commit_sha=previous)),
        encoding="utf-8",
    )

    def line(*parts):
        return "\t".join(parts) + "\n"

    def lg_row(source_head, snapshot, *extra):
        return "".join(
            [
                line("LG", "linux-gate", "139.9.119.219:41842", "1.95.0", source_head,
                     snapshot, tree, "2026-11-16T00:00:00Z", "-"),
                *extra,
            ]
        )

    host = "".join(
        [
            line("HOST"),
            line("HMETA", "command", "bash tests/run_tests.sh"),
            line("HMETA", "rc", "0"),
            line("HMETA", "head", head),
        ]
    )
    lg = lg_row(head, head, line("ART", str(artifact), "-", "linux"))
    lg_no_art = lg_row(head, head)
    lg_no_snapshot = lg_row(head, "-", line("ART", str(artifact), "-", "linux"))
    lg_no_identity = lg_row(head, head, line("ART", str(no_identity), "-", "linux"))
    lg_late_identity = lg_row(head, head, line("ART", str(late_identity), "-", "linux"))
    lg_double_identity = lg_row(head, head, line("ART", str(double_identity), "-", "linux"))
    lg_junit = lg_row(head, head, line("ART", str(junit_linux), "-", "linux"))
    bad_digest = lg_row(head, head, line("ART", str(artifact), "0" * 64, "linux"))
    failed_run = line("FART", str(artifact))
    mixed = host + lg

    def expect(name, built, want_ok):
        nonlocal failures
        payload, errors = built
        ok = payload is not None and not errors
        if ok != want_ok:
            failures += 1
            print("[FAIL] selftest %r: payload=%r errors=%r" % (name, payload, errors), file=sys.stderr)
        else:
            print("[OK] selftest %r %s" % (name, "accepted" if want_ok else "rejected"))
        return payload

    base = dict(
        commits=[previous],
        rollback_verified_for=previous,
        rollback_reverted=[previous],
        rollback_log_raw="%s@sha256:%s" % (rollback_green, sha256_file(rollback_green)),
    )
    any_accept = ["g1=host:%s@sha256:%s" % (artifact, sha256_file(artifact))]
    payload = expect(
        "host row",
        build_payload("p4", "0", "0", host, junit_path=None, acceptance=any_accept, **base),
        True,
    )
    payload = expect(
        "linux-gate row with artifact",
        build_payload("p4", "0", "0", lg, junit_path=None,
                      acceptance=["g1=artifact:%s" % artifact], **base),
        True,
    )
    if payload is not None:
        row = payload["evidence"][0]
        artifact_row = row.get("artifacts", [{}])[0]
        if row["kind"] != "linux-gate" or not artifact_row.get("sha256"):
            failures += 1
            print("[FAIL] selftest: linux-gate row was not normalized", file=sys.stderr)
        if artifact_row.get("snapshot_tree") != tree or artifact_row.get("source_head") != head:
            failures += 1
            print("[FAIL] selftest: artifact record lost tree identity", file=sys.stderr)
    expect(
        "mixed host + linux-gate",
        build_payload("p4", "0", "0", mixed, junit_path=None, acceptance=any_accept, **base),
        True,
    )
    expect(
        "host junit with matching meta",
        build_payload("p4", "0", "0", host, junit_path=str(junit_host), junit_commit=head,
                      meta_path=str(meta_ok), acceptance=any_accept, **base),
        True,
    )
    expect(
        "host junit without meta",
        build_payload("p4", "0", "0", host, junit_path=str(junit_host), junit_commit=head,
                      acceptance=any_accept, **base),
        False,
    )
    expect(
        "host junit with stale meta",
        build_payload("p4", "0", "0", host, junit_path=str(junit_host), junit_commit=head,
                      meta_path=str(meta_stale), acceptance=any_accept, **base),
        False,
    )
    expect(
        "linux junit artifact + host junit fields",
        build_payload("p4", "0", "0", lg_junit, junit_path=str(junit_host), junit_commit=head,
                      acceptance=["g1=artifact:%s" % junit_linux], **base),
        False,
    )
    expect(
        "gate failure without failure artifact",
        build_payload("p4", "1", "0", host, junit_path=None, acceptance=any_accept, **base),
        False,
    )
    expect(
        "gate failure with failure artifact",
        build_payload("p4", "1", "0", host + failed_run, junit_path=None, acceptance=any_accept, **base),
        True,
    )
    expect(
        "failure artifact with wrong digest",
        build_payload("p4", "1", "0", host + line("FART", str(artifact), "0" * 64),
                      junit_path=None, acceptance=any_accept, **base),
        False,
    )
    expect(
        "linux-gate row without artifact",
        build_payload("p4", "0", "0", lg_no_art, junit_path=None, acceptance=any_accept, **base),
        False,
    )
    expect(
        "linux-gate row without snapshot_sha",
        build_payload("p4", "0", "0", lg_no_snapshot, junit_path=None, acceptance=any_accept, **base),
        False,
    )
    expect(
        "artifact sha256 mismatch",
        build_payload("p4", "0", "0", bad_digest, junit_path=None, acceptance=any_accept, **base),
        False,
    )
    expect(
        "log artifact without identity line",
        build_payload("p4", "0", "0", lg_no_identity, junit_path=None,
                      acceptance=["g1=artifact:%s" % no_identity], **base),
        False,
    )
    expect(
        "identity line at line 55 is still parsed",
        build_payload("p4", "0", "0", lg_late_identity, junit_path=None,
                      acceptance=["g1=artifact:%s" % late_identity], **base),
        True,
    )
    expect(
        "log artifact with two identity sets",
        build_payload("p4", "0", "0", lg_double_identity, junit_path=None,
                      acceptance=["g1=artifact:%s" % double_identity], **base),
        False,
    )
    expect(
        "closing (a)/(c) host pointer",
        build_payload("p4", "0", "0", host, junit_path=None,
                      acceptance=["p4-not-proven-check=host:%s@sha256:%s"
                                  % (artifact, sha256_file(artifact))], **base),
        False,
    )
    expect(
        "gate self-reference",
        build_payload("p4", "0", "0", host, junit_path=None,
                      acceptance=["G12=gate: p4"], **base),
        False,
    )
    expect(
        "unversioned acceptance artifact",
        build_payload("p4", "0", "0", lg, junit_path=None,
                      acceptance=["g1=artifact:%s" % artifact], require_versioned=True, **base),
        False,
    )
    expect(
        "rollback log missing",
        build_payload("p4", "0", "0", host, junit_path=None, acceptance=any_accept,
                      commits=[previous], rollback_verified_for=previous,
                      rollback_reverted=[previous]),
        False,
    )
    expect(
        "rollback log without revert_rc=0",
        build_payload("p4", "0", "0", host, junit_path=None, acceptance=any_accept,
                      commits=[previous], rollback_verified_for=previous,
                      rollback_reverted=[previous], rollback_log_raw=str(rollback_red)),
        False,
    )
    expect(
        "segment base equals reverted sha",
        build_payload("p4", "0", "0", host, junit_path=None, acceptance=any_accept,
                      commits=[previous], rollback_verified_for=previous,
                      rollback_reverted=[previous],
                      rollback_segments=["%s@%s@%s" % (previous, previous, rollback_green)]),
        False,
    )
    # R78-7b: short/full mixed spelling must still be rejected.
    expect(
        "segment base equals a short-spelled reverted sha",
        build_payload("p4", "0", "0", host, junit_path=None, acceptance=any_accept,
                      commits=[previous[:12]], rollback_verified_for=previous[:12],
                      rollback_reverted=[previous[:12]],
                      rollback_segments=["%s@%s@%s" % (previous[:12], previous, rollback_green)]),
        False,
    )
    # R42-(iv): segments may share one drill log, but each segment's commits
    # still need their own revert_rc=0 line in that shared log.
    rollback_partial = tempdir / "rollback-partial.log"
    rollback_partial.write_text("revert sha=%s revert_rc=0\n" % previous, encoding="utf-8")
    expect(
        "shared segment log missing a revert_rc=0 line",
        build_payload("p4", "0", "0", host, junit_path=None, acceptance=any_accept,
                      commits=[previous, head], rollback_verified_for=head,
                      rollback_reverted=[head, previous],
                      rollback_segments=[
                          "%s@%s@%s" % (previous, head, rollback_partial),
                          "%s@%s@%s" % (head, previous, rollback_partial),
                      ]),
        False,
    )
    expect(
        "snapshot_sha in commits",
        build_payload("p4", "0", "0", lg, junit_path=None, acceptance=any_accept, commits=[head],
                      rollback_verified_for=head, rollback_reverted=[head],
                      rollback_log_raw=str(rollback_green)),
        False,
    )
    expect(
        "snapshot does not contain commits[-1]",
        build_payload("p4", "0", "0",
                      lg_row(previous, previous, line("ART", str(artifact), "-", "linux")),
                      junit_path=None, commits=[head],
                      rollback_verified_for=head, rollback_reverted=[head],
                      acceptance=any_accept, rollback_log_raw=str(rollback_green)),
        False,
    )
    expect(
        "rollback coverage missing",
        build_payload("p4", "0", "0", host, junit_path=None, acceptance=any_accept,
                      commits=[previous, head], rollback_verified_for=head,
                      rollback_reverted=[head], rollback_log_raw=str(rollback_green)),
        False,
    )
    expect(
        "rollback_verified_for mismatch",
        build_payload("p4", "0", "0", host, junit_path=None, acceptance=any_accept,
                      commits=[previous], rollback_verified_for=head,
                      rollback_reverted=[previous], rollback_log_raw=str(rollback_green)),
        False,
    )
    expect(
        "acceptance with resolvable host artifact",
        build_payload("p4", "0", "0", host, junit_path=None, acceptance=any_accept,
                      strict_acceptance=True, **base),
        True,
    )
    expect(
        "host pointer without host row",
        build_payload("p4", "0", "0", lg, junit_path=None,
                      acceptance=["g1=host:%s@sha256:%s" % (artifact, sha256_file(artifact))],
                      strict_acceptance=True, **base),
        False,
    )
    expect(
        "acceptance missing under strict mode",
        build_payload("p4", "0", "0", host, junit_path=None, strict_acceptance=True, **base),
        False,
    )
    expect(
        "acceptance missing artifact",
        build_payload("p4", "0", "0", host, junit_path=None,
                      acceptance=["g1=host:%s" % (tempdir / "missing.log")],
                      strict_acceptance=True, **base),
        False,
    )
    host_with_env = "".join(
        [
            line("HOST"),
            line("HMETA", "command", "MOTOR_RUNTIME_STRICT=1 bash tests/run_tests.sh tests/contract/"),
            line("HMETA", "rc", "0"),
            line("HMETA", "head", head),
        ]
    )
    host_with_path_env = "".join(
        [
            line("HOST"),
            line("HMETA", "command", "MOTOR_SHM_CROSS_PYTHON=/srv/workspace/venv311/bin/python3 bash gate.sh"),
            line("HMETA", "rc", "0"),
            line("HMETA", "head", head),
        ]
    )
    expect(
        "env evidence with a path value",
        build_payload("p4", "0", "0", host_with_path_env, junit_path=None,
                      acceptance=any_accept, strict_acceptance=True,
                      env_evidence=["MOTOR_SHM_CROSS_PYTHON=/srv/workspace/venv311/bin/python3"], **base),
        True,
    )
    expect(
        "env evidence recorded by the host command",
        build_payload("p4", "0", "0", host_with_env, junit_path=None,
                      acceptance=any_accept, strict_acceptance=True,
                      env_evidence=["MOTOR_RUNTIME_STRICT=1"], **base),
        True,
    )
    expect(
        "env evidence declared but absent from the evidence",
        build_payload("p4", "0", "0", host, junit_path=None,
                      acceptance=any_accept, strict_acceptance=True,
                      env_evidence=["MOTOR_RUNTIME_STRICT=1"], **base),
        False,
    )
    expect(
        "env evidence malformed",
        build_payload("p4", "0", "0", host_with_env, junit_path=None,
                      acceptance=any_accept, strict_acceptance=True,
                      env_evidence=["MOTOR_RUNTIME_STRICT"], **base),
        False,
    )
    p7_rust_host = "".join(
        [
            line("HOST"),
            line("HMETA", "command", "MOTOR_RUNTIME_NODEMANAGER=rust MOTOR_RUNTIME_STRICT=1 bash tests/run_tests.sh tests/contract/node_manager/"),
            line("HMETA", "rc", "0"),
            line("HMETA", "head", head),
        ]
    )
    expect(
        "p7 rust-only gate without STRICT env evidence",
        build_payload("p7", "0", "0", p7_rust_host, junit_path=None,
                      acceptance=any_accept, strict_acceptance=True, **base),
        False,
    )
    expect(
        "p7 rust-only gate with STRICT env evidence",
        build_payload("p7", "0", "0", p7_rust_host, junit_path=None,
                      acceptance=any_accept, strict_acceptance=True,
                      env_evidence=["MOTOR_RUNTIME_STRICT=1"], **base),
        True,
    )
    p0_ids = ["G%d=host:%s@sha256:%s" % (index, artifact, sha256_file(artifact)) for index in range(1, 13)]
    expect(
        "p0 acceptance is exactly G1..G12",
        build_payload("p0", "0", "0", host, junit_path=None, acceptance=p0_ids,
                      strict_acceptance=True, **base),
        True,
    )
    expect(
        "p0 acceptance missing G12",
        build_payload("p0", "0", "0", host, junit_path=None, acceptance=p0_ids[:-1],
                      strict_acceptance=True, **base),
        False,
    )
    expect(
        "rollback order not reversed",
        build_payload("p4", "0", "0", host, junit_path=None,
                      acceptance=any_accept, strict_acceptance=True,
                      commits=[previous, head], rollback_verified_for=head,
                      rollback_reverted=[previous, head], rollback_log_raw=str(rollback_green)),
        False,
    )
    if allowed_extra:
        expect(
            "rollback extra commit with decision",
            build_payload("p4", "0", "0", host, junit_path=None,
                          acceptance=any_accept, strict_acceptance=True,
                          commits=[previous], rollback_verified_for=previous,
                          rollback_reverted=[previous, allowed_extra],
                          rollback_extra=["%s=fix-up=%s:PLAN.md" % (allowed_extra, allowed_extra)],
                          rollback_log_raw=str(rollback_green)),
            True,
        )
        expect(
            "rollback extra commit with bad decision",
            build_payload("p4", "0", "0", host, junit_path=None,
                          acceptance=any_accept, strict_acceptance=True,
                          commits=[previous], rollback_verified_for=previous,
                          rollback_reverted=[previous, allowed_extra],
                          rollback_extra=["%s=fix-up=deadbeef:PLAN.md" % allowed_extra],
                          rollback_log_raw=str(rollback_green)),
            False,
        )
    if mixed_extra:
        expect(
            "rollback extra commit touching crates is rejected (R38-12)",
            build_payload("p4", "0", "0", host, junit_path=None,
                          acceptance=any_accept, strict_acceptance=True,
                          commits=[previous], rollback_verified_for=previous,
                          rollback_reverted=[previous, mixed_extra],
                          rollback_extra=["%s=fix-up=%s:PLAN.md" % (mixed_extra, mixed_extra)],
                          rollback_log_raw=str(rollback_green)),
            False,
        )

    expect(
        "no-code fix-up reuses a prior drill with a decision",
        build_payload("p4", "0", "0", host, junit_path=None,
                      acceptance=any_accept, strict_acceptance=True,
                      commits=[previous, head], rollback_verified_for=head,
                      rollback_reverted=[previous],
                      rollback_log_raw=str(rollback_green),
                      rollback_reuse="decisions/p4-crate-map.md#x"),
        True,
    )
    expect(
        "no-code fix-up with an unresolvable decision",
        build_payload("p4", "0", "0", host, junit_path=None,
                      acceptance=any_accept, strict_acceptance=True,
                      commits=[previous, head], rollback_verified_for=head,
                      rollback_reverted=[previous],
                      rollback_log_raw=str(rollback_green),
                      rollback_reuse="decisions/does-not-exist.md#x"),
        False,
    )

    # R45-16(iv): per-id markers must be present in the bound log.
    markers = {
        "rust-ci": ("[OK] rust_ci.sh completed\n", "no marker here\n"),
        "gate-selftest": ("=== selftest ===\nP4_SELFTEST_RC=0\n", "P4_SELFTEST_RC=1\n"),
        "rollback": ("REVERT_OK sha=%s revert_rc=0\n" % previous, "nothing reverted\n"),
        "deferred-not-proven": ("P4_DEFERRED_COUNT=0\n", "deferred count missing\n"),
    }
    for suffix, (good_text, bad_text) in markers.items():
        good_log = tempdir / ("marker-%s-good.log" % suffix)
        good_log.write_text(good_text, encoding="utf-8")
        bad_log = tempdir / ("marker-%s-bad.log" % suffix)
        bad_log.write_text(bad_text, encoding="utf-8")
        good_entry = "p4-%s=host:%s@sha256:%s" % (
            suffix, good_log, sha256_file(good_log)
        )
        bad_entry = "p4-%s=host:%s@sha256:%s" % (suffix, bad_log, sha256_file(bad_log))
        expect(
            "acceptance marker %s accepted" % suffix,
            build_payload(
                "p4", "0", "0", host, junit_path=None,
                acceptance=[good_entry], strict_acceptance=True, **base
            ),
            True,
        )
        expect(
            "acceptance marker %s missing" % suffix,
            build_payload(
                "p4", "0", "0", host, junit_path=None,
                acceptance=[bad_entry], strict_acceptance=True, **base
            ),
            False,
        )

    # R48-11(iii): p12 ids promise their own marker shapes.
    p12_markers = {
        "p12-target-lists": (
            "".join("P12_LIST %s=7\n" % target for target in P12_TARGETS),
            "P12_LIST session_affinity=7\nP12_LIST scheduler_server=4\n",
        ),
        "p12-metrics-golden": (
            "P12_METRICS_GOLDEN=ok targets=agent_hint_metrics,dp_stats,kv_usage,scheduler_metrics "
            "fixtures/p12/metrics-golden.json@sha256:%s\n"
            "P12_STEP_RC metrics-agent_hint_metrics=0\n"
            "P12_STEP_RC metrics-dp_stats=0\n"
            "P12_STEP_RC metrics-kv_usage=0\n"
            "P12_STEP_RC metrics-scheduler_metrics=0\n" % ("a" * 64),
            "P12_METRICS_GOLDEN=ok\n",
        ),
        "p12-fixtures-manifest": (
            "P12_BASELINE=d32f2583\nP12_MANIFEST_ANCESTOR=ok\nP12_MANIFEST_APPENDED=8\n"
            "P12_MANIFEST_MODE=refresh\n",
            "P12_BASELINE=d32f2583\nP12_MANIFEST_ANCESTOR=ok\nP12_MANIFEST_APPENDED=0\n",
        ),
    }
    for identifier, (good_text, bad_text) in p12_markers.items():
        good_log = tempdir / ("marker-%s-good.log" % identifier)
        good_log.write_text(good_text, encoding="utf-8")
        bad_log = tempdir / ("marker-%s-bad.log" % identifier)
        bad_log.write_text(bad_text, encoding="utf-8")
        expect(
            "acceptance marker %s accepted" % identifier,
            build_payload(
                "p12", "0", "0", host, junit_path=None,
                acceptance=["%s=host:%s@sha256:%s" % (identifier, good_log, sha256_file(good_log))],
                strict_acceptance=True, **base
            ),
            True,
        )
        expect(
            "acceptance marker %s missing" % identifier,
            build_payload(
                "p12", "0", "0", host, junit_path=None,
                acceptance=["%s=host:%s@sha256:%s" % (identifier, bad_log, sha256_file(bad_log))],
                strict_acceptance=True, **base
            ),
            False,
        )

    # R45-14: `[evidence]` commits are path-restricted title-prefixed commits.
    clean_evidence, evidence_issues = evidence_commit_errors(
        ["deadbeef=fixture"],
        _override=("[evidence] fixture", ["out/example.log", "PROGRESS.md"]),
    )
    if clean_evidence and not evidence_issues:
        print("[OK] selftest 'evidence commit path set accepted' accepted")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'evidence commit path set' should be accepted: %r"
            % (evidence_issues,),
            file=sys.stderr,
        )
    _, evidence_issues = evidence_commit_errors(
        ["deadbeef=fixture"],
        _override=("[evidence] fixture", ["crates/motor-rt/src/lib.rs"]),
    )
    if evidence_issues:
        print("[OK] selftest 'evidence commit touching crates rejected' rejected")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'evidence commit touching crates' should be rejected",
            file=sys.stderr,
        )
    _, evidence_issues = evidence_commit_errors(
        ["deadbeef=fixture"], _override=("[fix-up] code", ["out/example.log"])
    )
    if evidence_issues:
        print("[OK] selftest 'evidence commit without [evidence] title rejected' rejected")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'evidence commit title prefix' should be rejected",
            file=sys.stderr,
        )

    # 57th revision: rust-ci independent equality (PLAN §Acceptance·质量门 1).
    rust_good = tempdir / "rust-ci-good.log"
    rust_good.write_text(
        "[OK] rust_ci.sh completed\nAUDIT_SUMMARY phases=6 errors=0 skipped=1\n",
        encoding="utf-8",
    )
    rust_bad = tempdir / "rust-ci-bad.log"
    rust_bad.write_text(
        "[OK] rust_ci.sh completed\nAUDIT_SUMMARY phases=5 errors=0 skipped=1\n",
        encoding="utf-8",
    )
    for name, log, want_ok in (
        ("rust-ci equality phases=6", rust_good, True),
        ("rust-ci equality phases=5", rust_bad, False),
    ):
        digest = sha256_file(log)
        expect(
            name,
            build_payload(
                "p12", "0", "0", host, junit_path=None,
                acceptance=["p12-rust-ci=host:%s@sha256:%s" % (log, digest)],
                strict_acceptance=True, gate_exists_override=True,
                audit_skip_form="final", **base
            ),
            want_ok,
        )

    # 58th revision (P02/P05/P06): a phase self-skip is bound to the record form.
    def _skip_text(reason):
        return (
            "[OK] rust_ci.sh completed\nAUDIT_SUMMARY phases=6 errors=0 skipped=1\n"
            "AUDIT_SKIP=p12 reason=%s\n" % reason
        )

    for name, reason, exists, want_ok in (
        ("rust-ci re-record skip gate-invalid reason", "gate-invalid-pending-rerecord", True, True),
        ("rust-ci re-record skip never-recorded", "never-recorded", True, False),
        ("rust-ci first record skip never-recorded", "never-recorded", False, True),
        ("rust-ci first record skip gate-invalid reason", "gate-invalid-pending-rerecord", False, False),
    ):
        log = tempdir / ("rust-ci-skip-%s-%s.log" % (reason, "re" if exists else "first"))
        log.write_text(_skip_text(reason), encoding="utf-8")
        expect(
            name,
            build_payload(
                "p12", "0", "0", host, junit_path=None,
                acceptance=[
                    "p12-rust-ci=host:%s@sha256:%s" % (log, sha256_file(log))
                ],
                strict_acceptance=True, gate_exists_override=exists,
                audit_skip_form="rerecord" if exists else "first", **base
            ),
            want_ok,
        )

    # 63rd revision (A4/A6): the form marker and the artifact must agree.
    # `done` + `rerecord` + exactly one legal self-skip is the closed exit.
    skip_double = tempdir / "rust-ci-skip-double.log"
    skip_double.write_text(
        _skip_text("gate-invalid-pending-rerecord")
        + "AUDIT_SKIP=p12 reason=never-recorded\n",
        encoding="utf-8",
    )
    for name, log, form, want_ok in (
        ("audit form done+rerecord legal skip", _skip_text("gate-invalid-pending-rerecord"), "rerecord", True),
        ("audit form final with self-skip", _skip_text("never-recorded"), "final", False),
        ("audit form first with rerecord skip", _skip_text("gate-invalid-pending-rerecord"), "first", False),
        ("audit form rerecord with two skips", skip_double, "rerecord", False),
    ):
        if isinstance(log, str):
            path = tempdir / ("rust-ci-form-%s.log" % form)
            path.write_text(log, encoding="utf-8")
        else:
            path = log
        expect(
            name,
            build_payload(
                "p12", "0", "0", host, junit_path=None,
                acceptance=[
                    "p12-rust-ci=host:%s@sha256:%s" % (path, sha256_file(path))
                ],
                strict_acceptance=True, gate_exists_override=True,
                audit_skip_form=form, **base
            ),
            want_ok,
        )

    # 58th revision: p12 target set is exactly 12 targets (P13-a).
    p12_good_targets = "".join(
        "P12_LIST %s=2\nP12_STEP_RC %s=0\n" % (target, target)
        for target in P12_TARGETS
    )
    p12_bad_targets = "".join(
        "P12_LIST %s=2\nP12_STEP_RC %s=0\n" % (target, target)
        for target in P12_TARGETS[:-1]
    )
    for tag, text, want_ok in (
        ("complete", p12_good_targets, True),
        ("missing one", p12_bad_targets, False),
    ):
        log = tempdir / ("p12-targets-%s.log" % tag.replace(" ", "-"))
        log.write_text(text, encoding="utf-8")
        expect(
            "p12-target-lists %s" % tag,
            build_payload(
                "p12", "0", "0", host, junit_path=None,
                acceptance=[
                    "p12-target-lists=host:%s@sha256:%s" % (log, sha256_file(log))
                ],
                strict_acceptance=True, gate_exists_override=True, **base
            ),
            want_ok,
        )

    # 58th revision: p12 feature-gating and manifest MODE are stage-selected.
    p12_fg_notrun = tempdir / "p12-fg-notrun.log"
    p12_fg_notrun.write_text(
        "P12_STEP_RC feature-gating=0\n"
        "[NOT-RUN] feature gate motor-scheduler/runtime: p12 is not done yet\n",
        encoding="utf-8",
    )
    p12_fg_ok = tempdir / "p12-fg-ok.log"
    p12_fg_ok.write_text(
        "P12_STEP_RC feature-gating=0\n"
        "[OK] feature gate motor-scheduler/runtime\n",
        encoding="utf-8",
    )
    for name, log, exists, want_ok in (
        ("p12 feature-gating first record", p12_fg_notrun, False, True),
        ("p12 feature-gating re-record", p12_fg_ok, True, True),
        ("p12 feature-gating [NOT-RUN] after record", p12_fg_notrun, True, False),
    ):
        expect(
            name,
            build_payload(
                "p12", "0", "0", host, junit_path=None,
                acceptance=[
                    "p12-feature-gating=host:%s@sha256:%s" % (log, sha256_file(log))
                ],
                strict_acceptance=True, gate_exists_override=exists, **base
            ),
            want_ok,
        )
    p12_manifest_base = (
        "P12_BASELINE=d32f2583\nP12_MANIFEST_ANCESTOR=ok\n"
        "P12_MANIFEST_APPENDED=2\n"
    )
    for name, mode, exists, want_ok in (
        ("p12 manifest mode first", "first", False, True),
        ("p12 manifest mode refresh", "refresh", True, True),
        ("p12 manifest mode mismatch", "first", True, False),
    ):
        log = tempdir / ("p12-manifest-%s.log" % mode)
        log.write_text(
            p12_manifest_base + "P12_MANIFEST_MODE=%s\n" % mode, encoding="utf-8"
        )
        expect(
            name,
            build_payload(
                "p12", "0", "0", host, junit_path=None,
                acceptance=[
                    "p12-fixtures-manifest=host:%s@sha256:%s" % (log, sha256_file(log))
                ],
                strict_acceptance=True, gate_exists_override=exists, **base
            ),
            want_ok,
        )

    # 57th revision: every p13/p14 id has a marker shape (marker_patterns != None).
    # 108th plan-audit G2: p22's 10 ids (9 BASE + p22-rollback) are covered too,
    # and each id is exercised with its marker removed (must be rejected).
    missing_patterns = [
        identifier
        for identifier in list(P12_MARKERS) + list(P13_MARKERS) + list(P14_MARKERS)
        + list(P19_MARKERS) + list(P15_MARKERS) + list(P17_MARKERS)
        + list(P18_MARKERS) + list(P22_MARKERS)
        if marker_patterns(identifier) is None
    ]
    if missing_patterns:
        failures += 1
        print(
            "[FAIL] selftest p12/p13/p14/p22 marker coverage: %s" % missing_patterns,
            file=sys.stderr,
        )
    else:
        print("[OK] selftest 'p12/p13/p14/p22 marker coverage' accepted")

    # 108th plan-audit G2: every p22 id (9 BASE + p22-rollback) is exercised:
    # the complete marker log passes, and a log with that id's marker removed
    # is rejected.
    p22_full_lines = [
        "P22_WHEEL_IMPORT_FAIL=ok",
        "P22_PYTHONPATH_STAGED=ok",
        "P22_SYSPATH_CLEAN=ok",
        "P22_WHEEL_NO_PY=ok",
        "P22_FIND_PACKAGES=empty",
        "P22_BINARIES_NO_LIBPYTHON=ok",
        "P22_BINARIES_VERSION=ok",
        "P22_BINARIES_MEMBERS=exact",
        "P22_NO_PYTHON_PROCESS=ok:strict=1:require_motor=1",
        "P22_ETCD_READBACK=ok",
        "P22_ETCD_CASES=208",
        "P22_ROLLBACK_MAIN=0",
    ]
    p22_marker_failures = []
    with tempfile.TemporaryDirectory(prefix="p22-markers-") as marker_dir:
        full = pathlib.Path(marker_dir) / "full.log"
        full.write_text("\n".join(p22_full_lines) + "\n", encoding="utf-8")
        for identifier, patterns in sorted(P22_MARKERS.items()):
            entry = [{"id": identifier, "evidence": "artifact:%s" % full}]
            if acceptance_marker_errors(entry, gate_exists=False):
                p22_marker_failures.append("%s: complete log rejected" % identifier)
            for pattern in patterns:
                stripped_lines = [
                    line for line in p22_full_lines if not pattern.search(line)
                ]
                stripped = pathlib.Path(marker_dir) / (
                    "missing-%s-%s.log" % (identifier, abs(hash(pattern.pattern)))
                )
                stripped.write_text("\n".join(stripped_lines) + "\n", encoding="utf-8")
                entry = [{"id": identifier, "evidence": "artifact:%s" % stripped}]
                if not acceptance_marker_errors(entry, gate_exists=False):
                    p22_marker_failures.append(
                        "%s: missing %r accepted" % (identifier, pattern.pattern)
                    )
        # G8: the legacy unencoded process marker and a rollback log without
        # P22_ROLLBACK_MAIN=0 must both be rejected.
        legacy_lines = [
            "P22_NO_PYTHON_PROCESS=ok" if line.startswith("P22_NO_PYTHON_PROCESS")
            else line
            for line in p22_full_lines
        ]
        legacy = pathlib.Path(marker_dir) / "legacy-process.log"
        legacy.write_text("\n".join(legacy_lines) + "\n", encoding="utf-8")
        if not acceptance_marker_errors(
            [{"id": "p22-no-python-process", "evidence": "artifact:%s" % legacy}],
            gate_exists=False,
        ):
            p22_marker_failures.append(
                "p22-no-python-process: legacy '=ok' accepted without the switches"
            )
    if p22_marker_failures:
        failures += 1
        print(
            "[FAIL] selftest p22 per-id marker counterexamples: %s"
            % "; ".join(p22_marker_failures),
            file=sys.stderr,
        )
    else:
        print("[OK] selftest 'p22 per-id marker counterexamples' accepted")

    # 70th revision: p17/p18/p20 need BASE[pN] + PHASE_MARKERS[pN] at record
    # time; p19 (already recorded) and other phases are unaffected.
    # 76th revision: p15 joins the set; an empty id array or a missing
    # PHASE_BASE entry is invalid, not a vacuous pass.
    # 78th revision: p17 gets the same treatment, including the empty-array
    # rejection that used to be a positive control.
    prereq_ok = (
        detail_prereq_errors("p17", {"p17": ["p17-x"]}, {"p17-x": [re.compile("x")]}) == []
        and detail_prereq_errors("p17", {}, {"p17-x": [re.compile("x")]})
        and detail_prereq_errors("p17", {"p17": ["p17-x"]}, {})
        and detail_prereq_errors("p17", {"p17": ["p17-x"]}, {"p17-x": []})
        and detail_prereq_errors(
            "p17", {"p17": {"ids": ["p17-crate-tests"], "base": "18180b78"}},
            {"p17-crate-tests": []},
        )
        and detail_prereq_errors("p19", {}, {}) == []
        and detail_prereq_errors(
            "p15", {"p15": {"ids": ["p15-crate-tests"], "base": "7bc30132"}},
            {"p15-crate-tests": [re.compile("x")]},
        ) == []
        and detail_prereq_errors(
            "p15", {"p15": {"ids": [], "base": "7bc30132"}},
            {"p15-crate-tests": [re.compile("x")]},
        )
        and detail_prereq_errors(
            "p15", {"p15": {"ids": ["p15-crate-tests"]}},
            {"p15-crate-tests": [re.compile("x")]},
        )
        and detail_prereq_errors("p15", {}, {"p15-crate-tests": [re.compile("x")]})
        # 104th plan-audit N05: p22 needs its 9-id BASE, PHASE_BASE and the
        # nine p22-* markers before the first record; a missing marker table is
        # a hard failure (otherwise `--acceptance p22-*=<any log>` is accepted).
        and detail_prereq_errors(
            "p22",
            {"p22": {"ids": sorted(P22_MARKERS), "base": "7364dbc8"}},
            P22_MARKERS,
        ) == []
        and detail_prereq_errors(
            "p22", {"p22": {"ids": sorted(P22_MARKERS), "base": "7364dbc8"}}, {}
        )
    )
    if prereq_ok:
        print("[OK] selftest 'p15/p17/p18/p20/p22 detail prerequisite' accepted")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'p15/p17/p18/p20/p22 detail prerequisite' rejected wrongly",
            file=sys.stderr,
        )

    # 90th revision (PLAN §执行面 / AMEND-13): the reproducible product-tree
    # identity and the two-batch rollback shape each own counterexamples.
    pt_repo = tempdir / "pt-repo"
    pt_repo.mkdir()
    subprocess.run(["git", "init", "-q", str(pt_repo)], check=False)
    (pt_repo / "crates").mkdir()
    (pt_repo / "crates" / "a.txt").write_text("one\n", encoding="utf-8")
    git_add_commit = [
        "git", "-C", str(pt_repo), "-c", "user.email=selftest@example.invalid",
        "-c", "user.name=selftest",
    ]
    subprocess.run(git_add_commit + ["add", "-A"], check=False)
    subprocess.run(git_add_commit + ["commit", "-q", "-m", "product"], check=False)
    pt_head = subprocess.run(
        ["git", "-C", str(pt_repo), "rev-parse", "HEAD"],
        capture_output=True, text=True, check=False,
    ).stdout.strip()
    pt_tree = subprocess.run(
        ["git", "-C", str(pt_repo), "rev-parse", "HEAD^{tree}"],
        capture_output=True, text=True, check=False,
    ).stdout.strip()
    pt_snapshot = subprocess.run(
        git_add_commit + ["commit-tree", pt_tree, "-p", pt_head, "-m", "snapshot"],
        capture_output=True, text=True, check=False,
    ).stdout.strip()
    pt_good_evidence = [{"kind": "linux-gate", "snapshot_sha": pt_snapshot, "snapshot_tree": pt_tree}]
    pt_bad_tree_evidence = [{"kind": "linux-gate", "snapshot_sha": pt_snapshot, "snapshot_tree": "0" * 40}]
    (pt_repo / "crates" / "a.txt").write_text("two\n", encoding="utf-8")
    subprocess.run(git_add_commit + ["add", "-A"], check=False)
    subprocess.run(git_add_commit + ["commit", "-q", "-m", "product two"], check=False)
    pt_head2 = subprocess.run(
        ["git", "-C", str(pt_repo), "rev-parse", "HEAD"],
        capture_output=True, text=True, check=False,
    ).stdout.strip()
    pt_tree2 = subprocess.run(
        ["git", "-C", str(pt_repo), "rev-parse", "HEAD^{tree}"],
        capture_output=True, text=True, check=False,
    ).stdout.strip()
    pt_snapshot2 = subprocess.run(
        git_add_commit + ["commit-tree", pt_tree2, "-p", pt_head2, "-m", "snapshot2"],
        capture_output=True, text=True, check=False,
    ).stdout.strip()
    pt_bad_diff_evidence = [{"kind": "linux-gate", "snapshot_sha": pt_snapshot2, "snapshot_tree": pt_tree}]
    # A tracked non-product path (`workflow/`) is excluded from the mandated
    # linux-gate snapshot, so the full trees differ; the product subtrees are
    # still equal and the identity must hold.
    (pt_repo / "workflow").mkdir()
    (pt_repo / "workflow" / "gate.sh").write_text("gate\n", encoding="utf-8")
    subprocess.run(git_add_commit + ["add", "-A"], check=False)
    subprocess.run(git_add_commit + ["commit", "-q", "-m", "harness"], check=False)
    pt_head3 = subprocess.run(
        ["git", "-C", str(pt_repo), "rev-parse", "HEAD"],
        capture_output=True, text=True, check=False,
    ).stdout.strip()
    pt_product3 = _product_subtree(pt_head3, root=pt_repo)
    pt_snapshot3 = subprocess.run(
        git_add_commit + ["commit-tree", pt_product3, "-p", pt_head3, "-m", "snapshot3"],
        capture_output=True, text=True, check=False,
    ).stdout.strip()
    pt_excluded_evidence = [
        {"kind": "linux-gate", "snapshot_sha": pt_snapshot3, "snapshot_tree": pt_product3}
    ]
    _sha, _equal, pt_good_errors = product_tree_status(
        "p18", [pt_head], pt_good_evidence, root=pt_repo
    )
    _sha2, _equal2, pt_diff_errors = product_tree_status(
        "p18", [pt_head], pt_bad_diff_evidence, root=pt_repo
    )
    _sha3, _equal3, pt_tree_errors = product_tree_status(
        "p18", [pt_head], pt_bad_tree_evidence, root=pt_repo
    )
    _sha4, _equal4, pt_old_errors = product_tree_status(
        "p17", [pt_head], pt_bad_diff_evidence, root=pt_repo
    )
    _sha5, _equal5, pt_excluded_errors = product_tree_status(
        "p18", [pt_head3], pt_excluded_evidence, root=pt_repo
    )
    product_tree_ok = (
        not pt_good_errors and _equal is True and _sha == pt_tree
        and pt_diff_errors and _equal2 is False
        and pt_tree_errors and _equal3 is False
        and not pt_old_errors and _sha4 is None and _equal4 is None
        and not pt_excluded_errors and _equal5 is True
    )
    if product_tree_ok:
        print("[OK] selftest 'p18 product tree identity' accepted")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'p18 product tree identity' rejected wrongly "
            "(good=%r diff=%r tree=%r old=%r excluded=%r)"
            % (pt_good_errors, pt_diff_errors, pt_tree_errors, pt_old_errors, pt_excluded_errors),
            file=sys.stderr,
        )
    p18_commits = [pt_head2, pt_head]
    _extra, _segments, multi_batch_errors = validate_rollback_registration(
        p18_commits, list(reversed(p18_commits)), [], [], phase="p18"
    )
    _extra2, _segments2, single_batch_errors = validate_rollback_registration(
        [pt_head], [pt_head], [], [], phase="p5"
    )
    multi_batch_ok = bool(multi_batch_errors) and not single_batch_errors
    if multi_batch_ok:
        print("[OK] selftest 'p18 two-batch rollback shape' accepted")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'p18 two-batch rollback shape' rejected wrongly "
            "(p18=%r p5=%r)" % (multi_batch_errors, single_batch_errors),
            file=sys.stderr,
        )

    # 81st revision (R81-7) / 85th revision: exactly three p17 gate main rows
    # (one per mode) with batch A's tree distinct from the recording tree and
    # batch B's equal to --final's.  R83-7b: the batch A row's source_head is
    # the replay commit S, bound by an independent git structure check;
    # rust-ci/gate-selftest rows must descend from the batch B delivery commit.
    tree_a = "a" * 40
    tree_b = "b" * 40
    tree_c = "c" * 40
    p17_descendant = "1f2e3a2343595de03353bfe9613af31846ae661a"
    p17_replay_sha = "d" * 40
    p17_batch_a_log = tempdir / "p17-batch-a.log"
    p17_batch_a_log.write_text(
        "P17_IDENTITY_BASIS=snapshot\n"
        "P17_BATCH_A_SOURCE_HEAD=%s\n"
        "P17_GATE_OVERALL_RC=0\n" % p17_replay_sha,
        encoding="utf-8",
    )
    p17_batch_a_direct_log = tempdir / "p17-batch-a-direct.log"
    p17_batch_a_direct_log.write_text(
        "P17_IDENTITY_BASIS=direct\n"
        "P17_BATCH_A_SOURCE_HEAD=%s\n"
        "P17_GATE_OVERALL_RC=0\n" % p17_replay_sha,
        encoding="utf-8",
    )
    p17_batch_b_log = tempdir / "p17-batch-b.log"
    p17_batch_b_log.write_text(
        "P17_IDENTITY_BASIS=snapshot\nP17_GATE_OVERALL_RC=0\n", encoding="utf-8"
    )
    p17_final_log = tempdir / "p17-final.log"
    p17_final_log.write_text(
        "P17_IDENTITY_BASIS=snapshot\nP17_GATE_OVERALL_RC=0\n", encoding="utf-8"
    )
    p17_final_red_log = tempdir / "p17-final-red.log"
    p17_final_red_log.write_text(
        "P17_IDENTITY_BASIS=snapshot\n"
        "P17_GATE_OVERALL_RC=1\nP17_GATE_OVERALL_RC=0\n",
        encoding="utf-8",
    )
    p17_rust_ci_log = tempdir / "p17-rust-ci.log"
    p17_rust_ci_log.write_text(
        "[OK] rust_ci.sh completed\nP17_SELFTEST_RC=0\n", encoding="utf-8"
    )
    p17_selftest_log = tempdir / "p17-gate-selftest.log"
    p17_selftest_log.write_text("P17_SELFTEST_RC=0\n", encoding="utf-8")

    def p17_fake_git(parent=P17_BATCH_A_REPLAY_BASE, ref=None,
                     diff="scripts/p17_gate.sh", replay_descends=False,
                     accepted=()):
        """Structure-only git double: the selftest never writes refs/commits."""
        def runner(*args):
            if args[:2] == ("cat-file", "-e"):
                return ""
            if args[0] == "rev-parse" and args[1] == P17_BATCH_A_REPLAY_REF:
                return p17_replay_sha if ref is None else ref
            if args[0] == "rev-parse" and args[1].endswith("^"):
                return parent
            if args[:3] == ("diff", "--name-only", P17_BATCH_A_REPLAY_BASE):
                return diff
            if args[:2] == ("merge-base", "--is-ancestor"):
                target = args[3]
                if target == p17_replay_sha:
                    return "" if replay_descends else None
                return "" if target in accepted else None
            return None
        return runner

    def p17_delivery_row(source_head, path):
        return {
            "kind": "linux-gate",
            "command": "bash workflow/linux-gate.sh --exec scripts/rust_ci.sh",
            "snapshot_tree": "c" * 40,
            "source_head": source_head,
            "artifacts": [{"path": str(path)}],
        }

    p17_three_rows = [
        {"kind": "linux-gate", "command": "bash scripts/p17_gate.sh --batch a",
         "snapshot_tree": tree_a, "source_head": p17_replay_sha,
         "artifacts": [{"path": str(p17_batch_a_log)}]},
        {"kind": "linux-gate", "command": "bash scripts/p17_gate.sh --batch b",
         "snapshot_tree": tree_b, "source_head": head,
         "artifacts": [{"path": str(p17_batch_b_log)}]},
        {"kind": "linux-gate", "command": "bash scripts/p17_gate.sh --final",
         "snapshot_tree": tree_b, "source_head": head,
         "artifacts": [{"path": str(p17_final_log)}]},
    ]
    good_git = p17_fake_git(accepted={p17_descendant})
    p17_row_ok = (
        p17_batch_row_errors("p17", p17_three_rows, git_runner=good_git, gate_rc=0) == []
        and p17_batch_row_errors("p17", p17_three_rows[:2], git_runner=good_git, gate_rc=0) != []
        # --selftest rows never count as gate main rows
        and p17_batch_row_errors(
            "p17",
            p17_three_rows + [
                {"kind": "linux-gate",
                 "command": "bash scripts/p17_gate.sh --selftest",
                 "snapshot_tree": tree_c}
            ],
            git_runner=good_git, gate_rc=0,
        ) == []
        # batch A and final must not share a tree
        and p17_batch_row_errors(
            "p17",
            [{**p17_three_rows[0], "snapshot_tree": tree_b},
             p17_three_rows[1], p17_three_rows[2]],
            git_runner=good_git, gate_rc=0,
        ) != []
        # batch B and final must share a tree
        and p17_batch_row_errors(
            "p17",
            [p17_three_rows[0],
             {**p17_three_rows[1], "snapshot_tree": tree_c},
             p17_three_rows[2]],
            git_runner=good_git, gate_rc=0,
        ) != []
        # a direct run is not snapshot evidence
        and p17_batch_row_errors(
            "p17",
            [{**p17_three_rows[0],
              "artifacts": [{"path": str(p17_batch_a_direct_log)}]},
             p17_three_rows[1], p17_three_rows[2]],
            git_runner=good_git, gate_rc=0,
        ) != []
        # gate_exit==0 may not coexist with an artifact OVERALL_RC=1
        and p17_batch_row_errors(
            "p17",
            [p17_three_rows[0], p17_three_rows[1],
             {**p17_three_rows[2],
              "artifacts": [{"path": str(p17_final_red_log)}]}],
            git_runner=good_git, gate_rc=0,
        ) != []
        # S^ != e168f15c
        and p17_batch_row_errors(
            "p17", p17_three_rows, git_runner=p17_fake_git(parent=head, accepted={p17_descendant}),
            gate_rc=0,
        ) != []
        # git diff e168f15c S touches a product path
        and p17_batch_row_errors(
            "p17", p17_three_rows,
            git_runner=p17_fake_git(
                diff="crates/x/src/lib.rs", accepted={p17_descendant}
            ),
            gate_rc=0,
        ) != []
        # empty diff is not a replay overlay
        and p17_batch_row_errors(
            "p17", p17_three_rows,
            git_runner=p17_fake_git(diff="", accepted={p17_descendant}),
            gate_rc=0,
        ) != []
        # S descends from the batch B delivery commit
        and p17_batch_row_errors(
            "p17", p17_three_rows,
            git_runner=p17_fake_git(
                replay_descends=True, accepted={p17_descendant}
            ),
            gate_rc=0,
        ) != []
        # refs/heads/p17-batch-a-replay does not point at S
        and p17_batch_row_errors(
            "p17", p17_three_rows,
            git_runner=p17_fake_git(ref="e" * 40, accepted={p17_descendant}),
            gate_rc=0,
        ) != []
        # row source_head disagrees with its artifact marker
        and p17_batch_row_errors(
            "p17",
            [{**p17_three_rows[0], "source_head": "f" * 40},
             p17_three_rows[1], p17_three_rows[2]],
            git_runner=good_git, gate_rc=0,
        ) != []
        # rust-ci on the pre-delivery e168f15c tree is rejected
        and p17_batch_row_errors(
            "p17",
            p17_three_rows + [p17_delivery_row(
                P17_BATCH_A_REPLAY_BASE, p17_rust_ci_log)],
            git_runner=good_git, gate_rc=0,
        ) != []
        # rust-ci on a 0438f5b2 descendant is accepted
        and p17_batch_row_errors(
            "p17",
            p17_three_rows + [p17_delivery_row(p17_descendant, p17_selftest_log)],
            git_runner=good_git, gate_rc=0,
        ) == []
    )
    if p17_row_ok:
        print("[OK] selftest 'p17 three gate main rows' accepted")
    else:
        failures += 1
        print("[FAIL] selftest 'p17 three gate main rows' rejected wrongly", file=sys.stderr)

    # R83-7/PLAN §p17 (iv): the evidence pointer is dereferenced, not shape-matched.
    p17_evidence_marker = "P17_BATCH_A_EVIDENCE=%s@sha256:%s\n" % (
        p17_evidence_log, p17_evidence_sha,
    )
    p17_deref_ok = (
        p17_batch_a_evidence_errors(p17_evidence_marker) == []
        and p17_batch_a_evidence_errors(
            "P17_BATCH_A_EVIDENCE=%s@sha256:%s\n" % (p17_evidence_log, "0" * 64)
        ) != []
        and p17_batch_a_evidence_errors(
            p17_evidence_marker, run_file=str(tempdir / "missing-run.json")
        ) != []
        and p17_batch_a_evidence_errors(
            "P17_BATCH_A_EVIDENCE=%s@sha256:%s\n"
            % (tempdir / "missing-artifact.log", p17_evidence_sha)
        ) != []
    )
    if p17_deref_ok:
        print("[OK] selftest 'p17 batch A evidence dereference' accepted")
    else:
        failures += 1
        print("[FAIL] selftest 'p17 batch A evidence dereference' rejected wrongly", file=sys.stderr)

    p13_good = (
        "".join("P13_LIST %s=3\nP13_STEP_RC %s=0\n" % (t, t) for t in P13_TARGETS)
        + "P13_BASELINE=da202f74\nP13_MANIFEST_ANCESTOR=ok\n"
        + "P13_MANIFEST_APPENDED=5\nP13_MANIFEST_MODE=refresh\n"
    )
    p17_batch_a_good = (
        "P17_PROVENANCE_FRESH=ok\nP17_STEP_RC provenance-batch-a=0\n"
        "P17_IDENTITY_BASIS=snapshot\n"
        "P17_BATCH_A_EVIDENCE_READY=1\n"
        "P17_BATCH_A_SOURCE_HEAD=%s\n"
        "P17_BATCH_A_PRODUCT_TREE=%s\n"
        "P17_BATCH_A_PRODUCT_TREE_CLEAN=1\n"
        % (p17_replay_sha, "a" * 64)
    )
    p17_batch_b_good = (
        "P17_PROVENANCE_FRESH=ok\nP17_STEP_RC provenance-batch-b=0\n"
        "P17_IDENTITY_BASIS=snapshot\n"
        "P17_BATCH_B_DELIVERY=%s\n"
        "P17_BATCH_A_SOURCE_HEAD=%s\n"
        "P17_BATCH_A_PRODUCT_TREE_CLEAN=1\n"
        "P17_BATCH_A_EVIDENCE=%s@sha256:%s\n"
        % (P17_BATCH_B_DELIVERY, p17_replay_sha,
           p17_evidence_log, p17_evidence_sha)
    )
    marker_cases = [
        ("p13-target-lists", p13_good, "P13_LIST policy_replay=3\n"),
        (
            "p13-fixtures-manifest",
            p13_good,
            "P13_BASELINE=da202f74\nP13_MANIFEST_ANCESTOR=ok\n"
            "P13_MANIFEST_APPENDED=0\nP13_MANIFEST_MODE=refresh\n",
        ),
        (
            "p14-obfuscation-negative",
            "P14_NEG_RC=86\nP14_NEG_MSG=ok\nP14_NEG_LIST=1\n"
            "obfuscation-reject: fail-closed negative test "
            "(ai-asset-obfuscate has no Rust implementation)\n",
            "P14_NEG_RC=1\nP14_NEG_MSG=ok\nP14_NEG_LIST=1\n",
        ),
        ("p14-a3-error-body-reuse", "P14_A3_ERROR_BODY_REUSE=ok\n", "P14_A3_ERROR_BODY_REUSE=failed\n"),
        # 73rd revision (§p19 逐 id marker): the clean-tree precondition alone
        # is not evidence, and neither is the crate-test rc alone; a missing
        # P19_STEP_RC or MIN_CORPUS/baseline marker invalidates the id.
        (
            "p19-crate-tests",
            "P19_CLEAN_PRODUCT_TREE=1\nP19_STEP_RC crate-tests=0\n",
            "P19_CLEAN_PRODUCT_TREE=1\n",
        ),
        (
            "p19-manifest-golden",
            "P19_STEP_RC manifest-golden=0\nP19_LIST manifest_golden=9\n",
            "P19_LIST manifest_golden=9\n",
        ),
        (
            "p19-fixtures-manifest",
            "P19_MANIFEST_BASELINE=057450008784a31c5eade505fb201d75f5f07d41\n"
            "P19_MANIFEST_APPENDED=5\nP19_MANIFEST_MODE=first\nP19_MIN_CORPUS_OK=1\n",
            "P19_MANIFEST_BASELINE=05745000\nP19_MANIFEST_APPENDED=5\n"
            "P19_MANIFEST_MODE=first\nP19_MIN_CORPUS_OK=1\n",
        ),
        (
            "p19-contract-python",
            "P19_STEP_RC contract-python=0\n"
            "P19_CONTRACT_PY_BASELINE=ok\nP19_CONTRACT_PY_SKIPS=ok\n",
            "P19_STEP_RC contract-python=0\nP19_CONTRACT_PY_BASELINE=ok\n",
        ),
        (
            "p19-provenance",
            "P19_STEP_RC provenance=0\nP19_PROVENANCE_FRESH=ok\n"
            "P19_PROVENANCE_COMPONENTS=controller,coordinator,deployer,node-manager\n",
            "P19_STEP_RC provenance=0\nP19_PROVENANCE_FRESH=ok\n"
            "P19_PROVENANCE_COMPONENTS=controller,coordinator,node-manager\n",
        ),
        (
            "p19-wheel",
            "P19_STEP_RC build=0\nP19_STEP_RC wheel=0\n",
            "P19_STEP_RC wheel=0\n",
        ),
        (
            "p19-wheel-member",
            "P19_STEP_RC wheel-member=0\n"
            "P19_WHEEL_MEMBER motor/deployer/bin/motor-deploy=present\n",
            "P19_STEP_RC wheel-member=0\n",
        ),
        # 76th revision: the replay corpus shard must be registered append-only;
        # a target run without the manifest markers is not the full evidence.
        (
            "p15-dispatch-replay",
            "P15_LIST dispatch_replay=6\nP15_STEP_RC dispatch_replay=0\n"
            "P15_STEP_RC manifest-append-only=0\nP15_MANIFEST_APPENDED=1\n",
            "P15_LIST dispatch_replay=6\nP15_STEP_RC dispatch_replay=0\n"
            "P15_STEP_RC manifest-append-only=0\n",
        ),
        # 81st revision (§p17 细节): both python legs live in one final artifact
        # with split leg markers; one leg (even if green twice) is not enough.
        (
            "p17-contract-python",
            "P17_STEP_RC contract-python-obs=0\n"
            "P17_CONTRACT_PY_OBS_SUPERSET=ok\n"
            "P17_CONTRACT_PY_OBS_BASELINE=ok\n"
            "P17_CONTRACT_PY_OBS_SKIPS=ok\n"
            "P17_STEP_RC contract-python-mgmt=0\n"
            "P17_CONTRACT_PY_MGMT_SUPERSET=ok\n"
            "P17_CONTRACT_PY_MGMT_BASELINE=ok\n"
            "P17_CONTRACT_PY_MGMT_SKIPS=ok\nP17_CONTRACT_PY_LEGS=2\n",
            "P17_STEP_RC contract-python-obs=0\n"
            "P17_CONTRACT_PY_OBS_SUPERSET=ok\n"
            "P17_CONTRACT_PY_OBS_BASELINE=ok\n"
            "P17_CONTRACT_PY_OBS_SKIPS=ok\nP17_CONTRACT_PY_LEGS=1\n",
        ),
        (
            "p17-provenance-batch-a",
            p17_batch_a_good,
            "P17_PROVENANCE_FRESH=ok\nP17_STEP_RC provenance-batch-a=0\n",
        ),
        (
            "p17-provenance-batch-b",
            p17_batch_b_good,
            "P17_PROVENANCE_FRESH=ok\nP17_STEP_RC provenance-batch-b=0\n"
            "P17_BATCH_A_BEFORE_B=pending\n",
        ),
        (
            "p17-wheel",
            "P17_STEP_RC wheel-build=0\nP17_STEP_RC wheel=0\n",
            "P17_STEP_RC wheel=0\n",
        ),
        (
            "p17-wheel-member",
            "P17_WHEEL_MEMBER motor/coordinator/bin/motor-coordinator=present\n"
            "P17_WHEEL_MEMBER motor/coordinator/bin/motor-register=present\n"
            "P17_WHEEL_SHA256=%s\n" % ("a" * 64),
            "P17_WHEEL_MEMBER motor/coordinator/bin/motor-coordinator=present\n"
            "P17_WHEEL_SHA256=%s\n" % ("a" * 64),
        ),
    ]
    for identifier, good_text, bad_text in marker_cases:
        for tag, text, want_ok in (
            ("accepted", good_text, True),
            ("missing", bad_text, False),
        ):
            log = tempdir / ("marker-%s-%s.log" % (identifier, tag))
            log.write_text(text, encoding="utf-8")
            expect(
                "acceptance marker %s %s" % (identifier, tag),
                build_payload(
                    identifier.split("-", 1)[0],
                    "0", "0", host, junit_path=None,
                    acceptance=["%s=host:%s@sha256:%s" % (identifier, log, sha256_file(log))],
                    strict_acceptance=True,
                    gate_exists_override=not identifier.startswith("p14-fixtures"),
                    **base
                ),
                want_ok,
            )

    # R83-7a: the retired wall-clock marker must invalidate the id even when
    # every new marker is present (the name itself is no longer legal).
    p17_retired_log = tempdir / "p17-retired-marker.log"
    p17_retired_log.write_text(
        p17_batch_b_good
        + "P17_BATCH_A_BEFORE_B=%s\n" % P17_BATCH_B_DELIVERY,
        encoding="utf-8",
    )
    expect(
        "acceptance marker p17-provenance-batch-b retired-marker",
        build_payload(
            "p17", "0", "0", host, junit_path=None,
            acceptance=[
                "p17-provenance-batch-b=host:%s@sha256:%s"
                % (p17_retired_log, sha256_file(p17_retired_log))
            ],
            strict_acceptance=True, gate_exists_override=True, **base
        ),
        False,
    )
    # R83-7/PLAN §p17 (iv): a marker hex that disagrees with the artifact/run
    # file is rejected even though its shape is a valid 64-hex digest.
    p17_bad_sha_log = tempdir / "p17-batch-b-bad-sha.log"
    p17_bad_sha_log.write_text(
        p17_batch_b_good.replace(p17_evidence_sha, "0" * 64), encoding="utf-8"
    )
    expect(
        "acceptance marker p17-provenance-batch-b dereference-mismatch",
        build_payload(
            "p17", "0", "0", host, junit_path=None,
            acceptance=[
                "p17-provenance-batch-b=host:%s@sha256:%s"
                % (p17_bad_sha_log, sha256_file(p17_bad_sha_log))
            ],
            strict_acceptance=True, gate_exists_override=True, **base
        ),
        False,
    )

    p14_good = "".join(
        "P14_LIST %s=2\nP14_STEP_RC %s=0\nP14_GOLDEN %s=fixtures/p14/x.json@sha256:%s\n"
        % (target, target, target, "a" * 64)
        for target in P14_TARGETS
    )
    p14_bad = "".join(
        "P14_LIST %s=2\nP14_STEP_RC %s=0\nP14_GOLDEN %s=fixtures/p14/x.json@sha256:%s\n"
        % (target, target, target, "a" * 64)
        for target in P14_TARGETS[:-1]
    )
    for tag, text, want_ok in (("accepted", p14_good, True), ("missing", p14_bad, False)):
        log = tempdir / ("marker-p14-target-lists-%s.log" % tag)
        log.write_text(text, encoding="utf-8")
        expect(
            "acceptance marker p14-target-lists %s" % tag,
            build_payload(
                "p14", "0", "0", host, junit_path=None,
                acceptance=["p14-target-lists=host:%s@sha256:%s" % (log, sha256_file(log))],
                strict_acceptance=True, **base
            ),
            want_ok,
        )

    p19_targets_good = "".join(
        "P19_LIST %s=2\nP19_STEP_RC %s=0\n"
        % (target, target.replace("_", "-"))
        for target in P19_TARGETS
    )
    for tag, text, want_ok in (
        ("accepted", p19_targets_good, True),
        ("extra-target", p19_targets_good + "P19_LIST extra_target=1\n", False),
    ):
        log = tempdir / ("marker-p19-target-lists-%s.log" % tag)
        log.write_text(text, encoding="utf-8")
        expect(
            "acceptance marker p19-target-lists %s" % tag,
            build_payload(
                "p19", "0", "0", host, junit_path=None,
                acceptance=["p19-target-lists=host:%s@sha256:%s" % (log, sha256_file(log))],
                strict_acceptance=True, **base
            ),
            want_ok,
        )

    # 76th revision (§p15 逐 id marker): the five-target set is exact; a
    # missing or extra P15_LIST invalidates `p15-target-lists`.
    p15_targets_good = "".join(
        "P15_LIST %s=2\nP15_STEP_RC %s=0\n" % (target, target)
        for target in P15_TARGETS
    )
    p15_targets_missing = "".join(
        "P15_LIST %s=2\nP15_STEP_RC %s=0\n" % (target, target)
        for target in P15_TARGETS[:-1]
    )
    for tag, text, want_ok in (
        ("accepted", p15_targets_good, True),
        ("missing one", p15_targets_missing, False),
        ("extra-target", p15_targets_good + "P15_LIST extra_target=1\n", False),
    ):
        log = tempdir / ("marker-p15-target-lists-%s.log" % tag.replace(" ", "-"))
        log.write_text(text, encoding="utf-8")
        expect(
            "acceptance marker p15-target-lists %s" % tag,
            build_payload(
                "p15", "0", "0", host, junit_path=None,
                acceptance=["p15-target-lists=host:%s@sha256:%s" % (log, sha256_file(log))],
                strict_acceptance=True, **base
            ),
            want_ok,
        )
    # 70th revision: a P19_ROLLBACK_MAIN-only log without the per-sha
    # `revert_rc=0` lines is not a verified drill.
    expect(
        "p19 rollback log missing revert_rc=0",
        build_payload(
            "p19", "0", "0", host, junit_path=None,
            rollback_reverted=[previous], rollback_log_raw=str(rollback_red),
            commits=[previous], rollback_verified_for=previous,
        ),
        False,
    )


    # 57th revision: p14 feature-gating may only use [NOT-RUN] before the gate
    # exists and must switch to two [OK] lines for a re-record.
    p14_fg_notrun = tempdir / "p14-fg-notrun.log"
    p14_fg_notrun.write_text(
        "P14_STEP_RC feature-gating=0\n"
        "[NOT-RUN] feature gate motor-router/obfuscation-sdk: owner p14 is not done yet\n",
        encoding="utf-8",
    )
    p14_fg_ok = tempdir / "p14-fg-ok.log"
    p14_fg_ok.write_text(
        "P14_STEP_RC features=0\n"
        "[OK] feature gate motor-router/obfuscation-sdk\n"
        "[OK] feature gate motor-router/obfuscation-reject\n",
        encoding="utf-8",
    )
    for name, log, exists, want_ok in (
        ("p14 feature-gating first record", p14_fg_notrun, False, True),
        ("p14 feature-gating re-record", p14_fg_ok, True, True),
        ("p14 feature-gating [NOT-RUN] after record", p14_fg_notrun, True, False),
    ):
        expect(
            name,
            build_payload(
                "p14", "0", "0", host, junit_path=None,
                acceptance=[
                    "p14-feature-gating=host:%s@sha256:%s" % (log, sha256_file(log))
                ],
                strict_acceptance=True, gate_exists_override=exists, **base
            ),
            want_ok,
        )

    # 63rd revision (A2): `[feat] pN` is a delivery title and resolves to pN;
    # `[feat]` without a phase number still fails closed (None).
    owner_ok = (
        _commit_owner("[p14] x") == "p14"
        and _commit_owner("[fix-up] p13: x") == "p13"
        and _commit_owner("[feat] p12 x") == "p12"
        and _commit_owner("[feat] p16 指标层：motor-metrics") == "p16"
        and _commit_owner("[feat] 指标层 no phase") is None
    )
    if owner_ok:
        print("[OK] selftest 'commit owner prefixes' accepted")
    else:
        failures += 1
        print("[FAIL] selftest 'commit owner prefixes'", file=sys.stderr)
    tail_errors = commit_set_errors("p14", ["f9d0e68a", "ddaae5e0"], [])
    if tail_errors:
        print("[OK] selftest 'tail p14 product commit not advanced' rejected")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'tail p14 product commit must fail closed'",
            file=sys.stderr,
        )

    # 58th revision (P07/P10): rule-landing extras use a closed path set.
    for subject, want in (
        ("[fix-up] 第 42 轮 plan-audit：PLAN/roadmap 修订落盘", True),
        ("[docs] iteration 48：消费第 48 轮 plan-audit 修订", True),
        ("[docs] iteration 48：no audit marker", False),
        ("[docs] iteration 48：plan-audit but product path", True),
    ):
        matched = bool(RULE_LANDING_TITLE_RE.match(subject))
        tag = "title %r" % subject
        if matched == want:
            print("[OK] selftest 'rule-landing %s' accepted" % tag)
        else:
            failures += 1
            print(
                "[FAIL] selftest 'rule-landing %s': expected %s" % (tag, want),
                file=sys.stderr,
            )
    if not extra_commit_path_errors("726561b3"):
        print("[OK] selftest 'rule-landing extra accepted' accepted")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'rule-landing extra' should be accepted: %r"
            % (extra_commit_path_errors("726561b3"),),
            file=sys.stderr,
        )
    if extra_commit_path_errors("9e66bf99"):
        print("[OK] selftest 'product commit as extra rejected' rejected")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'product commit as extra' should be rejected",
            file=sys.stderr,
        )

    # 65th revision (R65-1): phase-owned gate/evidence fix-ups.
    if (
        PHASE_FIXUP_TITLE_RE.pattern
        == r"^\[(?:fix-?up|fixup)\]\s+p(\d+)\b"
        and PHASE_FIXUP_TITLE_RE.match("[fixup] p14：x") is not None
        and PHASE_FIXUP_TITLE_RE.match("[fix-up] p14：x") is not None
        and PHASE_FIXUP_TITLE_RE.match("[fix-up]p14：x") is None
    ):
        print("[OK] selftest 'phase fix-up title literal' accepted")
    else:
        failures += 1
        print("[FAIL] selftest 'phase fix-up title literal'", file=sys.stderr)
    r65_cases = (
        ("e8833f98", "p14", False, "phase-owned gate fix-up"),
        ("657b04ef", "p14", False, "phase-owned evidence fix-up"),
        ("748c5fc6", "p14", False, "phase-owned gate snapshot"),
        ("e8833f98", "p13", True, "foreign phase"),
        ("85cbc79a", "p14", True, "product path"),
    )
    for sha, phase, want_error, label in r65_cases:
        messages = extra_commit_path_errors(sha, phase)
        if bool(messages) == want_error:
            print("[OK] selftest 'phase fix-up extra %s' accepted" % label)
        else:
            failures += 1
            print(
                "[FAIL] selftest 'phase fix-up extra %s': expected error=%s got %r"
                % (label, want_error, messages),
                file=sys.stderr,
            )
    _, _, dual_errors = validate_rollback_registration(
        ["f9d0e68a"],
        ["f9d0e68a"],
        ["f9d0e68a=reason=decisions/p14-rollback-conflicts.md"],
        [],
        phase="p14",
    )
    if any("already in commits[]" in message for message in dual_errors):
        print("[OK] selftest 'phase fix-up dual registration rejected' rejected")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'phase fix-up dual registration': %r" % (dual_errors,),
            file=sys.stderr,
        )
    _, _, missing_errors = validate_rollback_registration(
        ["f9d0e68a"],
        ["f9d0e68a"],
        ["e8833f98==decisions/p14-rollback-conflicts.md"],
        [],
        phase="p14",
    )
    _, _, decision_errors = validate_rollback_registration(
        ["f9d0e68a"],
        ["f9d0e68a"],
        ["e8833f98=gate fix-up="],
        [],
        phase="p14",
    )
    if any("needs a reason" in message for message in missing_errors) and any(
        "not resolvable" in message for message in decision_errors
    ):
        print("[OK] selftest 'phase fix-up reason/decision required' rejected")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'phase fix-up reason/decision required': %r %r"
            % (missing_errors, decision_errors),
            file=sys.stderr,
        )
    with tempfile.NamedTemporaryFile("w", suffix=".log", delete=False) as handle:
        conflict_log = handle.name
        handle.write(
            "CONFLICT_RESOLVED sha=f9d0e68a take=reverted-side\n"
            "CONFLICT_RESOLVED sha=f9d0e68a path=fixtures/MANIFEST.json "
            "strategy=theirs decision=decisions/p14-rollback-conflicts.md\n"
        )
    main_errors = rollback_main_conflict_errors(conflict_log, [])
    os.unlink(conflict_log)
    if len(main_errors) >= 2:
        print("[OK] selftest 'rollback main conflict purity rejected' rejected")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'rollback main conflict purity': %r" % (main_errors,),
            file=sys.stderr,
        )

    # 63rd revision (A9): commits[] is chronological; the drill must revert in
    # reverse order. A forward-order log is the rejected counterexample.
    forward_commits = ["f9d0e68a", "ddaae5e0"]
    _, _, forward_errors = validate_rollback_registration(
        forward_commits, list(forward_commits), [], []
    )
    _, _, reverse_errors_order = validate_rollback_registration(
        forward_commits, list(reversed(forward_commits)), [], []
    )
    if forward_errors and not reverse_errors_order:
        print("[OK] selftest 'rollback reverse order' accepted")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'rollback reverse order': forward=%r reverse=%r"
            % (forward_errors, reverse_errors_order),
            file=sys.stderr,
        )

    # 58th revision (P08/P10): foreign-owned commits are reported, not required
    # in this phase's commits[]; registering one is reverse pollution.
    foreign_errors = commit_set_errors("p13", ["9e66bf99"], [])
    foreign_leak = [
        message
        for message in foreign_errors
        if any(sha[:7] in message for sha in ("f9d0e68a", "ddaae5e0", "85cbc79a"))
    ]
    if not foreign_leak:
        print("[OK] selftest 'foreign CAND owner skipped' accepted")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'foreign CAND owner must not be required': %r"
            % (foreign_leak,),
            file=sys.stderr,
        )
    reverse_errors = commit_set_errors("p13", ["9e66bf99", "f9d0e68a"], [])
    if any("reverse pollution" in message for message in reverse_errors):
        print("[OK] selftest 'foreign commit in commits[] rejected' rejected")
    else:
        failures += 1
        print(
            "[FAIL] selftest 'foreign commit in commits[] must be rejected': %r"
            % (reverse_errors,),
            file=sys.stderr,
        )

    # 58th revision: P12_ROLLBACK_HEAD must resolve to commits[-1].
    p12_main_good = tempdir / "p12-main-good.log"
    p12_main_good.write_text(
        "P12_ROLLBACK_HEAD=9e66bf99\nP12_ROLLBACK_MAIN=0\n", encoding="utf-8"
    )
    p12_main_bad = tempdir / "p12-main-bad.log"
    p12_main_bad.write_text(
        "P12_ROLLBACK_HEAD=da202f74\nP12_ROLLBACK_MAIN=0\n", encoding="utf-8"
    )
    for name, log, want_ok in (
        ("p12 rollback head matches", p12_main_good, True),
        ("p12 rollback head mismatch", p12_main_bad, False),
    ):
        issues = p12_rollback_errors(
            ["9e66bf99"], [], "%s@sha256:%s" % (log, sha256_file(log)),
            require_tracked=False,
        )
        if bool(issues) == want_ok:
            failures += 1
            print(
                "[FAIL] selftest %r expected %s, got %r"
                % (name, "accept" if want_ok else "reject", issues),
                file=sys.stderr,
            )
        else:
            print("[OK] selftest %r %s" % (name, "accepted" if want_ok else "rejected"))

    expect("no commit", build_payload("p4", "0", "0", host, [], junit_path=None), False)
    expect("bad rc", build_payload("p4", "x", "0", host, junit_path=None, **base), False)
    expect("bad phase", build_payload("p99", "0", "0", host, junit_path=None, **base), False)

    import shutil

    shutil.rmtree(tempdir, ignore_errors=True)
    if failures:
        print("[FAIL] record_phase_gate selftest: %d case(s) wrong" % failures, file=sys.stderr)
        return 1
    print("[OK] record_phase_gate selftest: contract counterexamples behaved as specified")
    return 0


def main(argv):
    mode = argv[0]
    if mode == "selftest":
        return run_selftest()
    phase, gate_raw, rollback_raw, evidence_dsl, out_path, junit_path, junit_commit = argv[1:8]
    rollback_verified_for = argv[8] if len(argv) > 8 else ""
    meta_path = argv[9] if len(argv) > 9 else ""
    commits = [item for item in argv[10:] if item]
    reverted_env = os.environ.get("RB_GATE_ROLLBACK_REVERTED", "")
    rollback_reverted = [item for item in reverted_env.split(",") if item]
    acceptance = [item for item in os.environ.get("RB_GATE_ACCEPTANCE", "").splitlines() if item]
    rollback_extra = [item for item in os.environ.get("RB_GATE_ROLLBACK_EXTRA", "").splitlines() if item]
    rollback_segments = [
        item for item in os.environ.get("RB_GATE_ROLLBACK_SEGMENTS", "").splitlines() if item
    ]
    rollback_log_raw = os.environ.get("RB_GATE_ROLLBACK_LOG", "")
    rollback_main_log_raw = os.environ.get("RB_GATE_ROLLBACK_MAIN_LOG", "")
    rollback_reuse = os.environ.get("RB_GATE_ROLLBACK_REUSE", "")
    env_evidence = [item for item in os.environ.get("RB_GATE_ENV_EVIDENCE", "").splitlines() if item]
    evidence_commits = [
        item for item in os.environ.get("RB_GATE_EVIDENCE_COMMITS", "").splitlines() if item
    ]
    prereq_errors = detail_prereq_errors(phase)
    if prereq_errors:
        for message in prereq_errors:
            fail(message)
        return 2
    payload, errors = build_payload(
        phase, gate_raw, rollback_raw, evidence_dsl, commits, junit_path,
        junit_commit, rollback_verified_for, rollback_reverted, meta_path=meta_path,
        acceptance=acceptance, rollback_extra=rollback_extra,
        rollback_segments=rollback_segments, strict_acceptance=True,
        rollback_log_raw=rollback_log_raw,
        rollback_main_log_raw=rollback_main_log_raw,
        rollback_reuse=rollback_reuse,
        env_evidence=env_evidence,
        evidence_commits=evidence_commits,
        require_versioned=True,
        commit_set_check=phase in COMMIT_SET_CHECK_PHASES,
    )
    if errors:
        for message in errors:
            fail(message)
        return 2

    directory = os.path.dirname(os.path.abspath(out_path))
    os.makedirs(directory, exist_ok=True)
    handle_fd, tmp_path = tempfile.mkstemp(dir=directory, prefix=".gate-", suffix=".tmp")
    try:
        with os.fdopen(handle_fd, "w", encoding="utf-8", newline="\n") as handle:
            handle.write(json.dumps(payload, indent=2, ensure_ascii=False) + "\n")
        os.replace(tmp_path, out_path)
    finally:
        if os.path.exists(tmp_path):
            os.unlink(tmp_path)

    env_label = payload["env"] if isinstance(payload["env"], str) else "linux-gate"
    print(
        "[%s] wrote %s: gate_exit=%d rollback_verified=%s env=%s evidence=%d commits=%d"
        % (
            "OK" if payload["gate_exit"] == 0 and payload["rollback_exit"] == 0 else "RECORDED",
            out_path,
            payload["gate_exit"],
            str(payload["rollback_verified"]).lower(),
            env_label,
            len(payload["evidence"]),
            len(commits),
        )
    )
    return 0 if payload["gate_exit"] == 0 and payload["rollback_exit"] == 0 else 1


sys.exit(main(sys.argv[1:]))
PY

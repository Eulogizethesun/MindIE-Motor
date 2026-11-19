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
"""A33 deferred-probe input register for the p21 hardware gate.

`out/blocked-hardware.json` is a versioned *input* register, not a BLOCKED
output. `tools/deploy/p21_gate.sh` runs `probe` before the smoke suite and
verifies the register; `tools/deploy/run_smoke_suite.sh --blocked-hardware`
only reads it.

    python3 -I tools/deploy/p21_probes.py probe \
        --out out/blocked-hardware.json --probe-log out/p21-hw-probe.log \
        --profile gate --decision <sha>:decisions/2026-11-16-defer-npu-image.md \
        --decided-at 2026-11-16T00:00:00Z
    python3 -I tools/deploy/p21_probes.py validate \
        --register out/blocked-hardware.json --profile gate
    python3 -I tools/deploy/p21_probes.py --selftest

Exit 0 = register written/valid; 1 = contract violation; 2 = usage/tooling.
"""

import argparse
import datetime
import hashlib
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile

CASE_IDS = ["standalone", "routing", "pd", "recovery", "scale", "restore"]
THROUGHPUT_CASE_ID = "real-device-throughput"
CASE_CAPABILITIES = {
    "standalone": ["npu"],
    "routing": ["npu"],
    "pd": ["npu"],
    "recovery": ["npu"],
    "scale": ["npu"],
    "restore": ["npu", "k8s"],
}
ALLOWED_CASE_IDS = set(CASE_IDS) | {THROUGHPUT_CASE_ID}
CAPABILITIES = ("npu", "k8s", "container-runtime")
DEFERRED_FIELDS = ["decision_id", "decided_at", "probe_artifact", "rerun_predicate", "owner"]
ARTIFACT_RE = re.compile(r"^artifact:(.+?)@sha256:([0-9a-f]{64})$")
ISO8601_RE = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z$")


def fail(message):
    print("[FAIL] %s" % message, file=sys.stderr)


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def resolve_decision(identifier):
    """A34.3f: the decision must resolve to a versioned object at HEAD."""
    if not isinstance(identifier, str) or not identifier.strip():
        return "decision_id must be a non-empty string"
    path = identifier.split(":", 1)[1] if ":" in identifier else identifier
    if not path.startswith("decisions/") or not path.endswith(".md"):
        return "decision_id %r must point at decisions/<file>.md" % identifier
    proc = subprocess.run(
        ["git", "cat-file", "-e", "HEAD:%s" % path],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if proc.returncode != 0:
        return "decision_id %r does not resolve at HEAD" % identifier
    return None


def head_sha():
    proc = subprocess.run(
        ["git", "rev-parse", "HEAD"], stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False
    )
    return proc.stdout.decode("utf-8", "replace").strip() if proc.returncode == 0 else ""


def probe_capabilities():
    found = {}
    found["npu"] = shutil.which("npu-smi") is not None
    kubectl = shutil.which("kubectl")
    found["k8s"] = False
    if kubectl:
        proc = subprocess.run(
            [kubectl, "version", "--request-timeout=3s"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
        )
        found["k8s"] = proc.returncode == 0
    found["container-runtime"] = shutil.which("docker") is not None or shutil.which("podman") is not None
    return found


def describe_probe(capabilities):
    lines = [
        "# p21 hardware capability probe (A33 register; producer tools/deploy/p21_probes.py)",
        "# generated_at: %s" % datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z"),
        "# source_head: %s" % (head_sha() or "unknown"),
        "# runner: %s" % socket.gethostname(),
    ]
    for name in CAPABILITIES:
        tool = {"npu": "npu-smi", "k8s": "kubectl", "container-runtime": "docker|podman"}[name]
        lines.append("%s\t%s\t%s" % (name, "present" if capabilities.get(name) else "missing", tool))
    return "\n".join(lines) + "\n"


def register_errors(document, profile, require_coverage=True):
    """Validate an in-memory register; returns a list of human-readable errors."""
    errors = []
    if not isinstance(document, dict):
        return ["register must be a JSON object"]
    if document.get("schema") != 1:
        errors.append("register schema must be 1 (A33)")
    if document.get("profile") != profile:
        errors.append("register profile %r does not match the expected %r" % (document.get("profile"), profile))
    decision_error = resolve_decision(document.get("decision_id"))
    if decision_error:
        errors.append(decision_error)
    machine = document.get("machine")
    if not isinstance(machine, dict):
        errors.append("register needs a machine object")
    else:
        if not isinstance(machine.get("runner"), str) or not machine.get("runner"):
            errors.append("machine.runner must be a non-empty string")
        missing = machine.get("missing_capabilities")
        if not isinstance(missing, list) or not missing:
            errors.append("machine.missing_capabilities must be a non-empty list")
        elif any(item not in CAPABILITIES for item in missing):
            errors.append("machine.missing_capabilities has an unknown entry")
    cases = document.get("cases")
    if not isinstance(cases, list) or not cases:
        return errors + ["register needs a non-empty cases[] array"]
    seen = set()
    for index, entry in enumerate(cases):
        where = "cases[%d]" % index
        if not isinstance(entry, dict):
            errors.append("%s must be an object" % where)
            continue
        case_id = entry.get("case_id")
        if case_id not in ALLOWED_CASE_IDS:
            errors.append("%s.case_id %r is not a hardware case id" % (where, case_id))
            continue
        if case_id in seen:
            errors.append("%s.case_id %r is duplicated" % (where, case_id))
            continue
        seen.add(case_id)
        if entry.get("raw_status") not in {"BLOCKED", "NOT_RUN"}:
            errors.append("%s.raw_status must be BLOCKED or NOT_RUN" % where)
        probe = entry.get("deferred_probe")
        if not isinstance(probe, dict):
            errors.append("%s.deferred_probe must be an object" % where)
            continue
        for key in DEFERRED_FIELDS:
            if not isinstance(probe.get(key), str) or not probe.get(key).strip():
                errors.append("%s.deferred_probe.%s is required" % (where, key))
        if isinstance(probe.get("decided_at"), str) and probe.get("decided_at") and not ISO8601_RE.match(probe["decided_at"]):
            errors.append("%s.deferred_probe.decided_at must be ISO8601 Z" % where)
        missing = probe.get("missing_capabilities")
        if not isinstance(missing, list) or not missing:
            errors.append("%s.deferred_probe.missing_capabilities must be a non-empty list" % where)
        elif any(item not in CAPABILITIES for item in missing):
            errors.append("%s.deferred_probe.missing_capabilities has an unknown entry" % where)
        if isinstance(probe.get("decision_id"), str) and probe.get("decision_id").strip():
            decision_error = resolve_decision(probe["decision_id"])
            if decision_error:
                errors.append("%s: %s" % (where, decision_error))
        pointer = probe.get("probe_artifact")
        if isinstance(pointer, str) and pointer:
            match = ARTIFACT_RE.match(pointer)
            if not match:
                errors.append("%s.deferred_probe.probe_artifact must be artifact:<path>@sha256:<64hex>" % where)
            else:
                path, digest = match.groups()
                if not os.path.isfile(path):
                    errors.append("%s.deferred_probe.probe_artifact does not exist: %s" % (where, path))
                elif sha256_file(path) != digest:
                    errors.append("%s.deferred_probe.probe_artifact sha256 mismatch: %s" % (where, path))
        predicate = probe.get("rerun_predicate")
        if isinstance(predicate, str) and predicate:
            if not re.search(r"(bash|cargo|python3?|tools/|scripts/)", predicate):
                errors.append("%s.deferred_probe.rerun_predicate must name an executable command" % where)
            if re.search(r"等硬件可用|等集群可用|when hardware is available", predicate, re.IGNORECASE):
                errors.append("%s.deferred_probe.rerun_predicate is vague" % where)
    if require_coverage:
        missing_cases = [case_id for case_id in CASE_IDS if case_id not in seen]
        if missing_cases:
            errors.append("register misses hardware case(s): %s" % ", ".join(missing_cases))
    return errors


def write_json(path, document):
    directory = os.path.dirname(os.path.abspath(path))
    os.makedirs(directory, exist_ok=True)
    handle_fd, tmp_path = tempfile.mkstemp(dir=directory, prefix=".blocked-hardware-", suffix=".tmp")
    try:
        with os.fdopen(handle_fd, "w", encoding="utf-8", newline="\n") as handle:
            handle.write(json.dumps(document, indent=2, ensure_ascii=False) + "\n")
        os.replace(tmp_path, path)
    finally:
        if os.path.exists(tmp_path):
            os.unlink(tmp_path)


def build_register(profile, decision, decided_at, probe_log, cases=None, runner=None):
    """Build the register; returns (document, runnable_case_ids).

    A case whose capabilities are all present must not be deferred: it is
    returned as runnable and the caller refuses to write a partial register.
    """
    capabilities = probe_capabilities()
    missing_machine = [name for name in CAPABILITIES if not capabilities.get(name)]
    wanted = cases or (CASE_IDS + [THROUGHPUT_CASE_ID])
    entries = []
    runnable = []
    for case_id in wanted:
        if case_id == THROUGHPUT_CASE_ID:
            case_missing = [name for name in ("npu",) if not capabilities.get(name)]
            raw_status = "NOT_RUN"
            detail = "real-device throughput is not measurable without an NPU device"
            if not case_missing:
                runnable.append(case_id)
                continue
        else:
            required = CASE_CAPABILITIES.get(case_id, ["npu"])
            case_missing = [name for name in required if not capabilities.get(name)]
            if not case_missing:
                runnable.append(case_id)
                continue
            raw_status = "BLOCKED"
            detail = "capability probe missing: %s" % ", ".join(case_missing)
        entries.append(
            {
                "case_id": case_id,
                "raw_status": raw_status,
                "deferred_probe": {
                    "decision_id": decision,
                    "decided_at": decided_at,
                    "probe_artifact": "artifact:%s@sha256:%s" % (probe_log, sha256_file(probe_log)),
                    "rerun_predicate": (
                        "NPU 910B / k8s cluster host → bash tools/deploy/p21_gate.sh --rerun-case %s "
                        "→ out/smoke.json cases[%s].status==PASS" % (case_id, case_id)
                    ),
                    "owner": "p21",
                    "missing_capabilities": case_missing,
                    "detail": detail,
                },
            }
        )
    document = {
        "schema": 1,
        "profile": profile,
        "decision_id": decision,
        "decided_at": decided_at,
        "machine": {
            "runner": runner or socket.gethostname(),
            "missing_capabilities": missing_machine,
            "probe_log": probe_log,
        },
        "cases": entries,
    }
    return document, runnable


def run_selftest():
    failures = 0
    tempdir = tempfile.mkdtemp(prefix=".p21-probes-selftest-")
    artifact = os.path.join(tempdir, "probe.log")
    with open(artifact, "wb") as handle:
        handle.write(b"npu\tsge-missing\tnpu-smi\n")
    digest = sha256_file(artifact)
    decision = "decisions/2026-11-16-defer-npu-image.md"

    def entry(case_id, raw_status="BLOCKED", **overrides):
        probe = {
            "decision_id": decision,
            "decided_at": "2026-11-16T00:00:00Z",
            "probe_artifact": "artifact:%s@sha256:%s" % (artifact, digest),
            "rerun_predicate": "NPU 910B host → bash tools/deploy/p21_gate.sh --rerun-case %s" % case_id,
            "owner": "p21",
            "missing_capabilities": ["npu"],
            "detail": "npu-smi is absent",
        }
        probe.update(overrides.pop("probe", {}))
        return {"case_id": case_id, "raw_status": raw_status, "deferred_probe": probe}

    valid = {
        "schema": 1,
        "profile": "gate",
        "decision_id": decision,
        "decided_at": "2026-11-16T00:00:00Z",
        "machine": {"runner": "gate", "missing_capabilities": ["npu"], "probe_log": artifact},
        "cases": [entry(case_id) for case_id in CASE_IDS] + [entry(THROUGHPUT_CASE_ID, "NOT_RUN")],
    }
    if register_errors(valid, "gate"):
        failures += 1
        print("[FAIL] selftest valid register rejected: %s" % "; ".join(register_errors(valid, "gate")), file=sys.stderr)
    else:
        print("[OK] selftest valid register accepted")

    negatives = [
        ("schema 0", dict(valid, schema=0)),
        ("profile mismatch", dict(valid, profile="local")),
        ("unresolvable decision", dict(valid, decision_id="decisions/missing.md")),
        (
            "missing probe artifact",
            dict(valid, cases=[entry("standalone", probe={"probe_artifact": "artifact:%s@sha256:%s" % ("out/nope.log", "a" * 64)})] + valid["cases"][1:]),
        ),
        (
            "sha mismatch",
            dict(valid, cases=[entry("standalone", probe={"probe_artifact": "artifact:%s@sha256:%s" % (artifact, "b" * 64)})] + valid["cases"][1:]),
        ),
        (
            "unknown case id",
            dict(valid, cases=[entry("ci-case")] + valid["cases"]),
        ),
        (
            "bad raw status",
            dict(valid, cases=[entry("standalone", "DEFERRED")] + valid["cases"][1:]),
        ),
        (
            "missing six-case coverage",
            dict(valid, cases=[entry("standalone")]),
        ),
    ]
    for name, document in negatives:
        if register_errors(document, "gate"):
            print("[OK] selftest %r rejected" % name)
        else:
            failures += 1
            print("[FAIL] selftest %r accepted" % name, file=sys.stderr)

    shutil.rmtree(tempdir, ignore_errors=True)
    if failures:
        print("[FAIL] p21_probes selftest: %d case(s) wrong" % failures, file=sys.stderr)
        return 1
    print("[OK] p21_probes selftest: register schema/decision/artifact/coverage counterexamples")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description="A33 deferred-probe register for p21")
    parser.add_argument("command", nargs="?", choices=["probe", "validate"], help="probe (write) or validate")
    parser.add_argument("--out", default="out/blocked-hardware.json")
    parser.add_argument("--probe-log", default="out/p21-hw-probe.log")
    parser.add_argument("--register", default="out/blocked-hardware.json")
    parser.add_argument("--profile", default="gate")
    parser.add_argument("--decision", default="")
    parser.add_argument("--decided-at", default="2026-11-16T00:00:00Z")
    parser.add_argument("--cases", default="", help="comma-separated case ids (default: six + throughput)")
    parser.add_argument("--runner", default="")
    parser.add_argument("--selftest", action="store_true")
    args = parser.parse_args(argv)

    if args.selftest:
        return run_selftest()
    if args.command is None:
        fail("a command is required: probe | validate | --selftest")
        return 2
    if args.profile not in ("local", "gate"):
        fail("--profile must be local or gate")
        return 2

    if args.command == "probe":
        if not args.decision:
            sha = head_sha()
            if not sha:
                fail("cannot determine HEAD for --decision")
                return 2
            args.decision = "%s:decisions/2026-11-16-defer-npu-image.md" % sha
        decision_error = resolve_decision(args.decision)
        if decision_error:
            fail(decision_error)
            return 1
        if not ISO8601_RE.match(args.decided_at):
            fail("--decided-at must be ISO8601 Z")
            return 2
        capabilities = probe_capabilities()
        os.makedirs(os.path.dirname(os.path.abspath(args.probe_log)), exist_ok=True)
        with open(args.probe_log, "w", encoding="utf-8", newline="\n") as handle:
            handle.write(describe_probe(capabilities))
        missing = [name for name in CAPABILITIES if not capabilities.get(name)]
        if not missing:
            fail("no capability is missing; run the smoke suite directly instead of deferring (A33)")
            return 1
        wanted = [item.strip() for item in args.cases.split(",") if item.strip()] or (
            CASE_IDS + [THROUGHPUT_CASE_ID]
        )
        unknown = [item for item in wanted if item not in ALLOWED_CASE_IDS]
        if unknown:
            fail("unknown case id(s): %s" % ", ".join(unknown))
            return 2
        document, runnable = build_register(
            args.profile,
            args.decision,
            args.decided_at,
            args.probe_log,
            cases=wanted,
            runner=args.runner or None,
        )
        if runnable:
            fail(
                "case(s) %s are runnable on this machine; run them directly instead of deferring (A33)"
                % ", ".join(runnable)
            )
            return 1
        errors = register_errors(document, args.profile, require_coverage=not args.cases)
        if errors:
            for message in errors:
                fail(message)
            return 1
        write_json(args.out, document)
        print("[OK] wrote %s (%d case(s)); probe artifact %s" % (args.out, len(document["cases"]), args.probe_log))
        return 0

    if not os.path.isfile(args.register):
        fail("register does not exist: %s" % args.register)
        return 2
    try:
        with open(args.register, "r", encoding="utf-8") as handle:
            document = json.load(handle)
    except (OSError, ValueError) as exc:
        fail("cannot parse %s: %s" % (args.register, exc))
        return 1
    errors = register_errors(document, args.profile)
    if errors:
        for message in errors:
            fail(message)
        return 1
    print("[OK] %s is a valid A33 deferred-probe register" % args.register)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

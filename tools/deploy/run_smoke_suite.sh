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
# Hardware smoke suite entry point (PLAN.md A33, 6-state machine; owner p21).
#
#   bash tools/deploy/run_smoke_suite.sh --profile local \
#       --cases standalone,routing,pd,recovery,scale,restore --out out/smoke.json
#   bash tools/deploy/run_smoke_suite.sh --profile gate \
#       --blocked-hardware out/blocked-hardware.json \
#       --cases standalone,routing,pd,recovery,scale,restore --out out/smoke.json
#   bash tools/deploy/run_smoke_suite.sh --results <cases.json> --out out/smoke.json
#   bash tools/deploy/run_smoke_suite.sh --selftest
#
# Case statuses (A33): PASS / DEFERRED / FAIL / BLOCKED / NOT_RUN /
# RESTORATION_FAILED. rc table: PASS 0 / DEFERRED 0 / BLOCKED 3 / NOT_RUN 3 /
# FAIL 1 / RESTORATION_FAILED 1; unknown status, malformed documents and missing
# tooling are 2 (never an acceptance verdict).
#
# `--blocked-hardware` is a read-only versioned input register produced by
# `tools/deploy/p21_probes.py` (via `tools/deploy/p21_gate.sh`). A case whose raw
# status is BLOCKED or NOT_RUN and that carries a valid deferred probe in the
# register is normalized to DEFERRED. FAIL and RESTORATION_FAILED are never
# normalized: the probe is ignored, the overall result stays FAIL, and
# `warnings[]` records `{case_id, code:"probe-on-terminal-failure"}`.
#
# Case execution: capability probes decide availability. When the required
# capability (npu / k8s) is missing the case is BLOCKED with an explicit
# `missing_capabilities` list; when it is present the per-case driver
# `tools/deploy/hardware_cases/<case_id>.sh` is executed (driver contract:
# rc 0 = PASS, non-zero = FAIL, and `P21_CASE_RESTORATION=ok|failed` decides
# RESTORATION_FAILED). A missing driver is reported as NOT_RUN — never PASS.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${ROOT}"

PYTHON_BIN=""
for candidate in "${PYTHON_BIN:-}" python3 python; do
    [[ -n "${candidate}" ]] || continue
    command -v "${candidate}" >/dev/null 2>&1 || continue
    if "${candidate}" -c 'import json,hashlib,shutil,subprocess' >/dev/null 2>&1; then
        PYTHON_BIN="${candidate}"
        break
    fi
done
if [[ -z "${PYTHON_BIN}" ]]; then
    echo "[FAIL] no Python interpreter found for run_smoke_suite.sh" >&2
    exit 2
fi

"${PYTHON_BIN}" -I - "$@" <<'PY'
import argparse
import datetime
import hashlib
import json
import os
import pathlib
import re
import shutil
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
CASE_STATUSES = {"PASS", "DEFERRED", "FAIL", "BLOCKED", "NOT_RUN", "RESTORATION_FAILED"}
TERMINAL_STATUSES = {"FAIL", "RESTORATION_FAILED"}
RC = {"PASS": 0, "DEFERRED": 0, "BLOCKED": 3, "NOT_RUN": 3, "FAIL": 1, "RESTORATION_FAILED": 1}
CAPABILITIES = ("npu", "k8s", "container-runtime")
ARTIFACT_RE = re.compile(r"^artifact:(.+?)@sha256:([0-9a-f]{64})$")
DEFERRED_FIELDS = ["decision_id", "decided_at", "probe_artifact", "rerun_predicate", "owner"]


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
        return "decision_id %r does not resolve at HEAD (A34.3f)" % identifier
    return None


def probe_capabilities():
    """Machine-level capability probe (A33 register `machine`)."""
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


def probe_errors(probe, where):
    """Validate one `deferred_probe` object (A33/A34.3f five fields + artifact)."""
    errors = []
    if not isinstance(probe, dict):
        return ["%s must be an object" % where]
    for key in DEFERRED_FIELDS:
        if not isinstance(probe.get(key), str) or not probe.get(key).strip():
            errors.append("%s.%s is required" % (where, key))
    missing = probe.get("missing_capabilities")
    if not isinstance(missing, list) or not missing:
        errors.append("%s.missing_capabilities must be a non-empty list" % where)
    else:
        for item in missing:
            if item not in CAPABILITIES:
                errors.append("%s.missing_capabilities has unknown entry %r" % (where, item))
    if isinstance(probe.get("decision_id"), str) and probe.get("decision_id").strip():
        decision_error = resolve_decision(probe["decision_id"])
        if decision_error:
            errors.append("%s: %s" % (where, decision_error))
    pointer = probe.get("probe_artifact")
    if isinstance(pointer, str) and pointer:
        match = ARTIFACT_RE.match(pointer)
        if not match:
            errors.append("%s.probe_artifact must be artifact:<path>@sha256:<64hex>" % where)
        else:
            path, digest = match.group(1), match.group(2)
            if not os.path.isfile(path):
                errors.append("%s.probe_artifact does not exist: %s" % (where, path))
            elif sha256_file(path) != digest:
                errors.append("%s.probe_artifact sha256 mismatch: %s" % (where, path))
    return errors


def load_register(path, profile):
    """Read the versioned deferred-probe register (never written back)."""
    try:
        with open(path, "r", encoding="utf-8") as handle:
            document = json.load(handle)
    except (OSError, ValueError) as exc:
        raise ValueError("cannot read blocked-hardware register %s: %s" % (path, exc))
    if not isinstance(document, dict):
        raise ValueError("blocked-hardware register must be a JSON object")
    if document.get("schema") != 1:
        raise ValueError("blocked-hardware register schema must be 1 (A33)")
    if document.get("profile") != profile:
        raise ValueError(
            "blocked-hardware register profile %r does not match --profile %r"
            % (document.get("profile"), profile)
        )
    decision_id = document.get("decision_id")
    decision_error = resolve_decision(decision_id)
    if decision_error:
        raise ValueError(decision_error)
    machine = document.get("machine")
    if not isinstance(machine, dict) or not isinstance(machine.get("missing_capabilities"), list):
        raise ValueError("blocked-hardware register needs machine.missing_capabilities[]")
    entries = document.get("cases")
    if not isinstance(entries, list):
        raise ValueError("blocked-hardware register needs a cases[] array")
    allowed = set(CASE_IDS) | {THROUGHPUT_CASE_ID}
    probes = {}
    for index, entry in enumerate(entries):
        where = "cases[%d]" % index
        if not isinstance(entry, dict):
            raise ValueError("%s must be an object" % where)
        case_id = entry.get("case_id")
        if case_id not in allowed:
            raise ValueError("%s.case_id %r is not a hardware case id" % (where, case_id))
        if case_id in probes:
            raise ValueError("%s.case_id %r is duplicated" % (where, case_id))
        if entry.get("raw_status") not in {"BLOCKED", "NOT_RUN"}:
            raise ValueError("%s.raw_status must be BLOCKED or NOT_RUN" % where)
        probes[case_id] = entry
    return document, probes


def case_from_probe(case_id, raw_status, entry, warnings):
    """A33 normalization for a non-terminal case; invalid probes keep raw status."""
    if entry is None:
        return {"status": raw_status, "detail": "case is absent from the deferred-probe register"}
    probe = entry.get("deferred_probe")
    errors = probe_errors(probe, "%s.deferred_probe" % case_id)
    if errors:
        return {"status": raw_status, "detail": "; ".join(errors)}
    normalized = probe.get("raw_status", raw_status)
    if entry.get("raw_status") != raw_status:
        return {
            "status": raw_status,
            "detail": "register raw_status %r does not match the executed status %r"
            % (entry.get("raw_status"), raw_status),
        }
    return {
        "status": "DEFERRED",
        "raw_status": raw_status,
        "deferred_probe": probe,
        "detail": probe.get("detail", ""),
    }


def summarize(cases):
    """A33 overall status + rc (priority order is the contract)."""
    counts = {name: 0 for name in CASE_STATUSES}
    for case in cases:
        status = case.get("status")
        if status not in CASE_STATUSES:
            return None, 2, "unknown case status %r (A33)" % (status,)
        counts[status] += 1
    if not cases:
        return None, 2, "no smoke cases were requested (A33)"
    deferred = counts["DEFERRED"]
    deferred_cases = [case for case in cases if case.get("status") == "DEFERRED"]
    if deferred != len(deferred_cases):
        return None, 2, "counts.deferred != #DEFERRED cases (A33)"
    if counts["FAIL"] or counts["RESTORATION_FAILED"]:
        overall = "FAIL"
    elif counts["BLOCKED"]:
        overall = "BLOCKED"
    elif counts["NOT_RUN"]:
        overall = "NOT_RUN"
    elif deferred:
        overall = "DEFERRED"
    else:
        overall = "PASS"
    return overall, RC[overall], ""


def load_cases(path):
    document = json.loads(pathlib.Path(path).read_text(encoding="utf-8"))
    if isinstance(document, dict):
        document = document.get("cases", [])
    if not isinstance(document, list):
        raise ValueError("--results must be a JSON array or {cases: [...]}")
    return document


def execute_case(case_id, profile, capabilities):
    """Real case layer: capability probe, then the per-case driver when runnable."""
    required = CASE_CAPABILITIES.get(case_id)
    if required is None:
        return {"status": "NOT_RUN", "detail": "unknown hardware case id %r" % case_id}
    missing = [name for name in required if not capabilities.get(name)]
    if missing:
        return {
            "status": "BLOCKED",
            "raw_status": "BLOCKED",
            "missing_capabilities": missing,
            "detail": "capability probe missing: %s" % ", ".join(missing),
        }
    driver = os.path.join("tools", "deploy", "hardware_cases", "%s.sh" % case_id)
    if not os.path.isfile(driver):
        return {
            "status": "NOT_RUN",
            "raw_status": "NOT_RUN",
            "detail": "capability present but the case driver is missing: %s" % driver,
        }
    env = dict(os.environ)
    env["P21_SMOKE_PROFILE"] = profile
    proc = subprocess.run(["bash", driver], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, check=False, env=env)
    output = proc.stdout.decode("utf-8", "replace")
    if proc.returncode != 0:
        return {"status": "FAIL", "raw_status": "FAIL", "detail": output[-400:]}
    if "P21_CASE_RESTORATION=ok" not in output:
        return {"status": "RESTORATION_FAILED", "raw_status": "RESTORATION_FAILED", "detail": output[-400:]}
    return {"status": "PASS", "raw_status": "PASS", "detail": output[-400:]}


def normalize(raw_cases, capabilities, probes, warnings):
    cases = []
    for case in raw_cases:
        case_id = case.get("case_id")
        raw_status = case.get("raw_status", case.get("status"))
        if raw_status not in CASE_STATUSES:
            raise ValueError("unknown case status %r (A33)" % (raw_status,))
        normalized = {"case_id": case_id, "profile": case.get("profile"), "raw_status": raw_status}
        if raw_status in TERMINAL_STATUSES:
            normalized["status"] = raw_status
            # A33: a deferred probe never absorbs a terminal failure; the probe
            # is ignored and the ignored input is recorded as a warning.
            if case.get("deferred_probe") or (probes is not None and case_id in probes):
                warnings.append({"case_id": case_id, "code": "probe-on-terminal-failure"})
        elif raw_status in ("BLOCKED", "NOT_RUN") and probes is not None:
            merged = case_from_probe(case_id, raw_status, probes.get(case_id), warnings)
            normalized.update(merged)
        else:
            normalized["status"] = raw_status
            if case.get("missing_capabilities"):
                normalized["missing_capabilities"] = case["missing_capabilities"]
            if case.get("detail"):
                normalized["detail"] = case["detail"]
        cases.append(normalized)
    return cases


def build_report(profile, cases, overall):
    deferred_cases = [
        {"case_id": case["case_id"], "raw_status": case.get("raw_status"), "deferred_probe": case["deferred_probe"]}
        for case in cases
        if case.get("status") == "DEFERRED"
    ]
    counts = {name: 0 for name in sorted(CASE_STATUSES)}
    for case in cases:
        counts[case["status"]] += 1
    if counts["DEFERRED"] != len(deferred_cases):
        raise ValueError("counts.deferred != len(deferred_cases) (A33 invariant)")
    return {
        "schema": 1,
        "profile": profile,
        "overall": overall,
        "counts": counts,
        "deferred_cases": deferred_cases,
        "warnings": [],
        "cases": cases,
        "generated_at": datetime.datetime.now(datetime.timezone.utc)
        .replace(microsecond=0)
        .isoformat()
        .replace("+00:00", "Z"),
    }


def write_report(path, report):
    output = pathlib.Path(path)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def run_selftest():
    failures = 0
    tempdir = tempfile.mkdtemp(prefix=".smoke-selftest-")
    artifact = os.path.join(tempdir, "probe.log")
    with open(artifact, "wb") as handle:
        handle.write(b"npu-smi: command not found\n")
    digest = sha256_file(artifact)
    decision = "decisions/2026-11-16-defer-npu-image.md"
    good_probe = {
        "decision_id": decision,
        "decided_at": "2026-11-16T00:00:00Z",
        "probe_artifact": "artifact:%s@sha256:%s" % (artifact, digest),
        "rerun_predicate": "NPU 910B host: bash tools/deploy/p21_gate.sh --rerun-case standalone",
        "missing_capabilities": ["npu"],
        "detail": "npu-smi is absent",
        "owner": "p21",
    }

    def deliver(raw_statuses, probes=None, raw_case_extra=None):
        raw = []
        for index, status in enumerate(raw_statuses):
            case = {"case_id": "c%d" % index, "profile": "local", "status": status}
            if raw_case_extra and index in raw_case_extra:
                case.update(raw_case_extra[index])
            raw.append(case)
        warnings = []
        cases = normalize(raw, {}, probes, warnings)
        overall, rc, error = summarize(cases)
        return cases, overall, rc, error, warnings

    # A33 base sequence: PASS/DEFERRED/BLOCKED/NOT_RUN/FAIL/RF -> 0/0/3/3/1/1.
    base = [
        (["PASS"], "PASS", 0),
        (["DEFERRED"], "DEFERRED", 0),
        (["BLOCKED"], "BLOCKED", 3),
        (["NOT_RUN"], "NOT_RUN", 3),
        (["FAIL"], "FAIL", 1),
        (["RESTORATION_FAILED"], "FAIL", 1),
    ]
    for statuses, want_overall, want_rc in base:
        warnings = []
        raw = [{"case_id": "c0", "profile": "local", "status": statuses[0]}]
        cases = normalize(raw, {}, None, warnings)
        overall, rc, error = summarize(cases)
        if error:
            failures += 1
            print("[FAIL] selftest base %r: %s" % (statuses, error), file=sys.stderr)
        elif overall != want_overall or rc != want_rc:
            failures += 1
            print(
                "[FAIL] selftest base %r: overall=%s rc=%d want=%s/%d"
                % (statuses, overall, rc, want_overall, want_rc),
                file=sys.stderr,
            )
        else:
            print("[OK] selftest base %r overall=%s rc=%d" % (statuses, overall, rc))

    # Positive: BLOCKED + valid probe -> DEFERRED/0 and the counts invariant.
    probes = {"c0": {"case_id": "c0", "raw_status": "BLOCKED", "deferred_probe": good_probe}}
    cases, overall, rc, error, warnings = deliver(["BLOCKED"], probes)
    if error or overall != "DEFERRED" or rc != 0:
        failures += 1
        print("[FAIL] selftest 'blocked with probe -> deferred' got %s/%s/%r" % (overall, rc, error), file=sys.stderr)
    else:
        report = build_report("local", cases, overall)
        if report["counts"]["DEFERRED"] != len(report["deferred_cases"]):
            failures += 1
            print("[FAIL] selftest 'deferred counts invariant'", file=sys.stderr)
        else:
            print("[OK] selftest 'blocked with probe -> deferred' rc=0")

    # Negative 1: FAIL + probe must stay FAIL (probe ignored) with a warning.
    terminal_probe = dict(good_probe)
    probes = {"c0": {"case_id": "c0", "raw_status": "FAIL", "deferred_probe": terminal_probe}}
    cases, overall, rc, error, warnings = deliver(["FAIL"], probes)
    if error or overall != "FAIL" or rc != 1 or not any(
        item.get("case_id") == "c0" and item.get("code") == "probe-on-terminal-failure" for item in warnings
    ):
        failures += 1
        print("[FAIL] selftest 'fail with probe stays fail' got %s/%s/%r" % (overall, rc, error), file=sys.stderr)
    else:
        print("[OK] selftest 'fail with probe stays fail' rc=1 + warning")

    # Negative 2: BLOCKED without a register entry stays BLOCKED/3.
    cases, overall, rc, error, warnings = deliver(["BLOCKED"], {})
    if error or overall != "BLOCKED" or rc != 3:
        failures += 1
        print("[FAIL] selftest 'blocked without probe' got %s/%s/%r" % (overall, rc, error), file=sys.stderr)
    else:
        print("[OK] selftest 'blocked without probe' rc=3")

    # Negative 3: an unresolvable decision_id keeps BLOCKED/3.
    bad_probe = dict(good_probe, decision_id="decisions/does-not-exist.md")
    probes = {"c0": {"case_id": "c0", "raw_status": "BLOCKED", "deferred_probe": bad_probe}}
    cases, overall, rc, error, warnings = deliver(["BLOCKED"], probes)
    if error or overall != "BLOCKED" or rc != 3:
        failures += 1
        print("[FAIL] selftest 'unresolvable decision' got %s/%s/%r" % (overall, rc, error), file=sys.stderr)
    else:
        print("[OK] selftest 'unresolvable decision' rc=3")

    # Negative 4: an unknown status is a structural error (rc 2).
    overall, rc, error = summarize([{"case_id": "c0", "status": "ci"}])
    if error is None or rc != 2:
        failures += 1
        print("[FAIL] selftest 'unknown status' was not rejected", file=sys.stderr)
    else:
        print("[OK] selftest 'unknown status' rejected rc=2")

    shutil.rmtree(tempdir, ignore_errors=True)
    if failures:
        print("[FAIL] run_smoke_suite selftest: %d case(s) wrong" % failures, file=sys.stderr)
        return 1
    print("[OK] run_smoke_suite selftest: A33 six states (0/0/3/3/1/1) and 4 counterexamples")
    return 0


def main():
    parser = argparse.ArgumentParser(description="A33 six-state hardware smoke suite (rc 0/1/2/3)")
    parser.add_argument("--profile", default="local", help="local|gate (hardware gate profile)")
    parser.add_argument("--cases", default="", help="comma-separated case ids")
    parser.add_argument("--results", help="JSON case results (pre-executed cases)")
    parser.add_argument("--blocked-hardware", default="", help="read-only deferred-probe register")
    parser.add_argument("--out", default="out/smoke.json", help="write the case report here")
    parser.add_argument("--selftest", action="store_true", help="assert the A33 six-state mapping")
    args = parser.parse_args()

    if args.selftest:
        return run_selftest()
    if args.profile not in ("local", "gate"):
        print("[FAIL] --profile must be local or gate (A33: 'ci' is invalid)", file=sys.stderr)
        return 2

    probes = None
    if args.blocked_hardware:
        try:
            _, probes = load_register(args.blocked_hardware, args.profile)
        except ValueError as exc:
            print("[FAIL] %s" % exc, file=sys.stderr)
            return 2

    if args.results:
        try:
            raw_cases = load_cases(args.results)
        except (OSError, ValueError) as exc:
            print("[FAIL] cannot read --results: %s" % exc, file=sys.stderr)
            return 2
    else:
        names = [item.strip() for item in args.cases.split(",") if item.strip()]
        if not names:
            print("[FAIL] --cases is required without --results", file=sys.stderr)
            return 2
        capabilities = probe_capabilities()
        raw_cases = []
        for name in names:
            result = execute_case(name, args.profile, capabilities)
            result["case_id"] = name
            result["profile"] = args.profile
            raw_cases.append(result)

    warnings = []
    try:
        cases = normalize(raw_cases, probe_capabilities(), probes, warnings)
        overall, rc, error = summarize(cases)
        if error:
            raise ValueError(error)
        report = build_report(args.profile, cases, overall)
    except ValueError as exc:
        print("[FAIL] %s" % exc, file=sys.stderr)
        return 2
    report["warnings"] = warnings
    try:
        write_report(args.out, report)
    except OSError as exc:
        print("[FAIL] cannot write %s: %s" % (args.out, exc), file=sys.stderr)
        return 2
    print(
        "[%s] smoke suite overall=%s rc=%d deferred=%d -> %s"
        % ("OK" if rc == 0 else "NOT-PROVEN", overall, rc, len(report["deferred_cases"]), args.out)
    )
    return rc


if __name__ == "__main__":
    raise SystemExit(main())
PY

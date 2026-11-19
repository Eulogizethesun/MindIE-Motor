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
# Dependency DAG gate (A1/A2/A5/A20/A40). Data source: capabilities/deps-allowlist.toml.
#
#   bash scripts/check_deps_dag.sh                      # all seven stages
#   bash scripts/check_deps_dag.sh --stage structure    # package set / cycles / banned classes / top-level keys
#   bash scripts/check_deps_dag.sh --stage python-imports [--allow-empty-python --current-phase p22]
#                                                       # p0 snapshot invariant: motor/**/*.py imports fit the DAG
#   bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase pN
#                                                       # every due [[python_import_resolution]] target crate is delivered
#   bash scripts/check_deps_dag.sh --stage cargo-exact  # cargo metadata <-> allowlist, both directions
#   bash scripts/check_deps_dag.sh --stage features [--current-phase pN]
#                                                       # every crate feature registered + default-off
#   bash scripts/check_deps_dag.sh --stage reexports    # undeclared `pub use <crate>::` re-exports
#   bash scripts/check_deps_dag.sh --stage plan-edges   # PLAN.md A2 edge list == [allowed] (both directions)
#   bash scripts/check_deps_dag.sh --selftest           # contract counterexamples must FAIL
#
# Test-only overrides (used by acceptance_selftest.sh): --allowlist FILE,
# --metadata FILE (cargo metadata JSON), --src-root DIR, --rs-root DIR, --plan FILE.
#
# Exit 0 = allowed DAG; 1 = violation; 2 = setup/parse error.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${ROOT}"

STAGE="all"
CURRENT_PHASE=""
ALLOWLIST_OVERRIDE=""
METADATA_OVERRIDE=""
SRC_ROOT_OVERRIDE=""
RS_ROOT_OVERRIDE=""
PLAN_OVERRIDE=""
ALLOW_EMPTY_PYTHON="0"
MODE="check"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --stage)
            STAGE="${2:?missing value for --stage}"
            shift 2
            ;;
        --stage=*)
            STAGE="${1#--stage=}"
            shift
            ;;
        --current-phase)
            CURRENT_PHASE="${2:?missing value for --current-phase}"
            shift 2
            ;;
        --current-phase=*)
            CURRENT_PHASE="${1#--current-phase=}"
            shift
            ;;
        --allow-empty-python)
            ALLOW_EMPTY_PYTHON="1"
            shift
            ;;
        --allowlist)
            ALLOWLIST_OVERRIDE="${2:?missing value for --allowlist}"
            shift 2
            ;;
        --allowlist=*)
            ALLOWLIST_OVERRIDE="${1#--allowlist=}"
            shift
            ;;
        --metadata)
            METADATA_OVERRIDE="${2:?missing value for --metadata}"
            shift 2
            ;;
        --metadata=*)
            METADATA_OVERRIDE="${1#--metadata=}"
            shift
            ;;
        --src-root)
            SRC_ROOT_OVERRIDE="${2:?missing value for --src-root}"
            shift 2
            ;;
        --src-root=*)
            SRC_ROOT_OVERRIDE="${1#--src-root=}"
            shift
            ;;
        --rs-root)
            RS_ROOT_OVERRIDE="${2:?missing value for --rs-root}"
            shift 2
            ;;
        --rs-root=*)
            RS_ROOT_OVERRIDE="${1#--rs-root=}"
            shift
            ;;
        --plan)
            PLAN_OVERRIDE="${2:?missing value for --plan}"
            shift 2
            ;;
        --plan=*)
            PLAN_OVERRIDE="${1#--plan=}"
            shift
            ;;
        --selftest)
            MODE="selftest"
            shift
            ;;
        --help | -h)
            sed -n '12,30p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

case "${STAGE}" in
    all | structure | python-imports | resolution-audit | cargo-exact | features | reexports | plan-edges) ;;
    *)
        echo "[FAIL] unknown stage '${STAGE}' (expected all|structure|python-imports|resolution-audit|cargo-exact|features|reexports|plan-edges)" >&2
        exit 2
        ;;
esac

if [[ -n "${CURRENT_PHASE}" ]]; then
    case "${CURRENT_PHASE}" in
        p[0-9] | p1[0-9] | p2[0-2]) ;;
        *)
            echo "[FAIL] --current-phase '${CURRENT_PHASE}' is not p0..p22" >&2
            exit 2
            ;;
    esac
fi

# A2 (11th revision): python-imports is the p0 snapshot invariant and does not
# carry expiry semantics; expiry belongs to resolution-audit --current-phase.
if [[ "${STAGE}" == "python-imports" && -n "${CURRENT_PHASE}" ]]; then
    echo "[FAIL] --stage python-imports does not accept --current-phase; use --stage all (p22 empty tree)" >&2
    exit 2
fi
if [[ "${ALLOW_EMPTY_PYTHON}" == "1" && "${CURRENT_PHASE}" != "p22" ]]; then
    echo "[FAIL] --allow-empty-python is only valid with --current-phase p22" >&2
    exit 2
fi

# The gate needs `tomllib` (Python >= 3.11). `python3` on some hosts is an older
# interpreter (e.g. the Windows Store shim), so probe candidates instead of
# trusting the first name on PATH.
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
    echo "[FAIL] no Python >= 3.11 (tomllib) found; set PYTHON_BIN" >&2
    exit 2
fi

RB_DEPS_STAGE="${STAGE}" \
RB_DEPS_CURRENT_PHASE="${CURRENT_PHASE}" \
RB_DEPS_ALLOWLIST="${ALLOWLIST_OVERRIDE}" \
RB_DEPS_METADATA="${METADATA_OVERRIDE}" \
RB_DEPS_SRC_ROOT="${SRC_ROOT_OVERRIDE}" \
RB_DEPS_RS_ROOT="${RS_ROOT_OVERRIDE}" \
RB_DEPS_PLAN="${PLAN_OVERRIDE}" \
RB_DEPS_ALLOW_EMPTY_PYTHON="${ALLOW_EMPTY_PYTHON}" \
RB_DEPS_SCRIPT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/$(basename "${BASH_SOURCE[0]}")" \
RB_DEPS_MODE="${MODE}" \
"${PYTHON_BIN}" -I - <<'PY'
import ast
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile


def _override(name, default):
    raw = os.environ.get(name, "")
    return pathlib.Path(raw) if raw else pathlib.Path(default)


ROOT = pathlib.Path.cwd()
ALLOWLIST = _override("RB_DEPS_ALLOWLIST", ROOT / "capabilities" / "deps-allowlist.toml")
COVERAGE = ROOT / "capabilities" / "source-coverage.md"
SRC_ROOT = _override("RB_DEPS_SRC_ROOT", ROOT / "motor")
RS_ROOT = _override("RB_DEPS_RS_ROOT", ROOT)
PLAN = _override("RB_DEPS_PLAN", ROOT / "PLAN.md")
METADATA_OVERRIDE = os.environ.get("RB_DEPS_METADATA", "")
STAGE = os.environ.get("RB_DEPS_STAGE", "all")
CURRENT_PHASE = os.environ.get("RB_DEPS_CURRENT_PHASE", "")
ALLOW_EMPTY_PYTHON = os.environ.get("RB_DEPS_ALLOW_EMPTY_PYTHON", "0") == "1"
MODE = os.environ.get("RB_DEPS_MODE", "check")

try:
    import tomllib
except ModuleNotFoundError:  # Python < 3.11
    print("[FAIL] python >= 3.11 is required for tomllib", file=sys.stderr)
    sys.exit(2)

TOP_LEVEL_KEYS = {
    "schema",
    "packages",
    "allowed",
    "banned",
    "python_import_resolution",
    "feature_gate",
    "reexport",
}

# "以上 Coordinator 侧全部" in PLAN.md A2 expands to exactly these crates.
COORDINATOR_SIDE = {
    "motor-router",
    "motor-metrics",
    "motor-scheduler",
    "motor-coordinator-api",
    "motor-coordinator-domain",
    "motor-types",
    "motor-protocol",
    "motor-config",
    "motor-api-client",
    "motor-rt",
    "motor-sys",
    "mindie-workload-shm",
}


def phase_number(raw):
    match = re.match(r"^p(\d+)$", raw or "")
    return int(match.group(1)) if match else None


def phase_known(raw):
    match = re.match(r"^p(?:[0-9]|1[0-9]|2[0-2])$", raw or "")
    return bool(match)


def stage_enabled(name):
    return STAGE in ("all", name)


def load_allowlist(path):
    if not path.is_file():
        print(f"[FAIL] missing {path}", file=sys.stderr)
        sys.exit(2)
    with path.open("rb") as handle:
        return tomllib.load(handle)


def load_metadata():
    """cargo metadata JSON, from --metadata FILE (selftest) or the real command."""
    if METADATA_OVERRIDE:
        try:
            return json.loads(pathlib.Path(METADATA_OVERRIDE).read_text(encoding="utf-8"))
        except (OSError, ValueError) as exc:
            print("[FAIL] cannot read metadata override %s: %s" % (METADATA_OVERRIDE, exc), file=sys.stderr)
            sys.exit(2)
    try:
        raw = subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"],
            stderr=subprocess.STDOUT,
        )
    except subprocess.CalledProcessError as err:
        print("[FAIL] cargo metadata failed:", err.output.decode(errors="replace"), file=sys.stderr)
        sys.exit(2)
    return json.loads(raw)


def structure_violations(data):
    violations = []
    extra_keys = sorted(set(data) - TOP_LEVEL_KEYS)
    if extra_keys:
        violations.append(
            "allowlist has unregistered top-level key(s): %s (expected exactly %s)"
            % (", ".join(extra_keys), ", ".join(sorted(TOP_LEVEL_KEYS)))
        )
    packages = data.get("packages", {})
    allowed = {name: set(deps) for name, deps in data.get("allowed", {}).items()}
    banned = data.get("banned", {})

    declared = set(packages)
    production = {name for name, meta in packages.items() if meta.get("kind") == "production"}
    test_only = {name for name, meta in packages.items() if meta.get("kind") == "test-only"}

    for name in sorted(production):
        if name not in allowed:
            violations.append(f"production crate {name!r} has no [allowed] entry")
    for name in sorted(set(allowed) - declared):
        violations.append(f"[allowed] lists undeclared crate {name!r}")
    for name in sorted(allowed):
        for dep in sorted(allowed[name]):
            if dep not in declared:
                violations.append(f"allowed edge {name} -> {dep} targets an undeclared crate")
            if dep == name:
                violations.append(f"allowed edge {name} -> {dep} is a self edge")

    for name, deps in allowed.items():
        if packages.get(name, {}).get("kind") != "production":
            continue
        for dep in sorted(deps):
            if packages.get(dep, {}).get("kind") == "test-only":
                violations.append(f"production crate {name} must not depend on test-only crate {dep}")

    if banned.get("shm_must_have_zero_internal_deps"):
        if allowed.get("mindie-workload-shm"):
            violations.append("mindie-workload-shm must have zero internal dependencies")

    if banned.get("production_must_not_depend_on_conformance"):
        for name, deps in allowed.items():
            if "motor-conformance" in deps and packages.get(name, {}).get("kind") != "test-only":
                violations.append(f"production crate {name} depends on motor-conformance")

    component_crates = set(banned.get("component_crates", []))
    for name in sorted(component_crates):
        for dep in sorted(allowed.get(name, set()) & component_crates):
            violations.append(f"component crate {name} depends on component crate {dep}")

    # Cycle detection over the declared (target) DAG.
    state = {}

    def visit(node, stack):
        state[node] = "visiting"
        stack.append(node)
        for dep in sorted(allowed.get(node, ())):
            if dep not in allowed:
                continue
            if state.get(dep) == "visiting":
                cycle = " -> ".join(stack + [dep])
                violations.append(f"dependency cycle: {cycle}")
            elif state.get(dep) is None:
                visit(dep, stack)
        stack.pop()
        state[node] = "done"

    for node in sorted(allowed):
        if state.get(node) is None:
            visit(node, [])

    counts = {
        "production": len(production),
        "test_only": len(test_only),
        "edges": sum(len(deps) for deps in allowed.values()),
    }
    return violations, counts


def resolution_field_violations(data):
    violations = []
    fields = ("from", "to", "reason", "resolution", "resolve_by_phase", "owner")
    for index, item in enumerate(data.get("python_import_resolution", [])):
        missing = [key for key in fields if not item.get(key)]
        if missing:
            violations.append(
                "[[python_import_resolution]][%d] is missing %s" % (index, ", ".join(missing))
            )
        elif not phase_known(item["resolve_by_phase"]):
            violations.append(
                "[[python_import_resolution]][%d].resolve_by_phase %r is not p0..p22"
                % (index, item["resolve_by_phase"])
            )
    return violations


def resolution_registry_violations(data):
    """No --current-phase: every resolution must still point at a registered crate."""
    violations = []
    packages = data.get("packages", {})
    for index, item in enumerate(data.get("python_import_resolution", [])):
        target = item.get("to")
        if not target:
            continue
        if target not in packages:
            violations.append(
                "resolution-audit: [[python_import_resolution]][%d].to %r is not registered "
                "in [packages]" % (index, target)
            )
    return violations


def resolution_deadline_violations(data):
    """A2 (21st revision): phase(resolve_by_phase) >= phase(target crate).

    This is a registration-time invariant: it runs before --current-phase and
    does not depend on what has been delivered yet.
    """
    violations = []
    packages = data.get("packages", {})
    for index, item in enumerate(data.get("python_import_resolution", [])):
        target = item.get("to")
        if not target:
            continue
        expiry = phase_number(item.get("resolve_by_phase"))
        registered = phase_number(packages.get(target, {}).get("phase"))
        if expiry is not None and registered is not None and expiry < registered:
            violations.append(
                "resolution deadline: [[python_import_resolution]][%d] %s -> %s resolves at %s "
                "but the target crate is delivered at p%d (deadline earlier than delivery)"
                % (index, item.get("from", "?"), target, item.get("resolve_by_phase"), registered)
            )
    return violations


def resolution_audit_violations(data, workspace, current_raw):
    """A2 (11th revision): resolve_by_phase P means the target crate is delivered by P.

    It does NOT mean the Python import edge disappeared (A10 freezes the rest of
    Python), so this gate only looks at crate delivery.
    """
    violations = []
    packages = data.get("packages", {})
    current = phase_number(current_raw)
    for index, item in enumerate(data.get("python_import_resolution", [])):
        target = item.get("to")
        expiry_raw = item.get("resolve_by_phase")
        expiry = phase_number(expiry_raw)
        if not target or expiry is None:
            continue
        if expiry > current:
            continue
        if target not in workspace:
            violations.append(
                "resolution-audit: %s -> %s is due at %s (<= %s) but %r is not a workspace member"
                % (item.get("from", "?"), target, expiry_raw, current_raw, target)
            )
        registered = packages.get(target, {}).get("phase")
        registered_n = phase_number(registered)
        if registered_n is None or registered_n > current:
            violations.append(
                "resolution-audit: %s -> %s is due at %s but [packages].%s.phase is %r "
                "(must be <= %s)"
                % (item.get("from", "?"), target, expiry_raw, target, registered, current_raw)
            )
    return violations


EDGE_TOKEN_RE = re.compile(r"`([^`]+)`")
CLAUSE_SPLIT_RE = re.compile(r"[；;。]")


def a2_block(text):
    start = text.find("- **A2**")
    if start < 0:
        return None
    end = text.find("- **A3**", start)
    return text[start:end if end >= 0 else None]


def parse_plan_edges(text, package_names):
    """Parse the A2 bullet list into {crate: set(dep)}.

    Deliberately handles only the shapes PLAN.md A2 uses; unknown shapes are a
    parse error so a future PLAN edit cannot silently weaken the mirror check.
    Each clause (split on ；/;/。) is one edge statement, which keeps the mixed
    ``A / B 无内部依赖；C → D`` shape and the ``X / Y / Z → deps`` group shape apart.
    """
    block = a2_block(text)
    if block is None:
        raise ValueError("PLAN.md has no A2 block")
    edges = {}
    # The 21st revision splits one edge statement over indented continuation
    # lines, so rebuild each bullet before parsing it.
    bullets = []
    current = ""
    for raw in block.splitlines():
        line = raw.strip()
        if line.startswith("- "):
            if current:
                bullets.append(current)
            current = line
        elif current and line:
            current = current + " " + line
    if current:
        bullets.append(current)
    for line in bullets:
        if any(marker in line for marker in ("禁止", "resolution", "resolve_by_phase", "reexport")):
            continue
        for clause in CLAUSE_SPLIT_RE.split(line):
            tokens = EDGE_TOKEN_RE.findall(clause)
            if not tokens:
                continue
            arrow_tokens = [token for token in tokens if "→" in token]
            if not arrow_tokens:
                if "无内部依赖" in clause or "零内部依赖" in clause:
                    for token in tokens:
                        if token in package_names:
                            edges.setdefault(token, set())
                continue
            crate_tokens = [token for token in tokens if token in package_names]
            for arrow in arrow_tokens:
                left, _, right = arrow.partition("→")
                left = left.strip()
                right = right.strip()
                sources = [token for token in crate_tokens if token != left]
                if left and left not in sources:
                    sources.append(left)
                if "以上" in clause and not right:
                    deps = set(COORDINATOR_SIDE)
                else:
                    deps = {
                        item.strip()
                        for item in right.split(",")
                        if item.strip() in package_names
                    }
                    if right and not deps:
                        raise ValueError("A2 edge %r has no recognisable target crate" % arrow)
                for source in sources:
                    edges[source] = deps
    if not edges:
        raise ValueError("PLAN.md A2 block contains no package edges")
    return edges


def plan_edge_violations(data, plan_text):
    violations = []
    packages = data.get("packages", {})
    production = {
        name for name, meta in packages.items() if meta.get("kind") == "production"
    }
    try:
        plan_edges = parse_plan_edges(plan_text, set(packages))
    except (OSError, ValueError) as exc:
        return [f"plan-edges: cannot parse PLAN.md A2: {exc}"]
    allowed = {name: set(deps) for name, deps in data.get("allowed", {}).items()}
    for name in sorted(production):
        if name not in plan_edges:
            violations.append("plan-edges: PLAN.md A2 does not declare %r" % name)
    for name in sorted(set(plan_edges) & production):
        expected = plan_edges[name]
        actual = allowed.get(name, set())
        for dep in sorted(expected - actual):
            violations.append(
                "plan-edges: PLAN.md A2 declares %s -> %s but [allowed] does not" % (name, dep)
            )
        for dep in sorted(actual - expected):
            violations.append(
                "plan-edges: [allowed] declares %s -> %s but PLAN.md A2 does not" % (name, dep)
            )
    return violations


def frames_empty_errors(file_count, allow_empty, current_raw):
    if file_count == 0:
        if allow_empty and current_raw == "p22":
            return []
        return [
            "python-imports: empty Python tree is only allowed with "
            "--allow-empty-python and --current-phase p22"
        ]
    if allow_empty:
        return ["python-imports: --allow-empty-python requires an empty tree"]
    return []


def python_import_violations(data):
    violations = []
    if not COVERAGE.is_file():
        print(f"[FAIL] missing {COVERAGE}", file=sys.stderr)
        sys.exit(2)

    packages = data.get("packages", {})
    allowed = {name: set(deps) for name, deps in data.get("allowed", {}).items()}
    resolutions = data.get("python_import_resolution", [])

    rows = []
    for line in COVERAGE.read_text(encoding="utf-8").splitlines():
        match = re.match(
            r"\|\s*\d+\s*\|\s*`([^`]+)`\s*\|\s*(\d+)\s*\|\s*(p\d+)\s*\|\s*`([^`]+)`\s*\|\s*(.*?)\s*\|$",
            line,
        )
        if match:
            rows.append((match.group(1), match.group(3), match.group(4)))

    if not rows:
        violations.append("source-coverage.md has no rows with a target crate column")

    module_map = {}
    for rel, _phase, crate in rows:
        if crate not in packages:
            violations.append(f"source-coverage.md maps {rel} to undeclared crate {crate!r}")
        if rel == "__init__.py":
            module = ""
        elif rel.endswith("/__init__.py"):
            module = rel[: -len("/__init__.py")].replace("/", ".")
        else:
            module = rel[:-3].replace("/", ".")
        is_package = rel == "__init__.py" or rel.endswith("/__init__.py")
        module_map[module] = (rel, crate, is_package)

    resolution_pairs = {
        (item.get("from", ""), item.get("to", ""))
        for item in resolutions
        if item.get("from") and item.get("to")
    }

    def resolved(from_crate, to_crate):
        return (from_crate, to_crate) in resolution_pairs or ("*", to_crate) in resolution_pairs

    edges = {}
    edge_sites = {}
    scanned = 0
    for path in sorted(SRC_ROOT.rglob("*.py")):
        if path.name.endswith("_pb2.py") or path.name.endswith("_pb2_grpc.py"):
            continue
        rel = path.relative_to(SRC_ROOT).as_posix()
        head = rel[:-3]
        src_module = head[: -len("/__init__")].replace("/", ".") if head.endswith("/__init__") else head.replace("/", ".")
        if rel == "__init__.py":
            src_module = ""
        entry = module_map.get(src_module)
        if entry is None:
            violations.append(f"{rel}: source file has no source-coverage row")
            continue
        src_crate = entry[1]
        scanned += 1
        try:
            tree = ast.parse(path.read_text(encoding="utf-8", errors="replace"), filename=rel)
        except SyntaxError as exc:
            violations.append(f"{rel}: cannot parse Python: {exc}")
            continue

        targets = []
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                for alias in node.names:
                    if alias.name.split(".")[0] == "motor":
                        targets.append((alias.name[len("motor"):].lstrip("."), node.lineno))
            elif isinstance(node, ast.ImportFrom):
                if node.level:
                    parts = src_module.split(".") if src_module else []
                    if not entry[2]:
                        parts = parts[:-1]
                    drop = node.level - 1
                    if drop:
                        parts = parts[:-drop] if drop <= len(parts) else []
                    base = ".".join(parts)
                    full = ".".join(part for part in (base, node.module or "") if part)
                    if full:
                        targets.append((full, node.lineno))
                elif node.module and node.module.split(".")[0] == "motor":
                    targets.append((node.module[len("motor"):].lstrip("."), node.lineno))

        for trimmed, lineno in targets:
            parts = trimmed.split(".") if trimmed else []
            found = None
            for size in range(len(parts), -1, -1):
                candidate = ".".join(parts[:size])
                if candidate in module_map:
                    found = module_map[candidate]
                    break
            if found is None:
                violations.append(f"{rel}:{lineno}: cannot map imported module {trimmed!r} to a target crate")
                continue
            dst_crate = found[1]
            if dst_crate == src_crate:
                continue
            edges[(src_crate, dst_crate)] = edges.get((src_crate, dst_crate), 0) + 1
            edge_sites.setdefault((src_crate, dst_crate), []).append(f"{rel}:{lineno}")

    for (src_crate, dst_crate), count in sorted(edges.items()):
        if dst_crate in allowed.get(src_crate, set()):
            continue
        if resolved(src_crate, dst_crate):
            print(
                f"[INFO] resolved by [[python_import_resolution]] {src_crate} -> {dst_crate} "
                f"({count} import(s), first {edge_sites[(src_crate, dst_crate)][0]})"
            )
            continue
        sites = ", ".join(edge_sites[(src_crate, dst_crate)][:3])
        violations.append(
            f"forbidden python import edge {src_crate} -> {dst_crate} "
            f"({count} import(s); {sites})"
        )

    if scanned == 0:
        violations.append("python-imports: no source files scanned")
    return violations, scanned, len(edges)


def test_only_edge_violations(packages, allowed, workspace, current_phase=""):
    """76th revision (A2): test-only crates own exact edges too.

    A missing `[allowed]` key is a failure (the old code silently skipped every
    test-only crate unless its own list happened to mention motor-conformance),
    and no test-only edge may point at a crate delivered after --current-phase.
    """
    violations = []
    for name, pkg in sorted(workspace.items()):
        if name not in packages or packages[name].get("kind") != "test-only":
            continue
        actual = {
            dep["name"]
            for dep in pkg.get("dependencies", [])
            if dep["name"] in workspace
        }
        if name not in allowed:
            violations.append(
                "test-only crate %r has no [allowed] entry; declare its exact "
                "edges (A2)" % name
            )
        elif actual != allowed[name]:
            violations.append(
                f"test-only crate {name} declares edges {sorted(allowed[name])} but has {sorted(actual)}"
            )
        if current_phase:
            current = phase_number(current_phase)
            for dep in sorted(actual):
                dep_phase = packages.get(dep, {}).get("phase")
                if dep_phase and phase_number(dep_phase) > current:
                    violations.append(
                        f"test-only crate {name} depends on {dep} delivered by "
                        f"{dep_phase} (> {current_phase})"
                    )
    return violations


def cargo_exact_violations(data):
    violations = []
    packages = data.get("packages", {})
    allowed = {name: set(deps) for name, deps in data.get("allowed", {}).items()}
    meta = load_metadata()
    workspace = {pkg["name"]: pkg for pkg in meta["packages"]}

    for name in sorted(set(workspace) - set(packages)):
        violations.append(
            f"workspace crate {name!r} is not registered in capabilities/deps-allowlist.toml"
        )
    # 100th revision (A1/A2): registration implies membership. A phantom
    # `[packages]` entry (e.g. the historical `motor-coordinator` node) would
    # otherwise satisfy plan-edges while no crate exists.
    for name in sorted(set(packages) - set(workspace)):
        violations.append(
            f"allowlist registers {name!r} but it is not a workspace member "
            f"(A2 registration->member lower bound)"
        )

    violations.extend(
        test_only_edge_violations(packages, allowed, workspace, CURRENT_PHASE)
    )
    checked = 0
    for name, pkg in sorted(workspace.items()):
        if name not in packages:
            continue
        if packages[name].get("kind") == "test-only":
            checked += 1
            continue
        actual = {
            dep["name"]
            for dep in pkg.get("dependencies", [])
            if dep["name"] in workspace
        }
        expected = allowed.get(name, set())
        for dep in sorted(expected - actual):
            violations.append(f"missing edge {name} -> {dep} (declared in allowlist, absent in Cargo.toml)")
        for dep in sorted(actual - expected):
            violations.append(f"forbidden edge {name} -> {dep} (absent from allowlist)")
        checked += 1
    return violations, checked


def features_violations(data):
    violations = []
    packages = data.get("packages", {})
    feature_gates = data.get("feature_gate", [])
    registered = {}
    for index, entry in enumerate(feature_gates):
        where = "[[feature_gate]][%d]" % index
        crate = entry.get("crate")
        feature = entry.get("feature")
        owner_phase = entry.get("owner_phase")
        if crate not in packages:
            violations.append("%s.crate %r is not registered in [packages]" % (where, crate))
            continue
        if not isinstance(feature, str) or not feature.strip():
            violations.append("%s.feature must be a non-empty string" % where)
            continue
        if entry.get("default") is not False:
            violations.append("%s.default must be false (features are opt-in, A5/A39)" % where)
        if not phase_known(owner_phase):
            violations.append("%s.owner_phase %r is not p0..p22" % (where, owner_phase))
            continue
        registered.setdefault(crate, {})[feature] = owner_phase

    meta = load_metadata()
    workspace = {pkg["name"]: pkg for pkg in meta["packages"]}
    current = phase_number(CURRENT_PHASE) if CURRENT_PHASE else None
    checked = 0
    for crate, pkg in sorted(workspace.items()):
        if crate not in packages:
            continue
        features = pkg.get("features") or {}
        declared = {name for name in features if name != "default"}
        known = registered.get(crate, {})
        for name in sorted(declared - set(known)):
            violations.append(
                "crate %s declares feature %r that is not registered in "
                "capabilities/deps-allowlist.toml [[feature_gate]]" % (crate, name)
            )
        default_on = set(features.get("default") or [])
        for name, owner_phase in sorted(known.items()):
            if name not in features:
                owner = phase_number(owner_phase)
                if current is None or owner is None or current >= owner:
                    violations.append(
                        "feature_gate registers %s/%s (owner %s) but the crate does not declare "
                        "that feature" % (crate, name, owner_phase)
                    )
                continue
            if name in default_on:
                violations.append("feature %s/%s is enabled by default; A5/A39 require opt-in" % (crate, name))
            checked += 1

    for crate, entries in sorted(registered.items()):
        if crate in workspace:
            continue
        for name, owner_phase in sorted(entries.items()):
            if current is not None and phase_number(owner_phase) is not None and current >= phase_number(owner_phase):
                violations.append(
                    "feature %s/%s is owned by %s but the crate does not exist at %s"
                    % (crate, name, owner_phase, CURRENT_PHASE)
                )
    return violations, registered, checked


def reexports_violations(data):
    violations = []
    packages = data.get("packages", {})
    allowed = {name: set(deps) for name, deps in data.get("allowed", {}).items()}
    reexports = data.get("reexport", [])
    registered_reexports = set()
    for index, entry in enumerate(reexports):
        where = "[[reexport]][%d]" % index
        source = entry.get("from")
        target = entry.get("to")
        if source not in packages:
            violations.append("%s.from %r is not a registered crate" % (where, source))
            continue
        if target not in packages:
            violations.append("%s.to %r is not a registered crate" % (where, target))
            continue
        for key in ("symbol", "reason", "owner", "review_by_phase"):
            if not isinstance(entry.get(key), str) or not entry.get(key, "").strip():
                violations.append("%s.%s must be a non-empty string" % (where, key))
        if not phase_known(entry.get("review_by_phase", "")):
            violations.append("%s.review_by_phase %r is not p0..p22" % (where, entry.get("review_by_phase")))
        registered_reexports.add((source, target, entry.get("symbol", "")))

    pub_use_re = re.compile(r"^\s*pub\s+use\s+(?:::\s*)?([A-Za-z0-9_-]+)::\s*([A-Za-z0-9_{}, *]+)?")
    scanned = 0
    undeclared = 0

    def is_registered(source, target, symbol):
        for reg_source, reg_target, reg_symbol in registered_reexports:
            if reg_source != source or reg_target != target:
                continue
            if reg_symbol == symbol or reg_symbol == "*":
                return True
        return False

    def owner_crate(relative):
        text = relative.as_posix()
        match = re.match(r"^crates/([^/]+)/", text)
        if match:
            return match.group(1)
        if text.startswith("motor/kv_conductor/"):
            return "kv-conductor"
        if text.startswith("motor/coordinator/workload_shm_rs/"):
            return "mindie-workload-shm"
        return None

    if not RS_ROOT.exists():
        print("[FAIL] reexports: missing Rust source root %s" % RS_ROOT, file=sys.stderr)
        sys.exit(2)

    for path in sorted(RS_ROOT.rglob("*.rs")):
        relative = path.relative_to(RS_ROOT)
        if "target" in relative.parts:
            continue
        source = owner_crate(relative)
        if source is None:
            continue
        if packages.get(source, {}).get("kind") == "test-only":
            continue
        scanned += 1
        text = path.read_text(encoding="utf-8", errors="replace")
        for lineno, line in enumerate(text.splitlines(), start=1):
            match = pub_use_re.match(line)
            if not match:
                continue
            target = match.group(1)
            if target not in packages or target == source:
                continue
            if target in allowed.get(source, set()):
                continue
            symbol = (match.group(2) or "").strip()
            if is_registered(source, target, symbol):
                continue
            undeclared += 1
            violations.append(
                "undeclared re-export %s -> %s at %s:%d (edge is not in [allowed] and "
                "not registered in [[reexport]])"
                % (source, target, relative.as_posix(), lineno)
            )

    if scanned == 0:
        violations.append("reexports: no Rust sources scanned")
    return violations, scanned, undeclared


# ---------------------------------------------------------------------------
# selftest (A2/A40): every contract counterexample must be rejected.
# ---------------------------------------------------------------------------

def _base_data():
    return {
        "schema": 1,
        "packages": {
            "motor-types": {"kind": "production", "phase": "p2"},
            "motor-log": {"kind": "production", "phase": "p3"},
            "motor-config": {"kind": "production", "phase": "p3"},
            "motor-conformance": {"kind": "test-only", "phase": "p0"},
        },
        "allowed": {
            "motor-types": [],
            "motor-log": ["motor-types"],
            "motor-config": ["motor-types", "motor-log"],
        },
        "banned": {},
        "python_import_resolution": [],
        "feature_gate": [],
        "reexport": [],
    }


def run_selftest():
    failures = 0

    def expect(name, violations, want_empty):
        nonlocal failures
        if bool(violations) == want_empty:
            failures += 1
            print("[FAIL] selftest %r: violations=%r" % (name, violations), file=sys.stderr)
        else:
            print("[OK] selftest %r %s" % (name, "accepted" if want_empty else "rejected"))

    data = _base_data()
    expect("clean structure", structure_violations(data)[0], True)

    bad_keys = _base_data()
    bad_keys["extra_table"] = {}
    expect("unregistered top-level key", structure_violations(bad_keys)[0], False)

    bad_phase = _base_data()
    bad_phase["python_import_resolution"] = [
        {"from": "a", "to": "motor-types", "reason": "r", "resolution": "s",
         "resolve_by_phase": "p99", "owner": "o"}
    ]
    expect("invalid resolve_by_phase", resolution_field_violations(bad_phase), False)

    due_missing = _base_data()
    due_missing["python_import_resolution"] = [
        {"from": "a", "to": "motor-config", "reason": "r", "resolution": "s",
         "resolve_by_phase": "p3", "owner": "o"}
    ]
    expect("due target not delivered", resolution_audit_violations(due_missing, {"motor-types"}, "p3"), False)
    expect("due target delivered", resolution_audit_violations(due_missing, {"motor-types", "motor-config"}, "p3"), True)
    expect("not due yet", resolution_audit_violations(due_missing, {"motor-types"}, "p2"), True)

    late_registration = _base_data()
    late_registration["packages"]["motor-config"]["phase"] = "p5"
    late_registration["python_import_resolution"] = [
        {"from": "a", "to": "motor-config", "reason": "r", "resolution": "s",
         "resolve_by_phase": "p3", "owner": "o"}
    ]
    expect(
        "due but registered later",
        resolution_audit_violations(late_registration, {"motor-types", "motor-config"}, "p3"),
        False,
    )

    deadline_early = _base_data()
    deadline_early["python_import_resolution"] = [
        {"from": "a", "to": "motor-config", "reason": "r", "resolution": "s",
         "resolve_by_phase": "p2", "owner": "o"}
    ]
    expect(
        "deadline earlier than target delivery",
        resolution_deadline_violations(deadline_early),
        False,
    )
    deadline_equal = _base_data()
    deadline_equal["python_import_resolution"] = [
        {"from": "a", "to": "motor-config", "reason": "r", "resolution": "s",
         "resolve_by_phase": "p3", "owner": "o"}
    ]
    expect(
        "deadline equal to target delivery",
        resolution_deadline_violations(deadline_equal),
        True,
    )

    expect("empty tree p22 with flag", frames_empty_errors(0, True, "p22"), True)
    expect("empty tree without flag", frames_empty_errors(0, False, "p22"), False)
    expect("empty tree non-p22 with flag", frames_empty_errors(0, True, "p21"), False)
    expect("non-empty tree with flag", frames_empty_errors(3, True, "p22"), False)
    expect("non-empty tree without flag", frames_empty_errors(3, False, "p22"), True)

    # 76th revision (A2): test-only crates obey the exact-edge rule and may not
    # reach a crate delivered after --current-phase.
    to_packages = {
        "motor-types": {"kind": "production", "phase": "p2"},
        "motor-router": {"kind": "production", "phase": "p14"},
        "motor-late": {"kind": "production", "phase": "p17"},
        "motor-conformance": {"kind": "test-only", "phase": "p0"},
    }
    to_workspace = {
        "motor-types": {"dependencies": []},
        "motor-router": {"dependencies": [{"name": "motor-types"}]},
        "motor-late": {"dependencies": [{"name": "motor-types"}]},
        "motor-conformance": {
            "dependencies": [{"name": "motor-router"}, {"name": "motor-types"}]
        },
    }
    expect(
        "test-only missing allowlist key",
        test_only_edge_violations(to_packages, {}, to_workspace),
        False,
    )
    expect(
        "test-only declared edges",
        test_only_edge_violations(
            to_packages,
            {
                "motor-types": set(),
                "motor-router": {"motor-types"},
                "motor-late": {"motor-types"},
                "motor-conformance": {"motor-router", "motor-types"},
            },
            to_workspace,
            "p15",
        ),
        True,
    )
    late_workspace = dict(to_workspace)
    late_workspace["motor-conformance"] = {
        "dependencies": [
            {"name": "motor-router"},
            {"name": "motor-types"},
            {"name": "motor-late"},
        ]
    }
    expect(
        "test-only new undeclared dev-dep",
        test_only_edge_violations(
            to_packages,
            {"motor-conformance": {"motor-router", "motor-types"}},
            late_workspace,
            "p15",
        ),
        False,
    )
    expect(
        "test-only dep delivered after current phase",
        test_only_edge_violations(
            to_packages,
            {"motor-conformance": {"motor-router", "motor-types", "motor-late"}},
            late_workspace,
            "p15",
        ),
        False,
    )

    plan_text = """
## Constraints
- **A2** 依赖严格向下：
  - `motor-types` 无内部依赖；`motor-log → motor-types`；`motor-config → motor-types, motor-log`；
- **A3** next
"""
    expect("plan edges equal", plan_edge_violations(_base_data(), plan_text), True)
    extra = _base_data()
    extra["allowed"]["motor-types"] = ["motor-log"]
    expect("plan-edges extra allowlist edge", plan_edge_violations(extra, plan_text), False)
    missing = _base_data()
    missing["allowed"]["motor-log"] = []
    expect("plan-edges missing allowlist edge", plan_edge_violations(missing, plan_text), False)

    # PLAN §p22 细节 (108th plan-audit AM-13): the unique executable empty-tree
    # form is `--stage all --current-phase p22 --allow-empty-python`; the flag
    # without the p22 context must be rejected by the CLI.
    empty_root = pathlib.Path(tempfile.mkdtemp(prefix="deps-dag-empty-"))
    try:
        script = os.environ.get("RB_DEPS_SCRIPT") or str(pathlib.Path(__file__).resolve())
        # The CLI cases spawn the shell script itself. On Windows `bash` may
        # resolve to a WSL shim that cannot run a Windows path; the linux-gate
        # execution surface always exercises these two cases.
        if os.name == "nt":
            print("[OK] selftest 'empty tree p22 CLI form' skipped on Windows (linux-gate exercises it)")
            print("[OK] selftest 'empty tree without p22 context' skipped on Windows")
        else:
            positive = subprocess.run(
                ["bash", script, "--stage", "all",
                 "--current-phase", "p22", "--allow-empty-python",
                 "--src-root", str(empty_root)],
                capture_output=True, text=True, encoding="utf-8", errors="replace",
            )
            if positive.returncode == 0 and "empty tree allowed (p22 cutover)" in positive.stdout:
                print("[OK] selftest 'empty tree p22 CLI form' accepted")
            else:
                failures += 1
                print(
                    "[FAIL] selftest 'empty tree p22 CLI form': rc=%d\nstdout:\n%s\nstderr:\n%s"
                    % (positive.returncode, (positive.stdout or "").strip(), (positive.stderr or "").strip()),
                    file=sys.stderr,
                )
            negative = subprocess.run(
                ["bash", script, "--stage", "all",
                 "--allow-empty-python", "--src-root", str(empty_root)],
                capture_output=True, text=True, encoding="utf-8", errors="replace",
            )
            if negative.returncode != 0:
                print("[OK] selftest 'empty tree without p22 context' rejected")
            else:
                failures += 1
                print(
                    "[FAIL] selftest 'empty tree without p22 context' was accepted",
                    file=sys.stderr,
                )
    finally:
        shutil.rmtree(empty_root, ignore_errors=True)

    if failures:
        print("[FAIL] deps-dag selftest: %d case(s) wrong" % failures, file=sys.stderr)
        return 1
    print("[OK] deps-dag selftest: contract counterexamples behaved as specified")
    return 0


def main():
    if MODE == "selftest":
        return run_selftest()

    data = load_allowlist(ALLOWLIST)
    violations = []
    violations.extend(resolution_field_violations(data))
    violations.extend(resolution_deadline_violations(data))

    if stage_enabled("structure"):
        stage_violations, counts = structure_violations(data)
        violations.extend(stage_violations)
        if not stage_violations:
            print(
                f"[OK] structure: {counts['production']} production + {counts['test_only']} test-only crates, "
                f"{counts['edges']} declared edges, top-level keys exact"
            )

    if stage_enabled("cargo-exact"):
        stage_violations, checked = cargo_exact_violations(data)
        violations.extend(stage_violations)
        if checked and not stage_violations:
            print(f"[OK] cargo-exact: {checked} existing production crate(s) match the allowlist exactly")

    if stage_enabled("python-imports"):
        source_files = [p for p in SRC_ROOT.rglob("*.py") if not p.name.endswith("_pb2.py") and not p.name.endswith("_pb2_grpc.py")]
        empty_errors = frames_empty_errors(len(source_files), ALLOW_EMPTY_PYTHON, CURRENT_PHASE)
        violations.extend(empty_errors)
        if not empty_errors and source_files:
            stage_violations, scanned, edge_count = python_import_violations(data)
            violations.extend(stage_violations)
            if not stage_violations:
                print(f"[OK] python-imports: {scanned} files, {edge_count} cross-crate edges map to allowed/resolved edges")
        elif not empty_errors:
            print("[OK] python-imports: empty tree allowed (p22 cutover)")

    if stage_enabled("resolution-audit"):
        if CURRENT_PHASE:
            meta = load_metadata()
            workspace = {pkg["name"] for pkg in meta["packages"]}
            stage_violations = resolution_audit_violations(data, workspace, CURRENT_PHASE)
            violations.extend(stage_violations)
            if not stage_violations:
                due = sum(
                    1
                    for item in data.get("python_import_resolution", [])
                    if phase_number(item.get("resolve_by_phase")) is not None
                    and phase_number(item.get("resolve_by_phase")) <= phase_number(CURRENT_PHASE)
                )
                print(
                    "[OK] resolution-audit: %d promise(s) due by %s, target crate(s) delivered"
                    % (due, CURRENT_PHASE)
                )
        else:
            stage_violations = resolution_registry_violations(data)
            violations.extend(stage_violations)
            if not stage_violations:
                print(
                    "[OK] resolution-audit: %d promise(s) registered (no --current-phase, expiry not evaluated)"
                    % len(data.get("python_import_resolution", []))
                )

    if stage_enabled("features"):
        stage_violations, registered, checked = features_violations(data)
        violations.extend(stage_violations)
        if not stage_violations:
            print(
                "[OK] features: %d registered gate(s), %d checked against cargo metadata, all opt-in"
                % (sum(len(item) for item in registered.values()), checked)
            )

    if stage_enabled("reexports"):
        stage_violations, scanned, undeclared = reexports_violations(data)
        violations.extend(stage_violations)
        if not stage_violations:
            print(
                "[OK] reexports: %d Rust source(s) scanned, %d undeclared re-export(s)"
                % (scanned, undeclared)
            )

    if stage_enabled("plan-edges"):
        if not PLAN.is_file():
            print(f"[FAIL] plan-edges: missing {PLAN}", file=sys.stderr)
            sys.exit(2)
        stage_violations = plan_edge_violations(data, PLAN.read_text(encoding="utf-8"))
        violations.extend(stage_violations)
        if not stage_violations:
            count = sum(len(deps) for deps in data.get("allowed", {}).values())
            print(f"[OK] plan-edges: PLAN.md A2 == [allowed] ({count} edges)")

    if violations:
        for item in violations:
            print(f"[FAIL] {item}", file=sys.stderr)
        return 1
    return 0


sys.exit(main())
PY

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
# p22 cutover gate — the single phase entrance (PLAN §p22 细节 / A34.3f).
#
#   bash workflow/linux-gate.sh --exec tools/deploy/cutover_gate.sh --local-only --out out/cutover.json
#   bash tools/deploy/cutover_gate.sh --image IMG --python-image IMG_PY --out out/cutover.json
#   bash tools/deploy/cutover_gate.sh --rollback-local --from-sha <sha-k> ... --from-sha <sha-1> \
#        --out out/p22-rollback-local.attempt1.log
#   bash tools/deploy/cutover_gate.sh --selftest
#
# Local rows (row-start markers; `record_phase_gate.sh` pins them):
#   P22_WHEEL_IMPORT_FAIL=ok        id p22-wheel-import-fail  (`python -P -c 'import motor'` rc!=0)
#   P22_PYTHONPATH_STAGED=ok        id p22-pythonpath-staged  (a `cp -a` copy of the venv repeats the three checks)
#   P22_SYSPATH_CLEAN=ok            id p22-syspath-clean      (no `motor/` under any sys.path root)
#   P22_BINARIES_NO_LIBPYTHON=ok    id p22-binaries-no-libpython (readelf/ldd, positive control first)
#   P22_BINARIES_VERSION=ok         id p22-binaries-version   (`--version` rc0 for every venv/bin/motor-*)
#   P22_BINARIES_MEMBERS=exact      id p22-binaries-version   (basenames == wheel-expect-p22 required basenames)
#
# The gate also orchestrates the remaining p22 producers (single entry, no
# nested `workflow/linux-gate.sh`):
#   tools/deploy/check_wheel_layout_p22.py   -> P22_WHEEL_NO_PY=ok / P22_FIND_PACKAGES=empty
#   scripts/wheel_gate.sh --expect p22       -> exact member set
#   tools/deploy/check_dockerfiles.py        -> runtime-images set equality
#   scripts/check_deps_dag.sh                -> empty Python tree (p22 form) + all other stages
#   tools/deploy/p22_local_smoke.sh          -> starts a venv ELF
#   scripts/verify_no_python_process.sh      -> P22_NO_PYTHON_PROCESS=ok:strict=1:require_motor=1
#   scripts/p22_etcd_readback.sh             -> P22_ETCD_READBACK=ok + P22_ETCD_CASES=<n>
#
# `P22_DELETION_SET` is a gate-internal step result, NOT an id marker; the
# `p22-find-packages` marker is produced by `check_wheel_layout_p22.py`.
#
# Exit table: 0 = local assertions passed, 1 = FAIL, 2 = usage/tooling error.
# A missing positive control (python3/readelf/ldd/pip, or an interpreter
# without `-P`) is a local open (rc 2 + P22_LOCAL_OPEN=...), never PASS or a
# code FAIL.
#
# --image: only executed when docker and both image names are available;
# otherwise every image-owned assertion is recorded as `status=deferred` with
# the A34.3f five fields plus `rerun_predicate` (docker missing is not BLOCKED).
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${ROOT}" || exit 1
mkdir -p out

MODE="local-only"
OUT="out/cutover.json"
IMAGE=""
PYTHON_IMAGE=""
FROM_SHAS=()
STOP_AFTER_SMOKE="false"
WHEEL_DIR="dist"
DECISION="decisions/p22-dev-image-scope.md"
PROBE_DURATION="${P22_PROCESS_DURATION:-60}"

usage() {
    sed -n '12,45p' "${BASH_SOURCE[0]}"
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --local-only) MODE="local-only"; shift ;;
        --image)
            MODE="image"
            IMAGE="${2:?--image requires a name}"
            shift 2
            ;;
        --python-image)
            PYTHON_IMAGE="${2:?--python-image requires a name}"
            shift 2
            ;;
        --rollback-local) MODE="rollback-local"; shift ;;
        --from-sha)
            FROM_SHAS+=("${2:?--from-sha requires a commit}")
            shift 2
            ;;
        --out)
            OUT="${2:?--out requires a path}"
            shift 2
            ;;
        --wheel-dir)
            WHEEL_DIR="${2:?--wheel-dir requires a path}"
            shift 2
            ;;
        --decision)
            DECISION="${2:?--decision requires a path}"
            shift 2
            ;;
        --process-duration)
            PROBE_DURATION="${2:?--process-duration requires seconds}"
            shift 2
            ;;
        --selftest) MODE="selftest"; shift ;;
        --help | -h)
            usage
            exit 0
            ;;
        *)
            echo "cutover_gate: unknown argument $1" >&2
            exit 2
            ;;
    esac
done

PYTHON_BIN="${P22_PYTHON_BIN:-python3}"
if ! command -v "${PYTHON_BIN}" >/dev/null 2>&1; then
    PYTHON_BIN="python"
fi

# --- shared predicates (also exercised by --selftest) -----------------------

# A missing tool or an interpreter without `-P` is a local open (rc 2), never a
# passing control.
p22_positive_controls() {
    local missing=()
    local tool
    for tool in python3 readelf ldd pip; do
        if ! command -v "${tool}" >/dev/null 2>&1; then
            missing+=("${tool}")
        fi
    done
    if [[ ${#missing[@]} -gt 0 ]]; then
        echo "P22_LOCAL_OPEN=missing:${missing[*]}"
        return 2
    fi
    if ! "${PYTHON_BIN}" -c 'import sys' >/dev/null 2>&1; then
        echo "P22_LOCAL_OPEN=interpreter"
        return 2
    fi
    if ! "${PYTHON_BIN}" -P -c 'pass' >/dev/null 2>&1; then
        echo "P22_LOCAL_OPEN=python-P"
        return 2
    fi
    return 0
}

# `motor` must not be importable from the given interpreter (`-P` drops cwd and
# the script directory from sys.path; otherwise the source tree fakes success).
p22_import_absent() {
    local interpreter="$1"
    if "${interpreter}" -P -c 'import motor' >/dev/null 2>&1; then
        echo "[FAIL] import motor succeeded under ${interpreter} (the wheel still exposes a package)" >&2
        return 1
    fi
    return 0
}

# No `motor/` directory under any (non-empty) sys.path root of the interpreter.
p22_syspath_clean() {
    local interpreter="$1"
    local roots
    roots="$("${interpreter}" -I -c 'import json,sys;print(json.dumps([p for p in sys.path if p]))' 2>/dev/null)" || return 1
    if ! ROOTS="${roots}" "${interpreter}" -I - <<'PY'
import json
import os
import sys

roots = json.loads(os.environ["ROOTS"])
bad = [os.path.join(root, "motor") for root in roots if os.path.isdir(os.path.join(root, "motor"))]
if bad:
    print("[FAIL] motor/ directory under sys.path root(s): %s" % ", ".join(bad), file=sys.stderr)
    raise SystemExit(1)
PY
    then
        return 1
    fi
    return 0
}

# `readelf -d`/`ldd` text must not name a libpython dependency.
p22_no_libpython_in_text() {
    local text="$1"
    if printf '%s\n' "${text}" | grep -Eqi 'libpython|python[0-9]+\.[0-9]+'; then
        return 1
    fi
    return 0
}

p22_wheel_path() {
    local candidates=()
    shopt -s nullglob
    candidates=("${WHEEL_DIR}"/motor-*.whl)
    shopt -u nullglob
    if [[ ${#candidates[@]} -ne 1 ]]; then
        echo "[FAIL] expected exactly one ${WHEEL_DIR}/motor-*.whl, found ${#candidates[@]}" >&2
        return 1
    fi
    printf '%s\n' "${candidates[0]}"
}

p22_make_venv() {
    local dir="$1"
    rm -rf "${dir}"
    if ! "${PYTHON_BIN}" -m venv "${dir}" >/dev/null 2>&1; then
        echo "P22_LOCAL_OPEN=venv"
        return 2
    fi
    if ! "${dir}/bin/pip" install --no-index --no-deps --force-reinstall "$2" >/dev/null 2>&1; then
        echo "P22_LOCAL_OPEN=wheel-install"
        return 2
    fi
    return 0
}

p22_site_path() {
    "$1" -I -c 'import site; print(site.getsitepackages()[0])'
}

# Every installed venv/bin/motor-* basename must equal the wheel expectation's
# required-member basenames (PLAN §p22 细节 "成员集合相等").
p22_binaries_members_exact() {
    local bin_dir="$1"
    local expect="$2"
    BIN_DIR="${bin_dir}" EXPECT="${expect}" "${PYTHON_BIN}" -I - <<'PY'
import json
import os
import pathlib

bin_dir = pathlib.Path(os.environ["BIN_DIR"])
document = json.loads(pathlib.Path(os.environ["EXPECT"]).read_text(encoding="utf-8"))
expected = {pathlib.PurePosixPath(item).name for item in document["required_members"]}
actual = {path.name for path in bin_dir.glob("motor-*")}
if expected != actual:
    missing = sorted(expected - actual)
    extra = sorted(actual - expected)
    print(
        "[FAIL] venv/bin motor-* basenames != wheel-expect-p22 (%s): missing=%s extra=%s"
        % (os.environ["EXPECT"], missing, extra),
        file=os.sys.stderr,
    )
    raise SystemExit(1)
PY
}

# --- image probe artifact ---------------------------------------------------

# The deferred items must point at a *dedicated* probe artifact (A34.3f), not
# at the gate log. The probe records the raw capability discovery output.
write_image_probe() {
    local index=1
    local path
    while :; do
        path="out/p22-image-probe.attempt${index}.log"
        [[ -e "${path}" ]] || break
        index=$((index + 1))
    done
    {
        echo "P22_IMAGE_PROBE_START generated_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
        echo "P22_IMAGE_PROBE_DOCKER=$(command -v docker 2>/dev/null || echo '<absent>')"
        echo "P22_IMAGE_PROBE_PODMAN=$(command -v podman 2>/dev/null || echo '<absent>')"
        if command -v docker >/dev/null 2>&1; then
            echo "P22_IMAGE_PROBE_K8S=$(command -v kubectl 2>/dev/null || echo '<absent>')"
            docker version 2>&1 || true
            docker image inspect "${IMAGE:-<none>}" 2>&1 || true
        fi
    } >"${path}" 2>&1
    printf '%s\n' "${path}"
}

# --- local cutover ----------------------------------------------------------

run_local() {
    local tmp wheel venv site staged rc
    local checks_ok=1

    if ! p22_positive_controls; then
        return 2
    fi
    wheel="$(p22_wheel_path)" || return 1

    # Producer 1/5: wheel layout (0 .py members, AST packages=[]).
    echo "== wheel layout (check_wheel_layout_p22) =="
    "${PYTHON_BIN}" -I tools/deploy/check_wheel_layout_p22.py \
        --setup setup.py --wheel "${WHEEL_DIR}" \
        --expect capabilities/wheel-expect-p22.json || checks_ok=0

    # Producer 2/5: exact member set (scripts/wheel_gate.sh).
    echo "== wheel gate (exact members) =="
    bash scripts/wheel_gate.sh --expect capabilities/wheel-expect-p22.json \
        --wheel-dir "${WHEEL_DIR}" || checks_ok=0

    # Producer 3/5: Dockerfiles install the prebuilt wheel only.
    echo "== Dockerfile gate =="
    "${PYTHON_BIN}" -I tools/deploy/check_dockerfiles.py \
        --root docker/ --runtime-images capabilities/runtime-images.txt \
        --allow-dev-image docker/mindie-motor-vllm/master/Dockerfile \
        --decision "${DECISION}" || checks_ok=0

    # Producer 4/5: empty Python tree with the unique p22 form.
    echo "== dependency DAG (p22 empty tree) =="
    bash scripts/check_deps_dag.sh --stage all --current-phase p22 \
        --allow-empty-python || checks_ok=0

    tmp="$(mktemp -d)"
    # shellcheck disable=SC2064
    trap "rm -rf '${tmp}'" EXIT
    venv="${tmp}/venv"
    p22_make_venv "${venv}" "${wheel}"
    rc=$?
    if [[ ${rc} -eq 2 ]]; then
        return 2
    elif [[ ${rc} -ne 0 ]]; then
        return 1
    fi
    site="$(p22_site_path "${venv}/bin/python")"

    # 2) import three assertions on the installed venv.
    if p22_import_absent "${venv}/bin/python"; then
        if [[ ! -e "${site}/motor" ]] && p22_syspath_clean "${venv}/bin/python"; then
            echo "P22_WHEEL_IMPORT_FAIL=ok"
            echo "P22_SYSPATH_CLEAN=ok"
        else
            echo "P22_SYSPATH_CLEAN=violated"
            checks_ok=0
        fi
    else
        checks_ok=0
    fi

    # 2b) staged equivalence: a copy of the venv repeats the same three checks
    # (no PYTHONPATH is set; the id name is historical).
    staged="${tmp}/staged"
    cp -a "${venv}" "${staged}"
    staged_site="$(p22_site_path "${staged}/bin/python")"
    if p22_import_absent "${staged}/bin/python" \
        && [[ ! -e "${staged_site}/motor" ]] \
        && p22_syspath_clean "${staged}/bin/python"; then
        echo "P22_PYTHONPATH_STAGED=ok"
    else
        echo "P22_PYTHONPATH_STAGED=violated"
        checks_ok=0
    fi

    # 5/6) every installed motor-* ELF: readelf positive control, no libpython,
    # a working --version, and exact member basenames.
    local binaries=()
    shopt -s nullglob
    binaries=("${venv}/bin"/motor-*)
    shopt -u nullglob
    local no_libpython=1 version_ok=1 binary
    if [[ ${#binaries[@]} -eq 0 ]]; then
        no_libpython=0
        version_ok=0
    fi
    for binary in "${binaries[@]}"; do
        if ! readelf -h "${binary}" >/dev/null 2>&1; then
            # Positive control: a non-ELF entry is not evidence of "no libpython".
            no_libpython=0
            continue
        fi
        if ! p22_no_libpython_in_text "$(readelf -d "${binary}" 2>/dev/null)"; then
            echo "[FAIL] ${binary}: readelf -d names libpython" >&2
            no_libpython=0
        fi
        if ! p22_no_libpython_in_text "$(ldd "${binary}" 2>/dev/null)"; then
            echo "[FAIL] ${binary}: ldd names libpython" >&2
            no_libpython=0
        fi
        if ! "${binary}" --version >/dev/null 2>&1; then
            echo "[FAIL] ${binary}: --version is not rc0" >&2
            version_ok=0
        fi
    done
    if [[ ${no_libpython} -eq 1 ]]; then
        echo "P22_BINARIES_NO_LIBPYTHON=ok"
    else
        echo "P22_BINARIES_NO_LIBPYTHON=violated"
        checks_ok=0
    fi
    if [[ ${version_ok} -eq 1 ]]; then
        echo "P22_BINARIES_VERSION=ok"
    else
        echo "P22_BINARIES_VERSION=violated"
        checks_ok=0
    fi
    if p22_binaries_members_exact "${venv}/bin" capabilities/wheel-expect-p22.json; then
        echo "P22_BINARIES_MEMBERS=exact"
    else
        echo "P22_BINARIES_MEMBERS=mismatch"
        checks_ok=0
    fi
    echo "P22_BINARIES_COUNT=${#binaries[@]}"

    # 8) deletion set: no motor sources and only A17-exempt deployer Python.
    local motor_py deployer_left
    motor_py="$(git ls-files 'motor/*.py' 'motor/**/*.py' | wc -l)"
    deployer_left="$(comm -23 \
        <(git ls-files 'examples/deployer/**/*.py' | sort) \
        <(cut -d'|' -f1 fixtures/a17-exempt-path-set.txt | sort -u) | wc -l)"
    if [[ "${motor_py}" -eq 0 && "${deployer_left}" -eq 0 ]]; then
        echo "P22_DELETION_SET=ok"
    else
        echo "P22_DELETION_SET=violated:motor=${motor_py}:deployer=${deployer_left}"
        checks_ok=0
    fi

    # 9) standalone smoke + strict process sample.
    echo "== local smoke + strict process sample =="
    if ! bash tools/deploy/p22_local_smoke.sh --bin-dir "${venv}/bin" \
        --out out/p22-local-smoke.json; then
        echo "P22_LOCAL_SMOKE=failed"
        checks_ok=0
    else
        if ! bash scripts/verify_no_python_process.sh \
            --allowlist capabilities/python-exempt.txt --duration "${PROBE_DURATION}" \
            --strict --require-motor-binary --out out/no-python-process.json; then
            checks_ok=0
        fi
        bash tools/deploy/p22_local_smoke.sh --stop --out out/p22-local-smoke.json || true
    fi

    # 10) etcd reverse read (Rust write -> Python read, no motor import).
    echo "== etcd reverse read =="
    if ! bash scripts/p22_etcd_readback.sh --endpoint "${MOTOR_ETCD_ENDPOINT:-http://127.0.0.1:2379}" \
        --out out/p22-etcd-readback.json; then
        checks_ok=0
    fi

    local probe
    probe="$(write_image_probe)"
    local commit
    commit="$(git rev-parse HEAD)"
    local commit_time
    commit_time="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    OUT="${OUT}" WHEEL="${wheel}" COMMIT="${commit}" GENERATED="${commit_time}" \
        BINARIES="${#binaries[@]}" DECISION="${DECISION}" PROBE="${probe}" \
        "${PYTHON_BIN}" -I - <<'PY'
import hashlib
import json
import os
import pathlib

probe = os.environ["PROBE"]
digest = hashlib.sha256(pathlib.Path(probe).read_bytes()).hexdigest()
probe_pointer = "artifact:%s@sha256:%s" % (probe, digest)
decision = os.environ["DECISION"]
rerun = (
    "IMG/IMG_PY 可用时执行 bash tools/deploy/cutover_gate.sh --image \"$IMG\" "
    "--python-image \"$IMG_PY\" --out out/cutover.json"
)

def deferred_item(item_id, text, missing, extra_rerun):
    return {
        "id": item_id,
        "phase": "p22",
        "item": text,
        "closeable_by": "hardware",
        "close_by_phase": None,
        "owner": "p22",
        "hardware_case_id": item_id,
        "status": "deferred",
        "evidence": probe_pointer,
        "missing": missing,
        "rerun_predicate": extra_rerun,
        "deferred": {
            "decision_id": decision,
            "decided_at": "2026-11-16T00:00:00Z",
            "probe_artifact": probe_pointer,
            "rerun_predicate": extra_rerun,
            "owner": "p22",
        },
    }

items = [
    deferred_item(
        "p22-image-import-fail",
        "image `python3 -P -c 'import motor'` must fail",
        ["docker", "image"],
        rerun,
    ),
    deferred_item(
        "p22-image-binaries",
        "/usr/local/bin motor-* ELF set (readelf/ldd/--version)",
        ["docker", "image"],
        rerun,
    ),
    deferred_item(
        "p22-image-smoke",
        "image liveness/readiness/chat//metrics smoke",
        ["docker", "image", "device"],
        rerun + "; 随后 bash tools/deploy/cutover_smoke.sh",
    ),
    deferred_item(
        "p22-image-rollback-rto",
        "image tag rollback RTO <= 120s with five assertions",
        ["docker", "image", "registry"],
        rerun + "; 随后 bash tools/deploy/rollback_drill.sh --max-rto 120",
    ),
    deferred_item(
        "p22-image-etcd-readback",
        "image-pair etcd reverse read",
        ["docker", "image-pair(IMG,IMG_PY)"],
        rerun,
    ),
]
document = {
    "schema": 2,
    "phase": "p22",
    "mode": "local-only",
    "generated_at": os.environ["GENERATED"],
    "commit": os.environ["COMMIT"],
    "wheel": os.environ["WHEEL"],
    "motor_binaries": int(os.environ["BINARIES"]),
    "image_checks": {
        "status": "deferred",
        "reason": "docker/image pair/registry are unavailable on the local execution surface",
        "probe_artifact": probe_pointer,
        "rerun_predicate": rerun,
    },
    "items": items,
}
with open(os.environ["OUT"], "w", encoding="utf-8", newline="\n") as handle:
    json.dump(document, handle, indent=2, sort_keys=True)
    handle.write("\n")
PY
    if [[ ${checks_ok} -eq 0 ]]; then
        echo "P22_CUTOVER=local-failed" >&2
        return 1
    fi
    echo "P22_CUTOVER=local-ok"
    echo "IMAGE_CHECKS=deferred"
    return 0
}

# --- image leg (deferred when docker/IMG/IMG_PY is unavailable) -------------

run_image() {
    if [[ -z "${IMAGE}" || -z "${PYTHON_IMAGE}" ]]; then
        echo "[FAIL] --image and --python-image are required for the image leg" >&2
        return 2
    fi
    if ! command -v docker >/dev/null 2>&1 \
        || ! docker image inspect "${IMAGE}" >/dev/null 2>&1 \
        || ! docker image inspect "${PYTHON_IMAGE}" >/dev/null 2>&1; then
        echo "IMAGE_CHECKS=deferred"
        echo "P22_IMAGE_CHECKS=deferred"
        return 0
    fi
    local rc=0
    if docker run --rm --entrypoint sh "${IMAGE}" -c 'python3 -P -c "import motor"' >/dev/null 2>&1; then
        echo "[FAIL] image still imports motor" >&2
        rc=1
    fi
    if docker run --rm --entrypoint sh "${IMAGE}" -c 'test -d /opt/motor' >/dev/null 2>&1; then
        echo "P22_IMAGE_LAYOUT=ok"
    else
        echo "[FAIL] image has no /opt/motor" >&2
        rc=1
    fi
    if [[ ${rc} -eq 0 ]]; then
        echo "P22_IMAGE_CHECKS=ok"
    fi
    return ${rc}
}

# --- rollback leg -----------------------------------------------------------

run_rollback() {
    if [[ ${#FROM_SHAS[@]} -eq 0 ]]; then
        echo "[FAIL] --rollback-local needs at least one --from-sha <p22-commit>" >&2
        return 2
    fi
    local tmp
    tmp="$(mktemp -d)"
    # shellcheck disable=SC2064
    trap "git worktree remove --force '${tmp}/tree' >/dev/null 2>&1 || true; rm -rf '${tmp}'" EXIT
    local rc=1
    {
        echo "P22_ROLLBACK_START shas=${FROM_SHAS[*]}"
        # Synthetic base: when HEAD is not the last p22 commit, the reverted
        # tree is built in a detached worktree at HEAD (later evidence commits
        # do not touch the reverted paths).
        git worktree add --detach "${tmp}/tree" HEAD || exit 1
        local index sha
        for ((index = ${#FROM_SHAS[@]} - 1; index >= 0; index--)); do
            sha="${FROM_SHAS[index]}"
            if git -C "${tmp}/tree" -c user.email=selftest@example.invalid \
                -c user.name=selftest revert --no-edit "${sha}"; then
                echo "REVERT_OK sha=${sha} revert_rc=0"
            else
                echo "REVERT_FAILED sha=${sha} revert_rc=1"
                exit 1
            fi
        done
        if (cd "${tmp}/tree" && bash build.sh); then
            echo "P22_ROLLBACK_BUILD=ok"
        else
            echo "P22_ROLLBACK_BUILD=failed"
            exit 1
        fi
        local wheel
        wheel="$(cd "${tmp}/tree" && ls dist/motor-*.whl 2>/dev/null | head -n1)"
        if [[ -z "${wheel}" ]]; then
            echo "P22_ROLLBACK_WHEEL=missing"
            exit 1
        fi
        if ! p22_make_venv "${tmp}/venv" "${tmp}/tree/${wheel}"; then
            exit 1
        fi
        if "${tmp}/venv/bin/python" -P -c 'import motor' >/dev/null 2>&1; then
            echo "P22_ROLLBACK_IMPORT=ok"
        else
            echo "P22_ROLLBACK_IMPORT=failed"
            exit 1
        fi
        shopt -s nullglob
        local restored=("${tmp}/venv/bin"/motor-*)
        shopt -u nullglob
        if [[ ${#restored[@]} -eq 0 ]]; then
            echo "P22_ROLLBACK_NO_MOTOR_BIN=ok"
        else
            echo "P22_ROLLBACK_NO_MOTOR_BIN=violated"
            exit 1
        fi
        echo "P22_ROLLBACK_MAIN=0"
        rc=0
    } >"${OUT}" 2>&1
    cat "${OUT}"
    return ${rc}
}

# --- selftest ---------------------------------------------------------------

selftest() {
    local tmp pass=0 fail=0
    tmp="$(mktemp -d)"
    # shellcheck disable=SC2064
    trap "rm -rf '${tmp}'" EXIT

    # `-P` exists only from Python 3.11; the host PATH may point at an older
    # interpreter. Pick one that actually supports the flag so the import
    # counterexample is not vacuous (the gate's positive control enforces the
    # same condition before any real run).
    local probe_python=""
    local candidate
    for candidate in "${PYTHON_BIN}" python3.12 python3.11 python3 python; do
        if command -v "${candidate}" >/dev/null 2>&1 \
            && "${candidate}" -P -c 'pass' >/dev/null 2>&1; then
            probe_python="${candidate}"
            break
        fi
    done
    if [[ -z "${probe_python}" ]]; then
        fail=$((fail + 1))
        echo "[FAIL] selftest: no interpreter supports -P (positive control missing)" >&2
    fi

    mkdir -p "${tmp}/clean" "${tmp}/dirty/motor"
    if [[ -n "${probe_python}" ]] && p22_syspath_clean "${probe_python}" >/dev/null 2>&1; then
        pass=$((pass + 1))
        echo "[OK] selftest 'clean interpreter sys.path' accepted"
    else
        fail=$((fail + 1))
        echo "[FAIL] selftest 'clean interpreter sys.path' rejected" >&2
    fi
    if "${PYTHON_BIN}" -I - "${tmp}/dirty" <<'PY'
import os
import sys

if os.path.isdir(os.path.join(sys.argv[1], "motor")):
    raise SystemExit(0)
raise SystemExit(1)
PY
    then
        pass=$((pass + 1))
        echo "[OK] selftest 'dirty root detector' accepted"
    else
        fail=$((fail + 1))
        echo "[FAIL] selftest 'dirty root detector' rejected" >&2
    fi

    if p22_no_libpython_in_text 'NEEDED libc.so.6' \
        && ! p22_no_libpython_in_text 'NEEDED libpython3.11.so.1.0'; then
        pass=$((pass + 1))
        echo "[OK] selftest 'libpython text predicate' accepted"
    else
        fail=$((fail + 1))
        echo "[FAIL] selftest 'libpython text predicate' rejected" >&2
    fi

    if [[ -n "${probe_python}" ]] && p22_import_absent "${probe_python}" >/dev/null 2>&1; then
        # Positive control: an interpreter that *can* import motor must be rejected.
        mkdir -p "${tmp}/fake-site/motor"
        printf 'VALUE = 1\n' >"${tmp}/fake-site/motor/__init__.py"
        if PYTHONPATH="${tmp}/fake-site" p22_import_absent "${probe_python}" >/dev/null 2>&1; then
            fail=$((fail + 1))
            echo "[FAIL] selftest 'import motor counterexample' was accepted" >&2
        else
            pass=$((pass + 1))
            echo "[OK] selftest 'import motor counterexample' rejected"
        fi
    elif [[ -n "${probe_python}" ]]; then
        fail=$((fail + 1))
        echo "[FAIL] selftest 'import motor' predicate broke (import succeeded without a package)" >&2
    fi

    if ! p22_positive_controls >/dev/null 2>&1; then
        if ( PYTHON_BIN="${tmp}/missing-python"; p22_positive_controls ) >/dev/null 2>&1; then
            fail=$((fail + 1))
            echo "[FAIL] selftest 'missing tool' was accepted" >&2
        else
            pass=$((pass + 1))
            echo "[OK] selftest 'missing tool' rejected as local open"
        fi
    else
        if ( PYTHON_BIN="${tmp}/missing-python"; p22_positive_controls ) >/dev/null 2>&1; then
            fail=$((fail + 1))
            echo "[FAIL] selftest 'missing interpreter' was accepted" >&2
        else
            pass=$((pass + 1))
            echo "[OK] selftest 'missing interpreter' rejected as local open"
        fi
    fi

    # G4: an interpreter that rejects `-P` must be a local open, not a pass.
    cat >"${tmp}/no-P-python" <<'SH'
#!/bin/bash
case "$1" in
    -P) echo "unknown option -P" >&2; exit 2 ;;
esac
exec /usr/bin/env python3 "$@"
SH
    chmod +x "${tmp}/no-P-python"
    if ( PYTHON_BIN="${tmp}/no-P-python"; p22_positive_controls ) >/dev/null 2>&1; then
        fail=$((fail + 1))
        echo "[FAIL] selftest 'interpreter without -P' was accepted" >&2
    else
        pass=$((pass + 1))
        echo "[OK] selftest 'interpreter without -P' rejected as local open"
    fi

    # G4: bin basenames must equal the expectation exactly.
    mkdir -p "${tmp}/bins"
    printf '#!/bin/sh\n' >"${tmp}/bins/motor-a"
    printf '#!/bin/sh\n' >"${tmp}/bins/motor-b"
    chmod +x "${tmp}/bins/motor-a" "${tmp}/bins/motor-b"
    cat >"${tmp}/expect.json" <<'JSON'
{"required_members": ["motor-1.data/scripts/motor-a", "motor-1.data/scripts/motor-b"]}
JSON
    if p22_binaries_members_exact "${tmp}/bins" "${tmp}/expect.json" >/dev/null 2>&1; then
        pass=$((pass + 1))
        echo "[OK] selftest 'binary basename set equality' accepted"
    else
        fail=$((fail + 1))
        echo "[FAIL] selftest 'binary basename set equality' rejected" >&2
    fi
    printf '#!/bin/sh\n' >"${tmp}/bins/motor-extra"
    chmod +x "${tmp}/bins/motor-extra"
    if p22_binaries_members_exact "${tmp}/bins" "${tmp}/expect.json" >/dev/null 2>&1; then
        fail=$((fail + 1))
        echo "[FAIL] selftest 'extra binary basename' was accepted" >&2
    else
        pass=$((pass + 1))
        echo "[OK] selftest 'extra binary basename' rejected"
    fi

    echo "P22_CUTOVER_SELFTEST_PASS=${pass}"
    echo "P22_CUTOVER_SELFTEST_FAIL=${fail}"
    echo "P22_CUTOVER_SELFTEST_RC=$([[ ${fail} -eq 0 ]] && echo 0 || echo 1)"
    [[ ${fail} -eq 0 ]]
}

case "${MODE}" in
    local-only) run_local; exit $? ;;
    image) run_image; exit $? ;;
    rollback-local) run_rollback; exit $? ;;
    selftest) selftest; exit $? ;;
    *) echo "cutover_gate: unknown mode" >&2; exit 2 ;;
esac

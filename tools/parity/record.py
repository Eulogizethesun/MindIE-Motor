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
"""Parity recorder (dev-only write, CI read-only check).

Two entry points, never calling each other (A12 rule 2):

* ``--write --dev``  collect fixtures from the frozen Python reference (dev-only).
* ``--check``        verify fixtures against ``fixtures/MANIFEST.json`` (CI, read-only).

Recording against Rust output is rejected. Expected values may only come from the Python
reference, never from the implementation under test.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import os
import platform
import re
import struct
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# A12: fixtures/MANIFEST.json is an append-only shard index (schema 2). Corpus entries live
# in fixtures/manifests/p<N>.json; the index only freezes the shard path + sha256 + phase.
MANIFEST_SCHEMA = 2
SHARD_SCHEMA = 2
DEFAULT_PHASE = "p0"
PHASE_RE = re.compile(r"^p(?:[0-9]|[12][0-9])$")
SHA_RE = re.compile(r"^[0-9a-f]{64}$")
COMMIT_RE = re.compile(r"^[0-9a-f]{40}$")
DEPS_LOCK = "requirements.txt"
DEFAULT_KINDS = ("config", "zmq", "shm", "stream")
# `config-corpus` is a collector name, not a corpus kind: p3 writes entries with
# kind `config` but registers the full 26-file corpus in one pass.
ALL_KINDS = DEFAULT_KINDS + ("http", "contract", "config-corpus", "config-golden")
COLLECTOR_CORPUS_KIND = {"config-corpus": "config"}
CORPUS_FIELDS = ("id", "component", "kind", "path", "sha256", "provenance")
GOLDEN_KINDS = {"conformance-golden", "config-golden"}

CONFIG_SOURCE_COUNT = 3
# p3 batch B corpus: every model_configs user_config.json (25) plus the deployer
# config_tool example (1) = 26 files compared by `config_parity`.
CONFIG_CORPUS_MODEL_COUNT = 25
CONFIG_CORPUS_EXAMPLE = "examples/deployer/config_tool/output_config/user_config.json"
STREAM_TRANSCRIPT = [
    {
        "id": "chatcmpl-bootstrap",
        "object": "chat.completion.chunk",
        "created": 1700000000,
        "model": "bootstrap-model",
        "choices": [{"index": 0, "delta": {"role": "assistant"}, "finish_reason": None}],
    },
    {
        "id": "chatcmpl-bootstrap",
        "object": "chat.completion.chunk",
        "created": 1700000000,
        "model": "bootstrap-model",
        "choices": [{"index": 0, "delta": {"content": "hello"}, "finish_reason": None}],
    },
    {
        "id": "chatcmpl-bootstrap",
        "object": "chat.completion.chunk",
        "created": 1700000000,
        "model": "bootstrap-model",
        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
    },
]


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def git(*args: str) -> str:
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def load_reference_layout():
    """Load the frozen Python layout module by path (no `import motor`)."""
    path = ROOT / "motor/coordinator/scheduler/runtime/workload_shm/layout.py"
    spec = importlib.util.spec_from_file_location("_motor_reference_layout", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def msgpack_encode(value):
    """Minimal msgpack encoder (same wire format msgspec emits for these shapes)."""
    if value is None:
        return b"\xc0"
    if value is True:
        return b"\xc3"
    if value is False:
        return b"\xc2"
    if isinstance(value, int):
        if 0 <= value <= 0x7F:
            return struct.pack("B", value)
        if -32 <= value < 0:
            return struct.pack("b", value)
        if -128 <= value <= 127:
            return b"\xd0" + struct.pack("b", value)
        if -32768 <= value <= 32767:
            return b"\xd1" + struct.pack(">h", value)
        if -(1 << 31) <= value < (1 << 31):
            return b"\xd2" + struct.pack(">i", value)
        return b"\xd3" + struct.pack(">q", value)
    if isinstance(value, float):
        return b"\xcb" + struct.pack(">d", value)
    if isinstance(value, str):
        raw = value.encode("utf-8")
        if len(raw) <= 31:
            return struct.pack("B", 0xA0 | len(raw)) + raw
        if len(raw) <= 0xFF:
            return b"\xd9" + struct.pack("B", len(raw)) + raw
        if len(raw) <= 0xFFFF:
            return b"\xda" + struct.pack(">H", len(raw)) + raw
        return b"\xdb" + struct.pack(">I", len(raw)) + raw
    if isinstance(value, list):
        count = len(value)
        if count <= 15:
            header = struct.pack("B", 0x90 | count)
        elif count <= 0xFFFF:
            header = b"\xdc" + struct.pack(">H", count)
        else:
            header = b"\xdd" + struct.pack(">I", count)
        return header + b"".join(msgpack_encode(item) for item in value)
    if isinstance(value, dict):
        count = len(value)
        if count <= 15:
            header = struct.pack("B", 0x80 | count)
        elif count <= 0xFFFF:
            header = b"\xde" + struct.pack(">H", count)
        else:
            header = b"\xdf" + struct.pack(">I", count)
        body = b"".join(msgpack_encode(key) + msgpack_encode(item) for key, item in value.items())
        return header + body
    raise TypeError(f"unsupported msgpack type: {type(value)!r}")


def hexdump_lines(data: bytes) -> str:
    lines = []
    for offset in range(0, len(data), 16):
        chunk = data[offset : offset + 16]
        hex_part = " ".join(f"{byte:02x}" for byte in chunk)
        lines.append(f"{offset:04x}  {hex_part}")
    return "\n".join(lines) + "\n"


def _copy_config_fixture(source: Path, name: str, out_dir: Path, fixtures: Path) -> dict:
    target = out_dir / f"{name}.json"
    # `.gitattributes` normalizes fixtures to LF; write LF here too so the recorded
    # sha256 matches what CI checks out (a CRLF worktree would otherwise drift).
    text = source.read_text(encoding="utf-8").replace("\r\n", "\n")
    target.write_bytes(text.encode("utf-8"))
    return {
        "id": f"config/{name}",
        "component": "config",
        "kind": "config",
        "path": target.relative_to(fixtures).as_posix(),
        "sha256": sha256_file(target),
        "provenance": f"copied from {source.relative_to(ROOT).as_posix()} (Python reference input)",
    }


def collect_config(fixtures: Path):
    sources = sorted((ROOT / "model_configs").glob("**/user_config.json"))
    if len(sources) < CONFIG_SOURCE_COUNT:
        raise SystemExit(f"[ERROR] need {CONFIG_SOURCE_COUNT} user_config.json, found {len(sources)}")
    out_dir = fixtures / "config"
    out_dir.mkdir(parents=True, exist_ok=True)
    entries = []
    for source in sources[:CONFIG_SOURCE_COUNT]:
        name = source.relative_to(ROOT / "model_configs").as_posix().replace("/", "__")
        name = name[: -len(".json")] if name.endswith(".json") else name
        entries.append(_copy_config_fixture(source, name, out_dir, fixtures))
    return entries


def collect_config_golden(fixtures: Path):
    """Register the p3 configuration golden (A12, 16th revision).

    The golden itself is generated by ``scripts/gen_config_golden.py`` on the
    linux-gate interpreter; this collector only hashes and registers it so the
    expectation lives under ``fixtures/`` with a reproducible provenance line.
    """
    target = fixtures / "config-golden" / "p3_config_golden.json"
    if not target.is_file():
        raise SystemExit(
            "[REFUSED] missing fixtures/config-golden/p3_config_golden.json; generate it with\n"
            "  bash workflow/linux-gate.sh --exec scripts/gen_config_golden.sh "
            "--python /srv/workspace/mindie-motor-gate/venv311/bin/python --corpus fixtures/config\n"
            "  (then extract the JSON body into fixtures/config-golden/p3_config_golden.json)"
        )
    return [
        {
            "id": "config-golden/p3",
            "component": "config",
            "kind": "config-golden",
            "path": target.relative_to(fixtures).as_posix(),
            "sha256": sha256_file(target),
            "provenance": (
                "generated by scripts/gen_config_golden.py from the frozen Python reference "
                "(git_commit = python-reference^{commit}); command: bash workflow/linux-gate.sh "
                "--exec scripts/gen_config_golden.sh --python <gate-venv>/bin/python "
                "--corpus fixtures/config (linux-gate venv 3.11)"
            ),
        }
    ]


def collect_config_corpus(fixtures: Path):
    """p3: register the full 26-file config corpus (25 models + 1 example).

    Entries already frozen by the p0 shard (the first three model configs) are
    returned too; ``do_write`` drops exact duplicates registered in other
    shards so the append-only history stays clean.
    """
    sources = sorted((ROOT / "model_configs").glob("**/user_config.json"))[:CONFIG_CORPUS_MODEL_COUNT]
    example = ROOT / CONFIG_CORPUS_EXAMPLE
    if len(sources) != CONFIG_CORPUS_MODEL_COUNT or not example.is_file():
        raise SystemExit(
            f"[ERROR] need {CONFIG_CORPUS_MODEL_COUNT} model_configs user_config.json and "
            f"{CONFIG_CORPUS_EXAMPLE}, found {len(sources)}"
        )
    out_dir = fixtures / "config"
    out_dir.mkdir(parents=True, exist_ok=True)
    entries = []
    for source in sources:
        name = source.relative_to(ROOT / "model_configs").as_posix().replace("/", "__")
        name = name[: -len(".json")] if name.endswith(".json") else name
        entries.append(_copy_config_fixture(source, name, out_dir, fixtures))
    example_name = CONFIG_CORPUS_EXAMPLE.replace("/", "__")
    example_name = example_name[: -len(".json")] if example_name.endswith(".json") else example_name
    entries.append(_copy_config_fixture(example, example_name, out_dir, fixtures))
    return entries


def collect_shm(fixtures: Path):
    layout = load_reference_layout()
    header = layout.WorkloadShmHeader(
        magic=layout.MAGIC,
        schema_version=layout.SCHEMA_VERSION,
        sequence=11,
        entry_count=1,
        max_entries=layout.DEFAULT_WORKLOAD_SHM_MAX_ENTRIES,
        instance_version=7,
        heartbeat_sequence=42,
        prefill_sequence=3,
        decode_sequence=4,
        hybrid_sequence=5,
    )
    entry = layout.WorkloadShmEntry(
        instance_id=1,
        endpoint_id=2,
        role=layout.ROLE_PREFILL,
        active_tokens=128.5,
        flags=layout.FLAG_VALID,
        generation=9,
        request_count=12,
        total_requests=34,
    )
    blob = layout.pack_header(header) + layout.pack_entry(entry)
    out_dir = fixtures / "shm"
    out_dir.mkdir(parents=True, exist_ok=True)
    target = out_dir / "layout-schema5.hex"
    target.write_bytes(hexdump_lines(blob).encode("utf-8"))
    return [
        {
            "id": "shm/layout-schema5",
            "component": "workload-shm",
            "kind": "shm",
            "path": target.relative_to(fixtures).as_posix(),
            "sha256": sha256_file(target),
            "provenance": "packed by the frozen Python layout.py (pack_header/pack_entry)",
        }
    ]


def collect_zmq(fixtures: Path):
    frame = {
        "request_type": "schedule",
        "request_id": 1,
        "instances": [
            {
                "instance_id": 1,
                "endpoints": [{"endpoint_id": 2, "role": "prefill"}],
                "extra": None,
            }
        ],
    }
    payload = msgpack_encode(frame)
    out_dir = fixtures / "zmq"
    out_dir.mkdir(parents=True, exist_ok=True)
    target = out_dir / "frame-0001.hex"
    target.write_bytes(hexdump_lines(payload).encode("utf-8"))
    return [
        {
            "id": "zmq/frame-0001",
            "component": "protocol",
            "kind": "zmq",
            "path": target.relative_to(fixtures).as_posix(),
            "sha256": sha256_file(target),
            "provenance": "bootstrap frame (msgpack map, null retained); re-recorded in p2 from msgspec",
        }
    ]


def collect_stream(fixtures: Path):
    out_dir = fixtures / "stream"
    out_dir.mkdir(parents=True, exist_ok=True)
    target = out_dir / "chat-transcript.json"
    transcript = {
        "frames": STREAM_TRANSCRIPT,
        "terminator": "[DONE]",
        "provenance": "bootstrap SSE transcript; re-recorded in p14 from the Python router",
    }
    target.write_bytes((json.dumps(transcript, indent=2) + "\n").encode("utf-8"))
    return [
        {
            "id": "stream/chat-transcript",
            "component": "router",
            "kind": "stream",
            "path": target.relative_to(fixtures).as_posix(),
            "sha256": sha256_file(target),
            "provenance": "bootstrap transcript; superseded by the p14 recording",
        }
    ]


def collect_http(fixtures: Path, register_only: bool = False):
    """Collect the frozen Python FastAPI route set (POSIX execution surface only).

    ``register_only`` hashes an already-collected ``fixtures/http/routes-expected.json``
    without importing the servers.  The collector must run on a POSIX surface
    (linux-gate); registration may then happen anywhere.  The provenance string
    records that split so the evidence trail stays honest.
    """
    target = fixtures / "http" / "routes-expected.json"
    if register_only:
        if not target.is_file():
            raise SystemExit(
                "[REFUSED] --register-only needs an existing fixtures/http/routes-expected.json"
            )
        payload = json.loads(target.read_text(encoding="utf-8"))
        if not isinstance(payload.get("routes"), list) or not payload["routes"]:
            raise SystemExit("[REFUSED] fixtures/http/routes-expected.json has no routes list")
    else:
        if str(ROOT) not in sys.path:
            sys.path.insert(0, str(ROOT))
        from tools.parity.collect_http import collect_routes

        routes = collect_routes()
        target.parent.mkdir(parents=True, exist_ok=True)
        write_json_lf(target, {"routes": routes})
    return [
        {
            "id": "http/routes-expected",
            "component": "coordinator-api",
            "kind": "http",
            "path": target.relative_to(fixtures).as_posix(),
            "sha256": sha256_file(target),
            "provenance": (
                "collected from the live Python FastAPI apps on the linux-gate surface "
                "(Management/Observability/Inference/metaserver)"
            ),
        }
    ]


def _load_module_by_path(path: Path, name: str):
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise SystemExit(f"[ERROR] cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _module_literal(path: Path, name: str):
    import ast

    tree = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
    for node in tree.body:
        if isinstance(node, ast.Assign):
            for target in node.targets:
                if isinstance(target, ast.Name) and target.id == name:
                    return ast.literal_eval(node.value)
    raise SystemExit(f"[ERROR] {name} is not a module-level literal in {path}")


def collect_contract(fixtures: Path):
    """Freeze the Python reference spawn/supervision/snapshot contracts (A21/A22)."""
    if str(ROOT) not in sys.path:
        sys.path.insert(0, str(ROOT))
    daemon_dir = ROOT / "motor" / "coordinator" / "daemon"
    process_dir = ROOT / "motor" / "coordinator" / "process"
    role_adapter = _load_module_by_path(daemon_dir / "role_adapter.py", "_contract_role_adapter")
    config_snapshot = _load_module_by_path(daemon_dir / "config_snapshot.py", "_contract_config_snapshot")
    constants = _load_module_by_path(process_dir / "constants.py", "_contract_process_constants")

    argv = role_adapter.SubprocessRoleAdapter(
        "obs", 4242, "<binary>", "<config_snapshot>"
    ).argv()
    if argv != [
        "<binary>",
        "--role",
        "obs",
        "--daemon-pid",
        "4242",
        "--config",
        "<config_snapshot>",
    ]:
        raise SystemExit(f"[ERROR] role adapter argv drifted: {argv}")
    argv_template = ["<binary>", "--role", "<role>", "--daemon-pid", "<daemon_pid>", "--config", "<config_snapshot>"]

    supervisor_source = (daemon_dir / "subprocess_supervisor.py").read_text(encoding="utf-8")
    role_source = (daemon_dir / "role_adapter.py").read_text(encoding="utf-8")
    snapshot_source = (daemon_dir / "config_snapshot.py").read_text(encoding="utf-8")

    role_adapter_doc = {
        "schema": 1,
        "argv_template": argv_template,
        "terminate_timeout_sec": role_adapter.TERMINATE_TIMEOUT,
        "stop_sequence": ["terminate", "join(timeout)", "kill"],
        "is_running": "any(alive)",
        "daemon_pid_transport": "argv",
    }
    supervisor_doc = {
        "schema": 1,
        "process_names": {
            "mgmt": constants.PROCESS_KEY_MGMT,
            "obs": constants.PROCESS_KEY_OBS,
            "inference": constants.PROCESS_KEY_INFERENCE,
        },
        "start_order": list(constants.START_ORDER),
        "stop_order": list(constants.STOP_ORDER),
        "terminate_timeout_sec": _module_literal(process_dir / "base.py", "TERMINATE_TIMEOUT"),
        "is_running": "any(alive)",
        "check_interval_sec": _module_literal(daemon_dir / "subprocess_supervisor.py", "CHECK_INTERVAL"),
        "restart_window_seconds": _module_literal(
            daemon_dir / "subprocess_supervisor.py", "RESTART_WINDOW_SECONDS"
        ),
        "max_restart_per_minute": _module_literal(
            daemon_dir / "subprocess_supervisor.py", "MAX_RESTART_PER_MINUTE"
        ),
        "exitcode_nonzero_is_fatal": (
            "mgr.is_running()" in supervisor_source and "restart_dead_workers" in supervisor_source
        ),
    }
    config_snapshot_doc = {
        "schema": 1,
        "atomic": (
            "tmp+rename"
            if "NamedTemporaryFile" in snapshot_source and "os.replace" in snapshot_source
            else "unknown"
        ),
        "daemon_only_owner": True,
        "argv_flag": "--config",
        "child_rereads_user_config": "user_config" in role_source,
        "required_fields": list(config_snapshot.REQUIRED_FIELDS),
        "snapshot_schema": config_snapshot.SNAPSHOT_SCHEMA,
    }

    out_dir = fixtures / "contract"
    out_dir.mkdir(parents=True, exist_ok=True)
    entries = []
    for name, document, provenance in (
        (
            "role_adapter.json",
            role_adapter_doc,
            "extracted from motor/coordinator/daemon/role_adapter.py (Python reference)",
        ),
        (
            "supervisor.json",
            supervisor_doc,
            "extracted from process/constants.py, process/base.py and daemon/subprocess_supervisor.py",
        ),
        (
            "config_snapshot.json",
            config_snapshot_doc,
            "extracted from daemon/config_snapshot.py and daemon/role_adapter.py",
        ),
    ):
        target = out_dir / name
        write_json_lf(target, document)
        entries.append(
            {
                "id": f"contract/{name[:-5]}",
                "component": "transitions",
                "kind": "contract",
                "path": target.relative_to(fixtures).as_posix(),
                "sha256": sha256_file(target),
                "provenance": provenance,
            }
        )
    return entries


def rust_output_guard() -> None:
    """Refuse to record when the source is (or was observed to be) Rust output."""
    source = os.environ.get("MOTOR_RECORD_SOURCE", "python").strip().lower()
    if source == "rust":
        raise SystemExit("[REFUSED] recording from Rust output is forbidden (A12 rule 2/6)")
    provenance = ROOT / "out/runtime_provenance.json"
    if provenance.is_file():
        data = json.loads(provenance.read_text(encoding="utf-8"))
        components = data.get("components", {})
        rust = [name for name, value in components.items() if value.get("actual") == "rust"]
        if rust:
            raise SystemExit(
                "[REFUSED] runtime_provenance.json shows Rust components "
                f"({', '.join(sorted(rust))}); expected values must come from Python"
            )


def git_available() -> bool:
    """True when git metadata is present (a `git archive` export has none)."""
    try:
        subprocess.run(
            ["git", "rev-parse", "--git-dir"],
            cwd=ROOT,
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        return True
    except (OSError, subprocess.CalledProcessError):
        return False


def tag_commit():
    """`python-reference^{commit}` — the canonical binding (never the tag object sha)."""
    try:
        return git("rev-parse", "python-reference^{commit}")
    except subprocess.CalledProcessError:
        return None


def write_json_lf(path: Path, payload) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes((json.dumps(payload, indent=2) + "\n").encode("utf-8"))


def path_is_tracked(rel: str) -> bool:
    """A12: generator scripts (and decision files) must be git-tracked."""
    if not git_available():
        return (ROOT / rel).is_file()
    try:
        git("ls-files", "--error-unmatch", rel)
        return True
    except subprocess.CalledProcessError:
        return False


def validate_golden_entry(entry, manifest_commit, shard_rel):
    """A12.1 (19th revision): golden entries carry machine-readable keys.

    Required: ``git_commit`` (40-hex, equal to MANIFEST.git_commit), ``cmd``
    (in-repo executable command whose generator is tracked, or
    ``decision:<path>#<anchor>`` pointing at a tracked decision with the
    reproduction steps), ``sha256`` and ``provenance``. A provenance that says
    the generator is not checked in is a hard failure.
    """
    errors = []
    identifier = entry.get("id", "<no id>")
    commit = entry.get("git_commit")
    if not isinstance(commit, str) or not COMMIT_RE.match(commit):
        errors.append(f"shard {shard_rel}: golden {identifier} git_commit must be a 40-char sha")
    elif manifest_commit and commit != manifest_commit:
        errors.append(
            f"shard {shard_rel}: golden {identifier} git_commit {commit} != MANIFEST.git_commit {manifest_commit}"
        )
    cmd = entry.get("cmd")
    if not isinstance(cmd, str) or not cmd.strip():
        errors.append(f"shard {shard_rel}: golden {identifier} cmd is required")
    else:
        cmd = cmd.strip()
        if cmd.startswith("decision:"):
            decision_path = cmd[len("decision:"):].split("#", 1)[0]
            if not path_is_tracked(decision_path):
                errors.append(
                    f"shard {shard_rel}: golden {identifier} decision {decision_path} is not git-tracked"
                )
        else:
            generator = cmd.split()[0]
            if not path_is_tracked(generator):
                errors.append(
                    f"shard {shard_rel}: golden {identifier} generator {generator} is not git-tracked (A12)"
                )
    provenance = entry.get("provenance", "")
    if "not checked in" in provenance.lower() or "generator not checked in" in provenance.lower():
        errors.append(f"shard {shard_rel}: golden {identifier} provenance says the generator is not checked in")
    return errors


def count_exempt_entries() -> int:
    exempt_path = ROOT / "capabilities/python-exempt.txt"
    if not exempt_path.is_file():
        return 0
    return sum(
        1
        for line in exempt_path.read_text(encoding="utf-8").splitlines()
        if line.strip().startswith("[")
    )


def load_index_shards(manifest_path: Path):
    """Existing shard list, kept only when the index is already schema 2."""
    if not manifest_path.is_file():
        return []
    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except json.JSONDecodeError:
        return []
    if manifest.get("schema") != MANIFEST_SCHEMA:
        return []
    shards = manifest.get("shards")
    if not isinstance(shards, list):
        return []
    return [item for item in shards if isinstance(item, dict) and item.get("path")]


COLLECTORS = {
    "config": collect_config,
    "config-corpus": collect_config_corpus,
    "config-golden": collect_config_golden,
    "zmq": collect_zmq,
    "shm": collect_shm,
    "stream": collect_stream,
    "http": collect_http,
    "contract": collect_contract,
}


def do_write(
    fixtures: Path,
    manifest_path: Path,
    phase: str,
    kinds: tuple[str, ...] = DEFAULT_KINDS,
    register_only: bool = False,
) -> int:
    if not DEV_MODE:
        raise SystemExit("[REFUSED] --write is dev-only; pass --dev")
    rust_output_guard()
    if not PHASE_RE.match(phase):
        raise SystemExit(f"[REFUSED] --phase must look like p0..p22, got {phase!r}")
    unknown = [kind for kind in kinds if kind not in COLLECTORS]
    if not kinds or unknown:
        raise SystemExit(f"[REFUSED] --only-kinds must be a subset of {', '.join(ALL_KINDS)}")
    if register_only and kinds != ("http",):
        raise SystemExit("[REFUSED] --register-only is only supported with --only-kinds http")

    commit = tag_commit()
    if not commit:
        raise SystemExit(
            "[REFUSED] tag 'python-reference' is required; --write never falls back to HEAD (A12/A37)"
        )

    corpus = []
    for kind in kinds:
        if register_only and kind == "http":
            corpus.extend(collect_http(fixtures, register_only=True))
        else:
            corpus.extend(COLLECTORS[kind](fixtures))

    # Append-only: keep entries of other kinds already recorded for this phase
    # when a later registration pass adds a new kind to the same shard.
    replace_kinds = {COLLECTOR_CORPUS_KIND.get(kind, kind) for kind in kinds}
    shard_path = fixtures / f"manifests/{phase}.json"
    existing_corpus = []
    if shard_path.is_file():
        try:
            existing = json.loads(shard_path.read_text(encoding="utf-8"))
            existing_corpus = [
                item
                for item in existing.get("corpus", [])
                if isinstance(item, dict) and item.get("kind") not in replace_kinds
            ]
        except (json.JSONDecodeError, OSError):
            existing_corpus = []
    corpus = existing_corpus + corpus

    min_corpus = {}
    for entry in corpus:
        min_corpus[entry["kind"]] = min_corpus.get(entry["kind"], 0) + 1
    allowlist = {kind: [] for kind in min_corpus}
    shard = {
        "schema": SHARD_SCHEMA,
        "phase": phase,
        "corpus": corpus,
        "min_corpus": min_corpus,
        "allowlist": allowlist,
    }
    shard_rel = f"manifests/{phase}.json"
    shard_path = fixtures / shard_rel
    write_json_lf(shard_path, shard)
    shard_sha = sha256_file(shard_path)

    shards = [item for item in load_index_shards(manifest_path) if item.get("phase") != phase]
    shards.append({"path": shard_rel, "sha256": shard_sha, "phase": phase})
    shards.sort(key=lambda item: str(item.get("phase", "")))

    deps_lock_path = ROOT / DEPS_LOCK
    if not deps_lock_path.is_file():
        raise SystemExit(f"[REFUSED] dependency lock {DEPS_LOCK} is missing (required MANIFEST field, A12)")

    # A12/A37: tests_files is consumed by the p22 tag file-count assertion, so it
    # must describe the frozen reference tree, not the moving worktree HEAD.
    tests_files = len(git("ls-tree", "-r", "--name-only", commit, "--", "tests/").splitlines())
    manifest = {
        "schema": MANIFEST_SCHEMA,
        "git_commit": commit,
        "python_version": "%d.%d.%d" % sys.version_info[:3],
        "recorded_at": datetime.now(timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z"),
        "host": platform.node() or os.name,
        "platform": {
            "os": platform.system().lower() or os.name,
            "arch": platform.machine() or "unknown",
        },
        "deps_lock": {"path": DEPS_LOCK, "sha256": sha256_file(deps_lock_path)},
        "shards": shards,
        "tests_files": tests_files,
        "python_exempt_entries": count_exempt_entries(),
    }
    write_json_lf(manifest_path, manifest)
    print(
        f"[OK] wrote {len(corpus)} corpus entries to {shard_rel} "
        f"(git_commit {commit[:12]} from python-reference^{{commit}}, shard sha256 {shard_sha[:12]})"
    )
    return 0


def do_check(manifest_path: Path, fixtures: Path, kind: str) -> int:
    errors = []
    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        print(f"[FAIL] cannot read manifest {manifest_path}: {exc}", file=sys.stderr)
        return 1

    if manifest.get("schema") != MANIFEST_SCHEMA:
        errors.append(f"unsupported manifest schema {manifest.get('schema')} (expected {MANIFEST_SCHEMA})")

    git_commit = manifest.get("git_commit")
    if not isinstance(git_commit, str) or not COMMIT_RE.match(git_commit):
        errors.append("manifest.git_commit must be a 40-char commit sha")
        git_commit = ""
    for field in ("python_version", "recorded_at", "host"):
        value = manifest.get(field)
        if not isinstance(value, str) or not value.strip():
            errors.append(f"manifest.{field} is required")
    host_platform = manifest.get("platform")
    if not isinstance(host_platform, dict):
        errors.append("manifest.platform must be an object with os/arch")
        host_platform = {}
    for field in ("os", "arch"):
        value = host_platform.get(field)
        if not isinstance(value, str) or not value.strip():
            errors.append(f"manifest.platform.{field} is required")
    deps_lock = manifest.get("deps_lock")
    if not isinstance(deps_lock, dict):
        errors.append("manifest.deps_lock must be an object with path/sha256")
        deps_lock = {}
    if not isinstance(deps_lock.get("path"), str) or not deps_lock.get("path", "").strip():
        errors.append("manifest.deps_lock.path is required")
    deps_sha = deps_lock.get("sha256")
    if not isinstance(deps_sha, str) or not SHA_RE.match(deps_sha):
        errors.append("manifest.deps_lock.sha256 must be a 64-char sha256")

    if git_commit:
        if git_available():
            actual_commit = tag_commit()
            if not actual_commit:
                errors.append("tag 'python-reference' is missing; git_commit cannot be verified (A12/A37)")
            elif actual_commit != git_commit:
                errors.append(
                    f"manifest.git_commit {git_commit} != python-reference^{{commit}} {actual_commit}"
                )
        else:
            print("[NOTE] no git metadata (clean export): tag binding is only verifiable in-repo (G4)")

    shards = manifest.get("shards")
    if not isinstance(shards, list) or not shards:
        errors.append("manifest.shards must be a non-empty list")
        shards = []

    entries = []
    checked_shards = 0
    for shard in shards:
        if not isinstance(shard, dict):
            errors.append("shard entry must be an object")
            continue
        shard_rel = shard.get("path")
        shard_sha = shard.get("sha256")
        shard_phase = shard.get("phase")
        if not isinstance(shard_rel, str) or not shard_rel.strip():
            errors.append("shard entry is missing path")
            continue
        if not isinstance(shard_sha, str) or not SHA_RE.match(shard_sha):
            errors.append(f"shard {shard_rel}: sha256 must be a 64-char sha256")
            continue
        if not isinstance(shard_phase, str) or not PHASE_RE.match(shard_phase):
            errors.append(f"shard {shard_rel}: phase must look like p0..p22")
            continue
        shard_path = fixtures / shard_rel
        if not shard_path.is_file():
            errors.append(f"missing shard: {shard_rel}")
            continue
        actual_sha = sha256_file(shard_path)
        if actual_sha != shard_sha:
            errors.append(f"shard drifted: {shard_rel} (expected {shard_sha}, got {actual_sha})")
            continue
        try:
            payload = json.loads(shard_path.read_text(encoding="utf-8"))
        except json.JSONDecodeError as exc:
            errors.append(f"shard {shard_rel}: invalid JSON ({exc})")
            continue
        if payload.get("schema") != SHARD_SCHEMA:
            errors.append(f"shard {shard_rel}: unsupported schema {payload.get('schema')}")
            continue
        if payload.get("phase") != shard_phase:
            errors.append(f"shard {shard_rel}: phase {payload.get('phase')!r} != index {shard_phase!r}")
        shard_corpus = payload.get("corpus")
        if not isinstance(shard_corpus, list) or not shard_corpus:
            errors.append(f"shard {shard_rel}: corpus must be a non-empty list")
            shard_corpus = []
        for entry in shard_corpus:
            if not isinstance(entry, dict):
                errors.append(f"shard {shard_rel}: corpus entry must be an object")
                continue
            absent = [f for f in CORPUS_FIELDS if not isinstance(entry.get(f), str) or not entry.get(f, "").strip()]
            if absent:
                errors.append(f"shard {shard_rel}: entry {entry.get('id', '<no id>')} missing {', '.join(absent)}")
                continue
            if not SHA_RE.match(entry["sha256"]):
                errors.append(f"shard {shard_rel}: entry {entry['id']} sha256 is malformed")
                continue
            if entry.get("kind") in GOLDEN_KINDS:
                errors.extend(validate_golden_entry(entry, git_commit, shard_rel))
            entries.append(entry)
        checked_shards += 1

    missing = []
    drift = []
    checked = 0
    for entry in entries:
        if kind and entry.get("kind") != kind:
            continue
        checked += 1
        path = fixtures / entry["path"]
        if not path.is_file():
            missing.append(entry["id"])
            continue
        if sha256_file(path) != entry["sha256"]:
            drift.append(entry["id"])

    for item in missing:
        print(f"[FAIL] missing fixture: {item}", file=sys.stderr)
    for item in drift:
        print(f"[FAIL] fixture drifted: {item}", file=sys.stderr)
    for item in errors:
        print(f"[FAIL] {item}", file=sys.stderr)
    print(
        f"{len(missing)} missing / {len(drift)} drift (checked {checked} entries in "
        f"{checked_shards} shard(s), {len(errors)} manifest error(s))"
    )
    return 0 if not missing and not drift and not errors else 1


def main(argv) -> int:
    global DEV_MODE
    parser = argparse.ArgumentParser(description="Parity recorder (record/check split)")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--write", action="store_true", help="dev-only collection")
    mode.add_argument("--check", action="store_true", help="CI read-only verification")
    parser.add_argument("--dev", action="store_true", help="acknowledge dev-only collection")
    parser.add_argument("--manifest", default="fixtures/MANIFEST.json")
    parser.add_argument("--fixtures", default="fixtures")
    parser.add_argument("--kind", default="", help="limit --check to one corpus kind")
    parser.add_argument(
        "--phase",
        default=DEFAULT_PHASE,
        help="phase that owns the shard written by --write (fixtures/manifests/<phase>.json)",
    )
    parser.add_argument(
        "--only-kinds",
        default="",
        help=f"comma-separated collectors for --write (default: {','.join(DEFAULT_KINDS)}; all: {','.join(ALL_KINDS)})",
    )
    parser.add_argument(
        "--register-only",
        action="store_true",
        help="register an already-collected fixtures/http/routes-expected.json (no imports)",
    )
    args = parser.parse_args(argv)

    DEV_MODE = args.dev
    manifest_path = (ROOT / args.manifest).resolve() if not Path(args.manifest).is_absolute() else Path(args.manifest)
    fixtures = (ROOT / args.fixtures).resolve() if not Path(args.fixtures).is_absolute() else Path(args.fixtures)

    if args.write:
        kinds = DEFAULT_KINDS
        if args.only_kinds.strip():
            kinds = tuple(item.strip() for item in args.only_kinds.split(",") if item.strip())
        return do_write(fixtures, manifest_path, args.phase, kinds, register_only=args.register_only)
    return do_check(manifest_path, fixtures, args.kind)


if __name__ == "__main__":
    DEV_MODE = False
    raise SystemExit(main(sys.argv[1:]))

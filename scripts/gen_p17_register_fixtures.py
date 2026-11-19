#!/usr/bin/env python3
# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""Generate the p17 register-CLI fixture from the frozen Python reference.

Dev-only (A10/A12): loads `motor/coordinator/register.py` by path (stdlib only,
no `motor` package import needed), introspects the parser built by
`parse_args`, and records the payloads produced by the reference functions.
Expected values never come from the Rust implementation.

    python -I scripts/gen_p17_register_fixtures.py --out fixtures/p17/register_cli.json
"""

from __future__ import annotations

import argparse
import contextlib
import importlib.util
import io
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REFERENCE = "motor/coordinator/register.py"
OUT_DEFAULT = "fixtures/p17/register_cli.json"
CMD = "python -I scripts/gen_p17_register_fixtures.py --out fixtures/p17/register_cli.json"

CASE_ARGV = {
    "set": [
        "set",
        "--prefill",
        "10.10.0.11:8000,10.10.0.12:8000",
        "--decode",
        "10.10.0.20:9000",
        "--kv-events-port",
        "30000",
        "--kv-replay-port",
        "31000",
        "--model-name",
        "qwen2",
        "--engine-type",
        "vllm",
        "--no-health-check",
        "--coordinator",
        "http://10.0.0.1",
        "--mgmt-port",
        "1030",
    ],
    "add": [
        "add",
        "--prefill",
        "10.10.0.13:8000",
        "--model-name",
        "qwen2",
        "--no-health-check",
    ],
    "del-endpoints": [
        "del",
        "--prefill",
        "10.10.0.11:8000,10.10.0.12:8000",
    ],
    "del-ids": ["del", "--id", "1234", "--id", "5678"],
    "list": ["list"],
}

ERROR_ARGV = {
    "bad-action": ["bogus"],
    "del-without-targets": ["del"],
    "list-with-groups": ["list", "--prefill", "10.10.0.11:8000"],
    "id-with-set": ["set", "--prefill", "10.10.0.11:8000", "--id", "4"],
    "invalid-int": ["set", "--prefill", "10.10.0.11:8000", "--timeout", "x"],
    "kv-port-out-of-range": [
        "set",
        "--prefill",
        "10.10.0.11:8000",
        "--kv-events-port",
        "0",
    ],
    "kv-port-count": [
        "set",
        "--prefill",
        "10.10.0.11:8000",
        "--prefill",
        "10.10.0.12:8000",
        "--kv-events-port",
        "30000",
    ],
}

ID_EXAMPLES = [
    ("prefill", "10.10.0.11:8000"),
    ("prefill", "10.10.0.12:8000,10.10.0.11:8000"),
    ("decode", "10.10.0.20:9000,10.10.0.21:9000"),
]


def load_reference():
    path = ROOT / REFERENCE
    spec = importlib.util.spec_from_file_location("motor_register_reference", path)
    if spec is None or spec.loader is None:
        raise SystemExit(f"cannot load {path}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def capture_parser(reference) -> argparse.ArgumentParser:
    """Build the real parser by running `parse_args` with a recording proxy."""
    real_argparse = reference.argparse
    captured = {}

    class Proxy:
        def __getattr__(self, name):
            return getattr(real_argparse, name)

        def ArgumentParser(self, *args, **kwargs):
            parser = real_argparse.ArgumentParser(*args, **kwargs)
            captured["parser"] = parser
            return parser

    reference.argparse = Proxy()
    try:
        reference.parse_args(["set", "--prefill", "127.0.0.1:1", "--no-health-check"])
    finally:
        reference.argparse = real_argparse
    return captured["parser"]


def describe_action(action) -> dict:
    if isinstance(action, argparse._HelpAction):
        kind = "help"
    elif not action.option_strings:
        kind = "positional"
    elif isinstance(action, argparse._AppendAction):
        kind = "append"
    elif isinstance(action, argparse._StoreTrueAction):
        kind = "store_true"
    else:
        kind = "store"
    default = action.default
    if default is argparse.SUPPRESS:
        default = "==SUPPRESS=="
    return {
        "dest": action.dest,
        "option_strings": list(action.option_strings),
        "default": default,
        "choices": list(action.choices) if action.choices else None,
        "metavar": action.metavar,
        "type_name": "int" if action.type is int else "str",
        "kind": kind,
        "nargs": action.nargs,
    }


def capture_error(reference, argv: list[str]) -> dict:
    stderr = io.StringIO()
    try:
        with contextlib.redirect_stderr(stderr):
            reference.parse_args(argv)
    except SystemExit as exc:
        message = ""
        for line in stderr.getvalue().splitlines():
            if "error: " in line:
                message = line.split("error: ", 1)[1]
        return {"argv": argv, "exit_code": exc.code, "message": message}
    raise SystemExit(f"expected {argv!r} to fail validation")


def build_case(reference, case_id: str, argv: list[str]) -> dict:
    args = reference.parse_args(argv)
    mgmt_url = f"{args.coordinator.rstrip('/')}:{args.mgmt_port}"
    if args.action == "list":
        headers = reference._load_mgmt_headers("")
        return {
            "id": case_id,
            "argv": argv,
            "action": args.action,
            "model_name": None,
            "method": "GET",
            "url": f"{mgmt_url}/instances",
            "headers": headers,
            "payload": None,
        }
    model_name = None if args.action == "del" else reference.resolve_model_name(args)
    instances = reference.build_instances(args, model_name)
    return {
        "id": case_id,
        "argv": argv,
        "action": args.action,
        "model_name": model_name,
        "method": "POST",
        "url": f"{mgmt_url}/instances/refresh",
        "headers": reference._load_mgmt_headers(""),
        "payload": {"event": args.action, "instances": instances},
    }


def build(reference) -> dict:
    parser = capture_parser(reference)
    parameters = [describe_action(action) for action in parser._actions]
    if len(parameters) != 15:
        raise SystemExit(f"expected 15 parser actions, got {len(parameters)}")
    key = "secret"
    with tempfile.NamedTemporaryFile(
        "w", delete=False, encoding="utf-8", newline="\n"
    ) as handle:
        handle.write(key + "\n")
        key_path = handle.name
    try:
        auth_headers = reference._load_mgmt_headers(key_path)
    finally:
        os.unlink(key_path)
    return {
        "schema": 1,
        "generated_by": "scripts/gen_p17_register_fixtures.py",
        "git_commit": subprocess.check_output(
            ["git", "rev-parse", "python-reference^{commit}"],
            cwd=str(ROOT),
            text=True,
        ).strip(),
        "cmd": CMD,
        "reference_file": REFERENCE,
        "python_version": sys.version.split()[0],
        "constants": {
            "DEFAULT_BASE_URL": reference.DEFAULT_BASE_URL,
            "DEFAULT_MGMT_PORT": reference.DEFAULT_MGMT_PORT,
            "MGMT_API_KEY_HEADER": reference.MGMT_API_KEY_HEADER,
            "HEALTH_TIMEOUT_SEC": reference.HEALTH_TIMEOUT_SEC,
            "STANDALONE_ID_NAMESPACE": reference.STANDALONE_ID_NAMESPACE,
            "STANDALONE_ID_MASK": reference.STANDALONE_ID_MASK,
            "ACTIONS": list(reference.ACTIONS),
        },
        "parameters": parameters,
        "auth_header_example": {
            "key": key,
            "headers": auth_headers,
        },
        "id_examples": [
            {
                "role": role,
                "group": group,
                "expected_id": reference.derive_instance_id(role, group),
            }
            for role, group in ID_EXAMPLES
        ],
        "cases": [
            build_case(reference, case_id, argv)
            for case_id, argv in CASE_ARGV.items()
        ],
        "errors": [
            capture_error(reference, argv)
            for argv in ERROR_ARGV.values()
        ],
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", default=OUT_DEFAULT)
    args = parser.parse_args(argv)
    reference = load_reference()
    payload = build(reference)
    out = Path(args.out)
    if not out.is_absolute():
        out = ROOT / out
    out.parent.mkdir(parents=True, exist_ok=True)
    text = json.dumps(payload, indent=2, sort_keys=True, ensure_ascii=False) + "\n"
    with out.open("w", encoding="utf-8", newline="\n") as handle:
        handle.write(text)
    print(
        f"[OK] wrote {out} ({len(payload['parameters'])} parameters, "
        f"{len(payload['cases'])} cases, {len(payload['errors'])} error cases)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

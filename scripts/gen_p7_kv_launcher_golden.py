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

"""Freeze the p7 KV payload launcher golden (A12/A36).

Drives the frozen Python reference lifecycles with a capture supervisor and
records, per payload kind, the Motor-side launch decision (config path, env
offsets, port/argv) plus the Rust launcher contract: the frozen `python3 -c`
literal, its sha256, the exact argv tokens, argv[0] title and final env.

The Python `-m <motor module>` argv is replaced by the frozen literal because a
cutover image must not ship an importable Motor module; everything else
(config file, env offsets, `--config`/`--port`) is copied from the reference.

Usage (on the Linux gate interpreter):
    python scripts/gen_p7_kv_launcher_golden.py --out fixtures/p7/kv_launcher_golden.json
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import socket
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from motor.config.node_manager import KVCacheStoreConfig  # noqa: E402
from motor.node_manager.core.services.memcache import lifecycle as memcache_lifecycle  # noqa: E402
from motor.node_manager.core.services.mooncake import lifecycle as mooncake_lifecycle  # noqa: E402

REFERENCE_COMMIT = "bed3374ca0bd41b06dba99381a52d90cb5b7c62e"
CONF_PLACEHOLDER = "{conf_root}"
PYTHON_PLACEHOLDER = "{python}"

MEMCACHE_LS_LITERAL = (
    "import threading;from memcache_hybrid import DistributedObjectStore;"
    "DistributedObjectStore().init(0);threading.Event().wait()"
)
MOONCAKE_BOOTSTRAP_LITERAL = (
    "import logging,sys,runpy\n"
    "logging.basicConfig(stream=sys.stderr,level=logging.INFO,"
    'format="[mooncake store bootstrap] %(asctime)s %(levelname)s %(message)s")\n'
    "try:\n"
    "    import acl\n"
    "    acl.init()\n"
    "    acl.rt.set_device(0)\n"
    "except Exception as exc:\n"
    '    logging.getLogger("motor.mooncake.store_bootstrap").warning('
    '"ACL context init failed (non-fatal): %s",exc)\n'
    'runpy.run_module("mooncake.mooncake_store_service",run_name="__main__")'
)
MOONCAKE_TCP_LITERAL = (
    'import runpy;runpy.run_module("mooncake.mooncake_store_service",run_name="__main__")'
)

BASE_ENV = {
    "PATH": "/usr/bin:/bin",
    "HOME": "/root",
    "POD_IP": "10.9.9.9",
}


class Capture:
    """subprocess.Popen replacement that records the launch instead of spawning."""

    records: list[dict] = []

    def __init__(self, argv, shell=None, env=None, **kwargs):  # noqa: ARG002
        self.argv = list(argv)
        self.env = dict(env) if env is not None else None
        self.returncode = None
        self.pid = 4242
        Capture.records.append({"argv": self.argv, "env": self.env})

    def poll(self):
        return None

    def wait(self, timeout=None):  # noqa: ARG002
        return 0


def _pin(environ: dict) -> None:
    os.environ.clear()
    os.environ.update(environ)


def _conf(backend: str, **overrides) -> KVCacheStoreConfig:
    config = KVCacheStoreConfig(
        enable=True,
        backend=backend,
        service="kvs-master.svc",
        port=50088,
        local_config_path=f"{CONF_PLACEHOLDER}/conf/mmc-local-inprocess.conf",
    )
    for key, value in overrides.items():
        setattr(config, key, value)
    return config


def _memcache_case() -> dict:
    Capture.records = []
    _pin(dict(BASE_ENV))
    original_exists = memcache_lifecycle.os.path.exists
    original_popen = memcache_lifecycle.subprocess.Popen
    memcache_lifecycle.os.path.exists = lambda path: True
    memcache_lifecycle.subprocess.Popen = Capture
    try:
        service = memcache_lifecycle.LocalService(
            hardware_type="800I-A3",
            kv_cache_store_config=_conf("memcache", local_service_mode="standalone"),
            local_world_size=1,
            restart_local_service=True,
        )
        service.pull()
    finally:
        memcache_lifecycle.os.path.exists = original_exists
        memcache_lifecycle.subprocess.Popen = original_popen
    record = Capture.records[-1]
    return {
        "id": "memcache-ls",
        "kind": "memcache-ls",
        "hardware_type": "800I-A3",
        "config": {
            "enable": True,
            "backend": "memcache",
            "service": "kvs-master.svc",
            "port": 50088,
            "local_service_mode": "standalone",
            "local_config_path": f"{CONF_PLACEHOLDER}/conf/mmc-local-inprocess.conf",
        },
        "env": dict(BASE_ENV),
        "python_argv": record["argv"],
        "python_env": record["env"],
        "expected": {
            "argv": [
                PYTHON_PLACEHOLDER,
                "-c",
                MEMCACHE_LS_LITERAL,
            ],
            "argv0": "LocalService",
            "env": record["env"],
            "config_path": None,
            "config_contents": None,
            "literal_sha256": hashlib.sha256(MEMCACHE_LS_LITERAL.encode()).hexdigest(),
        },
    }


def _mooncake_case(
    case_id: str,
    kind: str,
    hardware_type: str,
    protocol: str,
    env_extra: dict,
    *,
    bootstrap: bool,
) -> dict:
    Capture.records = []
    env = dict(BASE_ENV)
    env.update(env_extra)
    input_env = dict(env)
    input_env["CONFIG_PATH"] = f"{CONF_PLACEHOLDER}/conf"
    _pin(env)
    with tempfile.TemporaryDirectory(prefix="p7-kv-golden-") as conf_root:
        expected_config_path = f"{CONF_PLACEHOLDER}/conf/mooncake_store_config.json"
        real_root = Path(conf_root) / "conf"
        real_root.mkdir(parents=True, exist_ok=True)
        os.environ["CONFIG_PATH"] = str(real_root)

        original_popen = mooncake_lifecycle.subprocess.Popen
        original_sleep = mooncake_lifecycle.time.sleep
        mooncake_lifecycle.subprocess.Popen = Capture
        mooncake_lifecycle.time.sleep = lambda seconds: None
        try:
            service = mooncake_lifecycle.MooncakeStoreService(
                hardware_type=hardware_type,
                kv_cache_store_config=_conf(
                    "mooncake",
                    store_mode="standalone",
                    protocol=protocol,
                    metadata_server="P2PHANDSHAKE",
                    device_name="",
                    global_segment_size="600GB",
                    store_http_port=0,
                ),
                restart_local_service=True,
            )
            service._start_locked()
        finally:
            mooncake_lifecycle.subprocess.Popen = original_popen
            mooncake_lifecycle.time.sleep = original_sleep
        contents = (real_root / "mooncake_store_config.json").read_text(encoding="utf-8")
        real_config_path = str(real_root / "mooncake_store_config.json")
        record = Capture.records[-1]
        record = {
            "argv": record["argv"],
            "env": {
                key: value.replace(conf_root, CONF_PLACEHOLDER)
                for key, value in (record["env"] or {}).items()
            },
        }
    python_argv = [
        token.replace(real_config_path, f"{CONF_PLACEHOLDER}/conf/mooncake_store_config.json")
        for token in record["argv"]
    ]
    literal = MOONCAKE_BOOTSTRAP_LITERAL if bootstrap else MOONCAKE_TCP_LITERAL
    tail = python_argv[3:]  # drop interpreter, "-m", bootstrap module
    expected_argv = [PYTHON_PLACEHOLDER, "-c", literal, *tail]
    return {
        "id": case_id,
        "kind": kind,
        "hardware_type": hardware_type,
        "config": {
            "enable": True,
            "backend": "mooncake",
            "service": "kvs-master.svc",
            "port": 50088,
            "store_mode": "standalone",
            "protocol": protocol,
            "metadata_server": "P2PHANDSHAKE",
            "device_name": "",
            "global_segment_size": "600GB",
            "store_http_port": 0,
        },
        "env": input_env,
        "python_argv": python_argv,
        "python_env": record["env"],
        "expected": {
            "argv": expected_argv,
            "argv0": None,
            "env": record["env"],
            "config_path": expected_config_path,
            "config_contents": contents,
            "literal_sha256": hashlib.sha256(literal.encode()).hexdigest(),
        },
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", required=True)
    args = parser.parse_args()
    cases = [
        _memcache_case(),
        _mooncake_case(
            "mooncake-ascend-850",
            "mooncake-ascend-850",
            "Ascend950",
            "ascend",
            {
                "HIXL_LISTEN_PORT": "36666",
                "ASCEND_GLOBAL_RESOURCE_CONFIG": '{"protocol_desc": "uboe"}',
                "ASCEND_SLOG_PRINT_TO_STDOUT": "0",
            },
            bootstrap=True,
        ),
        _mooncake_case(
            "mooncake-ascend-850-bare",
            "mooncake-ascend-850",
            "Ascend950",
            "ascend",
            {},
            bootstrap=True,
        ),
        _mooncake_case(
            "mooncake-ascend-800i",
            "mooncake-ascend-800i",
            "800I-A3",
            "ascend",
            {"HCCL_NPU_SOCKET_PORT_RANGE": "17000-17100"},
            bootstrap=True,
        ),
        _mooncake_case(
            "mooncake-tcp",
            "mooncake-tcp",
            "800I-A3",
            "http",
            {},
            bootstrap=False,
        ),
    ]
    document = {
        "schema": 1,
        "phase": "p7",
        "reference_commit": REFERENCE_COMMIT,
        "provenance": (
            "generated from the frozen Python reference (tag python-reference) by driving "
            "memcache LocalService.pull and MooncakeStoreService._start_locked with a capture "
            "Popen; records the Motor-side config/env decision plus the Rust launcher contract "
            "(frozen python3 -c literal sha256, argv tokens, argv[0] title, store config bytes)"
        ),
        "conf_placeholder": CONF_PLACEHOLDER,
        "python_placeholder": PYTHON_PLACEHOLDER,
        "startup_grace_sec": mooncake_lifecycle._STARTUP_GRACE_SEC,
        "base_env": BASE_ENV,
        "cases": cases,
    }
    path = Path(args.out)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {path} ({len(cases)} cases)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

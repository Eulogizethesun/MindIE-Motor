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

"""Freeze the p7 Yuanrong lifecycle golden (A12).

Drives the frozen Python reference `YuanrongService` (argv, client env, log
root, ETCD validation, process matching) and records the restart backoff and
timeout constants. `cargo test -p motor-node-manager --features aux --test
yuanrong_lifecycle` replays every record.

Usage (on the Linux gate interpreter):
    python scripts/gen_p7_yuanrong_golden.py --out fixtures/p7/yuanrong_golden.json
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from motor.config.node_manager import (  # noqa: E402
    KVCacheStoreConfig,
    YuanrongWorkerLauncherConfig,
    _validate_yuanrong_etcd_address,
)
from motor.node_manager.core.services.yuanrong import lifecycle as yuanrong  # noqa: E402

REFERENCE_COMMIT = "bed3374ca0bd41b06dba99381a52d90cb5b7c62e"
LOG_PLACEHOLDER = "{log_root}"
LOG_ROOT = "/var/log/p7"

BASE_ENV = {
    "PATH": "/usr/bin:/bin",
    "HOME": "/root",
}


def _config(start_args=None, worker_args=None, **overrides) -> KVCacheStoreConfig:
    config = KVCacheStoreConfig(
        enable=True,
        backend="yuanrong",
        etcd_address="",
        worker_port=31501,
        shared_memory_size_mb=4096,
        worker_launcher=YuanrongWorkerLauncherConfig(
            start_args=list(start_args or []),
            worker_args=list(worker_args or []),
        ),
    )
    for key, value in overrides.items():
        setattr(config, key, value)
    return config


def _pin(env: dict) -> None:
    os.environ.clear()
    os.environ.update(env)


class RecordingEnv(dict):
    """os.environ replacement that records every explicit assignment."""

    def __init__(self, data: dict):
        super().__init__(data)
        self.assignments: list[tuple[str, str]] = []

    def __setitem__(self, key, value):
        super().__setitem__(key, value)
        self.assignments.append((key, str(value)))

    def setdefault(self, key, default=None):
        if key not in self:
            self[key] = default
        return self[key]


def _case(
    case_id: str,
    env: dict,
    config: KVCacheStoreConfig,
) -> dict:
    _pin(dict(BASE_ENV))
    if env.get("MOTOR_LOG_PATH"):
        _pin({**BASE_ENV, **{k: v.replace(LOG_PLACEHOLDER, LOG_ROOT) for k, v in env.items()}})
    else:
        _pin({**BASE_ENV, **env})
    before = dict(os.environ)
    original_makedirs = yuanrong.os.makedirs
    original_environ = yuanrong.os.environ
    recorder = RecordingEnv(before)
    yuanrong.os.makedirs = lambda *args, **kwargs: None
    yuanrong.os.environ = recorder
    try:
        service = yuanrong.YuanrongService(kv_cache_store_config=config, restart_worker=True)
        argv = service._build_cmd()
        service._export_client_env()
        assigned = dict(recorder.assignments)
        removed = sorted(key for key in before if key not in recorder)
        log_root = service._log_root
        role_home = service._role_home
        worker_address = service._worker_address
        etcd_address = service._etcd_address
        shared_memory_size_mb = service._shared_memory_size_mb
    finally:
        yuanrong.os.makedirs = original_makedirs
        yuanrong.os.environ = original_environ
    normalize = lambda value: value.replace(LOG_ROOT, LOG_PLACEHOLDER)
    stop_argv = ["dscli", "stop", "--worker_address", worker_address]
    return {
        "id": case_id,
        "env": {
            key: normalize(value) if isinstance(value, str) else value
            for key, value in env.items()
        },
        "config": {
            "enable": config.enable,
            "backend": config.backend,
            "etcd_address": config.etcd_address,
            "worker_port": config.worker_port,
            "shared_memory_size_mb": config.shared_memory_size_mb,
            "start_args": config.worker_launcher.start_args,
            "worker_args": config.worker_launcher.worker_args,
        },
        "expected": {
            "argv": [normalize(token) for token in argv],
            "stop_argv": [normalize(token) for token in stop_argv],
            "worker_address": worker_address,
            "etcd_address": etcd_address,
            "shared_memory_size_mb": shared_memory_size_mb,
            "log_root": normalize(log_root),
            "role_home": normalize(role_home),
            "client_log_dir": normalize(os.path.join(log_root, os.environ.get("ROLE", "worker"), "client")),
            "client_env": {key: normalize(value) for key, value in assigned.items()},
            "removed_env": removed,
        },
    }


def main() -> int:
    global LOG_ROOT
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", required=True)
    parser.add_argument("--log-root", default=LOG_ROOT)
    args = parser.parse_args()
    LOG_ROOT = args.log_root

    start_args = [
        {"max_clients": 1000},
        {"timeout": 10.5},
        {"verbose": True},
        {"role": None},
    ]
    worker_args = [{"enable_metrics": True}, {"log_level": "INFO"}]

    cases = [
        _case(
            "env-and-argv",
            {
                "POD_IP": "10.1.2.3",
                "ETCD_ADDRESS": "etcd-1:2379,etcd-2:2379",
                "MOTOR_LOG_PATH": f"{LOG_PLACEHOLDER}/motor.log",
                "ROLE": "prefill",
                "LD_LIBRARY_PATH": "/opt/lib:/usr/local/lib",
                "GOOGLE_LOGTOSTDERR": "1",
                "GOOGLE_ALSOLOGTOSTDERR": "1",
            },
            _config(start_args, worker_args),
        ),
        _case(
            "log-root-model-service",
            {
                "POD_IP": "10.1.2.4",
                "MOTOR_LOG_ROOT_PATH": "/data/log",
                "MODEL_NAME": "model-a",
                "SERVICE_ID": "svc-1",
                "ETCD_ADDRESS": "127.0.0.1:2379",
                "ROLE": "decode",
            },
            _config(),
        ),
        _case(
            "log-root-default",
            {
                "HOST_IP": "10.1.2.5",
                "MODEL_NAME": "model-a",
                "ETCD_ADDRESS": "127.0.0.1:2379",
            },
            _config(),
        ),
    ]

    etcd_cases = []
    for address in [
        "etcd-1:2379",
        "etcd-1:2379,etcd-2:2379",
        "127.0.0.1:2379",
        "[::1]:2379",
        "my.etcd.service:2379",
        "",
        "etcd-1",
        "etcd-1:0",
        "etcd-1:70000",
        "etcd-1:2379,",
        "bad_host_:2379",
        "-bad:2379",
        "[not-v6]:2379",
    ]:
        try:
            _validate_yuanrong_etcd_address(address)
            etcd_cases.append({"address": address, "ok": True})
        except Exception:  # noqa: BLE001 - reference rejects with ValueError
            etcd_cases.append({"address": address, "ok": False})

    command_cases = [
        {
            "command": "/usr/bin/datasystem_worker --worker_address=10.1.2.3:31501 --v=1",
            "address": "10.1.2.3:31501",
            "matches": True,
        },
        {
            "command": "datasystem_worker --worker_address 10.1.2.3:31501",
            "address": "10.1.2.3:31501",
            "matches": True,
        },
        {
            "command": "datasystem_worker --worker_address=10.1.2.3:31502",
            "address": "10.1.2.3:31501",
            "matches": False,
        },
        {
            "command": "/dsworker/datasystem_worker --worker_address=10.1.2.3:31501",
            "address": "10.1.2.3:31501",
            "matches": True,
        },
        {
            "command": "python -m datasystem_worker --worker_address=10.1.2.3:31501",
            "address": "10.1.2.3:31501",
            "matches": False,
        },
        {
            "command": "'/usr/bin/datasystem_worker' '--worker_address=10.1.2.3:31501'",
            "address": "10.1.2.3:31501",
            "matches": True,
        },
    ]

    backoff = [
        {"failures": failures, "seconds": min(10 * (2 ** min(failures - 1, 5)), 300)}
        for failures in range(1, 9)
    ]

    invalid_args = []
    for records in [
        [{"w": 1}],
        [{"worker_address": "x"}],
        [{"-bad": 1}],
        [{"two": 1, "three": 2}],
        [{"list": [1, 2]}],
        [{"space name": 1}],
    ]:
        try:
            yuanrong.YuanrongService._expand_args(records, "worker_launcher.start_args")
            invalid_args.append({"records": records, "ok": True})
        except Exception:  # noqa: BLE001 - reference rejects with ValueError
            invalid_args.append({"records": records, "ok": False})

    document = {
        "schema": 1,
        "phase": "p7",
        "reference_commit": REFERENCE_COMMIT,
        "provenance": (
            "generated from the frozen Python reference YuanrongService: _build_cmd argv, "
            "_export_client_env diff, _log_root/_role_home, _validate_yuanrong_etcd_address, "
            "_command_matches_worker, restart backoff and timeout constants"
        ),
        "log_placeholder": LOG_PLACEHOLDER,
        "constants": {
            "default_log_root": yuanrong.DEFAULT_LOG_ROOT,
            "restart_backoff_base_s": yuanrong.RESTART_BACKOFF_BASE_S,
            "restart_backoff_max_s": yuanrong.RESTART_BACKOFF_MAX_S,
            "worker_ready_timeout_s": yuanrong.WORKER_READY_TIMEOUT_S,
            "worker_stop_timeout_s": yuanrong.WORKER_STOP_TIMEOUT_S,
            "worker_kill_timeout_s": yuanrong.WORKER_KILL_TIMEOUT_S,
        },
        "cases": cases,
        "etcd_cases": etcd_cases,
        "command_cases": command_cases,
        "backoff": backoff,
        "invalid_args": invalid_args,
        "base_env": BASE_ENV,
    }
    path = Path(args.out)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {path} ({len(cases)} cases, {len(etcd_cases)} etcd samples)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

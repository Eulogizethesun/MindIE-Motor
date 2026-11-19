# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""p6 frozen wire-message golden.

The fixture is generated from the frozen Python reference by
``scripts/gen_p6_messages_golden.py`` and consumed by
``cargo test -p motor-node-manager --test messages``. This module proves the
fixture is Python-derived (round-trips through the pydantic models) and that
its A12 registration (shard sha256 + MANIFEST pointer) still holds.
"""

from __future__ import annotations

import hashlib
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from motor.common.resources.http_msg_spec import (  # noqa: E402
    HeartbeatMsg,
    RegisterMsg,
    ReregisterMsg,
    StartCmdMsg,
)

FIXTURES = ROOT / "fixtures"
GOLDEN_PATH = FIXTURES / "p6" / "messages.json"
SHARD_PATH = FIXTURES / "manifests" / "p6.json"
MANIFEST_PATH = FIXTURES / "MANIFEST.json"

MODELS = {
    "register": RegisterMsg,
    "reregister": ReregisterMsg,
    "start_cmd": StartCmdMsg,
    "heartbeat": HeartbeatMsg,
}


def _golden() -> dict:
    return json.loads(GOLDEN_PATH.read_text(encoding="utf-8"))


def test_golden_round_trips_through_the_python_models():
    golden = _golden()
    assert set(golden["samples"]) == set(MODELS)
    for name, model in MODELS.items():
        sample = golden["samples"][name]
        instance = model(**sample["json"])
        dumped = instance.model_dump(mode="json")
        assert dumped == sample["json"], name
        compact = json.dumps(dumped, separators=(",", ":"), ensure_ascii=False)
        assert compact == sample["compact"], name


def test_golden_is_registered_with_the_frozen_commit():
    golden = _golden()
    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
    assert golden["git_commit"] == manifest["git_commit"]

    shard = json.loads(SHARD_PATH.read_text(encoding="utf-8"))
    entries = [entry for entry in shard["corpus"] if entry["path"] == "p6/messages.json"]
    assert len(entries) == 1
    entry = entries[0]
    assert entry["kind"] == "conformance-golden"
    assert entry["git_commit"] == manifest["git_commit"]
    assert entry["sha256"] == hashlib.sha256(GOLDEN_PATH.read_bytes()).hexdigest()

    registered = [
        shard_entry
        for shard_entry in manifest["shards"]
        if shard_entry["path"] == "manifests/p6.json"
    ]
    assert len(registered) == 1
    assert registered[0]["phase"] == "p6"
    assert registered[0]["sha256"] == hashlib.sha256(SHARD_PATH.read_bytes()).hexdigest()

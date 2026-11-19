# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""Write the p8 assembler snapshot with the frozen Python `EtcdClient` (p8 gate).

`scripts/p8_gate.sh` starts (or reuses) a single-node etcd 3.5.17 and runs this
script, then runs `cargo test -p motor-controller --test etcd_restore`. The
Rust test restores `/controller/instance_assembler/state` through
`EtcdAssemblerStore`, which is the "Python-written snapshot restored by Rust"
assertion. Namespace/job name come from `POD_NAMESPACE`/`JOB_NAME` exactly as
both implementations do.
"""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from motor.common.etcd.etcd_client import EtcdClient  # noqa: E402
from motor.common.etcd.persistent_state import PersistentState  # noqa: E402
from motor.config.etcd import EtcdConfig  # noqa: E402
from motor.config.tls_config import TLSConfig  # noqa: E402
import importlib.util  # noqa: E402

_SPEC = importlib.util.spec_from_file_location(
    "gen_p8_assembler_snapshot", ROOT / "scripts" / "gen_p8_assembler_snapshot.py"
)
if _SPEC is None or _SPEC.loader is None:  # pragma: no cover - packaging guard
    raise SystemExit("cannot load scripts/gen_p8_assembler_snapshot.py")
_MODULE = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(_MODULE)
build_state = _MODULE.build_state

PREFIX = "/controller/instance_assembler"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", default=os.environ.get("P8_ETCD_HOST", "127.0.0.1"))
    parser.add_argument("--port", type=int, default=int(os.environ.get("P8_ETCD_PORT", "2379")))
    args = parser.parse_args()

    config = EtcdConfig(
        etcd_host=args.host,
        etcd_port=args.port,
        etcd_timeout=5,
        etcd_lb_policy="round_robin",
        enable_etcd_persistence=True,
    )
    client = EtcdClient(etcd_config=config, tls_config=TLSConfig())
    try:
        state = build_state()
        written = client.persist_data(PREFIX, {"state": state.model_dump()})
        print(f"P8_ETCD_SNAPSHOT_WRITTEN={written}")
        if not written:
            return 1
        restored = client.restore_data(PREFIX, PersistentState)
        payload = (restored or {}).get("state")
        if not isinstance(payload, PersistentState) or not payload.is_valid():
            print("P8_ETCD_SNAPSHOT_PYTHON_RESTORE=failed")
            return 1
        print(
            "P8_ETCD_SNAPSHOT_PYTHON_RESTORE=ok "
            f"version={payload.version} ins_id_cnt={payload.data.get('ins_id_cnt')}"
        )
        return 0
    finally:
        client.close()


if __name__ == "__main__":
    raise SystemExit(main())

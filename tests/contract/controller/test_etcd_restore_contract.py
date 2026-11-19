# Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.
"""p8 contract theme: ETCD restore (live single-node etcd, never skipped)."""

import os
import sys

from controller_support import ROOT, cargo_test

if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))


class TestEtcdRestoreContract:
    def test_rust_restores_the_python_written_snapshot(self):
        # `scripts/p8_gate.sh` starts (or reuses) etcd and writes the snapshot
        # with the frozen Python EtcdClient before pytest runs.
        assert os.environ.get("P8_ETCD_ENDPOINT"), (
            "P8_ETCD_ENDPOINT must be set by scripts/p8_gate.sh; the etcd_restore "
            "gate is never skipped"
        )
        cargo_test("etcd_restore")

    def test_python_can_still_restore_the_same_state(self):
        from motor.common.etcd.etcd_client import EtcdClient
        from motor.common.etcd.persistent_state import PersistentState
        from motor.config.etcd import EtcdConfig
        from motor.config.tls_config import TLSConfig

        host_port = os.environ["P8_ETCD_ENDPOINT"].replace("http://", "").rstrip("/")
        host, port = host_port.rsplit(":", 1)
        client = EtcdClient(
            etcd_config=EtcdConfig(
                etcd_host=host,
                etcd_port=int(port),
                enable_etcd_persistence=True,
            ),
            tls_config=TLSConfig(),
        )
        try:
            restored = client.restore_data("/controller/instance_assembler", PersistentState)
        finally:
            client.close()
        state = (restored or {}).get("state")
        assert isinstance(state, PersistentState)
        assert state.is_valid()
        assert state.data["ins_id_cnt"] == 3

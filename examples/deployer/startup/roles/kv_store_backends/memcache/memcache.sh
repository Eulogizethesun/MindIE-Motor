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

MEMCACHE_HOME="$(dirname "${BASH_SOURCE[0]}")"
# A17 fail-closed switch (capabilities/python-exempt.txt + capability-matrix.md):
# the memcache meta service is the third-party `memcache_hybrid.MetaService`
# payload; disabling exemptions must stop it before the import.
if [ "${MOTOR_A17_EXEMPT_DISABLE:-0}" = "1" ]; then
    echo "A17_EXEMPT_DISABLED: kv_store_backends.memcache.memcache_meta_service.py (capabilities/python-exempt.txt)" >&2
    exit 1
fi
python3 "$MEMCACHE_HOME/kv_store_backends.memcache.memcache_meta_service.py"

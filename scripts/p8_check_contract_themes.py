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
"""Assert the p8 contract junit covers the explicit Controller theme set.

R38-7: the check is an explicit seven-element classname set, not a
"distinct module prefix" counter that a root bucket can dilute. Each expected
class must contribute at least one testcase in the superset junit.
"""

from __future__ import annotations

import argparse
import sys
import xml.etree.ElementTree as ET
from collections import Counter

EXPECTED_CLASSES = (
    "tests.contract.controller.test_etcd_restore_contract.TestEtcdRestoreContract",
    "tests.contract.controller.test_event_pusher_contract.TestEventPusherContract",
    "tests.contract.controller.test_heartbeat_contract.TestHeartbeatContract",
    "tests.contract.controller.test_instance_status_contract.TestInstanceStatusContract",
    "tests.contract.controller.test_observability_contract.TestObservabilityContract",
    "tests.contract.controller.test_observer_contract.TestObserverContract",
    "tests.contract.controller.test_standby_contract.TestStandbyContract",
)


def observed(path: str) -> Counter:
    root = ET.parse(path).getroot()
    return Counter(
        testcase.get("classname", "")
        for testcase in root.iter("testcase")
        if testcase.get("classname", "").startswith("tests.contract.controller.")
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("junit")
    args = parser.parse_args()
    counter = observed(args.junit)
    missing = [name for name in EXPECTED_CLASSES if counter.get(name, 0) < 1]
    print("P8_CONTRACT_THEMES=%d" % len(EXPECTED_CLASSES))
    print("P8_CONTRACT_THEME_CASES=%r" % {name: counter.get(name, 0) for name in EXPECTED_CLASSES})
    if missing:
        print("P8_CONTRACT_THEMES_FAIL missing classname(s): %s" % ", ".join(missing), file=sys.stderr)
        return 1
    print("P8_CONTRACT_THEMES_OK=%d" % len(EXPECTED_CLASSES))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

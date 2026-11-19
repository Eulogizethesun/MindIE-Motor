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
"""Freeze the p9 ConfigMap / fault-evidence expectations from the Python reference.

The generator imports the frozen Python modules (by file path, so the package
``__init__`` side effects are skipped) and records:

* ``fixtures/p9/configmap_golden.json``: DeviceInfoCfg / SwitchInfoCfg /
  ManuallySeparateNPU parsing results for the old ``Ascend910-*`` and the new
  ``npu-*`` key generations, including the illegal-value fallbacks.
* ``fixtures/p9/watch_replay.json``: recorded Node / ConfigMap watch events
  replayed through the Python ``ResourceMonitor`` handlers, plus the watch
  backoff schedule.

Dev-only: never called by a gate. Output is LF-only so the recorded sha256
matches the git blob.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import importlib.util
import json
import pathlib
import subprocess
import sys
import types

ROOT = pathlib.Path(__file__).resolve().parent.parent
PHASE = "p9"
CONFIGMAP_FIXTURE = ROOT / "fixtures" / "p9" / "configmap_golden.json"
WATCH_FIXTURE = ROOT / "fixtures" / "p9" / "watch_replay.json"

FAULT_TYPES = "motor/controller/fault_tolerance/fault_types.py"
CONFIGMAP_PARSER = "motor/controller/fault_tolerance/k8s/configmap_parser.py"
RESOURCE_MONITOR = "motor/controller/fault_tolerance/k8s/resource_monitor.py"

FAULT_FIELDS = [
    "fault_category",
    "fault_level",
    "fault_code",
    "fault_type",
    "npu_name",
    "origin_fault_level",
]


def git(*args: str) -> str:
    return subprocess.run(
        ["git", *args],
        cwd=ROOT,
        check=True,
        capture_output=True,
        text=True,
        encoding="utf-8",
    ).stdout


def reference_commit() -> str:
    try:
        return git("rev-parse", "python-reference^{commit}").strip()
    except (subprocess.CalledProcessError, FileNotFoundError):
        return ""


def source_sha256(relative: str) -> str:
    blob = None
    try:
        blob = subprocess.run(
            ["git", "show", "python-reference:" + relative],
            cwd=ROOT,
            check=True,
            capture_output=True,
        ).stdout
    except subprocess.CalledProcessError:
        pass
    if blob is None:
        try:
            blob = subprocess.run(
                ["git", "show", "HEAD:" + relative],
                cwd=ROOT,
                check=True,
                capture_output=True,
            ).stdout
        except subprocess.CalledProcessError:
            blob = (ROOT / relative).read_bytes()
    return hashlib.sha256(blob).hexdigest()


def install_kubernetes_stub() -> None:
    """``resource_monitor`` imports the kubernetes client at module scope.

    The handlers replayed here never touch the client, so a stub keeps the
    generator runnable in a plain venv.
    """
    if "kubernetes" in sys.modules:
        return
    try:
        importlib.import_module("kubernetes")
        return
    except ModuleNotFoundError:
        pass
    kubernetes = types.ModuleType("kubernetes")
    client = types.ModuleType("kubernetes.client")
    config = types.ModuleType("kubernetes.config")
    watch = types.ModuleType("kubernetes.watch")
    rest = types.ModuleType("kubernetes.client.rest")

    class ApiException(Exception):  # noqa: D401 - stub signature only
        status = 0

    rest.ApiException = ApiException
    client.rest = rest
    kubernetes.client = client
    kubernetes.config = config
    kubernetes.watch = watch
    sys.modules["kubernetes"] = kubernetes
    sys.modules["kubernetes.client"] = client
    sys.modules["kubernetes.config"] = config
    sys.modules["kubernetes.watch"] = watch
    sys.modules["kubernetes.client.rest"] = rest


def load_module(relative: str, name: str):
    path = ROOT / relative
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


def install_package_stubs() -> None:
    """Register empty package shells so sibling imports resolve to our modules.

    ``motor/controller/fault_tolerance/__init__.py`` pulls in the whole fault
    manager (strategies, ETCD clients); the generator only executes the pure
    parser / monitor handlers loaded by file path below.
    """
    for name in (
        "motor",
        "motor.controller",
        "motor.controller.fault_tolerance",
        "motor.controller.fault_tolerance.k8s",
    ):
        module = types.ModuleType(name)
        module.__path__ = []
        sys.modules[name] = module


def load_reference():
    # The logger pulls in zmq; the parser only needs the level API, so shim it.
    logger_module = types.ModuleType("motor.common.logger")

    class _Logger:
        def __getattr__(self, _name):
            return lambda *args, **kwargs: None

    logger_module.get_logger = lambda _name: _Logger()
    sys.modules.setdefault("motor.common.logger", logger_module)
    install_package_stubs()
    fault_types = load_module(FAULT_TYPES, "motor.controller.fault_tolerance.fault_types")
    configmap = load_module(CONFIGMAP_PARSER, "motor.controller.fault_tolerance.k8s.configmap_parser")
    install_kubernetes_stub()
    resource_monitor = load_module(
        RESOURCE_MONITOR, "motor.controller.fault_tolerance.k8s.resource_monitor"
    )
    return fault_types, configmap, resource_monitor


def normalize_fault(fault) -> dict:
    dumped = fault.model_dump(mode="json")
    return {field: dumped.get(field) for field in FAULT_FIELDS}


def device_cases() -> list[dict]:
    cases = []

    def add(name, payload):
        cases.append({"name": name, "kind": "device", "input": payload})

    add(
        "old_key_native_array",
        {
            "DeviceInfo": {
                "DeviceList": {
                    "huawei.com/Ascend910-Fault": [
                        {
                            "fault_type": "CardUnhealthy",
                            "npu_name": "Ascend910-0",
                            "fault_level": "RestartBusiness",
                            "fault_code": "0x1001",
                        },
                        {
                            "fault_type": "CardNetworkUnhealthy",
                            "npu_name": "Ascend910-1",
                            "fault_level": "RestartRequest",
                            "fault_code": "0x1002",
                        },
                    ]
                }
            },
            "UpdateTime": 1234567890,
            "SuperPodID": 1,
            "ServerIndex": 0,
        },
    )
    add(
        "old_key_nested_json_string",
        {
            "DeviceInfo": {
                "DeviceList": {
                    "huawei.com/Ascend910-Fault": json.dumps(
                        [
                            {
                                "fault_type": "CardUnhealthy",
                                "npu_name": "Ascend910-1",
                                "fault_level": "RestartNPU",
                                "fault_code": "80F38003",
                            },
                            {
                                "fault_type": "CardUnhealthy",
                                "npu_name": "Ascend910-2",
                                "fault_level": "RestartNPU",
                                "fault_code": "80F38003",
                            },
                        ]
                    ),
                }
            },
            "UpdateTime": 1781141675,
        },
    )
    add(
        "new_key_nested_json_string",
        {
            "DeviceInfo": {
                "DeviceList": {
                    "huawei.com/npu": "",
                    "huawei.com/npu-Fault": json.dumps(
                        [
                            {
                                "fault_type": "CardUnhealthy",
                                "npu_name": "npu-0",
                                "fault_level": "NotHandleFault",
                                "fault_code": "110001024",
                            },
                            {
                                "fault_type": "CardUnhealthy",
                                "npu_name": "npu-1",
                                "fault_level": "NotHandleFault",
                                "fault_code": "8F180E00,110001024",
                            },
                            {
                                "fault_type": "CardNetworkUnhealthy",
                                "npu_name": "npu-5",
                                "fault_level": "NotHandleFault",
                                "fault_code": "81078607",
                            },
                        ]
                    ),
                    "huawei.com/npu-NetworkUnhealthy": "",
                }
            },
            "UpdateTime": 1782697438,
            "SuperPodID": -1,
            "ServerIndex": 15,
        },
    )
    add(
        "new_key_preferred_over_old",
        {
            "DeviceInfo": {
                "DeviceList": {
                    "huawei.com/npu-Fault": [
                        {
                            "fault_type": "CardUnhealthy",
                            "npu_name": "npu-0",
                            "fault_level": "RestartNPU",
                            "fault_code": "0xB001",
                        }
                    ],
                    "huawei.com/Ascend910-Fault": [
                        {
                            "fault_type": "CardNetworkUnhealthy",
                            "npu_name": "Ascend910-1",
                            "fault_level": "RestartRequest",
                            "fault_code": "0xA001",
                        }
                    ],
                }
            }
        },
    )
    add(
        "mixed_new_fault_old_network_unhealthy",
        {
            "DeviceInfo": {
                "DeviceList": {
                    "huawei.com/npu-Fault": [
                        {
                            "fault_type": "CardUnhealthy",
                            "npu_name": "npu-0",
                            "fault_level": "SeparateNPU",
                            "fault_code": "0x00F1FEF5",
                        }
                    ],
                    "huawei.com/Ascend910-NetworkUnhealthy": [
                        {
                            "fault_type": "CardNetworkUnhealthy",
                            "npu_name": "Ascend910-3",
                            "fault_level": "FreeRestartNPU",
                            "fault_code": "0xC001",
                        }
                    ],
                }
            }
        },
    )
    add(
        "comma_separated_network_unhealthy_skipped",
        {
            "DeviceInfo": {
                "DeviceList": {
                    "huawei.com/Ascend910": "",
                    "huawei.com/Ascend910-Fault": json.dumps(
                        [
                            {
                                "fault_type": "CardNetworkUnhealthy",
                                "npu_name": "Ascend910-0",
                                "fault_level": "PreSeparateNPU",
                                "fault_code": "81078603",
                            },
                            {
                                "fault_type": "CardNetworkUnhealthy",
                                "npu_name": "Ascend910-1",
                                "fault_level": "PreSeparateNPU",
                                "fault_code": "81078603",
                            },
                        ]
                    ),
                    "huawei.com/Ascend910-NetworkUnhealthy": "Ascend910-0,Ascend910-1",
                }
            },
            "UpdateTime": 1783483394,
        },
    )
    add(
        "invalid_fault_code_falls_back",
        {
            "DeviceInfo": {
                "DeviceList": {
                    "huawei.com/Ascend910-Fault": [
                        {
                            "fault_type": "CardUnhealthy",
                            "npu_name": "Ascend910-0",
                            "fault_level": "L3",
                            "fault_code": "invalid_hex",
                        }
                    ]
                }
            }
        },
    )
    add(
        "unknown_fault_type_and_level",
        {
            "DeviceInfo": {
                "DeviceList": {
                    "huawei.com/Ascend910-Fault": [
                        {
                            "fault_type": "UnknownType",
                            "npu_name": "Ascend910-0",
                            "fault_level": "L1",
                            "fault_code": "0x1001",
                        }
                    ]
                }
            }
        },
    )
    add(
        "sub_health_fault_level",
        {
            "DeviceInfo": {
                "DeviceList": {
                    "huawei.com/Ascend910-Fault": [
                        {
                            "fault_type": "CardUnhealthy",
                            "npu_name": "Ascend910-0",
                            "fault_level": "SubHealthFault",
                            "fault_code": "0x80E01801",
                        }
                    ]
                }
            }
        },
    )
    add(
        "manually_separate_fault_level",
        {
            "DeviceInfo": {
                "DeviceList": {
                    "huawei.com/Ascend910-Fault": [
                        {
                            "fault_type": "CardNetworkUnhealthy",
                            "npu_name": "Ascend910-0",
                            "fault_level": "ManuallySeparateNPU",
                            "fault_code": "0x00F1FEF6",
                        }
                    ]
                }
            }
        },
    )
    add("empty_object", {})
    add(
        "empty_device_list_value",
        {"DeviceInfo": {"DeviceList": {"huawei.com/Ascend910-Fault": ""}}},
    )
    return cases


def switch_cases() -> list[dict]:
    cases = []

    def add(name, payload):
        cases.append({"name": name, "kind": "switch", "input": payload})

    add(
        "old_bracket_keys",
        {
            "FaultLevel": "L2",
            "UpdateTime": 1234567890,
            "NodeStatus": "Fault",
            "FaultTimeAndLevelMap": {
                "[0x2001,info]_1_2": {"fault_time": 1234567890, "fault_level": "L2"},
                "[0x2002,info]_3_4": {"fault_time": 1234567891, "fault_level": "L3"},
            },
        },
    )
    add(
        "new_plain_keys_and_short_levels",
        {
            "FaultTimeAndLevelMap": {
                "0x2001_1_2": {"fault_time": 1234567890, "fault_level": "NotHandle"},
                "0xA001_0_3": {"fault_time": 1234567891, "fault_level": "Separate"},
            }
        },
    )
    add(
        "mixed_key_formats",
        {
            "FaultTimeAndLevelMap": {
                "[0x2001,info]_1_2": {"fault_time": 1234567890, "fault_level": "L2"},
                "0x2002_3_4": {"fault_time": 1234567891, "fault_level": "L3"},
            },
        },
    )
    add(
        "invalid_key_format",
        {"FaultTimeAndLevelMap": {"invalid_key_format": {"fault_time": 1, "fault_level": "L2"}}},
    )
    add(
        "malformed_hex_code",
        {"FaultTimeAndLevelMap": {"[invalid_hex,info]_1_2": {"fault_time": 1, "fault_level": "L2"}}},
    )
    add(
        "sub_health_level",
        {
            "FaultTimeAndLevelMap": {
                "[0x08520003,na,L2,na]_1_2": {"fault_time": 1234567890, "fault_level": "SubHealthFault"}
            }
        },
    )
    add("empty_object", {})
    return cases


MANUAL_CASES = [
    "",
    "   ",
    "Ascend910-0,Ascend910-2,Ascend910-5",
    " Ascend910-0 , Ascend910-2 , Ascend910-5 ",
    "Ascend910-0,InvalidName,Ascend910-2",
    "Ascend910-abc,Ascend910-1",
    "npu-0,npu-2,npu-5",
    "Ascend910-0,npu-3,Ascend910-7",
]

CONFIGMAP_VALIDITY = [
    {"DeviceInfoCfg": {}},
    {"SwitchInfoCfg": {}},
    {"ManuallySeparateNPU": ""},
    {},
    {"OtherKey": "value"},
    {"deviceinfocfg": {}},
]


def build_configmap_golden(fault_types, configmap) -> dict:
    cases = []
    for case in device_cases():
        text = json.dumps(case["input"], sort_keys=True)
        faults = [normalize_fault(fault) for fault in configmap.process_device_info(text)]
        cases.append(
            {
                "name": case["name"],
                "kind": case["kind"],
                "input": text,
                "expected": {"faults": faults},
            }
        )
    for case in switch_cases():
        text = json.dumps(case["input"], sort_keys=True)
        faults = [normalize_fault(fault) for fault in configmap.process_switch_info(text)]
        cases.append(
            {
                "name": case["name"],
                "kind": case["kind"],
                "input": text,
                "expected": {"faults": faults},
            }
        )
    for index, text in enumerate(MANUAL_CASES):
        cases.append(
            {
                "name": "manually_separate_%d" % index,
                "kind": "manually",
                "input": text,
                "expected": {"ranks": configmap.process_manually_separate_npu(text)},
            }
        )
    for index, data in enumerate(CONFIGMAP_VALIDITY):
        cases.append(
            {
                "name": "configmap_validity_%d" % index,
                "kind": "validity",
                "input": data,
                "expected": {"valid": configmap.is_configmap_valid(data)},
            }
        )
    return {
        "schema": 1,
        "phase": PHASE,
        "reference": "motor/controller/fault_tolerance/k8s/configmap_parser.py",
        "python_reference_commit": reference_commit(),
        "source_sha256": {
            FAULT_TYPES: source_sha256(FAULT_TYPES),
            CONFIGMAP_PARSER: source_sha256(CONFIGMAP_PARSER),
        },
        "case_count": len(cases),
        "cases": cases,
    }


def _node(status: str, resource_version: str):
    condition = types.SimpleNamespace(type="Ready", status=status)
    return types.SimpleNamespace(
        metadata=types.SimpleNamespace(name="node-a", resource_version=resource_version),
        status=types.SimpleNamespace(conditions=[condition]),
    )


def _configmap(data: dict, resource_version: str):
    return types.SimpleNamespace(
        metadata=types.SimpleNamespace(
            name="device-info-cm-node-a", namespace="motor", resource_version=resource_version
        ),
        data=data,
    )


def _monitor(resource_monitor):
    monitor = object.__new__(resource_monitor.ResourceMonitor)
    monitor.node_name = "node-a"
    monitor.namespace = "motor"
    monitor.configmap_name_prefix = "device-info-cm-"
    monitor.last_node_status = None
    monitor.last_fault_infos = None
    monitor.node_outputs = []
    monitor.configmap_outputs = []
    monitor.node_change_handler = lambda status, _name: monitor.node_outputs.append(status.value)
    monitor.configmap_change_handler = lambda infos, _name: monitor.configmap_outputs.append(
        [normalize_fault(fault) for fault in infos]
    )
    return monitor


def build_watch_golden(resource_monitor, configmap) -> dict:
    cases = []

    monitor = _monitor(resource_monitor)
    node_events = [
        ("ADDED", _node("True", "10")),
        ("MODIFIED", _node("True", "11")),
        ("MODIFIED", _node("False", "12")),
        ("DELETED", _node("False", "13")),
    ]
    node_expected = []
    for event_type, node in node_events:
        before = len(monitor.node_outputs)
        monitor._handle_node_change(event_type, node)
        node_expected.append(monitor.node_outputs[before] if len(monitor.node_outputs) > before else None)
    cases.append(
        {
            "name": "node_ready_then_duplicate_then_deleted",
            "events": [
                {"type": "node", "event": event_type, "ready": node.status.conditions[0].status == "True"}
                for event_type, node in node_events
            ],
            "expected": [{"status": value} if value is not None else None for value in node_expected],
        }
    )

    monitor = _monitor(resource_monitor)
    data_a = {
        "DeviceInfoCfg": json.dumps(
            {
                "DeviceInfo": {
                    "DeviceList": {
                        "huawei.com/npu-Fault": json.dumps(
                            [
                                {
                                    "fault_type": "CardUnhealthy",
                                    "npu_name": "npu-0",
                                    "fault_level": "SeparateNPU",
                                    "fault_code": "0x1001",
                                }
                            ]
                        )
                    }
                }
            }
        )
    }
    data_level_changed = {
        "DeviceInfoCfg": json.dumps(
            {
                "DeviceInfo": {
                    "DeviceList": {
                        "huawei.com/npu-Fault": [
                            {
                                "fault_type": "CardUnhealthy",
                                "npu_name": "npu-0",
                                "fault_level": "RestartBusiness",
                                "fault_code": "0x1001",
                            }
                        ]
                    }
                }
            }
        )
    }
    data_npu_shift = {
        "DeviceInfoCfg": json.dumps(
            {
                "DeviceInfo": {
                    "DeviceList": {
                        "huawei.com/npu-Fault": [
                            {
                                "fault_type": "CardUnhealthy",
                                "npu_name": "npu-7",
                                "fault_level": "SeparateNPU",
                                "fault_code": "0x1001",
                            }
                        ]
                    }
                }
            }
        )
    }
    configmap_events = [
        ("ADDED", data_a),
        ("MODIFIED", data_a),
        ("MODIFIED", data_npu_shift),
        ("MODIFIED", data_level_changed),
        ("DELETED", {}),
    ]
    configmap_expected = []
    for event_type, data in configmap_events:
        cm = _configmap(data, "20")
        before = len(monitor.configmap_outputs)
        monitor._handle_configmap_change(event_type, cm, "device-info-cm-node-a")
        configmap_expected.append(
            monitor.configmap_outputs[before] if len(monitor.configmap_outputs) > before else None
        )
    cases.append(
        {
            "name": "configmap_first_change_dedupe_level_change_delete",
            "events": [
                {"type": "configmap", "event": event_type, "data": data}
                for event_type, data in configmap_events
            ],
            "expected": [{"faults": faults} if faults is not None else None for faults in configmap_expected],
        }
    )

    return {
        "schema": 1,
        "phase": PHASE,
        "reference": "motor/controller/fault_tolerance/k8s/resource_monitor.py",
        "python_reference_commit": reference_commit(),
        "source_sha256": {RESOURCE_MONITOR: source_sha256(RESOURCE_MONITOR)},
        "case_count": len(cases),
        "backoff": {
            "normal": [monitor._compute_backoff(index) for index in range(8)],
            "expired_410": [monitor._compute_backoff(index, is_410=True) for index in range(8)],
        },
        "cases": cases,
    }


def render(payload: dict) -> str:
    return json.dumps(payload, indent=2, ensure_ascii=False) + "\n"


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--print", dest="emit", action="store_true", help="print the fixtures as base64 JSON")
    parser.add_argument("--check", action="store_true", help="verify the checked-in fixtures")
    args = parser.parse_args(argv)

    fault_types, configmap, resource_monitor = load_reference()
    documents = {
        "configmap": build_configmap_golden(fault_types, configmap),
        "watch": build_watch_golden(resource_monitor, configmap),
    }
    rendered = {name: render(document) for name, document in documents.items()}

    if args.check:
        failed = False
        for name, path in (("configmap", CONFIGMAP_FIXTURE), ("watch", WATCH_FIXTURE)):
            if path.read_text(encoding="utf-8") != rendered[name]:
                print("[FAIL] fixture drifted: %s" % path.relative_to(ROOT), file=sys.stderr)
                failed = True
        if failed:
            return 1
        print("[OK] p9 fixtures match the Python reference")
        return 0

    if args.emit:
        payload = base64.b64encode(
            json.dumps({name: rendered[name] for name in rendered}, ensure_ascii=False).encode("utf-8")
        ).decode("ascii")
        print("P9_GOLDEN_BEGIN")
        print(payload)
        print("P9_GOLDEN_END")
        return 0

    for name, path in (("configmap", CONFIGMAP_FIXTURE), ("watch", WATCH_FIXTURE)):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(rendered[name].encode("utf-8"))
        print("[OK] wrote %s" % path.relative_to(ROOT))
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

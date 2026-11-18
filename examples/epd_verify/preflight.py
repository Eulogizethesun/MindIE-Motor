# Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
# MindIE is licensed under Mulan PSL v2.
# You can use this software according to the terms and conditions of the Mulan PSL v2.
# You may obtain a copy of Mulan PSL v2 at:
#         http://license.coscl.org.cn/MulanPSL2
# THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
# EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
# MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
# See the Mulan PSL v2 for more details.

"""Pre-flight checks for an EPD deployment, run before starting the service.

It catches the mistakes that otherwise only surface as a hung request:

* unresolved placeholders in the user config;
* E/P/D not sharing the same weights or served model name;
* EC roles / ports / buffer sizes inconsistent with the EPD settings;
* KV connector roles or ``use_layerwise`` mismatched;
* missing transport environment variables for the target hardware;
* prefill DP/TP disagreeing with the EPD rank arithmetic.

Standard library only. Exit code 0 means static checks passed; no runtime guarantee.
"""

import argparse
import json
import sys
import urllib.error
import urllib.request

PLACEHOLDER_MARKERS = ("<请按", "<P_POD_IP")

# DeepSeek-V4.1 vision: at most 1024 LLM tokens per image, hidden 5120, bf16.
TOKENS_PER_IMAGE = 1024
HIDDEN_SIZE = 5120
BYTES_PER_ELEMENT = 2


class Report:
    def __init__(self) -> None:
        self.failures: list[str] = []
        self.warnings: list[str] = []

    def check(self, ok: bool, message: str) -> bool:
        print(f"[{'PASS' if ok else 'FAIL'}] {message}")
        if not ok:
            self.failures.append(message)
        return ok

    def warn(self, ok: bool, message: str) -> None:
        print(f"[{'PASS' if ok else 'WARN'}] {message}")
        if not ok:
            self.warnings.append(message)

    def finish(self) -> int:
        print(f"\nSUMMARY: {len(self.failures)} failure(s), {len(self.warnings)} warning(s)")
        for item in self.failures:
            print(f"  FAIL: {item}")
        for item in self.warnings:
            print(f"  WARN: {item}")
        return 0 if not self.failures else 1


def _load(path: str) -> dict:
    with open(path, encoding="utf-8") as handle:
        return json.load(handle)


def _walk_strings(value, path=""):
    if isinstance(value, dict):
        for key, item in value.items():
            yield from _walk_strings(item, f"{path}.{key}" if path else key)
    elif isinstance(value, list):
        for index, item in enumerate(value):
            yield from _walk_strings(item, f"{path}[{index}]")
    elif isinstance(value, str):
        yield path, value


def _pick(config: dict, section: str) -> dict:
    block = config.get(section) or {}
    if not isinstance(block, dict):
        return {}
    engine = block.get("engine_config")
    return engine if isinstance(engine, dict) else block


def _rank_ports(base_port: int, tp_size: int, dp_size: int) -> list[int]:
    return [base_port + rank * tp_size for rank in range(max(dp_size, 1))]


def check_config(config_path: str, env_path: str, hardware: str, report: Report) -> dict:
    try:
        config = _load(config_path)
    except (OSError, json.JSONDecodeError) as exc:
        report.check(False, f"user config readable: {exc}")
        return {}
    report.check(True, "user config parses")

    placeholders = [
        f"{path}={value}"
        for path, value in _walk_strings(config)
        if any(marker in value for marker in PLACEHOLDER_MARKERS)
    ]
    report.check(not placeholders, "no unresolved placeholders in user config")
    for item in placeholders:
        print(f"       unresolved: {item}")

    deploy = config.get("motor_deploy_config") or {}
    epd = (config.get("motor_coordinator_config") or {}).get("epd_config") or {}
    report.check(bool(epd.get("enabled")), "epd_config.enabled is true")
    report.check(int(deploy.get("e_instances_num") or 0) >= 1, "e_instances_num >= 1")
    report.check(int(deploy.get("e_pod_npu_num") or 0) == 1, "each encoder instance is single-card")

    encode = _pick(config, "motor_engine_encode_config")
    prefill = _pick(config, "motor_engine_prefill_config")
    decode = _pick(config, "motor_engine_decode_config")

    models = {name: engine.get("model") for name, engine in (("E", encode), ("P", prefill), ("D", decode))}
    served = {name: engine.get("served_model_name") for name, engine in (("E", encode), ("P", prefill), ("D", decode))}
    report.check(len(set(models.values())) == 1 and all(models.values()), f"E/P/D share one weight path: {models}")
    report.check(
        len(set(served.values())) == 1 and all(served.values()), f"E/P/D share one served_model_name: {served}"
    )

    encode_ec = encode.get("ec-transfer-config") or {}
    prefill_ec = prefill.get("ec-transfer-config") or {}
    report.check(encode_ec.get("ec_role") == "ec_producer", "E is ec_producer")
    report.check(prefill_ec.get("ec_role") == "ec_consumer", "P is ec_consumer")
    report.check(
        encode_ec.get("ec_connector") == prefill_ec.get("ec_connector"),
        "E/P use the same ec_connector",
    )
    report.check(
        (encode_ec.get("ec_connector_extra_config") or {}) == (prefill_ec.get("ec_connector_extra_config") or {}),
        "E/P use the same ec_connector_extra_config",
    )
    report.check(encode_ec.get("ec_buffer_device") == "npu", "E EC buffer is on npu")
    report.check(prefill_ec.get("ec_buffer_device") == "npu", "P EC buffer is on npu")

    base_port = int(epd.get("consumer_ec_port") or 19019)
    report.check(
        base_port == int(prefill_ec.get("ec_port") or -1),
        f"epd consumer_ec_port ({base_port}) matches P ec_port ({prefill_ec.get('ec_port')})",
    )
    if not epd.get("consumer_zmq"):
        dp_size = int(epd.get("p_dp_size") or 0)
        tp_size = int(epd.get("p_tp_size") or 0)
        report.check(dp_size >= 1 and tp_size >= 1, f"p_dp_size/p_tp_size set ({dp_size}/{tp_size})")
        report.check(
            dp_size == int(prefill.get("data_parallel_size") or 1),
            f"p_dp_size matches P data_parallel_size ({prefill.get('data_parallel_size')})",
        )
        report.check(
            tp_size == int(prefill.get("tensor_parallel_size") or 1),
            f"p_tp_size matches P tensor_parallel_size ({prefill.get('tensor_parallel_size')})",
        )
        ips = epd.get("consumer_ec_ips") or []
        if ips:
            pods = int(deploy.get("single_p_instance_pod_num") or 1)
            report.check(len(ips) == pods, f"consumer_ec_ips count ({len(ips)}) matches P pod count ({pods})")
        else:
            report.check(bool(epd.get("consumer_ec_ip")), "consumer_ec_ip is set")
        print(f"       EC ports to open on P: {_rank_ports(base_port, tp_size, dp_size)}")
    else:
        report.warn(True, "explicit consumer_zmq: rank pinning disabled (single consumer)")

    image_count = int(epd.get("max_images") or 0)
    per_request = image_count * TOKENS_PER_IMAGE * HIDDEN_SIZE * BYTES_PER_ELEMENT
    encode_buffer = int(encode_ec.get("ec_buffer_size") or 0)
    prefill_buffer = int(prefill_ec.get("ec_buffer_size") or 0)
    report.check(
        encode_buffer >= per_request,
        f"E ec_buffer_size ({encode_buffer}) >= one request's embeddings ({per_request})",
    )
    report.check(
        prefill_buffer >= per_request,
        f"P ec_buffer_size ({prefill_buffer}) >= one request's embeddings ({per_request})",
    )
    report.warn(
        prefill_buffer >= 2 * per_request,
        f"P ec_buffer_size >= 2x one request ({2 * per_request}) for in-flight backlog",
    )

    kv_prefill = prefill.get("kv-transfer-config") or {}
    kv_prefill = kv_prefill or prefill.get("kv_transfer_config") or {}
    kv_decode = decode.get("kv-transfer-config") or decode.get("kv_transfer_config") or {}
    report.check(kv_prefill.get("kv_connector") == kv_decode.get("kv_connector"), "P/D use the same kv_connector")
    report.check(
        (kv_prefill.get("kv_connector_extra_config") or {}).get("use_layerwise") is False,
        "KV connector uses use_layerwise=false",
    )

    report.check(bool(prefill.get("enable-mm-embeds")), "P enables --enable-mm-embeds")

    try:
        environment = _load(env_path)
    except (OSError, json.JSONDecodeError) as exc:
        report.check(False, f"env config readable: {exc}")
        environment = {}

    merge = {}
    for section in ("motor_engine_encode_env", "motor_engine_prefill_env"):
        merge.update(environment.get(section) or {})
    if hardware.upper() == "A3":
        report.warn(
            merge.get("ASCEND_ENABLE_USE_FABRIC_MEM") == "1" or merge.get("HCCL_INTRA_ROCE_ENABLE") == "1",
            "A3 transport env: ASCEND_ENABLE_USE_FABRIC_MEM=1 (or RoCE) on encode+prefill",
        )
    elif hardware.upper() == "A2":
        report.check(
            merge.get("HCCL_INTRA_ROCE_ENABLE") == "1" and merge.get("HCCL_INTRA_PCIE_ENABLE") == "0",
            "A2 transport env: HCCL_INTRA_ROCE_ENABLE=1 and HCCL_INTRA_PCIE_ENABLE=0",
        )
    elif hardware.upper() == "A5":
        report.check(deploy.get("hardware_type") in ("Ascend950",), "A5 hardware_type is Ascend950")
        for section in ("motor_engine_encode_config", "motor_engine_prefill_config", "motor_engine_decode_config"):
            report.check((config.get(section) or {}).get("npu_chip_name") == "Ascend950DT", f"{section} selects DT")
        report.check(bool(encode.get("mm-encoder-only")), "E explicitly enables encoder-only loading")
        report.check(int(deploy.get("p_instances_num") or 0) == 1, "fixed EC endpoint has one P instance")
        total = 0
        per_node = {}
        for prefix, name in (("e", "encode"), ("p", "prefill"), ("d", "decode")):
            engine = _pick(config, f"motor_engine_{name}_config")
            pods = int(deploy.get(f"single_{prefix}_instance_pod_num") or 1)
            cards = int(deploy.get(f"{prefix}_pod_npu_num") or 0)
            instances = int(deploy.get(f"{prefix}_instances_num") or 0)
            degree = int(engine.get("data_parallel_size") or 1) * int(engine.get("tensor_parallel_size") or 1)
            degree *= int(engine.get("pipeline_parallel_size") or 1)
            report.check(degree == pods * cards, f"{name} parallel degree matches NPU allocation")
            total += instances * pods * cards
            node = (deploy.get(f"{name}_node_selector") or {}).get("kubernetes.io/hostname")
            report.check(bool(node), f"{name} is pinned to an explicit test node")
            if node:
                per_node[node] = per_node.get(node, 0) + instances * pods * cards
        report.check(total <= 16, f"fixed EPD requests {total} cards within two 8-card nodes")
        report.check(
            len(per_node) <= 2 and all(n <= 8 for n in per_node.values()),
            f"per-node requested cards fit two 8-card nodes: {per_node}",
        )
        report.warn(False, "A5 EC transport and reduced-P checkpoint memory require on-machine validation")
    report.check(
        not (merge.get("ASCEND_ENABLE_USE_FABRIC_MEM") == "1" and merge.get("HCCL_INTRA_ROCE_ENABLE") == "1"),
        "no mixed FabricMem + global RoCE switch",
    )
    return epd


def check_service(url: str, report: Report, timeout: float) -> None:
    try:
        with urllib.request.urlopen(f"{url.rstrip('/')}/v1/models", timeout=timeout) as response:
            payload = json.loads(response.read().decode("utf-8"))
        served = [item.get("id") for item in payload.get("data") or []]
        report.check(bool(served), f"coordinator reachable, models={served}")
    except (urllib.error.URLError, json.JSONDecodeError, OSError) as exc:
        report.check(False, f"coordinator reachable: {exc}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", required=True, help="user_config.json of the deployment")
    parser.add_argument("--env", required=True, help="env.json of the deployment")
    parser.add_argument("--hardware", default="A3", choices=["A3", "A2", "A5"])
    parser.add_argument("--url", default=None, help="optional coordinator URL for a liveness check")
    parser.add_argument("--timeout", type=float, default=5.0)
    args = parser.parse_args()

    report = Report()
    check_config(args.config, args.env, args.hardware, report)
    if args.url:
        check_service(args.url, report, args.timeout)
    return report.finish()


if __name__ == "__main__":
    sys.exit(main())

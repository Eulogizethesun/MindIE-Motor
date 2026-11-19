#!/usr/bin/env python3
"""Freeze the p19 engine / single-container generator reference outputs.

The Rust ports (`crates/motor-deployer/src/generator/{engine,single_container}.rs`)
must reproduce these bytes exactly. Only the non-hermetic seams are replaced:

* ``generate_unique_id`` is pinned so job names are deterministic;
* ``get_accelerator_type_from_cluster`` returns a fixed label per hardware
  type (the port injects it through ``ManifestState.accelerator_type``);
* ``kv_store_reusable`` returns False (no cluster in the fixture run);
* the YAML writers write into a temporary directory.

Each case records the module globals the reference used, plus the environment
flags derived from ``env.json`` via ``lib.container_ipc`` / ``lib.a5_host_nic``.
"""

from __future__ import annotations

import argparse
import copy
import hashlib
import json
import pathlib
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
DEPLOYER = ROOT / "examples" / "deployer"
TEMPLATE_DIR = DEPLOYER / "yaml_template"
OUT = ROOT / "fixtures" / "deploy" / "engine_single.json"

FIXED_UNIQUE_ID = "1a2b3c4d5e6f7788"

HARDWARE_ACCELERATOR_TYPE = {
    "800I_A2": "module-910b-8",
    "800T_A2": "module-910b-8",
    "800I_A3": "module-a3-16",
    "800T_A3": "module-a3-16",
}

STATE_FIELDS = (
    "kv_store_service",
    "controller_service",
    "coordinator_service",
    "coordinator_infer_service",
    "coordinator_obs_service",
    "kv_conductor_service",
    "kv_conductor_enabled",
    "kv_store_enabled",
    "kv_store_deploy_pod",
    "kv_store_backend",
    "kv_cache_store_port",
    "mmc_config_store_port",
    "mmc_metrics_port",
    "mmc_local_service_mode",
    "yuanrong_etcd_address",
    "mf_store_service",
    "mf_store_enabled",
    "engine_type",
    "engine_base_name",
    "a5_host_nic_overlay",
    "a5_ubg_host_network",
    "host_ipc_enabled",
)

EMPTY_ENV = {}


def load_reference():
    sys.path.insert(0, str(DEPLOYER))
    import lib.constant as C  # noqa: E402
    import lib.utils as utils  # noqa: E402
    import lib.container_ipc as container_ipc  # noqa: E402
    import lib.a5_host_nic as a5_host_nic  # noqa: E402
    from lib.generator import engine, k8s_utils  # noqa: E402
    from lib.generator import single_container  # noqa: E402

    C.DEPLOY_YAML_ROOT_PATH = str(TEMPLATE_DIR)
    k8s_utils.kv_store_reusable = lambda _namespace, _service: False
    k8s_utils.get_accelerator_type_from_cluster = (
        lambda hardware_type: HARDWARE_ACCELERATOR_TYPE.get(hardware_type, "module-unknown")
    )
    engine.generate_unique_id = lambda: FIXED_UNIQUE_ID
    single_container.generate_unique_id = lambda: FIXED_UNIQUE_ID
    return {
        "C": C,
        "utils": utils,
        "k8s_utils": k8s_utils,
        "engine": engine,
        "single_container": single_container,
        "container_ipc": container_ipc,
        "a5_host_nic": a5_host_nic,
    }


def sha256(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def config_paths():
    paths = sorted((ROOT / "model_configs").glob("**/user_config.json"))
    example = DEPLOYER / "config_tool" / "output_config" / "user_config.json"
    if example.exists():
        paths.append(example)
    return paths


def base_config(relative: str) -> dict:
    return json.loads((ROOT / relative).read_text(encoding="utf-8"))


def synthetic_env_cases():
    return [
        ("env-a5-uboe", {"motor_common_env": {
            "ASCEND_GLOBAL_RESOURCE_CONFIG": (
                '{"comm_resource_config": {"protocol_desc": "uboe:device"}}'
            )
        }}),
        ("env-a5-ubg", {"motor_engine_prefill_env": {
            "ASCEND_GLOBAL_RESOURCE_CONFIG": (
                '{"comm_resource_config": {"protocol_desc": ["ub_rtp:device"]}}'
            )
        }}),
        ("env-host-ipc", {"motor_common_env": {"MOTOR_ENABLE_IPC_HOST": 1}}),
    ]


def apply_env(ref, env):
    k8s_utils = ref["k8s_utils"]
    overlay = ref["a5_host_nic"].env_requests_a5_host_nic_overlay(env)
    ubg = ref["a5_host_nic"].env_requests_a5_ubg_host_network(env)
    k8s_utils.g_a5_host_nic_overlay = overlay
    k8s_utils.g_a5_ubg_host_network = bool(overlay and ubg)
    k8s_utils.g_host_ipc_enabled = ref["container_ipc"].host_ipc_enabled(env)


def prepare_state(ref, user_config, env):
    """Replay `deploy.py`'s multi-yaml pre-generation global setup."""
    k8s_utils = ref["k8s_utils"]
    C = ref["C"]
    deploy_config = user_config[C.MOTOR_DEPLOY_CONFIG]
    k8s_utils.update_kv_store_enabled_flag(user_config)
    k8s_utils.update_kv_conductor_enabled_flag(user_config)
    k8s_utils.update_engine_type_flag(user_config)
    ref["engine"].update_engine_base_name(user_config)
    apply_env(ref, env)
    paths = ref["utils"].get_deploy_paths()
    k8s_utils.init_service_domain_name(paths, deploy_config, user_config)
    k8s_utils.g_generate_yaml_list = []
    return paths


def state_snapshot(ref, hardware_type):
    k8s_utils = ref["k8s_utils"]
    state = {field: getattr(k8s_utils, f"g_{field}") for field in STATE_FIELDS}
    state["accelerator_type"] = HARDWARE_ACCELERATOR_TYPE.get(hardware_type)
    return state


def engine_cases():
    cases = []
    for path in config_paths():
        relative = str(path.relative_to(ROOT)).replace("\\", "/")
        cases.append((relative, relative, base_config(relative), EMPTY_ENV))
    a5_relative = "model_configs/vllm/models/deepseek_v3.1/A5/user_config.json"
    for case_id, env in synthetic_env_cases():
        cases.append((case_id, a5_relative, base_config(a5_relative), env))
    return cases


def run_engine(ref, user_config, env):
    paths = prepare_state(ref, user_config, env)
    deploy_config = user_config[ref["C"].MOTOR_DEPLOY_CONFIG]
    hardware_type = deploy_config.get(ref["C"].HARDWARE_TYPE)
    state = state_snapshot(ref, hardware_type)
    with tempfile.TemporaryDirectory() as temp:
        prefix = str(pathlib.Path(temp) / "engine")
        ref["engine"].generate_yaml_engine(
            paths["engine_input_yaml"], prefix, user_config
        )
        files = []
        for path in sorted(pathlib.Path(temp).glob("engine_*.yaml")):
            text = path.read_text(encoding="utf-8")
            files.append({"name": path.name, "yaml": text, "sha256": sha256(text)})
    return state, files


def single_container_cases():
    cases = []
    for path in config_paths():
        relative = str(path.relative_to(ROOT)).replace("\\", "/")
        cases.append((relative, relative, base_config(relative), EMPTY_ENV))
    return cases


def run_single_container(ref, user_config, env):
    k8s_utils = ref["k8s_utils"]
    C = ref["C"]
    k8s_utils.update_kv_store_enabled_flag(user_config)
    k8s_utils.update_kv_conductor_enabled_flag(user_config)
    k8s_utils.update_engine_type_flag(user_config)
    apply_env(ref, env)
    state = state_snapshot(ref, user_config[C.MOTOR_DEPLOY_CONFIG].get(C.HARDWARE_TYPE))
    paths = ref["utils"].get_deploy_paths()
    with tempfile.TemporaryDirectory() as temp:
        target = pathlib.Path(temp) / "single_container.yaml"
        ref["single_container"].generate_yaml_single_container(
            paths["single_container_input_yaml"], str(target), user_config
        )
        return state, target.read_text(encoding="utf-8")


def collect(ref):
    engine_rendered = []
    engine_skipped = []
    for case_id, config_ref, user_config, env in engine_cases():
        try:
            state, files = run_engine(ref, copy.deepcopy(user_config), env)
        except Exception as exc:  # noqa: BLE001 - corpus coverage report
            engine_skipped.append({"id": case_id, "error": f"{type(exc).__name__}: {exc}"})
            continue
        entry = {"id": case_id, "state": state, "env": env, "files": files}
        if isinstance(config_ref, str):
            entry["config_path"] = config_ref
        else:
            entry["config"] = config_ref
        engine_rendered.append(entry)

    single_rendered = []
    single_skipped = []
    for case_id, config_ref, user_config, env in single_container_cases():
        try:
            state, text = run_single_container(ref, copy.deepcopy(user_config), env)
        except Exception as exc:  # noqa: BLE001 - corpus coverage report
            single_skipped.append({"id": case_id, "error": f"{type(exc).__name__}: {exc}"})
            continue
        entry = {"id": case_id, "state": state, "env": env, "yaml": text, "sha256": sha256(text)}
        if isinstance(config_ref, str):
            entry["config_path"] = config_ref
        else:
            entry["config"] = config_ref
        single_rendered.append(entry)

    return {
        "schema": 1,
        "unique_id": FIXED_UNIQUE_ID,
        "accelerator_types": HARDWARE_ACCELERATOR_TYPE,
        "engine": engine_rendered,
        "engine_skipped": engine_skipped,
        "single_container": single_rendered,
        "single_container_skipped": single_skipped,
    }


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", default=str(OUT))
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)

    ref = load_reference()
    document = collect(ref)
    text = json.dumps(document, indent=2, ensure_ascii=False, sort_keys=False) + "\n"
    out = pathlib.Path(args.out)
    if args.check:
        current = out.read_text(encoding="utf-8")
        if current != text:
            print(f"[FAIL] {out} differs from the frozen reference", file=sys.stderr)
            return 1
        print(f"[OK] {out} matches the frozen reference")
        return 0
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(text, encoding="utf-8", newline="\n")
    print(
        "wrote %s (engine=%d skipped=%d single=%d skipped=%d)"
        % (
            out,
            len(document["engine"]),
            len(document["engine_skipped"]),
            len(document["single_container"]),
            len(document["single_container_skipped"]),
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

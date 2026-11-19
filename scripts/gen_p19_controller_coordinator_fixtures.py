#!/usr/bin/env python3
"""Freeze the p19 controller/coordinator generator reference outputs.

The Rust port (`crates/motor-deployer/src/generator/{controller,coordinator}.rs`)
must reproduce these bytes exactly. The generator modules run unmodified against
the frozen Python reference; only three seams are replaced:

* ``generate_unique_id`` is pinned so the ``job-name`` suffix is deterministic;
* ``k8s_utils.kv_store_reusable`` returns False (no cluster in the fixture run),
  so ``init_service_domain_name`` always derives the local FQDN;
* the YAML/dump helpers write into a temporary directory.

Each case records the module-global state (service FQDNs, KV flags) the
reference used, so the Rust test can build the same ``ManifestState``.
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
OUT = ROOT / "fixtures" / "deploy" / "controller_coordinator.json"

FIXED_UNIQUE_ID = "0f1e2d3c4b5a6978"

STATE_FIELDS = (
    "kv_store_service",
    "controller_service",
    "coordinator_service",
    "coordinator_infer_service",
    "coordinator_obs_service",
    "kv_conductor_service",
    "kv_conductor_enabled",
    "kv_store_enabled",
    "kv_store_backend",
    "mmc_local_service_mode",
    "yuanrong_etcd_address",
    "mf_store_service",
    "mf_store_enabled",
    "engine_type",
    "engine_base_name",
)


def load_reference():
    sys.path.insert(0, str(DEPLOYER))
    import lib.constant as C  # noqa: E402
    import lib.utils as utils  # noqa: E402
    from lib.generator import controller, coordinator, engine, k8s_utils  # noqa: E402

    C.DEPLOY_YAML_ROOT_PATH = str(TEMPLATE_DIR)
    k8s_utils.kv_store_reusable = lambda _namespace, _service: False
    controller.generate_unique_id = lambda: FIXED_UNIQUE_ID
    coordinator.generate_unique_id = lambda: FIXED_UNIQUE_ID
    return {
        "C": C,
        "utils": utils,
        "k8s_utils": k8s_utils,
        "engine": engine,
        "controller": controller,
        "coordinator": coordinator,
    }


def sha256(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def config_paths():
    paths = sorted((ROOT / "model_configs").glob("**/user_config.json"))
    example = DEPLOYER / "config_tool" / "output_config" / "user_config.json"
    if example.exists():
        paths.append(example)
    return paths


def synthetic_configs():
    """Hand-written variants for branches the model corpus does not cover."""
    base_path = ROOT / "model_configs/vllm/models/deepseek_v3.1/A3/user_config.json"
    if not base_path.exists():
        return []
    base = json.loads(base_path.read_text(encoding="utf-8"))

    standby = copy.deepcopy(base)
    standby["motor_controller_config"]["standby_config"] = {
        "enable_master_standby": True
    }
    standby["motor_coordinator_config"]["standby_config"] = {
        "enable_master_standby": True
    }
    standby["motor_deploy_config"]["controller_node_selector"] = {
        "tenant": "a",
        "zone": "z1",
    }
    standby["motor_deploy_config"]["coordinator_node_selector"] = {"tenant": "a"}
    standby["motor_deploy_config"]["controller_observability_node_port"] = 31027
    standby["motor_deploy_config"]["coordinator_infer_node_port"] = "30080"
    standby["motor_deploy_config"]["coordinator_obs_node_port"] = "-"
    standby["motor_coordinator_config"]["additional_annotations"] = {
        "tenant.example.com/owner": "team-a"
    }
    standby["motor_coordinator_config"]["additional_labels"] = {
        "tenant.example.com/role": "coordinator"
    }
    standby["motor_controller_config"]["additional_annotations"] = {
        "tenant.example.com/owner": "team-a"
    }
    standby["motor_controller_config"]["additional_labels"] = {
        "tenant.example.com/role": "controller"
    }

    kv_conductor = copy.deepcopy(base)
    kv_conductor["kv_conductor_config"] = {"http_server_port": 50999}

    return [
        ("synth-standby-nodeports", standby),
        ("synth-kv-conductor", kv_conductor),
    ]


def prepare_state(ref, user_config):
    """Replay `deploy.py`'s pre-generation global setup for one config."""
    k8s_utils = ref["k8s_utils"]
    C = ref["C"]
    deploy_config = user_config[C.MOTOR_DEPLOY_CONFIG]
    k8s_utils.update_kv_store_enabled_flag(user_config)
    k8s_utils.update_kv_conductor_enabled_flag(user_config)
    k8s_utils.update_engine_type_flag(user_config)
    ref["engine"].update_engine_base_name(user_config)
    paths = ref["utils"].get_deploy_paths()
    k8s_utils.init_service_domain_name(paths, deploy_config, user_config)
    k8s_utils.g_generate_yaml_list = []
    return paths


def state_snapshot(ref):
    k8s_utils = ref["k8s_utils"]
    return {field: getattr(k8s_utils, f"g_{field}") for field in STATE_FIELDS}


def run_generator(ref, generator, template_name, user_config):
    with tempfile.TemporaryDirectory() as temp:
        target = pathlib.Path(temp) / "manifest.yaml"
        generator(
            str(TEMPLATE_DIR / f"{template_name}_template.yaml"),
            str(target),
            user_config,
        )
        return target.read_text(encoding="utf-8")


def collect(ref, cases):
    rendered = {"controller": [], "coordinator": []}
    for case_id, config_ref, user_config in cases:
        prepare_state(ref, user_config)
        state = state_snapshot(ref)
        for kind in ("controller", "coordinator"):
            generator = getattr(ref[kind], f"generate_yaml_{kind}")
            text = run_generator(ref, generator, kind, user_config)
            entry = {
                "id": case_id,
                "state": state,
                "yaml": text,
                "sha256": sha256(text),
            }
            if isinstance(config_ref, str):
                entry["config_path"] = config_ref
            else:
                entry["config"] = config_ref
            rendered[kind].append(entry)
    return rendered


def build_cases():
    cases = []
    for path in config_paths():
        user_config = json.loads(path.read_text(encoding="utf-8"))
        relative = str(path.relative_to(ROOT)).replace("\\", "/")
        cases.append((relative, relative, user_config))
    for case_id, user_config in synthetic_configs():
        cases.append((case_id, user_config, user_config))
    return cases


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", default=str(OUT))
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)

    ref = load_reference()
    rendered = collect(ref, build_cases())
    document = {
        "schema": 1,
        "unique_id": FIXED_UNIQUE_ID,
        "controller": rendered["controller"],
        "coordinator": rendered["coordinator"],
    }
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
        "wrote %s (controller=%d coordinator=%d)"
        % (out, len(document["controller"]), len(document["coordinator"]))
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

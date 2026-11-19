#!/usr/bin/env python3
"""Freeze the p19 InferServiceSet generator reference outputs.

The Rust port (`crates/motor-deployer/src/generator/infer_service.rs` and
`crates/motor-deployer/src/container_snapshot.rs`) must reproduce these bytes
exactly. Only the non-hermetic seams are replaced:

* ``generate_unique_id`` is pinned so control-role job names are deterministic;
* ``k8s_utils.kv_store_reusable`` returns True only for the synthetic
  ``reuse-target`` job id (no cluster in the fixture run);
* ``get_accelerator_type_from_cluster`` returns a fixed label per hardware
  type (the port injects it through ``ManifestState.accelerator_type``).

Each case records the module globals right before and right after
``init_infer_service_domain_name`` so the Rust test can drive the domain-name
step and then the generator with the same state. Multi-deployment
``init_service_domain_name`` runs unmodified in the script and is *not* part of
this port; its output is captured in ``state_before_infer_init``.
"""

from __future__ import annotations

import argparse
import copy
import hashlib
import json
import os
import pathlib
import posixpath
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
DEPLOYER = ROOT / "examples" / "deployer"
TEMPLATE_DIR = DEPLOYER / "yaml_template"
OUT = ROOT / "fixtures" / "deploy" / "infer_service.json"

FIXED_UNIQUE_ID = "2b3c4d5e6f708192"
REUSE_TARGET_JOB_ID = "reuse-target"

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

A3_CONFIG = "model_configs/vllm/models/deepseek_v3.1/A3/user_config.json"
A5_CONFIG = "model_configs/vllm/models/deepseek_v3.1/A5/user_config.json"
HYBRID_CONFIG = "model_configs/vllm/pd_hybrid/user_config.json"


def load_reference():
    sys.path.insert(0, str(DEPLOYER))
    import lib.constant as C  # noqa: E402
    import lib.utils as utils  # noqa: E402
    import lib.container_ipc as container_ipc  # noqa: E402
    import lib.container_snapshot as container_snapshot  # noqa: E402
    import lib.a5_host_nic as a5_host_nic  # noqa: E402
    from lib.generator import engine, infer_service, k8s_utils  # noqa: E402

    C.DEPLOY_YAML_ROOT_PATH = str(TEMPLATE_DIR)
    # `container_snapshot` validates paths with `os.path`; the reference targets
    # POSIX clusters, so pin posixpath semantics even when the fixture script
    # runs on a Windows host (the Rust port implements the POSIX rules).
    class _PosixOs:
        path = posixpath

        def __getattr__(self, name):
            return getattr(os, name)

    container_snapshot.os = _PosixOs()
    k8s_utils.kv_store_reusable = lambda target_job_id, _service: (
        target_job_id == REUSE_TARGET_JOB_ID
    )
    k8s_utils.get_accelerator_type_from_cluster = (
        lambda hardware_type: HARDWARE_ACCELERATOR_TYPE.get(
            hardware_type, "module-unknown"
        )
    )
    infer_service.generate_unique_id = lambda: FIXED_UNIQUE_ID
    return {
        "C": C,
        "utils": utils,
        "k8s_utils": k8s_utils,
        "engine": engine,
        "infer_service": infer_service,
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
        (
            "env-a5-uboe",
            {"motor_common_env": {
                "ASCEND_GLOBAL_RESOURCE_CONFIG": (
                    '{"comm_resource_config": {"protocol_desc": "uboe:device"}}'
                )
            }},
        ),
        ("env-host-ipc", {"motor_common_env": {"MOTOR_ENABLE_IPC_HOST": 1}}),
    ]


SNAPSHOT_PATHS = {
    "enable_snapshot": True,
    "host_snapshot_image_path": "/host/snapshot",
    "mnt_mount_path": "/mnt/snapshot",
    "device_snapshot_weight_path": "/dev/shm/motor-snapshot",
}


def synthetic_configs():
    """Hand-written variants for branches the model corpus does not cover."""
    a3 = base_config(A3_CONFIG)
    a5 = base_config(A5_CONFIG)
    cases = []

    scaling = copy.deepcopy(a3)
    scaling["motor_deploy_config"]["e_instances_num"] = 2
    scaling["scaling_policy"] = {
        "prefill": {
            "metric": "custom_prefill_util",
            "min_replicas": 2,
            "max_replicas": 5,
            "target": 0.65,
            "target_type": "AverageValue",
        },
        "decode": {"target_type": "Value"},
        "encode": {"metric": "custom_encode_util", "target": 1},
    }
    cases.append(("synth-scaling-policy", scaling))

    standby = copy.deepcopy(a3)
    standby["motor_controller_config"]["standby_config"] = {
        "enable_master_standby": True
    }
    standby["motor_coordinator_config"]["standby_config"] = {
        "enable_master_standby": True
    }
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
    standby["motor_engine_prefill_config"]["additional_labels"] = {
        "tenant.example.com/role": "prefill"
    }
    standby["motor_engine_decode_config"]["additional_annotations"] = {
        "tenant.example.com/owner": "team-a"
    }
    deploy = standby["motor_deploy_config"]
    deploy["controller_node_selector"] = {"tenant": "a", "zone": "z1"}
    deploy["coordinator_node_selector"] = {"tenant": "a"}
    deploy["kv_pool_node_selector"] = {"tenant": "kv"}
    deploy["kv_conductor_node_selector"] = {"tenant": "conductor"}
    deploy["prefill_node_selector"] = {"pool": "p"}
    deploy["decode_node_selector"] = {"pool": "d"}
    deploy["controller_observability_node_port"] = 31027
    deploy["coordinator_infer_node_port"] = "30080"
    deploy["coordinator_obs_node_port"] = "-"
    deploy["coordinator_service_name"] = "custom-infer-service"
    deploy["weight_mount_path"] = "/mnt/custom-weight"
    deploy["scheduling_queue"] = "tenant-queue"
    standby["kv_conductor_config"] = {
        "http_server_port": 50999,
        "conductor_service": "custom-conductor",
    }
    standby["kv_conductor_config"]["additional_labels"] = {
        "tenant.example.com/role": "conductor"
    }
    cases.append(("synth-standby-nodeports", standby))

    memcache = copy.deepcopy(a3)
    memcache["kv_cache_store_config"] = {
        "backend": "memcache",
        "port": 50188,
        "config_store_port": 50189,
        "metrics_port": 50190,
        "local_service_mode": "inprocess",
    }
    cases.append(("synth-kv-memcache", memcache))

    yuanrong = copy.deepcopy(a3)
    yuanrong["kv_cache_store_config"] = {
        "backend": "yuanrong",
        "worker_port": 31501,
        "shared_memory_size_mb": 1024,
        "etcd_address": "etcd.default:2379",
    }
    cases.append(("synth-kv-yuanrong", yuanrong))

    reuse = copy.deepcopy(a3)
    reuse["kv_cache_store_config"] = {
        "backend": "memcache",
        "target_job_id": REUSE_TARGET_JOB_ID,
    }
    cases.append(("synth-kv-reuse", reuse))

    conductor_only = copy.deepcopy(a3)
    conductor_only["kv_conductor_config"] = {"http_server_port": 50998}
    cases.append(("synth-kv-conductor", conductor_only))

    encode = copy.deepcopy(a3)
    encode["motor_deploy_config"]["e_instances_num"] = 3
    cases.append(("synth-encode", encode))

    snapshot_a3 = copy.deepcopy(a3)
    snapshot_a3["motor_deploy_config"]["deploy_mode"] = "infer_service_set"
    snapshot_a3["motor_container_snapshot_config"] = dict(SNAPSHOT_PATHS)
    cases.append(("synth-snapshot-a3", snapshot_a3))

    snapshot_a5 = copy.deepcopy(a5)
    snapshot_a5["motor_deploy_config"]["deploy_mode"] = "infer_service_set"
    snapshot_a5["motor_container_snapshot_config"] = dict(SNAPSHOT_PATHS)
    cases.append(("synth-snapshot-a5", snapshot_a5))

    snapshot_metadata = copy.deepcopy(a3)
    snapshot_metadata["motor_deploy_config"]["deploy_mode"] = "infer_service_set"
    snapshot_metadata["motor_container_snapshot_config"] = {
        "enable_snapshot": True,
        "snapshot_metadata_path": "/host/metadata",
        "host_snapshot_image_path": "/host/snapshot",
        "mnt_mount_path": "/mnt/snapshot",
        "device_snapshot_weight_path": "/dev/shm/motor-snapshot",
    }
    cases.append(("synth-snapshot-metadata", snapshot_metadata))

    return cases


def negative_configs():
    a3 = base_config(A3_CONFIG)

    def variant(mutator):
        config = copy.deepcopy(a3)
        mutator(config)
        return config

    return [
        (
            "neg-scaling-not-dict",
            variant(lambda c: c.update({"scaling_policy": "enabled"})),
        ),
        (
            "neg-scaling-role-not-dict",
            variant(lambda c: c.update({"scaling_policy": {"prefill": "x"}})),
        ),
        (
            "neg-scaling-encode-no-metric",
            variant(
                lambda c: (
                    c["motor_deploy_config"].update({"e_instances_num": 1}),
                    c.update({"scaling_policy": {"encode": {"target": 1}}}),
                )
            ),
        ),
        (
            "neg-scaling-bad-range",
            variant(
                lambda c: c.update(
                    {
                        "scaling_policy": {
                            "prefill": {"min_replicas": 3, "max_replicas": 2}
                        }
                    }
                )
            ),
        ),
        (
            "neg-scaling-target-zero",
            variant(
                lambda c: c.update({"scaling_policy": {"decode": {"target": 0}}})
            ),
        ),
        (
            "neg-scaling-target-type",
            variant(
                lambda c: c.update(
                    {"scaling_policy": {"decode": {"target_type": "Percent"}}}
                )
            ),
        ),
        (
            "neg-snapshot-not-object",
            variant(
                lambda c: c.update({"motor_container_snapshot_config": "enabled"})
            ),
        ),
        (
            "neg-snapshot-enabled-not-bool",
            variant(
                lambda c: c.update(
                    {"motor_container_snapshot_config": {"enable_snapshot": 1}}
                )
            ),
        ),
        (
            "neg-snapshot-relative",
            variant(
                lambda c: c.update(
                    {
                        "motor_deploy_config": {
                            **c["motor_deploy_config"],
                            "deploy_mode": "infer_service_set",
                        },
                        "motor_container_snapshot_config": {
                            **SNAPSHOT_PATHS,
                            "mnt_mount_path": "relative/snapshot",
                        },
                    }
                )
            ),
        ),
        (
            "neg-snapshot-overlap",
            variant(
                lambda c: c.update(
                    {
                        "motor_deploy_config": {
                            **c["motor_deploy_config"],
                            "deploy_mode": "infer_service_set",
                        },
                        "motor_container_snapshot_config": {
                            **SNAPSHOT_PATHS,
                            "mnt_mount_path": "/host/snapshot/mnt",
                        },
                    }
                )
            ),
        ),
        (
            "neg-snapshot-deploy-mode",
            variant(
                lambda c: c.update(
                    {
                        "motor_deploy_config": {
                            **c["motor_deploy_config"],
                            "deploy_mode": "single_container",
                        },
                        "motor_container_snapshot_config": dict(SNAPSHOT_PATHS),
                    }
                )
            ),
        ),
        (
            "neg-snapshot-missing-path",
            variant(
                lambda c: c.update(
                    {
                        "motor_deploy_config": {
                            **c["motor_deploy_config"],
                            "deploy_mode": "infer_service_set",
                        },
                        "motor_container_snapshot_config": {
                            "enable_snapshot": True,
                            "host_snapshot_image_path": "/host/snapshot",
                        },
                    }
                )
            ),
        ),
    ]


def apply_env(ref, env):
    k8s_utils = ref["k8s_utils"]
    overlay = ref["a5_host_nic"].env_requests_a5_host_nic_overlay(env)
    ubg = ref["a5_host_nic"].env_requests_a5_ubg_host_network(env)
    k8s_utils.g_a5_host_nic_overlay = overlay
    k8s_utils.g_a5_ubg_host_network = bool(overlay and ubg)
    k8s_utils.g_host_ipc_enabled = ref["container_ipc"].host_ipc_enabled(env)


def state_snapshot(ref, hardware_type):
    k8s_utils = ref["k8s_utils"]
    state = {field: getattr(k8s_utils, f"g_{field}") for field in STATE_FIELDS}
    state["accelerator_type"] = HARDWARE_ACCELERATOR_TYPE.get(hardware_type)
    return state


def prepare_state(ref, user_config, env):
    """Replay `deploy.py`'s pre-generation setup for one config."""
    k8s_utils = ref["k8s_utils"]
    C = ref["C"]
    deploy_config = user_config[C.MOTOR_DEPLOY_CONFIG]
    k8s_utils.update_kv_store_enabled_flag(user_config)
    k8s_utils.update_kv_conductor_enabled_flag(user_config)
    k8s_utils.update_engine_type_flag(user_config)
    ref["engine"].update_engine_base_name(user_config)
    apply_env(ref, env)
    paths = ref["utils"].get_deploy_paths()
    k8s_utils.init_service_domain_name(
        paths, deploy_config, user_config, skip_kv_store=True
    )
    before = state_snapshot(ref, deploy_config.get(C.HARDWARE_TYPE))
    ref["infer_service"].init_infer_service_domain_name(
        paths["infer_service_input_yaml"], deploy_config, user_config
    )
    after = state_snapshot(ref, deploy_config.get(C.HARDWARE_TYPE))
    k8s_utils.g_generate_yaml_list = []
    return paths, before, after


def run_generator(ref, user_config, env):
    paths, before, after = prepare_state(ref, user_config, env)
    with tempfile.TemporaryDirectory() as temp:
        target = pathlib.Path(temp) / "infer_service.yaml"
        ref["infer_service"].generate_yaml_infer_service_set(
            paths["infer_service_input_yaml"], str(target), user_config
        )
        text = target.read_text(encoding="utf-8")
    return before, after, text


def run_update(ref, infer_text, deploy_config, user_config):
    with tempfile.TemporaryDirectory() as temp:
        target = pathlib.Path(temp) / "infer_service.yaml"
        target.write_text(infer_text, encoding="utf-8", newline="\n")
        ref["infer_service"].update_infer_service_replicas_only(
            str(target), deploy_config, user_config
        )
        return target.read_text(encoding="utf-8")


def build_cases():
    cases = []
    for path in config_paths():
        relative = str(path.relative_to(ROOT)).replace("\\", "/")
        cases.append((relative, relative, base_config(relative), EMPTY_ENV))
    for case_id, user_config in synthetic_configs():
        cases.append((case_id, case_id, user_config, EMPTY_ENV))
    cases.append(("synth-env-a5-uboe", "synth-env-a5-uboe",
                  base_config(A5_CONFIG), synthetic_env_cases()[0][1]))
    cases.append(("synth-env-host-ipc", "synth-env-host-ipc",
                  base_config(A3_CONFIG), synthetic_env_cases()[1][1]))
    for case_id, user_config in negative_configs():
        cases.append((case_id, case_id, user_config, EMPTY_ENV))
    return cases


def update_specs(synthetic_by_id):
    return [
        ("update-same", A3_CONFIG, A3_CONFIG, None),
        (
            "update-scaled-pd",
            A3_CONFIG,
            A3_CONFIG,
            lambda deploy: deploy.update(
                {
                    "p_instances_num": int(deploy.get("p_instances_num", 1)) + 1,
                    "d_instances_num": int(deploy.get("d_instances_num", 1)) + 1,
                }
            ),
        ),
        (
            "update-encode",
            "synth-encode",
            A3_CONFIG,
            lambda deploy: deploy.update({"e_instances_num": 5, "p_instances_num": 1}),
        ),
        (
            "update-hybrid",
            HYBRID_CONFIG,
            HYBRID_CONFIG,
            lambda deploy: deploy.update(
                {
                    "hybrid_instances_num": int(
                        deploy.get("hybrid_instances_num", 1)
                    ) + 1
                }
            ),
        ),
        (
            "update-scope",
            "synth-scaling-policy",
            A3_CONFIG,
            lambda deploy: deploy.update({"job_id": "scaled-job"}),
        ),
    ]


def collect(ref):
    rendered = []
    skipped = []
    generated = {}
    case_configs = {}
    for case_id, config_ref, user_config, env in build_cases():
        case_configs[case_id] = (config_ref, copy.deepcopy(user_config))
        try:
            before, after, text = run_generator(
                ref, copy.deepcopy(user_config), env
            )
        except Exception as exc:  # noqa: BLE001 - negative corpus report
            # `prepare_state` itself succeeds for the frozen negatives; record
            # the same two state snapshots so the Rust test can drive init
            # before asserting the generator error.
            _, before, after = prepare_state(ref, copy.deepcopy(user_config), env)
            entry = {
                "id": case_id,
                "env": env,
                "state_before_infer_init": before,
                "state": after,
                "error": str(exc),
                "error_type": type(exc).__name__,
            }
            if isinstance(config_ref, str) and (ROOT / config_ref).exists():
                entry["config_path"] = config_ref
            else:
                entry["config"] = user_config
            skipped.append(entry)
            continue
        entry = {
            "id": case_id,
            "env": env,
            "state_before_infer_init": before,
            "state": after,
            "yaml": text,
            "sha256": sha256(text),
        }
        if isinstance(config_ref, str) and (ROOT / config_ref).exists():
            entry["config_path"] = config_ref
        else:
            entry["config"] = user_config
        rendered.append(entry)
        generated[case_id] = text

    synthetic_by_id = {case_id: user_config for case_id, user_config in synthetic_configs()}
    updates = []
    update_skipped = []
    for update_id, base_id, config_ref, mutator in update_specs(synthetic_by_id):
        if base_id not in generated:
            update_skipped.append({"id": update_id, "error": f"missing base case {base_id}"})
            continue
        if base_id in synthetic_by_id:
            user_config = copy.deepcopy(synthetic_by_id[base_id])
        else:
            user_config = base_config(config_ref)
        deploy = copy.deepcopy(user_config[ref["C"].MOTOR_DEPLOY_CONFIG])
        if mutator is not None:
            mutator(deploy)
        try:
            text = run_update(ref, generated[base_id], deploy, user_config)
        except Exception as exc:  # noqa: BLE001
            update_skipped.append(
                {
                    "id": update_id,
                    "error": str(exc),
                    "error_type": type(exc).__name__,
                }
            )
            continue
        entry = {
            "id": update_id,
            "input_case": base_id,
            "deploy": deploy,
            "yaml": text,
            "sha256": sha256(text),
        }
        if (ROOT / config_ref).exists():
            entry["config_path"] = config_ref
        else:
            entry["config"] = user_config
        updates.append(entry)

    return {
        "schema": 1,
        "unique_id": FIXED_UNIQUE_ID,
        "reuse_target_job_id": REUSE_TARGET_JOB_ID,
        "accelerator_types": HARDWARE_ACCELERATOR_TYPE,
        "cases": rendered,
        "skipped": skipped,
        "updates": updates,
        "update_skipped": update_skipped,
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
        "wrote %s (cases=%d skipped=%d updates=%d update_skipped=%d)"
        % (
            out,
            len(document["cases"]),
            len(document["skipped"]),
            len(document["updates"]),
            len(document["update_skipped"]),
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

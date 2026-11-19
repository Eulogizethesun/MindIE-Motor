#!/usr/bin/env python3
"""Freeze the p19 storage/Render generator outputs.

Companion to ``scripts/gen_p19_manifest_fixtures.py`` (which owns the original
``fixtures/deploy/manifest.json`` shard). This shard is append-only and freezes
the reference behaviour of:

* ``storage_pvc``  - ``lib.generator.storage.build_storage_pvc_docs`` over the
  same 26-config corpus.
* ``storage_apply`` / ``storage_negatives`` - synthetic ``storage``/``dshm_size``
  configurations applied to the engine-template pod; negatives freeze the exact
  ValueError text.
* ``render_sidecar`` / ``render_argv`` / ``render_negatives`` - the Render
  sidecar reconciled into the Coordinator pod, its exec argv, and rejections.

Only file I/O runs; the generator modules execute unmodified against the frozen
Python reference (tag ``python-reference``).
"""

from __future__ import annotations

import argparse
import copy
import hashlib
import json
import pathlib
import sys
import tempfile
import yaml

ROOT = pathlib.Path(__file__).resolve().parent.parent
DEPLOYER = ROOT / "examples" / "deployer"
TEMPLATE_DIR = DEPLOYER / "yaml_template"
OUT = ROOT / "fixtures" / "deploy" / "storage_render.json"
BASE_CONFIG = ROOT / "model_configs" / "vllm" / "models" / "deepseek_v4_flash" / "A3" / "user_config.json"


def load_reference():
    sys.path.insert(0, str(DEPLOYER))
    import lib.utils as utils  # noqa: E402
    import lib.generator.render as render  # noqa: E402
    import lib.generator.storage as storage  # noqa: E402

    return {"utils": utils, "render": render, "storage": storage}


def sha256(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def relative(path) -> str:
    return str(path.relative_to(ROOT)).replace("\\", "/")


def config_paths():
    paths = sorted((ROOT / "model_configs").glob("**/user_config.json"))
    example = DEPLOYER / "config_tool" / "output_config" / "user_config.json"
    if example.exists():
        paths.append(example)
    return paths


def dump_single(ref, document) -> str:
    with tempfile.TemporaryDirectory() as temp:
        target = pathlib.Path(temp) / "document.yaml"
        ref["utils"].write_yaml(document, str(target), True)
        return target.read_text(encoding="utf-8")


def storage_pvc_cases(ref):
    cases = []
    template = str(TEMPLATE_DIR / "storage_pvc_template.yaml")
    for path in config_paths():
        user_config = json.loads(path.read_text(encoding="utf-8"))
        docs = ref["storage"].build_storage_pvc_docs(template, user_config)
        text = ""
        if docs:
            with tempfile.TemporaryDirectory() as temp:
                target = pathlib.Path(temp) / "storage_pvc.yaml"
                ref["utils"].write_yaml(docs, str(target), False)
                text = target.read_text(encoding="utf-8")
        cases.append(
            {
                "id": relative(path),
                "config": relative(path),
                "template": "yaml_template/storage_pvc_template.yaml",
                "documents": len(docs),
                "yaml": text,
                "sha256": sha256(text),
            }
        )
    return cases


def base_config() -> dict:
    return json.loads(BASE_CONFIG.read_text(encoding="utf-8"))


def synthetic_config(storage=None, dshm=None, render_config=None, hybrid=False) -> dict:
    config = base_config()
    deploy = config["motor_deploy_config"]
    if storage is not None:
        deploy["storage"] = storage
    if dshm is not None:
        deploy["dshm_size"] = dshm
    if hybrid:
        config["motor_engine_union_config"] = copy.deepcopy(config["motor_engine_prefill_config"])
        deploy["hybrid_instances_num"] = 1
    if render_config is not None:
        config.setdefault("motor_coordinator_config", {})["render_config"] = render_config
    return config


ENGINE_TEMPLATE_DOC = list(
    yaml.safe_load_all((TEMPLATE_DIR / "engine_template.yaml").read_text(encoding="utf-8"))
)[0]
COORDINATOR_TEMPLATE_DOC = list(
    yaml.safe_load_all((TEMPLATE_DIR / "coordinator_template.yaml").read_text(encoding="utf-8"))
)[0]

STORAGE_CASES = (
    {
        "name": "dynamic_pvc_defaults",
        "storage": [{"type": "pvc", "storage_class_name": "nfs-rwx-sc"}],
    },
    {
        "name": "dynamic_pvc_full",
        "storage": [
            {
                "type": "pvc",
                "storage_class_name": "nfs-rwx-sc",
                "access_mode": "ReadWriteOnce",
                "size": "512Gi",
                "mount_path": "/mnt/ucm",
                "read_only": True,
            }
        ],
        "dshm_size": "128Gi",
    },
    {
        "name": "existing_claim",
        "storage": [
            {
                "type": "pvc",
                "claim_name": "shared-claim",
                "mount_path": "/mnt/claim",
                "read_only": True,
            }
        ],
    },
    {
        "name": "nfs_and_hostpath",
        "storage": [
            {"type": "nfs", "server": "10.0.0.1", "path": "/export/ucm", "mount_path": "/mnt/nfs"},
            {
                "type": "hostpath",
                "path": "/data/ucm",
                "host_path_type": "Directory",
                "mount_path": "/mnt/host",
            },
        ],
        "dshm_size": "64Gi",
    },
    {
        "name": "disabled_entry_single_dict",
        "storage": {"type": "pvc", "storage_class_name": "sc", "enable": False},
    },
    {
        "name": "single_dict_enabled",
        "storage": {"type": "pvc", "claim_name": "solo", "mount_path": "/mnt/solo"},
    },
)

STORAGE_NEGATIVES = (
    {"name": "storage_not_a_list", "storage": "nope", "op": "storage_entries"},
    {"name": "entry_not_an_object", "storage": [42], "op": "storage_entries"},
    {
        "name": "enable_not_boolean",
        "storage": [{"type": "pvc", "storage_class_name": "sc", "enable": "false"}],
        "op": "storage_entries",
    },
    {"name": "type_required", "storage": [{"mount_path": "/mnt/a"}], "op": "storage_entries"},
    {"name": "type_unsupported", "storage": [{"type": "ceph"}], "op": "storage_entries"},
    {"name": "pvc_needs_class_or_claim", "storage": [{"type": "pvc"}], "op": "storage_entries"},
    {
        "name": "pvc_size_without_unit",
        "storage": [{"type": "pvc", "storage_class_name": "sc", "size": 200}],
        "op": "storage_entries",
    },
    {
        "name": "claim_conflicts_with_provisioning",
        "storage": [{"type": "pvc", "claim_name": "c", "size": "1Gi"}],
        "op": "storage_entries",
    },
    {
        "name": "claim_on_nfs",
        "storage": [{"type": "nfs", "server": "s", "path": "/p", "claim_name": "c"}],
        "op": "storage_entries",
    },
    {
        "name": "nfs_missing_path",
        "storage": [{"type": "nfs", "server": "s"}],
        "op": "storage_entries",
    },
    {
        "name": "hostpath_missing_path",
        "storage": [{"type": "hostpath"}],
        "op": "storage_entries",
    },
    {
        "name": "read_only_not_boolean",
        "storage": [{"type": "pvc", "claim_name": "c", "read_only": "false"}],
        "op": "storage_entries",
    },
    {
        "name": "mount_path_blank",
        "storage": [{"type": "pvc", "claim_name": "c", "mount_path": "   "}],
        "op": "storage_entries",
    },
    {
        "name": "duplicate_mount_path",
        "storage": [
            {"type": "pvc", "claim_name": "a", "mount_path": "/mnt/x"},
            {"type": "pvc", "claim_name": "b", "mount_path": "/mnt/x"},
        ],
        "op": "storage_entries",
    },
    {"name": "dshm_true", "storage": None, "dshm": True, "op": "dshm"},
    {"name": "dshm_unitless", "storage": None, "dshm": 128, "op": "dshm"},
    {"name": "dshm_list", "storage": None, "dshm": ["128Gi"], "op": "dshm"},
)

RENDER_CASES = (
    {
        "name": "cpu_image_full_args",
        "render_config": {
            "enable": True,
            "image_name": "render-cpu:1.0",
            "endpoint": {"host": "127.0.0.1", "port": 8100},
            "launch_args": {
                "renderer_num_workers": 8,
                "max_num_seqs": 32,
                "enable-prefix-caching": True,
                "no-flag": False,
            },
        },
    },
    {
        "name": "gpu_image_defaults",
        "render_config": {"enable": True},
    },
    {
        "name": "hybrid_union",
        "hybrid": True,
        "render_config": {
            "enable": True,
            "image_name": "render-cpu:1.0",
            "endpoint": {"host": "::1", "port": 9100},
        },
    },
    {
        "name": "disabled_removes_sidecar",
        "render_config": {"enable": False},
    },
    {
        "name": "structured_args",
        "render_config": {
            "enable": True,
            "image_name": "render-cpu:1.0",
            "launch_args": {
                "max-model-len": [128, 256],
                "some-config": {"z": 1, "a": [True, None]},
                "flag": True,
            },
        },
    },
)

RENDER_NEGATIVES = (
    {
        "name": "managed_launch_arg",
        "render_config": {"enable": True, "image_name": "cpu:1", "launch_args": {"host": "x"}},
    },
    {
        "name": "bad_renderer_num_workers",
        "render_config": {"enable": True, "image_name": "cpu:1", "launch_args": {"renderer_num_workers": 0}},
    },
    {
        "name": "whitespace_image",
        "render_config": {"enable": True, "image_name": "   "},
    },
    {
        "name": "non_local_endpoint",
        "render_config": {"enable": True, "image_name": "cpu:1", "endpoint": {"host": "10.0.0.1"}},
    },
    {
        "name": "port_out_of_range",
        "render_config": {"enable": True, "image_name": "cpu:1", "endpoint": {"port": 70000}},
    },
    {
        "name": "decode_model_mismatch",
        "mutate": "decode_mismatch",
        "render_config": {"enable": True, "image_name": "cpu:1"},
    },
)


def storage_apply_cases(ref):
    cases = []
    for spec in STORAGE_CASES:
        config = synthetic_config(storage=spec["storage"], dshm=spec.get("dshm"))
        document = copy.deepcopy(ENGINE_TEMPLATE_DOC)
        pod = document["spec"]["template"]["spec"]
        container = pod["containers"][0]
        ref["storage"].apply_storage_volumes(pod, container, config)
        ref["storage"].apply_dshm_size(pod, config)
        text = dump_single(ref, document)
        cases.append(
            {"name": spec["name"], "config": config, "yaml": text, "sha256": sha256(text)}
        )
    return cases


def storage_negative_cases(ref):
    cases = []
    for spec in STORAGE_NEGATIVES:
        config = synthetic_config(storage=spec.get("storage"), dshm=spec.get("dshm"))
        if spec["op"] == "dshm":
            document = copy.deepcopy(ENGINE_TEMPLATE_DOC)
            pod = document["spec"]["template"]["spec"]
            call = lambda: ref["storage"].apply_dshm_size(pod, config)  # noqa: E731
        else:
            call = lambda: ref["storage"].get_storage_entries(config)  # noqa: E731
        try:
            call()
        except ValueError as exc:
            cases.append(
                {
                    "name": spec["name"],
                    "op": spec["op"],
                    "config": config,
                    "error": str(exc),
                }
            )
        else:
            raise AssertionError(f"storage negative {spec['name']} did not fail")
    return cases


def render_sidecar_cases(ref):
    cases = []
    for spec in RENDER_CASES:
        config = synthetic_config(
            render_config=spec["render_config"], hybrid=spec.get("hybrid", False)
        )
        document = copy.deepcopy(COORDINATOR_TEMPLATE_DOC)
        pod = document["spec"]["template"]["spec"]
        ref["render"].configure_render_sidecar(pod, config)
        text = dump_single(ref, document)
        cases.append(
            {"name": spec["name"], "config": config, "yaml": text, "sha256": sha256(text)}
        )
    return cases


def render_argv_cases(ref):
    cases = []
    for spec in RENDER_CASES:
        if not spec["render_config"].get("enable"):
            continue
        config = synthetic_config(
            render_config=spec["render_config"], hybrid=spec.get("hybrid", False)
        )
        argv = ref["render"].build_render_exec_argv(config)
        cases.append({"name": spec["name"], "config": config, "argv": argv})
    return cases


def render_negative_cases(ref):
    cases = []
    for spec in RENDER_NEGATIVES:
        config = synthetic_config(render_config=spec["render_config"])
        if spec.get("mutate") == "decode_mismatch":
            config["motor_engine_decode_config"]["engine_config"]["served_model_name"] = "other"
        document = copy.deepcopy(COORDINATOR_TEMPLATE_DOC)
        pod = document["spec"]["template"]["spec"]
        try:
            ref["render"].configure_render_sidecar(pod, config)
        except ValueError as exc:
            cases.append({"name": spec["name"], "config": config, "error": str(exc)})
        else:
            raise AssertionError(f"render negative {spec['name']} did not fail")
    return cases


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", default=str(OUT))
    args = parser.parse_args(argv)
    ref = load_reference()
    document = {
        "format": "p19-storage-render-v1",
        "generator": "scripts/gen_p19_storage_render_fixtures.py",
        "reference": "examples/deployer/lib/generator/{storage,render,engine}.py + lib/utils.py",
        "storage_pvc": storage_pvc_cases(ref),
        "storage_apply": storage_apply_cases(ref),
        "storage_negatives": storage_negative_cases(ref),
        "render_sidecar": render_sidecar_cases(ref),
        "render_argv": render_argv_cases(ref),
        "render_negatives": render_negative_cases(ref),
    }
    out = pathlib.Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    text = json.dumps(document, indent=2, ensure_ascii=False) + "\n"
    out.write_bytes(text.encode("utf-8"))
    print(
        "wrote %s (storage_pvc=%d storage_apply=%d storage_negatives=%d "
        "render_sidecar=%d render_argv=%d render_negatives=%d)"
        % (
            out,
            len(document["storage_pvc"]),
            len(document["storage_apply"]),
            len(document["storage_negatives"]),
            len(document["render_sidecar"]),
            len(document["render_argv"]),
            len(document["render_negatives"]),
        )
    )


if __name__ == "__main__":
    main()

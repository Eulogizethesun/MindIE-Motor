#!/usr/bin/env python3
"""Freeze the p19 manifest-generator reference outputs (batch 1 part 2).

The Rust port (`crates/motor-deployer/src/yaml.rs` + `src/manifest.rs`) must
reproduce these bytes exactly. Three sections are frozen:

* ``templates``  - all nine ``yaml_template/*.yaml`` files loaded and re-emitted
  through the reference ``lib.utils.load_yaml``/``write_yaml`` path (this is the
  PyYAML layout contract: indentless sequences, insertion order, ``0550``).
* ``mf_store``   - ``generate_yaml_mf_store`` over the 26 configuration corpus.
* ``kv_conductor`` - ``generate_yaml_kv_conductor`` for the configurations that
  enable the KV conductor.

Only file I/O and process-wide service-name state are set up; the generator
modules themselves run unmodified against the frozen Python reference
(tag ``python-reference``). The corpus is the same 25 ``model_configs/**``
configs plus the ``config_tool`` example output used by p19 batch 1.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import sys
import tempfile
import yaml

ROOT = pathlib.Path(__file__).resolve().parent.parent
DEPLOYER = ROOT / "examples" / "deployer"
TEMPLATE_DIR = DEPLOYER / "yaml_template"
OUT = ROOT / "fixtures" / "deploy" / "manifest.json"

TEMPLATES = (
    "controller",
    "coordinator",
    "engine",
    "infer_service",
    "kv_cache_store",
    "kv_conductor",
    "mf_store",
    "single_container",
    "storage_pvc",
)


def load_reference():
    sys.path.insert(0, str(DEPLOYER))
    import lib.utils as utils  # noqa: E402
    from lib.generator import k8s_utils  # noqa: E402
    from lib.generator.kv_cache_store import (  # noqa: E402
        build_kv_store_service_fqdn,
        get_multi_deployment_kv_store_service_name,
    )
    from lib.generator.kv_conductor import generate_yaml_kv_conductor  # noqa: E402
    from lib.generator.mf_store import generate_yaml_mf_store  # noqa: E402

    return {
        "utils": utils,
        "k8s_utils": k8s_utils,
        "build_fqdn": build_kv_store_service_fqdn,
        "kv_store_service_name": get_multi_deployment_kv_store_service_name,
        "generate_mf_store": generate_yaml_mf_store,
        "generate_kv_conductor": generate_yaml_kv_conductor,
    }


def sha256(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def template_cases(ref):
    cases = []
    for name in TEMPLATES:
        source = TEMPLATE_DIR / f"{name}_template.yaml"
        documents = ref["utils"].load_yaml(str(source), False)
        with tempfile.TemporaryDirectory() as temp:
            target = pathlib.Path(temp) / f"{name}.yaml"
            ref["utils"].write_yaml(documents, str(target), False)
            text = target.read_text(encoding="utf-8")
        cases.append(
            {
                "name": name,
                "path": f"yaml_template/{name}_template.yaml",
                "documents": len(documents),
                "yaml": text,
                "sha256": sha256(text),
            }
        )
    return cases


def config_paths():
    paths = sorted((ROOT / "model_configs").glob("**/user_config.json"))
    example = DEPLOYER / "config_tool" / "output_config" / "user_config.json"
    if example.exists():
        paths.append(example)
    return paths


def generate(ref, generator, template_name, config_path, **kwargs):
    ref["k8s_utils"].g_generate_yaml_list = []
    with tempfile.TemporaryDirectory() as temp:
        target = pathlib.Path(temp) / "manifest.yaml"
        generator(
            str(TEMPLATE_DIR / f"{template_name}_template.yaml"),
            str(target),
            kwargs.pop("user_config"),
            **kwargs,
        )
        return target.read_text(encoding="utf-8")


def mf_store_cases(ref):
    cases = []
    for path in config_paths():
        user_config = json.loads(path.read_text(encoding="utf-8"))
        text = generate(ref, ref["generate_mf_store"], "mf_store", path, user_config=user_config)
        cases.append(
            {
                "id": str(path.relative_to(ROOT)).replace("\\", "/"),
                "config": str(path.relative_to(ROOT)).replace("\\", "/"),
                "template": "yaml_template/mf_store_template.yaml",
                "yaml": text,
                "sha256": sha256(text),
            }
        )
    return cases


def kv_conductor_cases(ref):
    cases = []
    service_name = ref["kv_store_service_name"](
        {"kv_store_input_yaml": str(TEMPLATE_DIR / "kv_cache_store_template.yaml")}
    )
    for path in config_paths():
        user_config = json.loads(path.read_text(encoding="utf-8"))
        kv_config = user_config.get("kv_conductor_config")
        if not isinstance(kv_config, dict) or not kv_config.get("http_server_port"):
            continue
        job_id = user_config["motor_deploy_config"]["job_id"]
        ref["k8s_utils"].set_kv_store_service(ref["build_fqdn"](service_name, job_id))
        text = generate(
            ref,
            ref["generate_kv_conductor"],
            "kv_conductor",
            path,
            user_config=user_config,
            kv_conductor_config=kv_config,
        )
        cases.append(
            {
                "id": str(path.relative_to(ROOT)).replace("\\", "/"),
                "config": str(path.relative_to(ROOT)).replace("\\", "/"),
                "template": "yaml_template/kv_conductor_template.yaml",
                "kv_store_service": ref["k8s_utils"].g_kv_store_service,
                "yaml": text,
                "sha256": sha256(text),
            }
        )
    return cases


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", default=str(OUT))
    args = parser.parse_args(argv)
    ref = load_reference()
    document = {
        "format": "p19-manifest-v1",
        "generator": "scripts/gen_p19_manifest_fixtures.py",
        "reference": "examples/deployer/lib/generator + lib/utils.py",
        "templates": template_cases(ref),
        "mf_store": mf_store_cases(ref),
        "kv_conductor": kv_conductor_cases(ref),
    }
    out = pathlib.Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    text = json.dumps(document, indent=2, ensure_ascii=False) + "\n"
    out.write_bytes(text.encode("utf-8"))
    print(
        "wrote %s (templates=%d mf_store=%d kv_conductor=%d)"
        % (out, len(document["templates"]), len(document["mf_store"]), len(document["kv_conductor"]))
    )


if __name__ == "__main__":
    main()

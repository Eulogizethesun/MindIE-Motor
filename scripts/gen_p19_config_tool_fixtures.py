#!/usr/bin/env python3
"""Freeze the p19 config_tool (vllm_to_motor) reference outputs.

The Rust port (`crates/motor-deployer/src/config_tool`) must reproduce these
byte for byte.  The corpus covers both deploy scenarios, all three hardware
presets, and the weight-path / image-name placeholders (the only two optional
CLI inputs).

Only file I/O is stubbed: the converter itself is the unmodified reference
implementation from ``examples/deployer/config_tool/vllm_to_motor.py``.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
TOOL_DIR = ROOT / "examples" / "deployer" / "config_tool"
OUT = ROOT / "fixtures" / "deploy" / "config_tool.json"


def load_reference():
    sys.path.insert(0, str(TOOL_DIR))
    import vllm_to_motor  # noqa: E402

    return vllm_to_motor


def cases(module):
    hybrid = (TOOL_DIR / module.AUTO_HYBRID_SCRIPT).read_text(encoding="utf-8")
    prefill = (TOOL_DIR / module.AUTO_PREFILL_SCRIPT).read_text(encoding="utf-8")
    decode = (TOOL_DIR / module.AUTO_DECODE_SCRIPT).read_text(encoding="utf-8")

    weight = "/home/weights/DeepSeek-V4-Flash-w8a8-mtp"
    image = "mindie-motor-vllm:test-800I-A3-py311"
    for hardware in ("A2", "A3", "A5"):
        for label, weight_path, image_name in (
            ("minimal", None, None),
            ("full", weight, image),
        ):
            deploy = {"image_name": image_name} if image_name else None
            yield {
                "id": "hybrid_%s_%s" % (hardware.lower(), label),
                "scenario": "hybrid",
                "hardware_type": hardware,
                "weight_path": weight_path,
                "image_name": image_name,
                "deploy_overrides": deploy,
                "_scripts": (hybrid, None, None),
            }
            yield {
                "id": "separate_%s_%s" % (hardware.lower(), label),
                "scenario": "separate",
                "hardware_type": hardware,
                "weight_path": weight_path,
                "image_name": image_name,
                "deploy_overrides": deploy,
                "_scripts": (None, prefill, decode),
            }


def render(module, case):
    hybrid, prefill, decode = case["_scripts"]
    if case["scenario"] == "hybrid":
        user, env = module.convert_vllm_hybrid_script_to_user_config(
            hybrid,
            hardware_type=case["hardware_type"],
            weight_mount_path=case["weight_path"],
            deploy_config=case["deploy_overrides"],
        )
    else:
        user, env = module.convert_vllm_scripts_to_user_config(
            prefill,
            decode,
            hardware_type=case["hardware_type"],
            weight_mount_path=case["weight_path"],
            deploy_config=case["deploy_overrides"],
        )
    if not case["image_name"]:
        user["motor_deploy_config"]["image_name"] = module.MANUAL_FILL_IMAGE_NAME
    user_text = json.dumps(module.format_user_config(user), indent=2, ensure_ascii=False) + "\n"
    env_text = json.dumps(env, indent=2, ensure_ascii=False) + "\n"
    return user_text, env_text


def main(argv=None):
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", default=str(OUT))
    args = parser.parse_args(argv)
    module = load_reference()
    entries = []
    for case in cases(module):
        user_text, env_text = render(module, case)
        entries.append(
            {
                "id": case["id"],
                "scenario": case["scenario"],
                "hardware_type": case["hardware_type"],
                "weight_path": case["weight_path"],
                "image_name": case["image_name"],
                "user_config": user_text,
                "env": env_text,
                "user_config_sha256": hashlib.sha256(user_text.encode("utf-8")).hexdigest(),
                "env_sha256": hashlib.sha256(env_text.encode("utf-8")).hexdigest(),
            }
        )
    document = {
        "format": "p19-config-tool-v1",
        "generator": "scripts/gen_p19_config_tool_fixtures.py",
        "reference": "examples/deployer/config_tool/vllm_to_motor.py",
        "cases": entries,
    }
    out = pathlib.Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    # Freeze LF bytes: .gitattributes normalizes blobs to LF, so the registered
    # sha256 must be computed on the checkout form (A12.1; see
    # decisions/p13-fixture-eol-pin.md for the CRLF failure mode).
    text = json.dumps(document, indent=2, ensure_ascii=False) + "\n"
    out.write_bytes(text.encode("utf-8"))
    print("wrote %s (%d cases)" % (out, len(entries)))


if __name__ == "__main__":
    main()

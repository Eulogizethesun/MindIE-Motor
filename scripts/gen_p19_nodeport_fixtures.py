#!/usr/bin/env python3
"""Freeze the p19 NodePort conflict/rewrite reference outputs.

The Rust port (`crates/motor-deployer/src/nodeport_allocator.rs`) reproduces the
cluster-free half of `examples/deployer/lib/nodeport_allocator.py`. The
reference is driven over the four templates that carry NodePorts (controller,
coordinator, single-container and the InferServiceSet CRD) with a synthetic
`kubectl get svc -A -o json` payload; ``kv_store_reusable`` is forced False.
"""

from __future__ import annotations

import argparse
import dataclasses
import hashlib
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
DEPLOYER = ROOT / "examples" / "deployer"
TEMPLATE_DIR = DEPLOYER / "yaml_template"
OUT = ROOT / "fixtures" / "deploy" / "nodeport.json"

JOB_ID = "mindie"
TEMPLATE_FILES = [
    "controller_template.yaml",
    "coordinator_template.yaml",
    "single_container_template.yaml",
    "infer_service_template.yaml",
]

CLUSTER_JSON = {
    "items": [
        {
            "metadata": {"namespace": "other", "name": "busy-controller-obs"},
            "spec": {"ports": [{"port": 1027, "nodePort": 31027}]},
        },
        {
            "metadata": {"namespace": JOB_ID, "name": "self-infer"},
            "spec": {"ports": [{"port": 1025, "nodePort": 31015}]},
        },
        {
            "metadata": {"namespace": JOB_ID, "name": "mindie-server-0-decode"},
            "spec": {"ports": [{"port": 1027, "nodePort": 31017}]},
        },
        {
            "metadata": {"namespace": "kube-system", "name": "cluster-port"},
            "spec": {"ports": [{"port": 443, "nodePort": 32000}]},
        },
    ]
}


def load_reference():
    sys.path.insert(0, str(DEPLOYER))
    from types import SimpleNamespace

    from lib import nodeport_allocator

    nodeport_allocator.subprocess.run = lambda *args, **kwargs: SimpleNamespace(
        returncode=0, stdout=json.dumps(CLUSTER_JSON), stderr=""
    )
    return nodeport_allocator


def sha256(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def dump_yaml(documents) -> str:
    import yaml as ym

    return ym.dump_all(
        documents, allow_unicode=True, default_flow_style=False, sort_keys=False, width=float("inf")
    )


def as_entry(item) -> dict:
    return dataclasses.asdict(item)


def collect(module):
    yaml = __import__("yaml")
    planned = []
    for name in TEMPLATE_FILES:
        relative = f"examples/deployer/yaml_template/{name}"
        planned.extend(module.collect_planned_nodeports([relative]))

    cluster = module.collect_cluster_nodeports()
    conflicts = module.find_conflicts(planned, cluster, JOB_ID)
    remapping = module.allocate_free_ports(conflicts, cluster, planned)

    rewrite = []
    for name in ("coordinator_template.yaml", "single_container_template.yaml", "infer_service_template.yaml"):
        path = str(TEMPLATE_DIR / name)
        docs = yaml.safe_load_all(pathlib.Path(path).read_text(encoding="utf-8"))
        docs = list(docs)
        changed = False
        for doc in docs:
            if not isinstance(doc, dict):
                continue
            kind = doc.get("kind")
            if kind == "Service":
                changed = module._rewrite_service_doc(doc, remapping) or changed
            elif kind == "InferServiceSet":
                changed = module._rewrite_infer_service_set(doc, remapping) or changed
        rewrite.append(
            {"template": name, "changed": changed, "yaml": dump_yaml(docs) if changed else ""}
        )

    guidance = [
        {
            "planned": as_entry(item),
            "owner": as_entry(owner),
            "text": module._format_conflict_guidance(item, owner),
            "showlog_role": module._showlog_role_for(item.purpose),
            "config_key": module._config_key_for(item.purpose),
        }
        for item, owner in conflicts
    ]

    planned_entries = [as_entry(item) for item in planned]
    validate_cases = []
    if conflicts:
        first_planned, first_owner = conflicts[0]
        occupied = max(cluster)
        reserved_target = next(
            (value for value in remapping.values() if value not in cluster), None
        )
        validate_cases = [
            {"name": "ok-free-port", "port": 32500, "old_port": first_planned.port, "error": None},
            {
                "name": "out-of-range",
                "port": 1024,
                "old_port": first_planned.port,
                "error": module_entry(module, 1024, first_planned.port, cluster, planned, remapping),
            },
            {
                "name": "occupied",
                "port": occupied,
                "old_port": first_planned.port,
                "error": module_entry(module, occupied, first_planned.port, cluster, planned, remapping),
            },
            {
                "name": "reserved-by-plan",
                "port": reserved_target if reserved_target is not None else first_planned.port,
                "old_port": first_planned.port,
                "error": module_entry(
                    module,
                    reserved_target if reserved_target is not None else first_planned.port,
                    first_planned.port,
                    cluster,
                    planned,
                    remapping,
                ),
            },
        ]

    purpose_cases = []
    for name, port in [
        ("mindie-motor-coordinator-infer", 1025),
        ("mindie-motor-coordinator-obs", 1027),
        ("mindie-motor-controller-observability", 1027),
        ("observability", None),
        ("robust-service", None),
        ("deploy-obs-sidecar", None),
        ("plain-service", None),
    ]:
        purpose_cases.append(
            {
                "service_name": name,
                "container_port": port,
                "purpose": module._purpose_for(name, port),
            }
        )

    summary_cases = []
    if planned:
        captured = []
        original_info = module.logger.info
        module.logger.info = lambda *args, **kwargs: captured.append(args)
        try:
            module._log_final_port_summary(planned, remapping)
        finally:
            module.logger.info = original_info
        summary = list(captured[-1][1:]) if captured else []
        summary_cases.append(
            {
                "planned": planned_entries,
                "remapping": {str(key): value for key, value in remapping.items()},
                "summary": summary,
            }
        )

    return {
        "schema": 1,
        "job_id": JOB_ID,
        "templates": TEMPLATE_FILES,
        "planned": planned_entries,
        "cluster_json": CLUSTER_JSON,
        "cluster": {str(key): as_entry(value) for key, value in sorted(cluster.items())},
        "conflicts": [
            {"planned": as_entry(item), "owner": as_entry(owner)} for item, owner in conflicts
        ],
        "remapping": {str(key): value for key, value in sorted(remapping.items())},
        "rewrite": rewrite,
        "guidance": guidance,
        "validate": validate_cases,
        "purposes": purpose_cases,
        "summary": summary_cases,
    }


def module_entry(module, port, old_port, cluster, planned, remapping):
    try:
        module._validate_user_port(
            port,
            old_port=old_port,
            cluster=cluster,
            planned=planned,
            remapping=remapping,
            job_id=JOB_ID,
        )
    except RuntimeError as exc:
        return str(exc)
    return None


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", default=str(OUT))
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)

    module = load_reference()
    document = collect(module)
    document["sha256"] = sha256(json.dumps(document, indent=2, ensure_ascii=False, sort_keys=False))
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
        "wrote %s (planned=%d conflicts=%d remapping=%d)"
        % (out, len(document["planned"]), len(document["conflicts"]), len(document["remapping"]))
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

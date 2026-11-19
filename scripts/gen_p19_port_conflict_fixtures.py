#!/usr/bin/env python3
"""Freeze the p19 `port_conflict` reference outputs.

Covers the pure Docker port surface consumed by
`examples/deployer/lib/port_conflict.py`:

* ``collect``  - `collect_engine_listen_ports` per config/role, plain and with
  CLI overrides applied;
* ``spans``    - `_spans` grouping/anchor/span derivation;
* ``reject``   - `_reject_reason` messages;
* ``auto``     - `_auto_port` selection;
* ``controller_ports`` - `docker_controller_ports`;
* ``remap``    - `offer_engine_port_remap` driven through its injected
  `port_in_use_fn` / `describe_fn` / `input_fn` / `isatty_fn` seams.

The reference modules execute unmodified; no patch is applied.
"""

from __future__ import annotations

import argparse
import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
DEPLOYER = ROOT / "examples" / "deployer"
OUT = ROOT / "fixtures" / "deploy" / "port_conflict.json"

ROLES = ("prefill", "decode", "union")


def load_reference():
    sys.path.insert(0, str(DEPLOYER))
    import lib.port_conflict as port_conflict  # noqa: E402

    return {
        "port_conflict": port_conflict,
        "D": port_conflict.D,
    }


def config_paths():
    paths = sorted((ROOT / "model_configs").glob("**/user_config.json"))
    example = DEPLOYER / "config_tool" / "output_config" / "user_config.json"
    if example.exists():
        paths.append(example)
    return paths


def overrides_from_dict(D, payload):
    if payload is None:
        return D.EnginePortOverrides()
    return D.EnginePortOverrides(
        node_manager_port=payload.get("node_manager_port"),
        data_parallel_rpc_port=payload.get("data_parallel_rpc_port"),
        kv_port=payload.get("kv_port"),
        base_port=payload.get("base_port"),
    )


def override_payloads():
    return [
        None,
        {"node_manager_port": 13026},
        {"base_port": 20000},
        {"data_parallel_rpc_port": 19000},
        {"kv_port": 26000},
    ]


def collect_cases(ref):
    D = ref["D"]
    cases = []
    for path in config_paths():
        config = json.loads(path.read_text(encoding="utf-8"))
        relative = str(path.relative_to(ROOT)).replace("\\", "/")
        for role in ROLES:
            for payload in override_payloads():
                overrides = overrides_from_dict(D, payload)
                if overrides.specified():
                    copy = json.loads(json.dumps(config))
                    try:
                        D.apply_engine_port_overrides(copy, role, overrides)
                    except ValueError:
                        continue
                    ports = D.collect_engine_listen_ports(copy, role)
                else:
                    ports = D.collect_engine_listen_ports(config, role)
                if not ports:
                    continue
                cases.append(
                    {
                        "id": f"{relative}:{role}:{payload or 'plain'}",
                        "config_path": relative,
                        "role": role,
                        "overrides": payload,
                        "ports": [[label, port] for label, port in ports],
                    }
                )
    return cases


def span_cases(ref, collect):
    pure = ref["port_conflict"]
    cases = []
    seen = set()
    for case in collect:
        ports = [(label, port) for label, port in case["ports"]]
        key = tuple(ports)
        if key in seen:
            continue
        seen.add(key)
        spans = pure._spans(ports)
        cases.append(
            {
                "id": case["id"],
                "ports": case["ports"],
                "spans": [
                    {
                        "kind": span.kind,
                        "anchor": span.anchor,
                        "span": span.span,
                        "labels": {str(port): label for port, label in span.labels.items()},
                    }
                    for span in spans
                ],
            }
        )
    return cases


def make_spans(ref, payload):
    pure = ref["port_conflict"]
    ports = [(item[0], item[1]) for item in payload]
    return pure._spans(ports)


def reject_cases(ref):
    pure = ref["port_conflict"]
    pure.D.logger.disabled = True
    scenarios = [
        {
            "id": "range-low",
            "ports": [["node-manager", 1], ["data-parallel-rpc", 9000]],
            "port": 0,
            "span": 1,
            "busy": [],
            "describe": {},
        },
        {
            "id": "range-high",
            "ports": [["node-manager", 65535]],
            "port": 65535,
            "span": 2,
            "busy": [],
            "describe": {},
        },
        {
            "id": "reserved-overlap",
            "ports": [["node-manager", 2026], ["data-parallel-rpc", 9000]],
            "port": 2026,
            "span": 1,
            "busy": [],
            "describe": {},
        },
        {
            "id": "in-use-with-holder",
            "ports": [["node-manager", 1026], ["data-parallel-rpc", 9000]],
            "port": 1026,
            "span": 1,
            "busy": [1026],
            "describe": {"1026": "python 4242"},
        },
        {
            "id": "in-use-no-holder",
            "ports": [["node-manager", 1026], ["data-parallel-rpc", 9000]],
            "port": 1026,
            "span": 1,
            "busy": [1026],
            "describe": {},
        },
        {
            "id": "free",
            "ports": [["node-manager", 1026], ["data-parallel-rpc", 9000]],
            "port": 1028,
            "span": 2,
            "busy": [1026],
            "describe": {},
        },
    ]
    cases = []
    for scenario in scenarios:
        spans = make_spans(ref, scenario["ports"])
        reserved = {2026: "controller", 2027: "controller-obs"}
        blocked = pure._blocked(spans, "node-manager", reserved)
        busy = set(scenario["busy"])
        describe = scenario["describe"]

        def in_use(port, busy=busy):
            return port in busy

        def holder(port, describe=describe):
            return describe.get(str(port), "")

        reason = pure._reject_reason(
            scenario["port"], scenario["span"], blocked, in_use, holder
        )
        cases.append({**scenario, "reason": reason})
    return cases


def auto_cases(ref):
    pure = ref["port_conflict"]
    pure.D.logger.disabled = True
    scenarios = [
        {
            "id": "next-free",
            "ports": [["node-manager", 1026], ["data-parallel-rpc", 9000]],
            "kind": "node-manager",
            "busy": [1026],
        },
        {
            "id": "skip-three",
            "ports": [["node-manager", 1026], ["data-parallel-rpc", 9000]],
            "kind": "node-manager",
            "busy": [1026, 1027, 1028],
        },
        {
            "id": "base-span-two",
            "ports": [
                ["node-manager", 1026],
                ["data-parallel-rpc", 9000],
                ["engine-service[0]", 10000],
                ["engine-mgmt[0]", 10001],
            ],
            "kind": "base",
            "busy": [10000],
        },
        {
            "id": "kv-span-two",
            "ports": [
                ["node-manager", 1026],
                ["data-parallel-rpc", 9000],
                ["kv[0]", 50088],
                ["kv[1]", 50089],
            ],
            "kind": "kv",
            "busy": [50088],
        },
    ]
    cases = []
    for scenario in scenarios:
        spans = make_spans(ref, scenario["ports"])
        span = next(value for value in spans if value.kind == scenario["kind"])
        reserved = {2026: "controller", 2027: "controller-obs"}
        blocked = pure._blocked(spans, scenario["kind"], reserved)
        busy = set(scenario["busy"])

        def in_use(port, busy=busy):
            return port in busy

        port = pure._auto_port(span, blocked, in_use)
        cases.append({**scenario, "auto": port})
    return cases


def controller_port_cases(ref):
    D = ref["D"]
    D.logger.disabled = True
    cases = []
    for path in config_paths():
        config = json.loads(path.read_text(encoding="utf-8"))
        relative = str(path.relative_to(ROOT)).replace("\\", "/")
        controller, observability = D.docker_controller_ports(config)
        cases.append(
            {
                "id": relative,
                "config_path": relative,
                "controller": controller,
                "observability": observability,
            }
        )
    return cases


def remap_cases(ref):
    pure = ref["port_conflict"]
    D = ref["D"]
    D.logger.disabled = True
    base_path = ROOT / "model_configs/vllm/models/deepseek_v3.1/A3/user_config.json"
    if not base_path.exists():
        return []
    base = json.loads(base_path.read_text(encoding="utf-8"))
    relative = str(base_path.relative_to(ROOT)).replace("\\", "/")

    scenarios = [
        {
            "id": "not-an-engine-role",
            "role": "kv_store",
            "overrides": None,
            "busy": [1026],
            "answers": [],
            "tty": True,
        },
        {
            "id": "no-conflict",
            "role": "prefill",
            "overrides": None,
            "busy": [],
            "answers": [],
            "tty": True,
        },
        {
            "id": "non-tty-aborts",
            "role": "prefill",
            "overrides": None,
            "busy": [1026],
            "answers": [],
            "tty": False,
        },
        {
            "id": "abort-on-n",
            "role": "prefill",
            "overrides": None,
            "busy": [1026],
            "answers": ["N"],
            "tty": True,
        },
        {
            "id": "auto-assign",
            "role": "prefill",
            "overrides": None,
            "busy": [1026],
            "answers": ["y"],
            "tty": True,
        },
        {
            "id": "explicit-port",
            "role": "prefill",
            "overrides": None,
            "busy": [1026],
            "answers": ["14000"],
            "tty": True,
        },
        {
            "id": "invalid-then-auto",
            "role": "prefill",
            "overrides": None,
            "busy": [1026],
            "answers": ["wat", "y"],
            "tty": True,
        },
        {
            "id": "reserved-then-port",
            "role": "prefill",
            "overrides": None,
            "busy": [1026],
            "answers": ["2026", "14001"],
            "tty": True,
        },
        {
            "id": "override-conflict",
            "role": "prefill",
            "overrides": {"node_manager_port": 1026},
            "busy": [1026],
            "answers": ["y"],
            "tty": True,
        },
    ]
    cases = []
    for scenario in scenarios:
        config = json.loads(json.dumps(base))
        overrides = overrides_from_dict(D, scenario["overrides"])
        args = overrides_from_dict(D, scenario["overrides"])
        busy = set(scenario["busy"])
        answers = list(scenario["answers"])

        def in_use(port, busy=busy):
            return port in busy

        def describe(_port):
            return ""

        def ask(_prompt, answers=answers):
            if not answers:
                raise EOFError
            return answers.pop(0)

        try:
            ok = pure.offer_engine_port_remap(
                config,
                scenario["role"],
                overrides,
                args,
                port_in_use_fn=in_use,
                describe_fn=describe,
                input_fn=ask,
                isatty_fn=lambda tty=scenario["tty"]: tty,
            )
            error = None
        except Exception as exc:  # noqa: BLE001 - recorded verbatim
            ok = None
            error = f"{type(exc).__name__}: {exc}"
        cases.append(
            {
                "id": scenario["id"],
                "config_path": relative,
                "role": scenario["role"],
                "overrides": scenario["overrides"],
                "busy": scenario["busy"],
                "answers": scenario["answers"],
                "tty": scenario["tty"],
                "ok": ok,
                "error": error,
                "result_overrides": {
                    "node_manager_port": overrides.node_manager_port,
                    "data_parallel_rpc_port": overrides.data_parallel_rpc_port,
                    "kv_port": overrides.kv_port,
                    "base_port": overrides.base_port,
                },
                "args_overrides": {
                    "node_manager_port": args.node_manager_port,
                    "data_parallel_rpc_port": args.data_parallel_rpc_port,
                    "kv_port": args.kv_port,
                    "base_port": args.base_port,
                },
            }
        )
    return cases


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", default=str(OUT))
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)

    ref = load_reference()
    collect = collect_cases(ref)
    document = {
        "schema": 1,
        "collect": collect,
        "spans": span_cases(ref, collect),
        "reject": reject_cases(ref),
        "auto": auto_cases(ref),
        "controller_ports": controller_port_cases(ref),
        "remap": remap_cases(ref),
    }
    text = json.dumps(document, indent=2, ensure_ascii=False, sort_keys=False) + "\n"
    out = pathlib.Path(args.out)
    if args.check:
        if out.read_text(encoding="utf-8") != text:
            print(f"[FAIL] {out} differs from the frozen reference", file=sys.stderr)
            return 1
        print(f"[OK] {out} matches the frozen reference")
        return 0
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(text, encoding="utf-8", newline="\n")
    print(
        "wrote %s (collect=%d spans=%d reject=%d auto=%d controller_ports=%d remap=%d)"
        % (
            out,
            len(document["collect"]),
            len(document["spans"]),
            len(document["reject"]),
            len(document["auto"]),
            len(document["controller_ports"]),
            len(document["remap"]),
        )
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

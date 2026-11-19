# p15 契约腿的运行时开关（2026-11-17）

## 背景

roadmap Phase 15 的 Success Criteria 示例为：

```bash
MOTOR_RUNTIME_COORDINATOR=rust MOTOR_RUNTIME_STRICT=1 bash tests/run_tests.sh tests/contract/coordinator/router/
```

同一段 `PLAN.md` §p15 细节同时规定：

> **p15 不交付 `bin/motor-coordinator`，禁止 rust-only 门禁**；provenance 只作为契约腿附属证据，
> 不要求 `components["coordinator"].actual=="rust"`。

## 冲突

`tests/contract/conftest.py` 在 session 级调用 `_runtime_switch.matrix()`。A8 的
strict 语义是：请求 `rust` 且找不到二进制时**硬失败**（`RuntimeUnavailableError`）。
p15 没有 `bin/motor-coordinator`，因此 `STRICT=1` 会让整个契约目录 23 个用例在
collection 阶段全红，无法产出契约证据；这与「禁止 rust-only 门禁」直接矛盾。

## 采用的做法

`scripts/p15_gate.sh` 的契约腿以**默认 python 运行时**执行：

```bash
bash tests/run_tests.sh tests/contract/coordinator/router/ \
    --junitxml out/p15-contract-python.xml --meta out/p15-contract-python.meta.json
```

随后按 PLAN 要求跑 `check_pytest_baseline.py --scope` 与 `check_skips.py`。
provenance 仍由 conftest 写出（`out/runtime_provenance.json`），但**不**作为
`p15-contract-python` 的判据，也不要求 coordinator 行为 rust。

## 影响面

只影响 p15 契约腿的环境变量；`p15-contract-python` 的 marker 仍是
`P15_STEP_RC contract-python=0` + `P15_CONTRACT_PY_BASELINE=ok` + `P15_CONTRACT_PY_SKIPS=ok`。
p17 交付 `bin/motor-coordinator` 后，按 p17 的角色级矩阵恢复 strict rust 腿。

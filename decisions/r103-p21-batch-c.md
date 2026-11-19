# p21 批 C：A33 六状态硬件门、deferred 寄存器与 harness 字段

- 日期：2026-11-18（run iteration 103）
- 方案：`PLAN.md` §p21 细节（A33 六状态 / `out/blocked-hardware.json` 输入寄存器 / p21 首批交付）、
  A34.3f、§Acceptance A33、§p0 (v)
- 证据：`out/r103-*.log`（见 PROGRESS 轮次日志）

## 1. 交付

| 交付 | 行为 |
|---|---|
| `tools/deploy/run_smoke_suite.sh`（改写） | case 级六状态 `PASS/DEFERRED/FAIL/BLOCKED/NOT_RUN/RESTORATION_FAILED`；rc `0/0/3/3/1/1`；`--blocked-hardware` **只读**归一化（`BLOCKED|NOT_RUN` + 合法 probe → `DEFERRED`；`FAIL|RESTORATION_FAILED` 永不归一，**寄存器中存在该 case 也**写 `warnings[]{code:"probe-on-terminal-failure"}`）；`out/smoke.json` 同时写 `status`/`raw_status`/`deferred_cases[]`/`counts.DEFERRED`/`warnings[]`；`--selftest` 基础序列 `0/0/3/3/1/1` + 4 反例 |
| `scripts/acceptance_selftest.sh` | gate-summary 交叉正控补 `--p21-result` 输入（PASS 分支自 p21 起要求硬件结论），否则正控被误判为红 |
| `tools/deploy/p21_probes.py`（新增） | 生成/校验 `out/blocked-hardware.json`：schema、`decision_id` 经 `git cat-file -e HEAD:<path>` 可解析、`probe_artifact` 存在且 sha256 相等、六 case 覆盖、`missing_capabilities` 精确；`--selftest` 8 反例 |
| `scripts/write_not_proven.sh` | case 状态集合改为 A33 六值（`--p21-status` 仍五值）；smoke `overall` 接受 `DEFERRED`；`DEFERRED` case → `deferred/hardware` 五字段，evidence 取 probe artifact；`FAIL` 带 probe 仍为 open（不被吸收）；新增两条 selftest |
| `scripts/write_gate_summary.sh` | PASS 分支读 `out/p21-result.json`，写 `p21_hardware_overall`/`deferred_count`；`hardware_overall ∈ {PASS, DEFERRED}`；PASS 不变量新增 open `hardware==0`；新增 3 条负例 |
| `scripts/check_progress_schema.sh` | `tools/deploy/run_smoke_suite.sh` 加入 §p0 (v) harness 触发清单，触发扫描路径同时包含 `tools/deploy/` |
| `capabilities/deps-allowlist.toml` + `scripts/check_deps_dag.sh` | 第 100 轮 A1/A2：删除 `motor-coordinator` 的 `[packages]`/`[allowed]`/`component_crates` 幻影登记；`cargo-exact` 增加“登记 ⇒ workspace 成员”下界 |

case 执行层：能力探测（`npu`/`k8s`/`container-runtime`）缺失 → `BLOCKED` 并给出
`missing_capabilities`；能力齐备时执行 `tools/deploy/hardware_cases/<case_id>.sh`
（契约：rc 0 = PASS，非 0 = FAIL，`P21_CASE_RESTORATION=ok|failed` 决定
`RESTORATION_FAILED`）；driver 缺失记 `NOT_RUN`，绝不记 PASS。

## 2. §p0 (v) 触发清单的解释

PLAN §p21 交付注记要求把 `tools/deploy/run_smoke_suite.sh` 加入 §p0 (v) 触发文件清单。
§p0 (v) 正文的 `git log … -- scripts/` 路径过滤无法覆盖 `tools/deploy/`，因此
`_harness_changed()` 的 git pathspec 扩为 `scripts/ tools/deploy/`，`HARNESS_FILES` 含该文件。
PLAN 正文不改（方案只由 plan-audit 修改）；若 plan-audit 认为路径面应收窄，只需回退一行 pathspec。

## 3. §p0 (v) 重记（第 37 段）

本批 5 个提交使 §p0 (v) 触发（harness 文件 + A2 边面）：

| 提交 | 内容 |
|---|---|
| `5cf9b217` | A33 六状态 / 寄存器 / harness 字段 |
| `ddc07cca` | 删除 `motor-coordinator` 幻影登记 + cargo-exact 下界 |
| `553fd1f8` | `source-coverage.md` 的 p18 daemon/process 目标 crate 改为 `motor-coordinator-api` |
| `77c7e939` | acceptance selftest 的 gate-summary 正控补 `--p21-result` |
| `3470a417` | 终态 case 的寄存器 probe 只记 warning |

重记绑定 `F=3470a417`，第 37 段 base `b27d3e5c`，证据见 `out/r103-p0-*`。

## 4. 未纳入本批

- `BASE[p21]` / `PHASE_MARKERS[p21]` / `AUDITED_PHASES` 的 p21 扩展仍等待
  `r100-audit-count`（`AUDITED_PHASES` 13 项与 `AUDIT_PHASES_COUNT=12` 互斥）的 plan-audit 裁决；
  裁决前不记录 p21 gate。
- `tools/deploy/p21_gate.sh`（批 D）与 p21 的 not-proven/rollback 组装。

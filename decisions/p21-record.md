# p21 记录收口（iteration 106）

- 轮次：2026-11-18（run iteration 106）
- 关联：`PLAN.md` §p21 细节；`out/gate-p21.json`

## 1. 记录口径

- `commits[]`（11，时间序）：`132362c6 7bc154e0 32b37188 5cf9b217 ddc07cca 553fd1f8 77c7e939 3470a417 056356ea df2204e8 16472942`
- `rollback_reverted[]` = 上表逆序；`rollback_verified_for=16472942`。
- 证据单树：`source_head=a530662e`、`snapshot_tree=57cd8992…`；gate / selftest / `p21-rust-ci` / `p21-rollback` 四腿在同一快照树上运行（同一 HEAD、工作区无 tracked 改动）。
- `gate_exit=0`、`P21_GATE_STATUS=DEFERRED`（硬件 A33 6/6 deferred）、`product_tree_equal=true`、`audit_skip_form=first`。
- 性能：首跑 `noise_ratio=1.0755` → `status=INVALID`（按 PLAN 必须重校准后重跑）；重跑 `noise_ratio=1.0018`、`P21_PERF=ok`、`P21_RPS=49.75`、`P21_AGGREGATE_COVERAGE=22/22`、`P21_ROUTE_COMMITMENTS=7/7`。

## 2. gate-script-only 与 fix-up 提交

- `4803af49`：`P21_PINNED_COMMITS` 补批 D 三提交（gate-script-only）。
- `3e6138fd`/`d2842f07`：p0 harness 修复（acceptance BASE 正控补 p21；rust_ci BASE 期望补注册的 p22）。
- `4ece1cfd`：N09 `HARNESS_FILES` 增补 `write_gate_summary.sh` 并与 PLAN 双向相等。
- `0389f7d7`：p21 回滚 drill 改在 p21 交付 tip 上合成 base，并对两类可重复冲突做确定性消解（提交新增的交付文件 → 删除；`PROGRESS.md` → 保留 drill 侧），逐条打印 `CONFLICT_RESOLVED`。

## 3. p18 七条路由承诺的关闭

`tools/deploy/p21_gate.sh` 的 route 步骤在本次运行中打印 `P21_P18_CLOSE=closed`，以
`artifact:out/p21-routes.json@sha256:57a363c0…` 关闭 `p18-b1..b7`。随后一次 linux-gate
运行按快照 `git checkout -f` 覆盖了 tracked 的 `out/not-proven-p18.json`（回到 open）。
本地按同一次运行的探针 artifact（同一 sha）重新落盘，`write_not_proven.sh --phase p18 --check`
rc0、p21 `--check` rc0、聚合 34 条与 `write_gate_summary` `all_green=true rows=22` 均复验通过。

## 4. 第 106 轮 plan-audit N01–N10 处置

| finding | 处置 |
|---|---|
| N01 wrapper 入口映射 | immediate：实现已是 p21→`tools/deploy/p21_gate.sh`，记录不受影响 |
| N02 BASE_EXTRA/BASE_REQUIRED 字面量 | backlog：PLAN 已改，脚本已一致；无门禁变化 |
| N03 p21 基础集合 16 | immediate：`BASE["p21"]`、`BASE_ID_COUNTS=16`、acceptance 16/16 |
| N04 rollback recompute | backlog：PLAN 字面量与脚本一致（`{p21,p22}`），无门禁变化 |
| N05 p22 审计豁免与开工前置 | backlog：p22 开工前义务，记入 `Next` |
| N06 aggregate 只认 22/22 + 输入入库 | immediate：22 份 `out/not-proven-p*.json` 全部 tracked 且未改写 |
| N07 p21-gate-selftest 具名 artifact | immediate：`out/p21-gate-selftest.attempt2.log` |
| N08 p22 staged 本地腿判据 | backlog：p22 开工前置 |
| N09 HARNESS_FILES 双向相等 | immediate：`4ece1cfd` + p0 第 106 轮重记（77 commits/40 段） |
| N10 all_green 非 DONE 谓词 | backlog：p22/DONE 断言时消费 |

backlog 条目已登记在 `PROGRESS.md` 的 `Next`。

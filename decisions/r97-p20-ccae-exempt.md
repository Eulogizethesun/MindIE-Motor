# p20 批 B · ccae_reporter 条件分支裁决（scope-residual 登记）

decision_id: R97-P20-CCA-EXEMPT
phase: p20（批 B）
status: accepted（豁免并登记）

## 背景

- 方案对 `ccae_reporter` 给的是**条件分支**（PLAN §p20 细节）：
  `capabilities/capability-matrix.md` 存在 `ccae_reporter` 的 `scope-residual` 条目 ⇒ 批 B 只跑
  `cargo test -p motor-deployer --features tools --test log_collect --test patch_apply` 并记录豁免 id；
  否则才跑 `--features tools,kafka --test ccae_reporter`。
- roadmap §Phase 20 明确把该子项标为**可选**，并写“ccae 子项可以豁免并登记”。
- p20 批 B 的实际功能交付为长尾工具 `log_collect` 与 `patch`（`crates/motor-deployer/src/tools/{log_collect,patch}.rs`
  + 两个具名 target），已按 Python 参考逐项对拍；未对 `ccae_reporter`（约 2.4k 行 Python，含 watchdog、
  HTTP 调试口与 Kafka 生产者）做 Rust 化。

## 裁决

1. 在 `capabilities/capability-matrix.md` 的 `scope-residual` 表登记
   `examples/features/observability/ccae_reporter`，理由与 p22 的删除/豁免边界一致：
   - 唯一启动路径入口是 `examples/deployer/startup/roles/**` 的 `ENABLE_CCAE_REPORTER=1` 条件守卫
     （批 A 已把无条件 `python3 -m ccae_reporter.run &` 改为条件分支，默认关闭）；
   - 无 Dockerfile、ConfigMap 资产或 YAML 模板安装/引用它；
   - 不进入 wheel、不进入门禁机运行时。
2. `scripts/p20_gate.sh --batch b` 按矩阵二选一，走 `--features tools` 分支，并打印
   `P20_CCA_EXEMPT=scope-residual:examples/features/observability/ccae_reporter`；
   不引入 `librdkafka`，`kafka` feature 保持默认关闭。
3. 该豁免 id 写入 `p20-features` 的 evidence；`P20_STEP_RC batch-b=0` 仍由同一日志行承载。

## 与 PLAN 文字的遗留差异（交 plan-audit）

PLAN §p20 细节在 R95 落盘时另有一句事实陈述：“按 `capabilities/capability-matrix.md`，
`ccae_reporter` 当前**不是** `scope-residual` ⇒ 必须跑 `--features tools,kafka --test ccae_reporter` 分支”。
本轮按 roadmap 的“可豁免并登记”把矩阵状态改变后，该句的前提不再成立，分支规则（第 1 条）自动选择豁免腿。
**session 不改 PLAN**；该句的措辞由下一轮 plan-audit 裁决（已在 `PROGRESS.md` 的 `Next` 以
`r97-p20-ccae-exempt-plan-text` 登记）。

## 反例（不得扩大）

- 若后续 phase 重新选择 Rust 化 `ccae_reporter`，必须先删除本矩阵条目，否则门禁仍按豁免腿运行。
- 豁免不等于删除：p22 仍按 §Phase 22 的 grep/打包门处理该目录（`scope-residual` 不删源码、不进镜像）。

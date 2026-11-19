# p20 两段回滚：批 A / 批 B 的 commit 集合

decision_id: R98-P20-ROLLBACK-SEGMENTS
owner: p20
触发: `scripts/p20_gate.sh --final` 的 `rollback_block` 从本文件读取
`P20_SEG1_COMMITS`/`P20_SEG2_COMMITS`（PLAN §p20 细节：seg1 = 批 A 全部 sha，
seg2 = 批 B 全部 sha；两批各按段内逆序 revert）。

## 段划分

P20_SEG1_COMMITS=6bd1dc80
P20_SEG2_COMMITS=5470aa71 f7783816 28e5449e ea492a64 dacc2116

- seg1 = 批 A 交付提交 `6bd1dc80`（probe/prestop 退出码矩阵、Pod 钩子、启动路径
  切换、启动资产清单），base `ed9efae9`（= `6bd1dc80^`，即
  `acceptance_selftest.sh` 的 `PHASE_BASE["p20"]`）。
- seg2 = 批 B 交付提交 `5470aa71`（`log_collect`/`patch_apply`、ccae 条件分支与
  两段回滚契约）与其两个 fix-up：`f7783816`（`startup_assets.rs` rustfmt，p0 重记时 linux-gate
  `rust_ci.sh` 的 fmt 步骤发现）与 `28e5449e`（`tests/log_collect.rs` /
  `tests/patch_apply.rs` 的 `#![cfg(feature = "tools")]` 门控，同一 rust_ci 的
  workspace 测试发现）与 `ea492a64`（三个 `[[test]]` 的 `required-features`，
  A12.11 空 target 检查）与 `dacc2116`（第 98 轮 plan-audit 的 wheel 成员 / A17 登记 /
  启动脚本 guard / p20 gate 验收面），base `ec5092da`（= `5470aa71^`）。四个 fix-up 都是产品
  路径提交（`crates/motor-deployer/**`），必须进 `commits[]` 并由本段覆盖
  （TAIL 归属规则）。
- 批 A/批 B 之间的 `[plan]` 提交 `ec5092da` 与各 evidence/iteration 提交
  （`ebe654fc`/`06afe087`/`55b20f84`/`0676aae0`）均为 evidence-only：路径面只含
  `out/`、`PROGRESS.md`、`decisions/`、`openspec/`，由
  `record_phase_gate.sh::_evidence_only_commit` 从 CAND 过滤，因此既不属于
  `commits[]`，也不进入任何回滚段。

## 回滚谓词（PLAN §p20 细节）

- 段顺序：先 seg2（批 B，较新）再 seg1（批 A）；每段内按时间序逆序
  `git revert --no-edit`，逐条打印 `REVERT_OK <sha> revert_rc=0`，随后
  `cargo check --workspace --locked` 并打印 `P20_ROLLBACK_SEG<n>_CHECK_RC=0`。
- 冲突白名单（`p20_rollback_path_allowed`）：`crates/motor-deployer/**`、
  `examples/deployer/**`、`capabilities/**`、`scripts/**`、`fixtures/**`、
  `parity/**`、`tests/**`、`PROGRESS.md`、`PLAN.md`、`decisions/**`、
  `openspec/changes/mindie-motor-master/**`、`out/**`；白名单外冲突 ⇒ 段失败，
  不允许扩大到产品路径。
- 主谓词：`MOTOR_RUNTIME_DEPLOYER=python` 下
  `components["deployer"].actual == "python"` 且 probe/prestop 退出码矩阵与夹具
  逐行相等，主日志（`out/p20-rollback-main.attempt<N>.log`）打印
  `P20_ROLLBACK_MAIN=0` + `P20_ROLLBACK_SEG{1,2}_CHECK_RC=0`
  （`rollback_main_ok` 逐条复核）。

## 与 gate JSON 的绑定

`out/gate-p20.json` 的 `rollback_segments[]` 两段的 `base`/`log_artifact` 取自
`--final` 实际产出的 `out/p20-rollback-seg{1,2}.attempt<N>.log`；
`rollback_verified_for = dacc2116`（= `commits[-1]`）。

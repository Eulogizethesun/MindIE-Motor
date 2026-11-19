# R85 p17 CAND 窗口 extras 登记

decision_id: R85-P17-CAND-EXTRAS
authority: `workflow/plan-audit/1794917027/decision.md`（REVISE / phases=keep）与
`PLAN-amendments.md` §rollback_extra_commits（第 85 轮）
applied_by: session iteration 86（只执行修订载荷，不改方案）

## 1. 窗口与准入

p17 的 CAND 窗口覆盖 `e168f15c..0438f5b2` 之间的 p17 归属提交。以下三个提交在窗口内但
不属于产品交付、也不是 harness 交付的 `commits[]` 成员，按既有规则登记为
`rollback_extra_commits[]`（`reason` + 可解析 `decision`），**不新增回滚段**，不改变
`rollback_verified_for == commits[-1] == 0438f5b22f767d2b18ec94bfa3a52ac1e6301ec2`。

| # | sha | 标题 | 准入规则 | reason |
|---|---|---|---|---|
| 1 | `9f96fd83` | `[fix-up] R78-7：回滚段 sha 归一化 + p15 seg3 base 取父提交` | R38-12（gate-script-only） | `gate-script-only p0 harness` |
| 2 | `95842044` | `[fix-up] R78-7：wheel 正控夹具补 motor-coordinator 成员` | R38-12（gate-script-only） | `gate-script-only p0 harness` |
| 3 | `7580d771` | `[docs] iteration 81：消费第 78 轮 plan-audit 修订（§p17 执行面与 20 锚点）` | R58-1（路标/规则落地闭集） | `rule-landing plan-audit` |

## 2. 路径证据

- `9f96fd83`：`scripts/acceptance_selftest.sh`、`scripts/check_progress_schema.sh`、
  `scripts/p15_rollback.sh`、`scripts/record_phase_gate.sh` —— 全部 `scripts/**`，
  无 `_is_product_path()` 命中。
- `95842044`：`scripts/acceptance_selftest.sh` 单文件，`scripts/**`。
- `7580d771`：`PLAN.md`、`openspec/changes/mindie-motor-master/roadmap.md` 与
  `scripts/**` 的规则落地闭集；`_rule_landing_path_ok()` 的允许集合。

## 3. 不登记

- `1f2e3a23`（`[fix-up] p17：R81 执行面与记录侧收口`）：触及 `scripts/**` + `PLAN.md` +
  roadmap + `decisions/**`，但不触产品路径；按 §Phases 尾窗规则不构成 `commit-set`，
  也不满足 R38-12/R58-1 的 extra 形态，因此 `commits[]`/`rollback_extra_commits[]` 均不登记。
- 本轮（第 85 轮修订落地）的 `[fix-up] p17` 提交只更新 `scripts/**` 与 `decisions/**`；
  其中 gate-script-only 的 `scripts/p17_rollback.sh` 改动按 R65-1 追加到
  `decisions/r83-p17-rollback-extras.md`，其余 harness 改动由 §p0 (v) 重记承接。

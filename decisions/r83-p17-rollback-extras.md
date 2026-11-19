# R83 p17 回滚 extra 登记（gate-script-only）

decision_id: R83-P17-ROLLBACK-EXTRAS
authority: `workflow/plan-audit/1794912215/decision.md`（R83-8）+ `PLAN-amendments.md` R83-8

## 归属

以下三个 `[fix-up] p17` 提交只改 `scripts/p17_rollback.sh`（gate-script-only，不触产品路径），
按 R65-1 登记为 `rollback_extra_commits[]`，**不新增回滚段**，不改变
`rollback_verified_for = 0438f5b2`：

| # | sha | 标题 | diff |
|---|---|---|---|
| 1 | `d112e8fc1c9f2b0007ae6cf50ea4320e1a1dd8e2` | `[fix-up] p17：回滚段钉住批 B 提交 0438f5b2` | `scripts/p17_rollback.sh` |
| 2 | `6070121863b0ccfd72f7cd9c437dda5fc0955196` | `[fix-up] p17：回滚 gate-script-only 冲突的确定性解决（R52-2）` | `scripts/p17_rollback.sh` |
| 3 | `2ca0a30c91961cc5fcd650ccbc08c5f7d85734fb` | `[fix-up] p17：回滚钉住列表改为完整 40-hex（selftest 正控）` | `scripts/p17_rollback.sh` |

- `reason = gate-script-only`
- `decision = decisions/r83-p17-rollback-extras.md`
- 三者均不改变 `commits[]`（`e8c06400`、`e168f15c`、`0438f5b2`）与两段回滚字面。

## 不登记

- `cbd9091fe0b6b8057c97e61710697d4b2b192aef`（本轮 `[fix-up] p17：R83 批序谓词改为重放树 S + 记录侧/同步侧收口`）
  触及 `PLAN.md`/`PROGRESS.md`/`decisions/**` + `scripts/**`，**不动产品路径**；按 §Phases 尾窗规则与
  `1f2e3a23` 同理不登记 `commits[]`/`rollback_extra_commits[]`（它也不是 gate-script-only）。它只触发
  §p0 (v) 重记（`record_phase_gate.sh` 属 harness 闭集），不改变 `rollback_verified_for`。
- `42a781249ca340b78dd995605bdccd5001cbfc08`（`[fix-up] p17：登记 gate-script-only fix-up 为回滚 extra`）
  只改 `decisions/r81-p17-gate-script-fixups.md`，是决策文档而非 gate 行为；按历史惯例（p4 `1dbdd842`
  等 docs/证据提交）不登记 `commits[]`/`rollback_extra_commits[]`。
- `1f2e3a23` 见 `decisions/r83-p17-rollback.md` §1（尾窗规则不要求登记）。
- `decisions/r81-p17-gate-script-fixups.md` 的既有结论保持不变，本文件不 supersede 它。

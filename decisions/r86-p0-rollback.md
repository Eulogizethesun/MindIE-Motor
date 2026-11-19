# R86 p0 第 33 段回滚演练（R85 修订落地）

decision_id: R86-P0-ROLLBACK
owner: p0（harness 重记）
trigger: `2fa91d94`（`[fix-up] p17：R85 修订落地`）修改了 p0 harness 闭集
（`scripts/record_phase_gate.sh`、`scripts/acceptance_selftest.sh`、
`scripts/p17_gate.sh`、`scripts/p17_rollback.sh`、`scripts/check_plan_roadmap_sync.sh`），
按 PLAN §p0 (v) 需要重记 p0 gate 并补一段回滚。

## 段定义

| 段 | commits（新→旧） | base | 日志 |
|---|---|---|---|
| 33 | `2fa91d94` | `c639a2e4`（= `2fa91d94^`，真实祖先） | `out/r86-p0-rollback-drill.attempt1.log` |

- 回滚在 `HEAD`（`5d7db964`）的 detached worktree 中真实执行 `git revert --no-edit 2fa91d94`。
- 结果：`REVERT_OK sha=2fa91d94 revert_rc=0`、`P0_ROLLBACK_OVERALL_RC=0`（回滚树 `9bede4e3`）。
- 无冲突，无 `CONFLICT_RESOLVED` 行。
- 回滚树删除 `decisions/r85-p17-cand-extras.md`，恢复 PLAN 到上一修订版与旧 scripts；
  这是本段预期产物，不影响产品路径。

## 与历史段的关系

- 第 32 段（`cbd9091f`，base `d4ef65a9`）保持有效；本段只是在其后追加。
- 段 base 均为真实祖先：`c639a2e4` 是 `2fa91d94` 的父提交，且不等于被 revert 的 sha。
- `rollback_verified_for` 在本轮重记后为 `2fa91d94`。

## 证据

- `out/r86-p0-rollback-drill.attempt1.log`
- `out/r86-p0-host.log`（19 步全 0）
- `out/r86-p0-rust-ci.log`、`out/r86-p0-pytest.log`（本轮重记）

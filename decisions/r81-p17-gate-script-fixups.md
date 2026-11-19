# p17 gate-script-only fix-ups（回滚 extra 登记）

- 决策 id: r81-p17-gate-script-fixups
- 日期: 2026-11-17

## 背景

p17 的回滚段按批钉住产品提交：批 A = `e168f15c`/`e8c06400`，批 B = `0438f5b2`。
在批 B 之后又产生了仅触及 `scripts/p17_rollback.sh` 的 fix-up，用于：

1. `d112e8fc`：把批 B 提交加入钉住列表（否则批 A 的 revert 与批 B 的
   build.sh/wheel-expect 改动冲突）；
2. `60701218`：按 R52-2 为 **gate-script-only** 的 delete/modify 冲突加确定性解决
   （白名单仅 `scripts/p17_gate.sh`/`scripts/p17_rollback.sh`/`scripts/role_supervision_drill.sh`，
   记录 `CONFLICT_RESOLVED ... decision=r81-p17-gate-script-only`）；
3. `2ca0a30c`：把钉住列表从短 sha 改为完整 40-hex，满足 `p17_rollback.sh --selftest`
   的“显式唯一 40-hex”断言。

这三者都不触及产品代码（`crates/**`、`motor/**`、`tests/**`、`fixtures/**`、`capabilities/**`、
`build.sh`、`setup.py`），属于 R65-1 允许的 phase-owned gate fix-up。

## 决策

- 上述提交登记为 p17 的 `rollback_extra_commits`（`reason=gate-script-only`，
  `decision=r81-p17-gate-script-fixups`），不进入 `commits[]`；
- `rollback_verified_for` 取 `commits[]` 的最末产品提交（批 B `0438f5b2`）；
- 回滚段只覆盖产品提交；fix-up 以 extra 形式被 `rollback_reverted[]`/extra 集合双向覆盖。

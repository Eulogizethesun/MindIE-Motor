# p14 回滚演练的冲突解决策略（R65-2）

日期：2026-11-17（run 20261115T171346Z-2393d5，第 65 轮 plan-audit 裁决）

## 适用范围

`scripts/p14_rollback.sh` 在分离 worktree 中逆序 revert p14 两批提交时产生的
工作树冲突。冲突解决行必须可由机检消费：

```
CONFLICT_RESOLVED sha=<short> path=<path> strategy=<theirs|ours|rm> decision=<id>
```

`decision` 指向本文件（默认）或同目录下的其它决策文件，且必须在记录时的 `HEAD`
可解析（`git cat-file -e HEAD:<path>`）。

## 路径闭集与禁令（与 `record_phase_gate.sh` / `check_progress_schema.sh` 同口径）

- 允许：`Cargo.lock`、`scripts/**`、`PROGRESS.md`、`out/not-proven-*.json`、`decisions/**`。
- 禁止（出现即该 attempt 无效、不得打印 `P14_ROLLBACK_MAIN=0`）：
  `crates/`、`fixtures/`、`capabilities/`、`parity/`、`tests/`、`motor/**`、`build.sh`、`setup.py`。

## 策略

1. **theirs（默认）**：`git checkout --theirs -- <path>`，即保留被 revert 后的结果；
   `Cargo.lock` 只允许该策略。
2. **rm**：改动/删除冲突中 revert 会移除路径时使用 `git rm -f -- <path>`
   （revert 引入的文件绝不保留）。
3. 解析失败或闭集外路径：记录 `CONFLICT_INVALID`，整体 rc=1，主谓词不产出成功标记。

本决策只规定冲突解决的可审计形态；不改 PLAN 的回滚谓词、段划分或 `commits[]`。

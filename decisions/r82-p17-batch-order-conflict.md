# p17 批序谓词与已提交批 B 的时序冲突（iteration 82）

## 事实

- 批 A 交付提交 `e8c06400`（iteration 78），批 B 交付提交 `0438f5b2`（iteration 81，
  committer date `2026-11-17 17:21:50 +0800`）。
- 第 81 轮 plan-audit 的 R81 补丁（`workflow/plan-audit/1794905632/PLAN-amendments.md`）
  在 `2026-11-17 17:51` 才写入 marker；R81-1/R81-6 要求：
  - 批 A 先落 artifact（`out/p17-batch-{a,b}.attempt<N>.log`）与 `out/p17-batch-a-run.json`
    （`started_at`/`log`/`sha256`），**批 B 首个交付提交之后不得再补**；
  - `--final` 断言批 A run 的 `started_at` 早于批 B 首个交付提交的 committer date。
- 由于批 B 已在 marker 到达前提交，现在任何新生成的批 A artifact 的 `started_at` 都晚于
  `0438f5b2` 的 committer date。`P17_BATCH_A_BEFORE_B` 因此只能为 `failed`。

## 裁决（本轮）

1. **不伪造时间戳**：不修改 `out/p17-batch-a-run.json` 的 `started_at`，不用 `git commit` 的
   `GIT_COMMITTER_DATE` 改写已提交批 B 的日期，也不把 `P17_BATCH_B_FIRST` 指向非批 B 交付提交。
2. 按 R81 文本落地执行面与记录侧（`p17_gate.sh --batch {a,b,final}`、`p17_rollback.sh`
   完全回滚树主谓词、marker 表、看板 p17 分支）；p17 保持 `in_progress`，不记录
   `out/gate-p17.json`。
3. 该冲突是**方案/门禁策略**问题（R2 类），按无人值守策略需要 plan-audit 或 exception
   裁决；在裁决前 p17 不前进、p19 保持 `blocked`（`p19-c1`）。

## 待裁决选项（供 plan-audit/exception）

- (a) 对 p17 首记豁免“批 A artifact 先于批 B 提交”的时序谓词，保留两行 evidence 与
  分腿 marker，其余 23 项不变；
- (b) 在方案中允许“批 A artifact 在批 B 之后补录”，但要求 artifact 的 `source_head`
  为批 A 提交树；
- (c) 其他不依赖伪造时间的等价谓词。

## 证据

- `PROGRESS.md` 的 p17 行与本轮日志（iteration 82）；
- `out/r82-p17-gate-selftest.log`、`out/r82-p17-rollback-selftest.log`、
  `out/r82-record-selftest2.log`、`out/r82-schema-selftest.log`、`out/r82-sync-selftest.log`；
- `git log -1 --format=%ci 0438f5b2` = `2026-11-17 17:21:50 +0800`。

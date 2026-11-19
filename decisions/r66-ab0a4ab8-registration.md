# `ab0a4ab8` 的 extra 归属（第 66 轮，R65-1 生效后）

日期：2026-11-17（run 20261115T171346Z-2393d5，第 66 轮）

## 事实

- `ab0a4ab8` 的标题是 `[fix-up] p0 harness：p12-metrics-golden selftest fixture 对齐 P12_MARKERS`，
  diff 路径闭集只有 `scripts/record_phase_gate.sh`。
- 第 65 轮 plan-audit 引入 R65-1（`PHASE_FIXUP_TITLE_RE = ^\[(?:fix-?up|fixup)\]\s+p(\d+)\b`）后，
  该标题命中 phase-owned fix-up 类且 owner 为 `p0`；类内匹配**封闭**，不得回落到 R38-12。
- 它在 p12 的 `rollback_extra_commits[]` 上登记（`out/gate-p12.json`），因此 R65-1 生效后 p12 的
  `commit-set` 机检变红。

## 处置

1. **p12 重记**不再登记 `ab0a4ab8`（其余 8 条 extra 不变，含 PLAN `§Phases` 明确要求的两条
   `726561b3` / `148c37c9`）。它是 p12 tip 之后的 TAIL commit，不参与 p12 的 CAND 覆盖，
   也从未进入 `rollback_reverted`，删除登记不改变回滚段或 `rollback_verified_for`。
2. **p0 重记**把 `ab0a4ab8` 登记进 `rollback_extra_commits[]`：owner `p0` 与 R65-1 的 phase 参数一致，
   路径 `scripts/**` 在闭集内；`reason` 写明“gate 脚本/证据日志 fix-up，不作为交付物回滚”，
   `decision` 指向本文件（以本轮 fix-up 提交为前缀解析）。它不进入 `commits[]`、不新增回滚段。
3. 不重写历史、不改标题；本决策只解释同一提交在两个 phase 看板上的归属差异。

## 约束

- 两执行面（`record_phase_gate.sh::extra_commit_path_errors` / `check_progress_schema.sh::_extra_path_ok`）
  继续使用同一正则字面与同一路径闭集；本决策不改变该谓词。
- p12 的 `audit_skip_form` 保持 `final`（其 rust-ci artifact 无 p12 自跳过）；重记不引入新形态。

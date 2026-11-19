# A40 同步门盲区登记（第 27 轮 plan-audit，R27-19 / S10）

- 日期：2026-11-16（iteration 30 消费）
- 来源：`workflow/plan-audit/1794802020/revision-spec.md` S1–S10、decision.md「接受项 A10/A11」
- owner：p0 批 2 fix-up（`scripts/check_plan_roadmap_sync.sh`，不新增批次）
- 复查 phase：实现落地后由 p21 前的门禁复核确认；在此之前本文件是盲区的**机读前登记**

## 已覆盖（第 27 轮落地）

| 检查 | 内容 |
|---|---|
| `FORBIDDEN` | `文件上限` 等自造量化词；bash 块中的 `jq`（含 `jq -r`） |
| `constraint_cell_errors()` | 约束单元格里出现 `必须/禁止/上限/默认` 却无 `A<n>` 引用 → FAIL |
| `depends_errors()` | PLAN §Phases 与 roadmap Phase 表的 Depends 集合逐 phase 比较（p20 `p3 p4 p19`） |
| `ANCHOR_TOKENS["A12"]` | 补 3 个 token |
| `REPO_PATH_RE` | 覆盖 `workflow/` 路径存在性 |
| `PHASE_TOKENS` | 补 p5 回滚谓词、p20 `features tools,kafka` |

上述实现在 p0 批 2 fix-up 中落地（代码改动，非本轮裁决），落地前本文件作为盲区声明。

## 仍为盲区（延后，p21 前复核）

| 盲区 | 现状 | 承接 / 到期 |
|---|---|---|
| `tests/**` 相关约束 | `check_plan_roadmap_sync.sh` 不解析 `tests/` 下的 roadmap 断言 | p22 仅以 tag 存在性与 MANIFEST 文件数作判据（S3），repository hygiene 不进门禁 |
| `decisions/**` 与 `workflow/**` 的版本化解析 | 只检查 `workflow/` 路径存在；`decisions/<id>` 的可解析性由 A9 gate 记录侧检查 | p21 前复核；未版本化 decision 不得作为偏离证据 |
| `source_scope` 机检 | `parity/baseline/*.json` 的 `source_scope` 仍为描述性字段 | PLAN §质量门：`--scope` 机检延后到 p21 前（deferred） |
| purity helper 化 | 无 `scripts/check_purity.sh`；p2/p3 为 grandfather 内联形态 | p21 重构；p4/p5/p11 用 A20 三步模板 |

## 与 PROGRESS 的关系

- 本轮（iteration 30）消费方案修订并同步 roadmap；p0 批 2 fix-up 的排期由 PLAN `R27-19` 与 guidance P2 决定（p4/p5 fix-up 之后、p21 之前）。
- iteration 30 已提前落地两处 harness 修复（并入该批 fix-up 的 gate-p0 重记与回滚重跑）：
  `check_progress_schema.sh` 的 not-proven id 正则扩到 `pN-(b|c)N`（A34.3d c 类 id），
  `record_phase_gate.sh` 的 env evidence 值字符集允许 `/`（`env:MOTOR_SHM_CROSS_PYTHON=/srv/.../python3`）。
- `bash scripts/check_plan_roadmap_sync.sh` 在 fix-up 前必须仍能 rc0（当前实现没有这些断言，属已知盲区，不是“通过”）。

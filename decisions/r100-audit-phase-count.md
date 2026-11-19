# R100 修订落地：审计面计数矛盾与 p21 harness 同步的处置

- 轮次：iteration 102（2026-11-18）
- 来源：`workflow/plan-audit/PLAN_UPDATE.md` / `workflow/plan-audit/1794976376/decision.md`
- 落地：`PLAN.md` 按 N01–N13、CC01–CC31、D01–D09、X01–X05 逐条锚点应用（N08 按 1384–1415 行范围覆盖），
  `openspec/changes/mindie-motor-master/roadmap.md` 的 Phase 21 目标/批结构/预估文件/六状态同轮修正。
  `PLAN.md` 1907 → 1647 行（净减 260 ≥ 191），`check_plan_roadmap_sync.sh` 与 `check_progress_schema.sh` rc0。

## 发现：`AUDIT_PHASES_COUNT` 与 `AUDITED_PHASES` 自相矛盾（finding `r100-audit-count`）

本轮修订同时写入了两条互斥的契约：

1. `PLAN.md:222`：`AUDITED_PHASES = {p9..p21}`（**13 个**，`--audit` 的审计面）；
2. `PLAN.md:105`、`PLAN.md:1179`：`AUDIT_PHASES_COUNT` 对 `p15–p21` = **12**。

现行实现 `scripts/acceptance_selftest.sh` 的 `AUDIT_SUMMARY phases=<n>` 中 `<n> = len(AUDITED_PHASES)`；
`scripts/rust_ci.sh` 与 `check_progress_schema.sh` 用该常量做独立等式。若按 (1) 把 p21 加入审计面，
`<n>` 必为 13，与 (2) 的 12 冲突；若按 (2) 保持 12，则 p21 不能进 `AUDITED_PHASES`，与 (1) 及
`PLAN.md:1179` 的同句要求冲突。二者没有同时成立的实现。

## 处置（本轮）

- **不实现** p21 的 `BASE[p21]`/`PHASE_MARKERS[p21]`/`AUDITED_PHASES` 同步：`acceptance_selftest.sh`
  的 `set(BASE) <= set(EXPECTED_AUDITED_PHASES)` 与 `len(EXPECTED_AUDITED_PHASES) == EXPECTED_AUDIT_PHASES_COUNT`
  使两者必须同改；在方案给出唯一计数前，任何一侧落地都会让 harness 自检自相矛盾。
- 该矛盾登记为 `PROGRESS.md` 的 backlog finding `r100-audit-count`（immediate，交 `rb-plan-audit` 裁决计数口径：
  13 则把 105/1179 的 12 改为 13，12 则把 p21 从 `AUDITED_PHASES` 与 `PLAN.md:222` 的 `{p9..p21}` 中移除）。
- p21 的功能批次不依赖该常量（性能门、硬件门、p21_gate.sh 均可先交付），本 phase 继续推进。

## 影响面

- 已 `done` 的 phase 不重记：常量尚未落地，现行 gate 的 `AUDIT_SUMMARY phases=12` 仍与现行 harness 相等。
- 在计数裁决前，**p21 不得记录 gate**（缺少 `BASE[p21]`/marker 会使记录无效），这与
  `PLAN.md §p21 细节`「p21 首批必须先交 p21_gate.sh，其后才允许记录 gate」同向。

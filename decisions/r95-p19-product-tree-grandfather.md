# p19 product-tree grandfather（第 95 轮 plan-audit 裁决）

decision_id: R95-P19-PRODUCT-TREE-GRANDFATHER
phase: p19
status: grandfather（不重记）

## 事实

- PLAN §执行面（第 95 轮修订）把被测产品树判据改为产品子树对等，并把
  `PRODUCT_TREE_PHASES = {p18,p20,p21,p22}` 写死；该集合之外 **p0–p17 与 p19 不追溯**。
- `out/gate-p19.json` 记录于 `2026-11-17T14:42Z`（早于 p18 的 `2026-11-18T01:40Z`），
  其顶层不含任何 `product_tree*` 字段；p18 之后才在 `record_phase_gate.sh` 实现该字段
  （`record_phase_gate.sh:999-1144`，第 95 轮裁决 §一/1）。
- p19 的 `commits[]` 为 10 条、回滚为单段（`rollback_segments=[]` + `rollback_log`），
  由 `scripts/p19_gate.sh` 的日志谓词 `P19_REVERT_COMMITS` 承担集合等式（PLAN §p19 细节）。

## 裁决

1. p19 **不重记**：不新增 `product_tree_equal` / `product_tree_sha`，也不因此把 p19 加入
   `PRODUCT_TREE_PHASES`。
2. p19 的 clean-tree 证据仍以其已记录的 gate 与单段回滚日志为准；产品子树判据只对
   p18/p20/p21/p22 生效。
3. 本记录即 PLAN 第 39-40 行与 1250-1251 行所指的 grandfather 事实，供
   `check_progress_schema.sh` 的 `product-tree` token 与后续 plan-audit 消费。
4. 不触发 p0 重记：本轮只新增本文件，未触及 §p0 (v) 列出的 harness 文件。

## 反例（不得据此扩大豁免）

- 对 p20 及之后的 phase，若 gate 缺 `product_tree_equal:true` ⇒ 该 clean-tree id 无效，须重跑。
- 对 p19 的任何**新增**提交仍需回滚证据；grandfather 只覆盖已记录 gate 的字段形态。

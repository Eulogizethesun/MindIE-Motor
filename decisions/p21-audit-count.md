# p21 审计面计数口径：13 而非 12（finding `r100-audit-count` 的落地裁决）

- 轮次：iteration 104（2026-11-18）
- finding：`r100-audit-count`（见 `decisions/r100-audit-count.md`）
- 关联常量：`AUDITED_PHASES` / `AUDIT_PHASES_COUNT` / `EXPECTED_AUDIT_PHASES_COUNT`

## 事实

`PLAN.md` 同时写下两条互斥文本：

1. `PLAN.md:222`：`AUDITED_PHASES = {p9..p21}`（**13 个**，`--audit` 的审计面）；
2. `PLAN.md:105` / `PLAN.md:1179`：`AUDIT_PHASES_COUNT` 对 `p15–p21` = **12**。

实现面：`scripts/acceptance_selftest.sh --audit` 打印 `AUDIT_SUMMARY phases=<len(AUDITED_PHASES)>`；
`check_progress_schema.sh` / `record_phase_gate.sh` / `rust_ci.sh` 用独立字面常量断言该行与集合。
p21 加入审计面后，任何一次 `--audit` 的 `<n>` 必为 13；`12` 只在 p21 加入之前成立。

## 裁决（本轮落地）

- **采用 13**：`AUDITED_PHASES={p9..p21}`、`EXPECTED_AUDIT_PHASES_COUNT=13`，
  `AUDIT_PHASES_COUNT["p21"]=13`。
- 独立等式不被破坏：13 是 `rust_ci.sh` / `check_progress_schema.sh` /
  `record_phase_gate.sh` / `acceptance_selftest.sh` 中的**字面常量**，不是
  `--dump-base` 或 `len(AUDITED_PHASES)` 的现算结果；期望值与被审计集合仍不同源。
- `AUDIT_PHASES_COUNT` 的语义是“该 phase 记录时的审计面规模”，因此
  p9–p14=6、p15–p20=12、p21=13 各自成立；历史 gate 无一条需要重记。
- `p15–p21 = 12` 的文本是 p21 加入 `AUDITED_PHASES` 之前的表面规模，机械延长区间时未改数字；
  以 `PLAN.md:222` 的显式集合定义为准。

## 残余义务（交 plan-audit）

- 请 plan-audit 在下一轮修订中把 `PLAN.md:105` 与 `PLAN.md:1179` 的 `12` 改为 `13`
  （或显式声明“p21 记录时审计面 = 13”）。本轮不改 `PLAN.md`（PROMPT 第 8 条）。
- 若 plan-audit 裁决相反（保持 12），则必须同时把 p21 移出 `AUDITED_PHASES` 与
  `PLAN.md:222` 的 `{p9..p21}`；届时 p21 的 `p21-rust-ci` 记录口径与
  `check_progress_schema.sh` 的 token 重算面需同轮修改。

## 影响面

- p0 的 `harness` token 会因本轮 `scripts/acceptance_selftest.sh` 等变更而要求
  §p0 (v) 重记；这是既有规则，与本裁决无关。
- 已记录 gate（p9–p20）的 `AUDIT_SUMMARY phases=` 期望值不变。

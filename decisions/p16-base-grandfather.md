# p16 BASE grandfather（第 70 轮 plan-audit 裁决 F）

- 适用：`out/gate-p16.json`（第 69 轮 final 重记，`audit_skip_form=final`）。
- 决定：**不补 `BASE["p16"]` / `PHASE_BASE["p16"]`**。p16 的 12 个已提交 acceptance id 只做人工复核，
  `acceptance_selftest.sh --audit` 不对 p16 做形态 (1) 的 `<k>/<n>` 计数；其余 token（`evidence-tree`/
  `gate-wrapper`/`rust-ci`/`commit-set`）照常重算。
- 理由：p16 已 final，追溯新增 `PHASE_BASE` 会引入新的红面；phase base 是首交付提交的父提交，
  对已收口 phase 只能靠人工确认，不能从当前树反推。PLAN §Acceptance·质量门 已把该处置写为
  `BASE_EXTRA_PHASES = {p15,p19}`（p16 不在其中）。
- 残余风险：p16 的 12 个 id 无法由 `BASE[p16] ⊆ gate.acceptance[].id` 机检；若未来 p16 需要重记，
  必须先补齐 `BASE["p16"]` 与 `PHASE_BASE["p16"]` 再记录。
- 机检面：`scripts/acceptance_selftest.sh` 的 BASE 键守卫拒绝把 p16 加进 BASE（反例进 `--selftest`）。

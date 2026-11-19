# p18 提交标题前缀 grandfather（第 95 轮 plan-audit 裁决）

decision_id: R95-COMMIT-TITLE-PREFIX
phase: p18
status: grandfather（逐 sha，不改脚本、不重记）

## 事实

- `record_phase_gate.sh:_commit_owner` 与 `check_progress_schema.sh:_commit_owner` 只认
  行首 `[pN]` / `[fix-up] pN` / `[feat] pN`；标题不是行首 `[` 时 `OWNER=None`。
- p18 的 `commits[]`（`out/gate-p18.json`）中有四个提交不满足该规则：
  - `1c15abda` — 标题为 `[fix-up] rust_ci：BASE 枚举加 p18（与 harness/PLAN 同源）`，
    `fix-up` 后无 `pN` ⇒ `OWNER=None`；
  - `7baaafcc` — 首行是单独的 `@`，真实标题 `[p18] 批 B daemon 接管…` 在第二行；
  - `2cbd6ec5` — 首行 `@`，真实标题 `[fix-up] p18：method:path…` 在第二行；
  - `1d877c86` — 首行 `@`，真实标题 `[fix-up] p18：A8 映射读取落地…` 在第二行。
- 因 `@ ` 前缀使 owner 解析失效，extras/commit-set 的自动登记不可用；p18 的 gate 已在
  R93/R94 按 gate-script-only extras 与两段回滚记录完毕。

## 裁决

1. 上述四个 sha 由本记录**逐 sha grandfather**：保留在 `out/gate-p18.json` 的 `commits[]`
   与原记录形态，不重记、不改 `out/`。
2. **不改脚本**放宽 owner 解析（第 95 轮裁决 §二/2：拒绝让 `@ ` 成为合法标题，避免同时污染
   foreign-skip 与反向机检）。
3. 自 **p20 起**，交付提交标题的第一个字符必须是 `[`；`@` 前缀提交不计入 `commits[]`。
4. 本记录不触发 p0 重记：仅新增 `decisions/` 文本。

## 反例（不得据此扩大豁免）

- 对 p20/p21/p22 的提交，若标题不是行首 `[` ⇒ 该提交不能作为交付提交登记。
- 本 grandfather 只覆盖以上四个 p18 sha，不覆盖后续任何提交。

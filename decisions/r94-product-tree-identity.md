# 第 94 轮：p18 `product_tree` 身份判据改为产品子树

decision_id: R94-PRODUCT-TREE
owner: p0（`scripts/record_phase_gate.sh`）
触发: 第 93 轮记录 `out/gate-p18.json` 前实测 `product_tree_status()` 恒红。

## 不可满足的等式（真缺陷）

PLAN §执行面 第 87 轮条款同时要求：

1. `git diff --quiet <commits[-1]> <snapshot_sha> -- crates fixtures capabilities parity tests build.sh setup.py` rc0；
2. `product_tree_sha`（= `git rev-parse <commits[-1]>^{tree}`）与 `snapshot_tree` 一致。

而同一节强制 linux-gate 快照排除 `{ .omc/, workflow/, .rb-plan-update.md, .rb-phase-update.md }`。
本仓库 `workflow/` 下有 2 个 **已跟踪** 文件（`workflow/linux-gate.sh`、`workflow/bootstrap/decision.md`），
因此：

- `commits[-1]` 的整树包含 `workflow/**`；
- 快照整树（`git commit-tree` 的 `snapshot_tree`）必然不含 `workflow/**`；
- 两条要求对任何真实交付提交都不可能同时成立。

第 91 轮把 `out/` 加入 `.gitignore` 解决了“未跟踪 `out/*` 夹带”的问题，但未覆盖已跟踪的 `workflow/`；
第 92/93 轮只验证了批 A 的 `P18_BATCH_A_PRODUCT_TREE_DIGEST`（gate 脚本自定义的产品子树 digest），
记录侧 `product_tree_status()` 从未在真实树上被执行过。

## 采用判据

以 PLAN 第 1 条（产品路径逐字节相等）为唯一身份来源：

- `product_tree_sha` = `commits[-1]` 在 `PRODUCT_TREE_PATHS` 上的子树 tree id（40-hex）；
- 快照侧在同一路径集合上计算子树 tree id，二者必须相等；
- 仍保留 `git diff --quiet ... -- <product paths>` rc0；
- 仍校验日志中的 `snapshot_tree` 等于 `snapshot_sha^{tree}`（身份三件套自洽）。

实现要点：临时 index + `git ls-tree -r -z` + `git update-index -z --index-info` + `git write-tree`，
NUL 分隔避免 Windows CRLF/路径引用污染 index 条目名。

## 与 PLAN 的关系

- 判定语义与 PLAN §执行面 的“被测产品树必须能由 `commits[]` 复现”一致；仅把 `product_tree_sha`
  的字面定义从“整树”收敛为“产品子树”，因为整树定义在本仓恒不可满足。
- 本轮**不改** `PLAN.md`（按 PROMPT 第 8 条）；已登记到 `PROGRESS.md` 的 `Next`，供下一次
  `rb-plan-audit` 决定是否把 §执行面 的 `product_tree_sha` 字面改成“产品子树”。
- `--selftest` 新增反例/正控：已跟踪 `workflow/` 被快照排除时（整树不同、产品子树相同）判 PASS；
  产品内容不同、日志 `snapshot_tree` 与 `snapshot_sha^{tree}` 不符仍判 FAIL。

## 证据

- `out/r94-record-selftest.log`（`record_phase_gate selftest: contract counterexamples behaved as specified`，rc0）
- 重记后的 `out/gate-p18.json` 的 `product_tree_sha` 为产品子树 id，`product_tree_equal=true`

# 第 91 轮：R90 两批契约落地与批 A 收口

## 背景

第 90 轮 plan-audit（`workflow/plan-audit/1794929745/decision.md`，status=REVISE、phases=keep）要求：
§p18 由「单批 13 项」改为「两批 16 项」，常量/harness/`product_tree_equal` 与 gate 同提交，roadmap Phase 18
改为引用单一契约源，并按固定顺序 ① PLAN 入库 → ② harness → ③ §p0 (v) 重记 → ④ 批 A → ⑤ 批 B → ⑥ final 记录。

本轮执行 ①、②、④；⑤/⑥ 属下一轮（代码未交付，gate 显式红）。

## 已落地

1. **PLAN/PROMPT 入库**（`c1675e10`）：plan-audit 的 `PLAN-amendments.md` AMEND-1…12 由主 agent 机械应用，
   本会话独立校验：每块唯一命中、p18 id 集 16、p20 id 集 14、`grep -c '^### §p'`=18、PLAN 3562→2852 行，
   并把并发写入产生的 CRLF 归一为 LF。
2. **§p18 harness（本轮提交）**：
   - `scripts/acceptance_selftest.sh`：`BASE["p18"]` 16 项、`BASE_ID_COUNTS["p18"]=16`、
     `PHASE_BASE["p18"]=00fbd2ff…`（`cda213cc^`）、`BASE_EXTRA_PHASES`/`BASE_REQUIRED_EXTRAS` 只追加 p18，
     四条反例（缺 p18 / 缺 PHASE_BASE / 少一项 / 空数组）。
   - `scripts/record_phase_gate.sh`：`P18_MARKERS` 16 个 id 的行首 regex、`P18_LIST` exact-5 归
     `p18-crate-tests`、`product_tree_status()`（`product_tree_sha` + `product_tree_equal`，p18/p20/p21/p22
     强制）、`MULTI_BATCH_PHASES={p18,p20}` 拒绝 s1；`--selftest` 新增 product-tree / two-batch 两条反例。
   - `scripts/check_plan_roadmap_sync.sh`：`detail_batch_errors()`（`### §pN 细节` 首行形状 ↔ roadmap 块形状）、
     `FORBIDDEN` 增 `<fake-model>`/`<fixed-p>`/`<fixed-d>`/「由 p1 冻结」、三条突变反例；
     `roadmap_batch_shape()` 先判三批（p0 的 fix-up 注释含「两批」不再误判）。
   - `scripts/check_progress_schema.sh`：`TARGET_SETS["p18"]`、`_manifest_markers_ok("p18")`、
     `p18-crate-tests` 的 exact-5 + `P18_CRATE_TESTS`、`_segment_errors` 覆盖 p18；`TOKEN_PHASES` 加入 p18
     （PLAN 常量同步为 `{p12,p13,p14,p15,p17,p18,p19}`）。
   - `scripts/rust_ci.sh`：`TOKEN_PHASES` 常量同步。
   - `workflow/round-gate.sh`（operator-owned，p0 backlog GA-12/VR-F12）：只扫 `## Phases` 表、
     未收敛用退出码 3 + `gate_kind=unfinished`，并附两条合成看板自检。
3. **`scripts/p18_gate.sh`**：`--batch a|b|final`、`--check-batch-order`、`--selftest`。批 A 已实现并跑通；
   `--batch b`/`--final` 明确打印 `P18_NOT_IMPLEMENTED=batch-b-and-final-pending` 并退 1（不产出任何绿证据）。
4. **批 A 证据**：`out/p18-batch-a.attempt*.log` + `out/p18-batch-a-run.json`，由
   `bash workflow/linux-gate.sh --exec scripts/p18_gate.sh --batch a` 产出：
   5 具名 target `P18_LIST` 6/4/5/8/5、`P18_CRATE_TESTS≥1`、`P18_ORPHAN_LIST=4`、
   `P18_PROVENANCE_BATCH_A=ok`（`roles.infer=rust`，daemon/obs/mgmt=python）、
   `P18_MANIFEST_APPENDED=1`/`P18_MIN_CORPUS_OK=1`、`P18_BATCH_A_PRODUCT_TREE_CLEAN=1`、`P18_GATE_OVERALL_RC=0`。
5. **`.gitignore` 增 `out/`**：gate 产物改为显式 `git add -f`（PLAN A9 本就要求 artifact 入库）。
   这保证 linux-gate 快照在非产品路径上不再夹带 134 个未跟踪 `out/*.out|sh|json`，
   使 p18+ 的 `product_tree_sha == snapshot_tree` 可成立；已跟踪的 `out/gate-p*.json`、`out/not-proven-p*.json` 不受影响。

## 偏离与理由

- **批 A 没有 replay tree（`S`）**：p17 用 `refs/heads/p17-batch-a-replay` 让批 A 在可复现的 scripts 树上运行；
  p18 的批 A 交付提交（`cda213cc`/`4ba0ff49`/`ba607953`）已在 HEAD 祖先链上，无需重放。绑定改为
  `product_tree_digest(source_head)` + `git diff --quiet source_head snapshot_sha -- <product paths>`；
  **不**要求整树相等（linux-gate 快照可以包含被排除/被忽略的非产品文件）。
- **③ p0 重记在本轮串行完成**：④ 的两个 harness 提交 `ccb4dfad`（契约/harness/gate）与 `d9a4772a`
  （product-tree 自检的 git 身份修复、p18 not-proven、看板中间态）入树后，p0 按 §p0 (v) 重记：
  第 34 段回滚 revert `ccb4dfad`,`d9a4772a`（base `c1675e10`，`out/r91-p0-rollback-drill.attempt2.log`）；
  `rust_ci`/`p0_pytest_gate`/host 19 步重跑；记录后清前缀并恢复 p18 为 `in_progress`。
  在 p0 重记窗口内 p18 暂标 `blocked`（`blocked_on_phase=p0`，§p18 常量 (vi)：p0 重记完成前不得记录
  `out/gate-p18.json`），这是 schema 允许的唯一中间态（两个 `in_progress` 会被看板机检拒绝）。
- **`MULTI_BATCH_PHASES={p18,p20}`**：历史 p6/p7/p8/p10/p12/p14/p15/p17/p19 的 s1/s2 gate 已记录，
  按 PROMPT 4.6 grandfather；新记录（p18、p20 起）才强制 s2。

## 未完成（本轮末/下一轮）

- ⑤ 批 B：`coordinator_role_entries.daemon.rust=rust_bin`、`scripts/motor-run` 选 bin、Rust daemon 拉起
  obs/mgmt/infer 三适配器并写 provenance（四行 rust，A8.4）、standalone smoke 全 env（真实 200 /
  `P18_NO_PYTHON_COORDINATOR=1` / `P18_INFER_501` 登记）、closing (a)/(c)、s2 两段回滚。
- ⑥ `--final` 记录 `out/gate-p18.json`（p0 重记完成后）。

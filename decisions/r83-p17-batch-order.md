# R83 p17 批序谓词：产品树重放（不主张墙钟先后）

decision_id: R83-P17-BATCH-A-PRODUCT-TREE
decision_owner: plan-audit（`workflow/plan-audit/1794912215/decision.md`，status: REVISE，phases: keep）
applied_by: session iteration 83（只执行，不改方案）
reason: R81 timing predicate introduced after batch B commit 0438f5b2

## 1. 为什么替换

- 第 81 轮 plan-audit 把批序谓词写成“批 A artifact 的 `started_at` 早于批 B 首个交付提交
  `0438f5b2`（committer date `2026-11-17 17:21:50 +0800`）的 committer date”
  （`PLAN.md` §p17 旧文本，`scripts/p17_gate.sh::batch_order_block()` 旧实现）。
- R81 补丁在 `2026-11-17 17:51` 才写入 marker；`--batch a` 模式与 run 文件写入器在
  `1f2e3a23`（`2026-11-17 18:23:26 +0800`）才落库。因此任何真实 `--batch a` artifact 的
  `started_at` 都晚于 `0438f5b2`；旧谓词在既有历史下只能输出 `failed`/`missing-evidence`。
- 旧实现还允许 `P17_BATCH_B_FIRST` 任意覆盖与两条 `--grep` 回退，可被平凡伪造；历史假绿见
  `out/r81-p17-gate.attempt2.log:5050-5051`（`P17_BATCH_A_BEFORE_B=pending` 同时
  `P17_GATE_OVERALL_RC=0`）。
- 第 83 轮 plan-audit 裁决（`workflow/plan-audit/1794912215/decision.md` §3）选择：
  **在“产品代码与 `e8c06400` 逐字节相同”的批 A 重放树上跑门，最终树含 `0438f5b2`；不主张任何
  墙钟先后。** 本轮会话逐字执行该裁决。

## 2. proved（本谓词主张什么）

1. 批 A 门（obs 契约腿 / provenance 矩阵 / role drill）在**产品代码与 `e8c06400` 逐字节相同**的
   重放树 `S` 上 rc0：`P17_BATCH_A_SOURCE_HEAD=S`（`S^=e8c064007d731d6791843038a325f75f8f689fdf`、
   `refs/heads/p17-batch-a-replay` 指向 `S`、`git diff --name-only e8c06400 S` 逐项属于 `scripts/**`、
   `! git merge-base --is-ancestor 0438f5b2 S`）、`P17_BATCH_A_PRODUCT_TREE` 现场重算、
   `P17_BATCH_A_PRODUCT_TREE_CLEAN=1`。`scripts/**` overlay **提交**进 `S`（R38-2 的脚本洁净要求），
   不留在工作区当 dirty overlay。
2. 批 A artifact 与 `out/p17-batch-a-run.json` 在批 A `P17_GATE_OVERALL_RC=0` 时才产生
   （`P17_BATCH_A_EVIDENCE_READY=1` 仅在该条件下打印）。
3. 最终树包含批 B 交付：`P17_BATCH_B_DELIVERY=0438f5b22f767d2b18ec94bfa3a52ac1e6301ec2` 且
   `git merge-base --is-ancestor 0438f5b2 <tree-ref>` rc0。
4. 两条 gate 主行来自两棵真正不同的树（批 A 重放树 vs 含批 B 的记录树），
   `record_phase_gate.sh::p17_batch_row_errors()` 独立复验批 A 行 `source_head` 字面量与
   rust-ci/gate-selftest 行的 `0438f5b2` 祖先关系。

## 3. not_claimed（本谓词不主张什么，禁止在别处重述为“已证明”）

1. 不主张批 A artifact 的墙钟时间早于 `0438f5b2`（该时序不可复得；`started_at` 保留真实墙钟，
   晚于 `0438f5b2` 允许且禁止伪造）。
2. 不主张“obs 在 mgmt 实现提交之前变绿”这一历史命题。
3. 不主张批 A artifact 是 iteration 78 当时产生而非事后重放。

no_forged_timestamps: true

- 未修改 `out/p17-batch-a-run.json` 的 `started_at`；
- 未改写任何提交的 `GIT_COMMITTER_DATE`；
- 未把 `P17_BATCH_B_FIRST`（已删除）指向非批 B 提交。

## 4. 与旧 marker 的关系

- `P17_BATCH_A_BEFORE_B` **不再是任何合法 marker**；`PLAN.md`、`P17_MARKERS`、
  `check_plan_roadmap_sync.sh` 中删除该名，旧形状出现在 artifact 中即判红。
- 旧 `out/r81-p17-gate.attempt1.log` / `attempt2.log` 不得作为批序或 gate 证据引用
  （attempt1 合并两批且红，attempt2 是旧谓词的假绿）。

## 5. 异常链材料的处置（PROMPT 4.5：一条不丢）

本轮在 plan-audit 裁决到达前，曾按无人值守策略起草过 R2 异常提案与两份 review；plan-audit
裁决到达后，按提案 §1.4 与 PROMPT §2/§7 以方案裁决为准，异常链**不执行**，材料留档：

- `workflow/exception/iter-83/exception-p17-batch-order-1.md`（proposal）
- `workflow/exception/iter-83/review-scope-1.md`（CHANGES_REQUESTED）
- `workflow/exception/iter-83/review-risk-1.md`（CHANGES_REQUESTED）

| 来源 finding | 处置 | 去向 |
|---|---|---|
| scope S-B1（PLAN 承载“早于”的位置不止一处） | immediate，已由 R83-2/R83-4/R83-13 全量替换 | `PLAN.md` §p17 / §Phases p17 行 |
| scope S-B2（批 A-only 允许集不完整） | **backlog**：R83 记录侧只绑定主行；批 A artifact 由 `--batch a` 模式天然不跑批 B target，但未加“出现批 B target ⇒ 拒”的显式断言 | `PROGRESS.md` Next `backlog: r83-s-b2-batch-a-only` |
| scope S-B3（往批 A 树补 obs 测试文件 = R1） | rejected，未补任何测试文件；R83-3 只用 `git archive HEAD scripts/` overlay | 本文件 |
| scope S-N1/N4/N5（PROGRESS 登记、语义写死、两次记录） | immediate | 本文件、`PROGRESS.md`、R83-6 |
| scope S-N2（fix-up 提交归属） | immediate | `decisions/r83-p17-rollback.md`、`decisions/r83-p17-rollback-extras.md` |
| scope S-N3（(b) 前置探针） | immediate：R83-3 的重放命令以真实 `e8c06400` 树为准，执行前实测（本决策允许如实失败） | `PROGRESS.md` 轮次日志 |
| scope S-N6（run.json `source_head` 语义） | immediate：run 文件 `source_head` = 身份行 `HEAD^`（= 重放树 `S`），`snapshot_sha` 另记 | `scripts/p17_gate.sh` |
| risk R-B1（overlay 清单不完整） | immediate：R83-3 改为 `git archive HEAD scripts/` 全量 overlay `scripts/**`（含 `role_supervision_drill.sh`），并提交为重放树 `S` | `PLAN.md` R83-3、gate 实现 |
| risk R-B2（`workflow/` 排除导致 diff 不成立） | immediate：R83-3 只断言产品路径零差异；`workflow/linux-gate.sh` 仅作 wrapper，不入快照 | `PLAN.md` R83-3 |
| risk R-B3（批 artifact 无身份行 / sha 绑定 / `git add -f`） | immediate：三模式补身份行；`--final` 解引用 sha；证据日志 `git add -f` 后提交 | `scripts/p17_gate.sh`、`scripts/record_phase_gate.sh` |
| risk R-B4（红 artifact 假绿） | immediate：READY/run 文件仅 `overall==0`；`--check-batch-order` 断言 `^P17_GATE_OVERALL_RC=0$` 恰一条 | `scripts/p17_gate.sh` |
| risk R-B5（`--env-evidence` 不可导出） | immediate：三模式打印 `P17_ENV` | `scripts/p17_gate.sh`、`PLAN.md` R83-6 |
| risk R-B6（fix-up 提交登记） | immediate | 两个 rollback 决策文件 |
| risk R-B7（并发 plan-audit） | immediate：以 plan-audit 1794912215 裁决为准，异常不执行 | 本文件 |
| risk R-B8（`git replace`/浅克隆/远端重写） | **partial immediate + backlog**：删除 env 覆盖与 `--grep` 回退已落地；`GIT_NO_REPLACE_OBJECTS`/浅克隆前置检查登记 backlog | `PROGRESS.md` Next `backlog: r83-r-b8-replace-guard` |
| risk R-N1..N8 | 按 R83 采纳的条款落地；`--selftest` 可移植性与远端 attempt 编号作为执行注意 | `PROGRESS.md` Next |

## 6. 证据

- `workflow/plan-audit/1794912215/decision.md` §3、§6、§7
- `workflow/plan-audit/1794912215/PLAN-amendments.md` R83-2/R83-3/R83-4/R83-5a/R83-6/R83-9
- `PLAN.md`（第 83 轮修订版）：§p17 细节、§Phases p17 行
- `scripts/p17_gate.sh`（本轮实现）、`scripts/record_phase_gate.sh::P17_MARKERS/p17_batch_row_errors`
- `decisions/r82-p17-batch-order-conflict.md`（冲突事实）

## 7. 第 85 轮修订（基线 e168f15c、三模式、ref 跨面）

authority: `workflow/plan-audit/1794917027/decision.md`（REVISE / phases=keep）与
`workflow/plan-audit/1794917027/PLAN-amendments.md` P4/P6/P14/P15/P16/P17/P19。

- **产品基线改为 `e168f15cda70f4f6d4b0265b79d79575bb90acf3`**：批 A 的重放树 `S` 满足
  `S^ = e168f15c`；`e8c06400` 不再是产品基线字面量（它仍是被 revert 的批 A 交付提交，属于
  `commits[]`）。`PHASE_BASE["p17"] = 18180b78…` 保持 pre-p17 起点，只用于夹具 append-only
  与 `P17_MANIFEST_BASELINE`。
- **批 A provenance 只断言四角色行**：`roles.obs=rust`（`degraded is false`、
  `binary_sha256` 非空）且 `roles.daemon/mgmt/infer=python`；`components.coordinator.actual`
  的派生语义由批 B 产品 `0438f5b2` 引入，批 A 重放树上是 `rust` 属预期，不再断言为 `python`。
- **批 B 不再跑 python 腿**；两条 python 腿只存在于 `--final` artifact，`--batch b` 行不得
  声明 `MOTOR_RUNTIME_COORDINATOR=python`。
- **证据三模式各一行**：`--batch a` / `--batch b` / `--final`；批 A 与记录树 `snapshot_tree`
  不同，`--batch b` 与 `--final` 相同。`--selftest` 行不构成 gate 主行。
- **`S` 的跨面传递**：host 端 `git push "$REPO_URL" "$S:refs/heads/p17-batch-a-replay"`，
  `--batch b`/`--final` 在门禁机先 `git fetch origin` 该 ref；每次运行重新推取，不依赖远端残留。
  `S` 的 40-hex 与产品子树 digest 在本文件追加（见 §8）。
- **回滚段 base**：gate JSON 记真实祖先（seg1=`e168f15c`、seg2=`18180b78`）；日志里的
  `P17_ROLLBACK_SEG<N>_BASE` 仍是合成子提交，只作 drill 运行基；日志另打印
  `P17_ROLLBACK_SEG<N>_TIP_TREE` 供 tree 相等断言。
- **direct 运行拒绝**：三模式 artifact 必须打印 `P17_IDENTITY_BASIS=snapshot`；`direct` 在
  gate 谓词与记录侧均判红。

## 8. 第 85 轮修订后的重放实测（iteration 86）

- `replayed_s_sha: 8a8a578af7ee67b6a73cab3b21e4ec344c0efcd4`
- `replayed_product_tree: 4cd43b38a68643494ce8207854d1388705a99506a6ca9900cda7c18014ef07fd`
- `S^ = e168f15cda70f4f6d4b0265b79d79575bb90acf3`（唯一产品基线字面量）
- `git diff --name-only e168f15c S` 逐项属于 `scripts/**`（10 个脚本，含 `p17_gate.sh`/
  `p17_rollback.sh`/`role_supervision_drill.sh`）；`! git merge-base --is-ancestor 0438f5b2 S`。
- `refs/heads/p17-batch-a-replay` 在 host 与门禁机均指向 `S`；批 A artifact
  `out/p17-batch-a.attempt3.log@sha256:a610a493…`，run 文件 `out/p17-batch-a-run.json`
  `source_head=S`、`product_tree_clean=1`。
- 复验路径：重建 worktree `git worktree add --detach <wt> e168f15c`，overlay 记录树
  `scripts/**` 并提交，然后按上面的 digest 与 `git diff` 断言语义比对（不依赖远端 ref 残留）。

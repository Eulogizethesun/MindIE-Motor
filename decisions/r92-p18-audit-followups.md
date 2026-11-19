# 第 92 轮 plan-audit 裁决的落盘与后续（p18 批 B 在途）

- 审计目录：`workflow/plan-audit/1794934629/`（`decision.md`；`status: REVISE`、`phases: keep`、
  `PLAN_UPDATE.md` marker 本轮**未生成**，主 agent 仍在应用 `PLAN-amendments.md`）。
- 审计明确：`diff.patch` 是轮首快照；17:15Z 工作区的批 B 改动被视作“并发 session 在途”，
  不作为契约事实。因此本文件只登记裁决项与处置，不改 `PLAN.md` / roadmap。

## 一、接受项（14）与处置

| # | finding（来源） | 处置 | 本轮动作 / 后续 |
|---|---|---|---|
| 1 | p0 看板两组计数互斥，schema 取 `literals[-1]`（GA-1/AC-14/VR-1） | immediate | 已把 p0 行末的陈旧 `R86 rerecord: commits 43, rollback_segments 33` 改为 `R91 rerecord: commits 46, rollback_segments 34`；`check_progress_schema.sh` rc0。PLAN 的三条 schema 条款由主 agent 落盘 |
| 2 | §p18 批 A 提交枚举漏 `ba607953`（GA-2/AC-02） | backlog: plan-amend | PLAN/roadmap 由主 agent 修订；s2 回滚 seg1 选 sha 时以 `cda213cc`/`4ba0ff49`/`ba607953` 三提交为准（第 93 轮 final） |
| 3 | `P18_BATCH_A_PRODUCT_TREE` 64-hex 与记录侧 40-hex 不一致（AC-03/VR-2） | immediate | `scripts/record_phase_gate.sh` 的 p18 marker 改为 `[0-9a-f]{64}`；gate 侧本就输出 64-hex `sha256(git ls-tree)`。40/63-hex 记录侧反例留到 p0 重记同轮补（见下） |
| 4 | 批 A 证据未入库，`git ls-files` 谓词无执行面（GA-3/AC-05/VR-3） | immediate | `check_batch_order` 新增 `git ls-files --error-unmatch <log> <run-file>`，通过才打印 `P18_BATCH_A_EVIDENCE_TRACKED=1`；`out/p18-batch-a.attempt5.log` 与 `out/p18-batch-a-run.json` 已随 `[evidence] p18` 强制入库（blob sha256 与 run 文件一致） |
| 5 | `out/not-proven-p18.json` 缺 `missing[]`/`rerun_predicate`（GA-4/AC-09/VR-5） | immediate | 7 条 item 全部补 `missing[]`（`method:path`）与 `rerun_predicate`（p21 gate 命令）；smoke 的 `P18_INFER_501` 同步改为 `method:path`；gate closing 打印 `P18_NOT_PROVEN_FIELDS=ok`（smoke 集合 ↔ open items `missing[]` 并集双向相等）；`--selftest` N8 覆盖多/少/空三类反例 |
| 6 | `P18_SMOKE_ROUTES` 不可由夹具派生、`P18_SMOKE_PIDS>=1` 撑不起四角色（AC-06/AC-07/VR-6） | immediate | smoke 改为实际 probe 集大小（9：2 个 200 路由 + 7 个 501 路由探测）、`P18_SMOKE_ROLES=daemon=1,obs=1,mgmt=1,infer=<夹具 workers>`、PIDS 按 `3 + workers` 断言（夹具 workers=2 ⇒ 5）；gate 与 `record_phase_gate.sh` 的 p18 marker 同步收紧 |
| 7 | `--final` 红桩，PLAN 未写 final 实现前置（VR-8） | immediate-next | 第 93 轮实现：同次运行组装 16 项（5 targets + crate tests + smoke + 四角色 provenance + 批序 + fixtures + closing a/c + s2 两段回滚 + 主谓词）才允许记录 `out/gate-p18.json`；本轮 final 保持 `P18_NOT_IMPLEMENTED=final-rollback-pending` 红桩，不伪造通过 |
| 8 | §p20 批 A 可记 s1 与 `MULTI_BATCH_PHASES` 的 s2 互斥（GA-5/AC-04） | backlog: plan-amend | 属 §p20/PLAN 修订（主 agent）；p18 不受影响 |
| 9 | §p20 marker 区缺 `p20-resolution-audit`（AC-12） | backlog: plan-amend | 同上 |
| 10 | §p18/§p20 “与 gate JSON 同一提交”不可实现（AC-11） | backlog: plan-amend | 记录时点由 `record_phase_gate.sh` 的 provenance 先行提交校验承担；p18 本轮的代码/证据拆分即为该形态 |
| 11 | `P18_MANIFEST_BASELINE` 无 PLAN 字面值（AC-10/VR-7） | immediate | gate 已写死并打印 `00fbd2ff9c12f1e0cba1929c3cd2c47613628de4`（= `P18_PHASE_BASE`）；`record_phase_gate.sh` 的 p18 fixtures marker 补 `^P18_MANIFEST_BASELINE=[0-9a-f]{40}$` |
| 12 | `scripts/p18_smoke.sh` / `examples/p18_fake_scheduler.rs` 未登记（AC-13） | backlog: plan-amend | 两文件本轮入库；交付表登记与“example 不作门禁”由主 agent 写入 PLAN |
| 13 | `motor-run` / `_runtime_switch` 不读 `coordinator_role_entries`（A8 唯一映射源） | immediate（本轮已改） | `motor/_runtime_switch.coordinator_role_entries()/role_rust_entry()` 读 `capabilities/runtime-dispatch.json`（wheel 内回退 `motor/runtime-dispatch.json`），未登记 role fail-closed；`scripts/motor-run` 对 coordinator role 读同一键并拒绝未登记映射；`build.sh` 在 pip wheel 前把单一源复制到 `motor/runtime-dispatch.json`（`.gitignore`），`setup.py` 将其加入 package_data |
| 14 | PLAN 2852 行，净减 ≥286（用户文档总规） | backlog: plan-amend | 主 agent 机械应用压缩块 |

## 二、拒绝项

- AC-01 的“dispatch 映射冲突”前提被否决：`HEAD` 的 `daemon.rust` 仍是 `python_module`（A8.3 前态），
  live 的 `rust_bin`/契约断言/`daemon.rs` 是批 B 在途实现；据此改 A8.3 会破坏“每批恰好翻转一个角色”。
  仅保留第 13 项的实现义务。

## 三、未决项（UNCERTAIN，不据此改 PLAN）

- AC-08（16 id → 各 artifact 的绑定表）、VR-10（clean 工作树断言）、GA-6（Goal 连接语）、
  GA-7/VR-4/AC-15（看板 Stage 证据指针与 `not_proven_status` 列）、VR-9（round-gate 摘要）、
  AC-01 其余“当前文件”断言。第 93 轮 final 落地时按 gate 证据裁决，不预先扩 PLAN。

## 四、本轮已验证

- `scripts/p18_gate.sh --selftest` rc0（新增 `P18_SELFTEST_PROVENANCE_RUST*`、`P18_SELFTEST_FRESHNESS`、
  `P18_SELFTEST_NOT_PROVEN_FIELDS`）。
- `scripts/record_phase_gate.sh --selftest` rc0。
- `bash scripts/write_not_proven.sh --phase p18 --check` rc0（7 items）。
- `bash scripts/check_progress_schema.sh` rc0。

## 五、PLAN marker 晚到与 p0 重记

- `workflow/plan-audit/PLAN_UPDATE.md` 在本轮末到达（主 agent 已把 `PLAN.md` 压到 2551 行）。按 marker 的
  会话动作本轮已落地：PROGRESS p0 陈旧计数句清理、p18 `record_phase_gate.sh` 的 64-hex 与
  `P18_MANIFEST_BASELINE` marker、`P18_BATCH_A_EVIDENCE_TRACKED=1`、not-proven `method:path` 绑定与
  `P18_NOT_PROVEN_FIELDS=ok`、smoke 的 `P18_SMOKE_ROLES`/PIDS/probe 集。
- `7baaafcc` 触及 `scripts/record_phase_gate.sh`，按 §p0 (v) p0 必须重记。本轮把 p0 行标为
  `in_progress` + `gate-invalid: evidence harness; closing artifact`（看板 Next 首名改 p0）；
  重记本身（新 rust_ci/host 证据 + 第 35 段回滚 drill + `record_phase_gate.sh`）与 p18 `--final`
  16 项组装放到第 93 轮，**先重记 p0，再记录 `out/gate-p18.json`**。
- `--final` 保持 `P18_NOT_IMPLEMENTED=final-rollback-pending` 红桩；s2 两段回滚脚本
  （seg1 = `cda213cc`/`4ba0ff49`/`ba607953`，seg2 = 批 B 全部产品 sha）与主谓词是该轮的主交付。

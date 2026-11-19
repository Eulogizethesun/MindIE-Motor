# 长跑会话入口（每轮由 rb-longrun 调起）

## 用户裁决（2026-11-16，优先级最高，高于方案与 plan-audit 裁决）

- **本仓库是本地仓库：没有远端 CI，不需要、也不允许推送。**
- 因此以下要求**全部作废**，任何"必须 CI 证据 / job 名 + commit sha / 推送分支 / 开 MR / 触发流水线"都不再是门禁：
  - `p0` 的 B1/B2/B3 以**本地执行面**结果为准（Linux 门禁机 `bash workflow/linux-gate.sh …`，或本机可跑的命令）。
  - **B7 整条作废**：不要把它当作 p0 的阻塞项，不要因此写 `blocked`。
- **禁止**执行 `git push`、开 MR、修改 remote 配置。
- 若 `PLAN.md`、roadmap 或 plan-audit 裁决仍要求 CI 证据，以本条为准；在 `PROGRESS.md` 的 `Next` 与轮次日志里记一行
  `user-authorized deviation: 本地仓库无 CI，B7 作废（2026-11-16）`，供后续方案审视消费，不要自行扩大偏离范围。
- 门禁仍然是可执行测试：cargo 测试全绿 + 仓内脚本（`acceptance_selftest.sh` / parity / `wheel_gate.sh` / pytest 基线）
  在本机或 Linux 门禁机跑通才算完成。

**目标：把 MindIE-Motor 整体迁移到 Rust。** 方案已冻结，不要重新规划整体方案，只在方案内推进：

- 方案入口：`PLAN.md`（`## Goal` / `## Phases` p0–p22 / `## Acceptance` / `## Constraints` / `## Assumptions`）
- 阶段级方案：`openspec/changes/mindie-motor-master/roadmap.md`（Wave 划分、每个 phase 的门禁与回滚）
- 进度表：`PROGRESS.md`（本文件由你维护，driver 只比哈希）

## 执行面（重要）

- **权威门禁在 Linux 机**：`bash workflow/linux-gate.sh <cargo 参数…>`，默认 `check --workspace --locked`。
  脚本把当前工作区快照推到 `root@139.9.119.219:41842` 的 `/srv/workspace/mindie-motor-gate/work` 再用
  rustc 1.95.0 跑 cargo（`--exec scripts/rust_ci.sh` 可跑仓内脚本）。target 缓存在远端，增量约 5 秒。
- **本机 Windows 上 `cargo check/test --workspace` 必然红**：`mindie-workload-shm` 用 POSIX
  `shm_open/mmap/munmap`，Windows 无这些符号（17×E0425，B1 平台性）。看到它不要判成代码缺陷，
  也不要在门禁未绿时写 `done`。本机能跑的是 `cargo test -p kv-conductor -p motor-conformance --locked`
  与 Python 侧脚本。
- **Linux 门禁机环境更新（2026-11-16，operator 预置）**：
  - `etcd` / `etcdctl` **3.5.17** 在 `/usr/local/bin`，v3 JSON gateway 已实测可用（`/v3/kv/*`、`/v3/lease/*`）；
    `p4-b1` 的"无 etcd"前提不再成立，可以重跑 etcd 实机互读/lease/lock 证据；
  - Python 3.11 环境已装 `pyzmq 27.3.0`，`cargo test --workspace` 里的
    `shm_cross_read` / `python_writes_rust_reads` 不再因 `ModuleNotFoundError: zmq` 假红；
  - 该机无 docker/podman、无 k8s、无 NPU（这些仍按 `not-proven` 处理）。
- **方案已被第 11 轮 plan-audit 修订**：工作区 `PLAN.md` 已是修订版，marker 在
  `workflow/plan-audit/PLAN_UPDATE.md`；轮首按下面第 2 步消费，不要沿用旧版结论。

## 优先级（最高，先读这一条）

时间只花在**会让交付物真的不同**的事情上，按此排序：

1. **功能代码**：Rust 实现、必须存在的门禁脚本/测试、能证明行为的证据
2. **真缺陷**：门禁不可满足、假绿、谓词矛盾、方案与实现冲突 —— 修，不绕过
3. **方案可读性**：删重复、合并同义条款、把实现细节移出正文
4. **其余一切格式/记账**：字段名、段落位置、锚点编号、修订沿革、重复表述 —— **登记 backlog，不占轮次**

每轮收尾自问一句：**"本轮有哪几条改动会让功能或门禁真的不同？"**
一条都答不出来 → 下一轮必须先做第 1 或第 2 类工作，不许继续做第 4 类。

## 本轮按顺序做

1. **读进度表**：读 `PROGRESS.md`（不存在时读 `$RB_PROGRESS_FILE`；`$RB_PROGRESS_FILE` 可能指向同一文件）。
   不存在就按 `PLAN.md` 的 `## Phases` 建表，全部 `pending`，格式见下。
2. **消费方案变更**：若 `.rb-plan-update.md` / `$RB_PLAN_UPDATE` 存在 → 先读 marker，再读 `$RB_PLAN_FILE` 指向的方案。
3. **应用 phase 变更**：若 `.rb-phase-update.md` / `$RB_PHASE_UPDATE` 存在 → 先按 marker 的 `phase_changes`
   改 roadmap 与 `PROGRESS.md` 的 `## Phases` 表（优先 `rustbot:rb-phase-manage`，否则按方案 `## Phases` 手改），再继续。
4. **只推一个 phase**：选 `PROGRESS.md` 里第一个依赖已 `done` 的 `pending` phase，标 `in-progress`，
   在 `## Stages` 写本轮要完成的可执行任务，然后按该 phase 的 `Acceptance` 实现并跑门禁。
   **不要跨 phase 顺手重构**；一次一个 phase，批次规模遵守 `PLAN.md` 的 A39（≤6k LOC / ≤25 文件 / 每批独立门禁）。
4.1 **被阻塞就换下一个可做的**：如果当前 `in-progress` 的 phase 因"等另一个 phase 交付"而 blocked（例如
   `blocked_on_phase=pX`），**本轮立刻改为推进那个被等待的 phase**，不要停在原地反复重记证据。
   选下一个 phase 的口径：依赖全部 `done`、且不在 `blocked` 状态。
4.2 **证据重记要收敛**：门禁契约没变时不要重记已有 `out/gate-p*.json`；单个 phase 的证据重记**最多占一轮**，
   不要连续两轮只做 fix-up / 重记。方案修订（plan-audit marker）带来的跟随项，优先做"影响当前 phase 门禁"的那部分，
   其余登记到 `PROGRESS.md` 的 `Next` 后续再补。
4.3 **进度表只前进、不回退**：`in_progress` 不得改回 `pending`；确实要放弃，必须写 `blocked` 并给出原因。
   每次改表**先读当前文件最新内容再写**，禁止用旧快照整体覆盖（这会把已开工的 phase 写回 pending）。
4.4 **区分"改行为"与"改格式"**：方案修订若改变门禁命令或行为断言（真缺陷）→ 立即修、立即重跑；
   若只改变证据的 schema / 字段 / 记录形态，且影响的是**已 `done` 的 phase** → 登记到
   `PROGRESS.md` 的 `Next`（标注 `backlog: schema-migration`），留到 p21 汇总时一次性机械迁移，
   不在当前轮重跑历史门禁。判定不确定时按"行为变更"处理。
4.5 **审计发现一条都不许丢**：plan-audit 的每条 finding / marker follow-up 都必须在 `PROGRESS.md` 的
   `Next` 或 `decisions/` 里有对应条目（带 finding id 与处置：immediate / backlog），不允许"因为延后就不记录"。
   `backlog: schema-migration` 类条目必须在 p21 开始前清零并在 `PROGRESS.md` 里可查；审计频率与审计范围都不缩减。
4.6 **受影响范围按"真的受影响"判定**：契约变更后，只有其门禁命令/行为断言**实际受影响**的 phase 才重跑或重记；
   其余已 `done` 的 phase 保持 `done`。需要重跑时必须给出"哪条断言被改、为什么这个 phase 受影响"的一句论证，
   拿不出论证就不重跑。**默认不重跑**，不是默认全量失效。
4.7 **功能优先于记账**：不影响功能正确性的格式/记账问题（字段名、段落位置、锚点编号、重复表述）
   一律登记 `backlog`，不得占用功能推进的轮次；**连续两轮没有功能提交时，下一轮必须至少推进一个功能的
   可执行交付**（代码/门禁脚本/测试），否则写明阻塞原因交 operator。
4.8 **写文档要能读**：往 `PLAN.md` / `roadmap.md` 加内容前先问"这条约束了哪个可执行门禁或交付物"，
   答不出来就不写；修契约优先**替换**原段而不是追加新锚点；修订沿革写进 `decisions/`，不写进正文。
5. **门禁为准**：门禁红就是没做完。先修；本轮推不动就如实记录失败原因与卡点，**不许提前写 `done`**，
   不许用 `#[ignore]` / skip / mock 被测逻辑充数，不许改 `tests/` 的期望值（期望值只能来自 `python-reference`）。
6. **收尾更新进度表**：`done` 必须带证据（命令 + 结果，或 `文件:行`）；下一个 phase 标 `in-progress`；
   写清 `Next` 与 `Updated`；`## 轮次日志` 追加一行。格式：

```markdown
## Phases

| Phase | 名称 | Wave | 状态 | 验证结果 | Next |
|---|---|---|---|---|---|
| p0 | 基座 | W0 | pending | | 依赖无 |

## Stages

| # | Stage | 状态 | 证据 | Next |
|---|---|---|---|---|

## 轮次日志

| 轮次 | 时间 | 动作 | 产出 | 结果 |
|---|---|---|---|---|
```

状态只能是 `pending / in-progress / done / blocked`；同一时刻最多一个 `in-progress`；phase 被方案移除时保留行标 `removed`。

7. **无人值守**：不要向用户提问、不要等确认。需要人决策或需要扩范围的事，写进 `PROGRESS.md` 的 `Next`/`Blocked`
   并按无人值守策略走 `rb-exception-proposer → reviewer×2 → adjudicator → executor`（R1 拆分/范围、R2 门禁策略、
   R3 工具安装），未获批准就停在该 phase，不要绕过门禁。
8. **不要动方案**：`PLAN.md` / roadmap 只有方案审视（`rb-plan-audit`）能改；你只写代码、进度表和方案允许的产物。

## 结束输出

最后打印一行摘要：`iteration=$RB_ITERATION phase=<id> gate=<命令>:<通过/失败> next=<下一个 phase>`。

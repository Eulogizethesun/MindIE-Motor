# R85 批 A 重放门禁不可满足（两处独立冲突，如实失败）

- 轮次：iteration 85
- 状态：**open**（需 plan-audit 修订；执行会话未改 PLAN/roadmap）
- 产物：`out/r85-p17-batch-a.attempt1.log`（基线 `e8c06400`，红）、
  `out/r85-p17-batch-a2.attempt2.log`（诊断基线 `e168f15c`，仅 provenance 红）、
  `out/r85-p17-batch-a.wrapper.log`、`out/r85-p17-batch-a2.wrapper.log`

## 1. 事实

本轮按 PLAN §p17 细节 R83-3/R83-4 建批 A 重放树并跑 `scripts/p17_gate.sh --batch a`。

**S（按 PLAN 现行字面量）**：`f0422a1d78e296c0eed6b16b4463d58cf47768b2`，
`S^ = e8c064007d731d6791843038a325f75f8f689fdf`，
`git diff --name-only e8c06400 S` 恰 10 个 `scripts/**` 路径、产品路径零差异、
`! git merge-base --is-ancestor 0438f5b2 S`。R83-4 的结构谓词本身成立。

批 A artifact 结果（`out/r85-p17-batch-a.attempt1.log`）：

```
P17_STEP_RC build=101
error: no bin target named `motor-coordinator` in `motor-coordinator-api` package
P17_STEP_RC provenance-batch-a=1
P17_BATCH_A_SOURCE_HEAD=f0422a1d78e296c0eed6b16b4463d58cf47768b2
P17_GATE_OVERALL_RC=1
```

契约腿（obs 492 passed）、三个具名 target、crate tests、role drill 全绿，
两处红都不是环境问题。

## 2. 缺陷 D1：`S^ = e8c06400` 与该批门禁的 build 断言冲突

- `e8c06400` 的 `crates/motor-coordinator-api/Cargo.toml` **没有** `[[bin]] name = "motor-coordinator"`
  （默认 bin 名为 `motor_coordinator`）。精确名由**批 A 自己的 fix-up** `e168f15c`
  （`[fix-up] p17：wheel 精确成员 motor/coordinator/bin/motor-coordinator`）补入：
  `git show e168f15c -- crates/motor-coordinator-api/Cargo.toml` 新增 `[[bin]]`。
- `scripts/p17_gate.sh:1028-1041`（`role_build`）执行 PLAN 命令块的
  `cargo build -p motor-coordinator-api --bin motor-coordinator --locked`，
  在 `e8c06400` 产品树上必然 rc101；`P17_STEP_RC build=0` 不可满足。
- `scripts/p17_rollback.sh:43` 与 PLAN §p17 回滚段都把批 A 的产品面定义为
  `e168f15c + e8c06400` 两个提交（seg2 逆序 revert 两者），因此“批 A 产品树”的自然 tip
  是 `e168f15c`，不是 `e8c06400`。R83-4 取 `e8c06400` 是字面量选择错误。
- `e168f15c` 是 `0438f5b2` 之前的**最后一个产品路径提交**：
  `git log --oneline e168f15c..0438f5b2 -- crates fixtures capabilities parity tests motor build.sh setup.py`
  只返回 `0438f5b2` 本身。即 `e168f15c` 的产品树恰为批 A 交付的完整产品面
  （批 A 的 bin 精确名、`capabilities/wheel-expect.json` 与 `build.sh`/`setup.py` 同步都在其中），
  不含任何批 B 代码。

**诊断验证**：以 `e168f15c` 为父重建重放树
`95e35a841e6231cfac908ed4b2b2314364f260f2`（`--product=e168f15c`，diff 同为 10 个
`scripts/**`、产品路径零差异），同一 gate 重跑（`out/r85-p17-batch-a2.attempt2.log`）：

```
P17_STEP_RC build=0
P17_ROLE_BIN=/srv/workspace/mindie-motor-gate/work/target/debug/motor-coordinator
P17_STEP_RC contract-obs=0
P17_STEP_RC provenance-batch-a=1      <- 只剩 D2
P17_DRILL_RESTART_OK=1
P17_GATE_OVERALL_RC=1
```

即 D1 的唯一修补点是把“产品基线字面量”改为 `e168f15c`。

## 3. 缺陷 D2：批 A 的 `components.coordinator.actual=="python"` 在批 A 产品树上不可满足

- `scripts/p17_gate.sh:1091` 的批 A 断言要求
  `roles.{obs=rust, daemon/mgmt/infer=python}` **且** `components.coordinator.actual=="python"`。
- `components.coordinator.actual` 由 daemon 行派生的语义（A8.3/A8.4）是**批 B 产品**
  `0438f5b2` 才引入的：`git log e8c06400..HEAD -- motor/_runtime_switch.py` 只有
  `0438f5b2`；该提交说明逐字写着 “A8.3/A8.4：… components.coordinator.actual 由 daemon 行派生”。
- 在 `e8c06400`/`e168f15c` 的 `motor/_runtime_switch.py::matrix()` 中，coordinator 行是
  组件级解析结果（`resolve_component`），`ROLE=obs` 时 `actual=="rust"`。实测
  `out/runtime_provenance.json`（门禁机，`out/r85-p17-batch-a2.attempt2.log` 同一次运行）：
  `roles` 四行恰为 obs=rust、daemon/mgmt/infer=python，但 `actual=="rust"`。
- 因此任何“产品与 `e8c06400`/`e168f15c` 逐字节相同”的重放树都不可能满足该断言；
  R83-4（产品身份）与 A8.4（组件行派生）两条要求在同一 artifact 内互斥。

## 4. 建议的修订（交 plan-audit 裁决；执行会话不得自行落地）

1. **R83-4 唯一产品基线字面量** `e8c06400` → `e168f15cda70f4f6d4b0265b79d79575bb90acf3`
   （批 A 产品 tip，已在 `commits[]`/seg2 内）。需同步改：
   `PLAN.md` §p17（2742/2923/2924/2971/2976/2978 与批 A 命令块 2752/2754/2799）、
   `scripts/p17_gate.sh:64`、`scripts/record_phase_gate.sh:1615`（记录侧独立复验）、
   `scripts/acceptance_selftest.sh:141`（注释与 `BASE[p17]`/`PHASE_BASE[p17]` 不变）。
   `P17_MANIFEST_BASELINE=18180b78…`（= `e8c06400^` = `PHASE_BASE["p17"]`）**不变**。
2. **批 A provenance 断言**只保留四角色行；把 `components.coordinator.actual=="python"`
   留在批 B（`scripts/p17_gate.sh:1094` 已如此，且批 B 产品含 A8.4）。
   对应 PLAN §p17 “components.coordinator.actual 由 daemon 行派生，p17 内必须为 python”
   一句改为“自批 B 产品起生效；批 A 重放树只断言四角色行”。
3. **加固（建议同批）**：`role_build` 在 build 前删除/校验目标二进制新鲜度
   （如 `rm -f "$MOTOR_RUNTIME_BIN_DIR/motor-coordinator"` 或断言 mtime ≥ `GATE_START_EPOCH`）。
   本轮 `e8c06400` 首跑中 `cargo build` rc101，但 `P17_ROLE_BIN` 仍解析到门禁机 `target/debug`
   里上一棵树遗留的 `motor-coordinator`，drill 用陈旧二进制跑绿；虽然 `overall` 已因 build 红，
   该路径仍会让“build 失败但 drill 绿”进入日志，属假证据风险。

## 5. not_claimed

- 不主张 `e168f15c` 之外的其它基线与 e8c06400 产品一致（诊断树只验证 `e168f15c`）。
- 不主张批 A 的艺术品已可记录：本轮两棵重放树的 artifact 均为红，未写
  `out/p17-batch-a-run.json`、未写 `out/gate-p17.json`、未产生 `P17_BATCH_A_EVIDENCE_READY=1`。
- 未修改 PLAN/roadmap/任何门禁脚本；`refs/heads/p17-batch-a-replay` 已删除（两棵树均非被接受证据）。

## 6. 第 85 轮 plan-audit 与异常链（轮末补记）

### 6.1 plan-audit 裁决已落盘（轮末 20:31–20:34）

- `workflow/plan-audit/1794917027/decision.md`：`status: REVISE`、`phases: keep`、`phase_changes: none`。
- marker `workflow/plan-audit/PLAN_UPDATE.md`（20:34）与载荷
  `workflow/plan-audit/1794917027/PLAN-amendments.md`（20:33，D1/D2 + P1–P22）已存在。
- 轮末观察（20:39:55）：工作区 `PLAN.md` 已被应用为第 85 轮修订版（3958 行，`e168f15c` 出现 2 次，
  `P17_IDENTITY_BASIS`/`TIP_TREE`/真实祖先 base 等新条款在位），`roadmap.md` 的 Phase 17 范围措辞同步；
  `bash scripts/check_plan_roadmap_sync.sh` rc0。该应用由并发会话产生，**截至本轮结束未提交**；
  执行会话未改 PLAN/roadmap，也未提交它们。
- 裁决去重后 25 条 canonical finding，其中前 2 条 blocker 正是本文件 D1/D2
  （来源标注 GA-F1/GA-F2/AC-F7 与 `decisions/r85-p17-batch-a-unsatisfiable.md`）。
- 裁决明确的后续动作（下一轮执行，不在本轮）：
  1. 核对并提交工作区已应用的 `PLAN.md`/`roadmap.md`（若应用方未提交）；逐块复核 `PLAN-amendments.md` 的 §应用后校验（sync/acceptance selftest）；
  2. 同一 fix-up 提交同步 `scripts/p17_gate.sh` / `record_phase_gate.sh` /
     `acceptance_selftest.sh` / `check_progress_schema.sh` 的字面量与谓词；
  3. 按 §p0 (v) 重记 p0（harness 变更；1 段回滚）；
  4. 显式 push/fetch `S:refs/heads/p17-batch-a-replay`、批 A artifact/run 文件 `git add -f` 入库；
  5. 以 `S^=e168f15c` 重建重放树并重跑 ①–⑦；
  6. 把 D1/D2 的 `commits[]`/extras（`9f96fd83`/`95842044`/`7580d771`）与回滚 base 规则写入
     gate JSON（`decision=<sha>:decisions/r85-p17-cand-extras.md`）。
- 进度表语义按裁决：p17 保持 `in_progress`（不是 `blocked`；方案字面缺陷可机械修正）。

### 6.2 R2 异常链（按 PROMPT §7 执行，结果 DENIED/被裁决取代）

| 步骤 | 产物 | 结果 |
|---|---|---|
| proposer | `workflow/exception/iter-85/exception-p17-batch-a-1.md` | DONE |
| review scope | `workflow/exception/iter-85/review-scope-1.md` | `CHANGES_REQUESTED`（B1 p0 重记顺序、B2 A8.4 正文、B3 决策取代、B4 §7.1 父提交等式；S1–S5） |
| review risk | `workflow/exception/iter-85/review-risk-1.md` | `CHANGES_REQUESTED`（B1–B5：p0 重记、ref 传输、反例 seam、D2 原始证据、decision supersede；R1–R7） |
| adjudicator | `workflow/exception/iter-85/adjudication-1.md` | **DENIED**（两份 CHANGES_REQUESTED 未解决），并由本轮 plan-audit REVISE 修订取代；**不执行**任何尾巴变更 |

- 提案 §7.1 的“`e168f15c^ == e8c06400`”是错的（两份 review 均指出）：实际的父提交是
  `2416be40`（证据提交）。正确的复现口径是 `git merge-base --is-ancestor e8c06400 e168f15c`，
  本文件 §2 未主张父提交相等，维持不变。
- 两份 review 的 blocking 项已逐条映射到 plan-audit 裁决组：(scope B1 / risk B1 → 裁决 §phase 判断与
  p0 重记；(scope B2 / risk R2 → 裁决 (b)(l)；(scope B3 / risk B5 → 裁决 §方案改动摘要 3 与下一步 6；
  (risk B2 → 裁决 (c)；(risk B3/B4 → 裁决 (j)(k) 与 P14/P15；(scope B4 → 本文件 §6.2 更正)。
  未丢失项：以上所有 review 文件与裁决文件保留在 `workflow/exception/iter-85/`。

### 6.3 本轮未做

- 未应用 `PLAN-amendments.md`、未改任何 `scripts/**`、未重记 p0、未重建重放树、未写 run/gate JSON。
- `out/r85-p17-batch-a.attempt1.log` / `out/r85-p17-batch-a2.attempt2.log` 为**红灯诊断**，
  不构成 evidence；`P17_BATCH_A_EVIDENCE_READY=1` 与 `out/p17-batch-a-run.json` 均未产生。

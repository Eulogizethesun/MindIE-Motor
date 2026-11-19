# R83 p17 回滚段与主谓词

decision_id: R83-P17-ROLLBACK-SEGMENTS
authority: `workflow/plan-audit/1794912215/decision.md`（R83-8/R83-9）+ `PLAN-amendments.md` R83-8/R83-9

## 1. 提交集合

- `commits[]`（时间序）：`e8c06400` → `e168f15c` → `0438f5b2`
  - `e8c06400`：批 A 产品（`motor-coordinator-api` + obs 面 + 夹具）
  - `e168f15c`：批 A wheel 精确成员 fix-up（触及 `capabilities/wheel-expect.json`/`build.sh`/`setup.py`
    ⇒ 产品路径 ⇒ **只能**进 `commits[]`，不得走 extra）
  - `0438f5b2`：批 B 交付
- `rollback_verified_for = commits[-1] = 0438f5b2`。
- `1f2e3a23`（R81 执行面）**不登记** `commits[]`/`rollback_extra_commits[]`：归属 p17 但 diff 只触及
  `scripts/**`+`PLAN.md`+`openspec/**`+`decisions/**`（非产品路径）；按 §Phases 尾窗规则
  （`TAIL = H..HEAD` 仅对“本 phase 归属且触及产品路径”的提交判红）不构成 `commit-set`。
  强行纳入会让 `--main` 跨代 revert `PLAN.md`/`openspec/**`，而 R52-2 的冲突白名单不含它们。

## 2. 回滚段字面（与 `scripts/p17_rollback.sh:43-44` 逐字一致）

- seg1 = `0438f5b22f767d2b18ec94bfa3a52ac1e6301ec2`（批 B 交付）
- seg2 = `e168f15cda70f4f6d4b0265b79d79575bb90acf3 e8c064007d731d6791843038a325f75f8f689fdf`
  （新→旧；`p17_rollback.sh` 内部按逆序 revert，即先 `e8c06400` 后 `e168f15c`）

每段在**合成 base**上真实 `git revert --no-edit`，逐 sha 输出 `REVERT_OK <40hex> revert_rc=0`；
log 落 `out/p17-rollback-seg{1,2}.attempt<N>.log@sha256:<hex>`。

## 3. 主谓词

`bash scripts/p17_rollback.sh --main` 在**两段都 revert 后**的树上运行并打印 `P17_ROLLBACK_MAIN=0`。
`--main` 断言：

- p17 面消失（5 个具名 target 不在 `cargo metadata --no-deps`、`lib.rs` 无 p17 模块）；
- `cargo check --workspace --locked` rc0；
- 上游 crate 测试 rc0；
- 只用既有 `tests/config tests/common` 跑 python 四角色行 `actual=="python"`。

`scripts/p17_rollback.sh` 本轮**不改**（实现已与 R83-8 一致）。
`--batch a` 与 `--final` 的 artifacts 不得混入 revert 日志；obs/mgmt 契约三件套归
`p17-contract-python`，不得混入 revert 日志。

## 4. 冲突解决

- 回滚冲突只允许 R52-2 白名单内的脚本路径；`CONFLICT_RESOLVED` 行必须含
  `sha=`/`path=`/`strategy=`/`decision=` 四字段。
- R83-8 之后 seg2 不再触及 `PLAN.md`/`openspec/**`；若执行时仍触发该分支，中止该 attempt 并在下一轮修，
  不得把不合格式的行登记进 gate（`decision.md` §6-1）。

## 5. 不得引用

`out/p17-rollback-main.attempt1.log` 是**陈旧失败日志**（末行 `P17_ROLLBACK_MAIN=failed`），
`out/gate-p17.json` **不得**引用它（`decision.md` §6-5）。

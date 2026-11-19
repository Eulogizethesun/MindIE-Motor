# p14 re-record 的 commit-set 方案缺口（iteration 64，待 plan-audit 裁决）

日期：2026-11-17（run 20261115T171346Z-2393d5）

## 结论

按第 63 轮 plan-audit 裁决（`decision.md` §4 第 6 步）把 `85cbc79a`
（`[fix-up] p14：negative 测试的 import 跟随 obfuscation-reject 门控`）追加进
p14 `commits[]` 后，`commit-set` 在现行 PLAN 下**无合法解**：

1. `record_phase_gate.sh` 的尾窗规则要求：`commits[-1]` 之后的 p14 归属产品提交
   必须进 `commits[]`。`85cbc79a` 触及 `crates/motor-router/tests/`，位于
   `ddaae5e0` 之后，因此**不能**像 iteration 55 那样留在 tail；
2. 一旦 `commits[-1] = 85cbc79a`，`CAND = rev-list f9d0e68a^..85cbc79a` 内的
   p14 归属提交 `e8833f98`、`657b04ef`、`748c5fc6` 也落入必须登记集；
3. 这三条都同时触及 `scripts/**` **与** `out/**`（门禁日志/负控日志/not-proven），
   既不属于 R58-1 的“规则落盘类”（标题不是 `[fix-up] 第 N 轮 plan-audit`，
   也不是 `[docs] iteration N … plan-audit`），也不能按 R38-12 登记为 extra
   （`_extra_path_ok` 的闭集只有 `scripts/**`、`decisions/**`、顶层 `*.md`）。

记录侧实测错误（`out/r64-p14-record.sh` 运行结果）：

```
rollback extra commit e8833f98 touches out/not-proven-p14.json, out/p14-closing-*.log ... outside scripts/**, decisions/** and top-level *.md (R38-12)
rollback extra commit 657b04ef touches out/p14-closing-*.log ... outside ...
rollback extra commit 748c5fc6 touches out/p14-*.log ... outside ...
commit-set: CAND commit(s) not registered in commits[]/extras: 657b04ef, 748c5fc6, e8833f98
commit-set: TAIL carries a p14-owned product commit 85cbc79a; re-record with it in commits[]
```

## 已就绪的证据（裁决后可直接重记）

- linux-gate `scripts/p14_gate.sh` rc0：`out/r64-p14-gate.attempt2.log`
  （`P14_GATE_OVERALL_RC=0`、8 target、`P14_NEG_RC=86`、`P14_MANIFEST_APPENDED=7`、
  `P14_STEP_RC features=0`、双重 feature `[OK]`、`P14_ROLLBACK_MAIN=0`）；
- `scripts/p14_gate.sh --selftest` rc0：`out/r64-p14-selftest.attempt1.log`；
- linux-gate `scripts/rust_ci.sh` rc0：`out/r64-p14-rust-ci.attempt2.log`
  （`AUDIT_SUMMARY phases=6 errors=0 skipped=1`，p14 自跳过恰一条）；
- 两段回滚与主谓词（在重记后的树上重跑）：`out/r64-p14-rollback-seg1.attempt9.log`
  （`f9d0e68a` base `05d6984d`）、`out/r64-p14-rollback-seg2.attempt9.log`
  （`85cbc79a,ddaae5e0` base `f70f00c3`）、`out/r64-p14-rollback-main.attempt9.log`
  （`P14_ROLLBACK_MAIN=0`、member/lock absent、check/upstream rc0）。

## 需要的裁决（二选一或等价方案）

1. **放宽 extra 闭集**：允许 phase-owned、标题以 `[fix-up] pN` 开头且只触
   `scripts/**` + `out/**`（证据日志）的提交按 R38-12 登记为 extra
   （不进 `commits[]`、不进回滚）；或
2. **CAND 豁免**：把“仅 scripts/** + out/**”的 p14 归属 fix-up 视为候选豁免，
   同时保留尾窗对产品路径的判定。

任一方案都要改 `record_phase_gate.sh` / `check_progress_schema.sh`，按 §p0 (viii)
需要再开一次 p0 harness 收口；本轮未自行扩大准入，p14 保持 `in_progress` 与
`gate-invalid: evidence commit-set,...` 前缀。

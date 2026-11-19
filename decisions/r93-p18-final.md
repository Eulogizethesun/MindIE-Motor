# 第 93 轮 p18 `--final` 记录与 s2 回滚（R92 audit 第 7 项的落地）

decision_id: R93-P18-FINAL
owner: p18（两批收口）
trigger: 第 92 轮 plan-audit 裁决第 7 项（`--final` 红桩）与 §p18 细节“16 项同次运行组装”。

## `--final` 实现

`scripts/p18_gate.sh --final` 在一次运行内按序执行并打印：

1. `--selftest`（`P18_SELFTEST_RC=0`，含新增 s2 反例）；
2. 角色二进制重建与新鲜度（`P18_ROLE_BIN*`）；
3. 五个具名 target（`P18_LIST` exact-5 + 各 `P18_STEP_RC`）；
4. 整 crate 测试与 `P18_CRATE_TESTS`、`P18_ORPHAN_LIST`；
5. fixtures manifest 块（`P18_MANIFEST_*`、`P18_FIXTURE_SHA256`、`P18_MIN_CORPUS_OK`）；
6. daemon 接管 smoke 与四角色 provenance（`P18_SMOKE_*`、`P18_PROVENANCE_*`）；
7. 批序绑定（`P18_BATCH_A_SOURCE_HEAD/PRODUCT_TREE/EVIDENCE/TRACKED`）；
8. closing (a)/(c)（`P18_NOT_PROVEN_FIELDS=ok`、`P18_STEP_RC resolution-audit=0`）；
9. s2 两段回滚与主谓词（见下）。

全部为 0 才打印 `P18_GATE_OVERALL_RC=0`；调用方据此记录一次 `out/gate-p18.json`。

## s2 两段回滚（段定义）

| 段 | commits（旧→新） | base | 日志 |
|---|---|---|---|
| seg2 | `7baaafcc`,`2cbd6ec5`,`1d877c86` | `48722e90`（= `7baaafcc^`） | `out/p18-rollback-seg2.attempt<N>.log` |
| seg1 | `cda213cc`,`4ba0ff49`,`ba607953` | `00fbd2ff9c12f1e0cba1929c3cd2c47613628de4`（= `cda213cc^`，`P18_PHASE_BASE`） | `out/p18-rollback-seg1.attempt<N>.log` |

- 执行顺序为批 B（新）→ 批 A（旧），各自按批内逆序 `git revert`；每段在 revert 后跑
  `cargo check --workspace --locked`，日志打印逐 sha `REVERT_OK <sha> revert_rc=0` 与
  `P18_ROLLBACK_SEG<n>_CHECK_RC=0`。
- 段 `base` 都是真实祖先，且不等于本段任一被 revert 的 sha（`segment_log_ok` 反例覆盖）。
- 主谓词在重记树上以 `MOTOR_RUNTIME_COORDINATOR=python` + `MOTOR_RUNTIME_COORDINATOR_ROLE=python`
  重新生成 provenance，断言 `daemon/obs/mgmt/infer` 四行 `actual=="python"`，打印
  `P18_ROLLBACK_HEAD=1d877c86…`（= `commits[-1]`）与 `P18_ROLLBACK_MAIN=0`。

## gate-script-only 提交

`74491b7f`（本轮 `--final` 实现）只改 `scripts/p18_gate.sh`，不作产品交付提交，按
§Phases R58 的 extra 准入登记为 `rollback_extra_commits[]`（reason `gate-script-only`），
`commits[]` 保持两批六个交付 sha。

## 证据

- `out/p18-final.attempt<N>.log`、`out/p18-closing-{a,c}.attempt<N>.log`
- `out/p18-rollback-{seg1,seg2,main}.attempt<N>.log`
- `out/r93-p18-rust-ci.log`、`out/r93-p18-gate-selftest.log`

# p12 门禁脚本 fix-up 登记（iteration 51）

- 日期：2026-11-17（iteration 51）
- 适用范围：PLAN §p12 细节「交付脚本」与 R38-12（gate-script-only fix-up 的
  `rollback_extra_commits[]` 准入）

## 登记

| 提交 | 改动面 | 是否进 `commits[]` | 说明 |
|---|---|---|---|
| `55305926` | `scripts/p12_gate.sh` | 否（`rollback_extra_commits[]`） | 重记分支派生 fixture 基线：`check_manifest_append_only.py --phase` 要求 `--at` 等于 shard 首次 add 的父提交；原调用只给 `--phase` 被 rc=2 拒绝。纯门禁脚本，无产品行为变化。 |
| `ab0a4ab8` | `scripts/record_phase_gate.sh` | 否（`rollback_extra_commits[]`） | p0 harness `--selftest` 的 p12-metrics-golden 正控 fixture 与 R48-11(iii)/`P12_MARKERS` 合取 marker 对齐（补四条 `P12_STEP_RC metrics-*`）。仅测试夹具，无产品行为变化；修复前 rust_ci 的 acceptance self-test 误拒正控。 |
| `8d6ca22e` | `scripts/**` + `fixtures/**` | 是（批 2 回滚段） | golden LF 归一与 interop 解释器注入；改夹具（`record.py --check` 在 linux-gate 由 6 处 drift 转 0），按批内交付提交处理。 |
| `9419c2c4` / `5f46261a` | `crates/motor-scheduler/**` | 是（批 2 回滚段） | DEALER teardown linger=0、clippy 归位。 |
| `5bb17b28` | `crates/motor-scheduler/Cargo.toml` | 是（批 2 回滚段） | `scheduler_client` / `scheduler_server` 声明 `required-features = ["runtime"]`，避免默认 feature 下 workspace 测试编译 runtime-only 导入。 |

## 不阻塞 phase 的理由

1. `55305926` 只改门禁脚本，不改被测代码；`p12-rust-ci`/`p12-gate-selftest` 已在
   同一最终树上重跑。
2. 其余三项都改变交付面（crate 代码 / 夹具 / manifest），已随批 2 回滚段
   （`out/p12-rollback-seg2.attempt5.log`）逆序 revert 验证 rc=0，
   主谓词 `out/p12-rollback-main.attempt6.log` 打印 `P12_ROLLBACK_MAIN=0`。
3. 无新增/删除 phase、批次或 acceptance id。

## 相关

- `PLAN.md` §p12 细节、§Phases 提交集合约定
- `out/gate-p12.json`（`rollback_extra_commits[]` 记录 `55305926`）

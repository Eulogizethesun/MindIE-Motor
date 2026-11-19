# p15 回滚主谓词的作用对象（2026-11-17，第 76 轮 plan-audit 后修订）

## 背景

`PLAN.md` §p15 细节与 roadmap Phase 15 的回滚段要求 `scripts/p15_rollback.sh --main`
在两段 revert 后断言：

> p15 面已消失（5 个具名 target 不在 `cargo metadata`、`lib.rs` 无
> `pub mod dispatch`/`pub mod strategies`、p15 源文件与 `src/strategies/` 不存在）、
> `cargo check --workspace --locked` rc0、`cargo test -p motor-router --locked`
> 跑 p14 既有 target rc0 后打印 `P15_ROLLBACK_MAIN=0`

## 冲突与裁决

`motor-router` 由 **p14** 交付（`f9d0e68a`，见 `PROGRESS.md` p14 行与
`crates/motor-router/Cargo.toml`）。p15 只在该 crate 内新增
`dispatch` / `strategies` / `dispatch_session` / `rescheduler` / `metaserver` 模块，
不创建、也不应删除这个 crate。因此「`motor-router` 不在 member/`Cargo.lock`」
与「`cargo test -p motor-router` rc0」互斥；第 76 轮 plan-audit（REVISE）据此把
PLAN 与 roadmap 的回滚谓词改为 **p15 面缺席**，并明确「p15 不新增 crate，
统一谓词 (b) 不适用」（同 §p5 先例）。

## 采用的判据

`scripts/p15_rollback.sh --main` 在回滚树（HEAD，逆序 revert 两批）断言：

1. p15 新增的模块文件/目录全部缺席（`P15_ROLLBACK_P15_MODULES_ABSENT=ok`）：
   `dispatch.rs`、`dispatch_session.rs`、`metaserver.rs`、`rescheduler.rs`、
   `src/strategies/`；
2. 5 个具名 target（`router_selection`/`coordination_mode`/
   `metaserver_callbacks`/`rescheduler_plans`/`dispatch_replay`）不在
   `cargo metadata --no-deps` 的 test target 集合中
   （`P15_ROLLBACK_P15_TARGETS_ABSENT=ok`）；
3. `crates/motor-router/src/lib.rs` 不再声明 `pub mod dispatch;`/`pub mod strategies;`
   （`P15_ROLLBACK_P15_LIB_MODS_ABSENT=ok`）；
4. `cargo check --workspace --locked` rc0（`P15_ROLLBACK_CHECK_RC=0`）；
5. `cargo test -p motor-router --locked` rc0（`P15_ROLLBACK_TESTS_RC=0`）——
   即 p14 既有测试在回退到 p15 之前的树上仍绿。

`P15_ROLLBACK_MAIN=0` 只在五条同时成立时打印；`gate` 的 `p15-rollback` id 绑该日志。
`--selftest` 的合法反例明确接受「crate 仍在 member/`Cargo.lock` 但 p15 target 消失」，
并拒绝 target 或 `pub mod` 残留。

## 影响面

只影响 p15 回滚日志的断言行；不改 PLAN、roadmap、其它 phase 的回滚语义。

# p4 crate ownership (`p4-crate-map`)

- 裁决：p4 的全部具名测试都落在 `motor-rt`，`motor-sys` 只承载系统调用薄封装；
  `motor-api-client` 是批 B 的新叶子 crate。PLAN.md §Phases p4 与 roadmap §Phase 4 的
  `<crate>` 一律解析为 `motor-rt`（A2 的 `[allowed]` 边已唯一确定）。
- 依据：
  - `capabilities/source-coverage.md`：`common/app/application.py`、`common/utils/config_watcher.py`、
    `common/logger/log_collector.py`、`common/standby/standby_manager.py`、`coordinator/tracer/tracing.py`
    → `motor-rt`；`common/utils/process_utils.py` 与 `prctl`/`setsockopt`/`getppid` 调用点 → `motor-sys`。
  - `capabilities/deps-allowlist.toml`：`motor-rt` 的 `[allowed]` 恰为
    `motor-types`/`motor-protocol`/`motor-config`/`motor-log`/`motor-sys`；`motor-sys` 无内部边。
- 批 A 门禁命令（本裁决所固定的具名 target）：
  - `cargo test -p motor-rt --test app_lifecycle`
  - `cargo test -p motor-rt --test log_collector_zmq`
  - `cargo test -p motor-rt --test config_watch`
  - `cargo test -p motor-sys`
- 批 B 保持：`motor-rt` 的 etcd/http/TLS/alarm/port_allocator 具名 target（`etcd` feature 已在批 A
  以默认关闭形态声明）+ 新 crate `motor-api-client`。
- `gate-p4.acceptance` 引用形式：`decision:<p4-batch-a-sha>:decisions/p4-crate-map.md#p4-crate-map`。

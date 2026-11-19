# p11 batch A — coordinator domain crate (instance / status / scheduling / probe ports)

- 日期：2026-11-16（iteration 24）
- 提交：见 `git log --oneline --grep '^\[p11\]'`
- 范围：`crates/motor-coordinator-domain`（批 1/2）+ `motor-conformance --test refresh_validation`
- 方案依据：`PLAN.md` p11 行（依赖 p2 p3 p5）、`roadmap.md` §Phase 11（批 1 = domain：
  instance/status/scheduling/probe 端口）、roadmap §“三条组件支线同波起跑（p6/p8/p11）”

## 1. 为什么在 p4 `blocked` 时启动 p11

- `PROGRESS.md` 的第 4 步规则是“第一个依赖已 `done` 的 `pending` phase”。p6–p10 均依赖 blocked 的 p4；
  p11 的依赖 p2/p3/p5 均已 `done`，因此 p11 是第一个依赖满足的 phase。
- roadmap 把 p6/p8/p11 定义为同波（W4）的独立组件支线，p11 与 p4 无依赖边。
- p4 的阻塞项是**环境能力**（门禁机无 etcd）与**方案文本自相矛盾**（p4-b2），不会因等待而消失；
  拒绝启动 p11 会让 run 在可执行工作上停摆。
- 本批**不**把 p11 标 `done`：p11 的通用收尾动作 (c)
  `check_deps_dag.sh --stage resolution-audit --current-phase p11` 仍红，因为两条 p8/p9 的
  resolution 要求 `motor-controller` 已是 workspace member（由 p8 交付，p8 依赖 p4）。
  证据：`out/p11-resolution-audit.attempt1.log`（rc=1，仅这两条）。
  p11 保持 `in_progress`，`Next` 明确记录该前置。

## 2. 批 1 交付面

| 模块 | Python 源 | 说明 |
|---|---|---|
| `instance_manager.rs` | `domain/instance_manager.py` | 三池 + 四个 role 池 + endpoint 索引 + ADD/SET/DEL/PAUSE/RESUME + workload ledger |
| `instance_status.rs` | `domain/instance_status.py` | 权威 status 响应视图（pool/healthy/circuit_breaker/endpoints） |
| `instance_provider.rs` | `domain/instance_provider.py` | `InstanceProvider` 只读源 trait |
| `scheduling.rs` | `domain/scheduling.py` | `InstanceReadiness`、`readiness_from_instances`、decode co-location 资格 |
| `scheduling_pin.rs` | `domain/scheduling_pin.py` | pinned instance/endpoint 选择（round-robin / load-balance） |
| `circuit_breaker.rs` | `domain/circuit_breaker.rs` | 三振开路 / 指数退避 / early recovery / auto recovery |
| `probe.rs` | `domain/probe.py` | liveness/readiness 决策 + `DaemonLivenessProvider` 端口 |
| `cache_declaration.rs` | `domain/cache_declaration.py` | 有界 LRU 声明表 + pending-release + env 值解析 |

`domain/scheduling_constraint.py` 的 DTO 已在 p2 落入 `motor-types::SchedulingConstraint`（A3 单一事实源），
本批不重复定义，`scheduling_pin` 直接消费 `pinned_instances`。

批 2（未做）：`request_manager`、`workload_calculator`、`agent_hint*`、`agent_session_status`、
`block_offset_translator`、`TokenizerManager`、precision sample。

## 3. 端口化与纯度

- `KvInstanceRegistrar`：替代 Python 直接调用 `ConductorApiClient.register_kv_instance`；
  仅 `typename == "mgmt"` 时触发。HTTP 实现在 p17（`motor-coordinator-api`）。
  这满足 `[[python_import_resolution]] from=motor-coordinator-domain to=motor-api-client
  resolve_by_phase=p11`。
- `DaemonLivenessProvider`：替代 role SHM 读取与 `getppid()`；实现在 p17。
- env 读取：`cache_lifecycle_settings` 接受 lookup 闭包，不调用 `std::env`；p17 负责绑定。
- 纯度门禁（`out/p11-purity.log`）：树中无 tokio/reqwest/hyper/zmq/openssl/rusqlite，
  也无 `mindie-workload-shm`。

## 4. 语义保持说明（可审计）

- Python `asyncio.Lock` → Rust `&mut self`（单写者；p12 的 server 负责同步）。
- `get_available_instances` 返回 owned 快照而非 MappingProxy 视图；调用方不得假设同一性。
- endpoint 顺序：Python 用 payload 插入序，p2 的 `Instance.endpoints` 是 `BTreeMap`，
  因此 tie-break 为（pod_ip, endpoint id）字典序；`scheduling_pin` 与 `instance_status` 均使用该确定性顺序。
- 空 `instances` 的 KV 注册调用被跳过（Python 会调用一遍空列表）；不改变可观察状态。
- `InstanceIdConflictError` / `ValueError` 统一为 `RefreshError`，Display 文案与 Python 断言兼容
  （`already belongs to another instance` / `does not match the registered instance` /
  `duplicate instance IDs in one request`）。

## 5. 证据

- `cargo test -p motor-coordinator-domain --locked`：69 domain 集成测试 + 0 lib 测试，全绿。
- `cargo test -p motor-conformance --test refresh_validation --locked`：74 个 case（ADD/SET/DEL/PAUSE/RESUME
  + 非法角色 / all-or-nothing / workload / 只读面）全绿。
- linux-gate `bash workflow/linux-gate.sh --exec scripts/rust_ci.sh` rc0：
  `out/p11-rust-ci.attempt1.log`（source_head `49d197af`、snapshot_sha `82173485125c…`、
  tree `607892bed870…`、11 member、39 test targets、workspace tests 全绿，含 `config_parity` 与
  `shm_cross_read`）。
- 本机（host）平台性说明：`config_parity` 在 Windows 上因 POSIX 绝对路径语义红，
  host 复跑使用 `-- --skip corpus_matches_frozen_python_dump`（PLAN 允许的 host 偏离执行面）；
  权威结果取 linux-gate 全绿。
- DAG：`out/p11-deps-dag.log`（structure/cargo-exact/features/reexports/plan-edges/python-imports 全绿）。
- `record.py --check`：56 条 / 5 分片，0 missing / 0 drift（本批不新增夹具）。

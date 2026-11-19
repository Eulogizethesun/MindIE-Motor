# p12 调度运行时：批 1（ZMQ / SHM 绑定）实现决策

日期：2026-11-16（iteration 42）
范围：`crates/motor-scheduler` 批 1 + `scripts/zmq_interop.sh`、`fixtures/p12/**`、
`fixtures/frozen-files.sha256`（roadmap §Phase 12 批 1）。

## 1. 批边界

roadmap §Phase 12 把调度运行时定为**必选两批**：

- 批 1（本批）：`zmq_protocol`、连接生命周期、`workload_shm` reader/owner、
  `instance_version` 序列、ZMQ 绑定、Python↔Rust 互操作门禁、冻结参考清单。
- 批 2（下一批）：`session_affinity(_shared)`、`agent_hint_lifecycle`、
  `agent_hint_metrics`、`dp_stats`、`kv_usage`、`scheduler_metrics`。

A39 上限（≤6k LOC / ≤25 文件 / 每批独立门禁）由本批满足：23 个文件（含 crate
源与测试、脚本、夹具、白名单/清单编辑），`scripts/zmq_interop.sh` 与
`cargo test -p motor-scheduler --features runtime` 是本批独立门禁。

## 2. ZMQ 线程模型

`zmq` crate 是阻塞 API（roadmap 关键风险 1）。因此：

- 每个 socket 由一个具名 OS 线程独占（`motor-scheduler-router` /
  `-dealer` / `-pub` / `-sub`），调用方只通过 `mpsc` 通道交接命令与事件；
- `FrontendRouter` 设 `ROUTER_MANDATORY=1`，对已离开路由表的 peer 返回
  `EHOSTUNREACH`（映射为 `RouterError::UnknownClient`），不静默丢响应；
- `DealerClient` 以 `request_id` 关联响应；超时后保留 id 至
  `cleanup_delay = 2 × timeout`（与 Python `_cleanup_delay` 一致），
  迟到响应只丢弃、不二次投递；
- ROUTER 发送设 `SNDTIMEO=1s`：满队列时返回 `Transport` 而不是把 shutdown 卡死；
  Python 的 `await send_multipart` 无此上限，这是**Rust 侧更严格**的失败语义，
  不改变成功路径的字节。
- 测试断言 `socket_thread_id() != 当前测试线程`，把“独占线程”变成可执行证据。

## 3. 零拷贝序列化

`motor-protocol` 已冻结 request/response 的 msgpack 编码；本 crate 只补
`SchedulerSerializer`（阈值可配）复刻 `_replace_large_with_refs` /
`_resolve_refs`：

- 只有 dict/list 值可能被替换；blob 长度 **严格大于** 阈值才分帧；
- 既有的单键 `{"__ref__": n}` 不二次包装；
- 越界 ref 不报错，按 Python 语义保留字面 map；
- `deserialize_response` 在有多帧且 `data` 为 falsy（`{}`/`[]`/`nil`）时把
  `data` 置 `None`，与 `... if obj.data else None` 一致。

`tests/msgpack_frames.rs` 对 8 个 `SchedulerRequestType` 逐个做**字节断言**
（不是 round-trip），每型 ≥2 帧；夹具由冻结参考生成（见 §5）。

## 4. Workload SHM：唯一布局

reader/owner 都直接使用 p5 的 `mindie_workload_shm::SharedLedger`，本 crate
不定义任何 offset/常量：

- reader 先读 heartbeat（seqlock 外），再做最多 3 次稳定快照读取；
  `schema/sequence/entry_count/instance_version` 全等才接受；
- 心跳仅在被观测到**变化**后开始计时（初始化 0 视为“未跳过”），5s 未变即 stale；
- owner 的槽位分配、generation 递增、空槽占位、满表截断按 `writer.py` 复刻；
  `snapshot` 每次 bump `instance_version`，worker 拥有的 token/request 计数由
  native writer 原地保留（测试用第二个 attach 做 CAS 后验证）。

## 5. 冻结参考与夹具

- `fixtures/p12/frames.json`：`scripts/gen_p12_frames.py` 从 tag
  `python-reference`（commit `bed3374c`，`zmq_protocol.py` 与该 tag 逐字节相同）
  用 msgspec 0.22.0 生成；记录每个请求类型的原始 msgpack payload 与完整帧。
- `fixtures/frozen-files.sha256`：`workload_shm/` 5 个源文件的 sha256 清单。
  `scripts/check_frozen_refs.sh` 增加两类平台归一：
  (i) 排除 `__pycache__`/`*.pyc`（未跟踪解释器产物）；
  (ii) 把 GNU coreutils 的两空格与 Git Bash 的 ` *` 标记统一为两空格。
  这两处都不改变“源文件内容变化即 FAIL”的语义，且加了一个负控制
  （篡改 digest 必须被拒）。
- `fixtures/manifests/p12.json` 把两者登记为 `conformance-golden` /
  `frozen-reference`；`parity/baseline` 首行随 MANIFEST 同步。

## 6. 互操作门禁

`scripts/zmq_interop.sh` 两个方向：

- `py-to-rs`：Python DEALER 发、Rust ROUTER 收；
- `rs-to-py`：Rust DEALER 发、Python ROUTER 收。

两侧各自记录 `sent_frames_hex` / `received_frames_hex`，比较器要求
**发送侧字节 == 接收侧字节**（请求与响应都要），并要求
`per_request_type_min_frames >= 2`；`--require-bytes` 下任一不满足即失败。
脚本自带 `--selftest`：相同字节正控制通过、篡改一个 aux 帧必须被拒。
Rust 侧驱动是 `examples/zmq_interop.rs`（`--features runtime`），Python 侧
`scripts/p12_zmq_interop_peer.py` 复用冻结参考序列化器与同一批请求用例。

## 7. 证据

- `out/r42-p12-batch1-gate.attempt4.log`：`R42_P12_BATCH1_GATE_RC=0`
  （fmt/clippy/crate-tests/feature-gating/interop/interop-selftest/
  frozen-refs/frozen-selftest/record/manifest-shard 全 0）。
- `out/r42-p12-batch1-rust-ci.attempt1.log`：`[OK] rust_ci.sh completed`（14 包）。
- `out/zmq_interop.json`：`py_to_rs`/`rs_to_py` 各 8 case、
  `per_request_type_min_frames=2`、`mismatches=0`。
- `out/r42-p12-batch1-deps.attempt1.log`：structure/cargo-exact/features/
  reexports/resolution-audit(p12) 全 `[OK]`。
- 回滚演练与 manifest append-only 见本批提交后的
  `out/r42-p12-batch1-rollback.log`、`out/r42-p12-batch1-append.log`。

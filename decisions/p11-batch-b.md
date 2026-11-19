# p11 batch B — coordinator domain (request/workload/agent hint/tokenizer/precision)

- 日期：2026-11-16（iteration 25）
- 提交：`1735ed6a`（批 2）+ `3371b228`（批 2 fix-up：`adapt_context_budget`；不新增批次）
- 范围：`crates/motor-coordinator-domain` 9 个新模块 + 6 个测试 target +
  `fixtures/p11/request_id_golden.json` / `fixtures/manifests/p11.json`
- 方案依据：`PLAN.md` p11 行、`roadmap.md` §Phase 11（批 2 = request_manager + workload +
  agent_hint + tokenizer/precision）

## 1. 为什么仍是 p11

- `p4` 仍 `blocked`（`p4-b1` 环境能力、`p4-b2` 方案文本），p6–p10 依赖 p4；
  p11 的依赖 p2/p3/p5 已 `done`，且 p11 批 1 已 `in_progress`，批 2 是 roadmap 规定的第二（最后）批。
- 本轮不把 p11 标 `done`：`check_deps_dag.sh --stage resolution-audit --current-phase p11` 仍 rc1，
  仅剩 `motor-api-client -> motor-controller`(p9) 与 `motor-types -> motor-controller`(p8)，
  需 p8 交付 `motor-controller`。证据 `out/p11b-resolution-audit.log`。

## 2. 交付面与端口化

| 模块 | Python 源 | 端口 / 说明 |
|---|---|---|
| `request_manager` | `domain/request_manager.py` | 无 IO；`asyncio.Lock` → `&mut self`（p12 单写者） |
| `workload_calculator` | `domain/workload_calculator.py` | 图片尺寸走 `ImageDimensionProbe`（PIL/文件读取在 p17） |
| `agent_hint` | `domain/agent_hint.py` | 纯 `serde_json::Value` 解析；Pydantic 校验语义 → `Option`/drop |
| `agent_hint_wire` | `domain/agent_hint_wire.py` | 自带 base64url 解码；常量时间 token 比较 |
| `agent_session_status` | `domain/agent_session_status.py` | 时钟由调用方注入（`now_ms`），TTL/LRU 纯逻辑 |
| `block_offset_translator` | `domain/block_offset_translator.py` | `TokenizerPort`；DSV4/standard 算法纯实现 |
| `tokenizer_manager` | `scheduler/policy/kv_cache_affinity.py`、`policy/utils.py` | `TokenizerPort`；只保留 kwargs/预处理/DSV4 marker 决策 |
| `context_budget` | `scheduler/policy/kv_cache_affinity.py` `adapt_context_budget` | 纯逻辑；context-budget 开关与 AIGW seqlen 上限由调用方传入 |
| `precision_sample` | `fault_tolerance/precision/sample_controller.py` | 调度端共享准入表；ZMQ 传输归 p12 |
| `standalone_id` | `coordinator/register.py` | CRC32/命名空间纯逻辑；CLI/HTTP 归 p17 `motor-register` |

纯度：`cargo tree -p motor-coordinator-domain` 无 tokio/reqwest/hyper/zmq/openssl/rusqlite，
也无 `mindie-workload-shm`（`out/p11b-purity.tree.log`）。新增唯一第三方依赖 `serde_json`（lock 仅加一行）。

## 3. 语义保持与可审计差异

- **request id**：`timestamp(µs) + counter(4) + suffix(8)`；counter 仅在时间戳变化时清零；
  超过 9999 位宽自然扩展（Python f-string 同义）。随机后缀由调用方注入，避免在本 crate 引入 RNG。
- **workload 键**：legacy `(req_id, role)` 与 unified `(req_id, attempt_seq, role)` 共存；
  residual 返回 `(key, workload, owner)`；`del_req_info` 返回被丢弃的 orphan 键，供上层以 ERROR 记录。
- **agent hint**：`finite_int` 复刻 `int(value)`（含 bool → 0/1、数值字符串、非有限浮点拒绝）；
  `cache_control` 的 ttl clamp / msg_offset 默认 `len(messages)` / 越界丢弃与 Python 一致；
  `session_control` autofill 与 `context_management` 互斥规则按 `_resolve_session_control` 单点实现。
- **session 状态机**：`tool`/`suspend` → `pause`；重复 `finalize` 幂等；finalize 后仅
  `running` + 更新 epoch 可复活；缺失 epoch 不判 stale；TTL 用调用方 receipt 时钟。
- **tokenizer**：`TokenizerPort` 是已加载 tokenizer 的抽象（`model_path`/`transformers` 加载在 p17）；
  kwargs 决策（`tokenize`/`return_dict`/`continue_final_message`/`reasoning_effort`/`thinking`/
  reserved key 过滤）逐项保留；DSV4 vLLM/SGLang 手写 marker 文案逐字保留。
  **已知限制**：`serde_json::Map` 默认按 key 排序，消息对象键序在进入端口前被规范化；
  真实渲染器在 p17 接收同一规范化值。
- **block offset**：`attach_block_offsets` 的 `block_size` 改为显式参数（Python 从
  `ConductorApiClient.coordinator_config` 读取），配置注入归 p17；其余流程（重建 edits、
  session 目标覆写、server-only 坐标回写）保持。
- **precision sample**：唯一的“赢家”由共享表保证；Rust 以单写者 `&mut self` 表达 Python 的
  `asyncio.Lock`，8 次同窗口 claim 恰 1 次成功。
- **standalone id**：`crc32` 与 zlib 对齐；`0x4000_0000 | (crc & 0x3FFF_FFFF)`；
  endpoint 组按 `(ip, int(port))` 排序，输入顺序不影响 id。

## 4. 夹具与门禁

- `fixtures/p11/request_id_golden.json` 由 `scripts/gen_p11_request_id_golden.py` 以冻结 Python
  `motor/coordinator/register.py`（自 `bed3374c` 起未改动）生成 6 例；`fixtures/manifests/p11.json`
  登记 `git_commit/cmd/provenance/sha256`，`fixtures/MANIFEST.json` 追加分片。
- host：`cargo test -p motor-coordinator-domain` = lib 70（含 `context_budget` 6）+ domain 69 +
  request_manager 5 + tokenizer_manager 5 + precision_sample 3；`cargo test -p motor-conformance
  --test workload_calc --test agent_hint_states --test request_id_golden` = 5+8+3；clippy/fmt/header rc0。
- linux-gate：`bash workflow/linux-gate.sh --exec scripts/rust_ci.sh` rc0
  （`out/p11b-linux-gate-rust-ci.attempt2.log`，source_head `3371b228`，45 test targets，
  wheel 322 members）；6 个具名 target 逐个 rc0（`out/p11b-named-tests.attempt2.log`）。
- 夹具：`record.py --check` 57 条/6 分片 0 missing/0 drift；
  `check_manifest_append_only.py --at 4775a408 --path fixtures/manifests/p11.json` rc0（appended 1）。
- DAG：七档 rc0（`out/p11b-deps-dag.log`）；`resolution-audit --current-phase p11` rc1 仅 p8/p9。
- `out/not-proven-p11.json` = `{phase:"p11", items:[]}`，`write_not_proven.sh --phase p11 --check` rc0。

## 5. 未完成项（不在本批）

- phase 级回滚演练（批 1+批 2 逆序 revert、member/lock 消失、上游测试 rc0）与 `out/gate-p11.json`：
  等 p4 解锁、p8 交付 `motor-controller` 后随 p11 收尾执行（与批 1 stage 7 合并）。
- `TokenizerPort` / `ImageDimensionProbe` / conductor 注册 / role-SHM 的实现在 p17。

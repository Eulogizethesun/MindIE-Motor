# 长跑会话入口（本轮：Rust 版 unified P/D handoff 派发）

## 用户裁决（最高优先级）

- **本地仓库：禁止 `git push`、禁止开 MR、禁止改 remote、不要等 CI。** 本地 commit 可以。
- 权威执行面：`bash workflow/linux-gate.sh <cargo 参数>` / `--exec <脚本>`。Windows 本机不跑
  `cargo test --workspace`，不要修、不要写 blocked。
- **不要修改 `PLAN.md` 的 roadmap**（门禁跑 `scripts/check_plan_roadmap_sync.sh`）。
- **禁止访问 198.241.5.2**：真机验证由操作者做，本轮全部用进程级假引擎。

## 现状（已核对）

- Rust infer 已实现 hybrid 混部与 Trigger 派发（`concurrent_engine_sync`），
  `dispatch_trigger` 在 `crates/motor-coordinator-api/src/infer/service.rs`。
- **标准 vLLM handoff（`prefill_handoff_decode`，MooncakeConnectorV1 等）没有实现**：
  `dispatch_unified` 的 `TriggerCluster::Handoff` 分支直接返回
  `501 "unified P/D handoff dispatch is not implemented by the Rust inference role yet"`。
- 流式同样不可用：`try_streaming` 里 `RouterClass::UnifiedPd => None`，退回 JSON 路径后仍走 501。
- 底层协议函数已就绪，不要重写：
  `crates/motor-router/src/adapters/pd_protocol.rs` 里的
  `build_prefill_request`（自动 `max_tokens/min_tokens=1` + `do_remote_decode=true`）、
  `parse_prefill_response`（校验并取出 `kv_transfer_params`）、
  `build_decode_request`（把 ticket 注入 decode 请求）。
- Python 参考：`git show origin/master:motor/coordinator/router/strategies/unified_pd.py`
  （handoff 批量执行在约 2170–2300 行）。

## 本轮目标（唯一）

实现并验证 **vLLM 原生 handoff** 的派发，范围限定为原生请求透传：

1. 非流式：选 P → 发预填充腿（用 `build_prefill_request`）→ 解析 `kv_transfer_params`
   （用 `parse_prefill_response`）→ 选 D → 带 ticket 发 decode（用 `build_decode_request`）→
   把 D 的响应回给客户端；completion→chat 适配、token-id 裁剪与现有非 PD 路径保持一致。
2. 流式：P 腿仍然非流式拿 ticket；D 腿的 SSE 逐帧中继，复用现有 `SseTransformReader` /
   `strip_stream_chunk_bytes_for_client`，首 chunk 前错误仍走 JSON 错误矩阵。
3. 只改 `TriggerCluster::Handoff` 分支；`Trigger` 与 `PdHybrid` 行为不变，混合集群仍 503。
4. 错误处理沿用 `EngineProtocolError` 的文案；HTTP 状态码按 Python 参考对齐，不要自创。
5. **不做** Render、token-only、重试、请求账本、熔断、资源释放、跨请求会话；
   这些明确不在本轮范围，不要扩大改动。

## 验收（driver 每轮执行）

```bash
bash workflow/integration-gate.sh
```

本轮新增第 7 条谓词：

7. `bash scripts/integration_smoke.sh --pd-handoff` 通过，打印 `SMOKE_PD_HANDOFF=ok`。

### 场景 E（`--pd-handoff`）的确定性要求

环境同 A/B/C/D：无 docker / NPU / vLLM，两个假引擎进程 + 真 coordinator。

- 假 P 引擎：收到请求时断言 `max_tokens == 1`、`min_tokens == 1`、
  `kv_transfer_params.do_remote_decode == true`；返回
  `kv_transfer_params`（含 `do_remote_prefill: true` 与一个可识别的 ticket 字段）。
- 假 D 引擎：收到请求时断言带 `kv_transfer_params` 且值来自 P 的 ticket；返回正常
  completion（非流式）或 SSE（流式，≥5 个 `data:` chunk + `[DONE]`）。
- 注册两个实例：prefill / decode，engine `vllm`，`dispatch_capabilities`
  带 `prefill_handoff_decode`，经现有注册接口进 coordinator。
- 断言：
  1. 非流式 `POST /v1/chat/completions` 返回 200，content 来自 D；
  2. 流式同请求返回 `200 text/event-stream`，逐 chunk 到达且以 `[DONE]` 结束；
  3. P、D 各被调用一次，D 收到的 ticket 与 P 返回的一致；
  4. 501 不再出现。
- 失败时打印 coordinator 与两个假引擎的日志尾部，脚本自清理。
- **不允许为了让测试通过而放宽断言或跳过 P/D 任一腿。**

## 每轮工作方式

1. 读 `PROGRESS.md` 末尾，确认当前轮次与已改文件。
2. 跑 `bash workflow/integration-gate.sh`，找**第一个**失败谓词。
3. 只修该谓词：先写/跑对应单测或场景，再跑整门。
4. 门禁全绿即停（收敛）；在 `PROGRESS.md` 追加本轮记录（改了哪些文件、证据、遗留）。

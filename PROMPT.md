# 长跑会话入口（本轮：PD 路径接入负载均衡链路）

## 用户裁决（最高优先级）

- **本地仓库：禁止 `git push`、禁止开 MR、禁止改 remote、不要等 CI。** 本地 commit 可以。
- 权威执行面：`bash workflow/linux-gate.sh <cargo 参数>` / `--exec <脚本>`。Windows 本机不跑
  `cargo test --workspace`，不要修、不要写 blocked。
- **不要修改 `PLAN.md` 的 roadmap**（门禁跑 `scripts/check_plan_roadmap_sync.sh`）。
- **禁止访问 198.241.5.2**：真机验证由操作者做，本轮全部用进程级假引擎。

## 现状（已核对，上一轮已交付）

上一轮已完成 hybrid 路径的负载均衡链路（全部在工作区，未提交）：

- daemon 调度器发布 workload SHM / kv usage SHM，infer 挂载并本地选路
  （`crates/motor-coordinator-api/src/infer/scheduler_port.rs`）；
- `dispatch_hybrid` / `dispatch_hybrid_streaming` 走 `scheduler.allocate_with_token_ids`
  + `release` + `report_circuit_breaker` + `max_retry` 重试；
- 端点评分、KV usage 惩罚、workload 账本、P 侧亲和（引擎 `/tokenize` + conductor）、
  熔断/重试都已在 hybrid 路径验证（场景 G/H）。

**本轮要补的缺口**：PD 派发路径仍是旧逻辑：

- `service.rs::prefill_leg`（约 709 行）：`view.pick_instance(PDRole::Prefill)` +
  `pick_endpoint(instance)`，没有亲和、端点评分、账本、熔断上报、重试；
- `service.rs::decode_leg`（约 787 行）：同样用旧 `pick_instance`/`pick_endpoint`，
  没有 D 侧 KV 惩罚、账本、熔断、重试；
- `service.rs::dispatch_trigger`（约 862 行起）：decode 选择仍是旧 `pick_instance` +
  `pick_endpoint`；
- `dispatch_handoff` / `dispatch_handoff_streaming` 两腿都没有 workload 提交/释放与
  失败重试。

## 本轮目标（唯一）：把 PD 派发路径接入同一套负载均衡链路

1. **`prefill_leg`（handoff）**：改用 worker-local allocation（role = Prefill）：
   - 走配置的 prefill policy（含 `kv_cache_affinity`，用引擎 `/tokenize` 取 token ids +
     conductor 查询；无 conductor/失败时回落 load_balance）；
   - 派发前提交 workload 账本，响应后释放（P 腿完成即释放）；
   - 失败/5xx/传输错误上报熔断，并在 `exception_config.max_retry` 内排除已试
     `(instance, endpoint)` 重试（重试需要重新拿 ticket）。
2. **`decode_leg`（handoff）**：改用 allocation（role = Decode）：
   - load_balance + KV usage 惩罚 + 端点评分 + blocked 过滤；
   - 提交/释放账本（非流式在响应完成后释放；流式在流结束/写入失败/客户端断开时释放，
     与其他路径一致不得泄漏）；
   - 失败上报熔断 + 重试（重试时沿用同一 prefill ticket 重发 decode 请求）。
3. **`dispatch_handoff_streaming`**：P 腿同步拿 ticket（含上述亲和/账本/重试/熔断），
   D 腿流式中继期间保持 decode allocation，流结束或客户端断开时释放；首 chunk 前错误仍
   走 JSON 错误矩阵。
4. **`dispatch_trigger`**：decode 选择改用 allocation（role = Decode，KV 惩罚 + 端点评分 +
   账本 + 熔断 + 重试）；trigger 流程不变（metaserver 回调、TriggerRegistry）。
5. 不改 `select_router_class` / `trigger_cluster` / hybrid 路径的行为；不扩大范围
   （不做 Render/token-only、session affinity、precision、conductor 服务本身、PLAN 改动）。

## 验收（driver 每轮执行）

```bash
bash workflow/integration-gate.sh
```

现有 1–8 谓词必须继续绿；本轮新增第 9 条：

9. `bash scripts/integration_smoke.sh --pd-lb-policy` 通过，打印 `SMOKE_PD_LB_POLICY=ok`。
   环境同 A–H（无 docker/NPU/vLLM，真 coordinator daemon + 假引擎 + 假 conductor）：

   - **handoff P 腿亲和**：1 个 prefill 实例（双 endpoint，`enable_multi_endpoints=true`）
     或 2 个 prefill 实例，配 `prefill_scheduler_type=kv_cache_affinity` + 假 conductor
     （对某 endpoint 报高匹配）→ 非流式与流式请求的 P 腿命中高匹配端点；
   - **handoff D 腿 KV 惩罚**：2 个 decode 端点上报不同 kv usage → D 腿避开高使用率端点，
     且请求 200；
   - **账本**：非流式与流式各跑若干请求后，P、D 两腿的 `infer allocate` 与
     `infer release` 计数一致且基线回到 0；
   - **重试/熔断**：P 或 D 一个端点注入 500，客户端请求仍 200（换端点重试成功），
     达到阈值后坏端点不再被调用；
   - **trigger 路径**：若在场景中注册 `concurrent_engine_sync` 能力实例，同样验证
     decode 走 allocate（KV 惩罚/账本/熔断）；至少验证触发路径仍可用且不回归。
   - 失败时打印 daemon 与引擎日志尾部，脚本自清理。

另：`cargo fmt --check` 干净；门禁 10/10 全绿（含 `plan/roadmap sync`）。

## 每轮工作方式

1. 读 `PROGRESS.md` 末尾，确认当前轮次与已改文件。
2. 跑 `bash workflow/integration-gate.sh`，找**第一个**失败谓词。
3. 只修该谓词：先写/跑对应单测或场景，再跑整门。
4. 门禁全绿即停（收敛）；在 `PROGRESS.md` 追加本轮记录（改了哪些文件、证据、遗留）。

# 长跑会话入口（每轮由 rb-longrun 调起）

## 用户裁决（优先级最高）

- **本地仓库：禁止 `git push`、禁止开 MR、禁止改 remote、不要等 CI。**
- 权威执行面：`bash workflow/linux-gate.sh <cargo 参数…>` / `--exec <脚本>`。Windows 本机
  `cargo test --workspace` 必红（POSIX shm），不要修、不要写 blocked。
- **不要修改 `PLAN.md` 与 roadmap**（门禁跑 `scripts/check_plan_roadmap_sync.sh`）。
- **禁止访问 198.241.5.2**：真机验收由操作者做。

## 已完成的前置（不要重做）

- `19c22e9a`：mgmt 进程内真实调度器；node manager 自拉并监督 vLLM。
- `569f6a22`：controller 自动注册（装配提升 → start_cmd → 推 coordinator）。
- 真机（910C）已验证：union 单实例、非流式、零手工步骤可服务；非流式基准已采集。

## 本轮目标（唯一）：实现 SSE 流式，并保证非流式不回归

**现状（已实测）**：经 Rust coordinator `POST /v1/chat/completions` 带 `"stream": true`
返回 `500 {"detail":"invalid json response: expected value at line 1 column 1"}`——它把引擎的
SSE 当完整 JSON 解析。直连引擎同样请求可正常流式。

**根因位置**：

- `crates/motor-coordinator-api/src/http.rs`：`Response` 只有固定 `content-length` + 整块 body，
  没有分块写出的响应形态；
- `crates/motor-rt/src/http.rs`：客户端读取只返回完整 body，没有“边读边转发”的入口；
- `crates/motor-coordinator-api/src/infer/service.rs`：文档与实现都是 non-streaming，
  响应按 JSON 解析（`strip_nonstream_response_body_for_client` 等）。

**要交付的行为**：

1. 服务端支持流式响应：可发送 `content-type: text/event-stream`、不写 `content-length`
   （用 `Transfer-Encoding: chunked` 或 `connection: close` 二选一，按现有连接模型实现），
   每收到一个上游 chunk 立即写出并 flush，不得攒完再发。
2. 客户端（上游调用）支持增量读取：返回状态/头 + 可迭代的 body 流，供中继使用。
3. infer：请求体 `stream` 为 true 时——
   - 转发到引擎端点时保留 `stream: true`；
   - 向下游回 `200` + `text/event-stream`，逐 chunk 透传（含 `data: [DONE]`），每 chunk flush；
   - 客户端断开时尽快停止上游读取并释放连接（尽力而为，不要求取消引擎计算）；
   - **首个 chunk 之前**的上游错误仍按现有 JSON 错误矩阵返回（不得先发 200 再改）；
   - `stream` 为 false / 缺省时行为与现在**逐字节一致**（非流式回归）。
4. 范围：只做 union/非 PD 单端点流式。`pd_protocol` 现有的 prefill `stream=false` 语义不要动；
   PD 分离本轮不做。

## 验收（driver 每轮执行）

```bash
bash workflow/integration-gate.sh
```

谓词（在原有基础上新增第 5 条）：

1. Linux 门禁机 `cargo test --workspace --locked` 全绿；
2. release 构建 coordinator/node-manager/scheduler；
3. `bash scripts/integration_smoke.sh`（A/B）通过；
4. `bash scripts/integration_smoke.sh --controller` 通过（`SMOKE_CONTROLLER=ok`）；
5. **新增** `bash scripts/integration_smoke.sh --streaming` 通过（`SMOKE_STREAMING=ok`）；
6. `scripts/check_plan_roadmap_sync.sh` 通过。

### 场景 D（`--streaming`）的硬性要求

- 环境同 A/B/C：无 docker/NPU/vLLM；引擎桩改为 SSE 模式：
  - 收到 `stream: true` 时返回 `200 text/event-stream`，依次写 N（≥5）个
    `data: {"choices":[{"delta":{"content":"<片段>"}}]}`，每个之间 sleep ~200 ms，最后 `data: [DONE]`；
  - 收到 `stream: false` 时返回普通完整 JSON（供回归断言）。
- 启动真 coordinator daemon（无 fake scheduler），按场景 A 的方式注册引擎桩。
- 断言：
  1. 客户端 `stream: true` 收到 200、`content-type: text/event-stream`；
  2. **首 chunk 到达时间明显早于总时长**（例如首 chunk ≤ 1 s，总时长 ≥ 1 s），证明不是攒完再发；
  3. 拼接后的 content 等于桩件预期文本，且以 `[DONE]` 结束；
  4. 同一引擎桩的 `stream: false` 请求仍返回完整 JSON（非流式回归）；
  5. 打印 `SMOKE_STREAMING=ok`。
- 失败时打印 coordinator 与引擎桩日志尾部；脚本自清理。

## 每轮工作方式

1. 轮首读 `PROGRESS.md` 的 **Mission 3** 段，确认当前 stage；
2. 跑 `bash workflow/integration-gate.sh`，找第一个失败谓词；
3. 最小改动让其转绿；先跑对应单测/场景，再跑整门禁；
4. 更新 `PROGRESS.md`：done 写证据（命令 + 结果或 `文件:行`），下一项 `in-progress`，写 `Next`，
   更新 `Updated` 与轮次日志；
5. done 的唯一依据是门禁谓词通过；不许用“测试里先睡够再断言”之类自欺断言。

## 记录与风格

- 证据优先；不改 Python 参考语义（`550ed3e0`）；不新增无关依赖；文档短句；不动 PLAN/roadmap；
- 门禁机 SSH/环境故障：重试一次并记录，不当代码失败。

# p17 api_surface 夹具：只读历史分片而非期望源

- 决策 id: r81-p17-api-surface-historical
- 日期: 2026-11-17
- 触发: 第 78 轮 plan-audit R78-2 / §p17 细节要求 `api_surface` 的期望**只**来自 p1 冻结的
  `fixtures/http/routes-expected.json`（25 条路由），`fixtures/p17/api_surface.json` 不得作为第二期望源。

## 事实

- `fixtures/p17/api_surface.json` 由 p17 批 A 提交 `e8c06400` 引入，并在
  `fixtures/manifests/p17.json` 以 `p17/api-surface` 条目登记（`kind=route-golden`）。
- A12.1 的 append-only 机检（`scripts/check_manifest_append_only.py`）对**已提交分片的首次版本**
  逐条比较：删除 `corpus[0]` 或让 `min_corpus.route-golden` 消失都会被拒绝
  （第 81 轮 linux-gate 实跑：`corpus[0] (p17/api-surface) was rewritten; committed shards are
  append-only`、`min_corpus key 'route-golden' disappeared`）。
- 该文件已被本轮的 Rust `tests/api_surface.rs` 与 Python 契约测试**停止消费**：两者都改为读取
  p1 的 `fixtures/http/routes-expected.json`。

## 决策

1. `fixtures/p17/api_surface.json` **保留为不可变历史分片**（append-only 约束优先），但它**不是期望源**：
   工作树中没有任何门禁或测试读取它来确定期望值；`fixtures/p17/register_cli.json` 是 p17 新增的
   `cli-golden` 条目，按纯追加登记。
2. 验收期望的唯一来源是 p1 的 `fixtures/http/routes-expected.json`（25 条）：
   `cargo test -p motor-coordinator-api --test api_surface` 用并集相等 + 分区不变式断言；
   `tests/contract/coordinator/{obs,mgmt}/` 用子集/并集断言。
3. 若将来需要删除该历史分片，必须由方案审视给出显式的 append-only 例外（本决策不授权删除）。

## 影响

- `fixtures/manifests/p17.json` = `e8c06400` 的 `p17/api-surface` 条目（原样） + 追加的
  `p17/register-cli` 条目；`min_corpus = {route-golden: 1, cli-golden: 1}`。
- 不新增第二个期望源；不改动 p1 分片。

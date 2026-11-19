# p2 golden generator decision

- id: `p2-golden-generator`
- scope: `fixtures/p2/golden.json`（A12 golden 分片）
- status: decided
- decided_at: 2026-11-16

## 背景

`fixtures/p2/golden.json` 是 `motor-types` / `motor-protocol` 的字节级期望值，
逐键来自冻结 Python 参考树（`python-reference^{commit}` =
`bed3374ca0bd41b06dba99381a52d90cb5b7c62e`）。第 16 轮 fix-up 把该文件从
`crates/motor-conformance/tests/data/p2_golden.json` 迁入 `fixtures/`，但当时没有把
一次性生成脚本入库（`workflow/improve/.../iter-15` 只在会话日志里留了过程）。

A12.1（第 19 轮）要求 golden 分片带机读 `git_commit` / `cmd`，生成器必须被 git 跟踪；
若无法重跑，允许登记可 `git cat-file` 解析的 decision 并在 `cmd` 给出复现步骤。本文件即该 decision。

## 复现步骤（作者执行面：Linux 门禁机 venv 3.11.18）

1. 在干净 worktree 检出参考树：

   ```bash
   git worktree add /tmp/p2-ref bed3374ca0bd41b06dba99381a52d90cb5b7c62e
   ```

2. 用参考树的 Python 包生成逐键期望值，输出 JSON 到 stdout（键集见下），
   再把 stdout 覆盖 `fixtures/p2/golden.json`。参考实现路径：
   - DTO：`motor/common/...` 下的 pydantic / msgspec 模型（`model_dump_json` 逐字节）；
   - 消息帧：`motor/coordinator` 的 msgpack 编码器（`msgspec`，字段顺序与 null 保留）；
   - `/query`：`motor/coordinator` 的 msgpack 请求/响应；
   - HTTP 错误体：`motor` 的两种错误响应构造器；
   - 图头：Pillow 之外的 `IHDR` / `SOF` 解析路径；
   - 枚举/常量/topic：参考模块的常量表。

3. 允许的流式/时间戳字段：`RequestInfo.__init__` 注入时间戳，因此 golden 只登记
   字段集与必填性（`required_fields` / `wire_fields`），不做逐字节比较。

4. 校验：`python -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json`
   必须 0 missing / 0 drift；`cargo test -p motor-types -p motor-protocol -p motor-conformance --locked` 全绿。

## 键清单（`fixtures/p2/golden.json`）

`request_small`、`response_null`、`response_error`、`response_data`、
`request_zero_copy`、`conductor_query`、`conductor_query_tenant`、
`http_detail_body`、`http_error_body`、`required_fields`、`wire_fields`、`enums`、
`constants`、`topics`、`dispatch`、`image`、`metric`、`json_samples`。

## 为什么没有可重跑脚本

生成过程依赖参考树的 Python 运行时依赖（pydantic/msgspec）与门禁机 venv；把它写成
仓内脚本会引入对 Python 运行时实现的第二次实现（A12.6 禁止用被测实现生成期望值之外的
旁路逻辑），且该文件自 `a6a89508` 起冻结、后续 phase 只读。此 decision 给出逐步复现路径，
满足 A12 的 "decision + cmd 复现步骤" 例外。

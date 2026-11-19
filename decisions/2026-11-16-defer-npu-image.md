# 2026-11-16 用户裁决：NPU / k8s / 镜像执行层能力延后（deferred）

- decision_id: `decisions/2026-11-16-defer-npu-image.md`
- decided_at: `2026-11-16T00:00:00Z`
- owner: `operator`
- 适用 phase: `p7`、`p9`、`p10`、`p21`、`p22`（按 PLAN A34.3f 逐条登记）
- 方案锚点: PLAN A-09（第 28 轮改写）、A33（枚举边界）、A34.3f、A34.10

## 1. 用户裁决原文（2026-11-16，第二份裁决）

> NPU / k8s 硬件门与镜像内真机断言由用户裁决延后：**不阻塞 DONE、不阻塞 p21 PASS、不阻塞 p22**。
> 但必须完整登记为 `status=deferred`（`closeable_by=local` 或 `hardware`，五字段齐全），
> **不得**折算为 PASS / `done` / 「已迁移 / 已 cutover」，也不得吸收 `FAIL` / `RESTORATION_FAILED`。
> 上生产前必须清零 deferred：`bash scripts/write_not_proven.sh --check --require-zero-deferred`
> （投放门禁；`DONE` 不调用它，**DONE ≠ 生产就绪**）。

## 2. 授权延后的能力集合（精确）

以下执行层能力在本地仓库与 linux-gate 上不可得，允许以 `deferred` 登记：

| 能力 | 精确缺失项（`missing[]`） | 典型 phase | 合法 `closeable_by` |
|---|---|---|---|
| Ascend NPU 设备侧采样 / AI Cube | `npu-smi` | p7（virtual inference）、p21 | `local` |
| k8s 集群 watch / 真故障注入 | `k8s-apiserver`、`kubernetes` | p9、p10、p21 | `local` 或 `hardware`（带 `hardware_case_id`） |
| Yuanrong 集群与 `dscli` | `dscli`、`yuanrong-cluster` | p7、p21 | `local` |
| 容器运行时 / 镜像内断言 | `docker` | p22（image 组） | `local` |
| 真机吞吐 | 无（由 `hardware_case_id=real-device-throughput` 标识） | p21 | `hardware` |

## 3. 五字段契约（每条 deferred 必须齐全）

```json
{
  "decision_id": "<commit>:decisions/2026-11-16-defer-npu-image.md",
  "decided_at": "2026-11-16T00:00:00Z",
  "probe_artifact": "artifact:out/<缺失探测日志>@sha256:<64hex>",
  "rerun_predicate": "<机器/环境> → <具体命令> → <期望产物>",
  "owner": "<phase id>"
}
```

- `decision_id` 必须以本文件为后缀且可被 `git cat-file -e <commit>:decisions/2026-11-16-defer-npu-image.md` 解析。
- `probe_artifact` 必须是**证明缺失**的真实探测输出（`command -v` / 设备探测日志），
  **不得**复用该 phase 的功能验收日志（同一 `sha256` 即拒绝）。
- `rerun_predicate` 必须给出机器/环境、具体命令与期望产物；只写「等硬件可用」视为无效。
- `deferred` 与 `waived` 互斥；`FAIL` / `RESTORATION_FAILED` 一律不可延后。

## 4. 边界

- 本裁决**不改变**最终目标句、Acceptance 完成定义、Wave、phase 集合与依赖拓扑。
- 本裁决**不新增** p21 硬件门的 case 枚举（A33 末段）：执行层能力缺失走 A34.3f，
  只有 6 个硬件 smoke case 与真机吞吐可使用 `deferred`。
- 所有 `deferred` 条目必须同时出现在 `out/not-proven.json` 的 `counts.deferred` 与
  `out/run-terminal.json.deferred_not_proven[]`，`reason` 必须含固定句：
  **「非生产就绪；deferred/waived 清零前不得上生产」**。

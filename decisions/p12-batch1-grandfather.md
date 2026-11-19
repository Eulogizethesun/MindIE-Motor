# p12 批 1 grandfather 决策

- 日期：2026-11-16（iteration 48）
- 适用规则：PLAN §A9(c) 第 45 轮生效边界 / R45-6 / 第 48 轮 R48-11
- 决策者：长跑会话（无人值守，依据 PLAN §A9(c) 与第 48 轮 plan-audit 裁决 `keep`）

## 范围

p12 批 1 的下列提交在 A9(c) 第 45 轮生效边界（`726561b3`）之前已提交，且当时没有 `out/gate-p12.json`：

| 提交 | 内容 | 说明 |
|---|---|---|
| `f40fe9eb` | `[feat] p12 批 1：ZMQ 绑定 / 连接生命周期 / workload-SHM 绑定` | 23 文件；批 1 实现与具名 target |
| `e8c761d6` | `[fix-up] p12 批 1：check_frozen_refs digest 标记跨平台归一` | scripts-only fix-up |
| `726561b3` | `[fix-up] 第 42 轮 plan-audit：PLAN/roadmap 修订落盘与门禁机检补强` | 规则生效提交本身，非 p12 交付 |

## 偏离范围

- 偏离项：批 1 交付时**没有** `out/gate-p12.json`（无 phase gate 记录）。
- 不偏离：代码、夹具、冻结参考、feature 登记、批级回滚演练均按当时 PLAN/roadmap 完成并留有日志。
- 批 1 的 gate 证据在 p12 收尾时**一次记录**（30 项基础集合），不再为批 1 单独记录。

## 不回归理由

1. 规则（A9(c) 第 45 轮）明确把"生效边界之前已提交的 p12 批 1"列为 grandfather，不回退。
2. 批 1 的契约与门禁本身可复跑：`scripts/p12_gate.sh` 已入库，批 1 段回滚日志与 interop 证据按第 48 轮
   R48-11 以规范名在 linux-gate 重跑（`[evidence]` 提交通道入库）。
3. 不删除、不改写批 1 代码；批 2 在其之上增量交付。

## 相关

- `PLAN.md` §A9(c)「生效边界（第 45 轮）」
- `PLAN.md` §p12 细节「批 2 开工前置」
- `workflow/plan-audit/1794838705/decision.md`（第 48 轮 REVISE）

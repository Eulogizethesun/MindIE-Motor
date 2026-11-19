# p4 — 第 21 轮 resolution deadline 数据修正

依据 `PLAN.md` A2（第 21 轮）「同提交数据修正」段与注册期可行性不变量
`phase(resolve_by_phase) >= phase([packages].<to>.phase)`。本记录给出 old/new/理由。

| # | from → to | old | new | 理由 |
|---|---|---|---|---|
| 1 | motor-api-client → motor-controller | p4（本轮初改为 p8） | **p9** | 目标 crate 由 p8 交付；k8s feature 与其验收在 p9。deadline 必须 ≥ p8；plan 指定 p9。 |
| 2 | motor-coordinator-domain → motor-scheduler | p11 | **p12** | 目标 `motor-scheduler` 由 p12 交付。 |
| 3 | motor-router → motor-scheduler | p11 | **p12** | 同上。 |
| 4 | motor-router → motor-coordinator-api | p14 | **p17** | 目标 `motor-coordinator-api` 由 p17 交付。 |
| 5 | motor-coordinator-domain → motor-router | p11 | **p14** | 目标 `motor-router` 由 p14 交付。 |

同步改写各条 `resolution` 文本的首段（只改 phase 前缀，语义不变）。修正后
`check_deps_dag.sh --stage resolution-audit --current-phase p4` 仍绿，且
`--current-phase p8/p11/p12/p14/p17` 的 deadline 不再早于目标交付。

另：第 21 轮 PLAN 把 A2 边清单改为跨行 bullet（续行不以 `- ` 开头），
`check_deps_dag.sh --stage plan-edges` 的解析器只读 bullet 首行，导致所有
crate 被误报“未声明”。本 fix-up 让解析器把续行拼回当前 bullet（不改变任何
契约），并补上 A2 注册期可行性不变量的机检（字段校验阶段无条件执行）。

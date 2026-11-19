# p19 closing (c) 与 `motor-coordinator-api` 的跨 phase 顺序约束

- 轮次：iteration 70（2026-11-17）
- 状态：记录，等待 plan-audit 裁决；**不修改 PLAN / roadmap**

## 事实

`capabilities/deps-allowlist.toml` 有两条 resolution 承诺的 `resolve_by_phase = "p17"`：

| from | to | owner |
|---|---|---|
| `motor-coordinator-domain` | `motor-coordinator-api` | `motor-coordinator-api` |
| `motor-router` | `motor-coordinator-api` | `motor-router` |

`scripts/check_deps_dag.sh --stage resolution-audit --current-phase p19` 会检查所有
`resolve_by_phase <= p19` 的承诺。p17 尚未开工（`motor-coordinator-api` 不是 workspace
member），因此该命令在 p19 上失败：

```
[FAIL] resolution-audit: motor-coordinator-domain -> motor-coordinator-api is due at p17 (<= p19) but 'motor-coordinator-api' is not a workspace member
[FAIL] resolution-audit: motor-router -> motor-coordinator-api is due at p17 (<= p19) but 'motor-coordinator-api' is not a workspace member
```

PLAN §p19 细节 的 closing (c) 明确要求
`bash scripts/check_deps_dag.sh --stage resolution-audit --current-phase p19`，
而 roadmap 的 p19 Depends 只有 `p3 p4`（W5），p17 在 W8。两者叠加产生"p19 gate 必须等
p17 交付"的隐式依赖，方案的依赖边没有表达它。

## 影响

- 不影响 p19 批 1 的代码交付：9 模板 generator + port_conflict + config_tool 都可以在 p17 之前完成与验证。
- 只影响 p19 的 gate 收口与 `out/gate-p19.json` 记录：closing (c) 在 p17 交付前不可能 rc0。

## 处置（未越权）

1. 沿用 p11-c1 的先例，登记 `out/not-proven-p19.json` 的 `p19-c1`：
   `closeable_by=phase`、`close_by_phase=p19`、`owner=motor-coordinator-api`、`status=open`，
   evidence 写明"p17 交付后重跑 resolution-audit"。
2. 不新增 p19→p17 依赖边、不改 gate 命令、不把 resolution-audit 改成软失败（避免绕过门禁）。
3. 建议由 plan-audit 在下一轮裁决其一：
   - (a) 承认隐式依赖，把 p19/p20 的收口排序改为"p17 交付后"（或显式补依赖边）；
   - (b) 为 `resolve_by_phase=p17` 的条目在 p18/p19/p20 上提供"owner 未交付时 deferred"的机械例外；
   - (c) 调整 resolution 条目本身的到期 phase。
4. 在裁决落地前，p19 保持 `in_progress`；完成其余模板后继续推进代码面，不记录 gate。

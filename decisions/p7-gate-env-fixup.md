# p7 gate env-evidence fix-up 不计入 phase 提交集合

- decision: `decisions/p7-gate-env-fixup.md`
- date: 2026-11-16
- 适用: p7 gate 重记（第 35 轮 plan-audit AM-20(ii)）

## 事实

- `12c0a954` 只向 `scripts/p7_gate.sh` 增加一行 `P7_ENV ...` 输出，使
  `record_phase_gate.sh --env-evidence` 的「声明即必须可解析」可机检；
  不改产品代码、不改测试、不改门禁断言。
- 该提交在 p7 门禁树中先于证据快照（`source_head=12c0a954`），
  gate-p7 的 `commits[]` 仍为 p7 的四个交付/修复提交：
  `485c7967`、`82387988`、`59285cfa`、`04d147cf`。

## 裁决

按 `decisions/p8-gate-rollback.md` 的同一先例（gate-script fix-up 不计入 revert 段），
`12c0a954` **不进入** `out/gate-p7.json.commits[]` 与 `rollback_*`，
只作为证据提交出现在 `source_head`。这样回滚谓词仍覆盖 p7 的全部产品与打包变更，
而证据记录不会因为一行可观测输出而虚增回滚段。

## 影响

- `p7` 状态保持 `done`（deferred 不计 open）。
- `out/not-proven-p7.json` 的 `p7-b1`/`p7-b2` 为 `status=deferred, closeable_by=local`，
  `p7-b3` 为 `never`；`deferred_not_proven` 计数 = 2。

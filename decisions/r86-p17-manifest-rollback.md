# R86 p17 回滚冲突：MANIFEST 分片确定性解析

decision_id: R86-P17-MANIFEST-ROLLBACK
owner: p17 gate-script-only fix-up（R65-1）

## 背景

p17 回滚（`--segment`/`--main`）在 synthetic worktree 中真实 revert
`0438f5b2`/`e168f15c`/`e8c06400`。这些提交同时增删 `fixtures/manifests/p17.json`
并改写 `fixtures/MANIFEST.json`；R86 的 LF 修复（`e958967a`）又改写了同一
MANIFEST 中的 p17 分片 sha。因此 revert 出现两类冲突：

1. `scripts/p17_gate.sh`、`scripts/p17_rollback.sh` 的 modify/delete —— 既有 R52-2
   白名单按“删除侧”解析（`decision=r81-p17-gate-script-only`）。
2. `fixtures/MANIFEST.json` 的内容冲突 —— 新增确定性解析：从 ours（`:2:`）版本
   继续，仅移除 p17 分片登记（`phase=p17` 或 `path=manifests/p17.json`），其余
   分片原样保留；记录 `CONFLICT_RESOLVED fixtures/MANIFEST.json
   decision=r86-p17-manifest-rollback`。

## 边界

- 解析只针对 p17 分片登记，不删除/改写其它 phase 的分片；若 `:2:`/`:3:` 都无法
  解析或 JSON 损坏，保持失败（`CONFLICT_RESOLVE_FAILED`）。
- 白名单之外的产品路径冲突仍是硬失败（`outside` 非空即不解析）。
- 该提交只改 `scripts/p17_rollback.sh` 与 `decisions/`，按 R65-1 登记为 p17
  `rollback_extra_commits[]`（`reason=gate-script-only`，`decision=<sha>:decisions/r86-p17-manifest-rollback.md`），
  **不新增回滚段**、不进 `commits[]`。
- 回滚段主谓词的 `P17_ROLLBACK_MAIN=0` 仍要求 `surface_absent` + `cargo check` +
  上游 crate 测试 + python 四角色行全部通过；解析本身不改变这些断言。

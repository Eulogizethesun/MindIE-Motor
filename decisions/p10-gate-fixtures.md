# p10 gate 的 fixture 机检 fix-up（gate-script-only）

- 日期：2026-11-16（iteration 41）
- 相关 phase：p10
- 相关提交：`scripts/p10_gate.sh` 的 fixtures 步骤（本 fix-up 提交）

## 背景

PLAN §p10 细节的第 (4) 条要求：当 phase 新增 golden/manifest 时，门禁必须跑

```bash
python -I tools/parity/record.py --check --manifest fixtures/MANIFEST.json
python -I scripts/check_manifest_append_only.py --at <p10-baseline> --path fixtures/manifests/p10.json
```

p10 批 1 已新增 `fixtures/p10/strategy_matrix.json` 并在 `fixtures/manifests/p10.json` 登记；
批 2 的门禁包装此前只有 strategy-matrix 重生成检查，没有 manifest 完整性/纯追加机检。

## 变更

`scripts/p10_gate.sh` 新增 `fixtures` 步骤：

- `record.py --check`（全仓 67 条 / 11 分片，0 missing / 0 drift）；
- `check_manifest_append_only.py --at <添加 p10.json 的提交>^ --path fixtures/manifests/p10.json`
  （基线由 `git log --diff-filter=A` 在该树内求得）。

acceptance id 追加 `p10-fixtures-manifest`（§p10 细节“若新增 fixture 追加”）。

## 回滚登记理由

本 fix-up 只触及 `scripts/p10_gate.sh` 与 `decisions/`（均属 A9/R38-12 允许的
`rollback_extra_commits[]` 路径），不含 p10 生产代码或测试；因此按
`rollback_extra_commits[]` 登记，不进入 `commits[]`，也不改变两批的 revert 语义。
批级回滚仍按 `out/p10-rollback-seg{1,2}.attempt2.log` 的两段演练执行。

## 证据

- `out/r41-p10-gate.attempt4.log`：`P10_STEP_RC fixtures=0`，总 rc=0。
- `out/gate-p10.json`：`commits[]` = p10 批 1/批 2；`rollback_extra_commits[]` 含本 fix-up。

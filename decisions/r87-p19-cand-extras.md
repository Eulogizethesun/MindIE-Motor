# r87：p19 CAND 区间内的 p0 规则落盘类提交（rollback_extra_commits）

p19 的 commit-set 基线由 PLAN 钉死为 `057450008784…`（`P19_BASELINE` =
`057450008784a31c5eade505fb201d75f5f07d41` = `1704ca14^`），而 p19 交付区间的
实际历史里还夹着 9 个 **p0 的规则落盘 / harness 修复**提交。它们的标题形如
`[fix-up] 第 N 轮 plan-audit…`，不带 `pN` 归属，因此
`record_phase_gate.sh` 的 R58-2 外 phase 过滤不会跳过它们，必须显式登记为
p19 的 `rollback_extra_commits`，否则 `commit-set` 判红。

| sha | 主题 | 路径面 |
|---|---|---|
| `87494ad0` | 第 63 轮 plan-audit：PLAN A1–A11 落盘与 harness 形态标记 | `scripts/`、`decisions/`、PLAN |
| `0775e6db` | 第 63 轮 plan-audit：p0 harness 收口（evidence 读取面） | `scripts/`、PROGRESS |
| `5dad353e` | 第 63 轮 plan-audit：p0 harness 收口（p14 rollback 归属过滤） | `scripts/`、PROGRESS |
| `f6a377ac` | 第 63 轮 plan-audit：p0 harness 覆盖面扩到 phase gate 生产者 | `scripts/`、PROGRESS |
| `c63973eb` | 第 65 轮 plan-audit：R65-1/R65-2 回滚纯度执行面 | `scripts/`、`decisions/`、PLAN |
| `d1d6908c` | 第 67 轮 plan-audit 规则落地（门禁枚举与 p16 处置） | `scripts/`、`decisions/`、PLAN |
| `df2a75a5` | 第 67 轮 plan-audit 自检夹具：extra 准入按完整规则选取 | `scripts/` |
| `006ab4b9` | 第 67 轮 plan-audit：p15–p20 的 commit-set 基线回退 | `scripts/` |
| `d2172de7` | 第 73 轮 plan-audit：p19 门禁与 harness 同步 | `scripts/`、`decisions/`、roadmap |

**登记理由**：全部是规则落盘类（R58-1 封闭集：PLAN/roadmap/harness/`scripts/`/
`decisions/`/PROGRESS），不含产品路径；没有参与 p19 的交付，也不在
`scripts/p19_rollback.sh` 的 pinned revert 集合里（p19 的 drill 只 revert 10 个
交付 sha）。它们已由 p0 的 gate 覆盖；`out/gate-p19.json` 的
`rollback_extra_commits` 仅用于让 p19 的 `commit-set` 通过，不改变回滚语义。

`p19-rollback` 的主谓词仍来自 `out/p19-rollback-drill.attempt6.log`（10×
`REVERT_OK … revert_rc=0` 与 `P19_ROLLBACK_MAIN=0`），与本文件的 extra 登记
无关。

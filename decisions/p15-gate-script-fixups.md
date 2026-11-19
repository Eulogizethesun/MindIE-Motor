# p15 gate-script-only fix-ups（2026-11-17）

p15 的三个提交只改门禁/回滚脚本，不含产品路径，按 R38-12/R65-1 登记为
`rollback_extra_commits`，不进入 `commits[]`：

| sha | 内容 | 原因 |
|---|---|---|
| `4159fd95` | `scripts/p15_gate.sh` 先 `cargo clean -p motor-router` | 共享 target 缓存保留回滚树的旧 rlib（E0432） |
| `5e9fdc9f` | `scripts/p15_gate.sh` 清理 `motor-types` | 批 1 给 `PDRole` 增 `Ord/Hash`，旧 rlib 仍被复用 |
| `a46b400a` | `scripts/p15_rollback.sh` 用 `P15_HEAD_BASE` 钉住本地 HEAD | linux-gate 的 snapshot sha 不在本地仓库，record 无法解析 base |

三者均匹配 `[fix-up] p15` 的 phase-owned fix-up 类，路径限定在 `scripts/**`，
不参与产品回滚；回滚语义由 `e36a203c`、`20248513`、`0ab2c52a` 三个提交承担，
见 `decisions/p15-rollback-scope.md`。

## 第 77 轮重记新增登记

在 `commits[-1]=d9d04c6d` 之下，以下 p15-owned 脚本提交落入 CAND，按
R38-12/R65-1 一并登记为 `rollback_extra_commits`：

| sha | 内容 | 原因 |
|---|---|---|
| `7c3e1ce1` | `scripts/p15_rollback.sh` 处理 modify/delete 冲突 | 只改回滚脚本 |
| `261c9896` | `scripts/p15_rollback.sh` 冲突行携带 `decision=` 指针 | 只改回滚脚本 |
| `4da6ef80` | `scripts/p15_gate.sh` 回滚段输出 `REVERT_OK`/`revert_rc` 行 | 只改门禁脚本 |
| `271de247` | `scripts/check_plan_roadmap_sync.sh` 的 dispatch_replay 反例删除全部命中 | 只改门禁脚本（R76 契约） |
| `43aca26a` | `scripts/p15_rollback.sh` seg3 从包含 fix-up 的树回退（父树 revert 为空补丁） | 只改回滚脚本 |

（`e3d28076` 为 `[evidence]` 提交，按 evidence-only 不登记。）

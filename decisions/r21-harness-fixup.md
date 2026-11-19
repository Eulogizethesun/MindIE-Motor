# 第 21 轮 p0 harness fix-up（R21-11）落地记录

- 日期：2026-11-16
- 触发：`PLAN.md` §p0 细节「第 21 轮 fix-up（harness 欠账；fix-up 提交，不新增批次，R21-11）」，
  以及 `workflow/plan-audit/1794792309/audit-summary.md` 的 session 有序动作第 2 条。
- 性质：fix-up，不新增 p0 批次；`out/gate-p0.json.commits[]` 追加本 fix-up 提交，并按分段重做回滚演练。
- 不改：phase 集合、顺序、Wave、最终目标句、验收完成定义、测试期望值、`tests/` 断言。

## 1. R21-11 (i)–(vi)

| 项 | 落地 | 反例 |
|---|---|---|
| (i) env 证据 | `scripts/record_phase_gate.sh` 新增 `--env-evidence VAR=VALUE`（`--acceptance env:VAR=VALUE` 为等价简写），写入 gate JSON 的 `env_evidence[]`；声明即要求某条 evidence artifact 或 host `command` 逐字记录该 `VAR=VALUE`，缺失则记录无效 | `--selftest` 新增 3 例（host command 记录 / 未记录 / 格式非法） |
| (ii) meta 新鲜度 | `scripts/check_pytest_baseline.py --meta` 解析 `generated_at`，用 `git show -s --format=%ct` 取被测提交的 committer time，要求 `generated_at >= 提交时间`；无法解析提交或时间戳即拒绝 | `--selftest` 新增 2 例（早于提交 / 非 ISO8601），基例改用真实 HEAD 与晚于提交的时间戳 |
| (iii) `--test` 非空 | 新增 `scripts/check_test_targets.py`：从 `cargo metadata` 枚举全部 `kind=["test"]` 目标，逐个 `cargo test ... -- --list` 断言 `: test` 计数 ≥1（自动带上 `required-features`）；`rust_ci.sh` 在 `cargo test --workspace` 后调用 | `--selftest`：0 测试目标 / 无目标 / 列表解析；`cargo test` 全部目标本地通过 |
| (iv) 参考 junit 绑定 | `scripts/check_pytest_diff.py` 新增 `--reference-meta`：断言 `commit_sha` 为 `bed3374c`、`junit_sha256` 与参考 junit 一致、参考 junit `<testsuite errors>==0`，并把 `reference_meta` 写入报告 | `--selftest` 新增 4 例（正确绑定 / 错 head / sha 不符 / 缺 sha） |
| (v) A33 rc 映射 | 新增 `tools/deploy/run_smoke_suite.sh`（owner=p21 的真实 case 执行；本次只落 A33 五状态 rc 映射与 `--selftest`）：`--results` 由逐 case 状态推导 overall/rc，返回 0/1/3；无 `--results` 时全部 case 记 `NOT_RUN` 并返回 3，**绝不写 PASS** | `--selftest` 断言 rc 映射恰为 `0/3/3/1/1`（PASS/BLOCKED/NOT_RUN/FAIL/RESTORATION_FAILED）并拒绝未知状态 |
| (vi) lib 禁用 anyhow | 新增 `scripts/check_lib_anyhow.py`：对有 lib 目标的 package 扫描其库源文件（排除 bin 目标源文件与 `tests/`、`benches/`、`examples/`），命中 `anyhow::`/`use anyhow`/`extern crate anyhow` 即 FAIL；具名例外登记在 `capabilities/anyhow-allowlist.txt`；`rust_ci.sh` 调用 | `--selftest`：lib 使用 / 仅 bin main / 注释提及 / 具名 allowlist |

`scripts/acceptance_selftest.sh` 增补 3 条 `expect_pass`，把 (iii)(v)(vi) 的 harness 自检纳入
`rust_ci.sh` 的 G9 门禁。

## 2. 附带的 harness 正确性修复：append-only 的「基线早于分片」

`PLAN.md` §p4 细节要求对**本 phase 新建**的 `fixtures/manifests/p4.json` 使用
`--at <p4-baseline>`（首次改分片之前的基线）。该基线必然早于分片本身，
旧实现走到非 `--phase` 分支后把「`--at` 上不存在分片」误判为 `shard was deleted`
（`out/not-proven-p4.json` 的 `p4-b2` 第 (c) 条）。

修复（`scripts/check_manifest_append_only.py`）：当 `--at` 是被检查分片首次提交的**祖先**时，
按「分片在该基线不存在」处理——

- `appended` 以空分片为基准计数（= 新分片全部条目），并要求 > 0；
- 同时仍用分片**首次提交**的版本与 HEAD 比较，捕获创建之后的改写（不弱于原语义）；
- 该基线时刻已存在的兄弟分片仍做 append-only 比较；此后由各自 phase 新建的分片不算改写；
- `--phase` 语义不变。

自检新增 2 例：基线早于分片（正例，`appended` 正确）与创建后改写（反例）。
在真实仓库上 `--at 71302dde^ --path fixtures/manifests/p4.json` 退 0（appended 18）。
**这解除了 `p4-b2` 的第 (c) 条**；(a) contract junit 子集与 (b) purity `--edges normal`
两条是 PLAN 命令文本自身的冲突，仍需 plan-audit 裁决，`p4-b2` 保持 open。

## 2b. 终态记账修复：`not-proven-p*.json` glob 过宽

`scripts/record_run_terminal.sh` 的 `load_phase_items()` 原来用
`glob("not-proven-p*.json")`，把 `out/not-proven-p4.items.json`（iteration 21
遗留的同内容副本）也当作 phase 文档读取，导致 iteration 22 的 history 行出现
`eligible_count=2`、`terminal_ids=[p4-b1, p4-b1]`（同一条目重复计数）。

修复：

- `load_phase_items()` 只接受 `^not-proven-p(?:[0-9]|1[0-9]|2[0-2])\.json$`；
- 删除遗留的 `out/not-proven-p4.items.json`；
- `--selftest` 新增「look-alike 文件不得重复计入 T」反例。

history 是 append-only：iteration 22 已写入的重复计数行不能重写，只能留痕说明；
后续轮次按修复后的单条集合计算（`eligible_count=1`、hash 会变化，`rounds_same`
从 1 重新起算）。这是实现缺陷修复，不是终止谓词迁移，因此不追加 `migration` 行。

## 3. A5 feature 登记

`capabilities/deps-allowlist.toml` 增 `[[feature_gate]] crate="motor-router",
feature="obfuscation-reject", owner_phase="p14", default=false`（R21-7）。
`check_deps_dag.sh` 五档 + `--selftest` 本地退 0（7 个已登记 feature gate）。

## 4. 回滚

本 fix-up 有脚本代码改动，不适用「新增提交无代码改动」豁免。因后续 phase（p1–p4）已使
p0 全量逆序 revert 产生冲突，按 A9 的 `rollback_segments` 分段登记（10 段，全部原样绿）：

- 新 fix-up 提交（`5d0415c6` 与 `6925e6bf`）：各自在「其自身树的合成 base」上
  （`git commit-tree <sha>^{tree} -p <sha>`）`git revert --no-edit <sha>`，`revert_rc=0`；
  其中 `5d0415c6` 回滚后的树另跑 `cargo test -p kv-conductor -p motor-conformance`
  （`--skip corpus_matches_frozen_python_dump`，host 的 `config_parity` 为平台性红）、
  `acceptance_selftest.sh`、`check_plan_roadmap_sync.sh`、`record_run_terminal.sh --selftest`、
  `check_deps_dag.sh`，全部 rc0；
- 既有 p0 提交（含 `e052bb4d`）：同样在各自「自身树的合成 base」上 revert，逐条
  `revert_rc=0`；历史的功能性回滚验证仍由各自原始演练（`out/r3-rollback-drill.log`、
  `out/r13-rollback-drill.log`、`out/r14-fixup-rollback.log`）提供。

分段 `base` 均为合成提交（`git cat-file -e` 可解析），且不等于被 revert 的 sha。
演练日志：`out/r21-p0-fixup-rollback.log`（逐条 `revert sha=<sha> revert_rc=0`）。

## 5. 未做 / 仍开放

- `p4-b1`（linux-gate 无单节点 etcd）不变，仍为 `closeable_by=local` open。
- `p4-b2` 的 (a)(b) 仍需 plan-audit 修订 §p4 细节命令；本 fix-up 不修改 PLAN。
- `tools/deploy/run_smoke_suite.sh` 的真实 case 执行是 p21 交付项；本次只落 rc 契约与自检，
  不得把 `NOT_RUN` 当作硬件门通过。

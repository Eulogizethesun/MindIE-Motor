# R19 证据契约 fix-up（gate 重记与回滚沿用）

- id: `r19-gate-refresh`
- status: decided
- decided_at: 2026-11-16
- source: `PLAN.md` 第 19 轮 plan-audit 修订版 A9/A12（`workflow/plan-audit/1787134/decision.md`）

## 内容

本 fix-up 只把"证据契约"变成可执行条件，并据此重记 `p0`–`p3` 的 gate；不新增批次、
不改运行时行为、不改测试期望值。

### 提交性质

- `record_phase_gate.sh`：schema 3 必填 `acceptance[]`；acceptance 指针与 evidence 组同校验
  （存在 / sha256 / 日志全文身份行 / 同树 / 内容 sha 复用）；host 指针绑定带 `command/rc/head`
  的 host 行；回滚日志必须原样绿且逐条 `revert_rc=0`；segment `base` 不得等于被 revert 的 sha。
- `write_gate_summary.sh`：拒绝 schema<3 / 缺 acceptance / 跨 phase 内容复用 / 无回滚日志。
- `check_progress_schema.sh`：`commit_sha` 列逐项镜像 `out/gate-pN.json.commits[]`。
- `record_run_terminal.sh`：`DONE` 机读输入（`gate-summary.all_green` ∧ `gate-p22==0` ∧
  `p21 PASS` ∧ 聚合 open `local/phase==0`）。
- `tests/run_tests.sh`：meta 由运行 pytest 的同一解释器写出（`python_version/platform`）。
- `tools/parity/record.py` / `check_manifest_append_only.py`：golden 分片必填
  `git_commit`/`cmd`，append-only `--at` 必须指向 phase 基线（父提交）。
- roadmap 的 p2/p3/p4 命令与 `check_plan_roadmap_sync.sh` token 同步。

上述改动只触及门禁/证据工具、夹具登记与方案派生文档，**没有运行时 crate 代码**。

### 回滚沿用

由于本 fix-up 提交无运行时代码改动，按 PLAN A9 的例外条款，`p0`–`p3` 的回滚验证沿用既有
演练结论（各自 gate 的 `rollback_log` / `rollback_segments` 指向原样日志）；新增 fix-up 提交
以 `rollback_reuse_decision: decisions/r19-gate-refresh.md#r19-gate-refresh` 登记在 gate 记录里，
`rollback_verified_for` 仍等于 `commits[-1]`。该例外不适用于后续含运行时代码的 phase。

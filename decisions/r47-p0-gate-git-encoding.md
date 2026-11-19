# r47 · p0 gate 重记：git_capture 的 UTF-8 解码修复（gate-script-only）

## 现象

在第 45 轮 p0 fix-up 的 gate 重记中，`scripts/record_phase_gate.sh` 的
`evidence_commit_errors()` 调用 `git_capture()` 读取 `[evidence]` 提交的路径集/标题。
Windows 宿主默认按 GBK 解码子进程输出，遇到提交标题中的中文（如
`0b8b721c [evidence] iteration 44：p0 gate-invalid 收口…`）即抛
`UnicodeDecodeError: 'gbk' codec can't decode byte 0xb0`，重记无法完成。

## 修复

`git_capture()` 的 `subprocess.run` 显式指定 `encoding="utf-8", errors="replace"`。
这是 p0 harness 的宿主可移植性修复，不改变门禁判据；`--selftest` 全绿。

## 为何按 gate-script-only 登记

该提交只触及 `scripts/record_phase_gate.sh` 与 `decisions/`，不改变任何被测代码、
测试期望或门禁谓词；它由重记过程本身消费，若放进 `commits[]` 会要求对同一脚本
再跑一轮 p0 全量门禁（无新信息）。按 PLAN A9 R38-12 的 `rollback_extra_commits[]`
准入（只允许 `scripts/**`、`decisions/**`、顶层 `*.md`）登记，不进 `commits[]`、
不进回滚；p0 的 14 段回滚覆盖仍以 `commits[]` 为准。先例：p10 `b742cfb8`
（`decisions/p10-gate-fixtures.md`）。

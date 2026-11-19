# r87：p19 回滚 drill 合成 base 与 motor-rt 关闭分类

本轮（iteration 87）在含 p17 的记录树上重跑 p19 的 17 项门禁。首次运行
（`out/r87-p19-gate.attempt1.log`）暴露两个真缺陷，本文件记录处置依据。

## D1 p19 回滚 drill 在含 p17 的树上必然冲突

**现象**：`out/r87-p19-gate.attempt1.log` 的 rollback 段只有
`REVERT_OK sha=f05974a9`，其余 9 个 pinned sha 全部 `REVERT_FAILED revert_rc=1`。

**根因**：p19 的批 1 收口提交 `659ec2ce` 与 p17 的交付提交 `e168f15c`/`0438f5b2`
同时改了四个打包文件（`.gitignore`、`build.sh`、`setup.py`、
`capabilities/wheel-expect.json`），且两侧新增行相邻。p19 交付时这些文件还没有
p17 的行；p17 在 W8 后落地，于是把 p19 提交的逆 diff 应用到含 p17 行的树上时，
上下文不再匹配 —— 冲突发生在**产品路径**，不能按 R65-2 的
`CONFLICT_RESOLVED`（仅 `scripts/`、`decisions/` 等封闭集合）静默取 ours。

**处置**：沿用 `scripts/p16_rollback.sh` 已验证的**合成 base**（PLAN 第 67 轮）。
`scripts/p19_rollback.sh` 在 detached worktree 上先建一个合成子提交：把
`P19_DELIVERY_BASE..P19_DELIVERED_TIP`（`05745000..`..`f05974a9`）内的全部路径
恢复到交付 tip，`Cargo.lock` 保持 HEAD（保证后续 phase 的成员仍可解析），
然后按 pinned 列表逆序 revert。日志新增
`P19_ROLLBACK_SYNTHETIC_BASE=<sha>` 与 `P19_ROLLBACK_SYNTHETIC_FILES=...`，
`REVERT_OK`/`P19_ROLLBACK_MAIN=0` 的语义与判据不变。

**验证**：`out/r87-p19-rollback-drill.attempt1.log`——10 个 sha 全部
`REVERT_OK revert_rc=0`、`P19_ROLLBACK_MEMBER=absent`、
`P19_ROLLBACK_CHECK_RC=0`、`P19_ROLLBACK_UPSTREAM_TESTS_RC=0`、
`P19_ROLLBACK_MAIN=0`；`bash scripts/p19_rollback.sh --selftest` rc0。
合成 base 只存在于 drill 的临时 worktree，不改产品树，也不改 `commits[]`。

## D2 motor-rt 在无应答关闭时的错误分类不稳定

**现象**：`out/r87-p19-gate.attempt2.log` 的 rollback drill 中
`motor-rt` 的 `http_faults::a_disconnect_before_the_response_is_a_send_error`
失败：`expected a send error, got Err(Protocol("connection closed before the
response was complete"))`。同一测试在独立 drill（`out/r87-p19-rollback-drill.attempt1.log`）
与宿主 10 次连跑中通过，说明是与时序相关的**分类竞态**，门禁机负载下必现。

**根因**：服务端 accept 后立即 `drop(stream)`。客户端把 GET 写出去（小报文，
几乎总能写成功），随后首行读取看到 EOF。原实现在 `read_line` 中把 EOF 一律映射为
`Protocol("connection closed before the response was complete")`；只有写侧先观察到
RST/EPIPE 时才走 `Send`。对端 FIN 与 RST 的到达顺序取决于调度，于是同一语义
（对端在应答前关闭）在两种错误之间摇摆。Python `requests` 对该场景抛
`ConnectionError`，经遗留映射渲染为 `send request <url> error: ...`，即期望值是
`Send`。

**处置**：`crates/motor-rt/src/http.rs` 新增 `read_status_line()`——状态行首次读取
返回 0 字节（应答尚未开始）时归类 `HttpError::send(url, "connection closed
without a response")`；应答已开始后的中途 EOF 仍为 `Protocol`。`read_line` 的其余
调用点（header/body/chunk）行为不变。

**验证**：宿主 `cargo test -p motor-rt --test http_faults --locked` 连跑 10 次全绿
（修复前宿主同样 10/10 绿，说明宿主时序偏 RST；门禁机负载才是暴露面）；
`cargo test -p motor-rt --locked` 全绿；`cargo clippy -p motor-rt --all-targets
--locked -- -D warnings` 与 `cargo fmt --all -- --check` rc0。

**归属**：这是 p4 交付的 `motor-rt` 中的跨阶段真缺陷，由 p19 的回滚 drill 暴露。
按 `e958967a`（`[fix-up] p0：p17 夹具分片 …`）的先例记为 `[fix-up] p0` 的
跨切面修复。它不改 p0 的任何门禁断言（parity/fixtures/pytest/rust_ci 均不受影响），
`§p0 (v)` 的 harness 判定也不触发（未触及 8 个 harness 文件），故**不重记 p0**；
p12–p20 的 commit-set 检查对非本 phase 归属的提交不判红（R58-2），p19 的
`commits[]` 保持 10 个 pinned sha，回滚 drill 仍只 revert 这 10 个。

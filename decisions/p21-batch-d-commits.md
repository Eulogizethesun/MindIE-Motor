# p21 批 D 提交登记与回滚钉住列表

- 轮次：iteration 106（2026-11-18）
- 关联：`PLAN.md` §p21 细节 `p21-rollback`；`scripts/p21_rollback.sh`

## 1. `commits[]`（时间序，11 条）

| 批次 | 提交 | 内容 |
|---|---|---|
| A | `132362c6` | 推理面 4 条路由 + 门控 `/agent-status` |
| A2 | `7bc154e0` | metaserver 侧车（`/v1/metaserver`）与端口绑定 |
| B | `32b37188` | 性能门 `tools/bench/{run,summarize,loadgen}` |
| C | `5cf9b217` | A33 六状态硬件门 + deferred 寄存器 |
| C | `ddc07cca` | A2 幻影 `motor-coordinator` 登记清理 |
| C | `553fd1f8` | Python 覆盖表 coordinator 映射 |
| C | `77c7e939` | gate-summary 交叉用例 `--p21-result` |
| C | `3470a417` | 终态 case 的 probe 只记 warning |
| D | `056356ea` | plan-audit N01–N08 落盘（PLAN 1472 行） |
| D | `df2204e8` | `--version`、`MOTOR_RUNTIME_BIN_DIR` 权威语义、测试漂移 |
| D | `16472942` | 单一门禁 `tools/deploy/p21_gate.sh` + `scripts/p21_rollback.sh` + harness 常量 |

`scripts/p21_rollback.sh` 的 `P21_PINNED_COMMITS` 与上表逐条一致；
`P21_ROLLBACK_REVERTED` 因此与 `commits[]` 逆序相等（PLAN §p21 细节）。

## 2. gate-script-only extra

本轮 `scripts/p21_rollback.sh` 的 `P21_PINNED_COMMITS` 补批 D 三提交的提交
（SHA 见本轮记录）只改钉住列表，不是产品提交，不进入 `commits[]` 与回滚集合，按
`--rollback-extra-commit <sha>=gate-script-only: p21 回滚钉住列表补批 D 提交=decisions/p21-batch-d-commits.md`
登记。

## 3. 回滚演练

`bash workflow/linux-gate.sh --exec scripts/p21_rollback.sh --main`：
在 `HEAD` 的 detached worktree 上按 `commits[]` 逆序 revert（11 次），
`cargo check --workspace --locked` rc0、`cargo test -p motor-coordinator-api --locked` rc0、
上游 8 crate 测试 rc0、`motor-coordinator-api::infer::service` 回到 pre-p21 501 形态
（`P21_ROLLBACK_ROUTE_PRE21=501`），并跑 python 回退腿（`P21_ROLLBACK_PYTHON_LEG=ok`）。

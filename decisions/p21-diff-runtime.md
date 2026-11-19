# p21：A12.10b 差分的运行时口径与 p19/p20 引入的测试漂移

- 轮次：iteration 104（2026-11-18）
- 关联：`PLAN.md` §p21 细节 / A12.10b / A8；`tools/deploy/p21_gate.sh`

## 1. 差分的运行时口径（默认 python）

A12.10b 的参考 JUnit（`out/pytest-ref-full.linux.attempt1.xml`）取自冻结 Python 树
`bed3374c`，当时的命令是 `bash tests/run_tests.sh tests/ --junitxml …`，运行时为默认 python。
若 p21 用 `MOTOR_RUNTIME=rust` 跑全量，会把大量**断言 Python 行为**的单元测试
（dispatcher 契约、`_runtime_switch` 契约、coordinator 内部实现测试）翻成失败，
产生与参考面不可比的 `p1_only`。

因此 `p21-pytest-diff` 的 observed 运行使用**默认运行时**，与参考面同源；All-Rust 由
`p21-provenance`（`P21_ROLES=all-rust`，A8.4 四角色 + 组件行）与各 phase 的契约腿承担。
这满足 A12.10b 的两个判据（`p21_only==[]`、`fingerprint_mismatch==[]`），且不放宽任何断言：
`perf`、`conformance`、`route probe`、`hardware` 仍是独立门。

## 2. `MOTOR_RUNTIME_BIN_DIR` 的显式语义（真缺陷修复）

A8 定义 `MOTOR_RUNTIME_BIN_DIR` 为“仅测试与本地解析路径”。原实现即使显式设置（含空串）
也追加 `/usr/local/bin` 与 `target/{release,debug}`，使
`test_runtime_switch_contract::test_strict_*_missing_binary_*` 在已构建树上**不可证伪**。
修复：变量**存在**（即使为空）即权威，不再追加默认目录；未设置时行为不变。
`scripts/motor-run` 与 `motor/_runtime_switch.py` 同步；`test_dispatcher_contract` 的
“无二进制”用例显式传入空临时目录以隔离构建产物。

## 3. p19/p20 引入的测试漂移（本轮收敛）

| 位置 | 漂移 | 处置 |
|---|---|---|
| `tests/examples/deployer/test_shell_quoting.py` | p20 把 probe/prestop 默认入口换成 Rust 二进制、controller/engine 改走 `scripts/motor-run`、`gen_kv_store_config` 改走 `motor-tools` | 用 PATH shim / `MOTOR_RUN` / `MOTOR_TOOLS_BIN` 记录 argv；probe/prestop 用 `MOTOR_RUNTIME_DEPLOYER=python` 钉住 Python 参考实现；期望 argv 同步为当前入口（`-I` 等） |
| `tests/examples/deployer/test_prepare_utils.py` | ConfigMap 资产集变化（`instance_config.py`/`mooncake_config.py` 下线，`probe.sh`/`prestop.sh`/`memcache_meta_service.py` 上线） | 期望集合改为 p20 `fixtures/p20/startup-assets.json` 对应的当前资产 |
| `tests/examples/deployer/test_patch_apply_ascend_store_connector.py` | engine.sh 改走 `motor-run --component node-manager` | `MOTOR_RUN` shim 输出 ENGINE，保持“补丁先于启动”的顺序断言 |
| `tests/contract/coordinator/obs/test_observability_contract.py`、`tests/contract/node_manager/test_management_contract.py` | 与 `tests/contract/controller/` 下同名文件在整树 pytest 下 import mismatch | 重命名为 `test_obs_observability_contract.py` / `test_node_manager_management_contract.py`；两文件无 skip、不在参考树，差分的 nodeid 面不受影响 |
| `out/pytest-ref-full.linux.attempt1.meta.json` | 缺 `check_pytest_diff.py` 要求的 `commit_sha`/`generated_at` | 以既有 `source_head`/`captured_at` 同值补字段（`junit_sha256` 未改，仍与 JUnit 相等） |

这些改动**不改任何行为的“期望结果”以迁就实现**：probe/prestop 仍是 Python 参考实现的 argv，
engine 顺序仍是 PATCH→ENGINE，ConfigMap 集合来自 p20 的资产清单；改的是入口形态与隔离方式。

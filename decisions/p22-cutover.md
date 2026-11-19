# p22 cutover：纯数据 wheel 与实现决策

- 日期：2026-11-18
- 依据：PLAN §p22 细节（第 108 轮 plan-audit 修订）、A27/A11/A37

## 交付形态

- `setup.py`：`name="motor"`、`packages=[]`、`scripts=[10 个 motor-* ELF]`、数据走 `data_files`
  （`share/motor/{lib,capabilities,examples}`）。版本在 p22 交付提交固定为字面 `3.1.0`，
  与 `capabilities/wheel-expect-p22.json` 的成员字面同提交；`VERSION` 仍为 `build.sh` 的重标签版本源。
- `build.sh`：读取 `VERSION`；不再生成 protobuf、不再写 `motor/version.info`、不再 import `motor`；
  wheel 内 `.so` / kv-conductor 断言改由 `tools/deploy/motor_wheel.py` 以**后缀**匹配
  （`.data/data/share/motor/lib/libmindie_workload_shm.so` 与 `.data/scripts/motor-kv-conductor`）。
- setuptools ≥84 移除了 `setuptools.command.{build,install}_scripts` 且直接 import
  `setuptools._distutils.command.*` 会破坏其 monkey patch；`setup.py` 通过 `distutils.command.*`
  名称（setuptools 的 distutils shim）取 `build_scripts`/`install_scripts` 并改为**原样拷贝** ELF
  （distutils 默认按 Python 源脚本 `tokenize.open`，对 ELF 会 `SyntaxError`）。

## 删除集合

- `motor/**/*.py`：304 个文件（含顶层 `motor/__init__.py` 与 `_runtime_switch.py`）。
- `examples/deployer/**/*.py`：48 个；保留 A17 豁免 `startup/roles/kv_store_backends/memcache/memcache_meta_service.py`。
- p5 ABI peer（`native.py`/`layout.py`）迁到 `tools/p5/`，`native.py` 不再 import `motor`
  （PDRole 冻结子集 + `logging.getLogger` + 直接加载同目录 `layout.py`）。
- `wheel_gate.py` 迁到 `tools/deploy/motor_wheel.py`（`assert-shm`/`assert-kv`/`retag` CLI）。
- `scripts/generate_proto.sh` 与 `motor/common/etcd/proto/*.proto` 保留：不再是构建路径的一部分，
  仅 `.devcontainer` 与历史 `tests/run_tests.sh` 引用（`tests/**` 属 repository hygiene）。

## 测试与启动路径

- `scripts/motor-run` 只解析 rust：`python` 值 fail-closed（退出 2），不再回退。
  `capabilities/runtime-dispatch.json` 升至 schema 2（每组件仅 `rust_bin`，`legal_runtime_values=["rust"]`），
  `crates/motor-conformance/tests/dispatcher_contract.rs` 同提交更新。
- `cargo test --workspace` 中依赖 Python 参考的测试改从 `python-reference` tag 读取：
  - `motor/coordinator/workload_shm_rs/tests/{layout,mixed_version}.rs` → `tools/p5/*.py`；
  - `crates/motor-deployer/tests/patch_apply.rs` → `git show python-reference:<path>`（临时文件后删除）。
- `scripts/check_deps_dag.sh` 空树档唯一合法形态：`--stage all --current-phase p22 --allow-empty-python`
  （`--stage python-imports` 不接受 `--current-phase`）；`rust_ci.sh` 检测空树自动使用该形态。

## Dockerfile（36 份运行时镜像）

- 删除 `git clone`、`bash build.sh`、`pip install -e`、`COPY motor`、`COPY examples`；
  改为 `COPY dist/motor-*.whl` + `pip install`，并把 data_files 的 `share/motor` 复制到 `/opt/motor`。
- `examples/features/observability`（`scope-residual`，A35）不再在镜像内构建；需要 reporter 时
  通过 `ARG CCAE_REPORTER_WHEEL` 传入预构建 wheel。
- dev 镜像 `docker/mindie-motor-vllm/master/Dockerfile` 为显式例外，见
  `decisions/p22-dev-image-scope.md`（`check_dockerfiles.py --allow-dev-image`）。

## 已知限制

- 镜像内断言（import 失败、`/usr/local/bin` ELF、smoke、tag 回退 RTO、镜像对 etcd 反读）
  以 `deferred` 登记于 `out/cutover.json.items`（五字段 + `rerun_predicate`），不阻塞 DONE。
- `examples/features/**` 非运行时样例的仓库级 Python 清零是 post-cutover 独立 change（PLAN A-01）。

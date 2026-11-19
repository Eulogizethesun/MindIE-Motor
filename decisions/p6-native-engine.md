# p6 native engine 证据与行为边界

> 描述性记录（非偏离裁决）。门禁入口、artifact 与 `out/gate-p6.json` 为准。

## 1. argv/env golden 的来源与范围

- 生成器：`scripts/gen_p6_argv_golden.py`（driver：冻结 Python `NativeEngineService.pull`
  + capture supervisor；`os.environ` 每 case 整体替换，`RegisterManager.extra_env` 以 fake
  类注入，因此 env 管线也在参考侧执行）。
- 冷冻点：tag `python-reference` = `bed3374ca0bd41b06dba99381a52d90cb5b7c62e`。
- 范围：**45 case / 79 launch**，覆盖 vLLM(prefill/decode/union) 与 SGLang(prefill/decode/union)
  × headless × DP rank × multi-endpoint on/off × single-container KV/lookup/dp-rpc 注入 ×
  MultiConnector/UCM store × POD_IP/MC_USE_IPV6/MOTOR_START_DEVICES/extra_env/DP scale-up。
  每条 launch 断言 argv 逐 token、最终 env 全等、probe 的 path/timeouts/attempts/process_only。
- Rust 侧比较对象是 `NativeEngineService::plan`，即 backend + env 管线的完整输出；`pull`
  只在其上增加 supervisor spawn 与 rollback。

## 2. 参考环境相关的两个冻结点

1. **`_supports_enable_scale_out()`**：Python 通过 import `vllm.entrypoints.launchers.cli_args`
   探测；门禁机与生成主机都未安装 vLLM。生成器在探测结果为 True 时**硬失败**，并把
   `supports_enable_scale_out: false` 写进 golden。Rust `VllmBackend` 以字段默认 `false`
   复现该行为；若运行环境安装了带 `enable_scale_out` 的 vLLM，需先为 Rust 侧接入等价探测再
   重新生成 golden（不得在 golden 中静默放宽）。
2. **机器绝对路径**：`snapshot_metadata` 与 `vLLM cache_root` 会原样进入 argv/env，host 与
   linux-gate 的绝对路径不同，无法跨机逐字节冻结。这两类 case **不进入 golden**，改由
   `tests/native_engine_negatives.rs` 的 `snapshot_metadata_selects_the_snapshot_health_probe`
   与 `graph_reuse_overrides_match_the_reference` 断言其参考语义；`argv_golden` 的 45 个 case
   全部不依赖生成机路径。

## 3. 进程组与 no_residual_engine

- `StdProcessSpawner` 在 POSIX 用 `CommandExt::process_group(0)` 复现 Python
  `Popen(..., start_new_session=True)`：引擎 leader 成为进程组组长，子 worker 继承 PGID。
- `stop_all` 对组发 SIGTERM，grace 内未退出 → SIGKILL；leader 已退出但组仍有成员时同样
  SIGKILL（`group_exists` 走 `killpg(pgid, 0)`）。
- `no_residual_engine` 两个测试：一个直接 supervisor + 持有后台子进程的 stub，断言
  `stop_all` 后组与 pid 均消失；另一个用 PATH 上的 `vllm` shim 走
  `NativeEngineService::pull → backend → StdProcessSpawner → stop` 全链路，断言无残留。
- Windows 无进程组 kill 语义（与 Python `process.terminate()` 一致）：host 测试直接 spawn
  `ping.exe` 单进程，仅验证进程本身退出；真实门禁在 linux-gate。

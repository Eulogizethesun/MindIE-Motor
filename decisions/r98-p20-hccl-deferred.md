# r98：p20-b1 真实 HCCL/NPU 执行层 deferred

decision_id: R98-P20-HCCL-DEFERRED
owner: p20
关联: `decisions/2026-11-16-defer-npu-image.md`（NPU 镜像不可得的共同前提）

## 事实

p20 批 A 的启动路径工具集包含 `hccl_tools.py` 的 Rust 迁移
（`crates/motor-deployer/src/tools/hccl_tools.rs` + `bin/motor-tools hccl-tools`），
批 B 交付 `log_collect`/`patch_apply`。门禁机（139.9.119.219:41842）为纯 CPU
Linux，**没有 NPU 设备、npu-smi/hccn_tool/hccl_test 与昇腾驱动**：

```
P20_HCCL_BIN npu-smi=absent
P20_HCCL_BIN hccn_tool=absent
P20_HCCL_BIN hccl_test=absent
P20_HCCL_BIN all_reduce_test=absent
P20_HCCL_DEVICE /dev/davinci0=absent
P20_HCCL_DEVICE /dev/davinci_manager=absent
```

（探针脚本 `scripts/p20_hccl_probe.sh`，artifact 见
`out/not-proven-p20.json` 的 `p20-b1.deferred.probe_artifact`。）

## 裁决

`p20-b1`（真实 HCCL rank table 生成与 NPU 拓扑探测的实机行为）记为
`deferred`，`closeable_by=hardware`，`hardware_case_id=hccl-real-device`：

- p20 已证明的是**契约**：`hccl_tools` 的 argv/env 与生成文件内容（冻结夹具
  与单测），以及 `common.sh` 只经 `motor-tools hccl-tools` 调用；
- 未证明的是**硬件行为**：真实 HCCL 拓扑发现、rank table 与 NPU 集合通信
  一致性；这需要 910B 实机，属于 p21 硬件门的覆盖面（A33 六状态 / A34 deferred）；
- `deferred` 不计 open、不进 `T`、不阻塞 p20 `done` 与 p21 PASS，但必须计入
  `out/run-terminal.json.deferred_not_proven[]` 与 p21 的
  `--require-zero-deferred` 投放门（上生产前清零）。

## 重跑谓词

NPU 910B 机器可用时：

```bash
bash workflow/linux-gate.sh --exec scripts/p20_gate.sh --final   # 追加实机探针证据
# 期望产物：out/p20-hccl-live.json（rank table 与拓扑逐项相等）
```

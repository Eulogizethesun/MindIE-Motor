# p9 故障证据层：watch 传输选型（无 kube-rs 依赖）

- 日期：2026-11-16
- 范围：p9 批 1（`motor-controller --features k8s`）
- 决策：**不引入 `kube-rs` 依赖**；watch 的传输面以「事件源端口 + 纯状态机」实现，Node/ConfigMap 事件回放由冻结夹具驱动。

## 依据

1. `PLAN.md` §Phases p9 的可执行验收是 `cargo test -p motor-controller --features k8s`、
   `--test configmap_golden`、`--test watch_replay` 与 rust/pkg 双态契约；没有把「必须依赖 kube-rs crate」写成机检断言。
2. 仓内既有的 etcd 面（p4）同样没有引入 etcd crate，而是在 `motor-rt::http` 之上实现 v3 JSON gateway
   （见 `decisions/p4-etcd-live-interop.md`）。p9 沿用同一模式可避免新增供应链依赖、保持 `--locked` 离线可构建，
   且把「证据→状态」的语义模块化为可回放单元。
3. `capabilities/deps-allowlist.toml` 的 `[[feature_gate]] motor-controller/k8s` 只约束 feature 本身
   （opt-in、default off、owner p9），未登记新的外部 crate 边。

## 结构

- `fault::types`：`FaultInfo`/`FaultLevel`/`OriginFaultLevel` 与 A2 linkdown 归属规则（纯逻辑）。
- `fault::configmap`：两代设备键名解析（`huawei.com/npu-*` 优先），输入是 ConfigMap `data` 映射。
- `fault::watch`：`NodeWatchSession` / `ConfigMapWatchSession` 状态机；`WatchEventType` 只承载
  `ADDED/MODIFIED/DELETED`，resourceVersion 由调用方传入。真实 watch 传输层（kube-rs 或自研 HTTP watch）
  在后续接线时只需把事件喂进这两个会话。
- `tests/watch_replay.rs` 用 Python `ResourceMonitor` 的手柄录制事件回放，覆盖重复状态抑制、DELETED 必通知、
  `410 Gone` 后 re-list（含 gap 变更）与 backoff 序列。

## 残余

- 真实 k8s 集群上的 watch 行为（resourceVersion 语义、410 频率、事件丢失）由 p21 硬件门覆盖；
  已登记 `out/not-proven-p9.json` 的 `p9-b1`（`status=deferred, closeable_by=local`，probe
  `out/p9-probe-execution-layer.attempt1.log`）。
- 若后续要求必须使用 kube-rs，只需替换传输适配层，状态机与夹具不变。

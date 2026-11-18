# DSv4.1 encoder only 引擎依赖

补丁来自 tobking/MindIE-PyMotor_tobking 的 feature/dsv41-epd-perf-20261117 分支，参考提交 72e6ffc25bda2926c78bc6946bc8c7f14f12cbf6。

本文件用于记录 Motor 的引擎依赖，不在运行中的容器中自动应用补丁。此轮代码和离线测试不证明补丁与目标 A5 引擎版本兼容。

E 必须支持 mm-encoder-only，仅加载视觉塔并跳过语言模型权重。目标镜像已包含等效实现时无需打补丁；否则在精确的 vLLM-Ascend 源码版本中先执行：

```bash
git -C "$VLLM_ASCEND_ROOT" apply --check "$MOTOR_ROOT/patches/vllm-ascend/0001-dsv41-encoder-only-skip-lm-weights.patch"
```

确认适用后再由引擎构建流程应用并构建镜像。check 失败时停止，不能强行改路径套用旧版补丁。还需核查 ECMooncakeConnector 的 A5 后端、metadata codec、DP rank 的 EC 端口公式及 P 侧 enable-mm-embeds。

Motor 按 [仓库构建说明](../../AGENTS.md) 用 bash build.sh 生成 ARM64 wheel，安装到同一套 A5 基础镜像中。必须保留原生共享内存库，不能把本地 x86 wheel 或源码 PYTHONPATH 当成 A5 发布物。

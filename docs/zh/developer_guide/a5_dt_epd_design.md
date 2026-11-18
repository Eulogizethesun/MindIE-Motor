# A5 DT 同构 Pod 双机固定配比 EPD 设计

本轮以 DSv4.1 Flash 为模型，在 Motor 中接入已经穿刺的 EC 元数据链路，并交付 A5 DT 双机配置、预检和验证工具。当前只进行代码开发和离线自验证，保留现有 mindie-motor 服务。双机实机推理、A5 EC 通信和性能验收在机器协调后执行。

## 环境和固定配比

目标为 141.61.33.11（work-11）和 141.61.33.19（work-19），每机 8 张 Ascend950DT。2026 年 11 月 18 日只读检查时，现有 P/D 各占 8 张，合计 16 张；新增命名空间为 epd-a5-dt。

| 角色 | 实例数 | 每实例 Pod 数 | 每 Pod 卡数 | DP TP | 目标节点 |
| --- | --- | --- | --- | --- | --- |
| E | 1 | 1 | 1 | 1 / 1 | work-11 |
| P | 1 | 1 | 4 | 4 / 1 | work-11 |
| D | 1 | 1 | 8 | 8 / 1 | work-19 |

实例比例为 1:1:1，候选卡数为 1+4+8=13。E1+P8+D8 需要 17 卡，不能放入双机。P4 的 checkpoint 显存适配和启动尚未验证；若放不下，必须调整已验证的量化权重或增加容量，不能靠超分配、降低 K8s 申报卡数或与现有进程共用 NPU 解决。

首轮限制为单 P 实例、单 P Pod、单图、8192 上下文，关闭自动弹性和推测解码。它用于验证固定配比链路，不替代 IR 的图片加 128K 长上下文、池化和 10% 性能验收。

## E 和 P 之间的 EC 链路

图文请求先由 E 编码，E 通过 ECMooncakeConnector 推送 embedding，Coordinator 将原始图像改写成 image_embeds 和 EC 句柄，仅传给 P。P 启用 enable-mm-embeds。P 的实际执行 DP rank 必须与 EC 接收 rank 一致；D 使用原始媒体请求但去掉 EC 句柄，P 到 D 继续走 MooncakeHybridConnector。

固定单 P 使用 headless Service epd-prefill-ec，Coordinator 与 P 均引用 epd-prefill-ec.epd-a5-dt.svc.cluster.local。P 的 DP4/TP1 对应 EC 控制端口 19019、19020、19021、19022；P Pod 变化后由 Service Endpoint 更新地址。该方案只面向单 P，后续增加 P 实例时需要改为按选中的 P 实例寻址。

配置继承穿刺分支的 ECMooncakeConnector 接口，不能把它当作 A5 传输后端已经验证。后续需核对 A5 镜像实际注册的 connector、CANN/Mooncake 配套、EC 参数兼容性、端口和跨机路由。接口不存在或 rank 公式不匹配时停止部署并交由引擎侧适配。

strict=true 用于固定 EPD 验证：E 缺失、编码失败或元数据不完整时，图文返回 503，防止静默退回 PD 被误判为 EPD 成功；纯文本直接走 P/D。strict=false 保留穿刺分支的降级能力，但性能测试时不得隐式切换模式。

本轮只支持非 layerwise 的 Handoff P/D；EPD 元数据路径遇到 Trigger 实例时明确返回 503，不将未覆盖的 Trigger rank 绑定和 token-only 行为默认为可用。

## 配置和代码改动

完整配置位于 model_configs/vllm/models/deepseek_v4.1_flash/A5-DT-Pod/，包含 user_config.json、env.json 和 prefill-ec-service.yaml。

关键配置为 hardware_type=Ascend950、deploy_mode=infer_service_set、三个角色 npu_chip_name=Ascend950DT，以及上表中的实例、Pod 和卡数。模型路径为现场已发现的 /mnt/share/weight/DeepSeek-V4.1-Flash，服务名 dsv41。候选镜像名 mindie-motor:epd-a5-dt-dev 必须通过本轮源码构建，不能替换成未包含 EPD 改动的旧镜像。首轮配置的权重显存容量和量化格式仍需实机确认。

| 修改位置 | 作用 |
| --- | --- |
| motor/config/coordinator.py | 增加显式 epd_config |
| motor/coordinator/router/epd/ | E 请求构造、EC 元数据改写、rank 计算和编码阶段计时 |
| motor/coordinator/router/strategies/base.py | 编码转发、严格失败语义、trace 属性 |
| motor/coordinator/router/strategies/unified_pd.py | P 使用元数据请求、D 隔离 EC 句柄、P rank header |
| examples/deployer/lib/ | E 芯片配置、统一最终 selector、冲突与节点预检 |
| examples/epd_verify/ | 静态预检、文本和图文请求、请求 ID 与 TTFT 记录 |

Motor 改动以公开仓库 0566c125 为基线，参考 tobking 分支 72e6ffc 的 EPD 控制面及测试，保留来源。没有整体合并同事分支的其他部署或存储改动。

## 镜像准备

主要代码改动在 Motor。引擎仍需提供 EC 和 encoder-only 能力：参考补丁位于 patches/vllm-ascend/0001-dsv41-encoder-only-skip-lm-weights.patch，仅供构建镜像时评估。若目标 vLLM-Ascend 已包含等效修复，不重复打补丁；否则先对精确引擎版本执行 git apply --check，再由引擎配套修复并构建镜像。

使用仓库 bash build.sh 构建 Motor wheel，确认包含与目标 ARM64 和镜像 glibc 匹配的 libmindie_workload_shm.so，再安装进 A5 镜像。不得把本机 x86 原生库带入 ARM64 镜像。运行时应从已安装的 wheel 导入 Motor，不用 PYTHONPATH 注入源码代替发布。

## 部署步骤

以下命令在机器协调并确认目标镜像、权重、资源和网络后执行。当前阶段仅执行静态检查和 Deployer dry-run。

```bash
# 1. 在仓库根目录核对原生配置
MOTOR_ROOT="$PWD"
CFG="$PWD/model_configs/vllm/models/deepseek_v4.1_flash/A5-DT-Pod"
python3 examples/epd_verify/preflight.py \
  --config "$CFG/user_config.json" --env "$CFG/env.json" --hardware A5

# 2. 生成 YAML；隔离 checkout 的 output_yamls，避免混入旧部署
cd examples/deployer
python3 deploy.py --config_dir "$CFG" --dry-run --skip-check
```

检查新生成的 infer_service.yaml：E/P/D 副本各 1、卡数 1/4/8、DT 芯片标签、hostname、512Gi dshm、P Pod 上的 epd.motor/role=prefill，以及 E/P/D 镜像。--skip-check 仅用于当前无鉴权的测试配置；正式部署应配置 TLS 和管理鉴权。

后续实机部署前，检查 kubectl 当前 context 与预定集群一致，确认至少 work-11 空闲 5 卡、work-19 空闲 8 卡，检查两机相同权重路径、镜像和 EC/KV 连通性。创建专用命名空间并先建立 EC Service，再调用原生 Deployer：

```bash
kubectl create namespace epd-a5-dt
kubectl apply -f "$CFG/prefill-ec-service.yaml"
python3 deploy.py --config_dir "$CFG" --nostep --skip-check
kubectl -n epd-a5-dt get inferservicesets,sts,pods,svc,endpoints -o wide
```

## 功能验证和通过条件

```bash
# URL 填新部署 Coordinator 的实际服务地址
cd "$MOTOR_ROOT"
python3 examples/epd_verify/verify_epd.py --url "$URL" --model dsv41 \
  --skip-image --requests 4 --output text-result.json
python3 examples/epd_verify/verify_epd.py --url "$URL" --model dsv41 \
  --skip-text --requests 4 --output image-result.json
```

两类请求均成功且回答非空。文本请求不经过 E；图文必须有同一 request ID 的 PD_Encode trace、metadata_only=true、E 产出和 P 消费 EC 的证据，并确认 P 执行 rank 与 EC 接收 rank 相同。HTTP 200 本身不能证明 EC 链路通过。该脚本使用合成图做冒烟，不作为正式性能负载或语义精度验收。

## TTFT 负收益分析

参考分支的 A3 受控复测报告记录 EPD 的 TTFT p50 上升约 6% 到 13%，同时 P 阶段均值并未同幅变差。它是定位线索，不能证明 A5 的根因，也不能用聚合指标差值直接拆出 EC 的耗时。

Motor 增加 epd.prepare_ms、epd.encoder_roundtrip_ms、epd.metadata_rewrite_ms 和 epd.total_ms。encoder_roundtrip 包含 E 调度排队、编码、传输与响应，不能命名为纯 EC 耗时。后续需要引擎侧的 E 排队、ViT、EC 发布和 P 接收等待埋点，按同一请求串联分析；跨机时间戳先校时，不能直接相减不同轮次的 p50/p90。

对照测试统一模型、权重、请求集、缓存状态、硬件预算和 SLO，充分预热后交替跑 PD、固定 EPD，至少 3 轮，分别报告成功率、成功请求吞吐、TTFT 和端到端延迟。TTFT 以首个非空生成 token 为准，角色声明帧和非流式总耗时不作为 TTFT。失败、超时和长尾均保留，不只统计成功样本。

性能排查先区分 E 排队、EC 后端与复制、metadata 编解码、P 二次编码、rank 错位、D 媒体预处理和缓存差异，再根据证据优化。当前不承诺 TTFT 或 IR 的 10% 收益。

## 后续交付边界

本轮交付设计、代码、完整配置和离线自验证报告。后续实机报告补充镜像与权重版本、真实显存容量、EC/KV 跨机链路、文本和图文结果、失败语义及分段性能证据。自动弹性、完整 RAS、PR+DT Server 和 PR+DT Pod 属于后续阶段。

参考代码：https://gitcode.com/tobking/MindIE-PyMotor_tobking/tree/feature/dsv41-epd-perf-20261117

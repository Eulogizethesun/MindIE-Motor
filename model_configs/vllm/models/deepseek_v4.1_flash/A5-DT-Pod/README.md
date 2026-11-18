# A5 DT 双机 EPD 固定配比

此配置为尚未上机验证的候选配置。E/P/D 各一个实例，分别使用 1/4/8 卡；work-11 放 E1+P4，work-19 放 D8。P4 的显存可行性、权重量化格式和 A5 EC 后端均需验证，不能把静态预检通过等同于模型可拉起。

配置说明和完整步骤见 [设计文档](../../../../../docs/zh/developer_guide/a5_dt_epd_design.md)。

- image_name=mindie-motor:epd-a5-dt-dev 是待构建的开发镜像；须包含本轮 Motor wheel 和目标引擎 EC/encoder-only 能力。
- 三角色指向同一 DSv4.1 checkpoint。选择其他权重时必须同时修改三个 model 字段，并核对其量化和引擎配套。
- ECMooncakeConnector 接口参考同事的 A3 穿刺；A5 的传输库、协议和地址仍需按实际镜像核查。
- prefill-ec-service.yaml 固定匹配单 P 实例，不适用于多个 P 实例或跨 Pod 的 P DP。
- strict=true 防止图文自动回退 PD。关闭 EPD 的对照组必须显式设置 enabled=false、e_instances_num=0，并单独保存配置。
- 当前只执行离线检查，不能对运行中的 mindie-motor 服务执行此目录的部署命令。

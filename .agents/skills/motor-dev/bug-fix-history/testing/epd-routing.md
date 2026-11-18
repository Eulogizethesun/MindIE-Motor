# EPD 编码降级、媒体匹配和 Prefill rank

- **表现**：E 不可用或编码失败时，图文请求行为偏离 strict 设置。多图 EC 响应按返回顺序匹配时可能串图。
- **原因**：准备和改写阶段的异常边界不完整，多个 Prefill 发送入口没有统一绑定消费 rank。
- **修复**：严格模式拒绝，非严格模式回退原媒体。多媒体按 transfer ID 对齐。Prefill 统一绑定消费 rank，原媒体重放省略该头。
- **测试**：`tests/coordinator/router/epd/` 覆盖编码失败、缺失 E、多媒体映射和原媒体重放。
- **关键词**：EPD、EC Connector、transfer ID、DP rank、strict

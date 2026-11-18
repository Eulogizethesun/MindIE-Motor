# 2026-11-18 EPD 故障语义与 TTFT 测试边界

- **现象 (Symptom)**：strict=true 的图文请求在 E 全失时仍跳过 E；冒烟脚本把只有 role 的 SSE 帧计为首 token。
- **根因 (Root cause)**：BaseRouter._check_can_encode 根据在线角色提前返回，未检查显式 EPD strict 配置；verify_epd.chat_stream 在检查 delta 内容前设置首 token 时间。
- **为什么会写出 (Why)**：在线角色集合不能代替部署意图；收到 SSE 帧不能代替收到生成 token。
- **修复 (Fix)**：缺失 E 时按 epd_config 的 strict 策略处理，文本仍提前绕过 E；TTFT 等待首个非空 content 或 reasoning token，非流式请求不伪造 TTFT。
- **测试拦截 (Test interception)**：test_encoder_absence_respects_explicit_epd_policy[True] 与 test_ttft_ignores_role_only_sse_frames。将参考分支的原始两个实现放进隔离 checkout 时两个用例均失败；修复实现下均通过。
- **场景 (Scenario)**：固定 EPD 验证和 PD/EPD 流式时延对照。测试不证明实机 EC 或性能通过。
- **关键词 (Keywords)**：EPD, strict, encoder absence, SSE, TTFT。

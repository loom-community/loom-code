# loom-code M4 实现计划

## 目标
在 M3 基础上增加 Skills、MCP client 和 Studio 只读会话视图，保持审批、预算、journal 治理边界，不扩展到 M5。

## 阶段
1. Skills 模块与 CLI/TUI 显式入口，恶意内容拦截测试。
2. MCP stdio/HTTP transport、效应分级、env scrub、fail-closed 和审批接线。
3. Studio localhost token 只读服务与路径/鉴权测试。
4. 组合对抗测试、真实本地 E2E、macOS 指标和 README。
5. fmt、clippy、workspace/conformance、CI、扫描、提交推送。

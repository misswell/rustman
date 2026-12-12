# Rustman 产品差距审计

基于 [当前架构](CURRENT_ARCHITECTURE.md) 的基线快照。功能及证据见 [功能矩阵](FEATURE_MATRIX.md)。

| 优先级 | 差距 | 后续工作 |
| --- | --- | --- |
| P0 | Postman 转换会丢弃脚本、示例及扩展字段。Auth 继承在导入时展开，收藏变量目前转换为环境，路径变量展开后结构丢失。部分方法和文件字段降级。 | 扩充现有 DTO 和可选持久化字段，提供带数量与兼容状态的报告，用样例验证导入、保存、编辑、导出全过程。 |
| P0 | 变量只从单个环境和 CLI 临时覆盖取值。未知占位符原样保留，缺少递归诊断和完整作用域。 | 扩展 core 解析器与服务上下文，统一预览、脚本、CLI 和 MCP，覆盖旧模板与优先级。 |
| P0 | Auth 基础覆盖已补齐 Bearer、Basic、Digest、NTLM、OAuth 1.0、OAuth 2.0、AWS SigV4、Cookie、JWT、API Key 与 mTLS。剩余限制集中在 NTLM 与代理、不安全证书、匹配 mTLS 和自动重定向的明确互斥。 | 保持共享发送管线和本地协议测试；后续扩展代理认证时需要重新设计 NTLM 的直接连接路径。 |
| P0 | HTTP 可分块读取并限制解压后大小。超限剩余数据会丢弃。HTTP/2、SSE 交互和实时事件处理缺少完整链路。 | 在现有 transport 引入有界进度与流式结果，给 GUI、CLI、MCP 复用。 |
| P0 | Rust 脚本语言能执行断言，Postman JavaScript 运行时缺失。CLI/MCP 已有批量执行，GUI 缺少完整集合测试组织和报告界面。 | 比较嵌入式运行时并记录 ADR；沿 service 的运行状态和取消机制推进 GUI Runner。 |
| P1 | 图形化 schema 浏览、GraphQL 自动补全、增强 WebSocket、gRPC、Git 结构化冲突处理未达目标。 | 复用解析器、编辑器、WebSocket 订阅和 Git 工作树，在各自协议和数据模型中增量实现。 |
| P2 | Socket.IO、MQTT、Mock 主机、文档导出、MCP Client、可选 AI 工作流功能缺口。 | 各模块独立规划验收，沿现有服务和消息循环集成。 |

已有实现的技术债集中在维修成本和跨入口验证。会话快照手动列举字段，新增领域数据要同时验证新建、保存、重启和复制。GUI 导入与服务导入分别组织写入和报告，有行为差异。Git 脱敏、MCP 输出脱敏和 Postman 导出都需要覆盖新携带的内容。部分 `DEVELOPMENT.md` 功能状态行早于当前源代码，例如划分表单编码和导入集合变量；基线以入口代码及测试为准。

可直接沿用 `Service::send_saved`、`ReqwestTransport`、`StoreThread`、既有 Rust 脚本、Git 工作树、格式注册器和桌面 reducer。新能力需要独立增加 Postman 保真数据、作用域上下文、脚本兼容宿主、报告模型及后续协议适配器。每项都先用真实入口和本地服务验证边界。

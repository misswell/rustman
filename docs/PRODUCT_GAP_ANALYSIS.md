# Rustman 产品差距审计

基于 [当前架构](CURRENT_ARCHITECTURE.md) 的基线快照。功能及证据见 [功能矩阵](FEATURE_MATRIX.md)。

| 优先级 | 差距 | 后续工作 |
| --- | --- | --- |
| P0 | Postman 往返已保留脚本、示例、描述、认证继承、Collection 变量、路径变量、禁用行、未知扩展和标准 binary 文件路径。禁用事件现在只保留不执行，导入报告区分启用/禁用脚本并统计原始变量行。尚未覆盖所有 Postman body 子模式及编辑后的全部结构语义。 | 继续扩充真实历史文件矩阵，验证 GUI 编辑、Private Export 与跨版本重导入。 |
| P0 | 单一 `VariableContext` 已统一请求字段、原生/Postman 脚本、CLI、MCP 与发送阻断，并支持动态变量、冲突、递归、循环和未定义诊断。 | 保持各入口变量预算测试，新增依赖前后的性能对比。 |
| P0 | Auth 基础覆盖已补齐 Bearer、Basic、Digest、NTLM、OAuth 1.0、OAuth 2.0、AWS SigV4、Cookie、JWT、API Key 与 mTLS。剩余限制集中在 NTLM 与代理、不安全证书、匹配 mTLS 和自动重定向的明确互斥。 | 保持共享发送管线和本地协议测试；后续扩展代理认证时需要重新设计 NTLM 的直接连接路径。 |
| P0 | HTTP 可分块读取并限制解压后大小。超限剩余数据会丢弃。HTTP/2、SSE 交互和实时事件处理缺少完整链路。 | 在现有 transport 引入有界进度与流式结果，给 GUI、CLI、MCP 复用。 |
| P0 | 原生 Rust 与 Postman JavaScript 双运行时可用，Postman Cookie 创建属性及禁用事件语义已修复。CLI/MCP 已有批量执行，GUI Runner 使用共享引擎。JavaScript 仍缺少独立 Helper Process，GUI 仍缺少持久 Run History。 | 按 ADR 实施版本化 Helper IPC、崩溃恢复与兼容矩阵；为 Service 增加持久 Run Ledger 和统一报告模型。 |
| P1 | 图形化 schema 浏览、GraphQL 自动补全、增强 WebSocket、gRPC、Git 结构化冲突处理未达目标。 | 复用解析器、编辑器、WebSocket 订阅和 Git 工作树，在各自协议和数据模型中增量实现。 |
| P2 | Socket.IO、MQTT、Mock 主机、文档导出、MCP Client、可选 AI 工作流功能缺口。 | 各模块独立规划验收，沿现有服务和消息循环集成。 |

已有实现的技术债集中在维修成本和跨入口验证。会话快照手动列举字段，新增领域数据要同时验证新建、保存、重启和复制。GUI 导入与服务导入分别组织写入和报告，有行为差异。Git 脱敏、MCP 输出脱敏和 Postman 导出都需要覆盖新携带的内容。部分 `DEVELOPMENT.md` 功能状态行早于当前源代码，例如划分表单编码和导入集合变量；基线以入口代码及测试为准。

可直接沿用 `Service::send_saved`、`ReqwestTransport`、`StoreThread`、既有 Rust 脚本、Git 工作树、格式注册器和桌面 reducer。新能力需要独立增加 Postman 保真数据、作用域上下文、脚本兼容宿主、报告模型及后续协议适配器。每项都先用真实入口和本地服务验证边界。

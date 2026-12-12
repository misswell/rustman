# Rustman 实施顺序

基线和产品缺口分别见 [当前架构](CURRENT_ARCHITECTURE.md) 和 [产品差距审计](PRODUCT_GAP_ANALYSIS.md)。每一项补齐可用入口、存储兼容、自动化验收和用户文档后才完成。

| 顺序 | 模块 | 依赖与验收 |
| --- | --- | --- |
| 0 | P0 基线审计 | 锁定远端提交、架构和测试证据，保留运行记录。 |
| 1 | M1 Postman 导入与导出 | 先保存请求级迁移数据，验证原生存储和脱敏，再扩展集合及文件夹、认证继承、环境和详细报告。 |
| 2 | M2 变量引擎 | 已完成核心解析器、GUI/CLI/MCP 接线、作用域优先级、递归/循环/未定义诊断、敏感标记与常用动态变量；本地 HTTP 测试验证共享发送管线。脚本写入新作用域留给 M7，Runner 的 Iteration 编辑留给 M8。 |
| 3 | M3 Auth | 已完成。第一批包含 Digest、OAuth 2.0 和 mTLS；第二批包含 OAuth 1.0、AWS SigV4 和 NTLM。GUI、CLI、MCP、原生存储、Git、Postman 与本地协议测试共同验收。 |
| 4 | M4 请求及响应 | Partial。请求 Body 已加入 JSON/XML 格式化、XML/HTML 原生编辑模式、默认 Content-Type 以及 Postman/cURL/HTTPie 往返；响应查看器自动格式化 JSON/XML 并使用匹配高亮。共享发送、CLI、MCP 和旧 golden 兼容已接线。Raw Binary、文件上传进度/取消、响应下载、完整性与大响应流式落盘仍待完成。 |
| 5 | M5 HTTP/2 和 SSE | 建立在共享传输和有界响应处理上。用本地 HTTP/1.1、HTTP/2 和 SSE 服务验证。 |
| 6 | M7 JavaScript | 依赖 M1 脚本、M2 作用域、M5 传输。先评估运行时，再实现受限 `pm.*` 和本地测试。 |
| 7 | M8 GUI Runner | 复用 service 执行模型。验证数据迭代、分支、暂停恢复、报告、结束状态。 |
| 8 | M9 CLI Testing | 复用 Runner。验证退出码、数据文件与 JUnit。 |
| 9 | M10 WebSocket | 复用帧传输和 GUI 订阅，补足监测及重连。 |
| 10 | M6 GraphQL Explorer | 复用 Query、Variables 编辑及 transport，补 Schema Introspection 与导航。 |
| 11 | M12 gRPC | 评估依赖，验收四种 RPC 模式和 TLS。 |
| 12 | M14 OpenAPI | 复用已有导入，增加 schema、校验、引用、示例和请求关联。 |
| 13 | M17 Git 协作 | 在单写者存储、Git 工作树及脱敏基础上处理结构化差异和冲突。 |
| 14 | M11 / M13 Socket.IO、MQTT | 通过独立协议适配器和本地服务验证。 |
| 15 | M15 Mock | 基于 M14 的 schema 和示例，提供独立、可取消的本地服务。 |
| 16 | M16 文档 | 基于集合与 schema，验收导出内容。 |
| 17 | M20 MCP Client | 复用成熟的 MCP 协议实现，验证 transport、发现、调用和取消。 |
| 18 | M21 AI Assistant | 依赖可复用的请求、响应和测试模型，为建议与执行建立可选入口。 |

M18 本地数据安全和 M19 MCP Server 随每项服务改动进入验收。M22–M25 的 UI 体验与各功能同步推进。跨入口一致性用同一组请求、环境和本地测试服务校验。性能在加入依赖、解析器或大数据路径前后对比。

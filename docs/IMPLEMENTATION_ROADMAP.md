# Rustman 实施顺序

基线和产品缺口分别见 [当前架构](CURRENT_ARCHITECTURE.md) 和 [产品差距审计](PRODUCT_GAP_ANALYSIS.md)。每一项补齐可用入口、存储兼容、自动化验收和用户文档后才完成。

| 顺序 | 模块 | 依赖与验收 |
| --- | --- | --- |
| 0 | P0 基线审计 | 锁定远端提交、架构和测试证据，保留运行记录。 |
| 1 | M1 Postman 导入与导出 | 先保存请求级迁移数据，验证原生存储和脱敏，再扩展集合及文件夹、认证继承、环境和详细报告。 |
| 2 | M2 变量引擎 | 已完成单一 `VariableContext`、GUI/CLI/MCP 接线、作用域优先级、递归/循环/未定义诊断、直接动态变量、发送前阻断和敏感值传递脱敏。Postman Collection 与 Global 写入可跨请求持久化，Runner 支持 Iteration 数据文件。 |
| 3 | M3 Auth | 已完成。第一批包含 Digest、OAuth 2.0 和 mTLS；第二批包含 OAuth 1.0、AWS SigV4 和 NTLM。GUI、CLI、MCP、原生存储、Git、Postman 与本地协议测试共同验收。 |
| 4 | M4 请求及响应 | Partial。自定义 HTTP Method、Raw Binary、多文件流式选择和上传、64 KiB 分块进度/取消、请求级超时与重定向开关已实现。Cookie Jar 已迁移为 AES-256-GCM secure blob，密钥在 OS 凭据库；Session 不再写明文。响应支持 JSON/XML 格式化、JSON Tree/Diff、原文/格式化切换和完整正文流式保存。GraphQL Explorer 已具备 Schema 加载、类型/字段浏览、补全、文档和错误定位。 |
| 5 | M5 HTTP/2 和 SSE | Partial。真实 TLS ALPN 和本地 HTTP/2 已通过。SSE 支持增量解析、原始事件、MCP 轮询、重连中取消、第二次重连失败终止和 Last-Event-ID 去重。事件构造同时限制 raw/fields/line，单流与 64 会话全局保留字节都有显式预算。 |
| 6 | M7 JavaScript | Partial。QuickJS 已有事件顺序和禁用事件跳过、实时变量、真实 `pm.sendRequest`、URL-scoped Cookie Jar、同步/异步测试、Promise/async-await 和资源夹具。子请求默认不继承父请求或 Collection 认证，必须显式提供凭据；JS CPU 与网络超时分离；`pm.info.iteration` 使用真实 Runner 轮次。Cookie 创建属性已传播 Secure、HttpOnly、HostOnly/Domain、Path、expiry/session 与 SameSite。每次脚本在独立 Helper Process 中运行，父进程独占副作用与凭据；版本化管道协议拒绝 malformed/oversized 帧，取消/超时终止进程，崩溃后下一脚本使用新进程且不自动重放。Unix rlimit/Windows Job Object 与三平台 release 验收仍未完成。 |
| 7 | M8 GUI Runner | Partial。GUI 已使用共享 Runner Engine，可选择 Collection、嵌套 Folder、Environment、CSV/JSON 数据、Iterations、Delay、Concurrency 和 Stop-on-error，支持开始、暂停、恢复、取消与实时结果。调度器负责 Delay，JoinError 记为失败请求，并发任务不写回共享脚本变量。SQLite migration 8 新增最多 100 条的持久 Run Ledger，异常退出遗留的运行在下次独占打开时标为 `interrupted`；GUI/MCP 可列表、详情、清理和重跑失败请求，GUI 可导出共享 `RunState` 的 JSON/HTML/JUnit 报告。拖拽式测试控制器仍未完成。 |
| 8 | M9 CLI Testing | Implemented。CLI 复用 Runner，支持 CSV/JSON、Iterations、Delay、Concurrency、Stop-on-error 与 JSON/HTML/JUnit 报告，集成测试覆盖字段内容。 |
| 9 | M10 WebSocket | Partial。已复用统一变量、HTTP Auth/Cookie 上下文和 GUI 订阅，支持连接/断开、Text/Binary/Ping/Pong、关闭码、generation 隔离、1,000 条有界历史、过滤、预览导出、自动重连和错误脱敏。Digest/NTLM/OAuth/SigV4 及 mTLS 尚未接入，保持显式拒绝。 |
| 10 | M6 GraphQL Explorer | 已完成 Schema Introspection、浏览、补全、诊断、错误定位和身份失效。Query Builder 属于增强项。 |
| 11 | M12 gRPC | 评估依赖，验收四种 RPC 模式和 TLS。 |
| 12 | M14 OpenAPI | 复用已有导入，增加 schema、校验、引用、示例和请求关联。 |
| 13 | M17 Git 协作 | 在单写者存储、Git 工作树及脱敏基础上处理结构化差异和冲突。 |
| 14 | M11 / M13 Socket.IO、MQTT | 通过独立协议适配器和本地服务验证。 |
| 15 | M15 Mock | 基于 M14 的 schema 和示例，提供独立、可取消的本地服务。 |
| 16 | M16 文档 | 基于集合与 schema，验收导出内容。 |
| 17 | M20 MCP Client | 复用成熟的 MCP 协议实现，验证 transport、发现、调用和取消。 |
| 18 | M21 AI Assistant | 依赖可复用的请求、响应和测试模型，为建议与执行建立可选入口。 |

M18 本地数据安全和 M19 MCP Server 随每项服务改动进入验收。M22–M25 的 UI 体验与各功能同步推进。跨入口一致性用同一组请求、环境和本地测试服务校验。性能在加入依赖、解析器或大数据路径前后对比。

Phase 2.1.2 closeout adds typed Cookie Store write results and bundled Public
Suffix validation, and replaces positional Postman row metadata matching with
stable local row IDs. The next expansion remains Postman history-file coverage,
Chai extension compatibility, and platform resource limits for the JavaScript
helper process.

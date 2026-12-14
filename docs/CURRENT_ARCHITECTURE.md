# Rustman 当前架构

Phase 2 基线为 `9abc58e41dcb03492dd8b39706d524dd135002f5`。本文记录当前 Phase 2 实现，完整开发约束见 [DEVELOPMENT.md](DEVELOPMENT.md)，未完成项以 [FEATURE_MATRIX.md](FEATURE_MATRIX.md) 为准。

```mermaid
flowchart TD
    GUI[iced GUI reducer] --> Service[rustman-service]
    CLI[rustman-cli] --> Service
    MCP[rustman-mcp] -->|独占数据目录| Service
    MCP -->|桌面持有写锁| IPC[rustman-ipc]
    IPC --> Service
    Service --> Core[rustman-core]
    Service --> Http[rustman-http]
    Service --> Script[rustman-script]
    Service --> PostmanJS[rustman-postman-js / QuickJS]
    Service --> Store[rustman-store]
    GUI --> Formats[rustman-formats]
    CLI --> Formats
    Service --> Formats
    GUI --> Git[rustman-git]
    GUI --> Update[rustman-update]
    GUI -->|WebSocket 订阅| Http
    Store --> SQLite[(SQLite)]
    Git --> Tree[(Git 工作树)]
```

- **领域**。`rustman-core` 持有 `Request`、`SavedRequest`、`ResolvedRequest`、Collection、Group、Environment、History，以及传输、脚本和存储端口。保留旧版请求 JSON 的字段与默认值。Core 与 GUI 分离。
- **请求**。GUI `app/request_ops.rs`、CLI Runner、MCP RPC 汇入 `Service::send_saved`。服务依次执行原生与 Postman 请求前脚本、统一解析、HTTP 传输、请求后测试和可选历史保存。`pm.sendRequest` 仍汇入同一管线并跳过递归用户脚本，但会清除调用请求与 Collection 的认证，只接受脚本显式提供的凭据。Runner 的控制状态与 SSE 会话由 Service 持有，GUI 只显示引擎结果。
- **格式**。`rustman-formats` 负责 cURL、HTTPie、Postman、OpenAPI、原生 JSON。`FormatRegistry` 识别集合文件。GUI 还有 URL 导入与刷新流程，服务和 CLI 调用同一转换器，各入口的导入落盘、结果呈现和环境选择仍有差异。
- **持久化**。`rustman-store` 通过目录锁保证单写者。GUI 和进程内 MCP 共用 `StoreThread`。请求及会话持久化为 JSON，集合、文件夹和环境使用 SQLite 表。Cookie Jar 与密钥分离，SQLite 保存 AES-256-GCM envelope，密钥进入操作系统凭据库。共享 Transport 使用严格 Cookie Provider：`Secure` 只允许 `https`，包括回环地址。Postman Cookie Jar 写入携带 Secure、HttpOnly、HostOnly/Domain、Path、expiry/session 和 SameSite，查询及清理走原生 URL 匹配。Git 是版本层，凭据剥离后写入独立工作树。
- **Runner 与 SSE**。Runner 在调度器中维持启动间隔，按 sequence 记录结果，并把 JoinError 变成失败请求。单 Worker 按顺序持久化脚本变量。显式并发使用隔离 Environment 并禁止 Collection/Global 写回。完成的 `RunState` 经诊断脱敏后写入 SQLite Run Ledger，最多保留 100 条；异常退出遗留的 `running` 由下一次独占打开标为 `interrupted`。逐请求响应通过 `history_id` 链接普通 History，避免复制正文。GUI、MCP 和报告 renderer 共用 `RunState`、`RunResult` 与 `RunHistorySummary`。SSE 解析器对行缓冲、单事件内容、单流和全局 64 会话保留总和分别设限；重连、失败终止和取消由 Service 生命周期统一管理。
- **WebSocket**。GUI 使用 generation 标识每次连接，旧订阅的 Handshake 与帧事件不会写入新连接。握手在 reducer 中只生成瞬时 Header，使用统一 `VariableContext` 和原生 Cookie Jar 快照，Secret Header 不进入 Session。传输层限制 Text/Binary/Ping 指令，返回结构化关闭码和脱敏网络错误；GUI 维持有界消息历史、过滤、导出、Ping 与可选指数退避重连。
- **测试**。`rustman-testkit` 提供临时目录、JSON 对比和本地 HTTP 测试服务。`src/golden_tests.rs` 固定旧版本读写格式；各 crate 涵盖传输、导入、SQLite、Git、CLI 和 MCP。GUI 基准位于 `src/app/boot/bench.rs`。本次执行记录见 [功能矩阵](FEATURE_MATRIX.md)。

Application Service 是唯一业务执行边界。后续功能继续扩展既有入口和端口，避免让 GUI、CLI、MCP 各自处理解析、认证、脚本、Runner 或网络发送。

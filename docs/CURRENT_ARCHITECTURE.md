# Rustman 当前架构

基线为 `misswell/rustman` 的 `master`，提交 `21cd8280197488423fb7b8d0530e299bcfe5d656`。2026-12-11 执行 `git fetch --all --prune` 后，本地与 `origin/master` 一致，上游 `25eed9a` 已包含在本地历史中。工作区另有用户未跟踪的 `CLAUDE.md`。本文记录改造前的架构。完整开发约束见 [DEVELOPMENT.md](DEVELOPMENT.md)。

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
- **请求**。GUI `app/request_ops.rs`、CLI runner、MCP RPC 汇入 `Service::send_saved`。服务依次执行请求前脚本、统一解析、HTTP 传输、请求后测试和可选历史保存。GUI 处理任务取消、过期结果和显示。WebSocket 使用独立的 GUI 订阅，主要请求脚本与报告走 HTTP 流程。
- **格式**。`rustman-formats` 负责 cURL、HTTPie、Postman、OpenAPI、原生 JSON。`FormatRegistry` 识别集合文件。GUI 还有 URL 导入与刷新流程，服务和 CLI 调用同一转换器，各入口的导入落盘、结果呈现和环境选择仍有差异。
- **持久化**。`rustman-store` 通过目录锁保证单写者。GUI 和进程内 MCP 共用 `StoreThread`。请求及会话持久化为 JSON，集合、文件夹和环境使用 SQLite 表。Git 是版本层，凭据剥离后写入独立工作树。CLI 能读取同一目录，临时执行创建内存服务。
- **测试**。`rustman-testkit` 提供临时目录、JSON 对比和本地 HTTP 测试服务。`src/golden_tests.rs` 固定旧版本读写格式；各 crate 涵盖传输、导入、SQLite、Git、CLI 和 MCP。GUI 基准位于 `src/app/boot/bench.rs`。本次执行记录见 [功能矩阵](FEATURE_MATRIX.md)。

实现在这里已具备 Application Service。后续功能扩展其既有入口和端口，避免让 GUI、CLI、MCP 各自处理解析、认证和 HTTP 发送。

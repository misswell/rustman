# Rustman 基线功能矩阵

对应 [架构基线](CURRENT_ARCHITECTURE.md)。Implemented 指现有实现与该行基础行为相符，Partial 指存在可用实现但任务书要求仍有缺口。Missing 指未找到对应入口。Broken 指现有承诺出现已复现故障。Unverified 指证据不足以做结论。源码与测试用例的存在和本机实际执行结果分别记录。

| 模块 | 状态 | 代码和现有测试证据 | 基线差距 |
| --- | --- | --- | --- |
| HTTP | Partial | `rustman-http/src/transport.rs` 实现 `HttpTransport`。桌面端「发送并保存」沿用共享发送流程，流式写入完整正文，显示进度并支持取消。真实 TLS ALPN 测试覆盖 HTTP/2。SSE 网络读取独立于普通 Body Preview，达到预览或事件缓存上限后仍继续消费流；单行、单事件、字段累积、事件数和总交付字节均有界，支持原始事件、CR/LF/CRLF、UTF-8 安全截断、实时变量脱敏和立即断开。`wire.rs` 验证 11 MiB SSE 后仍收到末尾标记事件。`response_download.rs` 验证单次发送、预览上限和失败时的文件保护。 | SSE 自动重连策略及 MCP 实时流尚未完成。 |
| Auth | Implemented | GUI、CLI、MCP 共用发送流程。Digest 支持 SHA-256、MD5、`qop=auth` 和无 `qop` 质询。NTLM 在单一 HTTP/1.1 连接上完成探测、Negotiate 和 Authenticate，再发送用户的缓冲请求体；cURL `--ntlm` 可导入凭据。OAuth 2.0 支持授权码、PKCE、客户端凭据和令牌刷新。OAuth 1.0 使用已有凭据进行 RFC 5849 HMAC-SHA1 签名。AWS Signature V4 覆盖标准请求和 S3 固定向量。mTLS 按 HTTPS 源选择客户端证书。 | NTLM 不组合不安全证书模式、匹配的 mTLS 或 multipart；它绕过代理和连接池，并返回重定向而不重放请求。cURL 导出不支持 NTLM。 |
| Request body | Partial | JSON、Text、XML、HTML、GraphQL、Raw Binary、Form-data 和 URL Encoded 共用 `BodyType`、`BodyKind` 与解析后的 `ResolvedBody`。文件路径只作为单次发送的本机能力，多文件、大文件流式上传、进度和取消通过有界 64 KiB 分块实现；Git、默认导出、cURL 和 MCP 输出只保留文件名。JSON/XML 请求与响应都可格式化，XML 混合内容保持行内输出以免改变发送文本。 | GraphQL Explorer 仍待补齐。 |
| Environment | Implemented | `variables.rs` 的单一 `VariableContext` 同时供原生脚本和请求字段使用；局部、迭代、环境、集合、全局和请求覆盖支持递归、循环/未定义/深度诊断及直接出现的动态变量。只有启用的请求字段能阻止发送；敏感值及其传递引用会从 URL、脚本输入、日志、响应、实时 SSE、历史、默认 cURL/Postman 和 MCP 默认输出脱敏，并覆盖 URL、JSON 与常见 Base64 表示。GUI、CLI、MCP 共用 service。 | 脚本宿主写入集合或全局作用域仍待 M7；GUI 尚无专门编辑 Local/Iteration 的 Runner 界面。 |
| Collection | Implemented | `domain/group.rs` 的 `ImportedCollection::from_parts`，GUI `app/tree.rs`，`rustman-store/tests/workspace.rs`。Postman Collection variables 只保存在 collection 私有元数据并从 Collection scope 解析，不再复制成 Environment；环境缺少同名项时回退到 Collection。 | 旧版本已创建的合成 Environment 保留兼容，不自动删除；脚本写 Collection scope 仍待 M7。 |
| Import | Partial | cURL parser、`import/postman.rs`、`import/swagger.rs`、`FormatRegistry`；`rustman-formats/tests/fuzz_import.rs` 与真实格式 fixture。Postman 脚本、示例、描述、集合变量和动态认证可从 GUI 独立查看编辑；Collection variables 留在 Collection scope，原始元数据默认私有。 | Importing a Postman collection into an existing target keeps the target's metadata and warns that source collection variables are not merged. OpenAPI 完整 schema 及 security schemes. |
| Export | Partial | `native_export`、`postman::export`、`curl::export`；`src/golden_tests.rs` 和 `fuzz_curl.rs`。 | Postman 附加字段、来源和脚本回写。 |
| Script | Partial | `rustman_core::script::{prepare,run_tests}`、`rustman-script::Engine`；`rustman-service/tests/service.rs::scripts_run_the_way_the_gui_runs_them`。 | JavaScript、`pm.*`、Promise、受控异步调用。 |
| GraphQL | Partial | `Body::GraphQl`、`resolved.rs` 编译 query 和 variables，Postman 转换测试保留二者。 | Introspection、schema 文档、完成提示和错误定位。 |
| WebSocket | Partial | `rustman-http/src/websocket.rs`、GUI 的 `src/app/subscription.rs`；`rustman-http/tests/websocket.rs`。 | 完整认证、重连、帧交互、过滤、导出。 |
| History | Implemented | `rustman-store` 的 `HistoryStore`，`tests/storage.rs`；`rustman-service/tests/service.rs::history_keeps_response_snapshots_for_diffing`。 | 大响应按大小策略只保留预览或略去正文。 |
| CLI | Partial | `rustman-cli/src/source.rs` 加载集合、环境、本地设置和持久 Cookie jar；无 GUI 占用数据目录时安全写回运行中收到的持久 Cookie，GUI 占用时保持只读并明确提示。`tests/cli.rs` 用实际二进制发送并检查退出码。 | 数据驱动 Runner 配置、报告和重试完整工作流。 |
| MCP Server | Partial | `rustman-mcp/src/server.rs` 通过 service RPC；`tests/protocol.rs` 检查真实工具和传输协议。保存请求与 raw 请求都支持超时和重定向策略，环境写入可显式标记 secret。MCP 发送在整个请求、重定向和认证重试前后比较持久 Cookie jar，仅在变化时写一次 SQLite；200/401/500 的 Set-Cookie、重启重放和只读 warning 均有服务测试。Cookie 管理继续支持列举、写入、单条删除和清空，值默认脱敏且删除需确认。 | MCP 实时 SSE、CLI/MCP 文件能力契约及后续功能覆盖。 |
| Git | Partial | `rustman-git/src/vcs/`，GUI Source Control；`rustman-git/tests/vcs.rs` 验证 diff、工作树、秘密保留和文件完整性。 | 结构化冲突检测与合并解决界面。 |
| GUI | Partial | `src/ui/` 展示请求、响应与工作区；Raw Binary 和多文件选择、上传进度/取消、请求级超时/重定向、持久 Cookie jar 管理、SSE 实时事件与原文、JSON Tree/Diff、响应原文/格式化切换及 Postman 私有元数据编辑均有操作入口。 | 专业 Runner、SSE 自动重连和后续协议编辑交互。 |
| gRPC / MQTT / Socket.IO / MCP Client | Missing | 现有 HTTP transport 和 WebSocket 订阅，MCP 仅提供服务端入口。 | 各自协议实现与本地服务验收。 |

## 验证记录

基线 `21cd828` 为 28 个测试套件、994 项通过、0 项失败、12 项忽略。P1 整改后的 33 个测试目标上执行默认和无默认特性两套 `cargo test --workspace --all-targets`，分别有 1175 和 1168 项通过、0 项失败、14 项忽略。变量上下文、HTTP/2、SSE、上传、Cookie 持久化和更新安全测试均在全量测试中执行。库 crate 的 `cargo fmt --check` 与 Clippy `-D warnings` 通过。CPU-only 性能门禁由 CI 执行 Postman 2,000 请求解析和 10 MiB JSON 准备；本机本轮分别为 68.40 ms 和 714.92 ms。JavaScript 运行时技术验证记录在 [ADR](ADR-JAVASCRIPT-RUNTIME.md)，尚未加入产品二进制。

旧文件及导出的 golden 保持为兼容性依据。性能基准应在同一构建配置、同一平台用 `src/app/boot/bench.rs` 的场景对比。基线直接复制默认工作区时遇到套接字文件，无法取得该工作区的性能数据。

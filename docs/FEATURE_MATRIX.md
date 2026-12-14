# Rustman 基线功能矩阵

对应 [架构基线](CURRENT_ARCHITECTURE.md)。Implemented 指现有实现与该行基础行为相符，Partial 指存在可用实现但任务书要求仍有缺口。Missing 指未找到对应入口。Broken 指现有承诺出现已复现故障。Unverified 指证据不足以做结论。源码与测试用例的存在和本机实际执行结果分别记录。

| 模块 | 状态 | 代码和现有测试证据 | 基线差距 |
| --- | --- | --- | --- |
| HTTP | Implemented | `rustman-http/src/transport.rs` 实现 `HttpTransport`。桌面端流式保存正文并显示进度与取消。真实 TLS ALPN 测试覆盖 HTTP/2。SSE `push()` 逐字节扫描网络 Chunk，行缓冲、raw 和事件字段共享显式事件预算，支持跨 Chunk CR、LF、CRLF、UTF-8 安全截断、原始事件和实时变量脱敏。`wire.rs` 覆盖大 Chunk、11 MiB 流、欠响应和取消。 | 无。 |
| Auth | Implemented | GUI、CLI、MCP 共用发送流程。Digest 支持 SHA-256、MD5、`qop=auth` 和无 `qop` 质询。NTLM 在单一 HTTP/1.1 连接上完成探测、Negotiate 和 Authenticate，再发送用户的缓冲请求体；cURL `--ntlm` 可导入凭据。OAuth 2.0 支持授权码、PKCE、客户端凭据和令牌刷新。OAuth 1.0 使用已有凭据进行 RFC 5849 HMAC-SHA1 签名。AWS Signature V4 覆盖标准请求和 S3 固定向量。mTLS 按 HTTPS 源选择客户端证书。 | NTLM 不组合不安全证书模式、匹配的 mTLS 或 multipart；它绕过代理和连接池，并返回重定向而不重放请求。cURL 导出不支持 NTLM。 |
| Cookie storage | Implemented | SQLite migration 7 新增 `secure_blobs`。Cookie Jar 使用 AES-256-GCM、随机密钥和每次新 Nonce。密钥只存操作系统凭据库，SQLite 只保存版本化 envelope。Session autosave 不写 Cookie 明文，旧 `http_cookies_json` 在同一事务内迁移并清除。共享 Transport、NTLM、Postman 视图和脚本清理统一使用原生 domain/path/expiry/Secure/HostOnly 匹配；Secure 严格只发往 HTTPS。`pm.cookies.jar().set` 传播 Secure、HttpOnly、HostOnly/Domain、Path、expiry/session 与 SameSite，Session Cookie 不写持久层。 | macOS Keychain 原生 set/read/delete 已于 2026-12-14 实际执行通过。Windows Credential Manager 与 Linux Secret Service 当前环境未实测，保持 Unverified，编译或普通 CI 不计为原生验收。 |
| Environment | Implemented | `variables.rs` 的单一 `VariableContext` 同时供原生脚本、Postman 脚本和请求字段使用。局部、迭代、环境、集合、全局和请求覆盖支持递归、循环、未定义和深度诊断。敏感值及传递引用从 URL、脚本输入、日志、响应、SSE、历史和默认导出脱敏。Runner 支持 CSV/JSON Iteration 数据。 | 无。 |
| Collection | Implemented | `domain/group.rs` 的 `ImportedCollection::from_parts`、GUI tree 和 workspace storage tests。Postman Collection variables 只保存在 collection 私有元数据并从 Collection scope 解析。Postman 脚本写入会更新该元数据并立即落盘，后续请求可见。 | 旧版本已创建的合成 Environment 保留兼容，不自动删除。 |
| Import | Partial | cURL parser、`import/postman.rs`、`import/swagger.rs`、`FormatRegistry`；`rustman-formats/tests/fuzz_import.rs` 与真实格式 fixture。Postman 脚本、示例、描述、集合变量和动态认证可保留；禁用事件保存但不执行；启用/禁用脚本数和原始变量行数进入导入报告；标准 binary `file.src` 路径可导入，编辑 URL/Header/Body 后未知兄弟字段和行扩展仍保留。Collection variables 留在 Collection scope，原始元数据默认私有。 | Importing a Postman collection into an existing target keeps the target's metadata and warns that source collection variables are not merged. OpenAPI 完整 schema 及 security schemes. |
| Export | Partial | `native_export`、`postman::export`、`curl::export`；`src/golden_tests.rs` 和 `fuzz_curl.rs`。 | Postman 附加字段、来源和脚本回写。 |
| Script | Partial | 原生 `rustman-script::Engine` 保持默认。`rustman-postman-js` 按需创建有界 QuickJS worker，支持 Postman 事件顺序和禁用事件跳过、第一批 `pm.*`、同步与异步 `pm.test`、Promise/async-await、真实 `pm.sendRequest` 和 Cookie API。Chai 覆盖深度相等、嵌套/own property、include、length、数值、类型、regex、keys、members、oneOf、predicate、throw、否定及响应状态/header/body 断言；未知断言显式失败。`pm.cookies.jar()` 的 get/getAll/set/unset/clear 支持 callback 与 Promise，按原生 URL domain/path/Secure/HostOnly 过滤并写入共享加密 Cookie Jar；创建时可传播 Secure、HttpOnly、HostOnly/Domain、Path、expiry/session 和 SameSite。Cookie 值与脚本新设 Cookie 均脱敏。`pm.sendRequest` 不继承父请求或 Collection 认证，使用调用瞬间的有效变量、原生 Cookie、请求级网络超时和共享取消；JS CPU 预算独立于网络等待。Runner 轮次通过 `pm.info.iteration` 暴露。 | Chai 插件和极少用扩展语法、独立进程级 FFI 崩溃隔离尚未实现。 |
| GraphQL | Implemented | `Body::GraphQl`、共享 service introspection、Schema 文档模型、补全、诊断和服务端 `locations/path`。GUI 有加载、刷新、类型与字段浏览、候选插入和文档。Schema 身份覆盖 URL、Params、Headers、认证、Environment、全局变量和继承元数据，变化时取消旧任务并清空缓存，结果再校验身份和 generation。 | 可视化 Query Builder、语法高亮和跨重启 Schema 缓存属于增强项。 |
| WebSocket | Partial | `rustman-http/src/websocket.rs`、GUI 的 `src/app/subscription.rs`；`rustman-http/tests/websocket.rs`。 | 完整认证、重连、帧交互、过滤、导出。 |
| History | Implemented | `rustman-store` 的 `HistoryStore`，`tests/storage.rs`；`rustman-service/tests/service.rs::history_keeps_response_snapshots_for_diffing`。 | 大响应按大小策略只保留预览或略去正文。 |
| CLI | Implemented | `rustman-cli` 使用共享 Runner Engine，自身不再维护发送循环。保留旧参数，并支持 Iterations、CSV/JSON Data、Delay、Concurrency、Stop-on-error、JSON/HTML/JUnit 报告和 Output。测试覆盖 iteration、日志、断言和三类报告内容。 | Pause/Resume 保持 GUI 交互能力，CLI 支持取消和失败停止。 |
| MCP Server | Implemented | 通过 service RPC 提供请求、Cookie、Runner 与报告工具。新增 `start_sse_stream`、`poll_sse_stream`、`cancel_sse_stream`，立即返回 stream_id，轮询 parsed/raw 事件、连接状态、截断与 Last-Event-ID。最多保留 64 个会话；事件构造、单流保留、单次轮询和全部会话保留字节分别有界。重连可取消，第二次连接失败进入终止状态。自动重连默认关闭，仅无请求体 GET 可显式启用一次安全重放，POST 被拒绝。 | MCP 使用有界轮询，不依赖客户端支持 server-initiated progress notification。 |
| Git | Partial | `rustman-git/src/vcs/`，GUI Source Control；`rustman-git/tests/vcs.rs` 验证 diff、工作树、秘密保留和文件完整性。 | 结构化冲突检测与合并解决界面。 |
| GUI | Partial | Collection Runner 可选择 Collection、嵌套 Folder、Environment、CSV/JSON 数据文件、Iterations、Delay、Concurrency 和 Stop-on-error，支持开始、暂停、恢复和取消，并显示共享 Runner 的实时进度、逐请求测试、日志、错误与摘要。调度器负责启动间隔；JoinError 记为失败请求；并发任务不写回共享脚本变量。Cookie 编辑异步加密落库，GraphQL Explorer 与 Postman 私有元数据有操作入口。 | 运行历史持久化、拖拽式 If/Else/Loop 测试控制器和断言筛选。 |
| gRPC / MQTT / Socket.IO / MCP Client | Missing | 现有 HTTP transport 和 WebSocket 订阅，MCP 仅提供服务端入口。 | 各自协议实现与本地服务验收。 |

## 验证记录

基线 `21cd828` 为 28 个测试套件、994 项通过、0 项失败、12 项忽略。Phase 2.1.1 门禁为 36 个测试套件，默认特性 1266 通过，无默认特性 1259 通过，两者均 0 失败、15 忽略。Workspace 严格 Clippy `-D warnings` 与 `cargo fmt --all -- --check` 通过。macOS Keychain 原生往返测试另行执行通过；Windows 与 Linux 原生凭据库仍未实测。JavaScript 运行时决策和仅设计未实现的进程隔离见 [ADR](ADR-JAVASCRIPT-RUNTIME.md)。

旧文件及导出的 golden 保持为兼容性依据。性能基准应在同一构建配置、同一平台用 `src/app/boot/bench.rs` 的场景对比。基线直接复制默认工作区时遇到套接字文件，无法取得该工作区的性能数据。

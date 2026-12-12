# Rustman 基线功能矩阵

对应 [架构基线](CURRENT_ARCHITECTURE.md)。Implemented 指现有实现与该行基础行为相符，Partial 指存在可用实现但任务书要求仍有缺口。Missing 指未找到对应入口。Broken 指现有承诺出现已复现故障。Unverified 指证据不足以做结论。源码与测试用例的存在和本机实际执行结果分别记录。

| 模块 | 状态 | 代码和现有测试证据 | 基线差距 |
| --- | --- | --- | --- |
| HTTP | Partial | `rustman-http/src/transport.rs` 实现 `HttpTransport`。桌面端「发送并保存」沿用共享发送流程，流式写入完整正文，显示进度并支持取消。`response_download.rs` 验证单次发送、预览上限和失败时的文件保护。 | HTTP/2 和 SSE 验收。 |
| Auth | Implemented | GUI、CLI、MCP 共用发送流程。Digest 支持 SHA-256、MD5、`qop=auth` 和无 `qop` 质询。NTLM 在单一 HTTP/1.1 连接上完成探测、Negotiate 和 Authenticate，再发送用户的缓冲请求体；cURL `--ntlm` 可导入凭据。OAuth 2.0 支持授权码、PKCE、客户端凭据和令牌刷新。OAuth 1.0 使用已有凭据进行 RFC 5849 HMAC-SHA1 签名。AWS Signature V4 覆盖标准请求和 S3 固定向量。mTLS 按 HTTPS 源选择客户端证书。 | NTLM 不组合不安全证书模式、匹配的 mTLS 或 multipart；它绕过代理和连接池，并返回重定向而不重放请求。cURL 导出不支持 NTLM。 |
| Request body | Partial | JSON、Text、XML、HTML、GraphQL、Form-data 和 URL Encoded 共用 `BodyType`、`BodyKind` 与解析后的 `ResolvedBody`。JSON/XML 请求与 JSON/XML 响应都可格式化，XML 混合内容保持行内输出以免改变发送文本。XML/HTML 使用编辑器高亮并分别默认发送 `application/xml` 和 `text/html`；Postman、cURL 和 HTTPie 导入保留类型。 | Raw Binary、GraphQL Explorer、文件上传进度和大文件取消仍待补齐。 |
| Environment | Implemented | `variables.rs` 实现局部、迭代、环境、集合、全局和请求覆盖；支持递归、循环/未定义/深度诊断及常用动态变量。GUI、CLI、MCP 共用 service；单测和 `service::variable_scopes_resolve_once_through_the_shared_send_pipeline` 验证优先级及原值不变。 | 脚本宿主在解析后写入集合或全局作用域仍待 M7；GUI 尚无专门编辑 Local/Iteration 的 Runner 界面。 |
| Collection | Implemented | `domain/group.rs` 的 `ImportedCollection::from_parts`，GUI `app/tree.rs`，`rustman-store/tests/workspace.rs`。 | 后续集合变量、脚本、Auth 和 schema 要扩展该模型。 |
| Import | Partial | cURL parser、`import/postman.rs`、`import/swagger.rs`、`FormatRegistry`；`rustman-formats/tests/fuzz_import.rs` 与真实格式 fixture。 | Postman 脚本、示例和保真迁移；OpenAPI 完整 schema 及 security schemes。 |
| Export | Partial | `native_export`、`postman::export`、`curl::export`；`src/golden_tests.rs` 和 `fuzz_curl.rs`。 | Postman 附加字段、来源和脚本回写。 |
| Script | Partial | `rustman_core::script::{prepare,run_tests}`、`rustman-script::Engine`；`rustman-service/tests/service.rs::scripts_run_the_way_the_gui_runs_them`。 | JavaScript、`pm.*`、Promise、受控异步调用。 |
| GraphQL | Partial | `Body::GraphQl`、`resolved.rs` 编译 query 和 variables，Postman 转换测试保留二者。 | Introspection、schema 文档、完成提示和错误定位。 |
| WebSocket | Partial | `rustman-http/src/websocket.rs`、GUI 的 `src/app/subscription.rs`；`rustman-http/tests/websocket.rs`。 | 完整认证、重连、帧交互、过滤、导出。 |
| History | Implemented | `rustman-store` 的 `HistoryStore`，`tests/storage.rs`；`rustman-service/tests/service.rs::history_keeps_response_snapshots_for_diffing`。 | 大响应按大小策略只保留预览或略去正文。 |
| CLI | Partial | `rustman-cli/src/source.rs` 加载集合和环境，`tests/cli.rs` 用实际二进制发送并检查退出码。 | 数据驱动 Runner 配置、报告和重试完整工作流。 |
| MCP Server | Partial | `rustman-mcp/src/server.rs` 通过 service RPC；`tests/protocol.rs` 检查真实工具和传输协议。 | 后续功能覆盖、统一跨入口契约验收。 |
| Git | Partial | `rustman-git/src/vcs/`，GUI Source Control；`rustman-git/tests/vcs.rs` 验证 diff、工作树、秘密保留和文件完整性。 | 结构化冲突检测与合并解决界面。 |
| GUI | Partial | `src/ui/` 展示请求、响应与工作区；`src/app/update/request.rs`、`save_dialog/tests.rs` 驱动正常编辑与保存。 | 专业 Runner、流式显示和后续协议及编辑交互。 |
| gRPC / MQTT / Socket.IO / MCP Client | Missing | 现有 HTTP transport 和 WebSocket 订阅，MCP 仅提供服务端入口。 | 各自协议实现与本地服务验收。 |

## 验证记录

基线 `21cd828` 为 28 个测试套件、994 项通过、0 项失败、12 项忽略。M4 XML 请求/响应格式化切片执行默认与 `--no-default-features` 两套 `cargo test --workspace --all-targets`，分别有 1123 和 1116 项通过、0 项失败、12 项忽略；31 个测试套件全部通过。库 crate 的 `cargo fmt --check` 与 Clippy `-D warnings` 通过。

旧文件及导出的 golden 保持为兼容性依据。性能基准应在同一构建配置、同一平台用 `src/app/boot/bench.rs` 的场景对比。基线直接复制默认工作区时遇到套接字文件，无法取得该工作区的性能数据。

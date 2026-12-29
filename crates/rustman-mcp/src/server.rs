//! The MCP tool, resource and prompt surface.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResponse, CallToolResult, ContentBlock, GetPromptRequestParams, GetPromptResult,
    Implementation, InitializeResult, ListPromptsResult, ListResourceTemplatesResult,
    ListResourcesResult, PaginatedRequestParams, Prompt, PromptArgument, PromptMessage,
    ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, ResourceTemplate, Role, ServerCapabilities,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ErrorData as McpError, ServerHandler, tool, tool_handler, tool_router};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::backend::{Backend, ToolError};
use crate::schema::*;

/// Instruction text a client shows its model after `initialize`.
const INSTRUCTIONS: &str = "\
RustmanX is a native API client (this server also serves Rustman, which \
shares the same workspace): saved requests, environments and history. Use list_requests/get_request to \
find a request, send_request to run it (pre-request scripts, environment \
variables and test scripts all run exactly as in the GUI), and run_collection \
or run_requests for batches. Read tools are always allowed; writes need \
Read Write permission, and secrets stay masked unless Full Access is enabled. \
Every tool result carries structured JSON in structuredContent.";

/// The MCP server: tools over the resolved backend.
#[derive(Clone)]
pub struct RustmanServer {
    backend: Backend,
}

impl RustmanServer {
    pub fn new(backend: Backend) -> Self {
        Self { backend }
    }

    pub fn backend(&self) -> &Backend {
        &self.backend
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, ToolError> {
        self.backend.call(method, params).await
    }

    async fn dispatch<T: Serialize>(&self, method: &str, input: &T) -> CallToolResult {
        let params = match serde_json::to_value(input) {
            Ok(params) => params,
            Err(error) => {
                return CallToolResult::structured_error(json!({
                    "error": {
                        "code": "invalid_argument",
                        "message": format!("couldn't encode the arguments: {error}"),
                    }
                }));
            }
        };
        match self.call(method, params).await {
            Ok(value) => CallToolResult::structured(value),
            Err(error) => CallToolResult::structured_error(json!({
                "error": { "code": error.code, "message": error.message }
            })),
        }
    }
}

#[tool_router]
impl RustmanServer {
    // -- Requests -----------------------------------------------------------

    #[tool(
        name = "batch_create_requests",
        description = "Create 1–500 requests atomically. Each item takes create_request fields. Returns IDs in input order."
    )]
    async fn batch_create_requests(
        &self,
        Parameters(input): Parameters<BatchCreate>,
    ) -> CallToolResult {
        self.dispatch("requests.batch_create", &input).await
    }

    #[tool(
        name = "batch_update_requests",
        description = "Update or rename 1–500 requests atomically. Each item takes update_request fields. Omitted fields are preserved."
    )]
    async fn batch_update_requests(
        &self,
        Parameters(input): Parameters<BatchUpdate>,
    ) -> CallToolResult {
        self.dispatch("requests.batch_update", &input).await
    }

    #[tool(
        name = "batch_move_requests",
        description = "Move 1–500 requests atomically. Each item takes move_request fields."
    )]
    async fn batch_move_requests(
        &self,
        Parameters(input): Parameters<BatchMove>,
    ) -> CallToolResult {
        self.dispatch("requests.batch_move", &input).await
    }

    #[tool(
        name = "preview_import",
        description = "Preview a collection document, duplicates, file attachments and warnings without writing. Use the same arguments to import ApiPost."
    )]
    async fn preview_import(
        &self,
        Parameters(input): Parameters<MigrationInput>,
    ) -> CallToolResult {
        self.dispatch("import.preview", &input).await
    }

    #[tool(
        name = "import_apipost",
        description = "Import ApiPost project or saved HTTP records JSON. Returns a persistent batch_id for rollback."
    )]
    async fn import_apipost(
        &self,
        Parameters(input): Parameters<MigrationInput>,
    ) -> CallToolResult {
        self.dispatch("import.apipost", &input).await
    }

    #[tool(
        name = "list_import_batches",
        description = "List import batches newest first. Modified batches cannot be rolled back."
    )]
    async fn list_import_batches(
        &self,
        Parameters(input): Parameters<ListCollectionsInput>,
    ) -> CallToolResult {
        self.dispatch("import.batches", &input).await
    }

    #[tool(
        name = "rollback_import",
        description = "Remove one unmodified import batch. Requires confirm=true. Never removes a pre-existing destination."
    )]
    async fn rollback_import(
        &self,
        Parameters(input): Parameters<RollbackInput>,
    ) -> CallToolResult {
        self.dispatch("import.rollback", &input).await
    }

    #[tool(
        name = "list_requests",
        description = "List saved requests, optionally within a collection or folder or matching a query. Secrets stay masked unless include_secrets is true in full_access mode."
    )]
    async fn list_requests(
        &self,
        Parameters(input): Parameters<ListRequestsInput>,
    ) -> CallToolResult {
        self.dispatch("requests.list", &input).await
    }

    #[tool(
        name = "get_request",
        description = "Get one saved request with its auth, headers, params and scripts."
    )]
    async fn get_request(&self, Parameters(input): Parameters<GetRequestInput>) -> CallToolResult {
        self.dispatch("requests.get", &input).await
    }

    #[tool(
        name = "create_request",
        description = "Create a saved request in a collection or folder."
    )]
    async fn create_request(
        &self,
        Parameters(input): Parameters<CreateRequestInput>,
    ) -> CallToolResult {
        self.dispatch("requests.create", &input).await
    }

    #[tool(
        name = "update_request",
        description = "Change the named fields of a saved request; unnamed fields are left alone."
    )]
    async fn update_request(
        &self,
        Parameters(input): Parameters<UpdateRequestInput>,
    ) -> CallToolResult {
        self.dispatch("requests.update", &input).await
    }

    #[tool(
        name = "delete_request",
        description = "Delete a saved request. Requires confirm=true."
    )]
    async fn delete_request(
        &self,
        Parameters(input): Parameters<DeleteRequestInput>,
    ) -> CallToolResult {
        self.dispatch("requests.delete", &input).await
    }

    #[tool(
        name = "duplicate_request",
        description = "Copy a request next to the original, with an optional new name."
    )]
    async fn duplicate_request(
        &self,
        Parameters(input): Parameters<DuplicateRequestInput>,
    ) -> CallToolResult {
        self.dispatch("requests.duplicate", &input).await
    }

    #[tool(
        name = "search_requests",
        description = "Search saved requests by name, URL or method."
    )]
    async fn search_requests(
        &self,
        Parameters(input): Parameters<SearchRequestsInput>,
    ) -> CallToolResult {
        self.dispatch("requests.search", &input).await
    }

    #[tool(
        name = "send_request",
        description = "Send a saved request: environment substitution, the global and request pre-request scripts, the HTTP call and test scripts all run as in the GUI. History is recorded by default. Response secrets stay masked unless include_secrets is true in full_access mode."
    )]
    async fn send_request(
        &self,
        Parameters(input): Parameters<SendRequestInput>,
    ) -> CallToolResult {
        self.dispatch("requests.send", &input).await
    }

    #[tool(
        name = "send_raw_request",
        description = "Send a request assembled from raw parts without saving it. The global pre-request script still runs."
    )]
    async fn send_raw_request(
        &self,
        Parameters(input): Parameters<SendRawRequestInput>,
    ) -> CallToolResult {
        self.dispatch("requests.send_raw", &input).await
    }

    #[tool(
        name = "start_sse_stream",
        description = "Open a bounded SSE stream and return a stream_id immediately. Poll with poll_sse_stream while the network connection remains open. Events are redacted by default. Automatic reconnect must be requested explicitly and is rejected when no safe replacement policy exists."
    )]
    async fn start_sse_stream(
        &self,
        Parameters(input): Parameters<StartSseStreamInput>,
    ) -> CallToolResult {
        self.dispatch("streams.start", &input).await
    }

    #[tool(
        name = "poll_sse_stream",
        description = "Return parsed and raw SSE events after the given sequence, plus connection, truncation, Last-Event-ID and terminal status. Use next_after for the next call."
    )]
    async fn poll_sse_stream(
        &self,
        Parameters(input): Parameters<PollSseStreamInput>,
    ) -> CallToolResult {
        self.dispatch("streams.poll", &input).await
    }

    #[tool(
        name = "cancel_sse_stream",
        description = "Cancel an open SSE stream and release its network resources."
    )]
    async fn cancel_sse_stream(
        &self,
        Parameters(input): Parameters<CancelSseStreamInput>,
    ) -> CallToolResult {
        self.dispatch("streams.cancel", &input).await
    }

    #[tool(
        name = "get_last_response",
        description = "The last response this process kept in memory for a request, if any."
    )]
    async fn get_last_response(
        &self,
        Parameters(input): Parameters<GetLastResponseInput>,
    ) -> CallToolResult {
        self.dispatch("requests.last_response", &input).await
    }

    #[tool(
        name = "capture_response_value",
        description = "Extract a JSON path from a request's last response and save it as an environment variable without returning the value. Use this to keep a login token while Read Write permission still masks secrets."
    )]
    async fn capture_response_value(
        &self,
        Parameters(input): Parameters<CaptureResponseValueInput>,
    ) -> CallToolResult {
        self.dispatch("requests.capture_response_value", &input)
            .await
    }

    // -- Collections and folders -------------------------------------------

    #[tool(
        name = "list_collections",
        description = "List collections, oldest first."
    )]
    async fn list_collections(
        &self,
        Parameters(input): Parameters<ListCollectionsInput>,
    ) -> CallToolResult {
        self.dispatch("collections.list", &input).await
    }

    #[tool(
        name = "get_collection",
        description = "Get a collection with its folders and requests in tree order."
    )]
    async fn get_collection(
        &self,
        Parameters(input): Parameters<GetCollectionInput>,
    ) -> CallToolResult {
        self.dispatch("collections.get", &input).await
    }

    #[tool(name = "create_collection", description = "Create a collection.")]
    async fn create_collection(
        &self,
        Parameters(input): Parameters<CreateCollectionInput>,
    ) -> CallToolResult {
        self.dispatch("collections.create", &input).await
    }

    #[tool(name = "update_collection", description = "Rename a collection.")]
    async fn update_collection(
        &self,
        Parameters(input): Parameters<UpdateCollectionInput>,
    ) -> CallToolResult {
        self.dispatch("collections.update", &input).await
    }

    #[tool(
        name = "delete_collection",
        description = "Delete a collection with every folder and request inside it. Requires confirm=true."
    )]
    async fn delete_collection(
        &self,
        Parameters(input): Parameters<DeleteCollectionInput>,
    ) -> CallToolResult {
        self.dispatch("collections.delete", &input).await
    }

    #[tool(
        name = "list_groups",
        description = "List folders, optionally only those in one collection."
    )]
    async fn list_groups(&self, Parameters(input): Parameters<ListGroupsInput>) -> CallToolResult {
        self.dispatch("groups.list", &input).await
    }

    #[tool(
        name = "create_group",
        description = "Create a folder in a collection or folder."
    )]
    async fn create_group(
        &self,
        Parameters(input): Parameters<CreateGroupInput>,
    ) -> CallToolResult {
        self.dispatch("groups.create", &input).await
    }

    #[tool(name = "update_group", description = "Rename a folder.")]
    async fn update_group(
        &self,
        Parameters(input): Parameters<UpdateGroupInput>,
    ) -> CallToolResult {
        self.dispatch("groups.update", &input).await
    }

    #[tool(
        name = "delete_group",
        description = "Delete a folder with everything inside it. Requires confirm=true."
    )]
    async fn delete_group(
        &self,
        Parameters(input): Parameters<DeleteGroupInput>,
    ) -> CallToolResult {
        self.dispatch("groups.delete", &input).await
    }

    #[tool(
        name = "move_request",
        description = "Move a request into a collection or folder, optionally at a new position."
    )]
    async fn move_request(
        &self,
        Parameters(input): Parameters<MoveRequestInput>,
    ) -> CallToolResult {
        self.dispatch("requests.move", &input).await
    }

    // -- Environments -------------------------------------------------------

    #[tool(name = "list_environments", description = "List environments.")]
    async fn list_environments(
        &self,
        Parameters(input): Parameters<ListEnvironmentsInput>,
    ) -> CallToolResult {
        self.dispatch("environments.list", &input).await
    }

    #[tool(
        name = "get_environment",
        description = "Get an environment and its variables."
    )]
    async fn get_environment(
        &self,
        Parameters(input): Parameters<GetEnvironmentInput>,
    ) -> CallToolResult {
        self.dispatch("environments.get", &input).await
    }

    #[tool(name = "create_environment", description = "Create an environment.")]
    async fn create_environment(
        &self,
        Parameters(input): Parameters<CreateEnvironmentInput>,
    ) -> CallToolResult {
        self.dispatch("environments.create", &input).await
    }

    #[tool(
        name = "update_environment",
        description = "Rename an environment and/or replace its variables."
    )]
    async fn update_environment(
        &self,
        Parameters(input): Parameters<UpdateEnvironmentInput>,
    ) -> CallToolResult {
        self.dispatch("environments.update", &input).await
    }

    #[tool(
        name = "delete_environment",
        description = "Delete an environment. Requires confirm=true."
    )]
    async fn delete_environment(
        &self,
        Parameters(input): Parameters<DeleteEnvironmentInput>,
    ) -> CallToolResult {
        self.dispatch("environments.delete", &input).await
    }

    #[tool(
        name = "activate_environment",
        description = "Make one environment active; omit id to deactivate all."
    )]
    async fn activate_environment(
        &self,
        Parameters(input): Parameters<ActivateEnvironmentInput>,
    ) -> CallToolResult {
        self.dispatch("environments.activate", &input).await
    }

    #[tool(
        name = "get_environment_variables",
        description = "The variables of one environment. Values are masked unless include_secrets is true in full_access mode."
    )]
    async fn get_environment_variables(
        &self,
        Parameters(input): Parameters<GetEnvironmentVariablesInput>,
    ) -> CallToolResult {
        self.dispatch("environments.variables", &input).await
    }

    #[tool(
        name = "set_environment_variable",
        description = "Set or replace one variable in an environment. Set secret=true so default reads keep the value masked."
    )]
    async fn set_environment_variable(
        &self,
        Parameters(input): Parameters<SetEnvironmentVariableInput>,
    ) -> CallToolResult {
        self.dispatch("environments.set_variable", &input).await
    }

    #[tool(
        name = "delete_environment_variable",
        description = "Delete one variable from an environment. Requires confirm=true."
    )]
    async fn delete_environment_variable(
        &self,
        Parameters(input): Parameters<DeleteEnvironmentVariableInput>,
    ) -> CallToolResult {
        self.dispatch("environments.delete_variable", &input).await
    }

    // -- Cookies ------------------------------------------------------------

    #[tool(
        name = "list_cookies",
        description = "List the shared persistent cookie jar. Values are masked unless include_secrets is true in full_access mode."
    )]
    async fn list_cookies(
        &self,
        Parameters(input): Parameters<ListCookiesInput>,
    ) -> CallToolResult {
        self.dispatch("cookies.list", &input).await
    }

    #[tool(
        name = "set_cookie",
        description = "Store or replace one cookie from a Set-Cookie value for an HTTP or HTTPS origin."
    )]
    async fn set_cookie(&self, Parameters(input): Parameters<SetCookieInput>) -> CallToolResult {
        self.dispatch("cookies.set", &input).await
    }

    #[tool(
        name = "delete_cookie",
        description = "Delete one cookie by domain, path and name. Requires confirm=true."
    )]
    async fn delete_cookie(
        &self,
        Parameters(input): Parameters<DeleteCookieInput>,
    ) -> CallToolResult {
        self.dispatch("cookies.delete", &input).await
    }

    #[tool(
        name = "clear_cookies",
        description = "Delete every stored cookie. Requires confirm=true."
    )]
    async fn clear_cookies(
        &self,
        Parameters(input): Parameters<ClearCookiesInput>,
    ) -> CallToolResult {
        self.dispatch("cookies.clear", &input).await
    }

    // -- Runs ---------------------------------------------------------------

    #[tool(
        name = "run_collection",
        description = "Start an asynchronous run of a collection (or one folder). Returns a run_id for get_test_results/get_run_report; poll them while the run is going."
    )]
    async fn run_collection(
        &self,
        Parameters(input): Parameters<RunCollectionInput>,
    ) -> CallToolResult {
        self.dispatch("runs.collection", &input).await
    }

    #[tool(
        name = "run_group",
        description = "Start an asynchronous run of one folder and everything in it."
    )]
    async fn run_group(&self, Parameters(input): Parameters<RunGroupInput>) -> CallToolResult {
        self.dispatch("runs.group", &input).await
    }

    #[tool(
        name = "run_requests",
        description = "Start an asynchronous run of specific saved requests."
    )]
    async fn run_requests(
        &self,
        Parameters(input): Parameters<RunRequestsInput>,
    ) -> CallToolResult {
        self.dispatch("runs.requests", &input).await
    }

    #[tool(
        name = "run_test",
        description = "Run one request's test script against a fresh response."
    )]
    async fn run_test(&self, Parameters(input): Parameters<RunTestInput>) -> CallToolResult {
        self.dispatch("runs.test", &input).await
    }

    #[tool(
        name = "get_test_results",
        description = "Per-request test results of a run started by run_*."
    )]
    async fn get_test_results(&self, Parameters(input): Parameters<RunIdInput>) -> CallToolResult {
        self.dispatch("runs.results", &input).await
    }

    #[tool(
        name = "get_run_report",
        description = "The rolled-up report of a run: counts, failures and timing."
    )]
    async fn get_run_report(&self, Parameters(input): Parameters<RunIdInput>) -> CallToolResult {
        self.dispatch("runs.report", &input).await
    }

    #[tool(
        name = "cancel_run",
        description = "Cancel a running batch; requests already in flight finish or abort."
    )]
    async fn cancel_run(&self, Parameters(input): Parameters<CancelRunInput>) -> CallToolResult {
        self.dispatch("runs.cancel", &input).await
    }

    #[tool(
        name = "list_run_history",
        description = "List the bounded, durable Collection Runner history."
    )]
    async fn list_run_history(
        &self,
        Parameters(input): Parameters<ListRunHistoryInput>,
    ) -> CallToolResult {
        self.dispatch("runs.history", &input).await
    }

    #[tool(
        name = "get_run_history_detail",
        description = "Load one durable run with per-request assertions, diagnostics and response history ids."
    )]
    async fn get_run_history_detail(
        &self,
        Parameters(input): Parameters<RunIdInput>,
    ) -> CallToolResult {
        self.dispatch("runs.history_detail", &input).await
    }

    #[tool(
        name = "clear_run_history",
        description = "Delete every finished Run Ledger record. Requires confirm=true."
    )]
    async fn clear_run_history(
        &self,
        Parameters(input): Parameters<ClearRunHistoryInput>,
    ) -> CallToolResult {
        self.dispatch("runs.history_clear", &input).await
    }

    #[tool(
        name = "rerun_failed_run",
        description = "Start a new run containing only the failed requests from a durable run."
    )]
    async fn rerun_failed_run(
        &self,
        Parameters(input): Parameters<RerunFailedInput>,
    ) -> CallToolResult {
        self.dispatch("runs.rerun_failed", &input).await
    }

    // -- History ------------------------------------------------------------

    #[tool(name = "list_history", description = "List recent history entries.")]
    async fn list_history(
        &self,
        Parameters(input): Parameters<ListHistoryInput>,
    ) -> CallToolResult {
        self.dispatch("history.list", &input).await
    }

    #[tool(
        name = "get_history_detail",
        description = "The request and recorded response snapshot of one history entry. Secrets stay masked unless include_secrets is true in full_access mode."
    )]
    async fn get_history_detail(
        &self,
        Parameters(input): Parameters<GetHistoryDetailInput>,
    ) -> CallToolResult {
        self.dispatch("history.detail", &input).await
    }

    #[tool(
        name = "compare_responses",
        description = "Diff two history entries (ids), or the kept last responses by passing last:<request id>."
    )]
    async fn compare_responses(
        &self,
        Parameters(input): Parameters<CompareResponsesInput>,
    ) -> CallToolResult {
        self.dispatch("history.compare", &input).await
    }

    #[tool(
        name = "clear_history",
        description = "Delete every history entry. Requires confirm=true."
    )]
    async fn clear_history(
        &self,
        Parameters(input): Parameters<ClearHistoryInput>,
    ) -> CallToolResult {
        self.dispatch("history.clear", &input).await
    }

    // -- Import and export --------------------------------------------------

    #[tool(
        name = "import_curl",
        description = "Import a cURL command as a saved request."
    )]
    async fn import_curl(&self, Parameters(input): Parameters<ImportCurlInput>) -> CallToolResult {
        self.dispatch("import.curl", &input).await
    }

    #[tool(
        name = "export_curl",
        description = "Render a saved request as a cURL command, with the active environment substituted unless another is named."
    )]
    async fn export_curl(&self, Parameters(input): Parameters<ExportCurlInput>) -> CallToolResult {
        self.dispatch("export.curl", &input).await
    }

    #[tool(
        name = "import_postman_collection",
        description = "Import a Postman collection or standalone environment JSON document and return its compatibility report."
    )]
    async fn import_postman_collection(
        &self,
        Parameters(input): Parameters<ImportPostmanInput>,
    ) -> CallToolResult {
        self.dispatch("import.postman", &input).await
    }

    #[tool(
        name = "export_postman_collection",
        description = "Export a collection as Postman collection JSON."
    )]
    async fn export_postman_collection(
        &self,
        Parameters(input): Parameters<ExportPostmanInput>,
    ) -> CallToolResult {
        self.dispatch("export.postman", &input).await
    }

    #[tool(
        name = "import_openapi",
        description = "Import an OpenAPI 3.x or Swagger 2.0 document (JSON or YAML) as a collection."
    )]
    async fn import_openapi(
        &self,
        Parameters(input): Parameters<ImportOpenApiInput>,
    ) -> CallToolResult {
        self.dispatch("import.openapi", &input).await
    }

    #[tool(
        name = "export_openapi",
        description = "Export a collection as an OpenAPI 3.0 document."
    )]
    async fn export_openapi(
        &self,
        Parameters(input): Parameters<ExportOpenApiInput>,
    ) -> CallToolResult {
        self.dispatch("export.openapi", &input).await
    }

    // -- Diagnostics --------------------------------------------------------

    #[tool(
        name = "compare_environments",
        description = "Diff the variables of two environments."
    )]
    async fn compare_environments(
        &self,
        Parameters(input): Parameters<CompareEnvironmentsInput>,
    ) -> CallToolResult {
        self.dispatch("diagnostics.compare_environments", &input)
            .await
    }

    #[tool(
        name = "validate_openapi",
        description = "Parse an OpenAPI/Swagger document and report its operations and structural problems."
    )]
    async fn validate_openapi(
        &self,
        Parameters(input): Parameters<ValidateOpenApiInput>,
    ) -> CallToolResult {
        self.dispatch("diagnostics.validate_openapi", &input).await
    }

    #[tool(
        name = "check_api_schema",
        description = "Send a saved request or GET a URL and validate the JSON response against a JSON Schema subset (type, required, properties, items, enum)."
    )]
    async fn check_api_schema(
        &self,
        Parameters(input): Parameters<CheckApiSchemaInput>,
    ) -> CallToolResult {
        self.dispatch("diagnostics.check_schema", &input).await
    }

    #[tool(
        name = "generate_test_cases",
        description = "Derive ready-to-edit test-script assertions for a saved request from its last response."
    )]
    async fn generate_test_cases(
        &self,
        Parameters(input): Parameters<GenerateTestCasesInput>,
    ) -> CallToolResult {
        self.dispatch("diagnostics.generate_tests", &input).await
    }

    #[tool(
        name = "analyze_response",
        description = "Summarize a response: status, timing, headers, body type, JSON shape."
    )]
    async fn analyze_response(
        &self,
        Parameters(input): Parameters<AnalyzeResponseInput>,
    ) -> CallToolResult {
        self.dispatch("diagnostics.analyze", &input).await
    }

    #[tool(
        name = "benchmark_request",
        description = "Send a request N times sequentially and report timing statistics. Needs full_access and confirm: true."
    )]
    async fn benchmark_request(
        &self,
        Parameters(input): Parameters<BenchmarkRequestInput>,
    ) -> CallToolResult {
        self.dispatch("diagnostics.benchmark", &input).await
    }

    #[tool(
        name = "run_load_test",
        description = "Send a bounded concurrent load test (at most 1000 requests, 32 at a time) and report throughput and status counts. Needs full_access and confirm: true."
    )]
    async fn run_load_test(
        &self,
        Parameters(input): Parameters<RunLoadTestInput>,
    ) -> CallToolResult {
        self.dispatch("diagnostics.load_test", &input).await
    }
}

fn resource_value(uri: &str, value: &Value) -> ReadResourceResult {
    let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_owned());
    ReadResourceResult::new(vec![
        ResourceContents::text(text, uri).with_mime_type("application/json"),
    ])
}

fn missing_resource(uri: &str) -> McpError {
    McpError::resource_not_found(format!("no such resource: {uri}"), None)
}

fn prompt_argument(name: &str, description: &str, required: bool) -> PromptArgument {
    PromptArgument::new(name)
        .with_description(description)
        .with_required(required)
}

fn prompt_text(name: &str, arguments: &Map<String, Value>) -> Result<String, McpError> {
    let get = |key: &str| {
        arguments
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let required = |key: &str| {
        let value = get(key);
        if value.trim().is_empty() {
            Err(McpError::invalid_params(
                format!("prompt '{name}' needs the '{key}' argument"),
                None,
            ))
        } else {
            Ok(value)
        }
    };
    Ok(match name {
        "debug_api" => {
            let request = required("request_id")?;
            format!(
                "Debug request {request} in Rustman. Call get_request for it, then send_request \
                 and compare the response with the test results and any script_error. Check the \
                 environment variables with get_environment_variables, inspect history with \
                 list_history, and propose the smallest concrete fix. Never print secret values."
            )
        }
        "test_api" => {
            let request = required("request_id")?;
            format!(
                "Write and run tests for request {request}. Read its current test_script, derive \
                 assertions from a fresh response (generate_test_cases can seed them), update the \
                 request with update_request, then run_test and report every pass and failure."
            )
        }
        "test_collection" => {
            let collection = required("collection_id")?;
            format!(
                "Test collection {collection}. List its requests and folders, run_collection with \
                 a sensible concurrency, then poll get_run_report until it finishes. Group failures \
                 by request and point at the assertion or script that failed."
            )
        }
        "compare_environments" => {
            let left = required("left")?;
            let right = required("right")?;
            format!(
                "Compare Rustman environments {left} and {right} with compare_environments. \
                 Explain which variables differ, which look like credentials (mask them), and \
                 whether a request would resolve to the same URL and auth in both."
            )
        }
        "analyze_api_response" => {
            let target = if get("history_id").is_empty() {
                format!("request_id={}", required("request_id")?)
            } else {
                format!("history_id={}", get("history_id"))
            };
            format!(
                "Analyze the Rustman response at {target} with analyze_response. Cover status, \
                 timing, content type, JSON shape, pagination or error fields, and what to check next."
            )
        }
        "generate_api_collection" => {
            let description = required("description")?;
            format!(
                "Turn this API description into a Rustman collection: {description}. Create the \
                 collection with create_collection, add folders with create_group, add requests \
                 with create_request, and use set_environment_variable for variables that differ \
                 per environment. Prefer {{variable}} placeholders over literal secrets, then \
                 verify with send_request."
            )
        }
        other => {
            return Err(McpError::invalid_params(
                format!("unknown prompt '{other}'"),
                None,
            ));
        }
    })
}

#[tool_handler]
impl ServerHandler for RustmanServer {
    fn get_info(&self) -> InitializeResult {
        InitializeResult::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_prompts()
                .build(),
        )
        .with_server_info(Implementation::new("rustman", env!("CARGO_PKG_VERSION")))
        .with_instructions(INSTRUCTIONS)
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        Ok(ListResourcesResult::with_all_items(vec![
            Resource::new("rustman://collections", "collections")
                .with_description("Every collection, oldest first")
                .with_mime_type("application/json"),
            Resource::new("rustman://environments", "environments")
                .with_description("Every environment, with credentials masked")
                .with_mime_type("application/json"),
            Resource::new("rustman://history/recent", "recent history")
                .with_description("The fifty most recent history entries")
                .with_mime_type("application/json"),
        ]))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        Ok(ListResourceTemplatesResult::with_all_items(vec![
            ResourceTemplate::new("rustman://collections/{id}", "collection")
                .with_description("One collection with its folders and requests")
                .with_mime_type("application/json"),
            ResourceTemplate::new("rustman://requests/{id}", "request")
                .with_description("One saved request, credentials masked")
                .with_mime_type("application/json"),
            ResourceTemplate::new("rustman://runs/{id}", "run")
                .with_description("One collection run and its per-request results")
                .with_mime_type("application/json"),
        ]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        let uri = request.uri.as_str();
        let value = match uri {
            "rustman://collections" => self
                .call("collections.list", json!({}))
                .await
                .map_err(|error| McpError::internal_error(error.message, None))?,
            "rustman://environments" => self
                .call("environments.list", json!({"include_secrets": false}))
                .await
                .map_err(|error| McpError::internal_error(error.message, None))?,
            "rustman://history/recent" => self
                .call("history.list", json!({"limit": 50}))
                .await
                .map_err(|error| McpError::internal_error(error.message, None))?,
            _ => {
                if let Some(id) = uri.strip_prefix("rustman://collections/") {
                    self.call("collections.get", json!({"id": id}))
                        .await
                        .map_err(|_| missing_resource(uri))?
                } else if let Some(id) = uri.strip_prefix("rustman://requests/") {
                    self.call("requests.get", json!({"id": id}))
                        .await
                        .map_err(|_| missing_resource(uri))?
                } else if let Some(id) = uri.strip_prefix("rustman://runs/") {
                    self.call("runs.report", json!({"run_id": id}))
                        .await
                        .map_err(|_| missing_resource(uri))?
                } else {
                    return Err(missing_resource(uri));
                }
            }
        };
        Ok(resource_value(uri, &value).into())
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        Ok(ListPromptsResult::with_all_items(vec![
            Prompt::new(
                "debug_api",
                Some("Diagnose one request end to end"),
                Some(vec![prompt_argument(
                    "request_id",
                    "Saved request id",
                    true,
                )]),
            ),
            Prompt::new(
                "test_api",
                Some("Write and run tests for one request"),
                Some(vec![prompt_argument(
                    "request_id",
                    "Saved request id",
                    true,
                )]),
            ),
            Prompt::new(
                "test_collection",
                Some("Run and report a whole collection"),
                Some(vec![prompt_argument(
                    "collection_id",
                    "Collection id",
                    true,
                )]),
            ),
            Prompt::new(
                "compare_environments",
                Some("Compare two environments"),
                Some(vec![
                    prompt_argument("left", "First environment id", true),
                    prompt_argument("right", "Second environment id", true),
                ]),
            ),
            Prompt::new(
                "analyze_api_response",
                Some("Explain one response"),
                Some(vec![
                    prompt_argument("request_id", "Saved request id", false),
                    prompt_argument("history_id", "History entry id", false),
                ]),
            ),
            Prompt::new(
                "generate_api_collection",
                Some("Build a collection from an API description"),
                Some(vec![prompt_argument(
                    "description",
                    "The API or endpoints to model",
                    true,
                )]),
            ),
        ]))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::GetPromptResponse, McpError> {
        let arguments = request.arguments.unwrap_or_default();
        let text = prompt_text(&request.name, &arguments)?;
        Ok(GetPromptResult::new(vec![PromptMessage::new(
            Role::User,
            ContentBlock::text(text),
        )])
        .with_description(format!("Rustman prompt '{}'", request.name))
        .into())
    }
}

#[allow(dead_code)]
fn _response_type_is_used(_: CallToolResponse) {}

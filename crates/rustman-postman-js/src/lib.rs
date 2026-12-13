//! Sandboxed Postman JavaScript execution.
//!
//! Each call creates a short-lived `QuickJS` runtime. Scripts have no file,
//! process, module or ambient network APIs. The only host surface is the
//! explicit `pm` object installed by the bootstrap. This first compatibility
//! slice covers variables, request/response views, tests and common assertions.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use rquickjs::{CatchResultExt as _, CaughtError};

const MAX_SOURCE_BYTES: usize = 256 * 1024;
const HEAP_LIMIT_BYTES: usize = 32 * 1024 * 1024;
const STACK_LIMIT_BYTES: usize = 512 * 1024;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VariableScopes {
    pub environment: BTreeMap<String, String>,
    pub collection: BTreeMap<String, String>,
    pub globals: BTreeMap<String, String>,
    pub variables: BTreeMap<String, String>,
    pub iteration_data: BTreeMap<String, String>,
    pub secret_keys: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RequestView {
    pub method: String,
    pub url: String,
    pub headers: Vec<Header>,
    pub body: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResponseView {
    pub code: u16,
    pub status: String,
    pub response_time: u64,
    pub headers: Vec<Header>,
    pub body: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subrequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<Header>,
    pub body: String,
}

pub type SubrequestFuture =
    Pin<Box<dyn Future<Output = Result<ResponseView, String>> + Send + 'static>>;
pub type SubrequestHandler =
    Arc<dyn Fn(Subrequest, CancellationToken) -> SubrequestFuture + Send + Sync>;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScriptInfo {
    pub event_name: String,
    pub iteration: u64,
    pub request_name: String,
    pub request_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CookieView {
    pub domain: String,
    pub path: String,
    pub name: String,
    pub value: String,
    pub secure: bool,
    pub http_only: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScriptInput {
    pub scopes: VariableScopes,
    pub request: RequestView,
    pub response: Option<ResponseView>,
    pub cookies: Vec<CookieView>,
    pub info: ScriptInfo,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    pub name: String,
    pub passed: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptOutput {
    pub environment_set: BTreeMap<String, String>,
    pub environment_unset: Vec<String>,
    pub collection_set: BTreeMap<String, String>,
    pub collection_unset: Vec<String>,
    pub globals_set: BTreeMap<String, String>,
    pub globals_unset: Vec<String>,
    pub variables_set: BTreeMap<String, String>,
    pub variables_unset: Vec<String>,
    pub cookies_set: BTreeMap<String, String>,
    pub cookies_unset: Vec<String>,
    pub request_method: Option<String>,
    pub request_url: Option<String>,
    pub request_headers: Option<Vec<Header>>,
    pub request_body: Option<String>,
    pub tests: Vec<TestResult>,
    pub logs: Vec<LogEntry>,
    pub error: Option<String>,
}

#[derive(Debug, Error)]
pub enum ScriptError {
    #[error("Postman script is larger than 256 KiB")]
    SourceTooLarge,
    #[error("Postman script timed out or was cancelled")]
    Timeout,
    #[error("Postman script exhausted its memory or stack budget")]
    ResourceLimit,
    #[error("Postman script failed: {0}")]
    Exception(String),
    #[error("Postman script worker failed: {0}")]
    Worker(String),
}

/// Execute one Postman script in a short-lived, bounded `QuickJS` runtime.
///
/// The blocking `QuickJS` call runs on Tokio's blocking pool. Store, transport
/// and UI code remain outside the sandbox.
pub async fn execute(
    input: ScriptInput,
    source: String,
    cancel: CancellationToken,
    timeout: Duration,
) -> Result<ScriptOutput, ScriptError> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(ScriptError::SourceTooLarge);
    }
    let timeout = timeout.min(DEFAULT_TIMEOUT);
    tokio::task::spawn_blocking(move || execute_blocking(&input, &source, &cancel, timeout))
        .await
        .map_err(|error| ScriptError::Worker(error.to_string()))?
}

/// Execute a Postman script with the explicit asynchronous subrequest bridge.
///
/// Hosts never expose a generic network primitive. Every `pm.sendRequest`
/// goes through this callback, which the application service wires to its
/// normal send pipeline.
pub async fn execute_with_subrequests(
    input: ScriptInput,
    source: String,
    cancel: CancellationToken,
    timeout: Duration,
    handler: SubrequestHandler,
) -> Result<ScriptOutput, ScriptError> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(ScriptError::SourceTooLarge);
    }
    let timeout = timeout.min(DEFAULT_TIMEOUT);
    let worker_cancel = cancel.child_token();
    tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| ScriptError::Worker(error.to_string()))?;
        runtime.block_on(execute_async(
            &input,
            &source,
            worker_cancel,
            timeout,
            Some(handler),
        ))
    })
    .await
    .map_err(|error| ScriptError::Worker(error.to_string()))?
}

#[allow(clippy::too_many_lines)]
async fn execute_async(
    input: &ScriptInput,
    source: &str,
    cancel: CancellationToken,
    timeout: Duration,
    handler: Option<SubrequestHandler>,
) -> Result<ScriptOutput, ScriptError> {
    let runtime =
        rquickjs::AsyncRuntime::new().map_err(|error| ScriptError::Exception(error.to_string()))?;
    runtime.set_memory_limit(HEAP_LIMIT_BYTES).await;
    runtime.set_max_stack_size(STACK_LIMIT_BYTES).await;
    let started = Instant::now();
    let interrupt_cancel = cancel.clone();
    runtime
        .set_interrupt_handler(Some(Box::new(move || {
            interrupt_cancel.is_cancelled() || started.elapsed() > timeout
        })))
        .await;
    let input =
        serde_json::to_string(input).map_err(|error| ScriptError::Exception(error.to_string()))?;
    let code = format!(
        "{}\nconst __rustmanUser = (async () => {{\n{source}\n\
         await Promise.all(globalThis.__rustmanPendingTests || []);\n\
         }})().catch(error => {{\n\
         __rustmanState.error = String(error && (error.stack || error.message) || error);\n\
         }});\n__rustmanUser;",
        bootstrap(&input)
    );
    let context = rquickjs::AsyncContext::full(&runtime)
        .await
        .map_err(|error| classify(error.to_string(), started, timeout, false))?;
    let execution_cancel = cancel.clone();
    let execution = context.async_with(async |ctx| {
        if let Some(handler) = handler {
            let function = rquickjs::Function::new(
                ctx.clone(),
                rquickjs::prelude::Async(move |payload: String| {
                    let handler = handler.clone();
                    let cancel = execution_cancel.clone();
                    async move {
                        if cancel.is_cancelled() {
                            return Err(rquickjs::Error::new_from_js_message(
                                "Rustman",
                                "sendRequest",
                                "the script was cancelled",
                            ));
                        }
                        let request: Subrequest = serde_json::from_str(&payload).map_err(|_| {
                            rquickjs::Error::new_from_js_message(
                                "Rustman",
                                "sendRequest",
                                "the request object is invalid",
                            )
                        })?;
                        let response = handler(request, cancel).await.map_err(|message| {
                            rquickjs::Error::new_from_js_message("Rustman", "sendRequest", message)
                        })?;
                        serde_json::to_string(&response).map_err(|_| {
                            rquickjs::Error::new_from_js_message(
                                "Rustman",
                                "sendRequest",
                                "the response could not be represented",
                            )
                        })
                    }
                }),
            )
            .map_err(|error| classify(error.to_string(), started, timeout, false))?;
            ctx.globals()
                .set("__rustmanHostSendRequest", function)
                .map_err(|error| classify(error.to_string(), started, timeout, false))?;
        }
        let promise: rquickjs::Promise<'_> =
            ctx.eval(code.as_str()).catch(&ctx).map_err(|error| {
                classify(
                    caught_message(error),
                    started,
                    timeout,
                    cancel.is_cancelled(),
                )
            })?;
        promise
            .into_future::<()>()
            .await
            .catch(&ctx)
            .map_err(|error| {
                classify(
                    caught_message(error),
                    started,
                    timeout,
                    cancel.is_cancelled(),
                )
            })?;
        ctx.eval::<String, _>(
            "__rustmanState.request_method = globalThis.pm.request.method;\
                 __rustmanState.request_url = globalThis.pm.request.url;\
                 __rustmanState.request_headers = globalThis.pm.request.headers;\
                 __rustmanState.request_body = globalThis.pm.request.body;\
                 JSON.stringify(__rustmanState)",
        )
        .catch(&ctx)
        .map_err(|error| {
            classify(
                caught_message(error),
                started,
                timeout,
                cancel.is_cancelled(),
            )
        })
    });
    let output = match tokio::time::timeout(timeout, execution).await {
        Ok(Ok(result)) => result?,
        Ok(Err(error)) => return Err(ScriptError::Worker(error.to_string())),
        Err(_) => {
            cancel.cancel();
            return Err(ScriptError::Timeout);
        }
    };
    decode_output(&output, started, timeout)
}

fn execute_blocking(
    input: &ScriptInput,
    source: &str,
    cancel: &CancellationToken,
    timeout: Duration,
) -> Result<ScriptOutput, ScriptError> {
    let runtime =
        rquickjs::Runtime::new().map_err(|error| ScriptError::Exception(error.to_string()))?;
    runtime.set_memory_limit(HEAP_LIMIT_BYTES);
    runtime.set_max_stack_size(STACK_LIMIT_BYTES);
    let started = Instant::now();
    let interrupt_cancel = cancel.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || {
        interrupt_cancel.is_cancelled() || started.elapsed() > timeout
    })));
    let input =
        serde_json::to_string(input).map_err(|error| ScriptError::Exception(error.to_string()))?;
    let code = format!(
        "{}\nconst __rustmanUser = (async () => {{\n{source}\n\
         await Promise.all(globalThis.__rustmanPendingTests || []);\n\
         }})().catch(error => {{\n\
         __rustmanState.error = String(error && (error.stack || error.message) || error);\n\
         }});\n__rustmanUser;",
        bootstrap(&input)
    );
    let context = rquickjs::Context::full(&runtime)
        .map_err(|error| classify(error.to_string(), started, timeout, false))?;
    context.with(|ctx| {
        let promise: rquickjs::Promise<'_> =
            ctx.eval(code.as_str()).catch(&ctx).map_err(|error| {
                classify(
                    caught_message(error),
                    started,
                    timeout,
                    cancel.is_cancelled(),
                )
            })?;
        promise.finish::<()>().catch(&ctx).map_err(|error| {
            classify(
                caught_message(error),
                started,
                timeout,
                cancel.is_cancelled(),
            )
        })?;
        Ok::<(), ScriptError>(())
    })?;
    let output = context.with(|ctx| {
        ctx.eval::<String, _>(
            "__rustmanState.request_method = globalThis.pm.request.method;\
                 __rustmanState.request_url = globalThis.pm.request.url;\
                 __rustmanState.request_headers = globalThis.pm.request.headers;\
                 __rustmanState.request_body = globalThis.pm.request.body;\
                 JSON.stringify(__rustmanState)",
        )
        .catch(&ctx)
        .map_err(|error| {
            classify(
                caught_message(error),
                started,
                timeout,
                cancel.is_cancelled(),
            )
        })
    })?;
    decode_output(&output, started, timeout)
}

fn caught_message(error: CaughtError<'_>) -> String {
    match error {
        CaughtError::Error(error) => error.to_string(),
        CaughtError::Exception(error) => {
            let message = error.message();
            let stack = error.stack();
            match (message, stack) {
                (Some(message), Some(stack)) if !stack.contains(&message) => {
                    format!("{message}\n{stack}")
                }
                (Some(message), _) => message,
                (_, Some(stack)) => stack,
                _ => error.to_string(),
            }
        }
        CaughtError::Value(value) => format!("{value:?}"),
    }
}

fn decode_output(
    output: &str,
    started: Instant,
    timeout: Duration,
) -> Result<ScriptOutput, ScriptError> {
    let parsed: ScriptOutput =
        serde_json::from_str(output).map_err(|error| ScriptError::Exception(error.to_string()))?;
    if parsed
        .error
        .as_deref()
        .is_some_and(|error| error.is_empty() || error == "null")
    {
        return Err(ScriptError::Timeout);
    }
    if started.elapsed() > timeout {
        return Err(ScriptError::Timeout);
    }
    Ok(parsed)
}

fn classify(message: String, started: Instant, timeout: Duration, cancelled: bool) -> ScriptError {
    if cancelled
        || started.elapsed() > timeout
        || message.to_ascii_lowercase().contains("dead lock")
    {
        return ScriptError::Timeout;
    }
    let lower = message.to_ascii_lowercase();
    if lower.trim().is_empty()
        || lower.contains("out of memory")
        || lower.contains("memory")
        || lower.contains("stack")
        || lower.contains("interrupted")
    {
        ScriptError::ResourceLimit
    } else {
        ScriptError::Exception(message)
    }
}

#[allow(clippy::too_many_lines)]
fn bootstrap(input: &str) -> String {
    format!(
        r#"
"use strict";
const __input = {input};
globalThis.__rustmanState = {{
  environment_set: {{}}, environment_unset: [],
  collection_set: {{}}, collection_unset: [],
  globals_set: {{}}, globals_unset: [],
  variables_set: {{}}, variables_unset: [],
  cookies_set: {{}}, cookies_unset: [],
  request_method: null, request_url: null, request_headers: null, request_body: null,
  tests: [], logs: [], error: null
}};
globalThis.__rustmanPendingTests = [];
const __request = {{
  method: __input.request.method,
  url: __input.request.url,
  headers: __input.request.headers.slice(),
  body: __input.request.body,
  addHeader(key, value) {{
    this.headers.push({{ key: String(key), value: String(value) }});
  }},
  removeHeader(key) {{
    const lower = String(key).toLowerCase();
    this.headers = this.headers.filter(h => h.key.toLowerCase() !== lower);
  }},
  upsertHeader(key, value) {{
    const lower = String(key).toLowerCase();
    this.headers = this.headers.filter(h => h.key.toLowerCase() !== lower);
    this.addHeader(key, value);
  }}
}};
function __scope(name, setKey, unsetKey) {{
  const values = __input.scopes[name] || {{}};
  const local = Object.assign({{}}, values);
  return {{
    get(key) {{ return Object.prototype.hasOwnProperty.call(local, key) ? local[key] : undefined; }},
    set(key, value) {{
      const text = String(value);
      local[key] = text;
      __rustmanState[setKey][String(key)] = text;
    }},
    unset(key) {{ delete local[key]; __rustmanState[unsetKey].push(String(key)); }},
    has(key) {{ return Object.prototype.hasOwnProperty.call(local, key); }},
    toObject() {{ return Object.assign({{}}, local); }}
  }};
}}
const __environment = __scope("environment", "environment_set", "environment_unset");
const __collection = __scope("collection", "collection_set", "collection_unset");
const __globals = __scope("globals", "globals_set", "globals_unset");
const __locals = __scope("variables", "variables_set", "variables_unset");
const __iteration = Object.assign({{}}, __input.scopes.iteration_data || {{}});
function __hostOf(url) {{
  const match = String(url || "").match(/^[a-z][a-z0-9+.-]*:\/\/([^/?#]+)/i);
  if (!match) return "";
  const authority = match[1].replace(/^.*@/, "");
  return authority.startsWith("[") ? authority.slice(1, authority.indexOf("]")) : authority.split(":")[0].toLowerCase();
}}
function __requestHost() {{ return __hostOf(__input.request.url); }}
function __cookieMatches(cookie) {{
  const host = __requestHost();
  const domain = String(cookie.domain || "").replace(/^\./, "").toLowerCase();
  return !!host && (host === domain || host.endsWith("." + domain));
}}
const __cookieValues = Object.assign({{}}, __input.cookies
  .filter(__cookieMatches)
  .reduce((all, cookie) => {{ all[cookie.name] = cookie.value; return all; }}, {{}}));
const __allVariables = function() {{
  return Object.assign({{}}, __input.scopes.globals, __input.scopes.collection,
    __input.scopes.environment, __iteration, __input.scopes.variables,
    __rustmanState.globals_set, __rustmanState.collection_set, __rustmanState.environment_set,
    __rustmanState.variables_set);
}};
function __pushLog(level, values) {{
  const total = __rustmanState.logs.length;
  if (total >= 256) return;
  const message = Array.from(values).map(value => {{
    if (typeof value === "string") return value;
    try {{ return JSON.stringify(value); }} catch (_) {{ return String(value); }}
  }}).join(" ");
  if (message.length > 65536) return;
  __rustmanState.logs.push({{ level, message }});
}}
globalThis.console = {{
  log(...v) {{ __pushLog("log", v); }},
  info(...v) {{ __pushLog("info", v); }},
  warn(...v) {{ __pushLog("warn", v); }},
  error(...v) {{ __pushLog("error", v); }}
}};
function __expect(actual) {{
  const api = {{
    equal(expected, message) {{
      if (actual !== expected) throw new Error(message || `expected ${{actual}} to equal ${{expected}}`);
      return api;
    }},
    eql(expected, message) {{
      if (JSON.stringify(actual) !== JSON.stringify(expected)) throw new Error(message || "values are not deeply equal");
      return api;
    }},
    include(expected, message) {{
      if (typeof actual === "string" ? !actual.includes(expected) : !actual.includes(expected)) throw new Error(message || `expected ${{actual}} to include ${{expected}}`);
      return api;
    }},
    property(name, message) {{
      if (actual == null || !(name in Object(actual))) throw new Error(message || `expected property ${{name}}`);
      return api;
    }}
  }};
  api.to = api; api.be = api; api.have = api;
  Object.defineProperty(api, "exist", {{ get() {{ if (actual == null) throw new Error("expected value to exist"); return api; }} }});
  Object.defineProperty(api, "ok", {{ get() {{ if (!actual) throw new Error("expected value to be truthy"); return api; }} }});
  Object.defineProperty(api, "true", {{ get() {{ if (actual !== true) throw new Error("expected true"); return api; }} }});
  Object.defineProperty(api, "false", {{ get() {{ if (actual !== false) throw new Error("expected false"); return api; }} }});
  return api;
}}
function __headerList(value) {{
  if (!value) return [];
  if (Array.isArray(value)) return value.map(h => ({{
    key: String(h.key || h.name || ""),
    value: String(h.value ?? "")
  }})).filter(h => h.key);
  return Object.keys(value).map(key => ({{ key, value: String(value[key]) }}));
}}
function __buildResponse(source) {{
  const response = {{
    headers: __headerList(source.headers),
    text() {{ return String(source.body ?? ""); }},
    json() {{ return JSON.parse(String(source.body ?? "")); }},
    code: Number(source.code ?? source.statusCode ?? 0),
    status: String(source.status ?? ""),
    responseTime: Number(source.response_time ?? source.responseTime ?? 0)
  }};
  const headerApi = {{
    get(name) {{
      const lower = String(name).toLowerCase();
      const found = response.headers.find(h => h.key.toLowerCase() === lower);
      return found ? found.value : undefined;
    }},
    has(name) {{ return this.get(name) !== undefined; }}
  }};
  response.headers = Object.assign(response.headers, headerApi);
  response.to = {{ have: {{ status(expected) {{
    if (response.code !== Number(expected)) throw new Error(`expected status ${{expected}} but received ${{response.code}}`);
  }} }} }};
  return response;
}}
const __responseValue = __input.response ? __buildResponse(__input.response) : undefined;
function __subrequest(value) {{
  if (typeof value === "string") {{
    value = {{ url: value }};
  }}
  if (!value || typeof value !== "object") throw new TypeError("pm.sendRequest needs a URL or request object");
  const headers = __headerList(value.headers || value.header);
  if (__hostOf(value.url) === __requestHost()
      && !headers.some(h => h.key.toLowerCase() === "cookie")) {{
    const cookie = Object.keys(__cookieValues).map(name => name + "=" + __cookieValues[name]).join("; ");
    if (cookie) headers.push({{ key: "Cookie", value: cookie }});
  }}
  return {{
    method: String(value.method || "GET").toUpperCase(),
    url: String(value.url || ""),
    headers,
    body: typeof value.body === "string" ? value.body : (value.body?.raw ?? "")
  }};
}}
const pm = {{
  environment: __environment,
  collectionVariables: __collection,
  globals: __globals,
  variables: {{
    get(key) {{ const all = __allVariables(); return Object.prototype.hasOwnProperty.call(all, key) ? all[key] : undefined; }},
    set(key, value) {{ __locals.set(key, value); }},
    unset(key) {{ __locals.unset(key); }},
    has(key) {{ return Object.prototype.hasOwnProperty.call(__allVariables(), key); }},
    toObject() {{ return __allVariables(); }}
  }},
  iterationData: {{ get(key) {{ return __iteration[key]; }} }},
  request: __request,
  response: __responseValue,
  info: __input.info,
  cookies: {{
    get(name) {{ return Object.prototype.hasOwnProperty.call(__cookieValues, String(name)) ? __cookieValues[String(name)] : undefined; }},
    getAll() {{ return Object.assign({{}}, __cookieValues); }},
    has(name) {{ return Object.prototype.hasOwnProperty.call(__cookieValues, String(name)); }},
    set(name, value) {{
      const key = String(name);
      __cookieValues[key] = String(value);
      __rustmanState.cookies_set[key] = String(value);
    }},
    unset(name) {{
      const key = String(name);
      delete __cookieValues[key];
      delete __rustmanState.cookies_set[key];
      __rustmanState.cookies_unset.push(key);
    }}
  }},
  sendRequest(request, callback) {{
    let normalized;
    try {{ normalized = __subrequest(request); }}
    catch (error) {{ return Promise.reject(error); }}
    if (typeof globalThis.__rustmanHostSendRequest !== "function") {{
      return Promise.reject(new Error("pm.sendRequest is unavailable without a Rustman service host"));
    }}
    return globalThis.__rustmanHostSendRequest(JSON.stringify(normalized)).then(payload => {{
      const response = __buildResponse(JSON.parse(payload));
      if (typeof callback === "function") callback(null, response);
      return response;
    }}, error => {{
      if (typeof callback === "function") callback(error);
      throw error;
    }});
  }},
  expect: __expect,
  test(name, fn) {{
    const row = {{ name: String(name), passed: false, error: null }};
    __rustmanState.tests.push(row);
    try {{
      const value = fn();
      if (value && typeof value.then === "function") {{
        const pending = Promise.resolve(value).then(() => {{
          row.passed = true;
        }}, error => {{
          row.error = String(error && (error.message || error));
        }});
        globalThis.__rustmanPendingTests.push(pending);
        return pending;
      }}
      row.passed = true;
      return undefined;
    }} catch (error) {{
      row.error = String(error && (error.message || error));
      return undefined;
    }}
  }}
}};
globalThis.pm = pm;
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> ScriptInput {
        ScriptInput {
            scopes: VariableScopes {
                environment: [("token".into(), "env-token".into())].into(),
                collection: [("collection".into(), "collection-value".into())].into(),
                ..Default::default()
            },
            request: RequestView {
                method: "GET".into(),
                url: "https://api.example.test/users".into(),
                ..Default::default()
            },
            response: Some(ResponseView {
                code: 200,
                status: "OK".into(),
                response_time: 23,
                body: r#"{"token":"response-token"}"#.into(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn variables_tests_and_common_assertions_run() {
        let output = execute(
            input(),
            r#"
pm.environment.set("next", pm.environment.get("token") + "-2");
pm.variables.set("local", pm.collectionVariables.get("collection"));
console.log("hello", pm.response.code);
pm.test("status is 200", function () {
  pm.response.to.have.status(200);
});
pm.test("token exists", function () {
  const body = pm.response.json();
  pm.expect(body.token).to.exist;
  pm.expect(body.token).to.equal("response-token");
});
"#
            .into(),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert_eq!(output.environment_set["next"], "env-token-2");
        assert_eq!(output.variables_set["local"], "collection-value");
        assert!(output.tests.iter().all(|test| test.passed));
        assert_eq!(output.logs[0].message, "hello 200");
    }

    #[tokio::test]
    async fn promises_and_async_await_settle() {
        let output = execute(
            input(),
            r#"
const value = await Promise.resolve("settled");
pm.variables.set("promise", value);
"#
            .into(),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert_eq!(output.variables_set["promise"], "settled");
    }

    #[tokio::test]
    async fn asynchronous_test_callbacks_are_awaited() {
        let output = execute(
            input(),
            r#"
pm.test("async pass", async function () {
  const value = await Promise.resolve("ok");
  pm.expect(value).to.equal("ok");
});
pm.test("async fail", async function () {
  await Promise.resolve();
  throw new Error("expected failure");
});
"#
            .into(),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert_eq!(
            output
                .tests
                .iter()
                .map(|test| (test.name.as_str(), test.passed))
                .collect::<Vec<_>>(),
            [("async pass", true), ("async fail", false)]
        );
    }

    #[tokio::test]
    async fn send_request_returns_a_real_promise() {
        let handler: SubrequestHandler = Arc::new(|request, _cancel| {
            Box::pin(async move {
                assert_eq!(request.method, "POST");
                assert_eq!(request.url, "https://api.example.test/nested");
                assert!(
                    request
                        .headers
                        .iter()
                        .any(|header| { header.key == "X-Nested" && header.value == "yes" })
                );
                assert_eq!(request.body, r#"{"nested":true}"#);
                Ok(ResponseView {
                    code: 201,
                    status: "Created".into(),
                    response_time: 7,
                    headers: vec![Header {
                        key: "X-Result".into(),
                        value: "nested-response".into(),
                    }],
                    body: r#"{"token":"nested-token"}"#.into(),
                })
            })
        });
        let output = execute_with_subrequests(
            input(),
            r#"
const nested = await pm.sendRequest({
  method: "POST",
  url: "https://api.example.test/nested",
  headers: { "X-Nested": "yes" },
  body: { raw: JSON.stringify({ nested: true }) }
});
pm.variables.set("nested-code", nested.code);
pm.variables.set("nested-header", nested.headers.get("X-Result"));
pm.variables.set("nested-token", nested.json().token);
pm.test("nested status", function () {
  pm.response.to.have.status(200);
  pm.expect(nested.code).to.equal(201);
});
"#
            .into(),
            CancellationToken::new(),
            Duration::from_secs(1),
            handler,
        )
        .await
        .unwrap();
        assert_eq!(output.variables_set["nested-code"], "201");
        assert_eq!(output.variables_set["nested-header"], "nested-response");
        assert_eq!(output.variables_set["nested-token"], "nested-token");
        assert!(output.tests[0].passed);
    }

    #[tokio::test]
    async fn pre_request_request_mutations_are_reported() {
        let output = execute(
            input(),
            r#"
pm.request.method = "POST";
pm.request.url = "https://api.example.test/created";
pm.request.upsertHeader("X-Added", "yes");
pm.request.body = JSON.stringify({created: true});
"#
            .into(),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert_eq!(output.request_method.as_deref(), Some("POST"));
        assert_eq!(
            output.request_url.as_deref(),
            Some("https://api.example.test/created")
        );
        assert!(
            output
                .request_headers
                .as_ref()
                .unwrap()
                .iter()
                .any(|header| header.key == "X-Added" && header.value == "yes")
        );
        assert!(output.request_body.as_deref().unwrap().contains("created"));
    }

    #[tokio::test]
    async fn infinite_loop_is_interrupted() {
        let error = execute(
            input(),
            "while (true) {}".into(),
            CancellationToken::new(),
            Duration::from_millis(50),
        )
        .await
        .unwrap_err();
        assert!(matches!(
            error,
            ScriptError::Timeout | ScriptError::ResourceLimit
        ));
    }

    #[tokio::test]
    async fn memory_stack_and_unsettled_promises_are_bounded() {
        let memory = execute(
            input(),
            "const values = []; while (true) values.push('x'.repeat(1024));".into(),
            CancellationToken::new(),
            Duration::from_millis(500),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(memory, ScriptError::ResourceLimit | ScriptError::Timeout),
            "{memory:?}"
        );

        let stack = execute(
            input(),
            "function recurse() { recurse(); } recurse();".into(),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert!(
            stack
                .error
                .as_deref()
                .is_some_and(|error| error.contains("recurse"))
        );

        let promise = execute(
            input(),
            "await new Promise(() => {});".into(),
            CancellationToken::new(),
            Duration::from_millis(50),
        )
        .await
        .unwrap_err();
        assert!(matches!(promise, ScriptError::Timeout), "{promise:?}");
    }

    #[tokio::test]
    async fn source_cancellation_and_console_output_are_bounded() {
        let source = execute(
            input(),
            "x".repeat(MAX_SOURCE_BYTES + 1),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap_err();
        assert!(matches!(source, ScriptError::SourceTooLarge));

        let cancel = CancellationToken::new();
        cancel.cancel();
        let cancelled = execute(
            input(),
            "pm.variables.set('ran', 'yes');".into(),
            cancel,
            Duration::from_secs(1),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(cancelled, ScriptError::Timeout | ScriptError::ResourceLimit),
            "{cancelled:?}"
        );

        let output = execute(
            input(),
            "for (let i = 0; i < 1000; i++) console.log('line ' + i);".into(),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert_eq!(output.logs.len(), 256);
        assert!(output.logs.iter().all(|log| log.message.len() <= 65_536));
    }

    #[tokio::test]
    async fn no_ambient_host_apis_are_exposed() {
        let output = execute(
            input(),
            r#"
pm.test("no host APIs", function () {
  pm.expect(typeof require).to.equal("undefined");
  pm.expect(typeof fetch).to.equal("undefined");
  pm.expect(typeof process).to.equal("undefined");
});
"#
            .into(),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert!(output.tests[0].passed);
    }

    #[tokio::test]
    async fn an_unhosted_subrequest_fails_explicitly() {
        let output = execute(
            input(),
            r#"
pm.sendRequest("https://example.test").catch(error => console.error(error.message));
"#
            .into(),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert!(
            output
                .logs
                .iter()
                .any(|log| log.message.contains("service host"))
        );
    }

    #[tokio::test]
    async fn cookies_are_scoped_to_the_request_origin_and_report_changes() {
        let mut input = input();
        input.cookies = vec![
            CookieView {
                domain: "api.example.test".into(),
                path: "/".into(),
                name: "sid".into(),
                value: "existing".into(),
                secure: true,
                http_only: true,
            },
            CookieView {
                domain: "other.example.test".into(),
                path: "/".into(),
                name: "other".into(),
                value: "not-visible".into(),
                secure: false,
                http_only: false,
            },
        ];
        let output = execute(
            input,
            r#"
pm.variables.set("cookie", pm.cookies.get("sid"));
pm.cookies.set("added", "value");
pm.cookies.set("sid", "changed");
pm.cookies.unset("removed");
pm.test("cookies", function () {
  pm.expect(pm.cookies.has("sid")).to.be.true;
  pm.expect(pm.cookies.get("other")).to.equal(undefined);
});
"#
            .into(),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert!(output.tests[0].passed);
        assert_eq!(output.variables_set["cookie"], "existing");
        assert_eq!(output.cookies_set["added"], "value");
        assert_eq!(output.cookies_set["sid"], "changed");
        assert_eq!(output.cookies_unset, ["removed"]);
    }

    #[tokio::test]
    async fn shared_fixtures_cover_promises_variables_and_hostile_limits() {
        let promise = execute(
            input(),
            include_str!("../../../tests/fixtures/postman-scripts/promise-async.js").into(),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert_eq!(promise.variables_set["promise-value"], "async-value");
        assert_eq!(promise.variables_set["chained-value"], "chained");

        let mut variables_input = input();
        variables_input
            .scopes
            .environment
            .insert("seed".into(), "env-token".into());
        let variables = execute(
            variables_input,
            include_str!("../../../tests/fixtures/postman-scripts/variables.js").into(),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert_eq!(variables.environment_set["environment-value"], "env-token");
        assert_eq!(variables.collection_set["collection-value"], "collection");

        for script in [
            include_str!("../../../tests/fixtures/postman-scripts/hostile-loop.js"),
            include_str!("../../../tests/fixtures/postman-scripts/hostile-memory.js"),
        ] {
            let error = execute(
                input(),
                script.into(),
                CancellationToken::new(),
                Duration::from_millis(50),
            )
            .await
            .unwrap_err();
            assert!(matches!(
                error,
                ScriptError::ResourceLimit | ScriptError::Timeout
            ));
        }
    }
}

//! Sandboxed Postman JavaScript execution.
//!
//! Each call creates a short-lived `QuickJS` runtime. Scripts have no file,
//! process, module or ambient network APIs. The only host surface is the
//! explicit `pm` object installed by the bootstrap. This first compatibility
//! slice covers variables, request/response views, tests and common assertions.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use rquickjs::{CatchResultExt as _, CaughtError};

mod process;

pub use process::{
    execute_with_subrequests_isolated, execute_with_subrequests_isolated_at,
    run_stdio_worker_if_requested, run_stdio_worker_process,
};

pub(crate) const MAX_SOURCE_BYTES: usize = 256 * 1024;
const HEAP_LIMIT_BYTES: usize = 32 * 1024 * 1024;
const STACK_LIMIT_BYTES: usize = 512 * 1024;
pub(crate) const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_NETWORK_WAIT_GRACE: Duration = Duration::from_secs(10 * 60);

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
    /// Effective variables at the instant the script called pm.sendRequest.
    #[serde(default)]
    pub variables: BTreeMap<String, String>,
}

pub type SubrequestFuture =
    Pin<Box<dyn Future<Output = Result<ResponseView, String>> + Send + 'static>>;
pub type SubrequestHandler =
    Arc<dyn Fn(Subrequest, CancellationToken) -> SubrequestFuture + Send + Sync>;

#[derive(Debug, Default)]
struct ScriptClockState {
    network_waiters: usize,
    network_started: Option<Instant>,
    paused: Duration,
}

/// Tracks JavaScript CPU time separately from time spent waiting for a
/// `pm.sendRequest` host call. Overlapping subrequests pause the clock while
/// any host request is outstanding and finalize that interval when the last
/// one settles.
#[derive(Debug)]
struct ScriptClock {
    started: Instant,
    timeout: Duration,
    state: Mutex<ScriptClockState>,
}

impl ScriptClock {
    fn new(timeout: Duration) -> Self {
        Self {
            started: Instant::now(),
            timeout,
            state: Mutex::new(ScriptClockState::default()),
        }
    }

    fn enter_network(self: &Arc<Self>) -> ScriptNetworkGuard {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.network_waiters == 0 {
            state.network_started = Some(Instant::now());
        }
        state.network_waiters += 1;
        ScriptNetworkGuard {
            clock: self.clone(),
        }
    }

    fn leave_network(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.network_waiters = state.network_waiters.saturating_sub(1);
        if state.network_waiters == 0
            && let Some(started) = state.network_started.take()
        {
            state.paused = state.paused.saturating_add(started.elapsed());
        }
    }

    fn cpu_elapsed(&self) -> Duration {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.started.elapsed().saturating_sub(state.paused)
    }

    fn cpu_expired(&self) -> bool {
        self.cpu_elapsed() > self.timeout
    }

    fn network_waiting(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .network_waiters
            > 0
    }
}

struct ScriptNetworkGuard {
    clock: Arc<ScriptClock>,
}

impl Drop for ScriptNetworkGuard {
    fn drop(&mut self) {
        self.clock.leave_network();
    }
}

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
    pub host_only: bool,
    pub expires: Option<String>,
    pub session: bool,
    pub same_site: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CookieJarAction {
    Set,
    Unset,
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CookieJarMutation {
    pub action: CookieJarAction,
    pub url: String,
    pub name: Option<String>,
    pub value: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub domain: Option<String>,
    #[serde(default)]
    pub secure: Option<bool>,
    #[serde(default)]
    pub http_only: Option<bool>,
    #[serde(default)]
    pub host_only: Option<bool>,
    #[serde(default)]
    pub expires: Option<String>,
    #[serde(default)]
    pub session: Option<bool>,
    #[serde(default)]
    pub same_site: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScriptInput {
    pub scopes: VariableScopes,
    pub request: RequestView,
    pub response: Option<ResponseView>,
    /// Cookies selected by the host's native jar for the current request URL.
    #[serde(default)]
    pub request_cookies: Vec<CookieView>,
    /// Full unexpired jar snapshot, for APIs that explicitly query another URL.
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
    pub cookie_jar_mutations: Vec<CookieJarMutation>,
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
    let clock = Arc::new(ScriptClock::new(timeout));
    let interrupt_cancel = cancel.clone();
    let interrupt_clock = clock.clone();
    runtime
        .set_interrupt_handler(Some(Box::new(move || {
            interrupt_cancel.is_cancelled() || interrupt_clock.cpu_expired()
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
        .map_err(|error| classify(error.to_string(), clock.cpu_elapsed(), timeout, false))?;
    let execution_cancel = cancel.clone();
    let execution_clock = clock.clone();
    let execution = context.async_with(async |ctx| {
        if let Some(handler) = handler {
            let handler_clock = execution_clock.clone();
            let function = rquickjs::Function::new(
                ctx.clone(),
                rquickjs::prelude::Async(move |payload: String| {
                    let handler = handler.clone();
                    let cancel = execution_cancel.clone();
                    let handler_clock = handler_clock.clone();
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
                        let _network_wait = handler_clock.enter_network();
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
            .map_err(|error| {
                classify(
                    error.to_string(),
                    execution_clock.cpu_elapsed(),
                    timeout,
                    false,
                )
            })?;
            ctx.globals()
                .set("__rustmanHostSendRequest", function)
                .map_err(|error| {
                    classify(
                        error.to_string(),
                        execution_clock.cpu_elapsed(),
                        timeout,
                        false,
                    )
                })?;
        }
        let promise: rquickjs::Promise<'_> =
            ctx.eval(code.as_str()).catch(&ctx).map_err(|error| {
                classify(
                    caught_message(error),
                    execution_clock.cpu_elapsed(),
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
                    execution_clock.cpu_elapsed(),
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
                execution_clock.cpu_elapsed(),
                timeout,
                cancel.is_cancelled(),
            )
        })
    });
    let budget_clock = clock.clone();
    let budget_cancel = cancel.clone();
    let budget_wait = wait_for_script_budget(
        budget_clock,
        budget_cancel,
        timeout.saturating_add(MAX_NETWORK_WAIT_GRACE),
    );
    let output = tokio::select! {
        result = execution => match result {
            Ok(result) => result?,
            Err(error) => return Err(ScriptError::Worker(error.to_string())),
        },
        () = budget_wait => {
            cancel.cancel();
            return Err(ScriptError::Timeout);
        }
    };
    if cancel.is_cancelled() {
        return Err(ScriptError::Timeout);
    }
    decode_output(&output, clock.cpu_elapsed(), timeout)
}

async fn wait_for_script_budget(
    clock: Arc<ScriptClock>,
    cancel: CancellationToken,
    hard_wall_limit: Duration,
) {
    loop {
        if cancel.is_cancelled()
            || clock.started.elapsed() > hard_wall_limit
            || (!clock.network_waiting() && clock.cpu_expired())
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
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
        .map_err(|error| classify(error.to_string(), started.elapsed(), timeout, false))?;
    context.with(|ctx| {
        let promise: rquickjs::Promise<'_> =
            ctx.eval(code.as_str()).catch(&ctx).map_err(|error| {
                classify(
                    caught_message(error),
                    started.elapsed(),
                    timeout,
                    cancel.is_cancelled(),
                )
            })?;
        promise.finish::<()>().catch(&ctx).map_err(|error| {
            classify(
                caught_message(error),
                started.elapsed(),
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
                started.elapsed(),
                timeout,
                cancel.is_cancelled(),
            )
        })
    })?;
    decode_output(&output, started.elapsed(), timeout)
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
    elapsed: Duration,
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
    if elapsed > timeout {
        return Err(ScriptError::Timeout);
    }
    Ok(parsed)
}

fn classify(message: String, elapsed: Duration, timeout: Duration, cancelled: bool) -> ScriptError {
    if cancelled || elapsed > timeout || message.to_ascii_lowercase().contains("dead lock") {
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
  cookies_set: {{}}, cookies_unset: [], cookie_jar_mutations: [],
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
    toObject() {{ return Object.assign({{}}, local); }},
    snapshot() {{ return local; }}
  }};
}}
const __environment = __scope("environment", "environment_set", "environment_unset");
const __collection = __scope("collection", "collection_set", "collection_unset");
const __globals = __scope("globals", "globals_set", "globals_unset");
const __locals = __scope("variables", "variables_set", "variables_unset");
const __iteration = Object.assign({{}}, __input.scopes.iteration_data || {{}});
const __cookieValues = Object.assign({{}}, __input.request_cookies
  .reduce((all, cookie) => {{ all[cookie.name] = cookie.value; return all; }}, {{}}));
const __cookieJarState = __input.cookies.map(cookie => Object.assign({{}}, cookie));
function __parseCookieUrl(url) {{
  const match = String(url || "").match(/^(https?):\/\/([^/?#]+)([^?#]*)/i);
  if (!match) return null;
  const authority = match[2].replace(/^.*@/, "");
  const host = authority.startsWith("[")
    ? authority.slice(1, authority.indexOf("]"))
    : authority.split(":")[0];
  return {{
    secure: match[1].toLowerCase() === "https",
    host: host.toLowerCase(),
    path: match[3] || "/"
  }};
}}
function __cookieDomainMatches(cookie, parsed) {{
  const domain = String(cookie.domain || "").replace(/^\./, "").toLowerCase();
  if (!parsed || !domain) return false;
  if (cookie.host_only) return parsed.host === domain;
  return parsed.host === domain || parsed.host.endsWith("." + domain);
}}
function __cookiePathMatches(cookiePath, requestPath) {{
  const path = String(cookiePath || "/");
  if (!path.startsWith("/")) return false;
  if (requestPath === path) return true;
  if (!requestPath.startsWith(path)) return false;
  return path.endsWith("/") || requestPath.charAt(path.length) === "/";
}}
function __cookieMatchesUrl(cookie, parsed) {{
  return __cookieDomainMatches(cookie, parsed)
    && __cookiePathMatches(cookie.path, parsed.path)
    && (!cookie.secure || parsed.secure);
}}
function __cookieDefaultPath(requestPath) {{
  if (!String(requestPath).startsWith("/")) return "/";
  const lastSlash = String(requestPath).lastIndexOf("/");
  return lastSlash <= 0 ? "/" : String(requestPath).slice(0, lastSlash);
}}
function __cookiePublic(cookie) {{
  return {{
    name: cookie.name,
    value: cookie.value,
    domain: cookie.domain,
    path: cookie.path,
    secure: !!cookie.secure,
    httpOnly: !!cookie.http_only,
    hostOnly: !!cookie.host_only,
    expires: cookie.expires || null,
    session: !!cookie.session,
    sameSite: cookie.same_site || null,
    expirationDate: cookie.expires && Number.isFinite(Date.parse(cookie.expires))
      ? Date.parse(cookie.expires) / 1000
      : null,
    extensions: []
  }};
}}
function __jarCookies(url) {{
  const parsed = __parseCookieUrl(url);
  return __cookieJarState
    .filter(cookie => __cookieMatchesUrl(cookie, parsed))
    .sort((left, right) => String(right.path || "/").length - String(left.path || "/").length);
}}
function __jarSettle(callback, error, value) {{
  return Promise.resolve().then(() => {{
    if (error) {{
      if (typeof callback === "function") callback(error);
      throw error;
    }}
    if (typeof callback === "function") callback(null, value);
    return value;
  }});
}}
function __jarError(message) {{
  const error = new Error(message);
  error.name = "CookieJarError";
  return error;
}}
const __cookieJar = {{
  get(url, name, callback) {{
    const parsed = __parseCookieUrl(url);
    if (!parsed) return __jarSettle(callback, __jarError("invalid Cookie Jar URL"), undefined);
    const cookie = __jarCookies(url).find(candidate => candidate.name === String(name));
    if (!cookie) return __jarSettle(callback, __jarError(`Cookie ${{name}} was not found`), undefined);
    return __jarSettle(callback, null, __cookiePublic(cookie));
  }},
  getAll(url, callback) {{
    const parsed = __parseCookieUrl(url);
    if (!parsed) return __jarSettle(callback, __jarError("invalid Cookie Jar URL"), undefined);
    return __jarSettle(callback, null, __jarCookies(url).map(__cookiePublic));
  }},
  set(url, name, value, callback, options) {{
    let cookieOptions = {{}};
    let done = callback;
    if (callback && typeof callback === "object") {{
      cookieOptions = callback;
      done = options;
    }} else if (callback !== undefined && typeof callback !== "function") {{
      return __jarSettle(undefined, __jarError("Cookie Jar options must be an object"), undefined);
    }}
    if (done !== undefined && typeof done !== "function") {{
      return __jarSettle(undefined, __jarError("Cookie Jar callback must be a function"), undefined);
    }}
    const parsed = __parseCookieUrl(url);
    if (!parsed) return __jarSettle(done, __jarError("invalid Cookie Jar URL"), undefined);
    const cookieName = String(name);
    const cookieValue = String(value);
    if (!cookieName) return __jarSettle(done, __jarError("Cookie name is empty"), undefined);
    if (/[;=\x00-\x1f\x7f]/.test(cookieName + cookieValue)) {{
      return __jarSettle(done, __jarError("Cookie name or value contains an invalid character"), undefined);
    }}
    const explicitDomain = cookieOptions.domain ? String(cookieOptions.domain) : null;
    const hostOnly = explicitDomain ? false : cookieOptions.hostOnly !== false;
    let expires = null;
    if (cookieOptions.expires instanceof Date) {{
      expires = cookieOptions.expires.toUTCString();
    }} else if (cookieOptions.expires !== undefined && cookieOptions.expires !== null) {{
      expires = String(cookieOptions.expires);
    }} else if (Number.isFinite(Number(cookieOptions.expirationDate))) {{
      expires = new Date(Number(cookieOptions.expirationDate) * 1000).toUTCString();
    }}
    const sameSite = cookieOptions.sameSite ? String(cookieOptions.sameSite) : null;
    const cookie = {{
      domain: explicitDomain ? explicitDomain.replace(/^\./, "") : parsed.host,
      path: cookieOptions.path ? String(cookieOptions.path) : __cookieDefaultPath(parsed.path),
      name: cookieName,
      value: cookieValue,
      secure: cookieOptions.secure === undefined ? parsed.secure : !!cookieOptions.secure,
      http_only: !!cookieOptions.httpOnly,
      host_only: hostOnly,
      expires,
      session: cookieOptions.session === undefined ? !expires : !!cookieOptions.session,
      same_site: sameSite
    }};
    __cookieJarState.splice(
      0,
      __cookieJarState.length,
      ...__cookieJarState.filter(existing => !(
        existing.name === cookie.name
        && String(existing.domain).replace(/^\./, "").toLowerCase() === cookie.domain
        && String(existing.path || "/") === cookie.path
      )),
      cookie
    );
    __rustmanState.cookie_jar_mutations.push({{
      action: "set",
      url: String(url),
      name: cookie.name,
      value: cookie.value,
      path: cookie.path,
      domain: cookie.domain,
      secure: cookie.secure,
      http_only: cookie.http_only,
      host_only: cookie.host_only,
      expires: cookie.expires,
      session: cookie.session,
      same_site: cookie.same_site
    }});
    return __jarSettle(done, null, __cookiePublic(cookie));
  }},
  unset(url, name, callback) {{
    const parsed = __parseCookieUrl(url);
    if (!parsed) return __jarSettle(callback, __jarError("invalid Cookie Jar URL"), undefined);
    const cookieName = String(name);
    let removed = false;
    for (let index = __cookieJarState.length - 1; index >= 0; index--) {{
      const cookie = __cookieJarState[index];
      if (cookie.name === cookieName && __cookieMatchesUrl(cookie, parsed)) {{
        __cookieJarState.splice(index, 1);
        removed = true;
      }}
    }}
    __rustmanState.cookie_jar_mutations.push({{
      action: "unset",
      url: String(url),
      name: cookieName,
      value: null,
      path: null,
      domain: null,
      secure: null,
      http_only: null,
      host_only: null,
      expires: null,
      session: null,
      same_site: null
    }});
    return __jarSettle(callback, null, removed);
  }},
  clear(url, callback) {{
    const parsed = __parseCookieUrl(url);
    if (!parsed) return __jarSettle(callback, __jarError("invalid Cookie Jar URL"), undefined);
    __cookieJarState.splice(
      0,
      __cookieJarState.length,
      ...__cookieJarState.filter(cookie => !__cookieMatchesUrl(cookie, parsed))
    );
    __rustmanState.cookie_jar_mutations.push({{
      action: "clear",
      url: String(url),
      name: null,
      value: null,
      path: null,
      domain: null,
      secure: null,
      http_only: null,
      host_only: null,
      expires: null,
      session: null,
      same_site: null
    }});
    return __jarSettle(callback, null, undefined);
  }}
}};
const __allVariables = function() {{
  return Object.assign({{}}, __globals.snapshot(), __collection.snapshot(),
    __environment.snapshot(), __iteration, __locals.snapshot());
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
  let flags = {{ negate: false, deep: false, own: false, nested: false, ordered: false, any: false, all: false }};
  let proxy;
  function reset() {{
    flags = {{ negate: false, deep: false, own: false, nested: false, ordered: false, any: false, all: false }};
  }}
  function verify(condition, message, negativeMessage) {{
    const failed = flags.negate ? condition : !condition;
    if (failed) {{
      const negated = flags.negate;
      reset();
      throw new Error((negated ? negativeMessage : null) || message || "assertion failed");
    }}
    reset();
    return proxy;
  }}
  function tag(value) {{ return Object.prototype.toString.call(value); }}
  function isObject(value) {{ return value !== null && (typeof value === "object" || typeof value === "function"); }}
  function deepEqual(left, right, depth) {{
    if (depth > 32) return false;
    if (Object.is(left, right)) return true;
    if (typeof left !== typeof right || left === null || right === null) return false;
    if (typeof left !== "object") return false;
    if (tag(left) !== tag(right)) return false;
    if (Array.isArray(left)) {{
      return left.length === right.length
        && left.every((value, index) => deepEqual(value, right[index], depth + 1));
    }}
    const leftKeys = Object.keys(left);
    const rightKeys = Object.keys(right);
    return leftKeys.length === rightKeys.length
      && leftKeys.every(key => Object.prototype.hasOwnProperty.call(right, key)
        && deepEqual(left[key], right[key], depth + 1));
  }}
  function containsValue(haystack, needle) {{
    if (typeof haystack === "string") return haystack.includes(String(needle));
    if (Array.isArray(haystack)) {{
      return haystack.some(value => flags.deep ? deepEqual(value, needle, 0) : value === needle);
    }}
    if (haystack && typeof haystack === "object") {{
      if (needle && typeof needle === "object") {{
        return Object.keys(needle).every(key => Object.prototype.hasOwnProperty.call(haystack, key)
          && (flags.deep ? deepEqual(haystack[key], needle[key], 0) : haystack[key] === needle[key]));
      }}
      return Object.prototype.hasOwnProperty.call(haystack, needle);
    }}
    return false;
  }}
  function pathValue(root, path) {{
    if (!flags.nested) return root == null ? undefined : root[path];
    return String(path).split(/[.[\]]+/).filter(Boolean).reduce(
      (value, key) => value == null ? undefined : value[key],
      root
    );
  }}
  function hasPath(root, path) {{
    if (!flags.nested) {{
      return root != null && (flags.own
        ? Object.prototype.hasOwnProperty.call(Object(root), path)
        : path in Object(root));
    }}
    let value = root;
    for (const key of String(path).split(/[.[\]]+/).filter(Boolean)) {{
      if (value == null) return false;
      if (flags.own && !Object.prototype.hasOwnProperty.call(Object(value), key)) return false;
      value = value[key];
    }}
    return true;
  }}
  function typeMatches(value, expected) {{
    switch (String(expected).toLowerCase()) {{
      case "array": return Array.isArray(value);
      case "null": return value === null;
      case "undefined": return value === undefined;
      case "nan": return typeof value === "number" && Number.isNaN(value);
      case "object": return value !== null && typeof value === "object" && !Array.isArray(value);
      case "function": return typeof value === "function";
      case "string":
      case "number":
      case "boolean":
      case "symbol":
      case "bigint": return typeof value === String(expected).toLowerCase();
      default: return false;
    }}
  }}
  const api = {{
    equal(expected, message) {{
      const matches = flags.deep ? deepEqual(actual, expected, 0) : actual === expected;
      return verify(matches, message || `expected ${{actual}} to equal ${{expected}}`, `expected ${{actual}} not to equal ${{expected}}`);
    }},
    eql(expected, message) {{
      return verify(deepEqual(actual, expected, 0), message || "values are not deeply equal", "values are unexpectedly deeply equal");
    }},
    include(expected, message) {{
      return verify(containsValue(actual, expected), message || `expected ${{actual}} to include ${{expected}}`, `expected ${{actual}} not to include ${{expected}}`);
    }},
    property(name, expected, message) {{
      const exists = hasPath(actual, name);
      if (arguments.length >= 2) {{
        const value = pathValue(actual, name);
        const matches = exists && (flags.deep ? deepEqual(value, expected, 0) : value === expected);
        return verify(matches, message || `expected property ${{name}} to equal ${{expected}}`, `expected property ${{name}} not to equal ${{expected}}`);
      }}
      return verify(exists, message || `expected property ${{name}}`, `expected object not to have property ${{name}}`);
    }},
    ownProperty(name, message) {{
      return verify(actual != null && Object.prototype.hasOwnProperty.call(Object(actual), name), message || `expected own property ${{name}}`);
    }},
    lengthOf(expected, message) {{
      return verify(actual != null && actual.length === expected, message || `expected length ${{expected}}`, `expected length not to be ${{expected}}`);
    }},
    above(expected, message) {{
      return verify(actual > expected, message || `expected ${{actual}} to be above ${{expected}}`, `expected ${{actual}} not to be above ${{expected}}`);
    }},
    least(expected, message) {{
      return verify(actual >= expected, message || `expected ${{actual}} to be at least ${{expected}}`, `expected ${{actual}} not to be at least ${{expected}}`);
    }},
    below(expected, message) {{
      return verify(actual < expected, message || `expected ${{actual}} to be below ${{expected}}`, `expected ${{actual}} not to be below ${{expected}}`);
    }},
    most(expected, message) {{
      return verify(actual <= expected, message || `expected ${{actual}} to be at most ${{expected}}`, `expected ${{actual}} not to be at most ${{expected}}`);
    }},
    within(low, high, message) {{
      return verify(actual >= low && actual <= high, message || `expected ${{actual}} to be within ${{low}}..${{high}}`);
    }},
    a(type, message) {{
      return verify(typeMatches(actual, type), message || `expected ${{actual}} to be a ${{type}}`);
    }},
    match(pattern, message) {{
      const matches = pattern instanceof RegExp ? pattern.test(String(actual)) : String(actual).includes(String(pattern));
      return verify(matches, message || `expected ${{actual}} to match ${{pattern}}`);
    }},
    string(expected, message) {{
      return verify(String(actual).includes(String(expected)), message || `expected ${{actual}} to contain ${{expected}}`);
    }},
    oneOf(values, message) {{
      return verify(values.some(value => flags.deep ? deepEqual(actual, value, 0) : actual === value), message || `expected ${{actual}} to be one of the supplied values`);
    }},
    satisfy(predicate, message) {{
      return verify(Boolean(predicate(actual)), message || "expected value to satisfy the predicate");
    }},
    keys(...names) {{
      if (names.length === 1 && Array.isArray(names[0])) names = names[0];
      const own = actual == null ? [] : Object.keys(Object(actual));
      const matches = flags.any
        ? names.some(name => own.includes(String(name)))
        : names.every(name => own.includes(String(name)) && (flags.any || names.length === own.length || names.length < own.length));
      return verify(matches, `expected keys ${{names}} on ${{own}}`);
    }},
    members(values, message) {{
      if (!Array.isArray(actual) || !Array.isArray(values)) return verify(false, message || "members requires two arrays");
      if (!flags.ordered && !flags.all && !flags.any) flags.all = true;
      const matches = values.every((value, index) => {{
        if (flags.ordered) return flags.deep ? deepEqual(actual[index], value, 0) : actual[index] === value;
        return actual.some(candidate => flags.deep ? deepEqual(candidate, value, 0) : candidate === value);
      }});
      return verify(matches, message || `expected members ${{values}}`);
    }},
    throw(error, message) {{
      let thrown;
      try {{ actual(); }} catch (caught) {{ thrown = caught; }}
      const matches = thrown !== undefined
        && (error === undefined
          || (typeof error === "string" && String(thrown && (thrown.message || thrown)).includes(error))
          || (typeof error === "function" && thrown instanceof error));
      return verify(matches, message || "expected function to throw");
    }}
  }};
  if (!("equal" in api)) throw new Error("unreachable");
  Object.defineProperties(api, {{
    to: {{ get() {{ return proxy; }} }},
    be: {{ get() {{ return proxy; }} }},
    been: {{ get() {{ return proxy; }} }},
    is: {{ get() {{ return proxy; }} }},
    that: {{ get() {{ return proxy; }} }},
    which: {{ get() {{ return proxy; }} }},
    and: {{ get() {{ return proxy; }} }},
    has: {{ get() {{ return proxy; }} }},
    have: {{ get() {{ return proxy; }} }},
    with: {{ get() {{ return proxy; }} }},
    at: {{ get() {{ return proxy; }} }},
    of: {{ get() {{ return proxy; }} }},
    same: {{ get() {{ return proxy; }} }},
    not: {{ get() {{ flags.negate = true; return proxy; }} }},
    deep: {{ get() {{ flags.deep = true; return proxy; }} }},
    own: {{ get() {{ flags.own = true; return proxy; }} }},
    nested: {{ get() {{ flags.nested = true; return proxy; }} }},
    ordered: {{ get() {{ flags.ordered = true; return proxy; }} }},
    any: {{ get() {{ flags.any = true; return proxy; }} }},
    all: {{ get() {{ flags.all = true; return proxy; }} }},
    exist: {{ get() {{ return verify(actual != null, "expected value to exist", "expected value not to exist"); }} }},
    ok: {{ get() {{ return verify(Boolean(actual), "expected value to be truthy", "expected value to be falsy"); }} }},
    true: {{ get() {{ return verify(actual === true, "expected true", "expected not to be true"); }} }},
    false: {{ get() {{ return verify(actual === false, "expected false", "expected not to be false"); }} }},
    null: {{ get() {{ return verify(actual === null, "expected null", "expected not to be null"); }} }},
    undefined: {{ get() {{ return verify(actual === undefined, "expected undefined", "expected not to be undefined"); }} }},
    nan: {{ get() {{ return verify(typeof actual === "number" && Number.isNaN(actual), "expected NaN"); }} }},
    empty: {{ get() {{
      const empty = actual == null
        || (typeof actual === "string" || Array.isArray(actual)) && actual.length === 0
        || typeof actual === "object" && Object.keys(actual).length === 0;
      return verify(empty, "expected value to be empty", "expected value not to be empty");
    }} }},
    then: {{ value: undefined }}
  }});
  api.equals = api.equal;
  api.eq = api.equal;
  api.eqls = api.eql;
  api.contain = api.include;
  api.includes = api.include;
  api.contains = api.include;
  api.ownPropertyDescriptor = api.ownProperty;
  api.haveOwnProperty = api.ownProperty;
  api.lengthOf = api.lengthOf;
  api.gt = api.above;
  api.greaterThan = api.above;
  api.gte = api.least;
  api.greaterThanOrEqual = api.least;
  api.lt = api.below;
  api.lessThan = api.below;
  api.lte = api.most;
  api.lessThanOrEqual = api.most;
  api.an = api.a;
  api.matches = api.match;
  api.instanceof = function (constructor, message) {{
    return verify(actual instanceof constructor, message || "expected value to be an instance");
  }};
  proxy = new Proxy(api, {{
    get(target, property, receiver) {{
      if (property === Symbol.toStringTag) return "ChaiAssertion";
      if (property in target) return Reflect.get(target, property, receiver);
      throw new Error(`Unsupported Chai assertion: ${{String(property)}}`);
    }}
  }});
  return proxy;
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
  response.to = {{
    have: {{
      status(expected) {{
        if (response.code !== Number(expected)) throw new Error(`expected status ${{expected}} but received ${{response.code}}`);
      }},
      header(name, expected) {{
        const value = headerApi.get(name);
        if (value === undefined || (expected !== undefined && value !== String(expected))) {{
          throw new Error(`expected response header ${{name}}`);
        }}
      }},
      body(expected) {{
        if (response.text() !== String(expected)) throw new Error("response body did not match");
      }},
      jsonBody(expected) {{
        if (JSON.stringify(response.json()) !== JSON.stringify(expected)) throw new Error("response JSON did not match");
      }}
    }},
    get be() {{
      return {{
        get ok() {{ if (!(response.code >= 200 && response.code < 300)) throw new Error("expected successful response"); }},
        get success() {{ if (!(response.code >= 200 && response.code < 300)) throw new Error("expected successful response"); }},
        get error() {{ if (!(response.code >= 400)) throw new Error("expected error response"); }},
        get clientError() {{ if (!(response.code >= 400 && response.code < 500)) throw new Error("expected client error response"); }},
        get serverError() {{ if (!(response.code >= 500 && response.code < 600)) throw new Error("expected server error response"); }},
        get redirect() {{ if (!(response.code >= 300 && response.code < 400)) throw new Error("expected redirect response"); }}
      }};
    }}
  }};
  return response;
}}
const __responseValue = __input.response ? __buildResponse(__input.response) : undefined;
function __subrequest(value) {{
  if (typeof value === "string") {{
    value = {{ url: value }};
  }}
  if (!value || typeof value !== "object") throw new TypeError("pm.sendRequest needs a URL or request object");
  const headers = __headerList(value.headers || value.header);
  return {{
    method: String(value.method || "GET").toUpperCase(),
    url: String(value.url || ""),
    headers,
    body: typeof value.body === "string" ? value.body : (value.body?.raw ?? ""),
    variables: __allVariables()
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
    }},
    jar() {{ return __cookieJar; }}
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
    async fn unset_scopes_do_not_resurrect_initial_values() {
        let mut input = input();
        input
            .scopes
            .globals
            .insert("global".into(), "global-value".into());
        input
            .scopes
            .variables
            .insert("local".into(), "local-value".into());
        let output = execute(
            input,
            r#"
pm.environment.unset("token");
pm.collectionVariables.unset("collection");
pm.globals.unset("global");
pm.variables.unset("local");
pm.test("unset values stay removed", function () {
  pm.expect(pm.variables.has("token")).to.be.false;
  pm.expect(pm.variables.has("collection")).to.be.false;
  pm.expect(pm.variables.has("global")).to.be.false;
  pm.expect(pm.variables.has("local")).to.be.false;
  const all = pm.variables.toObject();
  pm.expect(all).to.not.have.property("token");
  pm.expect(all).to.not.have.property("collection");
  pm.expect(all).to.not.have.property("global");
  pm.expect(all).to.not.have.property("local");
});
"#
            .into(),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert!(output.tests[0].passed, "{output:#?}");
        assert_eq!(output.environment_unset, ["token"]);
        assert_eq!(output.collection_unset, ["collection"]);
        assert_eq!(output.globals_unset, ["global"]);
        assert_eq!(output.variables_unset, ["local"]);
    }

    #[tokio::test]
    async fn common_chai_assertions_and_unknown_syntax_are_explicit() {
        let mut input = input();
        input.response.as_mut().unwrap().headers = vec![Header {
            key: "X-Request-Id".into(),
            value: "abc-123".into(),
        }];
        let output = execute(
            input,
            r#"
pm.test("common Chai", function () {
  const body = { user: { id: 1 }, items: [1, 2, 3] };
  pm.expect(body).to.deep.equal({ user: { id: 1 }, items: [1, 2, 3] });
  pm.expect(body).to.have.nested.property("user.id", 1);
  pm.expect(body).to.have.all.keys("user", "items");
  pm.expect(body.items).to.have.members([3, 1, 2]);
  pm.expect(body.items).to.have.lengthOf(3);
  pm.expect(4).to.be.above(3).and.at.most(4);
  pm.expect("abc").to.be.a("string").and.match(/b/);
  pm.expect(2).to.be.oneOf([1, 2, 3]);
  pm.expect("abc").to.not.include("z");
  pm.response.to.have.status(200);
  pm.response.to.have.header("X-Request-Id", "abc-123");
});
pm.test("unknown assertion fails visibly", function () {
  pm.expect(1).to.be.closeTo(1, 0.1);
});
"#
            .into(),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert!(output.tests[0].passed, "{output:#?}");
        assert!(!output.tests[1].passed);
        assert!(
            output.tests[1]
                .error
                .as_deref()
                .is_some_and(|error| error.contains("Unsupported Chai assertion"))
        );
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
                assert_eq!(
                    request.url,
                    "https://api.example.test/nested/nested-live-value"
                );
                assert_eq!(
                    request.variables.get("live-token").map(String::as_str),
                    Some("nested-live-value")
                );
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
pm.environment.set("live-token", "nested-live-value");
const nested = await pm.sendRequest({
  method: "POST",
  url: `https://api.example.test/nested/${pm.environment.get("live-token")}`,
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
    async fn network_wait_does_not_consume_the_script_cpu_deadline() {
        let handler: SubrequestHandler = Arc::new(|_request, _cancel| {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                Ok(ResponseView {
                    code: 200,
                    status: "OK".into(),
                    ..Default::default()
                })
            })
        });
        let output = execute_with_subrequests(
            input(),
            r#"
await pm.sendRequest("https://api.example.test/slow");
pm.variables.set("after-network", "ran");
"#
            .into(),
            CancellationToken::new(),
            Duration::from_millis(100),
            handler,
        )
        .await
        .unwrap();
        assert_eq!(output.variables_set["after-network"], "ran");
    }

    #[tokio::test]
    async fn cancellation_while_waiting_for_network_is_immediate() {
        let handler: SubrequestHandler = Arc::new(|_request, cancel| {
            Box::pin(async move {
                cancel.cancelled().await;
                Err("cancelled".into())
            })
        });
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            trigger.cancel();
        });
        let started = Instant::now();
        let error = execute_with_subrequests(
            input(),
            r#"await pm.sendRequest("https://api.example.test/slow");"#.into(),
            cancel,
            Duration::from_secs(2),
            handler,
        )
        .await
        .unwrap_err();
        assert!(matches!(error, ScriptError::Timeout));
        assert!(started.elapsed() < Duration::from_secs(1));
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
                host_only: true,
                expires: Some("Wed, 21 Oct 2026 07:28:00 GMT".into()),
                session: false,
                same_site: Some("Lax".into()),
            },
            CookieView {
                domain: "other.example.test".into(),
                path: "/".into(),
                name: "other".into(),
                value: "not-visible".into(),
                secure: false,
                http_only: false,
                host_only: true,
                expires: None,
                session: true,
                same_site: None,
            },
        ];
        input.request_cookies = input.cookies[..1].to_vec();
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
    #[allow(clippy::too_many_lines)]
    async fn postman_cookie_jar_supports_promises_callbacks_and_url_specific_clear() {
        let mut input = input();
        input.cookies = vec![
            CookieView {
                domain: "api.example.test".into(),
                path: "/".into(),
                name: "sid".into(),
                value: "existing".into(),
                secure: true,
                http_only: true,
                host_only: true,
                expires: Some("Wed, 21 Oct 2026 07:28:00 GMT".into()),
                session: false,
                same_site: Some("Lax".into()),
            },
            CookieView {
                domain: "other.example.test".into(),
                path: "/".into(),
                name: "other".into(),
                value: "not-cleared".into(),
                secure: false,
                http_only: false,
                host_only: true,
                expires: None,
                session: true,
                same_site: None,
            },
        ];
        let output = execute(
            input,
            r#"
pm.test("Cookie Jar", async function () {
  const jar = pm.cookies.jar();
  await jar.set("https://api.example.test/users/1", "added", "value", {
    path: "/users",
    httpOnly: true,
    sameSite: "Lax"
  });
  const existing = await jar.get("https://api.example.test/users/1", "sid");
  pm.expect(existing.session).to.be.false;
  pm.expect(existing.expirationDate).to.be.above(0);
  const added = await jar.get("https://api.example.test/users/1", "added");
  pm.expect(added.value).to.equal("value");
  pm.expect(added.httpOnly).to.be.true;
  pm.expect(added.secure).to.be.true;
  pm.expect(added.hostOnly).to.be.true;
  pm.expect(added.sameSite).to.equal("Lax");
  pm.expect(added.session).to.be.true;
  pm.expect(added.expirationDate).to.be.null;
  const all = await new Promise((resolve, reject) => {
    jar.getAll("https://api.example.test/users/1", (error, cookies) => {
      if (error) reject(error); else resolve(cookies);
    });
  });
  pm.expect(all.map(cookie => cookie.name)).to.include("sid").and.include("added");
  await jar.unset("https://api.example.test/users/1", "added");
  const missing = await jar.get("https://api.example.test/users/1", "added")
    .then(cookie => cookie, error => undefined);
  pm.expect(missing).to.be.undefined;
  await jar.clear("http://other.example.test/");
  const remaining = await jar.getAll("http://other.example.test/");
  pm.expect(remaining).to.deep.equal([]);
});
"#
            .into(),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert!(output.tests[0].passed, "{output:#?}");
        assert_eq!(
            output.cookie_jar_mutations,
            [
                CookieJarMutation {
                    action: CookieJarAction::Set,
                    url: "https://api.example.test/users/1".into(),
                    name: Some("added".into()),
                    value: Some("value".into()),
                    path: Some("/users".into()),
                    domain: Some("api.example.test".into()),
                    secure: Some(true),
                    http_only: Some(true),
                    host_only: Some(true),
                    expires: None,
                    session: Some(true),
                    same_site: Some("Lax".into()),
                },
                CookieJarMutation {
                    action: CookieJarAction::Unset,
                    url: "https://api.example.test/users/1".into(),
                    name: Some("added".into()),
                    value: None,
                    path: None,
                    domain: None,
                    secure: None,
                    http_only: None,
                    host_only: None,
                    expires: None,
                    session: None,
                    same_site: None,
                },
                CookieJarMutation {
                    action: CookieJarAction::Clear,
                    url: "http://other.example.test/".into(),
                    name: None,
                    value: None,
                    path: None,
                    domain: None,
                    secure: None,
                    http_only: None,
                    host_only: None,
                    expires: None,
                    session: None,
                    same_site: None,
                },
            ]
        );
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

        let cookies = execute(
            input(),
            include_str!("../../../tests/fixtures/postman-scripts/cookies.js").into(),
            CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert!(cookies.tests.iter().all(|test| test.passed));
        assert_eq!(cookies.cookies_set["script_cookie"], "script_value");
        assert_eq!(cookies.cookie_jar_mutations.len(), 1);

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

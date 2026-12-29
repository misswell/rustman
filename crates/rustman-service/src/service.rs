//! The one owner of a workspace: snapshot, storage thread, policy and HTTP.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use rustman_core::domain::collection::{Collection, SavedRequest};
use rustman_core::domain::environment::AppEnvironment;
use rustman_core::domain::group::{Group, ImportedCollection};
use rustman_core::domain::history::{HistoryEntry, HistorySummary};
use rustman_core::domain::model::OAuth1Credentials;
use rustman_core::domain::request::{
    ApiKeyLocation, AuthType, AwsSigV4, BodyType, HttpMethod, KeyValue,
};
use rustman_core::store::{Change, SessionStore, StoreError, Workspace, WorkspaceStore};
use rustman_http::{
    CookieRecord, CookieWrite, ReqwestTransport, SharedCookieJar, TlsOptions, clear_cookies,
    cookie_jar_json, cookie_records, cookie_records_for_url, delete_cookie, delete_cookies_for_url,
    new_shared_cookie_jar, upsert_cookie, upsert_structured_cookie,
};
use rustman_store::{AppData, DataDirLock, SqliteStore, StoreThread, open_app_data};
use tokio::sync::broadcast;

use crate::cookie_vault::CookieVault;
use crate::error::ServiceError;
use crate::policy::{Action, authorize};
use crate::redact;
use crate::settings::ServiceSettings;
use crate::workspace as tree;

/// Who asked for a write. The GUI ignores its own echoes; MCP and headless
/// reads care about every change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Gui,
    Mcp,
    Headless,
    Cli,
}

/// What happened to the workspace, for long-lived listeners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceEvent {
    WorkspaceChanged {
        revision: u64,
        origin: Origin,
    },
    WriteFailed {
        revision: u64,
        error: String,
    },
    GlobalsChanged {
        globals: rustman_core::variables::Variables,
        origin: Origin,
    },
}

/// A consistent read of everything, with the revision it was taken at.
#[derive(Debug, Clone)]
pub struct WorkspaceSnapshot {
    pub revision: u64,
    pub workspace: Workspace,
    pub active_environment: Option<String>,
}

/// Which requests a listing includes.
#[derive(Debug, Clone, Default)]
pub struct RequestFilter {
    pub collection_id: Option<String>,
    pub group_id: Option<String>,
    pub query: Option<String>,
}

/// Fields to set on a new or existing request. `None` leaves the value
/// alone; an update only touches what it names.
#[derive(Debug, Clone, Default)]
pub struct RequestDraft {
    pub name: Option<String>,
    pub method: Option<HttpMethod>,
    pub url: Option<String>,
    pub headers: Option<Vec<KeyValue>>,
    pub params: Option<Vec<KeyValue>>,
    pub body: Option<String>,
    pub body_type: Option<BodyType>,
    pub graphql_variables: Option<String>,
    pub auth_type: Option<AuthType>,
    pub bearer_token: Option<String>,
    pub basic_user: Option<String>,
    pub basic_pass: Option<String>,
    pub digest_user: Option<String>,
    pub digest_pass: Option<String>,
    pub ntlm_user: Option<String>,
    pub ntlm_pass: Option<String>,
    pub ntlm_domain: Option<String>,
    pub oauth1: Option<OAuth1Credentials>,
    pub oauth_profile_id: Option<String>,
    pub aws_sigv4: Option<AwsSigV4>,
    pub api_key_name: Option<String>,
    pub api_key_value: Option<String>,
    pub api_key_location: Option<ApiKeyLocation>,
    pub cookie_string: Option<String>,
    pub cookies: Option<Vec<KeyValue>>,
    pub jwt_secret: Option<String>,
    pub jwt_subject: Option<String>,
    pub pre_request_script: Option<String>,
    pub test_script: Option<String>,
    pub timeout_ms: Option<Option<u64>>,
    pub follow_redirects: Option<bool>,
}

impl RequestDraft {
    pub(crate) fn apply_to(&self, request: &mut SavedRequest) {
        macro_rules! set {
            ($($field:ident),+ $(,)?) => {
                $(
                    if let Some(value) = &self.$field {
                        request.$field.clone_from(value);
                    }
                )+
            };
        }
        set!(
            name,
            method,
            url,
            headers,
            params,
            body,
            body_type,
            graphql_variables,
            auth_type,
            bearer_token,
            basic_user,
            basic_pass,
            digest_user,
            digest_pass,
            ntlm_user,
            ntlm_pass,
            ntlm_domain,
            oauth1,
            oauth_profile_id,
            aws_sigv4,
            api_key_name,
            api_key_value,
            api_key_location,
            cookie_string,
            cookies,
            jwt_secret,
            jwt_subject,
            pre_request_script,
            test_script,
            timeout_ms,
            follow_redirects,
        );
        if let Some(timeout) = self.timeout_ms {
            request.timeout_ms = timeout;
        }
        if self.auth_type.is_some() && request.postman.is_some() {
            let auth = rustman_formats::import::postman::auth_block(request);
            if let Some(metadata) = &mut request.postman {
                metadata.request.insert("auth".into(), auth);
            }
        }
    }
}

/// How a send should behave. `None` values use the service's settings.
#[derive(Debug, Clone)]
pub struct SendRequestOptions {
    /// Set by RPC only after the full-access permission check.
    pub include_secrets: bool,
    pub environment_id: Option<String>,
    pub timeout: Option<std::time::Duration>,
    /// Override redirect following for this send. `None` uses the request.
    pub follow_redirects: Option<bool>,
    pub body_limit: Option<usize>,
    /// Host-selected local destination. RPC callers cannot supply a path.
    pub download: Option<rustman_http::ResponseDownload>,
    /// Only the local host can grant file access for this send.
    pub upload: Option<rustman_http::RequestUpload>,
    /// Present only when the UI requested live SSE parsing. The callback runs
    /// while the service awaits the still-open stream.
    pub sse: Option<rustman_http::SseOptions>,
    pub record_history: bool,
    /// Scenario responses exist only until their local assertions have run.
    pub ephemeral_response: bool,
    /// Scripts that set variables write them back to the environment. A
    /// concurrent batch turns this off so every task works on its own copy.
    pub persist_environment: bool,
    /// Script writes to Collection and Global scopes. Concurrent batches turn
    /// this off because their snapshots can diverge and overwrite each other.
    pub persist_shared_script_scopes: bool,
    /// Runtime values for one send, above environment and collection scopes.
    pub variable_overrides: rustman_core::variables::Variables,
    /// Values scoped to one request, above iteration and environment scopes.
    pub local_variables: rustman_core::variables::Variables,
    /// Per-iteration data, below local overrides and above the environment.
    pub iteration_variables: rustman_core::variables::Variables,
    /// One-based iteration for a Runner send, or zero for a manual send.
    pub script_iteration: u64,
    /// Nested requests launched by `pm.sendRequest` must never recursively
    /// execute the user scripts that launched them.
    pub skip_scripts: bool,
}

impl Default for SendRequestOptions {
    fn default() -> Self {
        Self {
            include_secrets: false,
            environment_id: None,
            timeout: None,
            follow_redirects: None,
            body_limit: None,
            download: None,
            upload: None,
            sse: None,
            record_history: false,
            ephemeral_response: false,
            persist_environment: true,
            persist_shared_script_scopes: true,
            variable_overrides: Default::default(),
            local_variables: Default::default(),
            iteration_variables: Default::default(),
            script_iteration: 0,
            skip_scripts: false,
        }
    }
}

impl SendRequestOptions {
    pub fn recording() -> Self {
        Self {
            record_history: true,
            ..Self::default()
        }
    }
}

/// A request that was sent, with what came back and what the scripts found.
#[derive(Debug, Clone)]
pub struct SendOutcome {
    pub request_id: String,
    pub url: String,
    pub request: SavedRequest,
    /// The environment after the scripts ran, when one was active.
    pub environment: Option<AppEnvironment>,
    /// Workspace globals after native or Postman scripts ran.
    pub globals: rustman_core::variables::Variables,
    pub response: rustman_core::domain::response::HttpResponse,
    pub tests: Vec<rustman_core::script::TestResult>,
    pub logs: Vec<rustman_core::script::ScriptLog>,
    /// Non-fatal send lifecycle warnings, such as cookies changing in a
    /// read-only MCP workspace.
    pub warnings: Vec<String>,
    pub script_error: Option<String>,
    /// Variable errors that blocked the request before transport.
    pub variable_issues: Vec<rustman_core::variables::VariableIssue>,
    /// The history entry this send appended, when history was recorded.
    pub history: Option<rustman_core::domain::history::HistoryEntry>,
    pub history_id: Option<String>,
}

/// A request built from raw parts, not saved anywhere.
#[derive(Debug, Clone)]
pub struct RawRequest {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<KeyValue>,
    pub params: Vec<KeyValue>,
    pub body: String,
    pub body_type: BodyType,
    pub auth_type: AuthType,
    pub bearer_token: String,
    pub basic_user: String,
    pub basic_pass: String,
    pub digest_user: String,
    pub digest_pass: String,
    pub ntlm_user: String,
    pub ntlm_pass: String,
    pub ntlm_domain: String,
    pub oauth1: OAuth1Credentials,
    pub oauth_profile_id: String,
    pub aws_sigv4: AwsSigV4,
    pub api_key_name: String,
    pub api_key_value: String,
    pub api_key_location: ApiKeyLocation,
    pub cookie_string: String,
    pub jwt_secret: String,
    pub jwt_subject: String,
}

impl Default for RawRequest {
    fn default() -> Self {
        Self {
            method: HttpMethod::Get,
            url: String::new(),
            headers: Vec::new(),
            params: Vec::new(),
            body: String::new(),
            body_type: BodyType::None,
            auth_type: AuthType::None,
            bearer_token: String::new(),
            basic_user: String::new(),
            basic_pass: String::new(),
            digest_user: String::new(),
            digest_pass: String::new(),
            ntlm_user: String::new(),
            ntlm_pass: String::new(),
            ntlm_domain: String::new(),
            oauth1: OAuth1Credentials::default(),
            oauth_profile_id: String::new(),
            aws_sigv4: AwsSigV4::default(),
            api_key_name: String::new(),
            api_key_value: String::new(),
            api_key_location: ApiKeyLocation::Header,
            cookie_string: String::new(),
            jwt_secret: String::new(),
            jwt_subject: String::new(),
        }
    }
}

pub(crate) struct Inner {
    pub(crate) store: StoreThread,
    pub(crate) workspace: RwLock<Workspace>,
    pub(crate) revision: AtomicU64,
    pub(crate) settings: RwLock<ServiceSettings>,
    cookies: SharedCookieJar,
    cookie_vault: RwLock<CookieVault>,
    cookie_warning: RwLock<Option<String>>,
    client: RwLock<Option<(TlsOptions, ReqwestTransport)>>,
    pub(crate) oauth: crate::oauth_profiles::OAuthState,
    pub(crate) events: broadcast::Sender<ServiceEvent>,
    pub(crate) responses: RwLock<HashMap<String, rustman_core::domain::response::HttpResponse>>,
    pub(crate) runs: Mutex<HashMap<String, rustman_core::domain::run::RunState>>,
    pub(crate) run_controls: Mutex<HashMap<String, crate::run::RunControl>>,
    pub(crate) streams: crate::stream::StreamRegistry,
    pub(crate) writable: bool,
    pub(crate) data_dir: Option<PathBuf>,
    _lock: Mutex<Option<DataDirLock>>,
}

/// The shared application service. Cloning it is cheap.
#[derive(Clone)]
pub struct Service {
    pub(crate) inner: Arc<Inner>,
}

impl Service {
    /// Opens the data directory as its writer. Fails when another Rustman
    /// holds it: callers must then use IPC, never a second writer.
    pub async fn open_owned(data_dir: &Path) -> Result<Self, ServiceError> {
        Self::open_owned_with_vault(data_dir, CookieVault::default()).await
    }

    /// Opens an owned workspace with a process-local credential store for
    /// integration tests. This constructor is absent from release builds.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub async fn open_owned_for_tests(data_dir: &Path) -> Result<Self, ServiceError> {
        Self::open_owned_with_vault(data_dir, CookieVault::process_in_memory()).await
    }

    async fn open_owned_with_vault(
        data_dir: &Path,
        vault: CookieVault,
    ) -> Result<Self, ServiceError> {
        let data = open_app_data(data_dir).map_err(|e| ServiceError::Store(e.to_string()))?;
        if let Some(read_only) = data.read_only {
            return Err(ServiceError::WorkspaceInUse(read_only.to_string()));
        }
        let store = SqliteStore::from_connection(data.conn);
        let settings = ServiceSettings::load_session(&store).unwrap_or_default();
        let (cookie_json, cookie_warning) =
            load_persisted_cookie_jar_with_vault(&store, true, &vault)?;
        let thread = StoreThread::spawn(store)
            .map_err(|e| ServiceError::Store(format!("storage thread: {e}")))?;
        let workspace = thread
            .run(|store| {
                rustman_store::mark_running_runs_interrupted(
                    store.connection(),
                    u64::try_from(rustman_core::time::now_millis()).unwrap_or(0),
                )
                .map_err(rustman_core::store::StoreError::new)?;
                store.load_workspace()
            })
            .await
            .map_err(|e| ServiceError::Store(e.to_string()))?;
        Ok(Self::build(
            thread,
            workspace,
            settings,
            Some(data.lock),
            true,
            Some(data_dir),
            cookie_json.as_deref(),
            cookie_warning,
            vault,
        ))
    }

    /// Wraps a connection the GUI already opened and the workspace it
    /// already loaded. The GUI keeps the lock in `AppData`.
    pub fn from_app_data(
        data: AppData,
        settings: ServiceSettings,
        workspace: Workspace,
        data_dir: &Path,
    ) -> Result<Self, ServiceError> {
        let writable = data.read_only.is_none();
        let store = SqliteStore::from_connection(data.conn);
        let vault = CookieVault::default();
        let (cookie_json, cookie_warning) =
            load_persisted_cookie_jar_with_vault(&store, writable, &vault)?;
        let thread = StoreThread::spawn(store)
            .map_err(|e| ServiceError::Store(format!("storage thread: {e}")))?;
        thread
            .run_blocking(|store| {
                rustman_store::mark_running_runs_interrupted(
                    store.connection(),
                    u64::try_from(rustman_core::time::now_millis()).unwrap_or(0),
                )
                .map_err(rustman_core::store::StoreError::new)
            })
            .map_err(|e| ServiceError::Store(e.to_string()))?;
        Ok(Self::build(
            thread,
            workspace,
            settings,
            Some(data.lock),
            writable,
            Some(data_dir),
            cookie_json.as_deref(),
            cookie_warning,
            vault,
        ))
    }

    /// An empty in-memory workspace, for tests and dry runs.
    pub fn in_memory(settings: ServiceSettings) -> Result<Self, ServiceError> {
        Self::in_memory_with_writable(settings, true, None, None)
    }

    /// CLI runs use an in-memory database but coordinate OAuth refresh with
    /// the desktop process in the same data directory.
    pub fn in_memory_for_workspace(
        settings: ServiceSettings,
        data_dir: &Path,
    ) -> Result<Self, ServiceError> {
        Self::in_memory_for_workspace_with_cookies(settings, data_dir, None)
    }

    /// CLI runs use the saved persistent cookie jar alongside the desktop
    /// process, while keeping workspace writes in memory for this run.
    pub fn in_memory_for_workspace_with_cookies(
        settings: ServiceSettings,
        data_dir: &Path,
        cookie_json: Option<&str>,
    ) -> Result<Self, ServiceError> {
        Self::in_memory_with_writable(settings, true, Some(data_dir), cookie_json)
    }

    /// An in-memory workspace that can send but cannot persist. The GUI uses
    /// this when its database is unavailable, so Send still works without
    /// pretending a second workspace is the durable one.
    pub fn ephemeral(settings: ServiceSettings) -> Result<Self, ServiceError> {
        Self::in_memory_with_writable(settings, false, None, None)
    }

    fn in_memory_with_writable(
        settings: ServiceSettings,
        writable: bool,
        data_dir: Option<&Path>,
        cookie_json: Option<&str>,
    ) -> Result<Self, ServiceError> {
        let store =
            SqliteStore::open_in_memory().map_err(|e| ServiceError::Store(e.to_string()))?;
        let thread = StoreThread::spawn(store)
            .map_err(|e| ServiceError::Store(format!("storage thread: {e}")))?;
        Ok(Self::build(
            thread,
            Workspace::default(),
            settings,
            None,
            writable,
            data_dir,
            cookie_json,
            None,
            CookieVault::default(),
        ))
    }

    /// Wraps the GUI's existing store thread. Both entry points then queue
    /// writes on the same single SQLite connection instead of contending as
    /// two writers.
    pub fn from_store_thread(
        store: StoreThread,
        workspace: Workspace,
        settings: ServiceSettings,
        data_dir: &Path,
        writable: bool,
    ) -> Self {
        Self::from_store_thread_with_cookies(store, workspace, settings, data_dir, writable, None)
    }

    pub fn from_store_thread_with_cookies(
        store: StoreThread,
        workspace: Workspace,
        settings: ServiceSettings,
        data_dir: &Path,
        writable: bool,
        cookie_json: Option<&str>,
    ) -> Self {
        Self::build(
            store,
            workspace,
            settings,
            None,
            writable,
            Some(data_dir),
            cookie_json,
            None,
            CookieVault::default(),
        )
    }

    /// Wraps the GUI's existing store thread and fails closed if a stored
    /// encrypted Cookie Jar cannot be unlocked. A legacy plaintext jar is
    /// migrated before the service starts when secure storage works.
    pub fn from_store_thread_secure(
        store: StoreThread,
        workspace: Workspace,
        settings: ServiceSettings,
        data_dir: &Path,
        writable: bool,
    ) -> Result<Self, ServiceError> {
        let loader = store.clone();
        let (secure, legacy) = loader
            .run_blocking(|store| {
                Ok((
                    rustman_store::load_secure_blob(
                        store.connection(),
                        rustman_store::SECURE_COOKIE_JAR,
                    )
                    .map_err(StoreError::new)?,
                    saved_cookie_json(store),
                ))
            })
            .map_err(|error| ServiceError::Store(error.to_string()))?;
        let vault = CookieVault::default();
        let (cookie_json, cookie_warning) = if let Some(envelope) = secure {
            (
                Some(
                    vault
                        .decrypt_blocking(&envelope)
                        .map_err(|error| ServiceError::CookieStorage(error.to_string()))?,
                ),
                None,
            )
        } else if let Some(plaintext) = legacy {
            if !writable {
                (
                    Some(plaintext),
                    Some(
                        "The read-only workspace still has legacy plaintext Cookies; they are used for this session and will not be rewritten"
                            .to_owned(),
                    ),
                )
            } else {
                match vault.encrypt_blocking(&plaintext) {
                    Ok(envelope) => {
                        let migration = store
                            .run_blocking(move |store| {
                                rustman_store::migrate_legacy_cookie_blob(
                                    store.connection(),
                                    &envelope,
                                )
                                .map_err(StoreError::new)?;
                                Ok(rustman_store::compact_secure_blobs(store.connection()).err())
                            })
                            .map_err(|error| ServiceError::Store(error.to_string()));
                        match migration {
                            Ok(compaction_error) => (
                                Some(plaintext),
                                compaction_error.map(|error| {
                                    format!(
                                        "Cookies are encrypted, but SQLite compaction failed: {error}"
                                    )
                                }),
                            ),
                            Err(error) => (
                                Some(plaintext.clone()),
                                Some(format!(
                                    "Cookies could not be migrated from legacy plaintext and will not be rewritten as plaintext: {error}"
                                )),
                            ),
                        }
                    }
                    Err(error) => (
                        Some(plaintext),
                        Some(format!(
                            "{error}; legacy plaintext Cookies are used for this session and will not be rewritten as plaintext"
                        )),
                    ),
                }
            }
        } else {
            (None, None)
        };
        Ok(Self::build(
            store,
            workspace,
            settings,
            None,
            writable,
            Some(data_dir),
            cookie_json.as_deref(),
            cookie_warning,
            vault,
        ))
    }

    /// Opens against the GUI's store even when encrypted Cookies cannot be
    /// unlocked. The existing secure blob stays untouched and this session
    /// gets an empty in-memory jar, so a missing or denied OS key does not
    /// downgrade the whole workspace to ephemeral storage.
    pub fn from_store_thread_with_cookie_fallback(
        store: StoreThread,
        workspace: Workspace,
        settings: ServiceSettings,
        data_dir: &Path,
        writable: bool,
    ) -> Result<Self, ServiceError> {
        match Self::from_store_thread_secure(
            store.clone(),
            workspace.clone(),
            settings.clone(),
            data_dir,
            writable,
        ) {
            Ok(service) => Ok(service),
            Err(ServiceError::CookieStorage(error)) => {
                let service = Self::from_store_thread_with_cookies(
                    store, workspace, settings, data_dir, writable, None,
                );
                *service
                    .inner
                    .cookie_warning
                    .write()
                    .unwrap_or_else(PoisonError::into_inner) = Some(format!(
                    "Cookies could not be opened securely: {error}. Existing encrypted Cookie data was left untouched; this session uses in-memory Cookies."
                ));
                Ok(service)
            }
            Err(error) => Err(error),
        }
    }

    /// The store thread this service writes through, for the process that
    /// owns the workspace and wants to expose it over IPC.
    pub fn store_thread(&self) -> StoreThread {
        self.inner.store.clone()
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        store: StoreThread,
        workspace: Workspace,
        settings: ServiceSettings,
        lock: Option<DataDirLock>,
        writable: bool,
        data_dir: Option<&Path>,
        cookie_json: Option<&str>,
        cookie_warning: Option<String>,
        cookie_vault: CookieVault,
    ) -> Self {
        let cookies = new_shared_cookie_jar(cookie_json).unwrap_or_else(|error| {
            log::error!("{error}; starting with an empty cookie jar");
            new_shared_cookie_jar(None).expect("an empty cookie jar always builds")
        });
        let (events, _) = broadcast::channel(64);
        Self {
            inner: Arc::new(Inner {
                store,
                workspace: RwLock::new(workspace),
                revision: AtomicU64::new(0),
                settings: RwLock::new(settings),
                cookies,
                cookie_vault: RwLock::new(cookie_vault),
                cookie_warning: RwLock::new(cookie_warning),
                client: RwLock::new(None),
                oauth: crate::oauth_profiles::OAuthState::default(),
                events,
                responses: RwLock::new(HashMap::new()),
                runs: Mutex::new(HashMap::new()),
                run_controls: Mutex::new(HashMap::new()),
                streams: crate::stream::StreamRegistry::default(),
                writable,
                data_dir: data_dir.map(Path::to_path_buf),
                _lock: Mutex::new(lock),
            }),
        }
    }

    pub fn writable(&self) -> bool {
        self.inner.writable
    }

    /// Keeps integration tests independent of the developer's native
    /// credential store. This API is absent from release builds.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn use_in_memory_cookie_vault_for_tests(&self) {
        *self
            .inner
            .cookie_vault
            .write()
            .unwrap_or_else(PoisonError::into_inner) = CookieVault::process_in_memory();
    }

    pub fn data_dir(&self) -> &Path {
        self.inner
            .data_dir
            .as_deref()
            .unwrap_or_else(|| Path::new("."))
    }

    pub fn cookie_records(&self) -> Vec<CookieRecord> {
        cookie_records(&self.inner.cookies)
    }

    pub fn cookie_records_for_url(&self, url: &str) -> Result<Vec<CookieRecord>, ServiceError> {
        cookie_records_for_url(&self.inner.cookies, url).map_err(ServiceError::Invalid)
    }

    pub fn cookie_jar_json(&self) -> Result<String, ServiceError> {
        cookie_jar_json(&self.inner.cookies).map_err(ServiceError::Invalid)
    }

    pub fn cookie_storage_warning(&self) -> Option<String> {
        self.inner
            .cookie_warning
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn upsert_cookie(
        &self,
        set_cookie: &str,
        request_url: &str,
    ) -> Result<CookieRecord, ServiceError> {
        upsert_cookie(&self.inner.cookies, set_cookie, request_url)
            .map(|outcome| outcome.record)
            .map_err(|error| ServiceError::Invalid(error.to_string()))
    }

    pub fn upsert_structured_cookie(
        &self,
        cookie: &CookieWrite,
        request_url: &str,
    ) -> Result<CookieRecord, ServiceError> {
        upsert_structured_cookie(&self.inner.cookies, cookie, request_url)
            .map(|outcome| outcome.record)
            .map_err(|error| ServiceError::Invalid(error.to_string()))
    }

    pub fn delete_cookie(&self, domain: &str, path: &str, name: &str) -> bool {
        delete_cookie(&self.inner.cookies, domain, path, name)
    }

    pub fn delete_cookies_for_url(
        &self,
        request_url: &str,
        name: Option<&str>,
    ) -> Result<usize, ServiceError> {
        delete_cookies_for_url(&self.inner.cookies, request_url, name)
            .map_err(ServiceError::Invalid)
    }

    pub fn clear_cookies(&self) {
        clear_cookies(&self.inner.cookies);
    }

    pub async fn persist_cookie_jar(&self) -> Result<(), ServiceError> {
        if !self.inner.writable {
            return Err(ServiceError::WorkspaceInUse(
                "cookies can't be saved in the read-only workspace".to_owned(),
            ));
        }
        let cookie_json = self.cookie_jar_json()?;
        let vault = self
            .inner
            .cookie_vault
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let envelope = vault
            .encrypt(&cookie_json)
            .await
            .map_err(|error| ServiceError::CookieStorage(error.to_string()))?;
        let store = self.inner.store.clone();
        store
            .run(move |store| {
                let had_legacy = store
                    .load_session::<serde_json::Value>()?
                    .and_then(|session| session.get("http_cookies_json").cloned())
                    .is_some();
                if had_legacy {
                    rustman_store::migrate_legacy_cookie_blob(store.connection(), &envelope)
                        .map_err(StoreError::new)?;
                    rustman_store::compact_secure_blobs(store.connection())
                        .map_err(StoreError::new)?;
                } else {
                    rustman_store::save_secure_blob(
                        store.connection(),
                        rustman_store::SECURE_COOKIE_JAR,
                        &envelope,
                    )
                    .map_err(StoreError::new)?;
                }
                Ok(())
            })
            .await
            .map_err(Into::into)
    }

    /// Encrypts a Cookie Jar into a data directory when this process can take
    /// its writer lock. Used by headless CLI runs that keep the workspace in
    /// memory but must not write plaintext Cookies.
    pub async fn persist_cookie_jar_to_data_dir(
        data_dir: &Path,
        cookie_json: &str,
    ) -> Result<bool, ServiceError> {
        if !data_dir.join("rustman.db").is_file() {
            return Ok(false);
        }
        let data =
            open_app_data(data_dir).map_err(|error| ServiceError::Store(error.to_string()))?;
        if data.read_only.is_some() {
            return Ok(false);
        }
        let store = SqliteStore::from_connection(data.conn);
        let envelope = CookieVault::default()
            .encrypt(cookie_json)
            .await
            .map_err(|error| ServiceError::CookieStorage(error.to_string()))?;
        let had_legacy = saved_cookie_json(&store).is_some();
        if had_legacy {
            rustman_store::migrate_legacy_cookie_blob(store.connection(), &envelope)
                .map_err(ServiceError::Store)?;
            rustman_store::compact_secure_blobs(store.connection()).map_err(ServiceError::Store)?;
        } else {
            rustman_store::save_secure_blob(
                store.connection(),
                rustman_store::SECURE_COOKIE_JAR,
                &envelope,
            )
            .map_err(ServiceError::Store)?;
        }
        Ok(true)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ServiceEvent> {
        self.inner.events.subscribe()
    }

    pub fn snapshot(&self) -> WorkspaceSnapshot {
        let guard = self
            .inner
            .workspace
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let workspace = guard.clone();
        WorkspaceSnapshot {
            revision: self.inner.revision.load(Ordering::SeqCst),
            active_environment: workspace
                .environments
                .iter()
                .find(|env| env.is_active)
                .map(|env| env.id.clone()),
            workspace,
        }
    }

    pub fn settings(&self) -> ServiceSettings {
        self.inner
            .settings
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Replaces the settings; a changed TLS setup drops the pooled client.
    pub fn set_settings(&self, settings: ServiceSettings) {
        let tls_changed = {
            let current = self
                .inner
                .settings
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            current.tls != settings.tls
        };
        *self
            .inner
            .settings
            .write()
            .unwrap_or_else(PoisonError::into_inner) = settings;
        if tls_changed {
            *self
                .inner
                .client
                .write()
                .unwrap_or_else(PoisonError::into_inner) = None;
        }
    }

    pub(crate) fn update_globals(
        &self,
        globals: rustman_core::variables::Variables,
        origin: Origin,
    ) {
        let mut settings = self.settings();
        settings.globals = globals.clone();
        self.set_settings(settings);
        let _ = self
            .inner
            .events
            .send(ServiceEvent::GlobalsChanged { globals, origin });
    }

    pub(crate) fn authorize(&self, action: Action, confirmed: bool) -> Result<(), ServiceError> {
        authorize(self.settings().permission, action, confirmed)
    }

    /// Checks `include_secrets` against the permission mode.
    pub(crate) fn allow_secrets(&self, include_secrets: bool) -> Result<(), ServiceError> {
        if include_secrets {
            self.authorize(Action::Secrets, false)?;
        }
        Ok(())
    }

    pub(crate) fn transport(
        &self,
        settings: &ServiceSettings,
    ) -> Result<ReqwestTransport, ServiceError> {
        let transport = self
            .inner
            .client
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|(tls, _)| *tls == settings.tls)
            .map(|(_, transport)| transport.clone());
        let transport = match transport {
            Some(transport) => transport,
            None => {
                let transport = ReqwestTransport::with_tls_and_cookies(
                    settings.tls,
                    self.inner.cookies.clone(),
                )
                .map_err(ServiceError::Transport)?;
                let mut cached = self
                    .inner
                    .client
                    .write()
                    .unwrap_or_else(PoisonError::into_inner);
                // Parallel sends can both build the first client. Use its
                // cookie jar once either has put it in the cache.
                if let Some((tls, existing)) = cached.as_ref()
                    && *tls == settings.tls
                {
                    existing.clone()
                } else {
                    *cached = Some((settings.tls, transport.clone()));
                    transport
                }
            }
        };
        Ok(transport.with_client_certificates(settings.client_certificates.clone()))
    }

    /// Applies `changes` to the snapshot at once and to SQLite in order,
    /// waiting for the commit. The snapshot is reloaded if the write fails.
    pub async fn apply(&self, changes: Vec<Change>, origin: Origin) -> Result<u64, ServiceError> {
        self.apply_checked(changes, origin, None, None).await
    }

    pub(crate) async fn apply_checked(
        &self,
        changes: Vec<Change>,
        origin: Origin,
        expected: Option<u64>,
        journal: Option<rustman_store::Journal>,
    ) -> Result<u64, ServiceError> {
        if !self.inner.writable {
            return Err(ServiceError::WorkspaceInUse(
                "this process opened the workspace read-only".to_owned(),
            ));
        }
        let revision = self.stage(&changes, expected)?;
        let store = self.inner.store.clone();
        let write = store.run(move |store| match journal {
            Some(journal) => store.apply_import(&changes, journal),
            None => store.apply(&changes),
        });
        match write.await {
            Ok(()) => {
                let _ = self
                    .inner
                    .events
                    .send(ServiceEvent::WorkspaceChanged { revision, origin });
                Ok(revision)
            }
            Err(error) => {
                if let Err(reload) = self.reload().await {
                    log::error!("couldn't reload the workspace after a failed write: {reload}");
                }
                let _ = self.inner.events.send(ServiceEvent::WriteFailed {
                    revision,
                    error: error.to_string(),
                });
                Err(error.into())
            }
        }
    }

    /// Applies `changes` to the snapshot, then queues the write. For the
    /// GUI, whose reducer has already drawn the change.
    pub fn apply_local(&self, changes: Vec<Change>, origin: Origin) {
        if !self.inner.writable {
            return;
        }
        let Ok(revision) = self.stage(&changes, None) else {
            return;
        };
        let store = self.inner.store.clone();
        let events = self.inner.events.clone();
        let service = self.clone();
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            log::warn!("no async runtime; dropping a queued workspace write");
            return;
        };
        handle.spawn(async move {
            match store.run(move |store| store.apply(&changes)).await {
                Ok(()) => {
                    let _ = events.send(ServiceEvent::WorkspaceChanged { revision, origin });
                }
                Err(error) => {
                    let _ = service.reload().await;
                    let _ = events.send(ServiceEvent::WriteFailed {
                        revision,
                        error: error.to_string(),
                    });
                }
            }
        });
    }

    fn stage(&self, changes: &[Change], expected: Option<u64>) -> Result<u64, ServiceError> {
        let mut workspace = self
            .inner
            .workspace
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if expected.is_some_and(|rev| rev != self.inner.revision.load(Ordering::SeqCst)) {
            return Err(ServiceError::Invalid(
                "Workspace changed. Review and retry.".into(),
            ));
        }
        for change in changes {
            tree::apply_change(&mut workspace, change);
        }
        Ok(self.inner.revision.fetch_add(1, Ordering::SeqCst) + 1)
    }

    async fn reload(&self) -> Result<(), StoreError> {
        let store = self.inner.store.clone();
        let workspace = store.run(|store| store.load_workspace()).await?;
        *self
            .inner
            .workspace
            .write()
            .unwrap_or_else(PoisonError::into_inner) = workspace;
        self.inner.revision.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    pub async fn flush(&self) -> Result<(), ServiceError> {
        let store = self.inner.store.clone();
        store
            .run(|_| Ok(()))
            .await
            .map_err(|e| ServiceError::Store(e.to_string()))
    }

    /// Re-reads the workspace from SQLite. The GUI's own writes land through
    /// its store thread, so the IPC handler calls this before each request.
    pub async fn refresh(&self) -> Result<(), ServiceError> {
        self.reload().await.map_err(Into::into)
    }

    // -- Collections -----------------------------------------------------

    pub fn list_collections(&self) -> Vec<Collection> {
        self.snapshot().workspace.collections
    }

    pub fn get_collection(&self, id: &str) -> Result<Collection, ServiceError> {
        self.snapshot()
            .workspace
            .collections
            .into_iter()
            .find(|collection| collection.id == id)
            .ok_or_else(|| ServiceError::NotFound {
                kind: "collection",
                id: id.to_owned(),
            })
    }

    /// A collection with its groups and requests, in tree order.
    pub fn collection_tree(&self, id: &str) -> Result<ImportedCollection, ServiceError> {
        let snapshot = self.snapshot();
        let collection = snapshot
            .workspace
            .collections
            .iter()
            .find(|collection| collection.id == id)
            .ok_or_else(|| ServiceError::NotFound {
                kind: "collection",
                id: id.to_owned(),
            })?
            .clone();
        let requests: Vec<SavedRequest> = snapshot
            .workspace
            .requests
            .iter()
            .filter(|request| request.collection_id == id)
            .cloned()
            .collect();
        Ok(ImportedCollection::from_parts(
            collection,
            &snapshot.workspace.groups,
            &requests,
        ))
    }

    pub async fn create_collection(
        &self,
        name: &str,
        origin: Origin,
    ) -> Result<Collection, ServiceError> {
        self.authorize(Action::Write, false)?;
        let name = name.trim();
        if name.is_empty() {
            return Err(ServiceError::Invalid(
                "a collection needs a name".to_owned(),
            ));
        }
        let collection = Collection::new(name.to_owned());
        self.apply(vec![Change::PutCollection(collection.clone())], origin)
            .await?;
        Ok(collection)
    }

    pub async fn rename_collection(
        &self,
        id: &str,
        name: &str,
        origin: Origin,
    ) -> Result<(), ServiceError> {
        self.authorize(Action::Write, false)?;
        self.get_collection(id)?;
        let name = name.trim();
        if name.is_empty() {
            return Err(ServiceError::Invalid(
                "a collection needs a name".to_owned(),
            ));
        }
        self.apply(
            vec![Change::RenameCollection {
                id: id.to_owned(),
                name: name.to_owned(),
            }],
            origin,
        )
        .await?;
        Ok(())
    }

    pub async fn delete_collection(
        &self,
        id: &str,
        confirm: bool,
        origin: Origin,
    ) -> Result<(), ServiceError> {
        self.authorize(Action::Delete, confirm)?;
        self.get_collection(id)?;
        self.apply(vec![Change::DeleteCollection { id: id.to_owned() }], origin)
            .await?;
        Ok(())
    }

    // -- Groups ----------------------------------------------------------

    pub fn list_groups(&self, collection_id: Option<&str>) -> Vec<Group> {
        let snapshot = self.snapshot();
        let allowed: Option<Vec<String>> = collection_id.map(|id| {
            tree::groups_under(&snapshot.workspace, id)
                .into_iter()
                .collect()
        });
        snapshot
            .workspace
            .groups
            .into_iter()
            .filter(|group| allowed.as_ref().is_none_or(|ids| ids.contains(&group.id)))
            .collect()
    }

    pub fn get_group(&self, id: &str) -> Result<Group, ServiceError> {
        self.snapshot()
            .workspace
            .groups
            .into_iter()
            .find(|group| group.id == id)
            .ok_or_else(|| ServiceError::NotFound {
                kind: "group",
                id: id.to_owned(),
            })
    }

    pub async fn create_group(
        &self,
        collection_id: &str,
        parent_group_id: Option<&str>,
        name: &str,
        origin: Origin,
    ) -> Result<Group, ServiceError> {
        self.authorize(Action::Write, false)?;
        self.get_collection(collection_id)?;
        let (parent_id, parent_is_collection) = match parent_group_id {
            Some(parent) => {
                let group = self.get_group(parent)?;
                if tree::root_collection(&self.snapshot().workspace, parent).as_deref()
                    != Some(collection_id)
                {
                    return Err(ServiceError::Invalid(
                        "the parent group belongs to another collection".to_owned(),
                    ));
                }
                (group.id, false)
            }
            None => (collection_id.to_owned(), true),
        };
        let order = {
            let snapshot = self.snapshot();
            tree::next_group_order(&snapshot.workspace, &parent_id, parent_is_collection)
        };
        let name = name.trim();
        if name.is_empty() {
            return Err(ServiceError::Invalid("a group needs a name".to_owned()));
        }
        let group = Group::new(parent_id, parent_is_collection, name.to_owned(), order);
        self.apply(vec![Change::AddGroup(group.clone())], origin)
            .await?;
        Ok(group)
    }

    pub async fn rename_group(
        &self,
        id: &str,
        name: &str,
        origin: Origin,
    ) -> Result<(), ServiceError> {
        self.authorize(Action::Write, false)?;
        self.get_group(id)?;
        let name = name.trim();
        if name.is_empty() {
            return Err(ServiceError::Invalid("a group needs a name".to_owned()));
        }
        self.apply(
            vec![Change::RenameGroup {
                id: id.to_owned(),
                name: name.to_owned(),
            }],
            origin,
        )
        .await?;
        Ok(())
    }

    pub async fn delete_group(
        &self,
        id: &str,
        confirm: bool,
        origin: Origin,
    ) -> Result<(), ServiceError> {
        self.authorize(Action::Delete, confirm)?;
        self.get_group(id)?;
        self.apply(vec![Change::DeleteGroup { id: id.to_owned() }], origin)
            .await?;
        Ok(())
    }

    // -- Requests --------------------------------------------------------

    pub fn list_requests(&self, filter: &RequestFilter) -> Vec<SavedRequest> {
        self.snapshot()
            .workspace
            .requests
            .into_iter()
            .filter(|request| {
                filter
                    .collection_id
                    .as_ref()
                    .is_none_or(|id| request.collection_id == *id)
            })
            .filter(|request| match &filter.group_id {
                Some(group) => request.group_id.as_ref() == Some(group),
                None => true,
            })
            .filter(|request| match &filter.query {
                Some(query) => matches_query(request, query),
                None => true,
            })
            .collect()
    }

    pub fn get_request(&self, id: &str) -> Result<SavedRequest, ServiceError> {
        self.snapshot()
            .workspace
            .requests
            .into_iter()
            .find(|request| request.id == id)
            .ok_or_else(|| ServiceError::NotFound {
                kind: "request",
                id: id.to_owned(),
            })
    }

    pub fn request_view(
        &self,
        id: &str,
        include_secrets: bool,
    ) -> Result<SavedRequest, ServiceError> {
        self.authorize(Action::Read, false)?;
        self.allow_secrets(include_secrets)?;
        Ok(redact::request_for_output(
            &self.get_request(id)?,
            include_secrets,
        ))
    }

    pub async fn create_request(
        &self,
        collection_id: &str,
        group_id: Option<&str>,
        draft: &RequestDraft,
        origin: Origin,
    ) -> Result<SavedRequest, ServiceError> {
        self.authorize(Action::Write, false)?;
        self.get_collection(collection_id)?;
        if let Some(group) = group_id {
            self.get_group(group)?;
            if tree::root_collection(&self.snapshot().workspace, group).as_deref()
                != Some(collection_id)
            {
                return Err(ServiceError::Invalid(
                    "the group belongs to another collection".to_owned(),
                ));
            }
        }
        let order = {
            let snapshot = self.snapshot();
            tree::next_request_order(&snapshot.workspace, collection_id, group_id)
        };
        let name = draft
            .name
            .clone()
            .unwrap_or_else(|| "Untitled request".to_owned());
        let mut request = SavedRequest::new_in_group(
            collection_id.to_owned(),
            group_id.map(Into::into),
            name,
            order,
        );
        draft.apply_to(&mut request);
        self.apply(vec![Change::PutRequest(Box::new(request.clone()))], origin)
            .await?;
        Ok(request)
    }

    pub async fn update_request(
        &self,
        id: &str,
        draft: &RequestDraft,
        origin: Origin,
    ) -> Result<SavedRequest, ServiceError> {
        self.authorize(Action::Write, false)?;
        let mut request = self.get_request(id)?;
        let collection_id = request.collection_id.clone();
        draft.apply_to(&mut request);
        if let Some(group) = &request.group_id
            && tree::root_collection(&self.snapshot().workspace, group).as_deref()
                != Some(collection_id.as_str())
        {
            return Err(ServiceError::Invalid(
                "the group belongs to another collection".to_owned(),
            ));
        }
        self.apply(vec![Change::PutRequest(Box::new(request.clone()))], origin)
            .await?;
        Ok(request)
    }

    pub async fn delete_request(
        &self,
        id: &str,
        confirm: bool,
        origin: Origin,
    ) -> Result<(), ServiceError> {
        self.authorize(Action::Delete, confirm)?;
        self.get_request(id)?;
        self.apply(vec![Change::DeleteRequest { id: id.to_owned() }], origin)
            .await?;
        Ok(())
    }

    pub async fn duplicate_request(
        &self,
        id: &str,
        name: Option<&str>,
        origin: Origin,
    ) -> Result<SavedRequest, ServiceError> {
        self.authorize(Action::Write, false)?;
        let original = self.get_request(id)?;
        let name = match name {
            Some(name) if !name.trim().is_empty() => name.trim().to_owned(),
            _ => unique_copy_name(&self.snapshot().workspace, &original),
        };
        let order = {
            let snapshot = self.snapshot();
            tree::next_request_order(
                &snapshot.workspace,
                &original.collection_id,
                original.group_id.as_deref(),
            )
        };
        let mut copy = original.duplicate_in(original.collection_id.clone(), name);
        copy.sort_order = order;
        self.apply(vec![Change::PutRequest(Box::new(copy.clone()))], origin)
            .await?;
        Ok(copy)
    }

    pub async fn move_request(
        &self,
        id: &str,
        collection_id: &str,
        group_id: Option<&str>,
        sort_order: Option<i64>,
        origin: Origin,
    ) -> Result<SavedRequest, ServiceError> {
        self.authorize(Action::Write, false)?;
        let mut request = self.get_request(id)?;
        self.get_collection(collection_id)?;
        if let Some(group) = group_id {
            self.get_group(group)?;
            if tree::root_collection(&self.snapshot().workspace, group).as_deref()
                != Some(collection_id)
            {
                return Err(ServiceError::Invalid(
                    "the group belongs to another collection".to_owned(),
                ));
            }
        }
        let order = sort_order.unwrap_or_else(|| {
            tree::next_request_order(&self.snapshot().workspace, collection_id, group_id)
        });
        request.collection_id = collection_id.to_owned();
        request.group_id = group_id.map(Into::into);
        request.sort_order = order;
        self.apply(vec![Change::PutRequest(Box::new(request.clone()))], origin)
            .await?;
        Ok(request)
    }

    // -- Environments ----------------------------------------------------

    pub fn list_environments(&self) -> Vec<AppEnvironment> {
        self.snapshot().workspace.environments
    }

    pub fn get_environment(&self, id: &str) -> Result<AppEnvironment, ServiceError> {
        self.snapshot()
            .workspace
            .environments
            .into_iter()
            .find(|env| env.id == id)
            .ok_or_else(|| ServiceError::NotFound {
                kind: "environment",
                id: id.to_owned(),
            })
    }

    pub fn active_environment(&self) -> Option<AppEnvironment> {
        self.snapshot()
            .workspace
            .environments
            .into_iter()
            .find(|env| env.is_active)
    }

    pub async fn create_environment(
        &self,
        name: &str,
        variables: HashMap<String, String>,
        origin: Origin,
    ) -> Result<AppEnvironment, ServiceError> {
        self.authorize(Action::Write, false)?;
        let name = name.trim();
        if name.is_empty() {
            return Err(ServiceError::Invalid(
                "an environment needs a name".to_owned(),
            ));
        }
        let environment = AppEnvironment {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.to_owned(),
            variables,
            secret_keys: Default::default(),
            is_active: false,
        };
        self.apply(vec![Change::PutEnvironment(environment.clone())], origin)
            .await?;
        Ok(environment)
    }

    pub async fn update_environment(
        &self,
        id: &str,
        name: Option<&str>,
        variables: Option<HashMap<String, String>>,
        origin: Origin,
    ) -> Result<AppEnvironment, ServiceError> {
        self.authorize(Action::Write, false)?;
        let mut environment = self.get_environment(id)?;
        if let Some(name) = name {
            let name = name.trim();
            if name.is_empty() {
                return Err(ServiceError::Invalid(
                    "an environment needs a name".to_owned(),
                ));
            }
            environment.name = name.to_owned();
        }
        if let Some(variables) = variables {
            environment
                .secret_keys
                .retain(|key| variables.contains_key(key));
            environment.variables = variables;
        }
        self.apply(vec![Change::PutEnvironment(environment.clone())], origin)
            .await?;
        Ok(environment)
    }

    pub async fn delete_environment(
        &self,
        id: &str,
        confirm: bool,
        origin: Origin,
    ) -> Result<(), ServiceError> {
        self.authorize(Action::Delete, confirm)?;
        self.get_environment(id)?;
        self.apply(
            vec![Change::DeleteEnvironment { id: id.to_owned() }],
            origin,
        )
        .await?;
        Ok(())
    }

    pub async fn activate_environment(
        &self,
        id: Option<&str>,
        origin: Origin,
    ) -> Result<(), ServiceError> {
        self.authorize(Action::Write, false)?;
        if let Some(id) = id {
            self.get_environment(id)?;
        }
        self.apply(
            vec![Change::ActivateEnvironment {
                id: id.map(ToOwned::to_owned),
            }],
            origin,
        )
        .await?;
        Ok(())
    }

    pub async fn set_environment_variable(
        &self,
        environment_id: &str,
        name: &str,
        value: &str,
        secret: bool,
        origin: Origin,
    ) -> Result<AppEnvironment, ServiceError> {
        self.authorize(Action::Write, false)?;
        let mut environment = self.get_environment(environment_id)?;
        if name.trim().is_empty() {
            return Err(ServiceError::Invalid("a variable needs a name".to_owned()));
        }
        environment
            .variables
            .insert(name.to_owned(), value.to_owned());
        if secret {
            environment.secret_keys.insert(name.to_owned());
        }
        self.apply(vec![Change::PutEnvironment(environment.clone())], origin)
            .await?;
        Ok(environment)
    }

    pub async fn delete_environment_variable(
        &self,
        environment_id: &str,
        name: &str,
        confirm: bool,
        origin: Origin,
    ) -> Result<AppEnvironment, ServiceError> {
        self.authorize(Action::Delete, confirm)?;
        let mut environment = self.get_environment(environment_id)?;
        environment.variables.remove(name);
        environment.secret_keys.remove(name);
        self.apply(vec![Change::PutEnvironment(environment.clone())], origin)
            .await?;
        Ok(environment)
    }

    pub fn environment_view(
        &self,
        id: &str,
        include_secrets: bool,
    ) -> Result<AppEnvironment, ServiceError> {
        self.authorize(Action::Read, false)?;
        self.allow_secrets(include_secrets)?;
        Ok(redact::environment_for_output(
            &self.get_environment(id)?,
            include_secrets,
        ))
    }

    // -- History ---------------------------------------------------------

    pub async fn list_history(&self, limit: usize) -> Result<Vec<HistorySummary>, ServiceError> {
        self.authorize(Action::Read, false)?;
        let store = self.inner.store.clone();
        let limit = i64::try_from(limit.min(500)).unwrap_or(500);
        let wanted = usize::try_from(limit).unwrap_or(500);
        store
            .run(move |store| {
                rustman_store::history_summaries(store.connection(), wanted)
                    .map_err(StoreError::new)
            })
            .await
            .map_err(Into::into)
    }

    pub async fn history_detail(&self, id: &str) -> Result<HistoryEntry, ServiceError> {
        self.authorize(Action::Read, false)?;
        let store = self.inner.store.clone();
        let id = id.to_owned();
        let lookup = id.clone();
        let entry = store
            .run(move |store| {
                rustman_store::history_entry(store.connection(), &lookup).map_err(StoreError::new)
            })
            .await?;
        entry.ok_or_else(|| ServiceError::NotFound {
            kind: "history entry",
            id: id.clone(),
        })
    }

    pub async fn clear_history(&self, confirm: bool) -> Result<(), ServiceError> {
        self.authorize(Action::Delete, confirm)?;
        let store = self.inner.store.clone();
        store
            .run(rustman_core::store::HistoryStore::clear_history)
            .await
            .map_err(Into::into)
    }

    pub fn last_response(
        &self,
        request_id: &str,
    ) -> Option<rustman_core::domain::response::HttpResponse> {
        self.inner
            .responses
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(request_id)
            .cloned()
    }
}

pub fn load_persisted_cookie_jar(
    store: &SqliteStore,
    writable: bool,
) -> Result<(Option<String>, Option<String>), ServiceError> {
    load_persisted_cookie_jar_with_vault(store, writable, &CookieVault::default())
}

fn load_persisted_cookie_jar_with_vault(
    store: &SqliteStore,
    writable: bool,
    vault: &CookieVault,
) -> Result<(Option<String>, Option<String>), ServiceError> {
    let secure =
        rustman_store::load_secure_blob(store.connection(), rustman_store::SECURE_COOKIE_JAR)
            .map_err(ServiceError::Store)?;
    if let Some(envelope) = secure {
        return vault
            .decrypt_blocking(&envelope)
            .map(|jar| (Some(jar), None))
            .map_err(|error| ServiceError::CookieStorage(error.to_string()));
    }
    let Some(plaintext) = saved_cookie_json(store) else {
        return Ok((None, None));
    };
    if !writable {
        return Ok((
            Some(plaintext),
            Some(
                "The read-only workspace still has legacy plaintext Cookies; they are used for this session and will not be rewritten"
                    .to_owned(),
            ),
        ));
    }
    let envelope = match vault.encrypt_blocking(&plaintext) {
        Ok(envelope) => envelope,
        Err(error) => {
            return Ok((
                Some(plaintext),
                Some(format!(
                    "{error}; legacy plaintext Cookies are used for this session and will not be rewritten as plaintext"
                )),
            ));
        }
    };
    if let Err(error) = rustman_store::migrate_legacy_cookie_blob(store.connection(), &envelope)
        .map_err(ServiceError::Store)
    {
        return Ok((
            Some(plaintext),
            Some(format!(
                "Cookies could not be migrated from legacy plaintext and will not be rewritten as plaintext: {error}"
            )),
        ));
    }
    let warning = rustman_store::compact_secure_blobs(store.connection())
        .err()
        .map(|error| format!("Cookies are encrypted, but SQLite compaction failed: {error}"));
    Ok((Some(plaintext), warning))
}

pub fn persist_globals_to_data_dir(
    data_dir: &Path,
    globals: &rustman_core::variables::Variables,
) -> Result<bool, ServiceError> {
    if !data_dir.join("rustman.db").is_file() {
        return Ok(false);
    }
    let data = open_app_data(data_dir).map_err(|error| ServiceError::Store(error.to_string()))?;
    if data.read_only.is_some() {
        return Ok(false);
    }
    let mut store = SqliteStore::from_connection(data.conn);
    let mut session = store
        .load_session::<serde_json::Value>()?
        .unwrap_or_else(|| serde_json::json!({}));
    let object = session
        .as_object_mut()
        .ok_or_else(|| ServiceError::Store("the saved session is not a JSON object".to_owned()))?;
    object.insert(
        "global_variables_text".to_owned(),
        serde_json::Value::String(globals.to_lines()),
    );
    store.save_session(&session)?;
    Ok(true)
}

fn saved_cookie_json(store: &impl SessionStore) -> Option<String> {
    store
        .load_session::<serde_json::Value>()
        .ok()
        .flatten()
        .and_then(|session| {
            session
                .get("http_cookies_json")?
                .as_str()
                .map(str::to_owned)
        })
}

fn matches_query(request: &SavedRequest, query: &str) -> bool {
    let query = query.to_ascii_lowercase();
    request.name.to_ascii_lowercase().contains(&query)
        || request.url.to_ascii_lowercase().contains(&query)
        || request
            .method
            .as_str()
            .to_ascii_lowercase()
            .contains(&query)
}

fn unique_copy_name(workspace: &Workspace, original: &SavedRequest) -> String {
    let base = format!("{} copy", original.name);
    let taken = |name: &str| {
        workspace
            .requests
            .iter()
            .any(|request| request.collection_id == original.collection_id && request.name == name)
    };
    if !taken(&base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|name| !taken(name))
        .unwrap_or(base)
}

#[cfg(test)]
mod fallback_tests {
    use super::*;

    #[tokio::test]
    async fn unreadable_encrypted_cookies_do_not_make_the_workspace_ephemeral() {
        let store = SqliteStore::open_in_memory().unwrap();
        rustman_store::save_secure_blob(
            store.connection(),
            rustman_store::SECURE_COOKIE_JAR,
            "damaged-envelope",
        )
        .unwrap();
        let thread = StoreThread::spawn(store).unwrap();
        let service = Service::from_store_thread_with_cookie_fallback(
            thread,
            Workspace::default(),
            ServiceSettings::default(),
            Path::new("/unused-in-memory"),
            true,
        )
        .unwrap();

        let warning = service.cookie_storage_warning().unwrap();
        assert!(warning.contains("left untouched"), "{warning}");
        assert!(warning.contains("in-memory Cookies"), "{warning}");

        let collection = service
            .create_collection("Durable", Origin::Gui)
            .await
            .unwrap();
        assert_eq!(service.list_collections()[0].id, collection.id);
        service.flush().await.unwrap();
    }
}

//! Rustman's shared application service.
//!
//! The GUI, `rustman-cli` and `rustman-mcp` all call this crate for workspace
//! changes and request sends, so script, environment and history rules exist
//! once. It owns no windows and no MCP transport.

pub mod automation;
mod cookie_vault;
mod diagnostics;
mod error;
mod imports;
pub mod oauth;
mod oauth_profiles;
mod oauth_vault;
mod policy;
mod preview;
pub use preview::ImportPreview;
mod postman_scripts;
mod redact;
pub mod report;

/// Entry points call this before normal startup so the same executable can
/// act as the isolated Postman JavaScript helper.
pub fn run_postman_worker_if_requested() -> bool {
    rustman_postman_js::run_stdio_worker_if_requested()
}
pub mod rpc;
mod run;
mod send;
mod service;
mod settings;
mod stream;
mod workspace;

pub use diagnostics::validate_openapi;
pub use error::ServiceError;
pub use imports::ImportSummary;
pub use oauth_profiles::{OAuthProfile, OAuthStatus};
pub use policy::{Action, is_metadata_ip};
pub use redact::{environment_for_output, request_for_output};
pub use run::RunOptions;
pub use rustman_core::domain::run::{RunHistorySummary, RunResult, RunState, RunSummary};
pub use service::{
    Origin, RawRequest, RequestDraft, RequestFilter, SendOutcome, SendRequestOptions, Service,
    ServiceEvent, WorkspaceSnapshot, load_persisted_cookie_jar, persist_globals_to_data_dir,
};
pub use settings::{
    DEFAULT_TIMEOUT, HARD_BODY_LIMIT, HARD_TIMEOUT, NetworkPolicy, PermissionMode, ServiceSettings,
};
pub use stream::{StreamPoll, StreamStartOptions, StreamState, StreamedEvent};

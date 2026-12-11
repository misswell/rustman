//! Rustman's shared application service.
//!
//! The GUI, `rustman-cli` and `rustman-mcp` all call this crate for workspace
//! changes and request sends, so script, environment and history rules exist
//! once. It owns no windows and no MCP transport.

mod diagnostics;
mod error;
mod imports;
pub mod oauth;
mod oauth_profiles;
mod oauth_vault;
mod policy;
mod redact;
pub mod rpc;
mod run;
mod send;
mod service;
mod settings;
mod workspace;

pub use diagnostics::validate_openapi;
pub use error::ServiceError;
pub use imports::ImportSummary;
pub use oauth_profiles::{OAuthProfile, OAuthStatus};
pub use policy::{Action, is_metadata_ip};
pub use redact::{environment_for_output, request_for_output};
pub use run::{RunOptions, RunResult, RunState, RunSummary};
pub use service::{
    Origin, RawRequest, RequestDraft, RequestFilter, SendOutcome, SendRequestOptions, Service,
    ServiceEvent, WorkspaceSnapshot,
};
pub use settings::{
    DEFAULT_TIMEOUT, HARD_BODY_LIMIT, HARD_TIMEOUT, NetworkPolicy, PermissionMode, ServiceSettings,
};

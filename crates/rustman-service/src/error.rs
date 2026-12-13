//! Errors at the service boundary.

use std::error::Error;
use std::fmt;

use rustman_core::store::StoreError;

/// Why an operation failed, worded so an MCP client can show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceError {
    /// The id names nothing in the workspace.
    NotFound { kind: &'static str, id: String },
    /// The caller sent a value the operation can't use.
    Invalid(String),
    /// The current permission mode doesn't allow this operation.
    PermissionDenied(String),
    /// This process doesn't own the data directory, so it can't write.
    WorkspaceInUse(String),
    /// A dangerous operation needs `confirm: true`.
    ConfirmationRequired(String),
    /// SQLite or the storage thread failed.
    Store(String),
    /// Cookie encryption or the operating-system credential store failed.
    CookieStorage(String),
    /// The request failed before a response came back.
    Transport(String),
    /// The network policy refused the target.
    Blocked(String),
    /// The caller cancelled the operation.
    Cancelled,
    /// A configured hard limit would be exceeded.
    Limit(String),
}

impl ServiceError {
    /// A stable machine-readable code for protocol layers.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound { .. } => "not_found",
            Self::Invalid(_) => "invalid_argument",
            Self::PermissionDenied(_) => "permission_denied",
            Self::WorkspaceInUse(_) => "workspace_in_use",
            Self::ConfirmationRequired(_) => "confirmation_required",
            Self::Store(_) => "store_error",
            Self::CookieStorage(_) => "cookie_storage_error",
            Self::Transport(_) => "transport_error",
            Self::Blocked(_) => "blocked",
            Self::Cancelled => "cancelled",
            Self::Limit(_) => "limit_exceeded",
        }
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { kind, id } => write!(f, "no {kind} has the id '{id}'"),
            Self::Invalid(message)
            | Self::PermissionDenied(message)
            | Self::WorkspaceInUse(message)
            | Self::ConfirmationRequired(message)
            | Self::Store(message)
            | Self::CookieStorage(message)
            | Self::Transport(message)
            | Self::Blocked(message)
            | Self::Limit(message) => f.write_str(message),
            Self::Cancelled => f.write_str("the operation was cancelled"),
        }
    }
}

impl Error for ServiceError {}

impl From<StoreError> for ServiceError {
    fn from(error: StoreError) -> Self {
        Self::Store(error.to_string())
    }
}

impl From<rusqlite::Error> for ServiceError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.to_string())
    }
}

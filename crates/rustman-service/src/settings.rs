//! Runtime settings shared by the GUI, the CLI and MCP.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use rustman_core::store::{SessionStore, StoreError};
use rustman_core::variables::Variables;
use rustman_http::{ClientCertificate, TlsOptions};

use crate::error::ServiceError;
use crate::oauth_profiles::OAuthProfile;

/// The largest body any caller may keep, matching `SendOptions::default`.
pub const HARD_BODY_LIMIT: usize = 10_000_000;
/// A single request never waits longer than this.
pub const HARD_TIMEOUT: Duration = Duration::from_secs(120);
/// The default timeout when nothing is configured.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Who may do what. Ordered from least to most capable.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// Read stored data, no network side effects and no writes.
    ReadOnly,
    /// Create, update, send and run. Deletes need confirmation.
    #[default]
    ReadWrite,
    /// Everything, including deletions without confirmation and revealed
    /// secrets when explicitly requested.
    FullAccess,
}

impl PermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::ReadWrite => "read_write",
            Self::FullAccess => "full_access",
        }
    }
}

impl std::str::FromStr for PermissionMode {
    type Err = ServiceError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "read_only" | "read-only" | "readonly" => Ok(Self::ReadOnly),
            "read_write" | "read-write" | "readwrite" => Ok(Self::ReadWrite),
            "full_access" | "full-access" | "full" => Ok(Self::FullAccess),
            other => Err(ServiceError::Invalid(format!(
                "unknown permission mode '{other}'; use read_only, read_write or full_access"
            ))),
        }
    }
}

/// What the network policy allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkPolicy {
    /// Allow loopback, RFC 1918 and IPv6 unique-local targets. On by default:
    /// a local API client has to reach the user's own machine.
    pub allow_private: bool,
    /// Allow everything that isn't private. On by default.
    pub allow_public: bool,
    /// Extra host names or IPs to refuse, on top of the metadata addresses.
    pub denied_hosts: Vec<String>,
}

impl Default for NetworkPolicy {
    fn default() -> Self {
        Self {
            allow_private: true,
            allow_public: true,
            denied_hosts: Vec::new(),
        }
    }
}

/// Everything the service needs to run a request the way the GUI would.
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceSettings {
    pub global_pre_request_script: String,
    pub global_test_script: String,
    pub timeout: Duration,
    pub body_limit: usize,
    pub tls: TlsOptions,
    pub client_certificates: Vec<ClientCertificate>,
    pub permission: PermissionMode,
    pub network: NetworkPolicy,
    /// Values shared by every entry point below environment scope.
    pub globals: Variables,
    pub oauth_profiles: Vec<OAuthProfile>,
}

impl Default for ServiceSettings {
    fn default() -> Self {
        Self {
            global_pre_request_script: String::new(),
            global_test_script: String::new(),
            timeout: DEFAULT_TIMEOUT,
            body_limit: HARD_BODY_LIMIT,
            tls: TlsOptions::default(),
            client_certificates: Vec::new(),
            permission: PermissionMode::default(),
            network: NetworkPolicy::default(),
            globals: Variables::default(),
            oauth_profiles: Vec::new(),
        }
    }
}

impl ServiceSettings {
    /// Reads the locally saved settings from the same session used by the GUI.
    pub fn load_session(store: &impl SessionStore) -> Result<Self, StoreError> {
        Ok(store
            .load_session::<StoredSession>()?
            .map_or_else(Self::default, |session| session.settings()))
    }

    /// A timeout inside the hard bounds, with anything under a second taken
    /// as a mistake and replaced by the default, as the app does.
    pub fn clamped_timeout(&self, requested: Option<Duration>) -> Duration {
        let timeout = requested.unwrap_or(self.timeout);
        if timeout < Duration::from_secs(1) || timeout > HARD_TIMEOUT {
            self.timeout.min(HARD_TIMEOUT)
        } else {
            timeout
        }
    }

    /// A body cap inside `1..=HARD_BODY_LIMIT`.
    pub fn clamped_body_limit(&self, requested: Option<usize>) -> usize {
        requested
            .unwrap_or(self.body_limit)
            .clamp(1, HARD_BODY_LIMIT)
    }
}

/// The fields of the app's session blob the service reads. The app's
/// `AppSession` has more; serde ignores them.
#[derive(Debug, Deserialize)]
pub(crate) struct StoredSession {
    #[serde(default)]
    pub global_pre_request_script: String,
    #[serde(default)]
    pub global_test_script: String,
    #[serde(default = "default_timeout_ms")]
    pub default_timeout_ms: u64,
    #[serde(default)]
    pub preview_limit_mb: Option<u8>,
    #[serde(default)]
    pub tls_accept_invalid_certs: bool,
    #[serde(default)]
    pub tls_http1_only: bool,
    #[serde(default)]
    pub tls_force_tls12: bool,
    #[serde(default)]
    pub tls_force_tls13: bool,
    #[serde(default)]
    pub client_certificates: Vec<ClientCertificate>,
    #[serde(default)]
    pub mcp_permission_mode: Option<String>,
    #[serde(default = "default_true")]
    pub mcp_allow_private: bool,
    #[serde(default = "default_true")]
    pub mcp_allow_public: bool,
    #[serde(default)]
    pub mcp_denied_hosts: Vec<String>,
    #[serde(default)]
    pub global_variables_text: String,
    #[serde(default)]
    pub oauth_profiles: Vec<OAuthProfile>,
}

fn default_timeout_ms() -> u64 {
    30_000
}

impl StoredSession {
    pub(crate) fn settings(&self) -> ServiceSettings {
        let pin = if self.tls_force_tls13 {
            rustman_http::TlsPin::Tls13
        } else if self.tls_force_tls12 {
            rustman_http::TlsPin::Tls12
        } else {
            rustman_http::TlsPin::Any
        };
        let permission = self
            .mcp_permission_mode
            .as_deref()
            .and_then(|mode| mode.parse().ok())
            .unwrap_or_default();
        ServiceSettings {
            global_pre_request_script: self.global_pre_request_script.clone(),
            global_test_script: self.global_test_script.clone(),
            timeout: Duration::from_millis(self.default_timeout_ms.max(1_000)),
            body_limit: self.preview_limit_mb.map_or(HARD_BODY_LIMIT, |mb| {
                usize::from(mb.clamp(1, 10)) * 1_000_000
            }),
            tls: TlsOptions {
                accept_invalid_certs: self.tls_accept_invalid_certs,
                http1_only: self.tls_http1_only,
                pin,
            },
            client_certificates: self.client_certificates.clone(),
            permission,
            network: NetworkPolicy {
                allow_private: self.mcp_allow_private,
                allow_public: self.mcp_allow_public,
                denied_hosts: self.mcp_denied_hosts.clone(),
            },
            globals: Variables::parse_lines(&self.global_variables_text).0,
            oauth_profiles: self.oauth_profiles.clone(),
        }
    }
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use rustman_core::variables::Resolver;

    use super::*;

    #[test]
    fn a_headless_service_reads_the_gui_global_variable_text() {
        let session: StoredSession = serde_json::from_str(
            r#"{"global_variables_text":"host=example.test\nsecret:token=abc"}"#,
        )
        .unwrap();
        let settings = session.settings();
        let mut resolver = Resolver::new(None, None, &settings.globals);
        assert_eq!(resolver.resolve("{{host}}").0, "example.test");
        assert!(settings.globals.secrets().contains("token"));
    }

    #[test]
    fn headless_requests_use_the_saved_preview_limit() {
        for (session, expected) in [
            ("{}", HARD_BODY_LIMIT),
            (r#"{"preview_limit_mb":4}"#, 4_000_000),
            (r#"{"preview_limit_mb":0}"#, 1_000_000),
        ] {
            let stored: StoredSession = serde_json::from_str(session).unwrap();
            assert_eq!(stored.settings().clamped_body_limit(None), expected);
        }
    }
}

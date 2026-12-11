//! OAuth 2.0 grants shared by the GUI and CLI.
//!
//! Callers open the browser, serialize any refreshes for a credential, and
//! store secrets in their credential store. This module holds them in memory
//! only for the protocol exchange and its result.

mod callback;
mod token;

use std::collections::HashSet;
use std::fmt;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::CancellationToken;
use url::{Host, Url};

use crate::{NetworkPolicy, policy};

pub use token::{TokenSet, client_credentials, refresh};

/// Runtime configuration. Client secrets and issued tokens are passed separately.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthConfig {
    pub grant: OAuthGrant,
    pub token_url: String,
    pub client_id: String,
    #[serde(default)]
    pub client_auth: ClientAuth,
    /// Space-delimited OAuth scope. An empty value requests the provider default.
    #[serde(default)]
    pub scope: String,
    /// Optional provider-specific audience for authorization and client credentials.
    #[serde(default)]
    pub audience: String,
}

impl fmt::Debug for OAuthConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthConfig")
            .field("grant", &self.grant)
            .field("client_auth", &self.client_auth)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OAuthGrant {
    AuthorizationCode {
        authorization_url: String,
        /// Numeric loopback HTTP URL. An explicit port of 0 requests a free port.
        /// Use a distinct redirect URI for each provider registration.
        redirect_uri: String,
        #[serde(default)]
        pkce: Pkce,
        #[serde(default)]
        authorization_params: Vec<(String, String)>,
    },
    ClientCredentials,
}

impl fmt::Debug for OAuthGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AuthorizationCode { pkce, .. } => f
                .debug_struct("AuthorizationCode")
                .field("pkce", pkce)
                .finish_non_exhaustive(),
            Self::ClientCredentials => f.write_str("ClientCredentials"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pkce {
    #[default]
    S256,
    /// Compatibility with a provider that does not support PKCE.
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientAuth {
    #[default]
    None,
    Basic,
    Form,
}

/// Recognized provider error codes. Unknown provider text is never exposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OAuthRejection {
    #[error("access denied")]
    AccessDenied,
    #[error("invalid request")]
    InvalidRequest,
    #[error("invalid client credentials")]
    InvalidClient,
    #[error("invalid, expired, or revoked grant")]
    InvalidGrant,
    #[error("unauthorized client")]
    UnauthorizedClient,
    #[error("unsupported grant type")]
    UnsupportedGrantType,
    #[error("unsupported response type")]
    UnsupportedResponseType,
    #[error("invalid scope")]
    InvalidScope,
    #[error("server error")]
    ServerError,
    #[error("temporarily unavailable")]
    TemporarilyUnavailable,
    #[error("unknown error")]
    Other,
}

impl OAuthRejection {
    fn from_code(code: &str) -> Self {
        match code {
            "access_denied" => Self::AccessDenied,
            "invalid_request" => Self::InvalidRequest,
            "invalid_client" => Self::InvalidClient,
            "invalid_grant" => Self::InvalidGrant,
            "unauthorized_client" => Self::UnauthorizedClient,
            "unsupported_grant_type" => Self::UnsupportedGrantType,
            "unsupported_response_type" => Self::UnsupportedResponseType,
            "invalid_scope" => Self::InvalidScope,
            "server_error" => Self::ServerError,
            "temporarily_unavailable" => Self::TemporarilyUnavailable,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OAuthError {
    #[error("OAuth operation cancelled")]
    Cancelled,
    #[error("OAuth configuration uses a different grant")]
    WrongGrant,
    #[error("OAuth client ID is required")]
    MissingClientId,
    #[error("OAuth client credentials grant requires Basic or form authentication")]
    ClientAuthenticationRequired,
    #[error("OAuth client secret is required for the configured authentication method")]
    MissingClientSecret,
    #[error("OAuth authorization URL must be HTTPS or numeric loopback HTTP")]
    InvalidAuthorizationUrl,
    #[error("OAuth token URL must be HTTPS or numeric loopback HTTP")]
    InvalidTokenUrl,
    #[error("OAuth redirect URI must be a numeric loopback HTTP URL")]
    InvalidRedirectUri,
    #[error("OAuth authorization query contains a duplicate or reserved parameter")]
    InvalidAuthorizationParameter,
    #[error("OAuth authorization endpoint is blocked by network policy")]
    AuthorizationEndpointBlocked,
    #[error("OAuth token endpoint is blocked by network policy")]
    TokenEndpointBlocked,
    #[error("Could not resolve the OAuth endpoint")]
    DnsFailed,
    #[error("Could not obtain secure randomness for OAuth")]
    RandomnessUnavailable,
    #[error("Could not bind the OAuth callback listener")]
    CallbackBindFailed,
    #[error("OAuth callback listener failed")]
    CallbackIo,
    #[error("Timed out waiting for the OAuth callback")]
    CallbackTimeout,
    #[error("OAuth authorization rejected: {0}")]
    AuthorizationRejected(OAuthRejection),
    #[error("OAuth refresh token is missing")]
    MissingRefreshToken,
    #[error("OAuth refresh token is invalid, expired, or revoked")]
    InvalidRefreshToken,
    #[error("Timed out contacting the OAuth endpoint")]
    EndpointTimeout,
    #[error("Could not connect to the OAuth token endpoint or verify its certificate")]
    TokenConnectionFailed,
    #[error("OAuth token endpoint redirected the request")]
    TokenRedirect,
    #[error("OAuth token endpoint returned HTTP {status}")]
    TokenHttpStatus { status: u16 },
    #[error("OAuth token endpoint rejected the request (HTTP {status}): {reason}")]
    TokenRejected { status: u16, reason: OAuthRejection },
    #[error("OAuth token response exceeded the size limit")]
    TokenResponseTooLarge,
    #[error("Could not read the OAuth token response")]
    TokenResponseReadFailed,
    #[error("OAuth token endpoint returned an invalid token response")]
    InvalidTokenResponse,
    #[error("OAuth token endpoint returned an unsupported token type")]
    UnsupportedTokenType,
}

/// A bound, one-shot OAuth flow. Drop it to close the listener without exchanging a code.
pub struct AuthorizationFlow {
    url: Url,
    callback: callback::Callback,
    token_url: Url,
    config: OAuthConfig,
    policy: NetworkPolicy,
    verifier: Option<String>,
}

impl fmt::Debug for AuthorizationFlow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthorizationFlow").finish_non_exhaustive()
    }
}

impl AuthorizationFlow {
    /// Open this URL in the system browser. It contains the private CSRF state.
    pub fn authorization_url(&self) -> &Url {
        &self.url
    }

    /// Wait for a matching callback, close the listener, and exchange the code.
    pub async fn complete(
        self,
        client_secret: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<TokenSet, OAuthError> {
        let secret = token::client_secret(&self.config, client_secret)?;
        let redirect_uri = self.callback.redirect_uri().to_owned();
        let code = self.callback.receive(cancel).await?;
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &redirect_uri),
        ];
        if let Some(verifier) = &self.verifier {
            form.push(("code_verifier", verifier));
        }
        token::exchange(
            &self.config,
            &self.policy,
            self.token_url,
            secret,
            &form,
            None,
            cancel,
        )
        .await
    }
}

/// Prepare a browser authorization flow, binding the callback before returning
/// its URL. Browser navigation after launch is controlled by the browser.
pub async fn begin_authorization(
    config: &OAuthConfig,
    policy: &NetworkPolicy,
    cancel: &CancellationToken,
) -> Result<AuthorizationFlow, OAuthError> {
    if cancel.is_cancelled() {
        return Err(OAuthError::Cancelled);
    }
    let OAuthGrant::AuthorizationCode {
        authorization_url,
        redirect_uri,
        pkce,
        authorization_params,
    } = &config.grant
    else {
        return Err(OAuthError::WrongGrant);
    };
    let token_url = token::validate_config(config)?;
    let mut url = endpoint_url(authorization_url).ok_or(OAuthError::InvalidAuthorizationUrl)?;
    validate_authorization_params(&url, authorization_params)?;
    // The browser owns its DNS and redirects. Preflight the initial destination
    // and validate the token destination's hostname before asking for consent.
    check_endpoint_host(policy, &token_url, OAuthError::TokenEndpointBlocked)?;
    bounded(
        Instant::now() + crate::DEFAULT_TIMEOUT,
        OAuthError::EndpointTimeout,
        cancel,
        checked_addresses(policy, &url, OAuthError::AuthorizationEndpointBlocked),
    )
    .await?;

    let state = random_url_value()?;
    let verifier = (*pkce == Pkce::S256).then(random_url_value).transpose()?;
    let callback = callback::Callback::bind(redirect_uri, state).await?;
    if cancel.is_cancelled() {
        return Err(OAuthError::Cancelled);
    }

    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", &config.client_id)
            .append_pair("redirect_uri", callback.redirect_uri())
            .append_pair("state", callback.state());
        if !config.scope.is_empty() {
            query.append_pair("scope", &config.scope);
        }
        if !config.audience.is_empty() {
            query.append_pair("audience", &config.audience);
        }
        if let Some(verifier) = &verifier {
            let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
            query
                .append_pair("code_challenge", &challenge)
                .append_pair("code_challenge_method", "S256");
        }
        for (key, value) in authorization_params {
            query.append_pair(key, value);
        }
    }

    Ok(AuthorizationFlow {
        url,
        callback,
        token_url,
        config: config.clone(),
        policy: policy.clone(),
        verifier,
    })
}

fn random_url_value() -> Result<String, OAuthError> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| OAuthError::RandomnessUnavailable)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn validate_authorization_params(url: &Url, params: &[(String, String)]) -> Result<(), OAuthError> {
    const RESERVED: &[&str] = &[
        "response_type",
        "response_mode",
        "client_id",
        "client_secret",
        "client_assertion",
        "redirect_uri",
        "scope",
        "audience",
        "state",
        "code",
        "code_challenge",
        "code_challenge_method",
        "code_verifier",
        "access_token",
        "refresh_token",
        "id_token",
        "request",
        "request_uri",
    ];
    let mut names = HashSet::new();
    for (name, value) in url.query_pairs().chain(
        params
            .iter()
            .map(|(name, value)| (name.as_str().into(), value.as_str().into())),
    ) {
        if name.is_empty()
            || (RESERVED.contains(&name.as_ref()) && !(name == "response_mode" && value == "query"))
            || !names.insert(name)
        {
            return Err(OAuthError::InvalidAuthorizationParameter);
        }
    }
    Ok(())
}

fn endpoint_url(input: &str) -> Option<Url> {
    let url = Url::parse(input).ok()?;
    if url.host().is_none() || !plain_authority(&url) {
        return None;
    }
    match url.scheme() {
        "https" => Some(url),
        "http" if loopback_ip(&url).is_some() => Some(url),
        _ => None,
    }
}

fn plain_authority(url: &Url) -> bool {
    url.username().is_empty() && url.password().is_none() && url.fragment().is_none()
}

fn loopback_ip(url: &Url) -> Option<IpAddr> {
    let ip = match url.host()? {
        Host::Ipv4(ip) => IpAddr::V4(ip),
        Host::Ipv6(ip) => IpAddr::V6(ip),
        Host::Domain(_) => return None,
    };
    ip.is_loopback().then_some(ip)
}

fn check_endpoint_host(
    policy: &NetworkPolicy,
    url: &Url,
    blocked: OAuthError,
) -> Result<(), OAuthError> {
    let host = url.host_str().ok_or(blocked)?;
    policy::check_host(policy, host.trim_end_matches('.')).map_err(|_| blocked)
}

// Token requests pin these validated DNS results so connecting cannot trigger
// a second lookup that bypasses the network policy.
async fn checked_addresses(
    policy: &NetworkPolicy,
    url: &Url,
    blocked: OAuthError,
) -> Result<Vec<SocketAddr>, OAuthError> {
    check_endpoint_host(policy, url, blocked)?;
    let Some(Host::Domain(host)) = url.host() else {
        return Ok(Vec::new());
    };
    let port = url.port_or_known_default().ok_or(blocked)?;
    let addresses: Vec<_> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| OAuthError::DnsFailed)?
        .collect();
    if addresses.is_empty() {
        return Err(OAuthError::DnsFailed);
    }
    for address in &addresses {
        policy::check_ip(policy, address.ip()).map_err(|_| blocked)?;
    }
    Ok(addresses)
}

async fn bounded<T>(
    deadline: Instant,
    timeout_error: OAuthError,
    cancel: &CancellationToken,
    operation: impl Future<Output = Result<T, OAuthError>>,
) -> Result<T, OAuthError> {
    if cancel.is_cancelled() {
        return Err(OAuthError::Cancelled);
    }
    if Instant::now() >= deadline {
        return Err(timeout_error);
    }
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(OAuthError::Cancelled),
        result = timeout_at(deadline, operation) => result.unwrap_or(Err(timeout_error)),
    }
}

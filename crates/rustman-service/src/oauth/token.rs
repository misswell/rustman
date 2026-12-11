use std::fmt;
use std::time::{Duration, SystemTime};

use reqwest::{Client, Response, redirect};
use serde::Deserialize;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use url::{Host, Url, form_urlencoded};

use crate::{DEFAULT_TIMEOUT, NetworkPolicy};

use super::{
    ClientAuth, OAuthConfig, OAuthError, OAuthGrant, OAuthRejection, bounded, checked_addresses,
    endpoint_url,
};

// Token payloads are small even when they include provider extensions and JWTs.
const TOKEN_BODY_LIMIT: usize = 64 * 1024;

/// A protocol result for the caller's credential store. Only explicit accessors
/// expose token values.
pub struct TokenSet {
    access_token: String,
    refresh_token: Option<String>,
    issued_at: SystemTime,
    expires_at: Option<SystemTime>,
    scope: Option<String>,
}

impl fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenSet")
            .field("has_refresh_token", &self.refresh_token.is_some())
            .field("issued_at", &self.issued_at)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl TokenSet {
    pub fn access_token(&self) -> &str {
        &self.access_token
    }

    pub fn refresh_token(&self) -> Option<&str> {
        self.refresh_token.as_deref()
    }

    /// Local time at the start of the token request, used to compute a
    /// conservative expiry from the provider's lifetime.
    pub fn issued_at(&self) -> SystemTime {
        self.issued_at
    }

    /// Expiry as reported by the provider. It may be unknown.
    pub fn expires_at(&self) -> Option<SystemTime> {
        self.expires_at
    }

    /// False when the provider did not return an expiry.
    pub fn is_expired_at(&self, at: SystemTime) -> bool {
        self.expires_at.is_some_and(|expires| at >= expires)
    }

    /// The scope returned by the provider, if present.
    pub fn scope(&self) -> Option<&str> {
        self.scope.as_deref()
    }
}

/// Obtain a token using the configured confidential client's credentials.
pub async fn client_credentials(
    config: &OAuthConfig,
    policy: &NetworkPolicy,
    secret: Option<&str>,
    cancel: &CancellationToken,
) -> Result<TokenSet, OAuthError> {
    if !matches!(config.grant, OAuthGrant::ClientCredentials) {
        return Err(OAuthError::WrongGrant);
    }
    if config.client_auth == ClientAuth::None {
        return Err(OAuthError::ClientAuthenticationRequired);
    }
    let url = validate_config(config)?;
    let secret = client_secret(config, secret)?;
    let mut form = vec![("grant_type", "client_credentials")];
    if !config.scope.is_empty() {
        form.push(("scope", &config.scope));
    }
    if !config.audience.is_empty() {
        form.push(("audience", &config.audience));
    }
    exchange(config, policy, url, secret, &form, None, cancel).await
}

/// Refresh with the original grant's client authentication. The result carries
/// the replacement refresh token, or the original if the provider omitted it.
/// Callers serialize refreshes for each stored credential and persist the result.
pub async fn refresh(
    config: &OAuthConfig,
    policy: &NetworkPolicy,
    secret: Option<&str>,
    refresh_token: &str,
    cancel: &CancellationToken,
) -> Result<TokenSet, OAuthError> {
    if refresh_token.is_empty() {
        return Err(OAuthError::MissingRefreshToken);
    }
    if !visible_ascii(refresh_token) {
        return Err(OAuthError::InvalidRefreshToken);
    }
    let url = validate_config(config)?;
    let secret = client_secret(config, secret)?;
    // Omitting scope retains the grant's original scope under RFC 6749.
    let form = [
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
    ];
    exchange(
        config,
        policy,
        url,
        secret,
        &form,
        Some(refresh_token),
        cancel,
    )
    .await
}

pub(super) fn validate_config(config: &OAuthConfig) -> Result<Url, OAuthError> {
    if config.client_id.trim().is_empty() {
        return Err(OAuthError::MissingClientId);
    }
    let url = endpoint_url(&config.token_url).ok_or(OAuthError::InvalidTokenUrl)?;
    if url.query_pairs().any(|(key, _)| {
        matches!(
            key.as_ref(),
            "grant_type"
                | "client_id"
                | "client_secret"
                | "code"
                | "code_verifier"
                | "redirect_uri"
                | "refresh_token"
                | "scope"
        )
    }) {
        return Err(OAuthError::InvalidTokenUrl);
    }
    Ok(url)
}

/// Resolve the required method before waiting for browser or network I/O.
pub(super) fn client_secret<'a>(
    config: &OAuthConfig,
    secret: Option<&'a str>,
) -> Result<Option<&'a str>, OAuthError> {
    match config.client_auth {
        ClientAuth::None => Ok(None),
        ClientAuth::Basic | ClientAuth::Form => secret
            .filter(|value| !value.is_empty())
            .map(Some)
            .ok_or(OAuthError::MissingClientSecret),
    }
}

pub(super) async fn exchange(
    config: &OAuthConfig,
    policy: &NetworkPolicy,
    url: Url,
    secret: Option<&str>,
    form: &[(&str, &str)],
    previous_refresh: Option<&str>,
    cancel: &CancellationToken,
) -> Result<TokenSet, OAuthError> {
    bounded(
        Instant::now() + DEFAULT_TIMEOUT,
        OAuthError::EndpointTimeout,
        cancel,
        async {
            let addresses =
                checked_addresses(policy, &url, OAuthError::TokenEndpointBlocked).await?;
            // Proxy routing could bypass the policy's checked IPs. A retry could
            // replay a one-use code or a refresh token that has already rotated.
            let mut builder = Client::builder()
                .no_proxy()
                .redirect(redirect::Policy::none())
                .retry(reqwest::retry::never())
                .no_gzip()
                .no_brotli()
                .no_deflate()
                .no_zstd();
            if let Some(Host::Domain(host)) = url.host() {
                builder = builder.resolve_to_addrs(host, &addresses);
            }
            let client = builder
                .build()
                .map_err(|_| OAuthError::TokenConnectionFailed)?;
            let mut request = client.post(url);
            let mut form = form.to_vec();
            match (config.client_auth, secret) {
                (ClientAuth::None, _) => form.push(("client_id", &config.client_id)),
                (ClientAuth::Form, Some(secret)) => {
                    form.push(("client_id", &config.client_id));
                    form.push(("client_secret", secret));
                }
                (ClientAuth::Basic, Some(secret)) => {
                    request = request.basic_auth(
                        form_component(&config.client_id),
                        Some(form_component(secret)),
                    );
                }
                _ => return Err(OAuthError::MissingClientSecret),
            }
            let issued_at = SystemTime::now();
            let response = request
                .form(&form)
                .send()
                .await
                .map_err(|_| OAuthError::TokenConnectionFailed)?;
            parse_response(response, issued_at, previous_refresh).await
        },
    )
    .await
}

fn form_component(value: &str) -> String {
    let mut form = form_urlencoded::Serializer::new(String::new());
    form.append_key_only(value);
    form.finish()
}

#[derive(Deserialize)]
struct WireToken {
    access_token: String,
    token_type: String,
    expires_in: Option<u64>,
    refresh_token: Option<String>,
    scope: Option<String>,
}

#[derive(Deserialize)]
struct WireError {
    error: String,
}

async fn parse_response(
    mut response: Response,
    issued_at: SystemTime,
    previous_refresh: Option<&str>,
) -> Result<TokenSet, OAuthError> {
    let status = response.status();
    if status.is_redirection() {
        return Err(OAuthError::TokenRedirect);
    }
    if response
        .content_length()
        .is_some_and(|size| size > TOKEN_BODY_LIMIT as u64)
    {
        return Err(OAuthError::TokenResponseTooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| OAuthError::TokenResponseReadFailed)?
    {
        if chunk.len() > TOKEN_BODY_LIMIT - body.len() {
            return Err(OAuthError::TokenResponseTooLarge);
        }
        body.extend_from_slice(&chunk);
    }

    if let Ok(wire) = serde_json::from_slice::<WireError>(&body) {
        let reason = OAuthRejection::from_code(&wire.error);
        if previous_refresh.is_some() && reason == OAuthRejection::InvalidGrant {
            return Err(OAuthError::InvalidRefreshToken);
        }
        return Err(OAuthError::TokenRejected {
            status: status.as_u16(),
            reason,
        });
    }
    if !status.is_success() {
        return Err(OAuthError::TokenHttpStatus {
            status: status.as_u16(),
        });
    }
    let wire =
        serde_json::from_slice::<WireToken>(&body).map_err(|_| OAuthError::InvalidTokenResponse)?;
    if !wire.token_type.eq_ignore_ascii_case("bearer") {
        return Err(OAuthError::UnsupportedTokenType);
    }
    if !bearer_token(&wire.access_token)
        || wire
            .refresh_token
            .as_deref()
            .is_some_and(|value| !visible_ascii(value))
    {
        return Err(OAuthError::InvalidTokenResponse);
    }
    let expires_at = wire
        .expires_in
        .map(|seconds| {
            issued_at
                .checked_add(Duration::from_secs(seconds))
                .ok_or(OAuthError::InvalidTokenResponse)
        })
        .transpose()?;
    Ok(TokenSet {
        access_token: wire.access_token,
        refresh_token: wire
            .refresh_token
            .or_else(|| previous_refresh.map(str::to_owned)),
        scope: wire.scope,
        issued_at,
        expires_at,
    })
}

pub(super) fn visible_ascii(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| matches!(byte, b' '..=b'~'))
}

fn bearer_token(value: &str) -> bool {
    let unpadded = value.trim_end_matches('=');
    !unpadded.is_empty()
        && unpadded
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-._~+/".contains(&byte))
}

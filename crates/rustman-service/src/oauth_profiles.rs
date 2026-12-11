//! Local OAuth profiles bind the credential vault and token cache to a resource origin.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::SystemTime;

use reqwest::Url;
use rustman_core::domain::response::HttpResponse;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;

use crate::oauth::{
    ClientAuth, OAuthConfig, OAuthError, OAuthGrant, Pkce, TokenSet, begin_authorization,
    client_credentials, refresh,
};
use crate::oauth_vault::{Credential, Vault, VaultError};
use crate::{Action, NetworkPolicy, Service, ServiceError, ServiceSettings};

/// Trusted local configuration. Issued credentials live in the OS vault or memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthProfile {
    pub id: String,
    pub name: String,
    pub resource_origin: String,
    pub config: OAuthConfig,
}

impl OAuthProfile {
    pub fn new() -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name: String::new(),
            resource_origin: String::new(),
            config: OAuthConfig {
                grant: OAuthGrant::AuthorizationCode {
                    authorization_url: String::new(),
                    redirect_uri: "http://127.0.0.1:53682/callback".to_owned(),
                    pkce: Pkce::S256,
                    authorization_params: Vec::new(),
                },
                token_url: String::new(),
                client_id: String::new(),
                client_auth: ClientAuth::None,
                scope: String::new(),
                audience: String::new(),
            },
        }
    }

    fn origin(&self) -> Result<Url, ServiceError> {
        let url = Url::parse(self.resource_origin.trim())
            .map_err(|_| invalid("OAuth resource origin is invalid"))?;
        if !trusted_resource(&url)
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(invalid(
                "OAuth needs an HTTPS resource origin or numeric loopback HTTP",
            ));
        }
        Ok(url)
    }

    fn key(&self) -> Result<String, ServiceError> {
        let origin = self.origin()?.origin().ascii_serialization();
        // A rotated token must never be used with a different token endpoint,
        // client registration, grant, audience, scope, or resource origin.
        let data = serde_json::to_vec(&(&self.id, origin, &self.config))
            .map_err(|_| invalid("OAuth profile cannot be encoded"))?;
        Ok(hex::encode(Sha256::digest(data)))
    }
}

impl Default for OAuthProfile {
    fn default() -> Self {
        Self::new()
    }
}

fn trusted_resource(url: &Url) -> bool {
    let loopback = match url.host() {
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        _ => false,
    };
    url.host().is_some()
        && (url.scheme() == "https" || url.scheme() == "http" && loopback)
        && url.username().is_empty()
        && url.password().is_none()
}

/// OAuth account state safe to show in UI or diagnostics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OAuthStatus {
    pub has_access_token: bool,
    pub expires_at: Option<SystemTime>,
    pub has_saved_refresh: bool,
}

struct Cached {
    key: String,
    tokens: TokenSet,
}

type Slot = Arc<Mutex<Option<Cached>>>;
type CacheGuard = OwnedMutexGuard<Option<Cached>>;

#[derive(Default)]
pub(crate) struct OAuthState {
    slots: StdMutex<HashMap<String, Slot>>,
    vault: Vault,
}

impl OAuthState {
    fn slot(&self, id: &str) -> Slot {
        Arc::clone(
            self.slots
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(id.to_owned())
                .or_default(),
        )
    }

    async fn secret(
        &self,
        profile: &OAuthProfile,
        key: &str,
    ) -> Result<Option<String>, ServiceError> {
        if profile.config.client_auth == ClientAuth::None {
            return Ok(None);
        }
        self.vault
            .get(key, Credential::ClientSecret)
            .await
            .map_err(vault_error)
    }

    async fn cache(
        &self,
        slot: &mut Option<Cached>,
        key: String,
        profile: &OAuthProfile,
        tokens: TokenSet,
    ) -> Result<OAuthStatus, ServiceError> {
        let refresh_token = if matches!(profile.config.grant, OAuthGrant::AuthorizationCode { .. })
        {
            tokens.refresh_token().map(ToOwned::to_owned)
        } else {
            None
        };
        let status = access_status(&tokens, refresh_token.is_some());
        if let Some(refresh_token) = refresh_token {
            self.vault
                .set(&key, Credential::RefreshToken, refresh_token)
                .await
                .map_err(vault_error)?;
        }
        *slot = Some(Cached { key, tokens });
        Ok(status)
    }
}

impl Service {
    fn oauth_profile(&self, id: &str) -> Result<OAuthProfile, ServiceError> {
        self.settings()
            .oauth_profiles
            .into_iter()
            .find(|profile| profile.id == id)
            .ok_or_else(|| invalid("Choose a local OAuth 2.0 profile for this request"))
    }

    pub async fn oauth_status(&self, id: &str) -> Result<OAuthStatus, ServiceError> {
        let profile = self.oauth_profile(id)?;
        let key = profile.key()?;
        let state = &self.inner.oauth;
        let slot = state.slot(id);
        let cache = slot.lock().await;
        let has_saved_refresh =
            matches!(profile.config.grant, OAuthGrant::AuthorizationCode { .. })
                && state
                    .vault
                    .get(&key, Credential::RefreshToken)
                    .await
                    .map_err(vault_error)?
                    .is_some();
        Ok(cache.as_ref().filter(|cache| cache.key == key).map_or(
            OAuthStatus {
                has_saved_refresh,
                ..OAuthStatus::default()
            },
            |cache| access_status(&cache.tokens, has_saved_refresh),
        ))
    }

    pub async fn oauth_set_client_secret(
        &self,
        id: &str,
        secret: String,
    ) -> Result<(), ServiceError> {
        if secret.is_empty() {
            return Err(invalid("Enter the OAuth client secret"));
        }
        let profile = self.oauth_profile(id)?;
        let key = profile.key()?;
        let slot = self.inner.oauth.slot(id);
        let mut cache = slot.lock().await;
        self.inner
            .oauth
            .vault
            .set(&key, Credential::ClientSecret, secret)
            .await
            .map_err(vault_error)?;
        *cache = None;
        Ok(())
    }

    pub async fn oauth_forget(&self, id: &str) -> Result<(), ServiceError> {
        let profile = self.oauth_profile(id)?;
        let key = profile.key()?;
        let state = &self.inner.oauth;
        let slot = state.slot(id);
        let mut cache = slot.lock().await;
        let _lock = rotation_lock(self.inner.data_dir.as_deref()).await?;
        *cache = None;
        state
            .vault
            .remove(&key, Credential::RefreshToken)
            .await
            .map_err(vault_error)?;
        state
            .vault
            .remove(&key, Credential::ClientSecret)
            .await
            .map_err(vault_error)
    }

    /// Start a system-browser authorization, or acquire a client credentials token.
    /// Only trusted desktop actions call this method.
    pub async fn oauth_authorize(
        &self,
        id: &str,
        cancel: &CancellationToken,
        open: impl FnOnce(&str) -> Result<(), ServiceError>,
    ) -> Result<OAuthStatus, ServiceError> {
        self.authorize(Action::Send, false)?;
        let profile = self.oauth_profile(id)?;
        if profile.config.grant == OAuthGrant::ClientCredentials {
            return self.oauth_refresh(id, cancel).await;
        }
        let key = profile.key()?;
        let settings = self.settings();
        let state = &self.inner.oauth;
        let slot = state.slot(id);
        let mut cache = tokio::select! {
            () = cancel.cancelled() => return Err(ServiceError::Cancelled),
            cache = slot.lock() => cache,
        };
        let secret = state.secret(&profile, &key).await?;
        let flow = begin_authorization(&profile.config, &settings.network, cancel)
            .await
            .map_err(protocol_error)?;
        open(flow.authorization_url().as_str())?;
        let tokens = flow
            .complete(secret.as_deref(), cancel)
            .await
            .map_err(protocol_error)?;
        let _lock = rotation_lock(self.inner.data_dir.as_deref()).await?;
        // An authorization without a refresh token supersedes a previous login.
        if tokens.refresh_token().is_none() {
            state
                .vault
                .remove(&key, Credential::RefreshToken)
                .await
                .map_err(vault_error)?;
        }
        state.cache(&mut cache, key, &profile, tokens).await
    }

    pub async fn oauth_refresh(
        &self,
        id: &str,
        cancel: &CancellationToken,
    ) -> Result<OAuthStatus, ServiceError> {
        self.authorize(Action::Send, false)?;
        let profile = self.oauth_profile(id)?;
        let slot = self.inner.oauth.slot(id);
        let cache = tokio::select! {
            () = cancel.cancelled() => return Err(ServiceError::Cancelled),
            cache = slot.lock_owned() => cache,
        };
        let (_, status) = self
            .acquire_owned(profile, self.settings().network, cache)
            .await?;
        Ok(status)
    }

    pub(crate) async fn oauth_bearer(
        &self,
        settings: &ServiceSettings,
        id: &str,
        url: &str,
        cancel: &CancellationToken,
    ) -> Result<String, ServiceError> {
        let profile = settings
            .oauth_profiles
            .iter()
            .find(|profile| profile.id == id)
            .ok_or_else(|| invalid("Choose a local OAuth 2.0 profile for this request"))?;
        let url = Url::parse(url).map_err(|_| invalid("OAuth request URL is invalid"))?;
        if !trusted_resource(&url) || url.origin() != profile.origin()?.origin() {
            return Err(invalid(
                "The request URL must use the OAuth profile’s resource origin",
            ));
        }
        if url.scheme() == "https" && settings.tls.accept_invalid_certs {
            return Err(invalid(
                "Turn on TLS certificate validation to send requests with OAuth",
            ));
        }
        let key = profile.key()?;
        let slot = self.inner.oauth.slot(id);
        let mut cache = tokio::select! {
            () = cancel.cancelled() => return Err(ServiceError::Cancelled),
            cache = slot.lock_owned() => cache,
        };
        let usable = cache.as_ref().is_some_and(|cache| {
            cache.key == key && !cache.tokens.is_expired_at(SystemTime::now())
        });
        if !usable {
            (cache, _) = self
                .acquire_owned(profile.clone(), settings.network.clone(), cache)
                .await?;
        }
        cache
            .as_ref()
            .filter(|cache| !cache.tokens.is_expired_at(SystemTime::now()))
            .map(|cache| cache.tokens.access_token().to_owned())
            .ok_or_else(|| invalid("OAuth access token is unavailable"))
    }

    pub(crate) fn observe_oauth_response(&self, id: &str, token: &str, response: &HttpResponse) {
        if response.status != 401 || !response.redirects.is_empty() {
            return;
        }
        let rejected = response
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("WWW-Authenticate"))
            .and_then(|(_, value)| value.split_once(' '))
            .is_some_and(|(scheme, parameters)| {
                scheme.eq_ignore_ascii_case("Bearer")
                    && parameters.split(',').any(|parameter| {
                        matches!(
                            parameter.trim(),
                            "error=\"invalid_token\"" | "error=invalid_token"
                        )
                    })
            });
        if rejected {
            let slot = self.inner.oauth.slot(id);
            if let Ok(mut cache) = slot.try_lock()
                && cache
                    .as_ref()
                    .is_some_and(|cached| cached.tokens.access_token() == token)
            {
                *cache = None;
            }
        }
    }

    async fn acquire_owned(
        &self,
        profile: OAuthProfile,
        network: NetworkPolicy,
        mut cache: CacheGuard,
    ) -> Result<(CacheGuard, OAuthStatus), ServiceError> {
        let service = self.clone();
        // A caller can drop its future after the provider rotates a refresh
        // token. The task retains the lock until the new token is saved.
        tokio::spawn(async move {
            let status = service.acquire(&profile, &network, &mut cache).await?;
            Ok((cache, status))
        })
        .await
        .map_err(|_| invalid("OAuth token refresh did not finish"))?
    }

    async fn acquire(
        &self,
        profile: &OAuthProfile,
        network: &NetworkPolicy,
        cache: &mut Option<Cached>,
    ) -> Result<OAuthStatus, ServiceError> {
        let state = &self.inner.oauth;
        let key = profile.key()?;
        let secret = state.secret(profile, &key).await?;
        let finish = CancellationToken::new();
        let _lock = rotation_lock(self.inner.data_dir.as_deref()).await?;
        let tokens = match profile.config.grant {
            OAuthGrant::AuthorizationCode { .. } => {
                let previous = state
                    .vault
                    .get(&key, Credential::RefreshToken)
                    .await
                    .map_err(vault_error)?
                    .ok_or_else(|| {
                        invalid("Authorize the OAuth profile in Settings before sending")
                    })?;
                match refresh(
                    &profile.config,
                    network,
                    secret.as_deref(),
                    &previous,
                    &finish,
                )
                .await
                {
                    Err(
                        OAuthError::InvalidRefreshToken
                        | OAuthError::TokenRejected {
                            reason: crate::oauth::OAuthRejection::InvalidGrant,
                            ..
                        },
                    ) => {
                        *cache = None;
                        state
                            .vault
                            .remove(&key, Credential::RefreshToken)
                            .await
                            .map_err(vault_error)?;
                        return Err(invalid(
                            "The OAuth refresh token expired or was revoked. Authorize the profile again.",
                        ));
                    }
                    result => result.map_err(protocol_error)?,
                }
            }
            OAuthGrant::ClientCredentials => {
                client_credentials(&profile.config, network, secret.as_deref(), &finish)
                    .await
                    .map_err(protocol_error)?
            }
        };
        state.cache(cache, key, profile, tokens).await
    }
}

fn access_status(tokens: &TokenSet, has_saved_refresh: bool) -> OAuthStatus {
    OAuthStatus {
        has_access_token: !tokens.is_expired_at(SystemTime::now()),
        expires_at: tokens.expires_at(),
        has_saved_refresh,
    }
}

fn invalid(message: &str) -> ServiceError {
    ServiceError::Invalid(message.to_owned())
}

fn vault_error(error: VaultError) -> ServiceError {
    ServiceError::Store(error.to_string())
}

fn protocol_error(error: OAuthError) -> ServiceError {
    match error {
        OAuthError::Cancelled => ServiceError::Cancelled,
        error => ServiceError::Transport(error.to_string()),
    }
}

async fn rotation_lock(directory: Option<&Path>) -> Result<Option<File>, ServiceError> {
    let Some(directory) = directory else {
        return Ok(None);
    };
    let path = directory.join("oauth-refresh.lock");
    tokio::task::spawn_blocking(move || {
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options
            .open(path)
            .map_err(|_| invalid("Could not open the OAuth refresh lock"))?;
        file.try_lock()
            .map_err(|_| invalid("Another Rustman process is updating OAuth credentials"))?;
        Ok(Some(file))
    })
    .await
    .map_err(|_| invalid("Could not open the OAuth refresh lock"))?
}

#[cfg(test)]
mod tests {
    use rustman_core::domain::request::AuthType;
    use rustman_testkit::serve_once;

    use super::*;
    use crate::{Origin, RawRequest, SendRequestOptions, ServiceSettings};

    fn service(profile: OAuthProfile) -> Service {
        let mut service = Service::in_memory(ServiceSettings {
            oauth_profiles: vec![profile],
            ..ServiceSettings::default()
        })
        .unwrap();
        Arc::get_mut(&mut service.inner).unwrap().oauth.vault = Vault::in_memory();
        service
    }

    fn token_response(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[tokio::test]
    async fn send_refreshes_a_saved_grant_and_persists_rotation_only_in_the_vault() {
        let (token_url, token_server) = serve_once(token_response(
            "200 OK",
            r#"{"access_token":"fixture-access","refresh_token":"fixture-rotated","token_type":"Bearer","expires_in":60}"#,
        ));
        let (origin, api) = serve_once("HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
        let mut profile = OAuthProfile::new();
        profile.resource_origin = origin.clone();
        profile.config.client_id = "fixture-client".to_owned();
        profile.config.token_url = token_url;
        let (expired_url, expired_server) = serve_once(token_response(
            "200 OK",
            r#"{"access_token":"fixture-expired","token_type":"Bearer","expires_in":0}"#,
        ));
        let expired = refresh(
            &OAuthConfig {
                token_url: expired_url,
                ..profile.config.clone()
            },
            &crate::NetworkPolicy::default(),
            None,
            "fixture-original",
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        expired_server.join().unwrap();
        let key = profile.key().unwrap();
        let id = profile.id.clone();
        let service = service(profile);
        let vault = &service.inner.oauth.vault;
        vault
            .set(
                &key,
                Credential::RefreshToken,
                "fixture-original".to_owned(),
            )
            .await
            .unwrap();
        *service.inner.oauth.slot(&id).lock().await = Some(Cached {
            key: key.clone(),
            tokens: expired,
        });
        assert!(!service.oauth_status(&id).await.unwrap().has_access_token);

        let outcome = service
            .send_raw(
                RawRequest {
                    auth_type: AuthType::OAuth2,
                    oauth_profile_id: id.clone(),
                    url: origin,
                    ..RawRequest::default()
                },
                SendRequestOptions::default(),
                CancellationToken::new(),
                Origin::Mcp,
            )
            .await
            .unwrap();
        assert_eq!(outcome.response.status, 204);
        assert!(
            token_server
                .join()
                .unwrap()
                .contains("refresh_token=fixture-original")
        );
        assert!(
            api.join()
                .unwrap()
                .to_ascii_lowercase()
                .contains("authorization: bearer fixture-access")
        );
        assert_eq!(
            vault
                .get(&key, Credential::RefreshToken)
                .await
                .unwrap()
                .as_deref(),
            Some("fixture-rotated")
        );
        assert!(
            !serde_json::to_string(&outcome.request)
                .unwrap()
                .contains("fixture-access")
        );
        assert!(service.oauth_status(&id).await.unwrap().has_access_token);
        let rejection = HttpResponse {
            status: 401,
            headers: HashMap::from([(
                "www-authenticate".to_owned(),
                "Bearer realm=\"fixture\", error=\"invalid_token\"".to_owned(),
            )]),
            ..HttpResponse::default()
        };
        service.observe_oauth_response(&id, "fixture-expired", &rejection);
        assert!(service.oauth_status(&id).await.unwrap().has_access_token);
        service.observe_oauth_response(&id, "fixture-access", &rejection);
        let status = service.oauth_status(&id).await.unwrap();
        assert!(!status.has_access_token);
        assert!(status.has_saved_refresh);
    }

    #[tokio::test]
    async fn revoked_refresh_requires_new_authorization_and_clears_the_saved_grant() {
        let (token_url, token_server) = serve_once(token_response(
            "400 Bad Request",
            r#"{"error":"invalid_grant","error_description":"fixture-private-details"}"#,
        ));
        let mut profile = OAuthProfile::new();
        profile.resource_origin = "https://api.test".to_owned();
        profile.config.client_id = "fixture-client".to_owned();
        profile.config.token_url = token_url;
        let key = profile.key().unwrap();
        let id = profile.id.clone();
        let service = service(profile);
        let vault = &service.inner.oauth.vault;
        vault
            .set(
                &key,
                Credential::RefreshToken,
                "fixture-original".to_owned(),
            )
            .await
            .unwrap();

        let wrong_origin = service
            .oauth_bearer(
                &service.settings(),
                &id,
                "https://other.test/",
                &CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(wrong_origin.to_string().contains("resource origin"));
        let error = service
            .oauth_refresh(&id, &CancellationToken::new())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("revoked"));
        assert!(!error.to_string().contains("fixture"));
        token_server.join().unwrap();
        assert!(!service.oauth_status(&id).await.unwrap().has_saved_refresh);
    }
}

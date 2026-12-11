use std::fmt;

use rustman_service::oauth::{ClientAuth, OAuthGrant, Pkce};
use rustman_service::{OAuthProfile, OAuthStatus, ServiceError};
use tokio_util::sync::CancellationToken;

use crate::jobs::JobManager;

#[derive(Default)]
pub(crate) struct OAuthSettings {
    pub profiles: Vec<OAuthProfile>,
    pub draft: Option<OAuthProfile>,
    pub secret: ClientSecret,
    pub status: Option<OAuthStatus>,
    pub feedback: Option<Feedback>,
    pub pending: Option<Pending>,
    pub jobs: JobManager,
}

impl OAuthSettings {
    pub fn saved_profile(&self) -> Option<&OAuthProfile> {
        let id = &self.draft.as_ref()?.id;
        self.profiles.iter().find(|profile| &profile.id == id)
    }

    pub fn has_edits(&self) -> bool {
        self.draft.as_ref() != self.saved_profile()
    }

    pub fn show(&mut self, profile: Option<OAuthProfile>) {
        self.draft = profile;
        self.secret = ClientSecret::default();
        self.status = None;
        self.feedback = None;
    }
}

/// iced messages can be cloned and formatted with Debug. Keep the typed
/// secret out of those diagnostics and out of the serializable profile.
#[derive(Clone, Default)]
pub(crate) struct ClientSecret(pub String);

impl fmt::Debug for ClientSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClientSecret([redacted])")
    }
}

pub(crate) struct Pending {
    pub operation: Operation,
    pub cancel: Option<CancellationToken>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Operation {
    Authorize,
    Refresh,
    Forget,
    CheckStatus,
    SaveSecret,
}

pub(crate) enum Feedback {
    SecretSaved,
    Forgotten,
    Cancelled,
    Error(ServiceError),
}

#[derive(Debug, Clone)]
pub(crate) enum OAuthMsg {
    Open(String),
    Select(String),
    Add,
    Edit(ProfileEdit),
    Save,
    Discard,
    SecretChanged(ClientSecret),
    Start(Operation),
    Cancel,
    Finished {
        generation: u64,
        result: Result<Option<OAuthStatus>, ServiceError>,
    },
}

#[derive(Clone)]
pub(crate) enum ProfileEdit {
    Name(String),
    ResourceOrigin(String),
    TokenUrl(String),
    ClientId(String),
    ClientAuth(ClientAuth),
    Scope(String),
    Audience(String),
    ClientCredentials(bool),
    Code(CodeEdit),
}

#[derive(Clone)]
pub(crate) enum CodeEdit {
    AuthorizationUrl(String),
    RedirectUri(String),
    Pkce(Pkce),
    AddParam,
    RemoveParam(usize),
    ParamName(usize, String),
    ParamValue(usize, String),
}

impl fmt::Debug for ProfileEdit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OAuthProfileEdit(..)")
    }
}

impl ProfileEdit {
    pub fn apply(self, profile: &mut OAuthProfile) {
        let config = &mut profile.config;
        match self {
            Self::Name(value) => profile.name = value,
            Self::ResourceOrigin(value) => profile.resource_origin = value,
            Self::TokenUrl(value) => config.token_url = value,
            Self::ClientId(value) => config.client_id = value,
            Self::ClientAuth(value) => config.client_auth = value,
            Self::Scope(value) => config.scope = value,
            Self::Audience(value) => config.audience = value,
            Self::ClientCredentials(true) if config.grant != OAuthGrant::ClientCredentials => {
                config.grant = OAuthGrant::ClientCredentials;
                if config.client_auth == ClientAuth::None {
                    config.client_auth = ClientAuth::Basic;
                }
            }
            Self::ClientCredentials(false) if config.grant == OAuthGrant::ClientCredentials => {
                config.grant = OAuthProfile::new().config.grant;
            }
            Self::ClientCredentials(_) => {}
            Self::Code(edit) => edit.apply(&mut config.grant),
        }
    }
}

impl CodeEdit {
    fn apply(self, grant: &mut OAuthGrant) {
        let OAuthGrant::AuthorizationCode {
            authorization_url,
            redirect_uri,
            pkce,
            authorization_params,
        } = grant
        else {
            return;
        };
        match self {
            Self::AuthorizationUrl(value) => *authorization_url = value,
            Self::RedirectUri(value) => *redirect_uri = value,
            Self::Pkce(value) => *pkce = value,
            Self::AddParam => authorization_params.push((String::new(), String::new())),
            Self::RemoveParam(index) => {
                if index < authorization_params.len() {
                    authorization_params.remove(index);
                }
            }
            Self::ParamName(index, value) => {
                if let Some((name, _)) = authorization_params.get_mut(index) {
                    *name = value;
                }
            }
            Self::ParamValue(index, value) => {
                if let Some((_, param_value)) = authorization_params.get_mut(index) {
                    *param_value = value;
                }
            }
        }
    }
}

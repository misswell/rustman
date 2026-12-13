//! The request model: one shape for a request as edited, stored and sent.
//!
//! The settings of every auth scheme and body kind are kept, so switching
//! between them never loses what was typed; [`AuthSettings::effective`] and
//! [`BodySettings::effective`] are the only way to read what is actually
//! sent. On disk a [`Request`] is written as a [`SavedRequest`], byte for
//! byte.

use base64::{Engine as _, engine::general_purpose};
use serde::{Deserialize, Serialize};

use super::collection::{PostmanRequestMetadata, SavedRequest};
use super::ids::{CollectionId, GroupId, RequestId};
use super::request::{
    ApiKeyLocation, AuthType, AwsSigV4, BodyType, FormField, HttpMethod, KeyValue,
};
use crate::jwt::make_jwt;

/// The only JWT algorithm Rustman signs with.
const JWT_ALGO: &str = "HS256";

/// A request in a collection, a tab or a history entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "SavedRequest")]
pub struct Request {
    pub id: RequestId,
    pub collection_id: CollectionId,
    /// The enclosing group, or `None` for a direct child of the collection.
    pub group_id: Option<GroupId>,
    /// Manual order among the siblings that share this request's parent.
    pub sort_order: i64,
    pub name: String,
    pub method: HttpMethod,
    pub url: String,
    pub params: Vec<KeyValue>,
    pub headers: Vec<KeyValue>,
    pub body: BodySettings,
    /// Send the form body as multipart even without enabled file fields.
    pub force_multipart: bool,
    pub auth: AuthSettings,
    /// What the scripting `cookie()` built-in reads. Not sent.
    pub script_cookies: Vec<KeyValue>,
    pub scripts: Scripts,
    pub timeout_ms: Option<u64>,
    pub follow_redirects: bool,
    pub postman: Option<Box<PostmanRequestMetadata>>,
}

/// The pre-request and test scripts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scripts {
    pub pre_request: String,
    pub test: String,
}

/// Which body kind is sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BodyKind {
    #[default]
    None,
    Json,
    Text,
    Xml,
    Html,
    Binary,
    Form,
    UrlEncoded,
    GraphQl,
}

/// The body as edited: the active kind plus what every kind holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BodySettings {
    pub kind: BodyKind,
    /// Raw text, GraphQL query, or the display name of a binary upload.
    pub text: String,
    /// GraphQL variables as typed (JSON text).
    pub graphql_variables: String,
    pub form: Vec<FormField>,
}

/// The body that is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body<'a> {
    None,
    Json(&'a str),
    Text(&'a str),
    Xml(&'a str),
    Html(&'a str),
    Binary(&'a str),
    Form(&'a [FormField]),
    UrlEncoded(&'a [FormField]),
    GraphQl { query: &'a str, variables: &'a str },
}

impl BodySettings {
    /// The body of the active kind.
    pub fn effective(&self) -> Body<'_> {
        select_body(self.kind, &self.text, &self.graphql_variables, &self.form)
    }
}

fn select_body<'a>(
    kind: BodyKind,
    text: &'a str,
    variables: &'a str,
    form: &'a [FormField],
) -> Body<'a> {
    match kind {
        BodyKind::None => Body::None,
        BodyKind::Json => Body::Json(text),
        BodyKind::Text => Body::Text(text),
        BodyKind::Xml => Body::Xml(text),
        BodyKind::Html => Body::Html(text),
        BodyKind::Binary => Body::Binary(text),
        BodyKind::Form => Body::Form(form),
        BodyKind::UrlEncoded => Body::UrlEncoded(form),
        BodyKind::GraphQl => Body::GraphQl {
            query: text,
            variables,
        },
    }
}

/// Which auth scheme is sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AuthKind {
    #[default]
    None,
    Basic,
    Digest,
    Ntlm,
    OAuth1,
    OAuth2,
    AwsSigV4,
    Bearer,
    ApiKey,
    Cookie,
    Jwt,
}

/// The auth as edited: the active scheme plus what every scheme holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthSettings {
    pub active: AuthKind,
    pub basic: BasicAuth,
    pub digest: BasicAuth,
    pub ntlm: BasicAuth,
    pub ntlm_domain: String,
    pub oauth1: OAuth1Credentials,
    pub oauth_profile_id: String,
    pub aws_sigv4: AwsSigV4,
    pub bearer: BearerAuth,
    pub api_key: ApiKeyAuth,
    pub cookie: CookieAuth,
    pub jwt: JwtAuth,
}

/// Username and password fields shared by Basic and Digest settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BasicAuth {
    pub user: String,
    pub pass: String,
}

/// Existing credentials for signing OAuth 1.0 resource requests.
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, bound(deserialize = "S: Deserialize<'de> + Default"))]
pub struct OAuth1Credentials<S = String> {
    pub consumer_key: S,
    pub consumer_secret: S,
    pub token: S,
    pub token_secret: S,
}

impl<S> std::fmt::Debug for OAuth1Credentials<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OAuth1Credentials(..)")
    }
}

impl OAuth1Credentials {
    pub fn is_empty(&self) -> bool {
        [
            &self.consumer_key,
            &self.consumer_secret,
            &self.token,
            &self.token_secret,
        ]
        .into_iter()
        .all(String::is_empty)
    }

    fn as_ref(&self) -> OAuth1Credentials<&str> {
        OAuth1Credentials {
            consumer_key: &self.consumer_key,
            consumer_secret: &self.consumer_secret,
            token: &self.token,
            token_secret: &self.token_secret,
        }
    }
}

/// A bearer token, sent as `Authorization: Bearer …`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BearerAuth {
    pub token: String,
}

/// An API key sent as a header or a query parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyAuth {
    pub name: String,
    pub value: String,
    pub location: ApiKeyLocation,
}

/// A `Cookie` header value, sent as is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CookieAuth {
    pub cookies: String,
}

/// An HS256 token signed with `secret` for `subject` when sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JwtAuth {
    pub secret: String,
    pub subject: String,
}

/// The auth that is sent, over borrowed (`&str`) or resolved (`String`) text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auth<S> {
    None,
    Basic {
        user: S,
        pass: S,
    },
    Digest {
        user: S,
        pass: S,
    },
    Ntlm {
        user: S,
        pass: S,
        domain: S,
    },
    OAuth1(OAuth1Credentials<S>),
    OAuth2 {
        profile_id: S,
    },
    AwsSigV4(AwsSigV4<S>),
    Bearer {
        token: S,
    },
    ApiKey {
        name: S,
        value: S,
        location: ApiKeyLocation,
    },
    Cookie {
        cookies: S,
    },
    Jwt {
        secret: S,
        subject: S,
    },
}

impl<S> Auth<S> {
    /// The same auth with `f` applied to every text field, e.g. to expand
    /// `{{variables}}`.
    pub fn map<T>(self, mut f: impl FnMut(S) -> T) -> Auth<T> {
        match self {
            Self::None => Auth::None,
            Self::Basic { user, pass } => Auth::Basic {
                user: f(user),
                pass: f(pass),
            },
            Self::Digest { user, pass } => Auth::Digest {
                user: f(user),
                pass: f(pass),
            },
            Self::Ntlm { user, pass, domain } => Auth::Ntlm {
                user: f(user),
                pass: f(pass),
                domain: f(domain),
            },
            Self::OAuth1(fields) => Auth::OAuth1(OAuth1Credentials {
                consumer_key: f(fields.consumer_key),
                consumer_secret: f(fields.consumer_secret),
                token: f(fields.token),
                token_secret: f(fields.token_secret),
            }),
            Self::OAuth2 { profile_id } => Auth::OAuth2 {
                profile_id: f(profile_id),
            },
            Self::AwsSigV4(config) => Auth::AwsSigV4(config.map(f)),
            Self::Bearer { token } => Auth::Bearer { token: f(token) },
            Self::ApiKey {
                name,
                value,
                location,
            } => Auth::ApiKey {
                name: f(name),
                value: f(value),
                location,
            },
            Self::Cookie { cookies } => Auth::Cookie {
                cookies: f(cookies),
            },
            Self::Jwt { secret, subject } => Auth::Jwt {
                secret: f(secret),
                subject: f(subject),
            },
        }
    }
}

impl Auth<String> {
    /// The header this auth sends, as `(name, value)`. Auth whose fields are
    /// empty sends none, rather than an empty `Bearer `; Basic auth with only
    /// a password (`curl -u :token`) still sends one. A query API key goes in
    /// the URL instead. Digest and OAuth 1.0 build their headers in the transport.
    pub fn header(&self) -> Option<(&str, String)> {
        Some(match self {
            Self::Bearer { token } if !token.is_empty() => {
                ("Authorization", format!("Bearer {token}"))
            }
            Self::Basic { user, pass } if !user.is_empty() || !pass.is_empty() => {
                let encoded = general_purpose::STANDARD.encode(format!("{user}:{pass}"));
                ("Authorization", format!("Basic {encoded}"))
            }
            Self::ApiKey {
                name,
                value,
                location: ApiKeyLocation::Header,
            } if !name.is_empty() && !value.is_empty() => (name.as_str(), value.clone()),
            Self::Cookie { cookies } if !cookies.is_empty() => ("Cookie", cookies.clone()),
            Self::Jwt { secret, subject } if !secret.is_empty() => (
                "Authorization",
                format!("Bearer {}", make_jwt(subject, secret)),
            ),
            _ => return None,
        })
    }
}

impl AuthSettings {
    /// The auth of the active scheme.
    pub fn effective(&self) -> Auth<&str> {
        select_auth(
            self.active,
            AuthFields {
                user: &self.basic.user,
                pass: &self.basic.pass,
                digest_user: &self.digest.user,
                digest_pass: &self.digest.pass,
                ntlm_user: &self.ntlm.user,
                ntlm_pass: &self.ntlm.pass,
                ntlm_domain: &self.ntlm_domain,
                oauth1: self.oauth1.as_ref(),
                oauth_profile_id: &self.oauth_profile_id,
                aws_sigv4: (&self.aws_sigv4).into(),
                token: &self.bearer.token,
                key_name: &self.api_key.name,
                key_value: &self.api_key.value,
                key_location: self.api_key.location,
                cookies: &self.cookie.cookies,
                jwt_secret: &self.jwt.secret,
                jwt_subject: &self.jwt.subject,
            },
        )
    }
}

/// Every scheme's settings, borrowed, for picking the active one.
#[derive(Clone, Copy)]
struct AuthFields<'a> {
    user: &'a str,
    pass: &'a str,
    digest_user: &'a str,
    digest_pass: &'a str,
    ntlm_user: &'a str,
    ntlm_pass: &'a str,
    ntlm_domain: &'a str,
    oauth1: OAuth1Credentials<&'a str>,
    oauth_profile_id: &'a str,
    aws_sigv4: AwsSigV4<&'a str>,
    token: &'a str,
    key_name: &'a str,
    key_value: &'a str,
    key_location: ApiKeyLocation,
    cookies: &'a str,
    jwt_secret: &'a str,
    jwt_subject: &'a str,
}

fn select_auth(kind: AuthKind, f: AuthFields<'_>) -> Auth<&str> {
    match kind {
        AuthKind::None => Auth::None,
        AuthKind::Basic => Auth::Basic {
            user: f.user,
            pass: f.pass,
        },
        AuthKind::Digest => Auth::Digest {
            user: f.digest_user,
            pass: f.digest_pass,
        },
        AuthKind::Ntlm => Auth::Ntlm {
            user: f.ntlm_user,
            pass: f.ntlm_pass,
            domain: f.ntlm_domain,
        },
        AuthKind::OAuth1 => Auth::OAuth1(f.oauth1),
        AuthKind::OAuth2 => Auth::OAuth2 {
            profile_id: f.oauth_profile_id,
        },
        AuthKind::AwsSigV4 => Auth::AwsSigV4(f.aws_sigv4),
        AuthKind::Bearer => Auth::Bearer { token: f.token },
        AuthKind::ApiKey => Auth::ApiKey {
            name: f.key_name,
            value: f.key_value,
            location: f.key_location,
        },
        AuthKind::Cookie => Auth::Cookie { cookies: f.cookies },
        AuthKind::Jwt => Auth::Jwt {
            secret: f.jwt_secret,
            subject: f.jwt_subject,
        },
    }
}

impl SavedRequest {
    /// The auth of the active scheme; see [`AuthSettings::effective`].
    pub fn effective_auth(&self) -> Auth<&str> {
        select_auth(
            AuthKind::from(self.auth_type.clone()),
            AuthFields {
                user: &self.basic_user,
                pass: &self.basic_pass,
                digest_user: &self.digest_user,
                digest_pass: &self.digest_pass,
                ntlm_user: &self.ntlm_user,
                ntlm_pass: &self.ntlm_pass,
                ntlm_domain: &self.ntlm_domain,
                oauth1: self.oauth1.as_ref(),
                oauth_profile_id: &self.oauth_profile_id,
                aws_sigv4: (&self.aws_sigv4).into(),
                token: &self.bearer_token,
                key_name: &self.api_key_name,
                key_value: &self.api_key_value,
                key_location: self.api_key_location,
                cookies: &self.cookie_string,
                jwt_secret: &self.jwt_secret,
                jwt_subject: &self.jwt_subject,
            },
        )
    }

    /// The body of the active kind; see [`BodySettings::effective`].
    pub fn effective_body(&self) -> Body<'_> {
        select_body(
            BodyKind::from(self.body_type.clone()),
            &self.body,
            &self.graphql_variables,
            &self.form_data_fields,
        )
    }
}

impl Default for AuthSettings {
    fn default() -> Self {
        Self {
            active: AuthKind::None,
            basic: BasicAuth::default(),
            digest: BasicAuth::default(),
            ntlm: BasicAuth::default(),
            ntlm_domain: String::new(),
            oauth1: OAuth1Credentials::default(),
            oauth_profile_id: String::new(),
            aws_sigv4: AwsSigV4::default(),
            bearer: BearerAuth::default(),
            api_key: ApiKeyAuth {
                name: String::new(),
                value: String::new(),
                location: ApiKeyLocation::Header,
            },
            cookie: CookieAuth::default(),
            jwt: JwtAuth::default(),
        }
    }
}

impl From<BodyType> for BodyKind {
    fn from(kind: BodyType) -> Self {
        match kind {
            BodyType::None => Self::None,
            BodyType::Json => Self::Json,
            BodyType::Text => Self::Text,
            BodyType::Xml => Self::Xml,
            BodyType::Html => Self::Html,
            BodyType::Binary => Self::Binary,
            BodyType::FormData => Self::Form,
            BodyType::UrlEncoded => Self::UrlEncoded,
            BodyType::GraphQL => Self::GraphQl,
        }
    }
}

impl From<BodyKind> for BodyType {
    fn from(kind: BodyKind) -> Self {
        match kind {
            BodyKind::None => Self::None,
            BodyKind::Json => Self::Json,
            BodyKind::Text => Self::Text,
            BodyKind::Xml => Self::Xml,
            BodyKind::Html => Self::Html,
            BodyKind::Binary => Self::Binary,
            BodyKind::Form => Self::FormData,
            BodyKind::UrlEncoded => Self::UrlEncoded,
            BodyKind::GraphQl => Self::GraphQL,
        }
    }
}

impl From<AuthType> for AuthKind {
    fn from(kind: AuthType) -> Self {
        match kind {
            AuthType::None => Self::None,
            AuthType::Basic => Self::Basic,
            AuthType::Digest => Self::Digest,
            AuthType::Ntlm => Self::Ntlm,
            AuthType::OAuth1 => Self::OAuth1,
            AuthType::OAuth2 => Self::OAuth2,
            AuthType::AwsSigV4 => Self::AwsSigV4,
            AuthType::Bearer => Self::Bearer,
            AuthType::ApiKey => Self::ApiKey,
            AuthType::Cookie => Self::Cookie,
            AuthType::JwtUser => Self::Jwt,
        }
    }
}

impl From<AuthKind> for AuthType {
    fn from(kind: AuthKind) -> Self {
        match kind {
            AuthKind::None => Self::None,
            AuthKind::Basic => Self::Basic,
            AuthKind::Digest => Self::Digest,
            AuthKind::Ntlm => Self::Ntlm,
            AuthKind::OAuth1 => Self::OAuth1,
            AuthKind::OAuth2 => Self::OAuth2,
            AuthKind::AwsSigV4 => Self::AwsSigV4,
            AuthKind::Bearer => Self::Bearer,
            AuthKind::ApiKey => Self::ApiKey,
            AuthKind::Cookie => Self::Cookie,
            AuthKind::Jwt => Self::JwtUser,
        }
    }
}

impl From<SavedRequest> for Request {
    fn from(r: SavedRequest) -> Self {
        Self {
            id: r.id.into(),
            collection_id: r.collection_id.into(),
            group_id: r.group_id.map(Into::into),
            sort_order: r.sort_order,
            name: r.name,
            method: r.method,
            url: r.url,
            params: r.params,
            headers: r.headers,
            body: BodySettings {
                kind: r.body_type.into(),
                text: r.body,
                graphql_variables: r.graphql_variables,
                form: r.form_data_fields,
            },
            force_multipart: r.force_multipart,
            auth: AuthSettings {
                active: r.auth_type.into(),
                basic: BasicAuth {
                    user: r.basic_user,
                    pass: r.basic_pass,
                },
                digest: BasicAuth {
                    user: r.digest_user,
                    pass: r.digest_pass,
                },
                ntlm: BasicAuth {
                    user: r.ntlm_user,
                    pass: r.ntlm_pass,
                },
                ntlm_domain: r.ntlm_domain,
                oauth1: r.oauth1,
                oauth_profile_id: r.oauth_profile_id,
                aws_sigv4: r.aws_sigv4,
                bearer: BearerAuth {
                    token: r.bearer_token,
                },
                api_key: ApiKeyAuth {
                    name: r.api_key_name,
                    value: r.api_key_value,
                    location: r.api_key_location,
                },
                cookie: CookieAuth {
                    cookies: r.cookie_string,
                },
                jwt: JwtAuth {
                    secret: r.jwt_secret,
                    subject: r.jwt_subject,
                },
            },
            script_cookies: r.cookies,
            scripts: Scripts {
                pre_request: r.pre_request_script,
                test: r.test_script,
            },
            timeout_ms: r.timeout_ms,
            follow_redirects: r.follow_redirects,
            postman: r.postman,
        }
    }
}

impl From<Request> for SavedRequest {
    fn from(r: Request) -> Self {
        let AuthSettings {
            active,
            basic,
            digest,
            ntlm,
            ntlm_domain,
            oauth1,
            oauth_profile_id,
            aws_sigv4,
            bearer,
            api_key,
            cookie,
            jwt,
        } = r.auth;
        Self {
            id: r.id.into(),
            collection_id: r.collection_id.into(),
            group_id: r.group_id.map(Into::into),
            sort_order: r.sort_order,
            name: r.name,
            method: r.method,
            url: r.url,
            headers: r.headers,
            params: r.params,
            body: r.body.text,
            body_type: r.body.kind.into(),
            graphql_variables: r.body.graphql_variables,
            auth_type: active.into(),
            bearer_token: bearer.token,
            basic_user: basic.user,
            basic_pass: basic.pass,
            digest_user: digest.user,
            digest_pass: digest.pass,
            ntlm_user: ntlm.user,
            ntlm_pass: ntlm.pass,
            ntlm_domain,
            oauth1,
            oauth_profile_id,
            aws_sigv4,
            api_key_name: api_key.name,
            api_key_value: api_key.value,
            api_key_location: api_key.location,
            form_data_fields: r.body.form,
            force_multipart: r.force_multipart,
            cookie_string: cookie.cookies,
            cookies: r.script_cookies,
            jwt_secret: jwt.secret,
            jwt_subject: jwt.subject,
            jwt_algo: JWT_ALGO.to_owned(),
            pre_request_script: r.scripts.pre_request,
            test_script: r.scripts.test,
            timeout_ms: r.timeout_ms,
            follow_redirects: r.follow_redirects,
            postman: r.postman,
        }
    }
}

/// [`SavedRequest`]'s serialized shape over borrowed data, so writing a
/// request copies nothing. Field names and order must match it exactly; the
/// golden tests hold them to it.
#[derive(Serialize)]
struct SavedRequestRef<'a> {
    id: &'a RequestId,
    collection_id: &'a CollectionId,
    group_id: &'a Option<GroupId>,
    sort_order: i64,
    name: &'a str,
    method: &'a HttpMethod,
    url: &'a str,
    headers: &'a [KeyValue],
    params: &'a [KeyValue],
    body: &'a str,
    body_type: BodyType,
    graphql_variables: &'a str,
    auth_type: AuthType,
    bearer_token: &'a str,
    basic_user: &'a str,
    basic_pass: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    digest_user: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    digest_pass: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    ntlm_domain: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    ntlm_user: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    ntlm_pass: &'a str,
    #[serde(skip_serializing_if = "OAuth1Credentials::is_empty")]
    oauth1: &'a OAuth1Credentials,
    #[serde(skip_serializing_if = "str::is_empty")]
    oauth_profile_id: &'a str,
    #[serde(skip_serializing_if = "AwsSigV4::is_empty")]
    aws_sigv4: &'a AwsSigV4,
    api_key_name: &'a str,
    api_key_value: &'a str,
    api_key_location: &'a ApiKeyLocation,
    form_data_fields: &'a [FormField],
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    force_multipart: bool,
    cookie_string: &'a str,
    cookies: &'a [KeyValue],
    jwt_secret: &'a str,
    jwt_subject: &'a str,
    jwt_algo: &'a str,
    pre_request_script: &'a str,
    test_script: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "super::collection::follow_redirects_is_default")]
    follow_redirects: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    postman: &'a Option<Box<PostmanRequestMetadata>>,
}

impl Serialize for Request {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (auth, body) = (&self.auth, &self.body);
        SavedRequestRef {
            id: &self.id,
            collection_id: &self.collection_id,
            group_id: &self.group_id,
            sort_order: self.sort_order,
            name: &self.name,
            method: &self.method,
            url: &self.url,
            headers: &self.headers,
            params: &self.params,
            body: &body.text,
            body_type: body.kind.into(),
            graphql_variables: &body.graphql_variables,
            auth_type: auth.active.into(),
            bearer_token: &auth.bearer.token,
            basic_user: &auth.basic.user,
            basic_pass: &auth.basic.pass,
            digest_user: &auth.digest.user,
            digest_pass: &auth.digest.pass,
            ntlm_domain: &auth.ntlm_domain,
            ntlm_user: &auth.ntlm.user,
            ntlm_pass: &auth.ntlm.pass,
            oauth1: &auth.oauth1,
            oauth_profile_id: &auth.oauth_profile_id,
            aws_sigv4: &auth.aws_sigv4,
            api_key_name: &auth.api_key.name,
            api_key_value: &auth.api_key.value,
            api_key_location: &auth.api_key.location,
            form_data_fields: &body.form,
            force_multipart: self.force_multipart,
            cookie_string: &auth.cookie.cookies,
            cookies: &self.script_cookies,
            jwt_secret: &auth.jwt.secret,
            jwt_subject: &auth.jwt.subject,
            jwt_algo: JWT_ALGO,
            pre_request_script: &self.scripts.pre_request,
            test_script: &self.scripts.test,
            timeout_ms: self.timeout_ms,
            follow_redirects: self.follow_redirects,
            postman: &self.postman,
        }
        .serialize(serializer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn force_multipart_is_optional_and_preserved_by_request_conversion() {
        let mut saved = SavedRequest::new_in("collection".into(), "request".into());
        saved.body_type = BodyType::FormData;
        let legacy = serde_json::to_value(&saved).unwrap();
        assert!(legacy.get("force_multipart").is_none());
        let legacy_request: Request = serde_json::from_value(legacy).unwrap();
        assert!(!legacy_request.force_multipart);
        assert_eq!(
            serde_json::to_value(&legacy_request).unwrap(),
            serde_json::to_value(&saved).unwrap()
        );

        saved.force_multipart = true;
        let request = Request::from(saved.clone());
        assert!(request.resolve(None).body.is_multipart());
        let encoded = serde_json::to_value(request).unwrap();
        assert_eq!(encoded["force_multipart"], true);
        assert_eq!(encoded, serde_json::to_value(&saved).unwrap());
        let restored: Request = serde_json::from_value(encoded).unwrap();
        assert!(SavedRequest::from(restored).force_multipart);
    }

    #[test]
    fn postman_metadata_survives_model_and_saved_serialization() {
        let mut saved = SavedRequest::new_in("collection".into(), "request".into());
        let legacy = serde_json::to_value(&saved).unwrap();
        assert!(legacy.get("postman").is_none());
        let legacy_request: Request = serde_json::from_value(legacy).unwrap();
        assert!(legacy_request.postman.is_none());
        assert!(
            serde_json::to_value(&legacy_request)
                .unwrap()
                .get("postman")
                .is_none()
        );

        let metadata: PostmanRequestMetadata = serde_json::from_value(serde_json::json!({
            "item": {"event": [{"listen": "custom", "nested": [1, null]}]},
            "request": {"custom": {"enabled": true}}
        }))
        .unwrap();
        saved.postman = Some(Box::new(metadata.clone()));
        let duplicate = saved.duplicate_in("other".into(), "copy".into());
        assert_eq!(duplicate.postman.as_deref(), Some(&metadata));
        let request: Request = saved.clone().into();
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            serde_json::to_value(&saved).unwrap()
        );
        let restored: Request =
            serde_json::from_value(serde_json::to_value(&request).unwrap()).unwrap();
        let restored_saved: SavedRequest = restored.into();
        assert_eq!(restored_saved.postman.as_deref(), Some(&metadata));
        assert_eq!(
            serde_json::to_value(PostmanRequestMetadata::default()).unwrap(),
            serde_json::json!({})
        );
    }

    fn every_scheme_filled() -> AuthSettings {
        AuthSettings {
            active: AuthKind::None,
            basic: BasicAuth {
                user: "u".into(),
                pass: "p".into(),
            },
            digest: BasicAuth {
                user: "digest-user".into(),
                pass: "digest-pass".into(),
            },
            ntlm: BasicAuth {
                user: "ntlm-user".into(),
                pass: "ntlm-pass".into(),
            },
            ntlm_domain: "CORP".into(),
            oauth1: OAuth1Credentials {
                consumer_key: "consumer".into(),
                consumer_secret: "consumer-secret".into(),
                token: "access-token".into(),
                token_secret: "access-secret".into(),
            },
            oauth_profile_id: "oauth-profile".into(),
            aws_sigv4: AwsSigV4::default(),
            bearer: BearerAuth { token: "t".into() },
            api_key: ApiKeyAuth {
                name: "k".into(),
                value: "v".into(),
                location: ApiKeyLocation::Query,
            },
            cookie: CookieAuth {
                cookies: "c=1".into(),
            },
            jwt: JwtAuth {
                secret: "s".into(),
                subject: "sub".into(),
            },
        }
    }

    #[test]
    fn effective_auth_is_exactly_the_active_scheme() {
        let mut auth = every_scheme_filled();
        let cases = [
            (AuthKind::None, Auth::None),
            (
                AuthKind::Basic,
                Auth::Basic {
                    user: "u",
                    pass: "p",
                },
            ),
            (
                AuthKind::Digest,
                Auth::Digest {
                    user: "digest-user",
                    pass: "digest-pass",
                },
            ),
            (
                AuthKind::Ntlm,
                Auth::Ntlm {
                    user: "ntlm-user",
                    pass: "ntlm-pass",
                    domain: "CORP",
                },
            ),
            (
                AuthKind::OAuth1,
                Auth::OAuth1(OAuth1Credentials {
                    consumer_key: "consumer",
                    consumer_secret: "consumer-secret",
                    token: "access-token",
                    token_secret: "access-secret",
                }),
            ),
            (
                AuthKind::OAuth2,
                Auth::OAuth2 {
                    profile_id: "oauth-profile",
                },
            ),
            (AuthKind::Bearer, Auth::Bearer { token: "t" }),
            (
                AuthKind::ApiKey,
                Auth::ApiKey {
                    name: "k",
                    value: "v",
                    location: ApiKeyLocation::Query,
                },
            ),
            (AuthKind::Cookie, Auth::Cookie { cookies: "c=1" }),
            (
                AuthKind::Jwt,
                Auth::Jwt {
                    secret: "s",
                    subject: "sub",
                },
            ),
        ];
        for (kind, expected) in cases {
            auth.active = kind;
            assert_eq!(auth.effective(), expected, "{kind:?}");
        }
    }

    #[test]
    fn basic_auth_with_only_a_password_sends_its_header() {
        let basic = |user: &str, pass: &str| {
            Auth::Basic {
                user: user.to_owned(),
                pass: pass.to_owned(),
            }
            .header()
            .map(|(name, value)| (name.to_owned(), value))
        };
        assert_eq!(
            basic("", "PAT"),
            Some(("Authorization".to_owned(), "Basic OlBBVA==".to_owned()))
        );
        assert_eq!(
            basic("bob", ""),
            Some(("Authorization".to_owned(), "Basic Ym9iOg==".to_owned()))
        );
        assert_eq!(basic("", ""), None);
    }

    #[test]
    fn effective_body_is_exactly_the_active_kind() {
        let mut body = BodySettings {
            kind: BodyKind::None,
            text: "{\"a\":1}".into(),
            graphql_variables: "{}".into(),
            form: Vec::new(),
        };
        assert_eq!(body.effective(), Body::None, "text is present but not sent");
        body.kind = BodyKind::Json;
        assert_eq!(body.effective(), Body::Json("{\"a\":1}"));
        body.kind = BodyKind::Xml;
        assert_eq!(body.effective(), Body::Xml("{\"a\":1}"));
        body.kind = BodyKind::Html;
        assert_eq!(body.effective(), Body::Html("{\"a\":1}"));
        body.kind = BodyKind::GraphQl;
        assert_eq!(
            body.effective(),
            Body::GraphQl {
                query: "{\"a\":1}",
                variables: "{}"
            }
        );
        body.kind = BodyKind::Form;
        assert_eq!(body.effective(), Body::Form(&[]));
    }

    #[test]
    fn kinds_map_to_the_legacy_enums_and_back() {
        for kind in [
            AuthKind::None,
            AuthKind::Basic,
            AuthKind::Digest,
            AuthKind::Ntlm,
            AuthKind::OAuth1,
            AuthKind::OAuth2,
            AuthKind::AwsSigV4,
            AuthKind::Bearer,
            AuthKind::ApiKey,
            AuthKind::Cookie,
            AuthKind::Jwt,
        ] {
            assert_eq!(AuthKind::from(AuthType::from(kind)), kind);
        }
        for kind in [
            BodyKind::None,
            BodyKind::Json,
            BodyKind::Text,
            BodyKind::Xml,
            BodyKind::Html,
            BodyKind::Binary,
            BodyKind::Form,
            BodyKind::UrlEncoded,
            BodyKind::GraphQl,
        ] {
            assert_eq!(BodyKind::from(BodyType::from(kind)), kind);
        }
    }
}

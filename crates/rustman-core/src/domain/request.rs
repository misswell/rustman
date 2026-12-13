use std::collections::HashSet;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::text::is_json_document;
use crate::url::{decode_query_component, encode_query_component, split_fragment};

/// A validated extension token. Only the method parser can construct one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CustomMethod(String);

/// Keep the original unit variants ("Get", "Post", ...) in saved requests.
/// Extension methods are stored as their literal wire spelling.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
    #[serde(untagged)]
    Custom(CustomMethod),
}

impl HttpMethod {
    /// The method as it appears on the wire.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
            Self::Options => "OPTIONS",
            Self::Custom(method) => &method.0,
        }
    }

    /// Built-in methods, in menu order.
    pub fn all() -> &'static [HttpMethod] {
        &[
            Self::Get,
            Self::Post,
            Self::Put,
            Self::Patch,
            Self::Delete,
            Self::Head,
            Self::Options,
        ]
    }
}

impl fmt::Display for HttpMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HttpMethod {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(method) = Self::all()
            .iter()
            .find(|m| m.as_str().eq_ignore_ascii_case(s))
        {
            return Ok(method.clone());
        }
        // RFC 9110 token. Extension methods are case-sensitive, and trimming
        // whitespace would hide malformed request lines.
        if s.is_empty()
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        {
            return Err("Invalid HTTP method: expected a non-empty ASCII token".to_owned());
        }
        Ok(Self::Custom(CustomMethod(s.to_owned())))
    }
}

impl<'de> Deserialize<'de> for HttpMethod {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// How a request body is encoded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BodyType {
    None,
    Json,
    Text,
    Xml,
    Html,
    Binary,
    FormData,
    UrlEncoded,
    GraphQL,
}

impl BodyType {
    /// The structured raw-body type implied by a Content-Type header.
    ///
    /// This is used when importing saved requests and pasted commands. With
    /// no header, a JSON document is still JSON because that is the useful
    /// default for an API workbench; everything else remains ordinary text.
    pub fn for_raw_text(content_type: Option<&str>, text: &str) -> Self {
        let media_type = content_type
            .and_then(|value| value.split(';').next())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_ascii_lowercase);
        match media_type.as_deref() {
            Some("application/json" | "text/json") => Self::Json,
            Some(media_type) if media_type.ends_with("+json") => Self::Json,
            Some("text/html" | "application/xhtml+xml") => Self::Html,
            Some("application/xml" | "text/xml") => Self::Xml,
            Some(media_type) if media_type.ends_with("+xml") => Self::Xml,
            Some(_) => Self::Text,
            None if is_json_document(text) => Self::Json,
            None => Self::Text,
        }
    }
}

/// Explicit credentials and signing scope for an AWS Signature Version 4 request.
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, bound(deserialize = "S: Deserialize<'de> + Default"))]
pub struct AwsSigV4<S = String> {
    pub access_key: S,
    pub secret_key: S,
    pub session_token: S,
    pub region: S,
    pub service: S,
}

impl<S> fmt::Debug for AwsSigV4<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsSigV4").finish_non_exhaustive()
    }
}

impl<S> AwsSigV4<S> {
    /// Applies the variable resolver (or another text conversion) to all fields.
    pub fn map<T>(self, mut f: impl FnMut(S) -> T) -> AwsSigV4<T> {
        AwsSigV4 {
            access_key: f(self.access_key),
            secret_key: f(self.secret_key),
            session_token: f(self.session_token),
            region: f(self.region),
            service: f(self.service),
        }
    }
}

impl<'a> From<&'a AwsSigV4> for AwsSigV4<&'a str> {
    fn from(config: &'a AwsSigV4) -> Self {
        Self {
            access_key: &config.access_key,
            secret_key: &config.secret_key,
            session_token: &config.session_token,
            region: &config.region,
            service: &config.service,
        }
    }
}

impl AwsSigV4 {
    /// An empty configuration can be omitted from older-compatible saved files.
    pub fn is_empty(&self) -> bool {
        self.access_key.is_empty()
            && self.secret_key.is_empty()
            && self.session_token.is_empty()
            && self.region.is_empty()
            && self.service.is_empty()
    }

    /// Fields to redact when sharing an auth configuration.
    pub fn credentials_mut(&mut self) -> [&mut String; 3] {
        [
            &mut self.access_key,
            &mut self.secret_key,
            &mut self.session_token,
        ]
    }
}

/// How a request authenticates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthType {
    None,
    Basic,
    Digest,
    Ntlm,
    OAuth1,
    OAuth2,
    AwsSigV4,
    Bearer,
    ApiKey,
    JwtUser,
    Cookie,
}

impl AuthType {
    /// The id the auth picker uses for this type.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Basic => "basic",
            Self::Digest => "digest",
            Self::Ntlm => "ntlm",
            Self::OAuth1 => "oauth1",
            Self::OAuth2 => "oauth2",
            Self::AwsSigV4 => "aws-sigv4",
            Self::Bearer => "bearer",
            Self::ApiKey => "apikey",
            Self::JwtUser => "jwt-user",
            Self::Cookie => "cookie",
        }
    }
}

impl FromStr for AuthType {
    type Err = String;

    /// Unknown ids parse as [`AuthType::None`].
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "basic" => Self::Basic,
            "digest" => Self::Digest,
            "ntlm" => Self::Ntlm,
            "oauth1" => Self::OAuth1,
            "oauth2" => Self::OAuth2,
            "aws-sigv4" => Self::AwsSigV4,
            "bearer" => Self::Bearer,
            "apikey" => Self::ApiKey,
            "jwt-user" => Self::JwtUser,
            "cookie" => Self::Cookie,
            _ => Self::None,
        })
    }
}

/// Where an API key is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApiKeyLocation {
    Header,
    Query,
}

impl ApiKeyLocation {
    /// The id the location picker uses.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Header => "header",
            Self::Query => "query",
        }
    }
}

impl FromStr for ApiKeyLocation {
    type Err = String;

    /// Only the two names the picker offers parse; a typo is an error
    /// rather than silently sending the key somewhere unexpected.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "header" => Ok(Self::Header),
            "query" => Ok(Self::Query),
            other => Err(format!(
                "unknown API key location '{other}'; use header or query"
            )),
        }
    }
}

/// One row of a params, headers or cookies table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyValue {
    pub id: String,
    pub key: String,
    pub value: String,
    pub enabled: bool,
}

impl KeyValue {
    /// An enabled, empty row with a fresh id.
    pub fn new_empty() -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            key: String::new(),
            value: String::new(),
            enabled: true,
        }
    }

    /// Whether the row has neither a key nor a value. Any other params row
    /// is sent, `=value` and bare flags included.
    pub fn is_blank(&self) -> bool {
        self.key.is_empty() && self.value.is_empty()
    }
}

/// The params table for `url`'s query string, plus the *disabled* rows of
/// `existing`. Enabled rows are owned by the URL; disabled rows live only in
/// the table, so a re-derive must keep them.
pub fn sync_params_from_url(url: &str, existing: &[KeyValue]) -> Vec<KeyValue> {
    let (url, _) = split_fragment(url);
    let qs = url.split_once('?').map_or("", |(_, q)| q);
    let mut params: Vec<KeyValue> = qs
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (k, val) = pair.split_once('=').unwrap_or((pair, ""));
            KeyValue {
                id: uuid::Uuid::new_v4().to_string(),
                key: decode_query_component(k),
                value: decode_query_component(val),
                enabled: true,
            }
        })
        .collect();
    let kept = not_in_query(
        &params,
        existing.iter().filter(|p| !p.enabled && !p.is_blank()),
    );
    params.extend(kept);
    params
}

/// The `rows` the query rows `in_query` don't already hold. The URL owns the
/// enabled rows, so an enabled row is held by its key alone; a disabled row
/// only by its key and value, so an alternative value kept switched off
/// beside its enabled twin (`page=1` on, `page=2` off) is not dropped.
fn not_in_query<'a>(
    in_query: &[KeyValue],
    rows: impl Iterator<Item = &'a KeyValue>,
) -> Vec<KeyValue> {
    let keys: HashSet<&str> = in_query.iter().map(|p| p.key.as_str()).collect();
    let pairs: HashSet<(&str, &str)> = in_query
        .iter()
        .map(|p| (p.key.as_str(), p.value.as_str()))
        .collect();
    rows.filter(|p| {
        if p.enabled {
            !keys.contains(p.key.as_str())
        } else {
            !pairs.contains(&(p.key.as_str(), p.value.as_str()))
        }
    })
    .cloned()
    .collect()
}

/// `url` with its query rebuilt from the enabled params, before any
/// `#fragment`. A row with only a value is written `=value`, one with only a
/// key is a bare flag, and an empty row is skipped.
pub fn sync_url_from_params(url: &str, params: &[KeyValue]) -> String {
    let (url, fragment) = split_fragment(url);
    let base = url.split_once('?').map_or(url, |(b, _)| b);
    let qs: Vec<String> = params
        .iter()
        .filter(|p| p.enabled && !p.is_blank())
        .map(|p| {
            if p.value.is_empty() {
                encode_query_component(&p.key)
            } else {
                format!(
                    "{}={}",
                    encode_query_component(&p.key),
                    encode_query_component(&p.value)
                )
            }
        })
        .collect();
    if qs.is_empty() {
        format!("{base}{fragment}")
    } else {
        format!("{base}?{}{fragment}", qs.join("&"))
    }
}

/// A loaded URL and its stored params made consistent: the URL's query
/// united with the stored rows it doesn't hold, so later edits in the URL
/// bar can't drop saved params.
pub fn reconcile_url_params(url: &str, stored: &[KeyValue]) -> (String, Vec<KeyValue>) {
    let mut params = sync_params_from_url(url, &[]);
    let kept = not_in_query(&params, stored.iter().filter(|p| !p.is_blank()));
    params.extend(kept);
    let new_url = sync_url_from_params(url, &params);
    (new_url, params)
}

/// A file row carries a display name and optionally legacy inline base64.
/// Only a separate, host-selected upload can supply local file contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormField {
    pub id: String,
    pub key: String,
    pub value: String,
    pub field_type: FormFieldType,
    pub enabled: bool,
    pub file_name: Option<String>,
    pub file_data: Option<String>,
    pub mime_type: Option<String>,
}

/// Whether a form field holds text or a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FormFieldType {
    Text,
    File,
}

/// The JSON document GraphQL servers accept: `{"query": …, "variables": {…}}`.
///
/// Blank `variables` are left out. Anything but a JSON object is an error
/// rather than being sent as a string, which servers reject outright.
pub fn graphql_body(query: &str, variables: &str) -> Result<String, String> {
    #[derive(Serialize)]
    struct Body<'a> {
        query: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        variables: Option<serde_json::Value>,
    }

    let variables = variables.trim();
    let variables = if variables.is_empty() {
        None
    } else {
        let parsed: serde_json::Value = serde_json::from_str(variables)
            .map_err(|e| format!("GraphQL variables are not valid JSON: {e}"))?;
        if !parsed.is_object() {
            return Err("GraphQL variables must be a JSON object, e.g. {\"id\": 1}".to_owned());
        }
        Some(parsed)
    };

    serde_json::to_string(&Body { query, variables }).map_err(|e| format!("GraphQL body: {e}"))
}

#[cfg(test)]
mod graphql_tests {
    use super::*;

    #[test]
    fn query_only_omits_variables() {
        assert_eq!(
            graphql_body("query { me { id } }", "").unwrap(),
            r#"{"query":"query { me { id } }"}"#
        );
        assert_eq!(
            graphql_body("{ me }", "  \n ").unwrap(),
            r#"{"query":"{ me }"}"#
        );
    }

    #[test]
    fn variables_are_embedded_as_json_not_a_string() {
        let body = graphql_body(
            "query($id: ID!) { user(id: $id) { name } }",
            r#"{"id": "42"}"#,
        )
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(parsed["variables"].is_object());
        assert_eq!(parsed["variables"]["id"], "42");
    }

    #[test]
    fn invalid_variables_json_is_an_error() {
        let err = graphql_body("{ me }", "{oops").unwrap_err();
        assert!(err.contains("not valid JSON"), "{err}");
        assert!(graphql_body("{ me }", "[1, 2]").is_err());
    }
}

#[cfg(test)]
mod raw_body_type_tests {
    use super::*;

    #[test]
    fn content_type_selects_structured_text_bodies() {
        assert_eq!(
            BodyType::for_raw_text(Some("application/problem+json; charset=utf-8"), "{}"),
            BodyType::Json
        );
        assert_eq!(
            BodyType::for_raw_text(Some("application/atom+xml"), "<feed/>"),
            BodyType::Xml
        );
        assert_eq!(
            BodyType::for_raw_text(Some("text/html; charset=utf-8"), "<p>Hi</p>"),
            BodyType::Html
        );
        assert_eq!(
            BodyType::for_raw_text(Some("application/xhtml+xml"), "<p>Hi</p>"),
            BodyType::Html
        );
        assert_eq!(
            BodyType::for_raw_text(Some("text/plain"), "{\"not\": \"json\"}"),
            BodyType::Text
        );
    }

    #[test]
    fn without_a_content_type_json_is_sniffed_and_everything_else_is_text() {
        assert_eq!(
            BodyType::for_raw_text(None, "{\"ok\": true}"),
            BodyType::Json
        );
        assert_eq!(BodyType::for_raw_text(None, "<note/>"), BodyType::Text);
    }
}

#[cfg(test)]
mod query_sync_tests {
    use super::*;

    fn kv(key: &str, value: &str, enabled: bool) -> KeyValue {
        KeyValue {
            id: "x".into(),
            key: key.into(),
            value: value.into(),
            enabled,
        }
    }

    #[test]
    fn params_derived_from_query() {
        let p = sync_params_from_url("https://x.com/a?one=1&two=2", &[]);
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].key.as_str(), p[0].value.as_str()), ("one", "1"));
        assert_eq!((p[1].key.as_str(), p[1].value.as_str()), ("two", "2"));
        assert!(p.iter().all(|p| p.enabled));
    }

    #[test]
    fn disabled_existing_preserved_enabled_dropped() {
        let existing = [kv("keep", "v", false), kv("gone", "v", true)];
        let p = sync_params_from_url("https://x.com/a?one=1", &existing);
        let keys: Vec<&str> = p.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, ["one", "keep"]);
    }

    #[test]
    fn rebuild_url_skips_disabled_and_empty() {
        let params = [kv("a", "1", true), kv("b", "2", false), kv("", "", true)];
        assert_eq!(
            sync_url_from_params("https://x.com/p?old=1", &params),
            "https://x.com/p?a=1"
        );
    }

    #[test]
    fn empty_keys_and_bare_flags_survive_an_edit() {
        let url = "https://x.com/p?=v&debug&a=";
        let params = sync_params_from_url(url, &[]);
        assert_eq!(
            sync_url_from_params(url, &params),
            "https://x.com/p?=v&debug&a"
        );
    }

    #[test]
    fn the_fragment_stays_after_the_query() {
        let params = sync_params_from_url("https://x.com/p?a=1#top", &[]);
        assert_eq!(
            params.iter().map(|p| p.value.as_str()).collect::<Vec<_>>(),
            ["1"]
        );
        assert!(sync_params_from_url("https://x.com/p#top?a=1", &[]).is_empty());
        assert_eq!(
            sync_url_from_params("https://x.com/p?old#top", &params),
            "https://x.com/p?a=1#top"
        );
        assert_eq!(
            sync_url_from_params("https://x.com/p?old#top", &[]),
            "https://x.com/p#top"
        );
    }

    #[test]
    fn rebuild_encodes_specials() {
        let params = [kv("q", "a b&c", true)];
        assert_eq!(
            sync_url_from_params("https://x.com", &params),
            "https://x.com?q=a%20b%26c"
        );
    }

    #[test]
    fn reconcile_folds_legacy_base_url_and_params() {
        let (url, params) = reconcile_url_params("https://x.com/a", &[kv("one", "1", true)]);
        assert_eq!(url, "https://x.com/a?one=1");
        assert_eq!(params.len(), 1);
    }

    #[test]
    fn reconcile_keeps_url_only_query() {
        let (url, params) = reconcile_url_params("https://x.com/a?one=1", &[]);
        assert_eq!(url, "https://x.com/a?one=1");
        assert_eq!(params.len(), 1);
    }

    #[test]
    fn reconcile_keeps_stored_rows_without_a_key() {
        let stored = [kv("", "v", true), kv("", "off", false), kv("", "", true)];
        let (url, params) = reconcile_url_params("https://x.com/a", &stored);
        assert_eq!(url, "https://x.com/a?=v");
        assert_eq!(
            params
                .iter()
                .map(|p| (p.value.as_str(), p.enabled))
                .collect::<Vec<_>>(),
            [("v", true), ("off", false)]
        );
    }

    #[test]
    fn a_disabled_alternative_value_survives_its_enabled_twin() {
        let rows = [kv("page", "1", true), kv("page", "2", false)];
        let pairs = |rows: &[KeyValue]| -> Vec<(String, String, bool)> {
            rows.iter()
                .map(|r| (r.key.clone(), r.value.clone(), r.enabled))
                .collect()
        };
        let expected = pairs(&rows);

        let (url, opened) = reconcile_url_params("https://x.com/a?page=1", &rows);
        assert_eq!(url, "https://x.com/a?page=1");
        assert_eq!(pairs(&opened), expected, "opening the request");
        let typed = sync_params_from_url("https://x.com/a?page=1&", &opened);
        assert_eq!(pairs(&typed), expected, "typing in the URL bar");

        let retyped = sync_params_from_url("https://x.com/a?page=2", &[kv("page", "2", false)]);
        assert_eq!(
            pairs(&retyped),
            [("page".into(), "2".into(), true)],
            "typed back in, it is the enabled row"
        );
    }

    #[test]
    fn reconcile_is_idempotent_and_keeps_disabled() {
        let stored = [kv("one", "1", true), kv("two", "2", false)];
        let (url, params) = reconcile_url_params("https://x.com/a?one=1", &stored);
        assert_eq!(url, "https://x.com/a?one=1");
        assert_eq!(params.len(), 2);
        let (url2, params2) = reconcile_url_params(&url, &params);
        assert_eq!(url, url2);
        assert_eq!(params.len(), params2.len());
    }
}

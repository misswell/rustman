//! Serializable HTTP cookies shared by every transport client.

use std::io::Cursor;
use std::sync::{Arc, OnceLock};

use cookie_store::{Cookie, CookieDomain, CookieExpiration, CookieStore, StoreAction};
use reqwest::Url;
use reqwest::header::HeaderValue;
use reqwest_cookie_store::CookieStoreRwLock;
use serde::{Deserialize, Serialize};

pub type SharedCookieJar = Arc<CookieStoreRwLock>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CookieRecord {
    pub domain: String,
    pub path: String,
    pub name: String,
    pub value: String,
    pub secure: bool,
    pub http_only: bool,
    pub host_only: bool,
    pub expires: Option<String>,
    pub session: bool,
    pub same_site: Option<String>,
    pub raw: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieWrite {
    pub name: String,
    pub value: String,
    pub path: Option<String>,
    pub domain: Option<String>,
    pub secure: bool,
    pub http_only: bool,
    pub host_only: bool,
    pub expires: Option<String>,
    pub session: bool,
    pub same_site: Option<String>,
}

/// The verified result of a cookie write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieWriteOutcome {
    pub action: StoreAction,
    /// For expiry this identifies the cookie that was removed.
    pub record: CookieRecord,
}

#[derive(Debug, thiserror::Error)]
pub enum CookieWriteError {
    #[error("{0}")]
    Validation(String),
    #[error("cookie store rejected the cookie: {0}")]
    Store(#[from] cookie_store::CookieError),
    #[error("cookie store did not retain the expected state")]
    StateMismatch,
}

impl From<String> for CookieWriteError {
    fn from(value: String) -> Self {
        Self::Validation(value)
    }
}

pub fn new_shared_cookie_jar(json: Option<&str>) -> Result<SharedCookieJar, String> {
    let store = match json.filter(|json| !json.trim().is_empty()) {
        Some(json) => cookie_store::serde::json::load(Cursor::new(json))
            .map_err(|error| format!("couldn't load saved cookies: {error}"))?,
        None => CookieStore::default(),
    };
    let suffixes = bundled_public_suffix_list()?;
    Ok(Arc::new(CookieStoreRwLock::new(
        store.with_suffix_list(suffixes.clone()),
    )))
}

fn bundled_public_suffix_list() -> Result<publicsuffix::List, String> {
    static LIST: OnceLock<Result<publicsuffix::List, String>> = OnceLock::new();
    LIST.get_or_init(|| {
        publicsuffix::List::from_bytes(include_bytes!("../data/public_suffix_list.dat"))
            .map_err(|error| format!("couldn't load the bundled public suffix list: {error}"))
    })
    .clone()
}

pub fn cookie_jar_json(jar: &CookieStoreRwLock) -> Result<String, String> {
    let store = jar
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut output = Vec::new();
    cookie_store::serde::json::save(&store, &mut output)
        .map_err(|error| format!("couldn't save cookies: {error}"))?;
    String::from_utf8(output).map_err(|error| format!("cookie data wasn't UTF-8: {error}"))
}

pub fn cookie_records(jar: &CookieStoreRwLock) -> Vec<CookieRecord> {
    let store = jar
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    store
        .iter_any()
        .filter(|cookie| !cookie.is_expired())
        .map(record_from_cookie)
        .collect()
}

/// Cookies the native jar would send to exactly this URL.
///
/// The store applies domain, path, secure and expiry rules. Script views use
/// this instead of duplicating RFC 6265 matching in JavaScript.
pub fn cookie_records_for_url(
    jar: &CookieStoreRwLock,
    request_url: &str,
) -> Result<Vec<CookieRecord>, String> {
    let url = Url::parse(request_url.trim())
        .map_err(|error| format!("cookie request URL is invalid: {error}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("cookie request URL must use http or https".to_owned());
    }
    let store = jar
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Ok(store
        .matches(&url)
        .into_iter()
        .filter(|cookie| cookie_is_secure_for_url(cookie, &url))
        .map(record_from_cookie)
        .collect())
}

/// A reqwest cookie provider that applies Rustman's stricter HTTPS-only
/// interpretation of `Secure`. The upstream store treats loopback HTTP as a
/// secure context, which would expose Secure cookies to local plaintext HTTP.
#[derive(Clone, Debug)]
pub(crate) struct StrictCookieProvider {
    jar: SharedCookieJar,
}

impl StrictCookieProvider {
    pub(crate) fn new(jar: SharedCookieJar) -> Self {
        Self { jar }
    }
}

impl reqwest::cookie::CookieStore for StrictCookieProvider {
    fn set_cookies(&self, cookie_headers: &mut dyn Iterator<Item = &HeaderValue>, url: &Url) {
        <CookieStoreRwLock as reqwest::cookie::CookieStore>::set_cookies(
            self.jar.as_ref(),
            cookie_headers,
            url,
        );
    }

    fn cookies(&self, url: &Url) -> Option<HeaderValue> {
        strict_cookie_header(self.jar.as_ref(), url)
    }
}

pub(crate) fn strict_cookie_header(jar: &CookieStoreRwLock, url: &Url) -> Option<HeaderValue> {
    let store = jar
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let header = store
        .matches(url)
        .into_iter()
        .filter(|cookie| cookie_is_secure_for_url(cookie, url))
        .map(|cookie| format!("{}={}", cookie.name(), cookie.value()))
        .collect::<Vec<_>>()
        .join("; ");
    if header.is_empty() {
        None
    } else {
        HeaderValue::from_bytes(header.as_bytes()).ok()
    }
}

fn cookie_is_secure_for_url(cookie: &Cookie<'static>, url: &Url) -> bool {
    !cookie.secure().unwrap_or(false) || url.scheme() == "https"
}

pub fn upsert_cookie(
    jar: &CookieStoreRwLock,
    set_cookie: &str,
    request_url: &str,
) -> Result<CookieWriteOutcome, CookieWriteError> {
    let url = Url::parse(request_url.trim())
        .map_err(|error| format!("cookie origin isn't a valid URL: {error}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("cookie origin must use http or https".to_owned().into());
    }
    let cookie = Cookie::parse(set_cookie.trim(), &url)?.into_owned();
    insert_verified(jar, cookie, &url)
}

pub fn upsert_structured_cookie(
    jar: &CookieStoreRwLock,
    cookie: &CookieWrite,
    request_url: &str,
) -> Result<CookieWriteOutcome, CookieWriteError> {
    let url = Url::parse(request_url.trim())
        .map_err(|error| format!("cookie origin isn't a valid URL: {error}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("cookie origin must use http or https".to_owned().into());
    }
    validate_cookie_name_value(&cookie.name, &cookie.value)?;
    if cookie.secure && url.scheme() != "https" {
        return Err("a Secure cookie cannot be created from an HTTP URL"
            .to_owned()
            .into());
    }
    if cookie.session && cookie.expires.is_some() {
        return Err("a session cookie cannot also have an expiry"
            .to_owned()
            .into());
    }
    if !cookie.session && cookie.expires.is_none() {
        return Err("a persistent cookie requires an expiry".to_owned().into());
    }
    if !cookie.host_only && cookie.domain.as_deref().is_none_or(str::is_empty) {
        return Err("a Domain cookie requires a domain".to_owned().into());
    }
    let same_site = cookie
        .same_site
        .as_deref()
        .map(validate_same_site)
        .transpose()?;
    if same_site == Some("None") && !cookie.secure {
        return Err("SameSite=None requires a Secure cookie".to_owned().into());
    }

    let mut set_cookie = format!("{}={}", cookie.name, cookie.value);
    if let Some(path) = cookie.path.as_deref().filter(|path| !path.is_empty()) {
        validate_cookie_path(path)?;
        set_cookie.push_str("; Path=");
        set_cookie.push_str(path);
    }
    if !cookie.host_only {
        let domain = cookie.domain.as_deref().unwrap_or_default();
        validate_cookie_domain(domain)?;
        set_cookie.push_str("; Domain=");
        set_cookie.push_str(domain);
    }
    if cookie.secure {
        set_cookie.push_str("; Secure");
    }
    if cookie.http_only {
        set_cookie.push_str("; HttpOnly");
    }
    if !cookie.session {
        let expires = cookie.expires.as_deref().unwrap_or_default();
        validate_cookie_expiry(expires)?;
        set_cookie.push_str("; Expires=");
        set_cookie.push_str(expires);
    }
    if let Some(same_site) = same_site {
        set_cookie.push_str("; SameSite=");
        set_cookie.push_str(same_site);
    }

    let parsed = Cookie::parse(set_cookie.as_str(), &url)?.into_owned();
    if parsed.secure().unwrap_or(false) != cookie.secure {
        return Err("the native cookie store did not preserve Secure"
            .to_owned()
            .into());
    }
    if matches!(parsed.domain, CookieDomain::HostOnly(_)) != cookie.host_only {
        return Err("the native cookie store did not preserve HostOnly"
            .to_owned()
            .into());
    }
    if cookie.session == parsed.is_persistent() {
        return Err(
            "the native cookie store did not preserve the cookie lifetime"
                .to_owned()
                .into(),
        );
    }
    insert_verified(jar, parsed, &url)
}

fn insert_verified(
    jar: &CookieStoreRwLock,
    cookie: Cookie<'static>,
    url: &Url,
) -> Result<CookieWriteOutcome, CookieWriteError> {
    let mut record = record_from_cookie(&cookie);
    let mut store = jar
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let existing = store
        .get(&record.domain, &record.path, &record.name)
        .map(record_from_cookie);
    let action = store.insert(cookie, url)?;
    let stored = store.get(&record.domain, &record.path, &record.name);
    match action {
        StoreAction::Inserted | StoreAction::UpdatedExisting => {
            let actual = stored.ok_or(CookieWriteError::StateMismatch)?;
            if actual.value() != record.value {
                return Err(CookieWriteError::StateMismatch);
            }
            record = record_from_cookie(actual);
        }
        StoreAction::ExpiredExisting => {
            if stored.is_some() {
                return Err(CookieWriteError::StateMismatch);
            }
            record = existing.ok_or(CookieWriteError::StateMismatch)?;
        }
    }
    Ok(CookieWriteOutcome { action, record })
}

pub fn delete_cookie(jar: &CookieStoreRwLock, domain: &str, path: &str, name: &str) -> bool {
    jar.write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(domain, path, name)
        .is_some()
}

pub fn delete_cookies_for_url(
    jar: &CookieStoreRwLock,
    request_url: &str,
    name: Option<&str>,
) -> Result<usize, String> {
    let cookies = cookie_records_for_url(jar, request_url)?;
    let mut removed = 0;
    for cookie in cookies
        .into_iter()
        .filter(|cookie| name.is_none_or(|name| cookie.name == name))
    {
        removed += usize::from(delete_cookie(
            jar,
            &cookie.domain,
            &cookie.path,
            &cookie.name,
        ));
    }
    Ok(removed)
}

pub fn clear_cookies(jar: &CookieStoreRwLock) {
    jar.write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

fn record_from_cookie(cookie: &Cookie<'_>) -> CookieRecord {
    CookieRecord {
        domain: domain_name(&cookie.domain),
        path: cookie.path.to_string(),
        name: cookie.name().to_owned(),
        value: cookie.value().to_owned(),
        secure: cookie.secure().unwrap_or(false),
        http_only: cookie.http_only().unwrap_or(false),
        host_only: matches!(cookie.domain, CookieDomain::HostOnly(_)),
        expires: match &cookie.expires {
            CookieExpiration::AtUtc(at) => Some(at.to_string()),
            CookieExpiration::SessionEnd => None,
        },
        session: !cookie.is_persistent(),
        same_site: cookie.same_site().map(|same_site| same_site.to_string()),
        raw: cookie.to_string(),
    }
}

fn validate_cookie_name_value(name: &str, value: &str) -> Result<(), String> {
    if name.is_empty()
        || !name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
    {
        return Err("cookie name contains invalid characters or is empty".to_owned());
    }
    if value
        .bytes()
        .any(|byte| byte.is_ascii_control() || matches!(byte, b';' | b'=' | b'"' | b'\\' | b','))
    {
        return Err("cookie value contains invalid characters".to_owned());
    }
    Ok(())
}

fn validate_cookie_path(path: &str) -> Result<(), String> {
    if !path.starts_with('/')
        || path
            .bytes()
            .any(|byte| byte.is_ascii_control() || matches!(byte, b';' | b','))
    {
        return Err("cookie path must start with / and contain no controls".to_owned());
    }
    Ok(())
}

fn validate_cookie_domain(domain: &str) -> Result<(), String> {
    let host = domain.strip_prefix('.').unwrap_or(domain);
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || !host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
    {
        return Err("cookie domain contains invalid characters or is empty".to_owned());
    }
    Ok(())
}

fn validate_cookie_expiry(expires: &str) -> Result<(), String> {
    if expires.is_empty()
        || expires
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b';')
    {
        return Err("cookie expiry contains invalid characters or is empty".to_owned());
    }
    Ok(())
}

fn validate_same_site(value: &str) -> Result<&'static str, String> {
    match value.to_ascii_lowercase().as_str() {
        "strict" => Ok("Strict"),
        "lax" => Ok("Lax"),
        "none" => Ok("None"),
        _ => Err("cookie SameSite must be Strict, Lax, or None".to_owned()),
    }
}

fn domain_name(domain: &CookieDomain) -> String {
    match domain {
        CookieDomain::HostOnly(domain) | CookieDomain::Suffix(domain) => domain.clone(),
        CookieDomain::NotPresent | CookieDomain::Empty => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_report_verified_actions_and_rejections() {
        let jar = new_shared_cookie_jar(None).unwrap();
        let url = "https://api.example.com/";
        let first = upsert_cookie(&jar, "sid=one; Path=/", url).unwrap();
        assert_eq!(first.action, StoreAction::Inserted);
        assert!(first.record.host_only && first.record.session);
        let updated = upsert_cookie(&jar, "sid=two; Path=/", url).unwrap();
        assert_eq!(updated.action, StoreAction::UpdatedExisting);
        assert_eq!(updated.record.value, "two");
        assert!(matches!(
            upsert_cookie(&jar, "bad=secret; Domain=other.com", url),
            Err(CookieWriteError::Store(
                cookie_store::CookieError::DomainMismatch
            ))
        ));
        assert!(matches!(
            upsert_cookie(&jar, "bad=secret; Domain=com", url),
            Err(CookieWriteError::Store(
                cookie_store::CookieError::PublicSuffix
            ))
        ));
        let expired = upsert_cookie(&jar, "sid=gone; Path=/; Max-Age=0", url).unwrap();
        assert_eq!(expired.action, StoreAction::ExpiredExisting);
        assert!(cookie_records(&jar).is_empty());
        assert!(matches!(
            upsert_cookie(&jar, "missing=x; Max-Age=0", url),
            Err(CookieWriteError::Store(cookie_store::CookieError::Expired))
        ));
        let domain = upsert_cookie(
            &jar,
            "shared=x; Domain=example.com; Path=/; Secure; SameSite=None; Max-Age=3600",
            url,
        )
        .unwrap();
        assert!(!domain.record.host_only && !domain.record.session && domain.record.secure);
        assert_eq!(domain.record.same_site.as_deref(), Some("None"));
        assert_eq!(
            cookie_records_for_url(&jar, "https://other.example.com/")
                .unwrap()
                .len(),
            1
        );
        let restored = new_shared_cookie_jar(Some(&cookie_jar_json(&jar).unwrap())).unwrap();
        assert!(matches!(
            upsert_cookie(&restored, "bad=secret; Domain=com", url),
            Err(CookieWriteError::Store(
                cookie_store::CookieError::PublicSuffix
            ))
        ));
    }

    #[test]
    fn structured_writes_report_errors_and_expiry() {
        let jar = new_shared_cookie_jar(None).unwrap();
        let url = "https://api.example.com/";
        let mut cookie = CookieWrite {
            name: "sid".into(),
            value: "secret".into(),
            path: Some("/".into()),
            domain: Some("other.com".into()),
            secure: true,
            http_only: false,
            host_only: false,
            expires: None,
            session: true,
            same_site: Some("None".into()),
        };
        assert!(matches!(
            upsert_structured_cookie(&jar, &cookie, url),
            Err(CookieWriteError::Store(
                cookie_store::CookieError::DomainMismatch
            ))
        ));
        cookie.domain = Some("com".into());
        assert!(matches!(
            upsert_structured_cookie(&jar, &cookie, url),
            Err(CookieWriteError::Store(
                cookie_store::CookieError::PublicSuffix
            ))
        ));
        cookie.domain = Some("example.com".into());
        assert_eq!(
            upsert_structured_cookie(&jar, &cookie, url).unwrap().action,
            StoreAction::Inserted
        );
        cookie.value = "new".into();
        assert_eq!(
            upsert_structured_cookie(&jar, &cookie, url).unwrap().action,
            StoreAction::UpdatedExisting
        );
        cookie.session = false;
        cookie.expires = Some("Wed, 21 Oct 2015 07:28:00 GMT".into());
        assert_eq!(
            upsert_structured_cookie(&jar, &cookie, url).unwrap().action,
            StoreAction::ExpiredExisting
        );
        assert!(cookie_records(&jar).is_empty());
    }

    #[test]
    fn cookies_survive_json_round_trips_when_they_are_persistent() {
        let jar = new_shared_cookie_jar(None).unwrap();
        upsert_cookie(
            &jar,
            "session=abc; Path=/; Secure; HttpOnly; Max-Age=3600",
            "https://api.example.test",
        )
        .unwrap();
        let json = cookie_jar_json(&jar).unwrap();
        let restored = new_shared_cookie_jar(Some(&json)).unwrap();
        let cookies = cookie_records(&restored);
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0].name, "session");
        assert_eq!(cookies[0].value, "abc");
        assert!(cookies[0].secure && cookies[0].http_only);
    }

    #[test]
    fn session_cookies_are_managed_but_not_serialized() {
        let jar = new_shared_cookie_jar(None).unwrap();
        upsert_cookie(&jar, "session=abc; Path=/", "https://api.example.test").unwrap();
        assert_eq!(cookie_records(&jar).len(), 1);
        let json = cookie_jar_json(&jar).unwrap();
        assert!(json.trim() == "[]", "{json}");
    }

    #[test]
    fn cookies_can_be_removed_and_cleared() {
        let jar = new_shared_cookie_jar(None).unwrap();
        upsert_cookie(
            &jar,
            "one=1; Path=/; Max-Age=3600",
            "https://api.example.test",
        )
        .unwrap();
        let cookies = cookie_records(&jar);
        assert!(delete_cookie(
            &jar,
            &cookies[0].domain,
            &cookies[0].path,
            &cookies[0].name
        ));
        assert!(cookie_records(&jar).is_empty());
        clear_cookies(&jar);
        assert!(cookie_records(&jar).is_empty());
    }

    #[test]
    fn native_url_matching_applies_domain_path_and_secure_rules() {
        let jar = new_shared_cookie_jar(None).unwrap();
        upsert_cookie(
            &jar,
            "path=visible; Path=/allowed; Max-Age=3600",
            "https://api.example.test",
        )
        .unwrap();
        upsert_cookie(
            &jar,
            "secure=secret; Path=/allowed; Secure; Max-Age=3600",
            "https://api.example.test",
        )
        .unwrap();
        upsert_cookie(
            &jar,
            "wrong-path=hidden; Path=/private; Max-Age=3600",
            "https://api.example.test",
        )
        .unwrap();
        upsert_cookie(
            &jar,
            "other=hidden; Path=/allowed; Max-Age=3600",
            "https://other.example.test",
        )
        .unwrap();

        let http = cookie_records_for_url(&jar, "http://api.example.test/allowed/child").unwrap();
        assert_eq!(
            http.iter()
                .map(|cookie| cookie.name.as_str())
                .collect::<Vec<_>>(),
            ["path"]
        );
        let https = cookie_records_for_url(&jar, "https://api.example.test/allowed/child").unwrap();
        let mut https_names = https
            .iter()
            .map(|cookie| cookie.name.as_str())
            .collect::<Vec<_>>();
        https_names.sort_unstable();
        assert_eq!(https_names, ["path", "secure"]);
        let http_header = strict_cookie_header(
            &jar,
            &Url::parse("http://api.example.test/allowed/child").unwrap(),
        )
        .unwrap();
        assert!(!http_header.to_str().unwrap().contains("secure=secret"));

        let ip_jar = new_shared_cookie_jar(None).unwrap();
        upsert_cookie(
            &ip_jar,
            "ipsecure=secret; Path=/allowed; Secure; Max-Age=3600",
            "https://127.0.0.1/",
        )
        .unwrap();
        assert!(cookie_records(&ip_jar)[0].secure);
        assert!(
            cookie_records_for_url(&ip_jar, "http://127.0.0.1/allowed")
                .unwrap()
                .is_empty()
        );
        assert!(
            strict_cookie_header(&ip_jar, &Url::parse("http://127.0.0.1/allowed").unwrap())
                .is_none()
        );
        assert!(cookie_records_for_url(&jar, "ftp://api.example.test/allowed").is_err());
    }

    #[test]
    fn structured_cookies_preserve_security_scope_and_lifetime() {
        let jar = new_shared_cookie_jar(None).unwrap();
        let secure = upsert_structured_cookie(
            &jar,
            &CookieWrite {
                name: "sid".into(),
                value: "session-value".into(),
                path: Some("/app".into()),
                domain: None,
                secure: true,
                http_only: true,
                host_only: true,
                expires: None,
                session: true,
                same_site: Some("strict".into()),
            },
            "https://api.example.test/app/login",
        )
        .unwrap();
        let secure = secure.record;
        assert!(secure.secure && secure.http_only && secure.host_only && secure.session);
        assert_eq!(secure.same_site.as_deref(), Some("Strict"));
        assert_eq!(secure.path, "/app");

        let persistent = upsert_structured_cookie(
            &jar,
            &CookieWrite {
                name: "durable".into(),
                value: "kept".into(),
                path: Some("/".into()),
                domain: Some("example.test".into()),
                secure: true,
                http_only: false,
                host_only: false,
                expires: Some("Wed, 21 Oct 2030 07:28:00 GMT".into()),
                session: false,
                same_site: Some("lax".into()),
            },
            "https://api.example.test/",
        )
        .unwrap();
        let persistent = persistent.record;
        assert!(persistent.secure && !persistent.host_only && !persistent.session);
        assert_eq!(persistent.domain, "example.test");
        assert_eq!(persistent.same_site.as_deref(), Some("Lax"));

        assert!(
            cookie_records_for_url(&jar, "http://api.example.test/app")
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            cookie_records_for_url(&jar, "https://api.example.test/app")
                .unwrap()
                .len(),
            2
        );
        let serialized = cookie_jar_json(&jar).unwrap();
        let restored = new_shared_cookie_jar(Some(&serialized)).unwrap();
        let records = cookie_records(&restored);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].name, "durable");
        assert!(records[0].secure);
        assert!(!records[0].host_only);
        assert_eq!(records[0].same_site.as_deref(), Some("Lax"));
    }

    #[test]
    fn native_url_deletion_respects_secure_domain_path_and_name() {
        let jar = new_shared_cookie_jar(None).unwrap();
        for (set_cookie, url) in [
            (
                "secure=secret; Path=/allowed; Secure; Max-Age=3600",
                "https://api.example.test/",
            ),
            (
                "host=parent; Path=/allowed; Max-Age=3600",
                "https://api.example.test/",
            ),
            (
                "same=allowed; Path=/allowed; Max-Age=3600",
                "https://api.example.test/",
            ),
            (
                "same=private; Path=/private; Max-Age=3600",
                "https://api.example.test/",
            ),
            (
                "domain=shared; Domain=example.test; Path=/allowed; Max-Age=3600",
                "https://api.example.test/",
            ),
        ] {
            upsert_cookie(&jar, set_cookie, url).unwrap();
        }

        assert_eq!(
            delete_cookies_for_url(&jar, "http://api.example.test/allowed", None).unwrap(),
            3
        );
        let records = cookie_records(&jar);
        assert!(records.iter().any(|cookie| {
            cookie.name == "secure" && cookie.path == "/allowed" && cookie.secure
        }));
        assert!(
            records
                .iter()
                .any(|cookie| { cookie.name == "same" && cookie.path == "/private" })
        );

        assert_eq!(
            delete_cookies_for_url(&jar, "https://sub.api.example.test/allowed", Some("host"))
                .unwrap(),
            0,
            "a subdomain URL cannot delete a host-only parent cookie"
        );
        assert!(
            delete_cookies_for_url(&jar, "https://api.example.test/private", Some("same")).unwrap()
                > 0
        );
        assert!(
            cookie_records(&jar)
                .iter()
                .any(|cookie| cookie.name == "secure")
        );
    }
}

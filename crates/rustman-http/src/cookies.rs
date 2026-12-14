//! Serializable HTTP cookies shared by every transport client.

use std::io::Cursor;
use std::sync::Arc;

use cookie_store::{Cookie, CookieDomain, CookieExpiration, CookieStore};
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
    pub expires: Option<String>,
    pub session: bool,
    pub raw: String,
}

pub fn new_shared_cookie_jar(json: Option<&str>) -> Result<SharedCookieJar, String> {
    let store = match json.filter(|json| !json.trim().is_empty()) {
        Some(json) => cookie_store::serde::json::load(Cursor::new(json))
            .map_err(|error| format!("couldn't load saved cookies: {error}"))?,
        None => CookieStore::default(),
    };
    Ok(Arc::new(CookieStoreRwLock::new(store)))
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
        .map(|cookie| CookieRecord {
            domain: domain_name(&cookie.domain),
            path: cookie.path.to_string(),
            name: cookie.name().to_owned(),
            value: cookie.value().to_owned(),
            secure: cookie.secure().unwrap_or(false),
            http_only: cookie.http_only().unwrap_or(false),
            expires: match &cookie.expires {
                CookieExpiration::AtUtc(at) => Some(at.to_string()),
                CookieExpiration::SessionEnd => None,
            },
            session: !cookie.is_persistent(),
            raw: cookie.to_string(),
        })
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
) -> Result<CookieRecord, String> {
    let url = Url::parse(request_url.trim())
        .map_err(|error| format!("cookie origin isn't a valid URL: {error}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("cookie origin must use http or https".to_owned());
    }
    let cookie = Cookie::parse(set_cookie.trim(), &url)
        .map_err(|error| format!("Set-Cookie value is invalid: {error}"))?
        .into_owned();
    let record = record_from_cookie(&cookie);
    let mut store = jar
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _ = store.insert(cookie, &url);
    Ok(record)
}

pub fn delete_cookie(jar: &CookieStoreRwLock, domain: &str, path: &str, name: &str) -> bool {
    jar.write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(domain, path, name)
        .is_some()
}

pub fn clear_cookies(jar: &CookieStoreRwLock) {
    jar.write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

fn record_from_cookie(cookie: &Cookie<'static>) -> CookieRecord {
    CookieRecord {
        domain: domain_name(&cookie.domain),
        path: cookie.path.to_string(),
        name: cookie.name().to_owned(),
        value: cookie.value().to_owned(),
        secure: cookie.secure().unwrap_or(false),
        http_only: cookie.http_only().unwrap_or(false),
        expires: match &cookie.expires {
            CookieExpiration::AtUtc(at) => Some(at.to_string()),
            CookieExpiration::SessionEnd => None,
        },
        session: !cookie.is_persistent(),
        raw: cookie.to_string(),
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
}

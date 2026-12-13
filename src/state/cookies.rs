//! Transient editor state for the persistent HTTP cookie jar.

#[derive(Clone)]
pub enum CookieMsg {
    Open(Option<rustman_http::CookieRecord>),
    OriginChanged(String),
    SetCookieChanged(String),
    Save,
    Close,
    Delete {
        domain: String,
        path: String,
        name: String,
    },
    Clear,
}

// The Set-Cookie draft contains credentials and must not appear in logs.
impl std::fmt::Debug for CookieMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CookieMsg(..)")
    }
}

#[derive(Default)]
pub struct CookieEditor {
    pub origin: String,
    pub set_cookie: String,
    pub error: Option<String>,
    pub existing: Option<(String, String, String)>,
}

impl CookieEditor {
    pub fn open(record: Option<&rustman_http::CookieRecord>, fallback_origin: String) -> Self {
        match record {
            Some(cookie) => Self {
                origin: format!(
                    "https://{}/{}",
                    cookie.domain,
                    cookie.path.trim_start_matches('/')
                ),
                set_cookie: cookie.raw.clone(),
                existing: Some((
                    cookie.domain.clone(),
                    cookie.path.clone(),
                    cookie.name.clone(),
                )),
                ..Self::default()
            },
            None => Self {
                origin: fallback_origin,
                ..Self::default()
            },
        }
    }
}

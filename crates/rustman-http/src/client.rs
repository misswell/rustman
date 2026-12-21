use reqwest::redirect::Policy;
use reqwest::tls::Version;
use reqwest::{Client, ClientBuilder, NoProxy, Proxy};

pub(crate) const USER_AGENT: &str = concat!("rustman/", env!("CARGO_PKG_VERSION"));

/// Hosts never sent through a proxy, whatever the environment says: a
/// proxy can't reach the user's own machine, and browsers bypass it too.
const LOOPBACK: &str = "localhost,127.0.0.0/8,::1";

/// Connection-level TLS behaviour, for endpoints a browser or curl reaches but
/// a default rustls client does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TlsOptions {
    /// Accept self-signed, untrusted or mismatched certificates, like `curl -k`.
    pub accept_invalid_certs: bool,
    /// Offer only HTTP/1.1 in ALPN. Some servers and middleboxes reset the
    /// connection when offered `h2`, and unlike a browser a plain client
    /// doesn't retry without it.
    pub http1_only: bool,
    pub pin: TlsPin,
}

/// The TLS version the handshake is restricted to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TlsPin {
    #[default]
    Any,
    /// For servers that break on 1.3.
    Tls12,
    /// For servers that require it.
    Tls13,
}

/// A client with cookie storage and the given TLS behaviour, or why reqwest
/// rejected the combination.
///
/// TLS settings live on the client because it owns the connection pool, so
/// changing them means building a new one.
pub fn try_build_client(options: TlsOptions) -> Result<Client, String> {
    ordinary_client_builder(options)
        .cookie_store(true)
        .build()
        .map_err(|e| e.to_string())
}

fn ordinary_client_builder(options: TlsOptions) -> ClientBuilder {
    env_proxies()
        .into_iter()
        .fold(client_builder(options), ClientBuilder::proxy)
}

pub(crate) fn client_builder(options: TlsOptions) -> ClientBuilder {
    // Bodies are decoded in `response::read`, behind the size cap.
    // Redirects are followed in `transport`, which strips what they mustn't
    // carry to another host.
    let mut builder = Client::builder()
        .redirect(Policy::none())
        .user_agent(USER_AGENT)
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd();
    if options.accept_invalid_certs {
        builder = builder
            .tls_danger_accept_invalid_certs(true)
            .tls_danger_accept_invalid_hostnames(true);
    }
    if options.http1_only {
        builder = builder.http1_only();
    }
    let pinned = match options.pin {
        TlsPin::Any => None,
        TlsPin::Tls12 => Some(Version::TLS_1_2),
        TlsPin::Tls13 => Some(Version::TLS_1_3),
    };
    if let Some(version) = pinned {
        builder = builder.min_tls_version(version).max_tls_version(version);
    }
    builder
}

/// The proxies `HTTP_PROXY`, `HTTPS_PROXY` and `ALL_PROXY` (or their
/// lower-case forms) name, read as reqwest reads them, but never used for
/// [`LOOPBACK`] hosts or those `NO_PROXY` lists. The first that applies to
/// a URL wins, so a scheme's own proxy goes before `ALL_PROXY`.
fn env_proxies() -> Vec<Proxy> {
    let bypass = match first_env(&["NO_PROXY", "no_proxy"]) {
        Some(listed) => format!("{LOOPBACK},{listed}"),
        None => LOOPBACK.to_owned(),
    };
    let proxies = [
        first_env(&["HTTP_PROXY", "http_proxy"]).and_then(|url| Proxy::http(url).ok()),
        first_env(&["HTTPS_PROXY", "https_proxy"]).and_then(|url| Proxy::https(url).ok()),
        first_env(&["ALL_PROXY", "all_proxy"]).and_then(|url| Proxy::all(url).ok()),
    ];
    proxies
        .into_iter()
        .flatten()
        .map(|proxy| proxy.no_proxy(NoProxy::from_string(&bypass)))
        .collect()
}

fn first_env(names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| std::env::var(name).ok())
}

/// Reject invalid settings so the caller can correct the TLS policy.
pub fn build_client_with(options: TlsOptions) -> Result<Client, String> {
    try_build_client(options)
}

pub(crate) fn build_with_shared_cookies(
    options: TlsOptions,
    cookies: &crate::SharedCookieJar,
) -> Result<Client, String> {
    let provider = crate::StrictCookieProvider::new(cookies.clone());
    ordinary_client_builder(options)
        .cookie_provider(std::sync::Arc::new(provider))
        .build()
        .map_err(|e| e.to_string())
}

/// A matching client that never uses a proxy. Loopback requests use this so
/// neither env proxies nor macOS/Windows system proxies can send them to a
/// proxy that can't reach the user's own machine.
pub(crate) fn build_direct_with_shared_cookies(
    options: TlsOptions,
    cookies: &crate::SharedCookieJar,
) -> Result<Client, String> {
    let provider = crate::StrictCookieProvider::new(cookies.clone());
    client_builder(options)
        .no_proxy()
        .cookie_provider(std::sync::Arc::new(provider))
        .build()
        .map_err(|e| e.to_string())
}

/// Whether a URL targets the local machine and must bypass proxies.
pub(crate) fn is_loopback(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    let lower = host.to_ascii_lowercase();
    lower == "localhost"
        || lower.ends_with(".localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_option_combination_builds_without_falling_back() {
        for accept_invalid_certs in [false, true] {
            for http1_only in [false, true] {
                for pin in [TlsPin::Any, TlsPin::Tls12, TlsPin::Tls13] {
                    let options = TlsOptions {
                        accept_invalid_certs,
                        http1_only,
                        pin,
                    };
                    assert!(try_build_client(options).is_ok(), "{options:?}");
                }
            }
        }
    }

    #[test]
    fn loopback_hosts_are_recognized() {
        for url in [
            "http://localhost:8086/x",
            "http://LOCALHOST./x",
            "http://api.localhost/x",
            "http://127.0.0.1/x",
            "http://127.5.5.5/x",
            "http://[::1]/x",
        ] {
            assert!(is_loopback(&reqwest::Url::parse(url).unwrap()), "{url}");
        }
        for url in [
            "http://example.com/x",
            "http://localhost.evil.test/x",
            "http://127.0.0.1.evil.test/x",
            "http://10.0.0.1/x",
            "http://192.168.1.1/x",
        ] {
            assert!(!is_loopback(&reqwest::Url::parse(url).unwrap()), "{url}");
        }
    }

    #[test]
    fn default_options_are_all_off() {
        assert_eq!(
            TlsOptions::default(),
            TlsOptions {
                accept_invalid_certs: false,
                http1_only: false,
                pin: TlsPin::Any,
            }
        );
    }
}

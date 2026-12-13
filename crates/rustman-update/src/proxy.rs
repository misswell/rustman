//! Leave system and environment proxy selection to reqwest unless the
//! user explicitly configured an updater proxy. Never probe local services.

use reqwest::{NoProxy, Proxy, Url};

use crate::error::UpdateError;

const PROXY_VAR: &str = "RUSTMANX_UPDATE_PROXY";

pub(crate) fn configured() -> Result<Option<Proxy>, UpdateError> {
    match std::env::var(PROXY_VAR) {
        Ok(value) => parse(&value),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(UpdateError::InvalidProxy),
    }
}

fn parse(value: &str) -> Result<Option<Proxy>, UpdateError> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }

    // Don't silently bypass a broken explicit proxy or echo its credentials.
    let url = Url::parse(value).map_err(|_| UpdateError::InvalidProxy)?;
    if !matches!(
        url.scheme(),
        "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
    ) || url.host_str().is_none()
        || !matches!(url.path(), "" | "/")
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(UpdateError::InvalidProxy);
    }
    let proxy = Proxy::all(value).map_err(|_| UpdateError::InvalidProxy)?;
    Ok(Some(proxy.no_proxy(NoProxy::from_env())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_proxy_urls_override_system_selection() {
        assert!(parse("  ").unwrap().is_none());
        for good in [
            "https://proxy.example:8443",
            "socks5h://127.0.0.1:10808",
            "  http://user:pw@127.0.0.1:7890  ",
        ] {
            assert!(parse(good).unwrap().is_some(), "{good}");
        }
        for bad in [
            "127.0.0.1:7890",
            "http://",
            "file:///tmp/proxy",
            "https://user:secret@proxy.example/path",
        ] {
            assert!(matches!(parse(bad), Err(UpdateError::InvalidProxy)));
        }
    }
}

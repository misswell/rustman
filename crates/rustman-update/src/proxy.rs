//! Finding a local proxy for update traffic.
//!
//! GUI builds launched from Finder or the Dock don't inherit the shell's
//! `HTTPS_PROXY`, and a proxy app whose "system proxy" switch is off still
//! leaves GitHub slow. So: an explicit override, then the usual environment
//! variables, then a short probe of the ports local proxy apps commonly
//! listen on. A probe only counts when the service actually behaves as an
//! HTTP CONNECT or SOCKS5 proxy, so an unrelated local server is never used.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use reqwest::Url;

/// Overrides everything else, for a proxy the user starts on another port.
pub(crate) const PROXY_VAR: &str = "RUSTMANX_UPDATE_PROXY";

const ENV_VARS: &[&str] = &[
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "HTTP_PROXY",
    "http_proxy",
];

/// HTTP proxies, in the order common proxy apps start them: Clash, Clash
/// Verge, ShadowsocksX-NG, v2rayN, Surge, Charles/Fiddler, generic.
const HTTP_PORTS: &[u16] = &[7890, 7897, 1087, 10809, 6152, 8888, 8080];

/// SOCKS5-only ports: Clash's SOCKS port, Shadowsocks, v2rayN.
const SOCKS_PORTS: &[u16] = &[7891, 1080, 10808];

const CONNECT_TIMEOUT: Duration = Duration::from_millis(150);
const PROBE_TIMEOUT: Duration = Duration::from_millis(600);

pub(crate) fn detect() -> Option<String> {
    if let Ok(value) = std::env::var(PROXY_VAR)
        && let Some(proxy) = usable(&value)
    {
        return Some(proxy);
    }
    for key in ENV_VARS {
        if let Ok(value) = std::env::var(key)
            && let Some(proxy) = usable(&value)
        {
            return Some(proxy);
        }
    }
    probe()
}

/// A proxy URL reqwest can dial, or `None`. Rejects entries such as
/// `NO_PROXY` values or a shell's placeholder text that aren't URLs.
fn usable(value: &str) -> Option<String> {
    let value = value.trim();
    let parsed = Url::parse(value).ok()?;
    if !matches!(
        parsed.scheme(),
        "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
    ) {
        return None;
    }
    parsed.host_str()?;
    Some(value.to_owned())
}

fn probe() -> Option<String> {
    for &port in HTTP_PORTS {
        if http_connect_ok(port) {
            return Some(format!("http://127.0.0.1:{port}"));
        }
    }
    for &port in SOCKS_PORTS {
        if socks5_ok(port) {
            return Some(format!("socks5h://127.0.0.1:{port}"));
        }
    }
    None
}

fn connect(port: u16) -> Option<TcpStream> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).ok()?;
    stream.set_read_timeout(Some(PROBE_TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(PROBE_TIMEOUT)).ok()?;
    Some(stream)
}

fn http_connect_ok(port: u16) -> bool {
    let Some(mut stream) = connect(port) else {
        return false;
    };
    if stream
        .write_all(b"CONNECT github.com:443 HTTP/1.1\r\nHost: github.com:443\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut line = [0u8; 64];
    let Ok(n) = stream.read(&mut line) else {
        return false;
    };
    let Ok(head) = std::str::from_utf8(&line[..n]) else {
        return false;
    };
    head.starts_with("HTTP/1.0 200") || head.starts_with("HTTP/1.1 200")
}

fn socks5_ok(port: u16) -> bool {
    let Some(mut stream) = connect(port) else {
        return false;
    };
    if stream.write_all(&[0x05, 0x01, 0x00]).is_err() {
        return false;
    }
    let mut reply = [0u8; 2];
    stream.read_exact(&mut reply).is_ok() && reply == [0x05, 0x00]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn only_proxy_urls_are_usable() {
        for good in [
            "http://127.0.0.1:7890",
            "https://proxy.example:8443",
            "socks5://127.0.0.1:1080",
            "socks5h://127.0.0.1:10808",
            "  http://user:pw@127.0.0.1:7890  ",
        ] {
            assert_eq!(usable(good).as_deref(), Some(good.trim()), "{good}");
        }
        for bad in ["", "127.0.0.1:7890", "localhost", "http://", "github.com"] {
            assert!(usable(bad).is_none(), "{bad}");
        }
    }

    fn listener() -> (TcpListener, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        (listener, port)
    }

    #[test]
    fn an_http_proxy_must_answer_connect_with_200() {
        let (server, port) = listener();
        thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut request = [0u8; 256];
            let _ = stream.read(&mut request);
            stream
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .unwrap();
        });
        assert!(http_connect_ok(port));

        let (server, port) = listener();
        thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut request = [0u8; 256];
            let _ = stream.read(&mut request);
            stream
                .write_all(b"HTTP/1.1 405 Method Not Allowed\r\n\r\n")
                .unwrap();
        });
        assert!(!http_connect_ok(port));
    }

    #[test]
    fn a_socks_proxy_must_accept_the_no_auth_greeting() {
        let (server, port) = listener();
        thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut greeting = [0u8; 3];
            stream.read_exact(&mut greeting).unwrap();
            stream.write_all(&[0x05, 0x00]).unwrap();
        });
        assert!(socks5_ok(port));

        let (server, port) = listener();
        thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut greeting = [0u8; 3];
            stream.read_exact(&mut greeting).unwrap();
            stream.write_all(&[0x05, 0xff]).unwrap();
        });
        assert!(!socks5_ok(port));
    }
}

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use subtle::ConstantTimeEq as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, timeout};
use tokio_util::sync::CancellationToken;
use url::{Url, form_urlencoded};

use super::{OAuthError, OAuthRejection, bounded, loopback_ip, plain_authority};

// Browsers may send unrelated requests to the port. Bound their headers and
// give each connection a short deadline so it cannot hold up the whole flow.
const HEADER_LIMIT: usize = 16 * 1024;
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(2);
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const END_OF_HEADERS: &[u8] = b"\r\n\r\n";

pub(super) struct Callback {
    listener: TcpListener,
    expected_host: String,
    default_port: bool,
    redirect_uri: String,
    path: String,
    query: HashMap<String, String>,
    state: String,
    deadline: Instant,
}

impl Callback {
    pub(super) async fn bind(redirect_uri: &str, state: String) -> Result<Self, OAuthError> {
        let mut uri = Url::parse(redirect_uri).map_err(|_| OAuthError::InvalidRedirectUri)?;
        let ip = loopback_ip(&uri).ok_or(OAuthError::InvalidRedirectUri)?;
        if uri.scheme() != "http" || !plain_authority(&uri) {
            return Err(OAuthError::InvalidRedirectUri);
        }
        let port = uri
            .port_or_known_default()
            .ok_or(OAuthError::InvalidRedirectUri)?;
        let mut query = HashMap::new();
        for (key, value) in uri.query_pairs() {
            if matches!(key.as_ref(), "" | "code" | "state" | "error")
                || query.insert(key.into_owned(), value.into_owned()).is_some()
            {
                return Err(OAuthError::InvalidRedirectUri);
            }
        }
        let listener = TcpListener::bind(SocketAddr::new(ip, port))
            .await
            .map_err(|_| OAuthError::CallbackBindFailed)?;
        let address = listener.local_addr().map_err(|_| OAuthError::CallbackIo)?;
        let redirect_uri = if port == 0 {
            uri.set_port(Some(address.port()))
                .map_err(|()| OAuthError::InvalidRedirectUri)?;
            uri.to_string()
        } else {
            // Preserve the spelling registered with the provider, including an explicit :80.
            redirect_uri.to_owned()
        };
        Ok(Self {
            listener,
            expected_host: address.to_string(),
            default_port: address.port() == 80,
            redirect_uri,
            path: uri.path().to_owned(),
            query,
            state,
            deadline: Instant::now() + CALLBACK_TIMEOUT,
        })
    }

    pub(super) fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    pub(super) fn state(&self) -> &str {
        &self.state
    }

    pub(super) async fn receive(self, cancel: &CancellationToken) -> Result<String, OAuthError> {
        bounded(
            self.deadline,
            OAuthError::CallbackTimeout,
            cancel,
            self.accept(),
        )
        .await
    }

    async fn accept(&self) -> Result<String, OAuthError> {
        loop {
            let (mut stream, _) = self
                .listener
                .accept()
                .await
                .map_err(|_| OAuthError::CallbackIo)?;
            let result = timeout(CONNECTION_TIMEOUT, self.read(&mut stream))
                .await
                .ok()
                .flatten();
            let (status, message) = if result.is_some() {
                (
                    "200 OK",
                    "Rustman received the authorization response. You can close this tab.\n",
                )
            } else {
                ("400 Bad Request", "Invalid authorization callback.\n")
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\n\
                 Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
                 X-Content-Type-Options: nosniff\r\nConnection: close\r\n\
                 Content-Length: {}\r\n\r\n{message}",
                message.len()
            );
            // A closed browser connection must not discard a valid callback.
            let _ = timeout(CONNECTION_TIMEOUT, stream.write_all(response.as_bytes())).await;
            if let Some(result) = result {
                return result;
            }
        }
    }

    async fn read(&self, stream: &mut TcpStream) -> Option<Result<String, OAuthError>> {
        let mut buffer = vec![0; HEADER_LIMIT];
        let mut filled = 0;
        loop {
            let read = stream.read(buffer.get_mut(filled..)?).await.ok()?;
            if read == 0 {
                return None;
            }
            let previous = filled;
            filled += read;
            if buffer
                .get(previous.saturating_sub(END_OF_HEADERS.len() - 1)..filled)?
                .windows(END_OF_HEADERS.len())
                .any(|bytes| bytes == END_OF_HEADERS)
            {
                return self.parse_request(buffer.get(..filled)?);
            }
        }
    }

    fn parse_request(&self, bytes: &[u8]) -> Option<Result<String, OAuthError>> {
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut request = httparse::Request::new(&mut headers);
        if !request.parse(bytes).ok()?.is_complete() || request.method != Some("GET") {
            return None;
        }
        let mut hosts = request
            .headers
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case("host"));
        let host = std::str::from_utf8(hosts.next()?.value).ok()?;
        let host_matches = if self.default_port {
            self.expected_host.strip_suffix(":80") == Some(host) || host == self.expected_host
        } else {
            host == self.expected_host
        };
        if !host_matches || hosts.next().is_some() {
            return None;
        }
        self.parse_target(request.path?)
    }

    fn parse_target(&self, target: &str) -> Option<Result<String, OAuthError>> {
        let (path, query) = target.split_once('?')?;
        if path != self.path || query.contains('#') {
            return None;
        }
        let mut params = HashMap::new();
        for (key, value) in form_urlencoded::parse(query.as_bytes()) {
            // Ignore extension fields, while requiring each field we use to occur once.
            if (matches!(key.as_ref(), "code" | "state" | "error")
                || self.query.contains_key(key.as_ref()))
                && params.insert(key, value).is_some()
            {
                return None;
            }
        }
        for (key, value) in &self.query {
            if params.get(key.as_str())?.as_ref() != value {
                return None;
            }
        }
        let state = params.get("state")?;
        if !bool::from(state.as_bytes().ct_eq(self.state.as_bytes())) {
            return None;
        }
        match (params.remove("code"), params.get("error")) {
            (Some(code), None) if super::token::visible_ascii(&code) => Some(Ok(code.into_owned())),
            (None, Some(error)) if !error.is_empty() => Some(Err(
                OAuthError::AuthorizationRejected(OAuthRejection::from_code(error)),
            )),
            _ => None,
        }
    }
}

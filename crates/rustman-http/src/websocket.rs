//! WebSocket connections: frames in as [`WsEvent`]s, text out via [`WsHandle`].

use std::time::Duration;

use base64::{Engine as _, engine::general_purpose};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use reqwest::Url;
use reqwest::header::{CONNECTION, HeaderMap, HeaderName, HeaderValue, UPGRADE};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::{
    Error as WsError, Message as WsMessage, handshake::derive_accept_key,
};

use crate::client::{TlsOptions, try_build_client};

const EVENT_BUFFER: usize = 256;
const OUTGOING_BUFFER: usize = 64;
/// Text a received frame keeps in the event sent to the UI. The UI shows no
/// more than this, so a fast server can't pile megabytes of frames up in the
/// event channel.
const TEXT_PREVIEW_BYTES: usize = 4 * 1024;
/// Leading bytes a binary frame keeps for the UI's hex preview.
const BINARY_PREVIEW_BYTES: usize = 16;

/// Something that happened on an open socket.
#[derive(Debug, Clone)]
pub enum WsEvent {
    Connected,
    /// A text frame, cut to [`TEXT_PREVIEW_BYTES`] when `truncated` is true.
    Text {
        text: String,
        truncated: bool,
    },
    /// A binary frame: its full length and the leading bytes for the preview.
    Binary {
        len: usize,
        head: Vec<u8>,
    },
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Closed {
        code: Option<u16>,
        reason: String,
    },
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsCommand {
    Text(String),
    Binary(Vec<u8>),
    Ping(Option<Vec<u8>>),
}

#[derive(Debug, Clone)]
pub struct WsRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

/// The sending half of an open socket. Dropping it closes the socket.
pub struct WsHandle {
    sender: mpsc::Sender<WsCommand>,
}

impl WsHandle {
    /// Queues a text frame. After the socket closes this is a no-op.
    pub async fn send_text(&self, msg: String) {
        let _ = self.sender.send(WsCommand::Text(msg)).await;
    }

    pub async fn send_binary(&self, data: Vec<u8>) {
        let _ = self.sender.send(WsCommand::Binary(data)).await;
    }

    pub async fn ping(&self, payload: Option<Vec<u8>>) {
        let _ = self.sender.send(WsCommand::Ping(payload)).await;
    }
}

/// Opens a socket to `url`, returning its sender and its event stream. Uses
/// the same TLS settings, environment proxies and timeout as HTTP requests;
/// WebSocket always runs over HTTP/1.1 for the upgrade handshake.
pub async fn connect(
    url: String,
    tls: TlsOptions,
    timeout: Duration,
) -> Result<(WsHandle, mpsc::Receiver<WsEvent>), String> {
    connect_with(
        WsRequest {
            url,
            headers: Vec::new(),
        },
        tls,
        timeout,
    )
    .await
}

/// Opens a socket with headers carried into the HTTP Upgrade request.
pub async fn connect_with(
    request: WsRequest,
    tls: TlsOptions,
    timeout: Duration,
) -> Result<(WsHandle, mpsc::Receiver<WsEvent>), String> {
    ensure_crypto_provider();

    let (http_url, key, headers) = handshake_request(&request)?;
    let ws_tls = TlsOptions {
        http1_only: true,
        ..tls
    };
    let client = tokio::task::spawn_blocking(move || try_build_client(ws_tls))
        .await
        .map_err(|e| format!("Couldn't set up the WebSocket client: {e}"))?
        .map_err(|e| format!("Couldn't set up the WebSocket client: {e}"))?;
    let upgraded = match tokio::time::timeout(timeout, async {
        let response = client
            .get(http_url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| format!("Couldn't connect: {}", reqwest_error(e)))?;
        check_handshake(&response, &key)?;
        response
            .upgrade()
            .await
            .map_err(|e| format!("Couldn't take over the connection: {}", reqwest_error(e)))
    })
    .await
    {
        Ok(result) => result?,
        Err(_) => {
            return Err(format!(
                "Timed out after {:.1}s connecting",
                timeout.as_secs_f32()
            ));
        }
    };

    let stream = WebSocketStream::from_raw_socket(upgraded, Role::Client, None).await;
    let (write, read) = stream.split();
    let (events, event_rx) = mpsc::channel(EVENT_BUFFER);
    let (sender, outgoing) = mpsc::channel::<WsCommand>(OUTGOING_BUFFER);

    let reader = tokio::spawn(forward_frames(read, events.clone()));
    tokio::spawn(send_frames(write, outgoing, events, reader));

    Ok((WsHandle { sender }, event_rx))
}

/// The HTTP URL for the upgrade request, the random key the server must echo
/// back, and the upgrade headers including any the caller supplied.
fn handshake_request(request: &WsRequest) -> Result<(Url, String, HeaderMap), String> {
    let mut http_url = Url::parse(&request.url)
        .map_err(|error| format!("WebSocket URL or handshake request is invalid: {error}"))?;
    match http_url.scheme() {
        "ws" => {
            http_url
                .set_scheme("http")
                .map_err(|()| "invalid WebSocket URL".to_owned())?;
        }
        "wss" => {
            http_url
                .set_scheme("https")
                .map_err(|()| "invalid WebSocket URL".to_owned())?;
        }
        scheme => {
            return Err(format!(
                "WebSocket URLs must start with ws:// or wss://, not {scheme}://"
            ));
        }
    }
    http_url.set_fragment(None);
    let key = general_purpose::STANDARD.encode(uuid::Uuid::new_v4().as_bytes());
    let mut headers = handshake_headers(&key)?;
    for (name, value) in &request.headers {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|error| format!("WebSocket header name is invalid: {error}"))?;
        if matches!(
            name.as_str(),
            "host" | "connection" | "upgrade" | "sec-websocket-key" | "sec-websocket-version"
        ) {
            return Err(format!(
                "WebSocket handshake header {} is managed by the transport",
                name.as_str()
            ));
        }
        let value = HeaderValue::from_str(value)
            .map_err(|error| format!("WebSocket header {} is invalid: {error}", name.as_str()))?;
        headers.append(name, value);
    }
    Ok((http_url, key, headers))
}

fn handshake_headers(key: &str) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(
        HeaderName::from_static("sec-websocket-version"),
        HeaderValue::from_static("13"),
    );
    headers.insert(
        HeaderName::from_static("sec-websocket-key"),
        HeaderValue::from_str(key).map_err(|e| format!("Invalid WebSocket key: {e}"))?,
    );
    Ok(headers)
}

/// Checks the 101 response the way RFC 6455 asks a client to before taking
/// over the connection.
fn check_handshake(response: &reqwest::Response, key: &str) -> Result<(), String> {
    if response.status() != reqwest::StatusCode::SWITCHING_PROTOCOLS {
        return Err(format!(
            "Server answered {} instead of 101 Switching Protocols",
            response.status()
        ));
    }
    let headers = response.headers();
    let upgrade_ok = headers
        .get("upgrade")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
    if !upgrade_ok {
        return Err("Server's handshake has no `Upgrade: websocket` header".to_owned());
    }
    let connection_ok = headers
        .get_all("connection")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| {
            value
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
        });
    if !connection_ok {
        return Err("Server's handshake has no `Connection: Upgrade` header".to_owned());
    }
    let expected = derive_accept_key(key.as_bytes());
    let accept_ok = headers
        .get("sec-websocket-accept")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == expected);
    if !accept_ok {
        return Err("Server's handshake answered with the wrong Sec-WebSocket-Accept".to_owned());
    }
    if headers.contains_key("sec-websocket-extensions") {
        return Err("Server sent a WebSocket extension that wasn't requested".to_owned());
    }
    if headers.contains_key("sec-websocket-protocol") {
        return Err("Server sent a WebSocket subprotocol that wasn't requested".to_owned());
    }
    Ok(())
}

/// Keeps request URLs out of errors. The URL can carry query-string secrets,
/// while the underlying failure is the part the user can act on.
fn reqwest_error(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}

/// Sends the queued commands until the handle is dropped, then closes the
/// socket with a Close frame and stops reading it, so the connection doesn't
/// linger until the server next speaks.
async fn send_frames(
    mut write: impl Sink<WsMessage, Error = WsError> + Unpin,
    mut outgoing: mpsc::Receiver<WsCommand>,
    events: mpsc::Sender<WsEvent>,
    reader: JoinHandle<()>,
) {
    while let Some(command) = outgoing.recv().await {
        let frame = match command {
            WsCommand::Text(text) => WsMessage::Text(text.into()),
            WsCommand::Binary(data) => WsMessage::Binary(data.into()),
            WsCommand::Ping(payload) => WsMessage::Ping(payload.unwrap_or_default().into()),
        };
        if let Err(error) = write.send(frame).await {
            let _ = events
                .send(WsEvent::Error(format!(
                    "WebSocket send failed: {}",
                    ws_error(error)
                )))
                .await;
            report_closed(&events, None).await;
            reader.abort();
            return;
        }
    }
    // A socket the server already dropped has nothing left to close.
    let _ = write.close().await;
    reader.abort();
}

/// Turns incoming frames into events until the socket closes or the
/// listener goes away.
async fn forward_frames(
    mut read: impl Stream<Item = Result<WsMessage, WsError>> + Unpin,
    events: mpsc::Sender<WsEvent>,
) {
    if events.send(WsEvent::Connected).await.is_err() {
        return;
    }
    while let Some(frame) = read.next().await {
        let event = match frame {
            Ok(WsMessage::Text(text)) => {
                let raw = text.as_str();
                if raw.len() <= TEXT_PREVIEW_BYTES {
                    WsEvent::Text {
                        text: raw.to_owned(),
                        truncated: false,
                    }
                } else {
                    WsEvent::Text {
                        text: rustman_core::text::head_capped(raw, TEXT_PREVIEW_BYTES).to_owned(),
                        truncated: true,
                    }
                }
            }
            Ok(WsMessage::Binary(data)) => WsEvent::Binary {
                len: data.len(),
                head: data[..data.len().min(BINARY_PREVIEW_BYTES)].to_vec(),
            },
            Ok(WsMessage::Ping(data)) => WsEvent::Ping(data.to_vec()),
            Ok(WsMessage::Pong(data)) => WsEvent::Pong(data.to_vec()),
            Ok(WsMessage::Close(frame)) => {
                report_closed(&events, frame).await;
                return;
            }
            Err(error) => {
                let _ = events
                    .send(WsEvent::Error(format!(
                        "WebSocket receive failed: {}",
                        ws_error(error)
                    )))
                    .await;
                break;
            }
            Ok(WsMessage::Frame(_)) => continue,
        };
        if events.send(event).await.is_err() {
            return;
        }
    }
    report_closed(&events, None).await;
}

/// Keeps request URLs out of errors. The URL can carry query-string secrets,
/// while the underlying I/O cause is the part the user can act on.
fn ws_error(error: WsError) -> String {
    match error {
        WsError::Url(_) => "the WebSocket URL is invalid".to_owned(),
        WsError::Http(response) => format!(
            "the server rejected the handshake with HTTP {}",
            response.status()
        ),
        WsError::HttpFormat(_) => {
            "the server sent an invalid WebSocket handshake response".to_owned()
        }
        WsError::Protocol(error) => format!("WebSocket protocol error: {error}"),
        WsError::Io(error) => format!("network error: {}", deepest_io_cause(&error)),
        WsError::Tls(error) => format!("TLS error: {error}"),
        WsError::WriteBufferFull(_) => "the WebSocket send buffer is full".to_owned(),
        WsError::Capacity(error) => format!("WebSocket frame exceeds a size limit: {error}"),
        other => other.to_string(),
    }
}

fn deepest_io_cause(error: &std::io::Error) -> String {
    let mut current = error;
    while let Some(next) = current
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<std::io::Error>())
    {
        current = next;
    }
    current.to_string()
}

/// A listener that already hung up has nothing left to be told.
async fn report_closed(events: &mpsc::Sender<WsEvent>, frame: Option<CloseFrame>) {
    let (code, reason) = frame.map_or((None, String::new()), |frame| {
        (Some(frame.code.into()), frame.reason.to_string())
    });
    let _ = events.send(WsEvent::Closed { code, reason }).await;
}

/// rustls needs a process-wide crypto provider before the first handshake.
/// aws-lc is the only one linked in; installing fails only when one is
/// already in place, which is just as good.
fn ensure_crypto_provider() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

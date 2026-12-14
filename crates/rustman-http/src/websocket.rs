//! WebSocket connections: frames in as [`WsEvent`]s, text out via [`WsHandle`].

use futures_util::{Sink, SinkExt, Stream, StreamExt};
use http::header::{HeaderName, HeaderValue};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::{Error as WsError, Message as WsMessage};

const EVENT_BUFFER: usize = 256;
const OUTGOING_BUFFER: usize = 64;

/// Something that happened on an open socket.
#[derive(Debug, Clone)]
pub enum WsEvent {
    Connected,
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Closed { code: Option<u16>, reason: String },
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

/// Opens a socket to `url`, returning its sender and its event stream.
pub async fn connect(url: String) -> Result<(WsHandle, mpsc::Receiver<WsEvent>), String> {
    connect_with(WsRequest {
        url,
        headers: Vec::new(),
    })
    .await
}

/// Opens a socket with headers carried into the HTTP Upgrade request.
pub async fn connect_with(
    request: WsRequest,
) -> Result<(WsHandle, mpsc::Receiver<WsEvent>), String> {
    ensure_crypto_provider();

    let client_request = websocket_request(&request)?;
    let (stream, _) = connect_async(client_request).await.map_err(ws_error)?;
    let (write, read) = stream.split();
    let (events, event_rx) = mpsc::channel(EVENT_BUFFER);
    let (sender, outgoing) = mpsc::channel::<WsCommand>(OUTGOING_BUFFER);

    let reader = tokio::spawn(forward_frames(read, events.clone()));
    tokio::spawn(send_frames(write, outgoing, events, reader));

    Ok((WsHandle { sender }, event_rx))
}

fn websocket_request(request: &WsRequest) -> Result<http::Request<()>, String> {
    let mut client = request
        .url
        .clone()
        .into_client_request()
        .map_err(|error| format!("WebSocket URL or handshake request is invalid: {error}"))?;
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
        client.headers_mut().append(name, value);
    }
    Ok(client)
}

/// Sends the queued text until the handle is dropped, then closes the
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
            Ok(WsMessage::Text(text)) => Some(WsEvent::Text(text.as_str().to_owned())),
            Ok(WsMessage::Binary(data)) => Some(WsEvent::Binary(data.to_vec())),
            Ok(WsMessage::Ping(data)) => Some(WsEvent::Ping(data.to_vec())),
            Ok(WsMessage::Pong(data)) => Some(WsEvent::Pong(data.to_vec())),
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
            Ok(WsMessage::Frame(_)) => None,
        };
        if let Some(event) = event
            && events.send(event).await.is_err()
        {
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

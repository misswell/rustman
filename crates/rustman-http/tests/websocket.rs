//! WebSocket sessions against a local server.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rustman_http::websocket::{WsEvent, WsRequest, connect, connect_with};
use tokio::net::TcpListener;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::{accept_async, accept_hdr_async};

const PATIENCE: Duration = Duration::from_secs(10);

async fn server() -> (String, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    (url, listener)
}

#[tokio::test]
async fn binary_frames_arrive_with_their_bytes() {
    let (url, listener) = server().await;
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        socket
            .send(Message::Binary(vec![0, 159, 146, 150].into()))
            .await
            .unwrap();
        socket.send(Message::Text("after".into())).await.unwrap();
        socket
    });

    let (_handle, mut events) = connect(url).await.unwrap();

    let mut received = Vec::new();
    while received.len() < 3 {
        received.push(timeout(PATIENCE, events.recv()).await.unwrap().unwrap());
    }
    assert!(matches!(received[0], WsEvent::Connected));
    assert!(matches!(&received[1], WsEvent::Binary(data) if data == &[0, 159, 146, 150]));
    assert!(matches!(&received[2], WsEvent::Text(text) if text == "after"));
    drop(server.await.unwrap());
}

#[tokio::test]
async fn text_binary_and_ping_commands_reach_the_server() {
    let (url, listener) = server().await;
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        #[allow(clippy::result_large_err)]
        let mut socket = accept_hdr_async(stream, |request: &Request, response: Response| {
            assert_eq!(
                request
                    .headers()
                    .get("x-trace")
                    .and_then(|value| value.to_str().ok()),
                Some("abc")
            );
            assert_eq!(
                request
                    .headers()
                    .get("authorization")
                    .and_then(|value| value.to_str().ok()),
                Some("Bearer secret")
            );
            Ok(response)
        })
        .await
        .unwrap();
        let text = timeout(PATIENCE, socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let binary = timeout(PATIENCE, socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let ping = timeout(PATIENCE, socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        socket
            .send(Message::Ping(b"server-ping".to_vec().into()))
            .await
            .unwrap();
        socket
            .send(Message::Close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "finished".into(),
            })))
            .await
            .unwrap();
        (text, binary, ping)
    });

    let (handle, mut events) = connect_with(WsRequest {
        url,
        headers: vec![
            ("X-Trace".to_owned(), "abc".to_owned()),
            ("Authorization".to_owned(), "Bearer secret".to_owned()),
        ],
    })
    .await
    .unwrap();
    handle.send_text("hello".to_owned()).await;
    handle.send_binary(vec![0, 255]).await;
    handle.ping(Some(b"client-ping".to_vec())).await;

    let mut seen_ping = false;
    let mut closed = None;
    while closed.is_none() {
        match timeout(PATIENCE, events.recv()).await.unwrap().unwrap() {
            WsEvent::Ping(payload) => {
                assert_eq!(payload, b"server-ping");
                seen_ping = true;
            }
            WsEvent::Closed { code, reason } => closed = Some((code, reason)),
            WsEvent::Connected | WsEvent::Pong(_) => {}
            event => panic!("unexpected WebSocket event: {event:?}"),
        }
    }
    assert!(seen_ping);
    assert_eq!(closed, Some((Some(1000), "finished".to_owned())));

    let (text, binary, ping) = server.await.unwrap();
    assert_eq!(text, Message::Text("hello".into()));
    assert_eq!(binary, Message::Binary(vec![0, 255].into()));
    assert_eq!(ping, Message::Ping(b"client-ping".to_vec().into()));
}

#[tokio::test]
async fn managed_handshake_headers_are_rejected_before_connecting() {
    let error = connect_with(WsRequest {
        url: "ws://127.0.0.1:1/socket".to_owned(),
        headers: vec![("Sec-WebSocket-Key".to_owned(), "not-managed".to_owned())],
    })
    .await
    .err()
    .unwrap();
    assert_eq!(
        error,
        "WebSocket handshake header sec-websocket-key is managed by the transport"
    );
}

#[tokio::test]
async fn connection_errors_do_not_echo_the_url_or_query_secrets() {
    let error = connect_with(WsRequest {
        url: "ws://127.0.0.1:1/socket?access_token=do-not-print".to_owned(),
        headers: Vec::new(),
    })
    .await
    .err()
    .unwrap();
    assert!(!error.contains("do-not-print"), "{error}");
    assert!(!error.contains("127.0.0.1"), "{error}");
}

#[tokio::test]
async fn dropping_the_handle_sends_a_close_frame_and_ends_the_connection() {
    let (url, listener) = server().await;
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        let first = timeout(PATIENCE, socket.next()).await.unwrap();
        let after = timeout(PATIENCE, socket.next()).await.unwrap();
        (first, after)
    });

    let (handle, events) = connect(url).await.unwrap();
    drop((handle, events));

    let (first, after) = server.await.unwrap();
    assert!(matches!(first, Some(Ok(Message::Close(_)))), "{first:?}");
    assert!(
        !matches!(after, Some(Ok(Message::Text(_) | Message::Binary(_)))),
        "{after:?}"
    );
}

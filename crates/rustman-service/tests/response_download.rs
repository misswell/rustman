use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use rustman_core::domain::request::HttpMethod;
use rustman_service::{
    Origin, RawRequest, SendRequestOptions, Service, ServiceError, ServiceSettings,
};
use rustman_testkit::{TempDir, serve_once};
use tokio_util::sync::CancellationToken;

const PREVIEW_LIMIT: usize = 32;

fn service() -> Service {
    Service::in_memory(ServiceSettings {
        timeout: Duration::from_secs(5),
        ..ServiceSettings::default()
    })
    .unwrap()
}

fn request(url: String) -> RawRequest {
    RawRequest {
        url,
        ..RawRequest::default()
    }
}

fn assert_no_stage(dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let name = entry.unwrap().file_name();
        assert!(
            !name.to_string_lossy().starts_with(".rustman-download-"),
            "left behind download stage: {name:?}"
        );
    }
}

#[tokio::test]
async fn downloads_the_complete_body_with_a_bounded_preview_and_one_request() {
    let dir = TempDir::new("response-download");
    let path = dir.path().join("response.txt");
    let body = "0123456789abcdef".repeat(8192);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/download", listener.local_addr().unwrap());
    let served_body = body.clone();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut wire = Vec::new();
        let mut buf = [0; 4096];
        while !wire.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
            let n = stream.read(&mut buf).unwrap();
            assert!(n > 0);
            wire.extend_from_slice(&buf[..n]);
        }
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            served_body.len()
        );
        stream.write_all(headers.as_bytes()).unwrap();
        stream.write_all(served_body.as_bytes()).unwrap();
        drop(stream);

        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < deadline {
            match listener.accept() {
                Ok(_) => panic!("download sent a second HTTP request"),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("accept failed: {error}"),
            }
        }
        String::from_utf8(wire).unwrap()
    });

    let progress = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&progress);
    let outcome = service()
        .send_raw(
            RawRequest {
                method: HttpMethod::Post,
                ..request(url)
            },
            SendRequestOptions {
                body_limit: Some(PREVIEW_LIMIT),
                download: Some(rustman_http::ResponseDownload::new(
                    path.clone(),
                    move |p| {
                        recorded.lock().unwrap().push((p.received, p.total));
                    },
                )),
                ..SendRequestOptions::default()
            },
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();

    assert_eq!(outcome.response.status, 200, "{:?}", outcome.response.error);
    assert!(outcome.response.error.is_none());
    assert!(outcome.response.body_stored);
    assert_eq!(outcome.response.body_size, body.len());
    assert_eq!(outcome.response.body, &body[..PREVIEW_LIMIT]);
    assert_eq!(std::fs::read(&path).unwrap(), body.as_bytes());
    let events = progress.lock().unwrap();
    assert_eq!(events.last().map(|event| event.0), Some(body.len() as u64));
    assert!(events.windows(2).all(|pair| pair[0].0 <= pair[1].0));
    assert!(
        events
            .iter()
            .all(|event| event.1 == Some(body.len() as u64))
    );
    assert!(server.join().unwrap().starts_with("POST /download "));
    assert_no_stage(dir.path());
}

#[tokio::test]
async fn incomplete_body_preserves_existing_destination_and_removes_stage() {
    let dir = TempDir::new("response-download-incomplete");
    let path = dir.path().join("response.txt");
    std::fs::write(&path, b"original").unwrap();
    let (url, server) = serve_once(
        &b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\npartial"[..],
    );
    let outcome = service()
        .send_raw(
            request(url),
            SendRequestOptions {
                body_limit: Some(PREVIEW_LIMIT),
                download: Some(rustman_http::ResponseDownload::new(path.clone(), |_| {})),
                ..SendRequestOptions::default()
            },
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await;

    assert!(outcome.is_err() || outcome.unwrap().response.error.is_some());
    server.join().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"original");
    assert_no_stage(dir.path());
}

#[tokio::test]
async fn cancelling_on_progress_preserves_existing_destination_and_removes_stage() {
    let dir = TempDir::new("response-download-cancel");
    let path = dir.path().join("response.txt");
    std::fs::write(&path, b"original").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (release, wait) = mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut buf = [0; 4096];
        assert!(stream.read(&mut buf).unwrap() > 0);
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100000\r\nConnection: close\r\n\r\nfirst chunk").unwrap();
        stream.flush().unwrap();
        let _ = wait.recv_timeout(Duration::from_secs(10));
    });
    let cancel = CancellationToken::new();
    let cancel_on_progress = cancel.clone();
    let outcome = service()
        .send_raw(
            request(url),
            SendRequestOptions {
                body_limit: Some(PREVIEW_LIMIT),
                download: Some(rustman_http::ResponseDownload::new(
                    path.clone(),
                    move |p| {
                        if p.received > 0 {
                            cancel_on_progress.cancel();
                        }
                    },
                )),
                ..SendRequestOptions::default()
            },
            cancel,
            Origin::Mcp,
        )
        .await;
    let _ = release.send(());
    server.join().unwrap();

    assert!(
        matches!(outcome, Err(ServiceError::Cancelled)),
        "{outcome:?}"
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"original");
    assert_no_stage(dir.path());
}

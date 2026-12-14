use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use rustman_service::{
    RawRequest, SendRequestOptions, Service, ServiceSettings, StreamStartOptions,
};

fn settings() -> ServiceSettings {
    ServiceSettings {
        timeout: Duration::from_secs(5),
        ..ServiceSettings::default()
    }
}

fn stream_server() -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/events", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let started = Instant::now();
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if started.elapsed() > Duration::from_secs(3) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("accept stream fixture: {error}"),
            }
        };
        let mut first = [0_u8; 4096];
        let _ = stream.read(&mut first);
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        stream.write_all(b"id: 1\ndata: first\n\n").unwrap();
        stream.flush().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        stream
            .write_all(b"id: 2\nevent: token\ndata: second\n\n")
            .unwrap();
        stream.flush().unwrap();
    });
    (url, server)
}

#[tokio::test]
async fn sse_sessions_return_events_before_the_response_ends() {
    let service = Service::in_memory(settings()).unwrap();
    let (url, server) = stream_server();
    let stream = service
        .start_stream(
            RawRequest {
                method: rustman_core::domain::request::HttpMethod::Get,
                url,
                ..RawRequest::default()
            },
            SendRequestOptions::default(),
            StreamStartOptions {
                max_events: 16,
                ..StreamStartOptions::default()
            },
        )
        .unwrap();

    let started = Instant::now();
    let first = loop {
        let poll = service.poll_stream(&stream.id, 0, 10).unwrap();
        if !poll.events.is_empty() {
            break poll;
        }
        assert!(started.elapsed() < Duration::from_secs(3));
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(first.events.len(), 1);
    assert_eq!(first.events[0].event.data, "first", "{first:#?}");
    assert_eq!(first.events[0].event.id.as_deref(), Some("1"));
    assert!(matches!(first.status.as_str(), "running" | "completed"));

    let finished = loop {
        let poll = service
            .poll_stream(&stream.id, first.next_after, 10)
            .unwrap();
        if poll.status != "running" {
            break poll;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(finished.status, "completed");
    assert_eq!(finished.events.len(), 1);
    assert_eq!(finished.events[0].event.event.as_deref(), Some("token"));
    assert_eq!(finished.last_event_id.as_deref(), Some("2"));
    assert!(finished.events[0].event.raw.contains("data: second"));
    server.join().unwrap();
}

#[tokio::test]
async fn sse_cancel_is_visible_and_unsafe_reconnect_is_explicit() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/events", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let started = Instant::now();
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if started.elapsed() > Duration::from_secs(3) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("accept stream fixture: {error}"),
            }
        };
        let mut buffer = [0_u8; 4096];
        let _ = stream.read(&mut buffer);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
            .unwrap();
        for index in 0..20 {
            if stream
                .write_all(format!("data: {index}\n\n").as_bytes())
                .is_err()
            {
                break;
            }
            let _ = stream.flush();
            std::thread::sleep(Duration::from_millis(25));
        }
    });
    let service = Service::in_memory(settings()).unwrap();
    let stream = service
        .start_stream(
            RawRequest {
                method: rustman_core::domain::request::HttpMethod::Get,
                url,
                ..RawRequest::default()
            },
            SendRequestOptions::default(),
            StreamStartOptions::default(),
        )
        .unwrap();
    service.cancel_stream(&stream.id).unwrap();
    let started = Instant::now();
    let cancelled = loop {
        let poll = service.poll_stream(&stream.id, 0, 10).unwrap();
        if poll.status == "cancelled" {
            break poll;
        }
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "cancel did not settle: {poll:#?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(cancelled.status, "cancelled");
    let error = service
        .start_stream(
            RawRequest {
                method: rustman_core::domain::request::HttpMethod::Post,
                url: "http://127.0.0.1:9/reconnect".into(),
                ..RawRequest::default()
            },
            SendRequestOptions::default(),
            StreamStartOptions {
                auto_reconnect: true,
                ..StreamStartOptions::default()
            },
        )
        .unwrap_err();
    assert!(error.to_string().contains("Last-Event-ID"));
    let _ = server.join();
}

#[tokio::test]
async fn safe_get_reconnect_uses_last_event_id_and_suppresses_duplicates() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/events", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for attempt in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                let read = stream.read(&mut buffer).unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buffer[..read]);
            }
            requests.push(String::from_utf8_lossy(&request).into_owned());
            if attempt == 0 {
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 1000\r\n\r\nid: 7\ndata: first\n\n")
                    .unwrap();
                stream.flush().unwrap();
            } else {
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\nid: 7\ndata: duplicate\n\nid: 8\ndata: resumed\n\n")
                    .unwrap();
                stream.flush().unwrap();
            }
        }
        requests
    });
    let service = Service::in_memory(settings()).unwrap();
    let stream = service
        .start_stream(
            RawRequest {
                method: rustman_core::domain::request::HttpMethod::Get,
                url,
                ..RawRequest::default()
            },
            SendRequestOptions::default(),
            StreamStartOptions {
                auto_reconnect: true,
                ..StreamStartOptions::default()
            },
        )
        .unwrap();
    let started = Instant::now();
    let finished = loop {
        let poll = service.poll_stream(&stream.id, 0, 10).unwrap();
        if matches!(
            poll.status.as_str(),
            "completed" | "failed" | "disconnected"
        ) {
            break poll;
        }
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "reconnect did not settle: {poll:#?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(finished.status, "completed", "{finished:#?}");
    assert_eq!(finished.last_event_id.as_deref(), Some("8"));
    assert_eq!(
        finished
            .events
            .iter()
            .filter(|event| event.event.id.as_deref() == Some("7"))
            .count(),
        1,
        "{finished:#?}"
    );
    assert!(
        finished
            .events
            .iter()
            .all(|event| event.event.data != "duplicate")
    );
    assert!(
        finished
            .events
            .iter()
            .any(|event| event.event.data == "resumed")
    );
    let requests = server.join().unwrap();
    assert!(
        requests[1]
            .to_ascii_lowercase()
            .contains("last-event-id: 7"),
        "{}",
        requests[1]
    );
}

#[tokio::test]
async fn cancelling_an_inflight_reconnect_closes_the_request() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/events", listener.local_addr().unwrap());
    let (connected, received) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut first, _) = listener.accept().unwrap();
        let mut buffer = [0_u8; 4096];
        assert!(first.read(&mut buffer).unwrap() > 0);
        first.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 1000\r\n\r\ndata: first\n\n").unwrap();
        drop(first);
        let (mut second, _) = listener.accept().unwrap();
        second
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        assert!(second.read(&mut buffer).unwrap() > 0);
        connected.send(()).unwrap();
        assert_eq!(
            second.read(&mut buffer).unwrap(),
            0,
            "request was not cancelled"
        );
    });
    let service = Service::in_memory(settings()).unwrap();
    let stream = service
        .start_stream(
            RawRequest {
                method: rustman_core::domain::request::HttpMethod::Get,
                url,
                ..RawRequest::default()
            },
            SendRequestOptions::default(),
            StreamStartOptions {
                auto_reconnect: true,
                ..StreamStartOptions::default()
            },
        )
        .unwrap();
    let started = Instant::now();
    while received.try_recv().is_err() {
        assert!(started.elapsed() < Duration::from_secs(3));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        service.poll_stream(&stream.id, 0, 10).unwrap().status,
        "reconnecting"
    );
    service.cancel_stream(&stream.id).unwrap();
    loop {
        let poll = service.poll_stream(&stream.id, 0, 10).unwrap();
        if poll.status == "cancelled" {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(3), "{poll:#?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    server.join().unwrap();
}

#[tokio::test]
async fn repeated_reconnect_failure_is_terminal() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/events", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0_u8; 4096];
            assert!(stream.read(&mut buffer).unwrap() > 0);
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 1000\r\n\r\ndata: incomplete\n\n").unwrap();
        }
    });
    let service = Service::in_memory(settings()).unwrap();
    let stream = service
        .start_stream(
            RawRequest {
                method: rustman_core::domain::request::HttpMethod::Get,
                url,
                ..RawRequest::default()
            },
            SendRequestOptions::default(),
            StreamStartOptions {
                auto_reconnect: true,
                ..StreamStartOptions::default()
            },
        )
        .unwrap();
    let started = Instant::now();
    loop {
        let poll = service.poll_stream(&stream.id, 0, 10).unwrap();
        if matches!(poll.status.as_str(), "failed" | "disconnected") {
            assert!(poll.finished_at_ms.is_some());
            assert!(poll.error.is_some());
            break;
        }
        assert_ne!(poll.status, "completed", "{poll:#?}");
        assert!(started.elapsed() < Duration::from_secs(3), "{poll:#?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    server.join().unwrap();
}

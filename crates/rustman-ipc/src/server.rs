//! Accepting IPC clients and dispatching their calls.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::auth::constant_time_eq;
use crate::endpoint::Endpoint;
use crate::framing::{read_frame, write_frame};
use crate::protocol::{Frame, Hello, PROTOCOL_VERSION, Request, Response, RpcError, Welcome};

/// What the GUI implements. Every method runs on the service.
#[async_trait::async_trait]
#[allow(clippy::double_must_use)] // the generated future and Result are both must_use
pub trait Handler: Send + Sync {
    fn revision(&self) -> u64;
    async fn handle(&self, method: &str, params: Value) -> Result<Value, RpcError>;

    /// Called once after a client authenticates. The default keeps handlers
    /// that don't expose presence simple.
    fn client_connected(&self, _client: &str) {}

    /// Called when an authenticated client connection ends.
    fn client_disconnected(&self, _client: &str) {}
}

/// Serves until `shutdown` is cancelled. The caller keeps the data directory
/// lock; this function never opens SQLite.
pub async fn serve(
    endpoint: &Endpoint,
    token: String,
    handler: Arc<dyn Handler>,
    shutdown: CancellationToken,
) -> std::io::Result<()> {
    serve_when_ready(endpoint, token, handler, shutdown, || {}).await
}

/// Calls `ready` once the endpoint is bound and ready to accept connections.
/// A failure before that point is returned without calling it.
pub async fn serve_when_ready(
    endpoint: &Endpoint,
    token: String,
    handler: Arc<dyn Handler>,
    shutdown: CancellationToken,
    ready: impl FnOnce(),
) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        serve_unix(endpoint, token, handler, shutdown, ready).await
    }
    #[cfg(windows)]
    {
        serve_windows(endpoint, token, handler, shutdown, ready).await
    }
}

async fn connection<S>(mut stream: S, token: Arc<String>, handler: Arc<dyn Handler>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let hello =
        tokio::time::timeout(Duration::from_secs(5), read_frame::<_, Frame>(&mut stream)).await;
    let Ok(Ok(Frame::Hello(hello))) = hello else {
        let _ = write_frame(
            &mut stream,
            &Frame::Rejected(RpcError::new("bad_handshake", "expected a hello frame")),
        )
        .await;
        return;
    };
    if let Err(reason) = check_hello(&hello, &token) {
        let _ = write_frame(&mut stream, &Frame::Rejected(reason)).await;
        return;
    }
    let welcome = Frame::Welcome(Welcome {
        protocol: PROTOCOL_VERSION,
        server_version: env!("CARGO_PKG_VERSION").to_owned(),
        revision: handler.revision(),
    });
    if write_frame(&mut stream, &welcome).await.is_err() {
        return;
    }
    let _presence = ClientPresence::new(handler.clone(), hello.client);

    loop {
        let frame = match read_frame::<_, Frame>(&mut stream).await {
            Ok(frame) => frame,
            Err(error) if error.is_closed() => return,
            Err(_) => {
                let _ = write_frame(
                    &mut stream,
                    &Frame::Rejected(RpcError::new("bad_frame", "the frame couldn't be read")),
                )
                .await;
                return;
            }
        };
        let Frame::Request(Request { id, method, params }) = frame else {
            let _ = write_frame(
                &mut stream,
                &Frame::Rejected(RpcError::new(
                    "bad_frame",
                    "only request frames are accepted after the handshake",
                )),
            )
            .await;
            return;
        };
        let response = match handler.handle(&method, params).await {
            Ok(result) => Response::ok(id, result),
            Err(error) => Response::failed(id, error),
        };
        if write_frame(&mut stream, &Frame::Response(response))
            .await
            .is_err()
        {
            return;
        }
    }
}

/// Balances the presence callbacks, including when a read or write fails.
struct ClientPresence {
    handler: Arc<dyn Handler>,
    client: String,
}

impl ClientPresence {
    fn new(handler: Arc<dyn Handler>, client: String) -> Self {
        handler.client_connected(&client);
        Self { handler, client }
    }
}

impl Drop for ClientPresence {
    fn drop(&mut self) {
        self.handler.client_disconnected(&self.client);
    }
}

fn check_hello(hello: &Hello, token: &str) -> Result<(), RpcError> {
    if hello.protocol != PROTOCOL_VERSION {
        return Err(RpcError::new(
            "protocol_mismatch",
            format!(
                "client protocol {} but this server speaks {PROTOCOL_VERSION}",
                hello.protocol
            ),
        ));
    }
    if !constant_time_eq(&hello.token, token) {
        return Err(RpcError::new("unauthorized", "the IPC token is wrong"));
    }
    Ok(())
}

#[cfg(unix)]
async fn serve_unix(
    endpoint: &Endpoint,
    token: String,
    handler: Arc<dyn Handler>,
    shutdown: CancellationToken,
    ready: impl FnOnce(),
) -> std::io::Result<()> {
    use tokio::net::{UnixListener, UnixStream};

    endpoint.prepare()?;
    let path = endpoint.path();
    if path.exists() {
        match UnixStream::connect(path).await {
            Ok(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AddrInUse,
                    format!("another Rustman is listening on {}", path.display()),
                ));
            }
            Err(_) => {
                std::fs::remove_file(path)?;
            }
        }
    }
    let listener = UnixListener::bind(path)?;
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(error) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
            let _ = std::fs::remove_file(path);
            return Err(error);
        }
    }
    ready();
    let token = Arc::new(token);
    loop {
        tokio::select! {
            () = shutdown.cancelled() => break,
            accepted = listener.accept() => {
                let (stream, _) = match accepted {
                    Ok(pair) => pair,
                    Err(error) => {
                        log::warn!("IPC accept failed: {error}");
                        continue;
                    }
                };
                #[cfg(target_os = "linux")]
                {
                    if let Ok(cred) = stream.peer_cred()
                        && !peer_is_owner(cred.uid(), path)
                    {
                        log::warn!("refused an IPC client from another user");
                        continue;
                    }
                }
                tokio::spawn(connection(stream, token.clone(), handler.clone()));
            }
        }
    }
    let _ = std::fs::remove_file(path);
    Ok(())
}

#[cfg(target_os = "linux")]
fn peer_is_owner(uid: u32, path: &std::path::Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).is_ok_and(|meta| meta.uid() == uid)
}

#[cfg(windows)]
async fn serve_windows(
    endpoint: &Endpoint,
    token: String,
    handler: Arc<dyn Handler>,
    shutdown: CancellationToken,
    ready: impl FnOnce(),
) -> std::io::Result<()> {
    use tokio::net::windows::named_pipe::ServerOptions;

    let name = endpoint.pipe_name().to_owned();
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&name)?;
    ready();
    let token = Arc::new(token);
    loop {
        tokio::select! {
            () = shutdown.cancelled() => break,
            connected = server.connect() => {
                if let Err(error) = connected {
                    log::warn!("IPC pipe connect failed: {error}");
                    server = ServerOptions::new().create(&name)?;
                    continue;
                }
                let connected = server;
                server = ServerOptions::new().create(&name)?;
                tokio::spawn(connection(connected, token.clone(), handler.clone()));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustman_testkit::TempDir;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Echo {
        revision: AtomicU64,
        clients: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl Handler for Echo {
        fn revision(&self) -> u64 {
            self.revision.load(Ordering::SeqCst)
        }

        async fn handle(&self, method: &str, params: Value) -> Result<Value, RpcError> {
            match method {
                "ping" => Ok(json!({"pong": true})),
                "echo" => Ok(params),
                "fail" => Err(RpcError::new("nope", "asked to fail")),
                other => Err(RpcError::new("unknown_method", other)),
            }
        }

        fn client_connected(&self, client: &str) {
            self.clients
                .lock()
                .unwrap()
                .push(format!("connected:{client}"));
        }

        fn client_disconnected(&self, client: &str) {
            self.clients
                .lock()
                .unwrap()
                .push(format!("disconnected:{client}"));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn readiness_requires_binding_an_unoccupied_socket() {
        let dir = TempDir::new("ipc-bind-readiness");
        let endpoint = Endpoint::for_data_dir(dir.path());
        let handler = Arc::new(Echo {
            revision: AtomicU64::new(0),
            clients: std::sync::Mutex::new(Vec::new()),
        });
        let shutdown = CancellationToken::new();
        let (ready, status) = tokio::sync::oneshot::channel();
        let serving = {
            let endpoint = endpoint.clone();
            let handler = handler.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move {
                serve_when_ready(&endpoint, String::new(), handler, shutdown, || {
                    let _ = ready.send(());
                })
                .await
            })
        };
        status.await.unwrap();
        let mut second_ready = false;
        let error = serve_when_ready(
            &endpoint,
            String::new(),
            handler,
            CancellationToken::new(),
            || second_ready = true,
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
        assert!(!second_ready);
        shutdown.cancel();
        serving.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_client_round_trips_and_is_rejected_without_the_token() {
        let dir = TempDir::new("ipc-server");
        let token = crate::auth::load_or_create_token(dir.path()).unwrap();
        let endpoint = Endpoint::for_data_dir(dir.path());
        let handler = Arc::new(Echo {
            revision: AtomicU64::new(7),
            clients: std::sync::Mutex::new(Vec::new()),
        });
        let shutdown = CancellationToken::new();
        let serving = {
            let endpoint = endpoint.clone();
            let token = token.clone();
            let handler = handler.clone();
            let shutdown = shutdown.clone();
            tokio::spawn(async move { serve(&endpoint, token, handler, shutdown).await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;

        let mut client = crate::Client::connect(&endpoint, "test").await.unwrap();
        assert_eq!(
            handler.clients.lock().unwrap().as_slice(),
            ["connected:test"]
        );
        assert_eq!(
            client.call("ping", json!({})).await.unwrap(),
            json!({"pong": true})
        );
        assert_eq!(
            client.call("echo", json!({"a": 1})).await.unwrap(),
            json!({"a": 1})
        );
        let error = client.call("fail", json!({})).await.unwrap_err();
        assert_eq!(error.code(), "nope");

        let wrong = crate::Client::connect_with_token(&endpoint, "test", "wrong").await;
        assert!(wrong.is_err(), "a wrong token can't connect");
        drop(client);
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if handler.clients.lock().unwrap().len() == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            handler.clients.lock().unwrap().as_slice(),
            ["connected:test", "disconnected:test"]
        );

        shutdown.cancel();
        let _ = serving.await;
    }
}

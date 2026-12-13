//! Exercise the real TLS handshake with local servers and ephemeral PEM files.

use std::io::{self, BufRead as _, BufReader, Write as _};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rcgen::{
    BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _};
use rustls::server::WebPkiClientVerifier;
use rustls::{RootCertStore, ServerConfig, ServerConnection, StreamOwned};
use rustman_core::domain::collection::SavedRequest;
use rustman_core::domain::request::AuthType;
use rustman_core::domain::response::HttpResponse;
use rustman_core::run::{Runner, SendOptions};
use rustman_http::{ClientCertificate, ReqwestTransport, TlsOptions};
use rustman_testkit::TempDir;

const PATIENCE: Duration = Duration::from_secs(8);
const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

struct TestServer {
    listener: TcpListener,
    config: Arc<ServerConfig>,
}

#[derive(Debug)]
struct Captured {
    presented_identity: bool,
    headers: String,
}

impl TestServer {
    fn new(files: &TestCertificates, require_identity: bool) -> Self {
        let wire_provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut roots = RootCertStore::empty();
        roots.add(files.cert("ca.pem")).unwrap();
        let verifier =
            WebPkiClientVerifier::builder_with_provider(Arc::new(roots), wire_provider.clone());
        let verifier = if require_identity {
            verifier.build().unwrap()
        } else {
            verifier.allow_unauthenticated().build().unwrap()
        };
        let config = ServerConfig::builder_with_provider(wire_provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![files.cert("server.pem")],
                PrivateKeyDer::from_pem_file(files.path("server-key.pem")).unwrap(),
            )
            .unwrap();
        Self {
            listener: TcpListener::bind("127.0.0.1:0").unwrap(),
            config: Arc::new(config),
        }
    }

    fn origin(&self) -> String {
        format!("https://{}", self.listener.local_addr().unwrap())
    }

    fn serve(self, responses: Vec<String>) -> JoinHandle<Vec<io::Result<Captured>>> {
        thread::spawn(move || {
            self.listener.set_nonblocking(true).unwrap();
            responses
                .iter()
                .map(|response| self.answer(response))
                .collect()
        })
    }

    fn answer(&self, response: &str) -> io::Result<Captured> {
        let deadline = Instant::now() + PATIENCE;
        let socket = loop {
            match self.listener.accept() {
                Ok((socket, _)) => break socket,
                Err(err)
                    if err.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(err) => return Err(err),
            }
        };
        socket.set_nonblocking(false)?;
        socket.set_read_timeout(Some(PATIENCE))?;
        socket.set_write_timeout(Some(PATIENCE))?;
        let mut conn =
            StreamOwned::new(ServerConnection::new(self.config.clone()).unwrap(), socket);
        let mut headers = String::new();
        let mut reader = BufReader::new(&mut conn);
        loop {
            let before = headers.len();
            if reader.read_line(&mut headers)? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if headers[before..] == *"\r\n" {
                break;
            }
        }
        let presented_identity = conn.conn.peer_certificates().is_some();
        conn.write_all(response.as_bytes())?;
        conn.flush()?;
        Ok(Captured {
            presented_identity,
            headers,
        })
    }
}

struct TestCertificates(TempDir);

impl TestCertificates {
    fn new() -> Self {
        let files = Self(TempDir::new("mtls-certs"));
        let ca_key = KeyPair::generate().unwrap();
        let mut ca = Self::params(Vec::new());
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let root = ca.self_signed(&ca_key).unwrap();
        std::fs::write(files.path("ca.pem"), root.pem()).unwrap();
        let issuer = Issuer::new(ca, ca_key);

        for (name, usage) in [
            ("server", ExtendedKeyUsagePurpose::ServerAuth),
            ("client", ExtendedKeyUsagePurpose::ClientAuth),
        ] {
            let key = KeyPair::generate().unwrap();
            let mut params = Self::params(vec!["127.0.0.1".into()]);
            params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
            params.extended_key_usages = vec![usage];
            let cert = params.signed_by(&key, &issuer).unwrap();
            std::fs::write(files.path(&format!("{name}.pem")), cert.pem()).unwrap();
            std::fs::write(files.path(&format!("{name}-key.pem")), key.serialize_pem()).unwrap();
        }
        files
    }

    // Platform verifiers can enforce leaf certificate validity limits.
    fn params(subject_alt_names: Vec<String>) -> CertificateParams {
        let now = time::OffsetDateTime::now_utc();
        let mut params = CertificateParams::new(subject_alt_names).unwrap();
        params.not_before = now - time::Duration::days(1);
        params.not_after = now + time::Duration::days(1);
        params
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn cert(&self, name: &str) -> CertificateDer<'static> {
        CertificateDer::from_pem_file(self.path(name)).unwrap()
    }

    fn configuration(&self, origin: &str, name: &str, trust_ca: bool) -> ClientCertificate {
        ClientCertificate::new(
            origin,
            self.path(&format!("{name}.pem")),
            self.path(&format!("{name}-key.pem")),
            trust_ca.then(|| self.path("ca.pem")),
        )
        .unwrap()
    }
}

fn runner(certificates: Vec<ClientCertificate>, insecure: bool) -> Runner<ReqwestTransport> {
    let transport = ReqwestTransport::with_tls(TlsOptions {
        accept_invalid_certs: insecure,
        ..TlsOptions::default()
    })
    .unwrap()
    .with_client_certificates(certificates);
    Runner::new(
        transport,
        SendOptions {
            timeout: PATIENCE,
            ..SendOptions::default()
        },
    )
}

async fn send(runner: &Runner<ReqwestTransport>, url: String, basic: bool) -> HttpResponse {
    let mut request = SavedRequest::new_in("mtls".into(), "Loopback".into());
    request.url = url;
    if basic {
        request.auth_type = AuthType::Basic;
        request.basic_user = "wire".into();
        request.basic_pass = "test".into();
    }
    HttpResponse::from(runner.execute(request.resolve(None)).await)
}

fn redirect(location: &str, extra_headers: &str) -> String {
    format!(
        "HTTP/1.1 302 Found\r\nLocation: {location}\r\n{extra_headers}Content-Length: 0\r\nConnection: close\r\n\r\n"
    )
}

#[tokio::test]
async fn configured_client_certificate_combines_with_http_auth() {
    let files = TestCertificates::new();
    let server = TestServer::new(&files, true);
    let origin = server.origin();
    let exchange = server.serve(vec![OK.into()]);
    let runner = runner(vec![files.configuration(&origin, "client", true)], false);
    let response = send(&runner, origin, true).await;
    assert_eq!(response.status, 200, "{:?}", response.error);
    let captured = exchange.join().unwrap().pop().unwrap().unwrap();
    assert!(captured.presented_identity);
    assert!(
        captured
            .headers
            .contains("authorization: Basic d2lyZTp0ZXN0")
    );
}

#[tokio::test]
async fn server_rejects_a_certificate_without_client_auth_usage() {
    let files = TestCertificates::new();
    let server = TestServer::new(&files, true);
    let origin = server.origin();
    let exchange = server.serve(vec![OK.into()]);
    let runner = runner(vec![files.configuration(&origin, "server", true)], false);
    let response = send(&runner, origin, false).await;
    assert!(response.error.is_some(), "wrong certificate was accepted");
    let rejected = exchange.join().unwrap().pop().unwrap().unwrap_err();
    assert!(rejected.to_string().contains("certificate"), "{rejected}");
}

#[tokio::test]
async fn client_certificate_never_disables_server_validation() {
    let files = TestCertificates::new();
    let server = TestServer::new(&files, true);
    let origin = server.origin();
    let exchange = server.serve(vec![OK.into()]);
    let runner = runner(vec![files.configuration(&origin, "client", false)], true);
    let response = send(&runner, origin, false).await;
    let error = response.error.unwrap();
    assert!(error.to_lowercase().contains("certificate"), "{error}");
    assert!(exchange.join().unwrap().pop().unwrap().is_err());
}

#[tokio::test]
async fn identity_survives_same_origin_hops_and_stays_off_after_leaving() {
    let files = TestCertificates::new();
    let first = TestServer::new(&files, false);
    let other = TestServer::new(&files, false);
    let first_origin = first.origin();
    let other_origin = other.origin();
    let first_exchange = first.serve(vec![
        redirect(
            "/same-origin",
            "Set-Cookie: test_marker=present; Secure; Path=/\r\n",
        ),
        redirect(&other_origin, ""),
        OK.into(),
    ]);
    let other_exchange = other.serve(vec![redirect(&format!("{first_origin}/returned"), "")]);
    let runner = runner(
        vec![
            files.configuration(&first_origin, "client", true),
            files.configuration(&other_origin, "client", true),
        ],
        // The test root is scoped to the original authenticated connection.
        // Permit the anonymous client to reach the loopback endpoints.
        true,
    );
    let response = send(&runner, first_origin, true).await;
    assert_eq!(response.status, 200, "{:?}", response.error);
    assert_eq!(response.redirects.len(), 3);
    let first: Vec<_> = first_exchange
        .join()
        .unwrap()
        .into_iter()
        .map(Result::unwrap)
        .collect();
    let other = other_exchange.join().unwrap().pop().unwrap().unwrap();
    assert!(first[0].presented_identity);
    assert!(first[1].presented_identity);
    assert!(first[1].headers.contains("authorization: Basic "));
    assert!(!other.presented_identity);
    assert!(!other.headers.contains("authorization:"));
    assert!(!first[2].presented_identity);
    assert!(!first[2].headers.contains("authorization:"));
    assert!(first[2].headers.contains("cookie: test_marker=present"));
}

#[tokio::test]
async fn bad_pem_files_are_bounded_and_diagnostics_omit_paths() {
    let files = TestCertificates::new();
    let dir = TempDir::new("mtls");
    let large = dir.path().join("private-path.pem");
    std::fs::File::create(&large)
        .unwrap()
        .set_len(1024 * 1024 + 1)
        .unwrap();
    for (path, reason) in [
        (dir.path().to_path_buf(), "regular file"),
        (large, "1 MiB limit"),
        (
            dir.path().join("missing-private-path.pem"),
            "could not read",
        ),
    ] {
        let origin = "https://api.example.test:8443";
        let configuration =
            ClientCertificate::new(origin, path.clone(), files.path("client-key.pem"), None)
                .unwrap();
        assert!(!format!("{configuration:?}").contains(path.to_str().unwrap()));
        let response = send(
            &runner(vec![configuration], false),
            origin.to_owned(),
            false,
        )
        .await;
        let message = response.error.unwrap();
        assert!(message.contains(reason), "{message}");
        assert!(!message.contains(path.to_str().unwrap()));
    }
}

#[test]
fn configuration_requires_an_exact_https_origin() {
    let files = TestCertificates::new();
    let base = files.configuration("HTTPS://API.Example.test:443/", "client", false);
    assert_eq!(base.origin(), "https://api.example.test");
    let port = files.configuration("https://API.Example.test:8443/", "client", false);
    assert_eq!(port.origin(), "https://api.example.test:8443");
    for bad in [
        "http://api.example.test",
        "https://api.example.test/path",
        "https://api.example.test/?q",
        "https://api.example.test/#fragment",
        "https://user@api.example.test/",
        "https://api.example.test:99999",
    ] {
        assert!(
            ClientCertificate::new(
                bad,
                files.path("client.pem"),
                files.path("client-key.pem"),
                None
            )
            .is_err()
        );
    }
}

#[tokio::test]
async fn verified_tls_negotiates_h2_and_serves_an_actual_request() {
    use http_body_util::Full;
    use hyper::body::Bytes;
    use hyper::server::conn::http2;
    use hyper::service::service_fn;
    use hyper_util::rt::{TokioExecutor, TokioIo};

    let files = TestCertificates::new();
    let mut server = TestServer::new(&files, true);
    let origin = server.origin();
    Arc::make_mut(&mut server.config).alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    server.listener.set_nonblocking(true).unwrap();
    let listener = tokio::net::TcpListener::from_std(server.listener).unwrap();
    let (seen, observed) = tokio::sync::oneshot::channel();
    let worker = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let tls = tokio_rustls::TlsAcceptor::from(server.config)
            .accept(socket)
            .await
            .unwrap();
        assert_eq!(tls.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));
        let api = service_fn(
            |request: hyper::Request<hyper::body::Incoming>| async move {
                assert_eq!(request.version(), hyper::Version::HTTP_2);
                assert_eq!(request.uri().path(), "/negotiated");
                Ok::<_, std::convert::Infallible>(hyper::Response::new(Full::new(
                    Bytes::from_static(b"over h2"),
                )))
            },
        );
        let connection =
            http2::Builder::new(TokioExecutor::new()).serve_connection(TokioIo::new(tls), api);
        let _ = seen.send(());
        let _ = connection.await;
    });
    let client = runner(vec![files.configuration(&origin, "client", true)], false);
    let response = send(&client, format!("{origin}/negotiated"), false).await;
    assert_eq!(response.status, 200, "{:?}", response.error);
    assert_eq!(response.body, "over h2");
    observed.await.unwrap();
    drop(client);
    tokio::time::timeout(PATIENCE, worker)
        .await
        .unwrap()
        .unwrap();
}

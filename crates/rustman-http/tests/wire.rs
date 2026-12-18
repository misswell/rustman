//! What actually goes over the wire. Each test sends to a one-shot server on
//! a free local port that records the raw request.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose};
use rustman_core::domain::collection::SavedRequest;
use rustman_core::domain::environment::AppEnvironment;
use rustman_core::domain::request::{
    ApiKeyLocation, AuthType, BodyType, FormField, FormFieldType, HttpMethod, KeyValue,
};
use rustman_core::domain::response::{HttpResponse, Redirect};
use rustman_core::run::{Runner, SendOptions};
use rustman_core::url::percent_encode;
use rustman_http::{RequestUpload, ReqwestTransport, SseOptions, SseUpdate, TlsOptions};
use rustman_testkit::TempDir;
use sha2::{Digest, Sha256};
use sspi::{
    AuthIdentity, BufferType, CredentialUse, DataRepresentation, Ntlm, SecurityBuffer,
    SecurityStatus, ServerRequestFlags, Sspi as _, SspiImpl as _, Username,
};

struct Captured {
    head: String,
    body: Vec<u8>,
}

impl Captured {
    fn header(&self, name: &str) -> Vec<&str> {
        self.head
            .lines()
            .filter_map(|line| line.split_once(':'))
            .filter(|(k, _)| k.trim().eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim())
            .collect()
    }

    fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The request line's target, e.g. `/a?q=1`.
    fn target(&self) -> &str {
        self.head.split(' ').nth(1).unwrap_or_default()
    }
}

/// How long the test server waits for the client before giving up, so a
/// broken client fails the test instead of hanging the suite.
const SERVER_PATIENCE: Duration = Duration::from_secs(10);

/// Serves one request with `response`, returning the URL to send to and a
/// handle that yields what the client sent.
fn serve_once(response: Vec<u8>) -> (String, JoinHandle<Captured>) {
    let (url, handle) = serve(vec![response]);
    (url, thread::spawn(move || handle.join().unwrap().remove(0)))
}

/// Serves one request per response, in order, on one address.
fn serve(responses: Vec<Vec<u8>>) -> (String, JoinHandle<Vec<Captured>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        responses
            .into_iter()
            .map(|response| answer(&listener, &response))
            .collect()
    });
    (url, handle)
}

fn answer(listener: &TcpListener, response: &[u8]) -> Captured {
    answer_with(listener, |_| response)
}

fn answer_with<R: AsRef<[u8]>>(
    listener: &TcpListener,
    respond: impl FnOnce(&Captured) -> R,
) -> Captured {
    let mut stream = accept_within(listener, SERVER_PATIENCE);
    let captured = read_request(&mut stream);
    stream.write_all(respond(&captured).as_ref()).unwrap();
    captured
}

fn read_request(stream: &mut TcpStream) -> Captured {
    stream.set_read_timeout(Some(SERVER_PATIENCE)).unwrap();
    let mut raw = Vec::new();
    let mut buf = [0; 8192];
    let head_end = loop {
        let n = stream.read(&mut buf).unwrap();
        assert!(n > 0, "the client closed before sending a request head");
        raw.extend_from_slice(&buf[..n]);
        if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let length = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    while raw.len() < head_end + length {
        let n = stream.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
    }
    let end = raw.len().min(head_end + length);
    Captured {
        head,
        body: raw[head_end..end].to_vec(),
    }
}

fn accept_within(listener: &TcpListener, patience: Duration) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + patience;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                return stream;
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("no request arrived: {e}"),
        }
    }
}

fn ok() -> Vec<u8> {
    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec()
}

fn post(url: String, body_type: BodyType) -> SavedRequest {
    let mut req = SavedRequest::new_in(String::new(), "test".to_owned());
    req.method = HttpMethod::Post;
    req.url = url;
    req.body_type = body_type;
    req
}

fn field(key: &str, value: &str) -> FormField {
    FormField {
        id: key.to_owned(),
        key: key.to_owned(),
        value: value.to_owned(),
        field_type: FormFieldType::Text,
        enabled: true,
        file_name: None,
        file_data: None,
        mime_type: None,
    }
}

fn file(key: &str, name: &str, bytes: &[u8], mime: &str) -> FormField {
    FormField {
        field_type: FormFieldType::File,
        file_name: Some(name.to_owned()),
        file_data: Some(general_purpose::STANDARD.encode(bytes)),
        mime_type: Some(mime.to_owned()),
        ..field(key, "")
    }
}

async fn send(req: &SavedRequest) -> HttpResponse {
    send_with_options(
        req,
        SendOptions {
            timeout: Duration::from_secs(5),
            ..SendOptions::default()
        },
    )
    .await
}

async fn send_with_options(req: &SavedRequest, options: SendOptions) -> HttpResponse {
    let transport = ReqwestTransport::with_tls(TlsOptions::default()).unwrap();
    HttpResponse::from(
        Runner::new(transport, options)
            .execute(req.resolve(None))
            .await,
    )
}

/// Sends `req` and asserts it went through, before anyone joins the server.
async fn send_to_test_server(req: &SavedRequest) -> HttpResponse {
    let response = send(req).await;
    assert_eq!(response.error, None);
    response
}

fn redirect(status: &str, location: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )
    .into_bytes()
}

/// A GET carrying a bearer token and an API key row.
fn credentialed(url: String) -> SavedRequest {
    let mut req = post(url, BodyType::None);
    req.method = HttpMethod::Get;
    req.auth_type = AuthType::Bearer;
    "secret".clone_into(&mut req.bearer_token);
    req.headers = vec![KeyValue {
        id: "1".to_owned(),
        key: "X-Api-Key".to_owned(),
        value: "k".to_owned(),
        enabled: true,
    }];
    req
}

#[tokio::test]
async fn performance_records_protocol_phases_and_traffic_sizes() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/perf"), BodyType::Text);
    req.body = "hello".to_owned();
    let response = send_to_test_server(&req).await;
    let perf = response.performance.as_ref().expect("performance metadata");
    assert_eq!(perf.protocol, "HTTP/1.1");
    assert!(perf.request_id.starts_with("rustman-id-"));
    assert!(perf.started_unix_ms > 0);
    assert_eq!(perf.request_body_bytes, Some(5));
    assert!(perf.request_headers_bytes > 5);
    assert!(perf.response_headers_bytes > 0);
    assert!(perf.total_us >= perf.download_us);
    assert!(
        perf.total_us + 1_000
            >= perf
                .prepare_us
                .saturating_add(perf.response_us)
                .saturating_add(perf.download_us),
        "phases should fit inside the whole exchange: {perf:?}"
    );
    assert_eq!(response.body, "ok");
    assert_eq!(response.wire_size, Some(2));
    server.join().unwrap();
}

#[tokio::test]
async fn a_redirect_to_another_host_carries_none_of_the_request_s_headers() {
    let (landing, landed) = serve_once(ok());
    let (start, first) = serve_once(redirect("302 Found", &format!("{landing}/landing")));

    let response = send_to_test_server(&credentialed(start)).await;

    let first = first.join().unwrap();
    assert_eq!(first.header("x-api-key"), ["k"]);
    assert_eq!(first.header("authorization"), ["Bearer secret"]);
    let landed = landed.join().unwrap();
    assert!(landed.head.starts_with("GET /landing "), "{}", landed.head);
    assert!(landed.header("x-api-key").is_empty(), "{}", landed.head);
    assert!(landed.header("authorization").is_empty(), "{}", landed.head);
    assert_eq!(response.status, 200);
    assert_eq!(
        response.redirects,
        [Redirect {
            status: 302,
            to: format!("{landing}/landing")
        }]
    );
}

#[tokio::test]
async fn a_redirect_loop_stops_after_ten_hops_keeping_same_origin_headers() {
    let (url, server) = serve(vec![redirect("301 Moved Permanently", "/again"); 11]);

    let response = send(&credentialed(url)).await;

    assert_eq!(
        response.error.as_deref(),
        Some("Too many redirects (more than 10)")
    );
    let hops = server.join().unwrap();
    assert_eq!(
        hops[10].header("x-api-key"),
        ["k"],
        "the same origin keeps its headers"
    );
}

const DIGEST_SHA256: &str = r#"Basic realm="fallback", dIgEsT realm="lab, \"quoted\"", nonce="sha-nonce", algorithm=SHA-256, qop="auth-int, auth", opaque="a\\b""#;
const DIGEST_MD5: &str = r#"Digest realm="legacy", nonce="legacy-nonce""#;
const CORRECT_MD5: &str = "1166e2fc25192ad0fbbcf64e44633623";

fn challenge(status: &str, challenges: &[&str]) -> Vec<u8> {
    let headers: String = challenges
        .iter()
        .map(|challenge| format!("WWW-Authenticate: {challenge}\r\n"))
        .collect();
    format!("HTTP/1.1 {status}\r\n{headers}Content-Length: 0\r\nConnection: close\r\n\r\n")
        .into_bytes()
}

fn digest_request(url: String) -> SavedRequest {
    let mut request = post(url, BodyType::None);
    request.method = HttpMethod::Get;
    request.auth_type = AuthType::Digest;
    "m3-user".clone_into(&mut request.digest_user);
    "m3-pass".clone_into(&mut request.digest_pass);
    request
}

fn digest_field<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    header
        .strip_prefix("Digest ")?
        .split(", ")
        .find_map(|field| {
            let (key, value) = field.split_once('=')?;
            (key == name).then(|| value.trim_matches('"'))
        })
}

fn verify_sha256(wire: &Captured) -> bool {
    let headers = wire.header("authorization");
    let [header] = headers.as_slice() else {
        return false;
    };
    let Some(cnonce) = digest_field(header, "cnonce").filter(|value| !value.is_empty()) else {
        return false;
    };
    // Fixed, independently calculated HA1 for the test credentials and HA2
    // for POST:/a%2Fb?q=x%2By&flag. Only the client's random cnonce varies.
    let ha1 = "0860b4f7629555805709e711152187f765ce0c55c4f66c5a0ed28dc5fde0cd1a";
    let ha2 = "72688d8d9be65a7e151615a92879c61907c17bf285098ed95fdcd085eb586e1a";
    let correct = hex::encode(Sha256::digest(format!(
        "{ha1}:sha-nonce:00000001:{cnonce}:auth:{ha2}"
    )));
    digest_field(header, "response") == Some(correct.as_str())
        && digest_field(header, "username") == Some("m3-user")
        && digest_field(header, "nonce") == Some("sha-nonce")
        && digest_field(header, "uri") == Some(wire.target())
        && digest_field(header, "algorithm") == Some("SHA-256")
        && digest_field(header, "qop") == Some("auth")
        && digest_field(header, "nc") == Some("00000001")
        && header.contains(r#"realm="lab, \"quoted\"""#)
        && header.contains(r#"opaque="a\\b""#)
        && !header.contains("m3-pass")
}

#[tokio::test]
async fn digest_sha256_signs_the_wire_target_and_replays_a_buffered_body_once() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://url-user:url-demo@{}/a%2Fb?q=x%2By&flag#local",
        listener.local_addr().unwrap()
    );
    let server = thread::spawn(move || {
        let unauthorized = challenge("401 Unauthorized", &[DIGEST_MD5, DIGEST_SHA256]);
        let first = answer(&listener, &unauthorized);
        let retry = answer_with(&listener, |wire| {
            if verify_sha256(wire) {
                ok()
            } else {
                unauthorized
            }
        });
        [first, retry]
    });
    let mut request = digest_request(url);
    request.method = HttpMethod::Post;
    request.body_type = BodyType::Text;
    "buffered payload".clone_into(&mut request.body);
    request.headers.push(KeyValue {
        id: "1".to_owned(),
        key: "authorization".to_owned(),
        value: "Basic manual".to_owned(),
        enabled: true,
    });

    let response = send_to_test_server(&request).await;
    assert_eq!(response.status, 200);
    let [first, retry] = server.join().unwrap();
    assert!(first.header("authorization").is_empty());
    for wire in [first, retry] {
        assert!(wire.head.starts_with("POST /a%2Fb?q=x%2By&flag "));
        assert_eq!(wire.body_text(), "buffered payload");
    }
}

async fn digest_md5_exchange(pass: &str, expected_status: u16) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut request = digest_request(format!("http://{}/legacy", listener.local_addr().unwrap()));
    pass.clone_into(&mut request.digest_pass);
    let server = thread::spawn(move || {
        let first = answer(&listener, &challenge("401 Unauthorized", &[DIGEST_MD5]));
        let retry = answer_with(&listener, |wire| {
            let headers = wire.header("authorization");
            if headers
                .as_slice()
                .first()
                .and_then(|header| digest_field(header, "response"))
                == Some(CORRECT_MD5)
            {
                ok()
            } else {
                challenge(
                    "401 Unauthorized",
                    &[r#"Digest realm="legacy", nonce="new", stale=true"#],
                )
            }
        });
        [first, retry]
    });

    let response = send_to_test_server(&request).await;
    assert_eq!(response.status, expected_status);
    let [first, retry] = server.join().unwrap();
    assert!(first.header("authorization").is_empty());
    let headers = retry.header("authorization");
    assert_eq!(headers.len(), 1);
    let header = headers[0];
    assert_eq!(digest_field(header, "algorithm"), Some("MD5"));
    assert_eq!(digest_field(header, "uri"), Some("/legacy"));
    assert_eq!(digest_field(header, "qop"), None);
    assert_eq!(digest_field(header, "cnonce"), None);
    assert_eq!(digest_field(header, "nc"), None);
    assert!(digest_field(header, "response").is_some());
    assert!(!header.contains(pass));
}

#[tokio::test]
async fn digest_legacy_md5_authenticates() {
    digest_md5_exchange("m3-pass", 200).await;
}

#[tokio::test]
async fn digest_wrong_credentials_stop_at_the_second_401_even_if_stale() {
    digest_md5_exchange("m3-wrong-pass", 401).await;
}

#[tokio::test]
async fn digest_challenge_requires_a_401_and_supported_unambiguous_parameters() {
    for (status, code, challenges) in [
        ("403 Forbidden", 403, &[DIGEST_MD5][..]),
        ("407 Proxy Authentication Required", 407, &[DIGEST_MD5][..]),
        ("401 Unauthorized", 401, &["Basic realm=\"login\""][..]),
        ("401 Unauthorized", 401, &[r#"Digest realm="login""#][..]),
        (
            "401 Unauthorized",
            401,
            &[r#"Digest realm="login", nonce="one", Nonce="two""#][..],
        ),
        (
            "401 Unauthorized",
            401,
            &[r#"Digest realm="login", nonce="one", qop="auth-int""#][..],
        ),
        (
            "401 Unauthorized",
            401,
            &[r#"Digest realm="login", nonce="one", algorithm=MD5-sess"#][..],
        ),
        (
            "401 Unauthorized",
            401,
            &[r#"Digest realm="login", nonce="unterminated"#][..],
        ),
    ] {
        let (url, server) = serve_once(challenge(status, challenges));
        let response = send_to_test_server(&digest_request(url)).await;
        assert_eq!(response.status, code);
        assert!(server.join().unwrap().header("authorization").is_empty());
    }
}

#[tokio::test]
async fn digest_does_not_replay_streamed_multipart() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut request = digest_request(format!("http://{}/digest", listener.local_addr().unwrap()));
    request.method = HttpMethod::Post;
    request.body_type = BodyType::FormData;
    request.force_multipart = true;
    request.form_data_fields = vec![field("name", "streamed")];
    let response = send(&request).await;
    assert_eq!(
        response.error.as_deref(),
        Some(
            "Digest authentication needs a replayable body. File streams and multipart cannot be retried after a challenge."
        )
    );
    assert!(matches!(
        listener.accept(),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
    ));
}

#[tokio::test]
async fn digest_never_answers_a_challenge_from_a_different_origin() {
    let (landing, landed) = serve_once(challenge("401 Unauthorized", &[DIGEST_SHA256]));
    let (url, first) = serve_once(redirect("302 Found", &format!("{landing}/other")));

    let response = send_to_test_server(&digest_request(url)).await;
    assert_eq!(response.status, 401);
    assert_eq!(response.redirects.len(), 1);
    assert!(first.join().unwrap().header("authorization").is_empty());
    assert!(landed.join().unwrap().header("authorization").is_empty());
}

#[tokio::test]
async fn digest_authorization_stays_with_the_challenged_target_after_redirect() {
    let (landing, landed) = serve_once(challenge("401 Unauthorized", &[DIGEST_MD5]));
    let (url, first) = serve(vec![
        redirect("302 Found", "/legacy"),
        challenge("401 Unauthorized", &[DIGEST_MD5]),
        redirect("302 Found", "/same-origin"),
        redirect("302 Found", &format!("{landing}/other")),
    ]);

    let response = send_to_test_server(&digest_request(url)).await;
    assert_eq!(response.status, 401);
    assert_eq!(response.redirects.len(), 3);
    let requests = first.join().unwrap();
    assert!(requests[0].header("authorization").is_empty());
    assert!(requests[1].header("authorization").is_empty());
    let authorized = requests[2].header("authorization");
    assert_eq!(digest_field(authorized[0], "response"), Some(CORRECT_MD5));
    assert!(requests[3].header("authorization").is_empty());
    assert!(landed.join().unwrap().header("authorization").is_empty());
}

#[tokio::test]
async fn digest_retry_keeps_the_redirect_guard_in_effect() {
    let (url, server) = serve(vec![
        challenge("401 Unauthorized", &[DIGEST_MD5]),
        redirect("302 Found", "/blocked"),
    ]);
    let response = send_with_options(
        &digest_request(format!("{url}/legacy")),
        SendOptions {
            timeout: Duration::from_secs(5),
            guard: Some(Arc::new(|url| {
                if url.ends_with("/blocked") {
                    Err("blocked by test policy".to_owned())
                } else {
                    Ok(())
                }
            })),
            ..SendOptions::default()
        },
    )
    .await;
    assert_eq!(response.error.as_deref(), Some("blocked by test policy"));
    let requests = server.join().unwrap();
    assert!(requests[0].header("authorization").is_empty());
    assert_eq!(requests[1].header("authorization").len(), 1);
}

fn ntlm_request(url: String, pass: &str) -> SavedRequest {
    let mut request = post(url, BodyType::Json);
    request.method = HttpMethod::Post;
    r#"{"probe":true}"#.clone_into(&mut request.body);
    request.headers = vec![KeyValue {
        id: "ntlm-header".to_owned(),
        key: "X-NTLM-Test".to_owned(),
        value: "same-origin-header".to_owned(),
        enabled: true,
    }];
    request.auth_type = AuthType::Ntlm;
    "alice".clone_into(&mut request.ntlm_user);
    pass.clone_into(&mut request.ntlm_pass);
    "CORP".clone_into(&mut request.ntlm_domain);
    request
}

fn ntlm_authorization(wire: &Captured) -> Vec<u8> {
    let [header] = wire.header("authorization").try_into().unwrap();
    let (scheme, token) = header.split_once(' ').unwrap();
    assert_eq!(scheme, "NTLM");
    general_purpose::STANDARD.decode(token).unwrap()
}

fn ntlm_response(stream: &mut TcpStream, status: &str, body: &str, challenge: Option<&[u8]>) {
    let authenticate = challenge.map_or_else(String::new, |token| {
        format!(" {}", general_purpose::STANDARD.encode(token))
    });
    let response = format!(
        "HTTP/1.1 {status}\r\nWWW-Authenticate: NTLM{authenticate}\r\n\
         Content-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
    );
    stream.write_all(response.as_bytes()).unwrap();
}

fn serve_ntlm(server_pass: &str) -> (String, JoinHandle<Vec<Captured>>) {
    serve_ntlm_with_final(server_pass, None)
}

fn serve_ntlm_with_final(
    server_pass: &str,
    final_response: Option<String>,
) -> (String, JoinHandle<Vec<Captured>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let pass = server_pass.to_owned();
    let handle = thread::spawn(move || {
        let mut stream = accept_within(&listener, SERVER_PATIENCE);
        stream.set_read_timeout(Some(SERVER_PATIENCE)).unwrap();
        let mut ntlm = Ntlm::new();
        let username = Username::new("alice", Some("CORP")).unwrap();
        let identity = AuthIdentity {
            username,
            password: pass.into(),
        };
        let mut credentials = ntlm
            .acquire_credentials_handle()
            .with_credential_use(CredentialUse::Inbound)
            .with_auth_data(&identity)
            .execute(&mut ntlm)
            .unwrap();

        let probe = read_request(&mut stream);
        assert!(probe.head.starts_with("HEAD /private "), "{}", probe.head);
        assert!(probe.header("authorization").is_empty());
        assert_eq!(probe.header("x-ntlm-test"), ["same-origin-header"]);
        ntlm_response(&mut stream, "401 Unauthorized", "", None);

        let negotiate = read_request(&mut stream);
        assert!(
            negotiate.head.starts_with("HEAD /private "),
            "{}",
            negotiate.head
        );
        assert_eq!(negotiate.header("x-ntlm-test"), ["same-origin-header"]);
        let mut input = [SecurityBuffer::new(
            ntlm_authorization(&negotiate),
            BufferType::Token,
        )];
        let mut output = [SecurityBuffer::new(Vec::new(), BufferType::Token)];
        let builder = ntlm
            .accept_security_context()
            .with_credentials_handle(&mut credentials.credentials_handle)
            .with_context_requirements(ServerRequestFlags::empty())
            .with_target_data_representation(DataRepresentation::Native)
            .with_input(&mut input)
            .with_output(&mut output);
        let challenge = ntlm
            .accept_security_context_impl(builder)
            .and_then(|mut generator| generator.resolve_to_result())
            .unwrap();
        assert_eq!(challenge.status, SecurityStatus::ContinueNeeded);
        let challenge_token = output[0].buffer.clone();
        ntlm_response(&mut stream, "401 Unauthorized", "", Some(&output[0].buffer));

        let operation = read_request(&mut stream);
        assert!(
            operation.head.starts_with("POST /private "),
            "{}",
            operation.head
        );
        assert_eq!(operation.header("x-ntlm-test"), ["same-origin-header"]);
        assert_eq!(operation.body_text(), r#"{"probe":true}"#);
        let mut input = [SecurityBuffer::new(
            ntlm_authorization(&operation),
            BufferType::Token,
        )];
        let mut output = [SecurityBuffer::new(Vec::new(), BufferType::Token)];
        let builder = ntlm
            .accept_security_context()
            .with_credentials_handle(&mut credentials.credentials_handle)
            .with_context_requirements(ServerRequestFlags::empty())
            .with_target_data_representation(DataRepresentation::Native)
            .with_input(&mut input)
            .with_output(&mut output);
        let accepted = ntlm
            .accept_security_context_impl(builder)
            .and_then(|mut generator| generator.resolve_to_result())
            .is_ok_and(|result| {
                matches!(
                    result.status,
                    SecurityStatus::CompleteNeeded | SecurityStatus::CompleteAndContinue
                ) && ntlm.complete_auth_token(&mut output).is_ok()
            });
        if accepted {
            if let Some(response) = final_response {
                stream.write_all(response.as_bytes()).unwrap();
            } else {
                ntlm_response(&mut stream, "200 OK", "authenticated", None);
            }
        } else {
            ntlm_response(&mut stream, "401 Unauthorized", "", Some(&challenge_token));
        }
        vec![probe, negotiate, operation]
    });
    (url, handle)
}

#[tokio::test]
async fn ntlm_authenticates_the_final_request_on_the_same_http1_connection() {
    let (url, server) = serve_ntlm("{{PASSWORD_8t5cxq4n}}");
    let response = send_to_test_server(&ntlm_request(
        format!("{url}/private"),
        "{{PASSWORD_8t5cxq4n}}",
    ))
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, "authenticated");
    let requests = server.join().unwrap();
    assert!(requests[0].header("authorization").is_empty());
    assert!(!requests[1].header("authorization").is_empty());
    assert!(!requests[2].header("authorization").is_empty());
}

#[tokio::test]
async fn ntlm_wrong_credentials_stay_unauthorized_without_leaking_them() {
    let (url, server) = serve_ntlm("{{PASSWORD_8t5cxq4n}}");
    let response =
        send_to_test_server(&ntlm_request(format!("{url}/private"), "wrong-password")).await;
    assert_eq!(response.status, 401);
    assert!(
        response
            .headers
            .keys()
            .all(|name| !name.eq_ignore_ascii_case("www-authenticate"))
    );
    let requests = server.join().unwrap();
    for wire in &requests {
        assert!(!wire.head.contains("{{PASSWORD_8t5cxq4n}}"));
        assert!(!wire.head.contains("wrong-password"));
    }
}

#[tokio::test]
async fn ntlm_returns_a_redirect_without_replaying_the_credentials() {
    let landing = TcpListener::bind("127.0.0.1:0").unwrap();
    let location = format!("http://{}/landing", landing.local_addr().unwrap());
    let final_response =
        format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n");
    let (url, server) = serve_ntlm_with_final("redirect-pass", Some(final_response));
    let response =
        send_to_test_server(&ntlm_request(format!("{url}/private"), "redirect-pass")).await;
    assert_eq!(response.status, 302);
    assert_eq!(
        response
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("location"))
            .map(|(_, value)| value.as_str()),
        Some(location.as_str()),
    );
    assert_eq!(server.join().unwrap().len(), 3);
    landing.set_nonblocking(true).unwrap();
    assert_eq!(landing.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}

#[tokio::test]
async fn ntlm_rejects_multipart_before_opening_a_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut request = ntlm_request(
        format!("http://{}/private", listener.local_addr().unwrap()),
        "multipart-private-pass",
    );
    request.body_type = BodyType::FormData;
    request.form_data_fields = vec![
        field("caption", "private text"),
        file("document", "private.txt", b"private bytes", "text/plain"),
    ];
    let response = send(&request).await;
    let error = response.error.unwrap();
    assert_eq!(
        error,
        "NTLM requires a buffered body and cannot send multipart uploads",
    );
    assert!(!error.contains("multipart-private-pass"));
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}

#[tokio::test]
async fn ntlm_challenge_tokens_never_enter_the_visible_error() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let mut stream = accept_within(&listener, SERVER_PATIENCE);
        let probe = read_request(&mut stream);
        assert!(probe.header("authorization").is_empty());
        ntlm_response(&mut stream, "401 Unauthorized", "", None);
        let negotiate = read_request(&mut stream);
        assert!(!negotiate.header("authorization").is_empty());
        ntlm_response(&mut stream, "401 Unauthorized", "", Some(b"not-base64"));
    });
    let response = send(&ntlm_request(
        format!("{url}/private"),
        "{{PASSWORD_8t5cxq4n}}",
    ))
    .await;
    let error = response.error.unwrap();
    assert_eq!(error, "The server returned an invalid NTLM challenge");
    assert!(!error.contains("not-base64"));
    server.join().unwrap();
}

fn oauth1_form(url: &str) -> SavedRequest {
    let mut request = post(
        format!("{url}/a%2Fb?old=not-sent#local"),
        BodyType::UrlEncoded,
    );
    request.auth_type = AuthType::OAuth1;
    "{{consumer_key}}".clone_into(&mut request.oauth1.consumer_key);
    "{{consumer_secret}}".clone_into(&mut request.oauth1.consumer_secret);
    "{{token}}".clone_into(&mut request.oauth1.token);
    "{{token_secret}}".clone_into(&mut request.oauth1.token_secret);
    request.params = [
        ("b5", "=%3D"),
        ("a3", "a"),
        ("c@", ""),
        ("a2", "r b"),
        ("tag", "{{tag}}"),
    ]
    .into_iter()
    .map(|(key, value)| KeyValue {
        key: key.to_owned(),
        value: value.to_owned(),
        ..KeyValue::new_empty()
    })
    .collect();
    request.form_data_fields = vec![field("c2", ""), field("a3", "{{form_value}}")];
    request.headers.push(KeyValue {
        key: "Authorization".to_owned(),
        value: "Bearer must-be-replaced".to_owned(),
        ..KeyValue::new_empty()
    });
    request
}

fn oauth_value<'a>(header: &'a str, name: &str) -> &'a str {
    header
        .strip_prefix("OAuth ")
        .unwrap()
        .split(", ")
        .filter_map(|field| field.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.trim_matches('"'))
        .unwrap()
}

#[tokio::test]
async fn oauth1_signs_the_resolved_form_and_query_and_rejects_a_wrong_secret() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let request = oauth1_form(&url);
    let server = thread::spawn(move || {
        let mut nonces = Vec::new();
        for expected_valid in [true, false] {
            answer_with(&listener, |captured| {
                assert_eq!(
                    captured.target(),
                    "/a%2Fb?b5=%3D%253D&a3=a&c@&a2=r%20b&tag=%C3%A9%2B",
                );
                assert_eq!(captured.body_text(), "c2=&a3=2+q");
                let [header] = captured.header("authorization").try_into().unwrap();
                let nonce = oauth_value(header, "oauth_nonce");
                let time = oauth_value(header, "oauth_timestamp");
                assert!(nonce.bytes().all(|byte| byte.is_ascii_hexdigit()));
                assert_eq!(nonce.len(), 32);
                let seconds = time.parse::<u64>().unwrap();
                assert!(
                    std::time::UNIX_EPOCH
                        .elapsed()
                        .unwrap()
                        .as_secs()
                        .abs_diff(seconds)
                        < 30
                );
                nonces.push(nonce.to_owned());
                let authority = captured.header("host").join("");
                let uri = percent_encode(&format!("http://{authority}/a%2Fb"));
                let parameters = percent_encode(&format!(
                    "a2=r%20b&a3=2%20q&a3=a&b5=%3D%253D&c%40=&c2=&oauth_consumer_key=key%26%20id&oauth_nonce={nonce}&oauth_signature_method=HMAC-SHA1&oauth_timestamp={time}&oauth_token=tok%2F%E9%9B%AA&tag=%C3%A9%2B"
                ));
                let key = aws_lc_rs::hmac::Key::new(
                    aws_lc_rs::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
                    b"sign%26%24&t%20%2F",
                );
                let tag =
                    aws_lc_rs::hmac::sign(&key, format!("POST&{uri}&{parameters}").as_bytes());
                let valid = oauth_value(header, "oauth_signature")
                    == percent_encode(&general_purpose::STANDARD.encode(tag));
                assert_eq!(oauth_value(header, "oauth_consumer_key"), "key%26%20id");
                assert_eq!(oauth_value(header, "oauth_token"), "tok%2F%E9%9B%AA");
                assert!(!header.contains("must-be-replaced"));
                assert_eq!(valid, expected_valid);
                if valid {
                    ok()
                } else {
                    challenge("401 Unauthorized", &[DIGEST_MD5])
                }
            });
        }
        assert_ne!(nonces.first(), nonces.last());
    });

    let mut env = AppEnvironment {
        id: "oauth1".to_owned(),
        name: "Signing test".to_owned(),
        variables: Default::default(),
        secret_keys: Default::default(),
        is_active: true,
    };
    for (key, value) in [
        ("consumer_key", "key& id"),
        ("consumer_secret", "sign&$"),
        ("token", "tok/雪"),
        ("token_secret", "t /"),
        ("form_value", "2 q"),
        ("tag", "é+"),
    ] {
        env.variables.insert(key.to_owned(), value.to_owned());
    }
    let runner = Runner::new(
        ReqwestTransport::with_tls(TlsOptions::default()).unwrap(),
        SendOptions {
            timeout: Duration::from_secs(5),
            ..SendOptions::default()
        },
    );
    let good = HttpResponse::from(runner.execute(request.resolve(Some(&env))).await);
    assert_eq!(good.status, 200, "{:?}", good.error);
    env.variables
        .insert("consumer_secret".to_owned(), "wrong".to_owned());
    let denied = HttpResponse::from(runner.execute(request.resolve(Some(&env))).await);
    assert_eq!(denied.status, 401, "{:?}", denied.error);
    server.join().unwrap();
}

#[tokio::test]
async fn oauth1_authorization_stays_off_same_origin_and_cross_origin_redirects() {
    let (landing, last) = serve_once(ok());
    let (url, hops) = serve(vec![
        redirect("307 Temporary Redirect", "/next"),
        redirect("302 Found", &format!("{landing}/target")),
    ]);
    let mut request = post(format!("{url}/start"), BodyType::Text);
    request.auth_type = AuthType::OAuth1;
    "consumer".clone_into(&mut request.oauth1.consumer_key);
    "signing-secret".clone_into(&mut request.oauth1.consumer_secret);
    request.body = "value=unsigned".to_owned();
    let response = send_to_test_server(&request).await;
    assert_eq!(response.redirects.len(), 2);
    let [first, next]: [Captured; 2] = hops.join().unwrap().try_into().ok().unwrap();
    let [header] = first.header("authorization").try_into().unwrap();
    assert_eq!(oauth_value(header, "oauth_consumer_key"), "consumer");
    assert!(!header.contains("oauth_token"));
    assert!(next.header("authorization").is_empty());
    assert_eq!(next.body_text(), "value=unsigned");
    assert!(last.join().unwrap().header("authorization").is_empty());
}

#[tokio::test]
async fn oauth1_refuses_invalid_settings_before_opening_a_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut request = post(url.clone(), BodyType::None);
    request.auth_type = AuthType::OAuth1;
    "consumer".clone_into(&mut request.oauth1.consumer_key);
    assert_eq!(
        send(&request).await.error.as_deref(),
        Some("OAuth 1.0 requires a consumer key and consumer secret"),
    );
    "signing-secret".clone_into(&mut request.oauth1.consumer_secret);
    "orphan-secret".clone_into(&mut request.oauth1.token_secret);
    assert_eq!(
        send(&request).await.error.as_deref(),
        Some("OAuth 1.0 requires a token when a token secret is supplied"),
    );
    request.oauth1.token_secret.clear();
    request.url = format!("{url}?%6fauth_signature=previous");
    assert_eq!(
        send(&request).await.error.as_deref(),
        Some("OAuth 1.0 authentication parameters belong in the Authorization header"),
    );
    request.url = url;
    request.headers.push(KeyValue {
        key: "Host".to_owned(),
        value: "unrelated.test".to_owned(),
        ..KeyValue::new_empty()
    });
    assert_eq!(
        send(&request).await.error.as_deref(),
        Some("OAuth 1.0 requires an HTTP(S) URL and a matching Host header"),
    );
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}

#[tokio::test]
async fn digest_transport_failure_does_not_report_credentials_or_challenge_values() {
    let (url, server) = serve(vec![
        challenge("401 Unauthorized", &[DIGEST_SHA256]),
        Vec::new(),
    ]);
    let response = send(&digest_request(url)).await;
    let error = response.error.expect("the authenticated connection closed");
    for hidden in ["m3-user", "m3-pass", "sha-nonce", "lab,", "opaque="] {
        assert!(!error.contains(hidden));
    }
    let requests = server.join().unwrap();
    assert_eq!(requests[1].header("authorization").len(), 1);
}

#[tokio::test]
async fn multipart_carries_text_and_file_parts() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/upload"), BodyType::FormData);
    req.form_data_fields = vec![
        field("name", "rustman"),
        file("avatar", "avatar.png", b"fake png bytes", "image/png"),
    ];

    send_to_test_server(&req).await;
    let wire = server.join().unwrap();
    assert!(wire.header("content-type")[0].starts_with("multipart/form-data; boundary="));
    let body = wire.body_text();
    assert!(body.contains("name=\"name\"\r\n\r\nrustman\r\n"), "{body}");
    assert!(body.contains("filename=\"avatar.png\""), "{body}");
    assert!(
        body.contains("Content-Type: image/png\r\n\r\nfake png bytes"),
        "{body}"
    );
}

#[tokio::test]
async fn multiple_selected_files_stream_with_progress_and_original_names() {
    let files = TempDir::new("stream-upload");
    let first = files.path().join("first.bin");
    let second = files.path().join("second.bin");
    std::fs::write(&first, vec![b'1'; 96 * 1024]).unwrap();
    std::fs::write(&second, vec![b'2'; 80 * 1024]).unwrap();
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/upload"), BodyType::FormData);
    req.force_multipart = true;
    req.form_data_fields = vec![
        field("caption", "two files"),
        FormField {
            id: "first".into(),
            key: "one".into(),
            value: String::new(),
            field_type: FormFieldType::File,
            enabled: true,
            file_name: Some("first.bin".into()),
            file_data: None,
            mime_type: Some("application/octet-stream".into()),
        },
        FormField {
            id: "second".into(),
            key: "two".into(),
            value: String::new(),
            field_type: FormFieldType::File,
            enabled: true,
            file_name: Some("second.bin".into()),
            file_data: None,
            mime_type: Some("application/octet-stream".into()),
        },
    ];
    let progress = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = Arc::clone(&progress);
    let upload = RequestUpload::new(move |update| observed.lock().unwrap().push(update))
        .field("first".into(), first)
        .field("second".into(), second);
    let transport = ReqwestTransport::with_tls(TlsOptions::default())
        .unwrap()
        .with_upload(upload, tokio_util::sync::CancellationToken::new());
    let response = HttpResponse::from(
        Runner::new(
            transport,
            SendOptions {
                timeout: Duration::from_secs(5),
                ..SendOptions::default()
            },
        )
        .execute(req.resolve(None))
        .await,
    );
    assert_eq!(response.status, 200, "{:?}", response.error);
    let wire = server.join().unwrap();
    let body = wire.body_text();
    assert!(body.contains("filename=\"first.bin\""), "{body}");
    assert!(body.contains("filename=\"second.bin\""), "{body}");
    let progress = progress.lock().unwrap();
    let last = progress.last().unwrap();
    assert_eq!(last.sent, last.total);
    assert_eq!(last.total, (96 + 80) * 1024);
    assert!(
        progress
            .iter()
            .any(|step| step.sent > 0 && step.sent < step.total)
    );
}

#[tokio::test]
async fn raw_binary_streams_without_loading_the_file_in_memory() {
    let files = TempDir::new("binary-upload");
    let path = files.path().join("payload.bin");
    std::fs::write(&path, vec![7; 128 * 1024]).unwrap();
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/binary"), BodyType::Binary);
    req.body = "payload.bin".into();
    let progress = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = Arc::clone(&progress);
    let upload =
        RequestUpload::new(move |update| observed.lock().unwrap().push(update)).binary(path);
    let transport = ReqwestTransport::with_tls(TlsOptions::default())
        .unwrap()
        .with_upload(upload, tokio_util::sync::CancellationToken::new());
    let response = HttpResponse::from(
        Runner::new(
            transport,
            SendOptions {
                timeout: Duration::from_secs(5),
                ..SendOptions::default()
            },
        )
        .execute(req.resolve(None))
        .await,
    );
    assert_eq!(response.status, 200, "{:?}", response.error);
    let wire = server.join().unwrap();
    assert_eq!(wire.body, vec![7; 128 * 1024]);
    let progress = progress.lock().unwrap();
    assert_eq!(progress.last().unwrap().sent, 128 * 1024);
}

#[tokio::test]
async fn an_active_upload_can_be_cancelled_after_bytes_start_streaming() {
    let files = TempDir::new("cancel-upload");
    let path = files.path().join("large.bin");
    std::fs::write(&path, vec![9; 512 * 1024]).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut chunk = [0; 8192];
        while stream.read(&mut chunk).unwrap_or(0) > 0 {}
    });
    let cancel = tokio_util::sync::CancellationToken::new();
    let callback_cancel = cancel.clone();
    let upload = RequestUpload::new(move |progress| {
        if progress.sent > 0 {
            callback_cancel.cancel();
        }
    })
    .binary(path);
    let transport = ReqwestTransport::with_tls(TlsOptions::default())
        .unwrap()
        .with_upload(upload, cancel);
    let mut req = post(url, BodyType::Binary);
    req.body = "large.bin".into();
    let response = HttpResponse::from(
        Runner::new(
            transport,
            SendOptions {
                timeout: Duration::from_secs(5),
                ..SendOptions::default()
            },
        )
        .execute(req.resolve(None))
        .await,
    );
    assert!(
        response
            .error
            .as_deref()
            .is_some_and(|error| error.contains("Upload cancelled")),
        "{:?}",
        response.error
    );
    server.join().unwrap();
}

#[tokio::test]
async fn a_multipart_content_type_row_gives_way_to_the_form_s_own() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/upload"), BodyType::FormData);
    req.headers = vec![
        param("content-type", "Multipart/Form-Data"),
        param("X-Tag", "kept"),
    ];
    req.form_data_fields = vec![file("avatar", "avatar.png", b"png", "image/png")];

    send_to_test_server(&req).await;
    let wire = server.join().unwrap();
    let types = wire.header("content-type");
    assert_eq!(types.len(), 1, "{}", wire.head);
    assert!(types[0].starts_with("multipart/form-data; boundary="));
    assert_eq!(wire.header("x-tag"), ["kept"]);
}

#[tokio::test]
async fn file_parts_keep_their_mime_type() {
    const XLSX: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/upload"), BodyType::FormData);
    req.form_data_fields = vec![file("report", "report.xlsx", b"fake xlsx bytes", XLSX)];

    send_to_test_server(&req).await;
    let body = server.join().unwrap().body_text();
    assert!(body.contains(&format!("Content-Type: {XLSX}")), "{body}");
}

#[tokio::test]
async fn text_only_forms_are_urlencoded() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/login"), BodyType::FormData);
    req.form_data_fields = vec![field("conta", "sync_dep_1"), field("modulo", "SYNC")];

    send_to_test_server(&req).await;
    let wire = server.join().unwrap();
    assert_eq!(
        wire.header("content-type"),
        ["application/x-www-form-urlencoded"]
    );
    assert_eq!(wire.body_text(), "conta=sync_dep_1&modulo=SYNC");
}

#[tokio::test]
async fn explicit_multipart_sends_text_even_when_the_only_file_row_is_disabled() {
    let (url, server) = serve_once(ok());
    let mut req = post(url, BodyType::FormData);
    req.force_multipart = true;
    req.headers = vec![param("Content-Type", "application/x-www-form-urlencoded")];
    let mut disabled = file("avatar", "avatar.png", b"png", "image/png");
    disabled.enabled = false;
    req.form_data_fields = vec![field("name", "rustman +&"), disabled];

    send_to_test_server(&req).await;
    let wire = server.join().unwrap();
    let types = wire.header("content-type");
    assert_eq!(types.len(), 1, "{}", wire.head);
    let boundary = types[0]
        .strip_prefix("multipart/form-data; boundary=")
        .expect("the form supplies a multipart boundary");
    assert_eq!(
        wire.body_text(),
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\nrustman +&\r\n--{boundary}--\r\n"
        )
    );
}

#[tokio::test]
async fn urlencoded_body_encodes_values_and_omits_disabled_rows() {
    let (url, server) = serve_once(ok());
    let mut request = post(url, BodyType::UrlEncoded);
    request.force_multipart = true;
    let mut skipped = field("skip", "ignored");
    skipped.enabled = false;
    request.form_data_fields = vec![field("name", "你好 +&"), skipped, field("name", "second")];

    send_to_test_server(&request).await;
    let wire = server.join().unwrap();
    assert_eq!(
        wire.header("content-type"),
        ["application/x-www-form-urlencoded"]
    );
    assert_eq!(
        wire.body_text(),
        "name=%E4%BD%A0%E5%A5%BD+%2B%26&name=second"
    );
}

#[tokio::test]
async fn text_bodies_are_sent_as_plain_text() {
    let (url, server) = serve_once(ok());
    let mut req = post(url, BodyType::Text);
    req.body = "hello".to_owned();

    send_to_test_server(&req).await;
    let wire = server.join().unwrap();
    assert_eq!(wire.header("content-type"), ["text/plain"]);
    assert_eq!(wire.body_text(), "hello");
}

#[tokio::test]
async fn xml_and_html_bodies_reach_the_wire_with_their_content_types() {
    for (body_type, content_type, body) in [
        (BodyType::Xml, "application/xml", "<note>hi</note>"),
        (BodyType::Html, "text/html", "<p>hi</p>"),
    ] {
        let (url, server) = serve_once(ok());
        let mut req = post(url, body_type);
        req.body = body.to_owned();

        send_to_test_server(&req).await;
        let wire = server.join().unwrap();
        assert_eq!(wire.header("content-type"), [content_type]);
        assert_eq!(wire.body_text(), body);
    }
}

fn param(key: &str, value: &str) -> KeyValue {
    KeyValue {
        id: key.to_owned(),
        key: key.to_owned(),
        value: value.to_owned(),
        enabled: true,
    }
}

#[tokio::test]
async fn a_bare_flag_is_sent_without_an_equals_sign() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/a?stale=1#top"), BodyType::None);
    req.method = HttpMethod::Get;
    req.params = vec![param("debug", ""), param("", "v"), param("q", "a b")];
    req.auth_type = AuthType::ApiKey;
    "key".clone_into(&mut req.api_key_name);
    "k 1".clone_into(&mut req.api_key_value);
    req.api_key_location = ApiKeyLocation::Query;

    send_to_test_server(&req).await;
    assert_eq!(
        server.join().unwrap().target(),
        "/a?debug&=v&q=a%20b&key=k%201"
    );
}

#[tokio::test]
async fn params_are_sent_as_the_url_bar_writes_them() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/search"), BodyType::None);
    req.method = HttpMethod::Get;
    req.params = vec![
        param("q", "a b+c"),
        param("tag", "x&y=z#1"),
        param("note", "tab\there\n"),
    ];
    let shown = req.resolve(None).full_url();

    send_to_test_server(&req).await;
    let target = server.join().unwrap().target().to_owned();
    assert_eq!(
        target,
        "/search?q=a%20b%2Bc&tag=x%26y%3Dz%231&note=tab%09here%0A"
    );
    assert!(shown.ends_with(&target), "{shown} vs {target}");
}

#[tokio::test]
async fn a_url_without_params_gets_no_trailing_question_mark() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/plain"), BodyType::None);
    req.method = HttpMethod::Get;

    send_to_test_server(&req).await;
    assert_eq!(server.join().unwrap().target(), "/plain");
}

#[tokio::test]
async fn the_url_s_own_query_is_sent_as_written() {
    let (url, server) = serve_once(ok());
    let mut req = post(format!("{url}/a?x=1&flag#top"), BodyType::None);
    req.method = HttpMethod::Get;

    send_to_test_server(&req).await;
    assert_eq!(server.join().unwrap().target(), "/a?x=1&flag");
}

#[tokio::test]
async fn repeated_header_rows_are_all_sent() {
    let (url, server) = serve_once(ok());
    let mut req = post(url, BodyType::None);
    req.headers = ["a", "b"]
        .iter()
        .map(|v| KeyValue {
            id: (*v).to_owned(),
            key: "X-Tag".to_owned(),
            value: (*v).to_owned(),
            enabled: true,
        })
        .collect();

    send_to_test_server(&req).await;
    assert_eq!(server.join().unwrap().header("x-tag"), ["a", "b"]);
}

#[tokio::test]
async fn gzip_responses_are_decoded() {
    // gzip of `{"hello":"world"}`.
    const GZIPPED: [u8; 37] = [
        31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 171, 86, 202, 72, 205, 201, 201, 87, 178, 82, 42, 207,
        47, 202, 73, 81, 170, 5, 0, 209, 65, 9, 216, 17, 0, 0, 0,
    ];
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        GZIPPED.len()
    )
    .into_bytes();
    response.extend_from_slice(&GZIPPED);
    let (url, server) = serve_once(response);
    let mut req = post(url, BodyType::None);
    req.method = HttpMethod::Get;
    req.headers = vec![KeyValue {
        id: "1".to_owned(),
        key: "Accept-Encoding".to_owned(),
        value: "gzip, deflate, br, zstd".to_owned(),
        enabled: true,
    }];

    let response = send_to_test_server(&req).await;
    let wire = server.join().unwrap();
    assert_eq!(wire.header("accept-encoding"), ["gzip, deflate, br, zstd"]);
    assert_eq!(response.body, r#"{"hello":"world"}"#);
    assert_eq!(response.body_size, 17);
    assert_eq!(response.headers["content-encoding"], "gzip");
    assert_eq!(response.headers["content-length"], "37");
}

#[tokio::test]
async fn every_decoded_encoding_is_asked_for_by_default() {
    let (url, server) = serve_once(ok());
    let mut req = post(url, BodyType::None);
    req.method = HttpMethod::Get;

    send_to_test_server(&req).await;
    assert_eq!(
        server.join().unwrap().header("accept-encoding"),
        ["zstd,gzip,deflate,br"]
    );
}

#[tokio::test]
async fn binary_bodies_are_kept_as_bytes() {
    let mut response =
        b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 4\r\nConnection: close\r\n\r\n"
            .to_vec();
    response.extend_from_slice(&[0x89, b'P', 0xff, 0x00]);
    let (url, server) = serve_once(response);
    let mut req = post(url, BodyType::None);
    req.method = HttpMethod::Get;

    let response = send_to_test_server(&req).await;
    server.join().unwrap();
    assert!(response.is_binary);
    assert!(response.body.is_empty());
    assert_eq!(response.body_size, 4);
    assert_eq!(
        response.binary_data.as_deref(),
        Some(&[0x89, b'P', 0xff, 0x00][..])
    );
    assert_eq!(response.headers["content-type"], "image/png");
}

fn ok_saying(body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// With `HTTP_PROXY` set, requests go through the proxy, except to the
/// user's own machine: a proxy can't reach it, and browsers never send
/// loopback through one. The environment is set for a child run of this
/// test only, so no other test sees it.
#[tokio::test]
async fn loopback_skips_the_environment_s_proxy_and_other_hosts_use_it() {
    const CHILD: &str = "RUSTMAN_TEST_PROXY_CHILD";
    let get = |url: String| {
        let mut req = post(url, BodyType::None);
        req.method = HttpMethod::Get;
        req
    };
    if std::env::var_os(CHILD).is_some() {
        let (direct, server) = serve_once(ok_saying("direct"));
        let response = send(&get(format!("{direct}/local"))).await;
        assert_eq!(response.body, "direct", "{:?}", response.error);
        server.join().unwrap();
        let response = send(&get("http://proxied.invalid/remote".to_owned())).await;
        assert_eq!(response.body, "via proxy", "{:?}", response.error);
        return;
    }
    let (proxy, proxied) = serve_once(ok_saying("via proxy"));
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "loopback_skips_the_environment_s_proxy_and_other_hosts_use_it",
            "--exact",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env("HTTP_PROXY", &proxy);
    for name in [
        "NO_PROXY",
        "no_proxy",
        "ALL_PROXY",
        "all_proxy",
        "http_proxy",
        "REQUEST_METHOD",
    ] {
        child.env_remove(name);
    }
    let output = child.output().unwrap();
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{report}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        report.contains("1 passed"),
        "the child ran no test: {report}"
    );
    assert_eq!(
        proxied.join().unwrap().target(),
        "http://proxied.invalid/remote"
    );
}

/// A closed port on localhost must fail at the socket, not be sent through the
/// system proxy: a proxy answers 502 after its own timeout and hides the real
/// "connection refused". This catches the regression on machines with a
/// system proxy configured.
#[tokio::test]
async fn a_closed_loopback_port_is_refused_not_proxied() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut request = post(format!("http://localhost:{port}/down"), BodyType::None);
    request.method = HttpMethod::Get;
    let response = send(&request).await;
    let error = response
        .error
        .expect("a closed local port must fail, not return a proxy's 502");
    assert!(
        error.to_ascii_lowercase().contains("connection refused"),
        "{error}"
    );
}

#[tokio::test]
async fn sse_events_arrive_before_the_stream_closes() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (event_tx, event_rx) = mpsc::channel();
    let (ack_tx, ack_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let mut socket = accept_within(&listener, Duration::from_secs(5));
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        let mut chunk = [0; 1024];
        while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
            let read = socket.read(&mut chunk).unwrap();
            assert!(read > 0);
            request.extend_from_slice(&chunk[..read]);
        }
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
            )
            .unwrap();
        socket.flush().unwrap();
        // This connection stays open until the first event was observed.
        ack_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        socket
            .write_all(
                b"event: content_block_delta\ndata: {\"delta\":{\"text\":\" World\"}}\n\ndata: [DONE]\n\n",
            )
            .unwrap();
    });

    let options = SseOptions::new(move |update| {
        let is_event = matches!(update, SseUpdate::Event(_));
        let _ = event_tx.send(update);
        if is_event {
            let _ = ack_tx.send(());
        }
    });
    let transport = ReqwestTransport::with_tls(TlsOptions::default())
        .unwrap()
        .with_sse(options, tokio_util::sync::CancellationToken::new());
    let runner = Runner::new(
        transport,
        SendOptions {
            timeout: Duration::from_secs(5),
            ..SendOptions::default()
        },
    );
    let mut request = post(url, BodyType::None);
    request.method = HttpMethod::Get;
    let response = HttpResponse::from(runner.execute(request.resolve(None)).await);
    assert_eq!(response.status, 200, "{:?}", response.error);

    assert!(matches!(
        event_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        SseUpdate::Connected { status: 200, .. }
    ));
    let first = event_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let SseUpdate::Event(first) = first else {
        panic!("expected the first event, got {first:?}");
    };
    assert!(first.data.contains("Hello"));
    server.join().unwrap();
    let rest: Vec<_> = event_rx.try_iter().collect();
    assert!(rest.iter().any(|update| {
        matches!(
            update,
            SseUpdate::Event(event)
                if event.event.as_deref() == Some("content_block_delta")
                    && event.data.contains("World")
        )
    }));
    assert!(
        rest.iter()
            .any(|update| matches!(update, SseUpdate::Event(event) if event.data == "[DONE]"))
    );
    assert!(
        rest.iter()
            .any(|update| matches!(update, SseUpdate::Ended { events: 3, .. }))
    );
}

#[tokio::test]
async fn sse_keeps_reading_past_the_body_preview_limit() {
    const FILLER_BYTES: usize = 11 * 1024 * 1024;
    const PREVIEW_BYTES: usize = 4096;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (event_tx, event_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let mut socket = accept_within(&listener, SERVER_PATIENCE);
        socket.set_read_timeout(Some(SERVER_PATIENCE)).unwrap();
        socket.set_write_timeout(Some(SERVER_PATIENCE)).unwrap();
        let mut request = Vec::new();
        let mut chunk = [0; 1024];
        while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
            let read = socket.read(&mut chunk).unwrap();
            assert!(read > 0, "the client closed before sending its request");
            request.extend_from_slice(&chunk[..read]);
        }
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        let filler_line = b": padding\n";
        let filler_chunk = filler_line.repeat(16 * 1024);
        let mut written = 0;
        while written < FILLER_BYTES {
            let remaining = FILLER_BYTES - written;
            let n = remaining.min(filler_chunk.len());
            socket.write_all(&filler_chunk[..n]).unwrap();
            written += n;
        }
        // Dispatch one bounded filler event, then the marker. If the client
        // stopped at the ordinary preview limit, this write would time out.
        // The filler length can end mid-line, so the first newline completes
        // it and the second dispatches the bounded filler event.
        socket.write_all(b"\n\n").unwrap();
        socket.write_all(b"data: FINAL-MARKER\n\n").unwrap();
        socket.flush().unwrap();
    });

    let options = SseOptions::new(move |update| {
        let _ = event_tx.send(update);
    })
    .with_limits(2, 96)
    .with_stream_limit(1024);
    let transport = ReqwestTransport::with_tls(TlsOptions::default())
        .unwrap()
        .with_sse(options, tokio_util::sync::CancellationToken::new());
    let runner = Runner::new(
        transport,
        SendOptions {
            body_limit: PREVIEW_BYTES,
            timeout: Duration::from_secs(30),
            ..SendOptions::default()
        },
    );
    let mut request = post(url, BodyType::None);
    request.method = HttpMethod::Get;
    let response = HttpResponse::from(runner.execute(request.resolve(None)).await);
    assert_eq!(response.status, 200, "{:?}", response.error);
    assert_eq!(
        response.body_size,
        FILLER_BYTES + b"\n\n".len() + b"data: FINAL-MARKER\n\n".len()
    );
    assert!(response.body_stored);
    assert!(response.body.len() <= PREVIEW_BYTES);

    assert!(matches!(
        event_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        SseUpdate::Connected { status: 200, .. }
    ));
    server.join().unwrap();
    let rest: Vec<_> = event_rx.try_iter().collect();
    assert!(
        rest.first()
            .is_some_and(|update| matches!(update, SseUpdate::Event(_)))
    );
    assert!(
        rest[1..].iter().any(|update| {
            matches!(
                update,
                SseUpdate::Event(event) if event.data == "FINAL-MARKER"
            )
        }),
        "{rest:#?}"
    );
    assert!(rest.iter().any(|update| {
        matches!(
            update,
            SseUpdate::Event(event) if event.raw.len() <= 96
        )
    }));
    assert!(
        rest.iter()
            .any(|update| matches!(update, SseUpdate::Ended { events: 2, .. }))
    );
}

#[tokio::test]
async fn an_open_sse_stream_stops_immediately_when_cancelled() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel();
    let (close_tx, close_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let mut socket = accept_within(&listener, SERVER_PATIENCE);
        socket.set_read_timeout(Some(SERVER_PATIENCE)).unwrap();
        let mut request = Vec::new();
        let mut chunk = [0_u8; 1024];
        while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
            let read = socket.read(&mut chunk).unwrap();
            assert!(read > 0);
            request.extend_from_slice(&chunk[..read]);
        }
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: open\n\n",
            )
            .unwrap();
        socket.flush().unwrap();
        close_rx.recv_timeout(SERVER_PATIENCE).unwrap();
    });

    let options = SseOptions::new(move |update| {
        let _ = event_tx.send(update);
    });
    let cancel = tokio_util::sync::CancellationToken::new();
    let transport = ReqwestTransport::with_tls(TlsOptions::default())
        .unwrap()
        .with_sse(options, cancel.clone());
    let runner = Runner::new(
        transport,
        SendOptions {
            timeout: Duration::from_secs(30),
            ..SendOptions::default()
        },
    );
    let mut request = post(url, BodyType::None);
    request.method = HttpMethod::Get;
    let task =
        tokio::spawn(
            async move { HttpResponse::from(runner.execute(request.resolve(None)).await) },
        );
    let update = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(update, SseUpdate::Connected { status: 200, .. }));
    let update = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(update, SseUpdate::Event(_)));
    let started = Instant::now();
    cancel.cancel();
    let response = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .unwrap()
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(
        response
            .error
            .as_deref()
            .is_some_and(|error| error.contains("ended by user")),
        "{:?}",
        response.error
    );
    close_tx.send(()).unwrap();
    server.join().unwrap();
}

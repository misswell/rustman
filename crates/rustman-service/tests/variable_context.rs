use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use rustman_core::domain::collection::SavedRequest;
use rustman_core::domain::environment::AppEnvironment;
use rustman_core::domain::request::{AuthType, BodyType, HttpMethod, KeyValue};
use rustman_core::store::Change;
use rustman_core::variables::{VariableIssue, Variables};
use rustman_service::{Origin, SendRequestOptions, Service, ServiceSettings};
use rustman_testkit::serve_once;
use tokio_util::sync::CancellationToken;

fn row(key: &str, value: &str) -> KeyValue {
    KeyValue {
        id: key.into(),
        key: key.into(),
        value: value.into(),
        enabled: true,
    }
}

fn environment() -> AppEnvironment {
    AppEnvironment {
        id: "dev".into(),
        name: "dev".into(),
        is_active: true,
        variables: [
            ("hidden".into(), "private+value".into()),
            ("alias".into(), "via-{{hidden}}".into()),
            ("cycle".into(), "{{other}}".into()),
            ("other".into(), "{{cycle}}".into()),
            ("unused".into(), "{{unknown}}".into()),
        ]
        .into(),
        secret_keys: ["hidden".into()].into(),
    }
}

#[tokio::test]
async fn invalid_active_fields_fail_before_connect_and_history() {
    let service = Service::in_memory(ServiceSettings::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut request = SavedRequest::new_in("c".into(), "blocked".into());
    request.url = format!(
        "http://{}/{{{{missing_url}}}}",
        listener.local_addr().unwrap()
    );
    request.headers.push(row("X-Example", "{{missing_header}}"));
    request.params.push(row("param", "{{cycle}}"));
    request.body_type = BodyType::Text;
    request.body = "{{$unsupported}}".into();
    request.auth_type = AuthType::Bearer;
    request.bearer_token = "{{missing_auth}}".into();
    request.pre_request_script = "print(env(\"alias\"))".into();
    let outcome = service
        .send_draft(
            request,
            Some(environment()),
            SendRequestOptions::recording(),
            CancellationToken::new(),
            Origin::Gui,
        )
        .await
        .unwrap();
    let error = outcome.response.error.unwrap();
    for name in [
        "missing_url",
        "missing_header",
        "$unsupported",
        "missing_auth",
    ] {
        assert!(error.contains(name), "{error}");
    }
    assert!(
        outcome
            .variable_issues
            .iter()
            .any(|issue| matches!(issue, VariableIssue::Cycle { .. }))
    );
    assert!(!error.contains("unknown"));
    assert!(outcome.history.is_none());
    assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
}

#[tokio::test]
async fn scripts_and_wire_share_the_winning_scopes_and_actual_dynamic_body() {
    let service = Service::in_memory(ServiceSettings::default()).unwrap();
    let (url, server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let mut request = SavedRequest::new_in("c".into(), "dynamic".into());
    request.method = HttpMethod::Post;
    request.url = format!("{url}/{{{{alias}}}}/{{{{$timestamp}}}}");
    request.headers = vec![
        row("X-Override", "{{winner}}"),
        KeyValue {
            enabled: false,
            ..row("unused", "{{missing}}")
        },
    ];
    request.params.push(row("q", "{{alias}}"));
    request.auth_type = AuthType::Bearer;
    request.bearer_token = "{{alias}}".into();
    request.body_type = BodyType::Text;
    request.body = "{{$guid}}".into();
    request.pre_request_script = r#"set_header("X-Script", env("winner"))
set_header("X-Encoded", base64_encode(env("hidden")))
print(env("alias"))
print(base64_encode(env("hidden")))
set_env("copied", env("alias"))"#
        .into();
    request.test_script = r#"print(body())
test("winner", env("winner") == "local")"#
        .into();
    let options = SendRequestOptions {
        local_variables: Variables::from_pairs([("winner".into(), "local".into())]),
        iteration_variables: Variables::from_pairs([("winner".into(), "iteration".into())]),
        ..SendRequestOptions::default()
    };
    let outcome = service
        .send_draft(
            request,
            Some(environment()),
            options,
            CancellationToken::new(),
            Origin::Gui,
        )
        .await
        .unwrap();
    assert!(outcome.variable_issues.is_empty());
    assert_eq!(outcome.response.status, 200, "{:?}", outcome.response.error);
    let wire = server.join().unwrap();
    let (head, body) = wire.split_once("\r\n\r\n").unwrap();
    assert!(uuid::Uuid::parse_str(body).is_ok());
    assert!(head.starts_with("POST /via-private+value/"));
    assert!(!head.contains("{{"));
    let lower = head.to_ascii_lowercase();
    let encoded_secret = [
        STANDARD.encode("private+value"),
        STANDARD_NO_PAD.encode("private+value"),
        URL_SAFE.encode("private+value"),
        URL_SAFE_NO_PAD.encode("private+value"),
    ]
    .into_iter()
    .find(|encoded| lower.contains(&encoded.to_ascii_lowercase()))
    .expect("script-derived encoding reaches the wire");
    for expected in [
        "x-override: local",
        "x-script: local",
        "authorization: bearer via-private+value",
    ] {
        assert!(lower.contains(expected), "missing {expected}: {lower}");
    }
    assert!(lower.contains("x-encoded:"));
    assert!(
        outcome
            .logs
            .iter()
            .all(|log| !log.text.eq_ignore_ascii_case(&encoded_secret))
    );
    assert!(outcome.tests[0].passed);
    assert!(!outcome.url.contains("private"));
    assert!(outcome.logs.iter().all(|log| !log.text.contains("private")));
    assert!(
        outcome
            .request
            .headers
            .iter()
            .all(|header| !header.value.eq_ignore_ascii_case(&encoded_secret))
    );
    let env = outcome.environment.unwrap();
    assert!(env.secret_keys.contains("copied"));
    assert!(!env.variables.contains_key("winner"));
    assert_eq!(env.variables["alias"], "via-{{hidden}}");
}

#[tokio::test]
async fn rpc_masks_transitive_echoes_in_results_history_and_response_cache() {
    let service = Service::in_memory(ServiceSettings::default()).unwrap();
    let body = r#"{"echo":"via-private+value"}"#;
    let (url, server) = serve_once(format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()
    ).into_bytes());
    let collection = service
        .create_collection("sample", Origin::Mcp)
        .await
        .unwrap();
    let mut request = SavedRequest::new_in(collection.id, "sample".into());
    request.url = format!("{url}/{{{{alias}}}}");
    request.pre_request_script = r#"set_header("X-Copy", env("alias"))
print(env("alias"))"#
        .into();
    let id = request.id.clone();
    service
        .apply(
            vec![
                Change::PutEnvironment(environment()),
                Change::PutRequest(Box::new(request)),
            ],
            Origin::Mcp,
        )
        .await
        .unwrap();
    for method in ["requests.send", "requests.last_response"] {
        let shown = rustman_service::rpc::dispatch(&service, method, serde_json::json!({"id":id}))
            .await
            .unwrap();
        assert!(!shown.to_string().contains("private"));
    }
    assert!(server.join().unwrap().contains("via-private+value"));
}

#[tokio::test]
async fn live_sse_updates_reuse_sensitive_variable_redaction() {
    let service = Service::in_memory(ServiceSettings::default()).unwrap();
    let body = "event: private+value\ndata: via-private+value\n\n";
    let (url, server) = serve_once(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes(),
    );
    let updates = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&updates);
    let sse = rustman_http::SseOptions::new(move |update| sink.lock().unwrap().push(update));
    let mut request = SavedRequest::new_in("c".into(), "stream".into());
    request.url = format!("{url}/{{{{alias}}}}");
    let outcome = service
        .send_draft(
            request,
            Some(environment()),
            SendRequestOptions {
                sse: Some(sse),
                ..SendRequestOptions::default()
            },
            CancellationToken::new(),
            Origin::Gui,
        )
        .await
        .unwrap();
    assert_eq!(outcome.response.status, 200);
    let updates = updates.lock().unwrap();
    assert!(
        !updates
            .iter()
            .any(|update| format!("{update:?}").contains("private"))
    );
    assert!(server.join().unwrap().contains("via-private+value"));
}

#[tokio::test]
async fn imported_collection_variables_resolve_with_environment_overrides() {
    let service = Service::in_memory(ServiceSettings::default()).unwrap();
    let (url, server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let outcome = rustman_formats::import::postman::import(
        r#"{"info":{"name":"Scoped","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[
          {"key":"scope","value":"collection"},
          {"key":"fallback","value":"collection-secret","type":"secret"},
          {"key":"disabled","value":"not-used","disabled":true}
        ],"item":[]}"#,
    )
    .unwrap();
    assert!(outcome.environments.is_empty());
    let collection = outcome.collections[0].collection.clone();
    let collection_id = collection.id.clone();
    let mut request = SavedRequest::new_in(collection_id.clone(), "scoped".into());
    request.url = format!("{url}/{{{{scope}}}}/{{{{fallback}}}}");
    let request_id = request.id.clone();
    let environment = AppEnvironment {
        id: "environment".into(),
        name: "Environment".into(),
        variables: [("scope".into(), "environment".into())].into(),
        secret_keys: Default::default(),
        is_active: true,
    };
    service
        .apply(
            vec![
                Change::PutCollection(collection),
                Change::PutEnvironment(environment),
                Change::PutRequest(Box::new(request)),
            ],
            Origin::Mcp,
        )
        .await
        .unwrap();

    let outcome = service
        .send_request(
            &request_id,
            SendRequestOptions::recording(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert_eq!(outcome.response.status, 200, "{:?}", outcome.response.error);
    assert!(outcome.variable_issues.is_empty());
    assert!(!outcome.url.contains("collection-secret"));
    let wire = server.join().unwrap();
    assert!(
        wire.starts_with("GET /environment/collection-secret "),
        "{wire}"
    );
}

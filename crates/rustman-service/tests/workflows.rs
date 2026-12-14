use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

use rustman_service::{Origin, RunOptions, Service, validate_openapi};
use rustman_testkit::{TempDir, serve_ntlm, serve_once};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

async fn reopen_service(dir: &std::path::Path) -> Service {
    for _ in 0..50 {
        match Service::open_owned(dir).await {
            Ok(service) => return service,
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
    Service::open_owned(dir).await.unwrap()
}

async fn wait_for(service: &Service, run_id: &str) -> rustman_service::RunState {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let state = service.run_state(run_id).expect("run state");
        if state.status != "running" {
            return state;
        }
        assert!(Instant::now() < deadline, "run did not finish: {state:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn wait_for_count(
    service: &Service,
    run_id: &str,
    completed: usize,
) -> rustman_service::RunState {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let state = service.run_state(run_id).expect("run state");
        if state.completed >= completed {
            return state;
        }
        assert!(
            Instant::now() < deadline,
            "run did not reach {completed} completed requests: {state:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn gated_server(
    requests: usize,
) -> (
    String,
    Arc<AtomicUsize>,
    mpsc::UnboundedSender<()>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let accepted = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&accepted);
    let (release, mut released) = mpsc::unbounded_channel();
    let server = tokio::spawn(async move {
        for _ in 0..requests {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            counted.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0_u8; 4096];
            let _ = stream.read(&mut buf).await;
            let Some(()) = released.recv().await else {
                return;
            };
            let _ = stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}",
                )
                .await;
        }
    });
    (url, accepted, release, server)
}

#[tokio::test]
async fn oauth1_credentials_work_for_saved_and_raw_rpc_sends_with_private_outputs() {
    use rustman_formats::import::{ExportOptions, native_export, native_import};
    use rustman_service::rpc::dispatch;

    let dir = TempDir::new("service-oauth1");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let collection = service
        .create_collection("OAuth 1.0", Origin::Mcp)
        .await
        .unwrap();
    let ok = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let (url, saved_server) = serve_once(ok);
    let (raw_url, raw_server) = serve_once(ok);
    let credentials = json!({
        "consumer_key": "{{oauth_consumer}}",
        "consumer_secret": "fixture-oauth-consumer-secret",
        "token": "fixture-oauth-token",
        "token_secret": "fixture-oauth-token-secret",
    });
    let created = dispatch(
        &service,
        "requests.create",
        json!({
            "collection_id": collection.id,
            "url": url,
            "auth_type": "oauth1",
            "oauth1": credentials,
        }),
    )
    .await
    .unwrap();
    let id = created["id"].as_str().unwrap();
    service.flush().await.unwrap();
    drop(service);
    let reopened = reopen_service(dir.path()).await;
    let stored = reopened.get_request(id).unwrap();
    assert_eq!(serde_json::to_value(&stored.oauth1).unwrap(), credentials);

    let sent = dispatch(
        &reopened,
        "requests.send",
        json!({
            "id": id, "variables": { "oauth_consumer": "saved-consumer" },
        }),
    )
    .await
    .unwrap();
    let raw = dispatch(&reopened, "requests.send_raw", json!({
        "url": raw_url, "method": "GET", "auth_type": "oauth1",
        "oauth1": { "consumer_key": "raw-consumer", "consumer_secret": "fixture-oauth-raw-secret" },
    })).await.unwrap();
    assert_eq!(sent["response"]["status"], 200, "{sent}");
    assert_eq!(raw["response"]["status"], 200, "{raw}");
    let headers = [
        (saved_server.join().unwrap(), "saved-consumer"),
        (raw_server.join().unwrap(), "raw-consumer"),
    ];
    for (head, consumer) in headers {
        assert!(head.lines().any(|line| line.starts_with(&format!(
            "authorization: OAuth oauth_consumer_key=\"{consumer}\","
        ))));
    }
    let tree = reopened.collection_tree(&collection.id).unwrap();
    let exported = native_export(&tree, ExportOptions::default());
    let [imported]: [_; 1] = native_import(&exported).unwrap().try_into().ok().unwrap();
    let redacted = &imported.requests[0];
    assert_eq!(redacted.auth_type, stored.auth_type);
    assert_eq!(redacted.oauth1.consumer_key, "{{oauth_consumer}}");
    assert!(redacted.oauth1.consumer_secret.is_empty());
    assert!(redacted.oauth1.token.is_empty());
    assert!(redacted.oauth1.token_secret.is_empty());
    let curl = reopened.export_curl(id, None, false).unwrap();
    for result in [
        created.to_string(),
        sent.to_string(),
        raw.to_string(),
        exported,
        curl,
    ] {
        assert!(!result.contains("fixture-oauth-"));
        assert!(!result.contains("oauth_signature"));
    }
}

#[tokio::test]
async fn curl_round_trips_through_a_saved_request() {
    let dir = TempDir::new("service-curl");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let imported = service
        .import_curl(
            "curl -X POST 'https://api.test/users' -H 'Content-Type: application/json' -d '{\"name\":\"Ada\"}'",
            None,
            Some("Create user"),
            Origin::Mcp,
        )
        .await
        .unwrap();
    let id = imported["request"]["id"].as_str().unwrap().to_owned();
    let request = service.get_request(&id).unwrap();
    assert_eq!(request.name, "Create user");
    assert_eq!(request.url, "https://api.test/users");
    assert_eq!(
        request.body_type,
        rustman_core::domain::request::BodyType::Json
    );

    let command = service.export_curl(&id, None, false).unwrap();
    assert!(command.contains("https://api.test/users"));
    assert!(command.contains("POST"));
}

#[tokio::test]
async fn default_curl_export_masks_credentials_resolved_from_unmarked_variables() {
    let service = Service::in_memory(rustman_service::ServiceSettings::default()).unwrap();
    let collection = service
        .create_collection("Private auth", Origin::Mcp)
        .await
        .unwrap();
    let environment = service
        .create_environment(
            "Private env",
            [("login".to_owned(), "opaque-token-value".to_owned())].into(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    let request = rustman_service::rpc::dispatch(
        &service,
        "requests.create",
        json!({
            "collection_id": collection.id,
            "name": "Private request",
            "url": "https://api.test/private",
            "auth_type": "bearer",
            "bearer_token": "{{login}}"
        }),
    )
    .await
    .unwrap();

    let command = service
        .export_curl(
            request["id"].as_str().unwrap(),
            Some(&environment.id),
            false,
        )
        .unwrap();
    assert!(!command.contains("opaque-token-value"), "{command}");
    assert!(command.contains("***"), "{command}");
}

#[tokio::test]
async fn curl_import_preserves_xml_and_html_body_modes() {
    let dir = TempDir::new("service-curl-structured-text");
    let service = Service::open_owned(dir.path()).await.unwrap();
    for (content_type, body, expected) in [
        (
            "application/xml",
            "<note>hello</note>",
            rustman_core::domain::request::BodyType::Xml,
        ),
        (
            "application/xhtml+xml",
            "<p>hello</p>",
            rustman_core::domain::request::BodyType::Html,
        ),
    ] {
        let command = format!(
            "curl -X POST 'https://api.test/render' -H 'Content-Type: {content_type}' -d '{body}'"
        );
        let imported = service
            .import_curl(&command, None, Some("Structured body"), Origin::Mcp)
            .await
            .unwrap();
        let id = imported["request"]["id"].as_str().unwrap();
        let request = service.get_request(id).unwrap();
        assert_eq!(request.body_type, expected);

        let exported = service.export_curl(id, None, false).unwrap();
        assert!(exported.contains(content_type), "{exported}");
        assert!(exported.contains(body), "{exported}");
    }
}

#[tokio::test]
async fn curl_digest_import_keeps_credentials_private() {
    let dir = TempDir::new("service-curl-digest");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let imported = service
        .import_curl(
            "curl --digest --user 'ada:fixture-pass' https://api.test/users",
            None,
            None,
            Origin::Mcp,
        )
        .await
        .unwrap();
    let id = imported["request"]["id"].as_str().unwrap();
    let request = service.get_request(id).unwrap();
    assert_eq!(
        request.auth_type,
        rustman_core::domain::request::AuthType::Digest
    );
    assert_eq!(request.digest_pass, "fixture-pass");
    assert_eq!(imported["request"]["digest_pass"], "***");
    let command = service.export_curl(id, None, false).unwrap();
    assert!(command.contains("--digest"));
    assert!(!command.contains("fixture-pass"));
}

#[tokio::test]
async fn curl_ntlm_import_keeps_credentials_private_and_export_explains_the_limit() {
    let dir = TempDir::new("service-curl-ntlm");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let imported = service
        .import_curl(
            r"curl --ntlm -u 'CORP\alice:ntlm-private-pass' https://api.test/users",
            None,
            None,
            Origin::Mcp,
        )
        .await
        .unwrap();
    let id = imported["request"]["id"].as_str().unwrap();
    let request = service.get_request(id).unwrap();
    assert_eq!(
        (
            request.auth_type.clone(),
            request.ntlm_user.as_str(),
            request.ntlm_pass.as_str(),
            request.ntlm_domain.as_str(),
        ),
        (
            rustman_core::domain::request::AuthType::Ntlm,
            "alice",
            "ntlm-private-pass",
            "CORP",
        ),
    );
    assert_eq!(imported["request"]["ntlm_pass"], "***");
    assert_eq!(
        service
            .export_curl(id, None, false)
            .unwrap_err()
            .to_string(),
        "cURL export is unavailable for NTLM requests",
    );
    assert!(!imported.to_string().contains("ntlm-private-pass"));
}

#[tokio::test]
async fn ntlm_saved_and_raw_sends_share_the_authenticated_transport_with_private_outputs() {
    use rustman_service::rpc::dispatch;

    let dir = TempDir::new("service-ntlm");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let collection = service
        .create_collection("NTLM", Origin::Mcp)
        .await
        .unwrap();
    let (saved_url, saved_server) = serve_ntlm("alice", "CORP", "ntlm-private-pass");
    let (raw_url, raw_server) = serve_ntlm("bob", "LAB", "raw-pass");
    let created = dispatch(
        &service,
        "requests.create",
        json!({
            "collection_id": collection.id,
            "name": "private",
            "url": saved_url,
            "auth_type": "ntlm",
            "ntlm_user": "alice",
            "ntlm_pass": "ntlm-private-pass",
            "ntlm_domain": "CORP",
        }),
    )
    .await
    .unwrap();
    let id = created["id"].as_str().unwrap();
    let sent = dispatch(&service, "requests.send", json!({"id": id}))
        .await
        .unwrap();
    let raw = dispatch(
        &service,
        "requests.send_raw",
        json!({
            "url": raw_url,
            "method": "GET",
            "auth_type": "ntlm",
            "ntlm_user": "bob",
            "ntlm_pass": "raw-pass",
            "ntlm_domain": "LAB",
        }),
    )
    .await
    .unwrap();

    assert_eq!(sent["response"]["status"], 200, "{sent}");
    assert_eq!(raw["response"]["status"], 200, "{raw}");
    assert!(
        saved_server.join().unwrap().requests[2]
            .lines()
            .any(|line| line
                .to_ascii_lowercase()
                .starts_with("authorization: ntlm ")),
    );
    assert!(raw_server.join().unwrap().requests[2].lines().any(|line| {
        line.to_ascii_lowercase()
            .starts_with("authorization: ntlm ")
    }),);
    assert_eq!(created["ntlm_user"], "alice");
    assert_eq!(created["ntlm_pass"], "***");
    assert_eq!(created["ntlm_domain"], "CORP");
    let curl = service
        .export_curl(id, None, false)
        .unwrap_err()
        .to_string();
    assert!(curl.contains("unavailable for NTLM"));
    for output in [created.to_string(), sent.to_string(), raw.to_string(), curl] {
        assert!(!output.contains("ntlm-private-pass"));
        assert!(!output.contains("raw-pass"));
    }
}

#[tokio::test]
async fn aws_sigv4_saved_and_raw_sends_share_signing_and_private_outputs() {
    use rustman_service::rpc::dispatch;

    let dir = TempDir::new("service-aws-sigv4");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let collection = service.create_collection("AWS", Origin::Mcp).await.unwrap();
    let ok = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let (saved_url, saved_server) = serve_once(ok);
    let (raw_url, raw_server) = serve_once(ok);
    let credentials = json!({
        "access_key": "AKIDEXAMPLE",
        "secret_key": "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
        "session_token": "session-token",
        "region": "us-east-1",
        "service": "execute-api",
    });
    let created = dispatch(
        &service,
        "requests.create",
        json!({
            "collection_id": collection.id,
            "name": "signed",
            "url": saved_url,
            "auth_type": "aws-sigv4",
            "aws_sigv4": credentials,
        }),
    )
    .await
    .unwrap();
    let id = created["id"].as_str().unwrap();
    let sent = dispatch(&service, "requests.send", json!({"id": id}))
        .await
        .unwrap();
    let raw = dispatch(
        &service,
        "requests.send_raw",
        json!({
            "url": raw_url,
            "method": "GET",
            "auth_type": "aws-sigv4",
            "aws_sigv4": {
                "access_key": "rawaccessid",
                "secret_key": "rawsecret",
                "session_token": "raw-token",
                "region": "eu-west-1",
                "service": "s3",
            },
        }),
    )
    .await
    .unwrap();

    for (result, server, region) in [
        (&sent, saved_server, "us-east-1"),
        (&raw, raw_server, "eu-west-1"),
    ] {
        assert_eq!(result["response"]["status"], 200, "{result}");
        let wire = server.join().unwrap();
        assert!(
            wire.lines()
                .any(|line| line.starts_with("authorization: AWS4-HMAC-SHA256 Credential=")),
            "{wire}"
        );
        assert!(wire.contains(&format!("{region}/")), "{wire}");
        assert!(wire.contains("x-amz-security-token: "));
    }

    for output in [created.to_string(), sent.to_string(), raw.to_string()] {
        for secret in [
            "AKIDEXAMPLE",
            "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
            "session-token",
            "rawaccessid",
            "rawsecret",
            "raw-token",
        ] {
            assert!(
                !output.contains(secret),
                "private output leaked {secret}: {output}"
            );
        }
    }
    assert_eq!(created["aws_sigv4"]["access_key"], "***");
    assert_eq!(created["aws_sigv4"]["secret_key"], "***");
    assert_eq!(created["aws_sigv4"]["session_token"], "***");
}

#[tokio::test]
async fn postman_migration_survives_reopening_and_respects_export_permissions() {
    let dir = TempDir::new("service-postman-migration");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let document =
        include_str!("../../../tests/fixtures/postman/migration.postman_collection.json");
    let summary = service
        .import_postman(document, None, Origin::Mcp)
        .await
        .unwrap();
    assert_eq!(
        (summary.requests, summary.groups, summary.environments),
        (3, 2, 0)
    );
    assert_eq!(summary.postman_report.unwrap().scripts_preserved, 4);
    let id = service.list_collections().remove(0).id;
    assert!(service.list_environments().is_empty());
    drop(service);

    let service = reopen_service(dir.path()).await;
    assert!(service.export_postman(&id, true).is_err());
    let public = service.export_postman(&id, false).unwrap();
    assert!(!public.contains("local-example-secret"));
    assert!(!public.contains("text/javascript"));

    let mut settings = service.settings();
    settings.permission = rustman_service::PermissionMode::FullAccess;
    service.set_settings(settings);
    let exported = service.export_postman(&id, true).unwrap();
    let exported: serde_json::Value = serde_json::from_str(&exported).unwrap();
    let original: serde_json::Value = serde_json::from_str(document).unwrap();
    assert_eq!(original["variable"], exported["variable"]);
    assert_eq!(original["event"], exported["event"]);
    assert_eq!(original["item"][1]["event"], exported["item"][1]["event"]);
    assert_eq!(
        original["item"][1]["item"][0]["item"][0],
        exported["item"][1]["item"][0]["item"][0]
    );
}

#[tokio::test]
async fn postman_and_openapi_documents_import_and_export() {
    let dir = TempDir::new("service-docs");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let postman = json!({
        "info": {"name": "P", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "item": [{
            "name": "Ping",
            "request": {"method": "GET", "url": "https://api.test/ping"}
        }]
    })
    .to_string();
    let summary = service
        .import_postman(&postman, None, Origin::Mcp)
        .await
        .unwrap();
    assert_eq!(summary.requests, 1);
    let collection = service.list_collections().into_iter().next().unwrap();
    let exported = service.export_postman(&collection.id, false).unwrap();
    assert!(exported.contains("Ping"));

    let openapi = json!({
        "openapi": "3.0.0",
        "info": {"title": "T", "version": "1"},
        "paths": {"/orders": {"get": {"operationId": "listOrders", "summary": "List orders"}}}
    })
    .to_string();
    let summary = service
        .import_openapi(&openapi, None, Origin::Mcp)
        .await
        .unwrap();
    assert_eq!(summary.requests, 1);
    let imported = service
        .list_collections()
        .into_iter()
        .find(|collection| collection.name == "T")
        .expect("OpenAPI collection");
    let exported = service.export_openapi(&imported.id, false).unwrap();
    assert_eq!(
        exported["paths"]["/orders"]["get"]["summary"], "List orders",
        "{exported}"
    );
}

#[tokio::test]
async fn a_run_reports_per_request_results() {
    let dir = TempDir::new("service-run");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let collection = service.create_collection("Run", Origin::Mcp).await.unwrap();
    let (url, server) = serve_once(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}",
    );
    let mut draft = rustman_service::RequestDraft {
        name: Some("ok".into()),
        url: Some(url),
        test_script: Some("test(\"status\", response.status == 200)".into()),
        ..rustman_service::RequestDraft::default()
    };
    draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    let run = service
        .start_run("requests", vec![request.id.clone()], RunOptions::default())
        .unwrap();
    let state = wait_for(&service, &run).await;
    assert_eq!(state.status, "completed");
    assert_eq!(state.results.len(), 1);
    assert_eq!(state.results[0].status, Some(200));
    assert_eq!(state.results[0].tests_failed, 0);
    assert!(server.join().unwrap().starts_with("GET "));
}

#[tokio::test]
async fn postman_events_run_in_collection_folder_request_order() {
    let dir = TempDir::new("service-postman-order");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let (url, server) = serve_once(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}",
    );
    let document = serde_json::json!({
        "info": {"name": "Ordered", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "event": [
            {"listen": "prerequest", "script": {"exec": ["pm.environment.set('order', 'c');"]}},
            {"listen": "test", "script": {"exec": ["pm.environment.set('order', pm.environment.get('order') + 'C');"]}}
        ],
        "item": [{
            "name": "Folder",
            "event": [
                {"listen": "prerequest", "script": {"exec": ["pm.environment.set('order', pm.environment.get('order') + 'f');"]}},
                {"listen": "test", "script": {"exec": ["pm.environment.set('order', pm.environment.get('order') + 'F');"]}}
            ],
            "item": [{
                "name": "Request",
                "request": {"method": "GET", "url": "{{base}}"},
                "event": [
                    {"listen": "prerequest", "script": {"exec": ["pm.environment.set('order', pm.environment.get('order') + 'r');"]}},
                    {"listen": "test", "script": {"exec": ["pm.environment.set('order', pm.environment.get('order') + 'R');"]}}
                ]
            }]
        }]
    })
    .to_string();
    let summary = service
        .import_postman(&document, None, Origin::Mcp)
        .await
        .unwrap();
    assert_eq!(summary.requests, 1);
    let collection = service
        .list_collections()
        .into_iter()
        .find(|collection| collection.name == "Ordered")
        .unwrap();
    let tree = service.collection_tree(&collection.id).unwrap();
    let request = tree.all_requests()[0].clone();
    let environment = service
        .create_environment(
            "staging",
            [("base".to_owned(), url)].into_iter().collect(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    service
        .activate_environment(Some(&environment.id), Origin::Mcp)
        .await
        .unwrap();

    let outcome = service
        .send_request(
            &request.id,
            rustman_service::SendRequestOptions::default(),
            tokio_util::sync::CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();

    assert_eq!(outcome.response.status, 200);
    assert_eq!(
        outcome
            .environment
            .unwrap()
            .variables
            .get("order")
            .map(String::as_str),
        Some("cfrRFC")
    );
    assert!(server.join().unwrap().starts_with("GET "));
}

#[tokio::test]
async fn a_run_can_be_cancelled() {
    let dir = TempDir::new("service-run-cancel");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let collection = service.create_collection("Run", Origin::Mcp).await.unwrap();
    // A listener that accepts but never answers, so the send stays in flight.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        std::thread::sleep(Duration::from_secs(2));
        drop(stream);
    });
    let mut draft = rustman_service::RequestDraft {
        name: Some("slow".into()),
        url: Some(url),
        ..rustman_service::RequestDraft::default()
    };
    draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    let run = service
        .start_run(
            "requests",
            vec![request.id.clone()],
            RunOptions {
                timeout: Some(Duration::from_secs(10)),
                ..RunOptions::default()
            },
        )
        .unwrap();
    service.cancel_run(&run).unwrap();
    let state = wait_for(&service, &run).await;
    assert_eq!(state.status, "cancelled");
    drop(server);
}

#[tokio::test]
async fn pause_finishes_in_flight_work_and_resume_continues_at_the_next_boundary() {
    let dir = TempDir::new("service-run-pause");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let collection = service.create_collection("Run", Origin::Mcp).await.unwrap();
    let (url, accepted, release, server) = gated_server(3).await;
    let mut draft = rustman_service::RequestDraft {
        name: Some("gated".into()),
        url: Some(url),
        ..rustman_service::RequestDraft::default()
    };
    draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    let run = service
        .start_run(
            "requests",
            vec![request.id.clone(); 3],
            RunOptions {
                record_history: false,
                ..RunOptions::default()
            },
        )
        .unwrap();

    let first_accepted = Instant::now() + Duration::from_secs(10);
    while accepted.load(Ordering::SeqCst) == 0 {
        assert!(
            Instant::now() < first_accepted,
            "the first request never arrived"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let paused = service.pause_run(&run).unwrap();
    assert_eq!(paused.status, "running");
    assert!(paused.paused);
    release.send(()).unwrap();
    let state = wait_for_count(&service, &run, 1).await;
    assert!(state.paused, "{state:?}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        1,
        "a paused run dispatched another request"
    );

    let resumed = service.resume_run(&run).unwrap();
    assert!(!resumed.paused);
    let second_accepted = Instant::now() + Duration::from_secs(10);
    while accepted.load(Ordering::SeqCst) < 2 {
        assert!(Instant::now() < second_accepted, "resume did not dispatch");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    release.send(()).unwrap();

    let third_accepted = Instant::now() + Duration::from_secs(10);
    while accepted.load(Ordering::SeqCst) < 3 {
        assert!(
            Instant::now() < third_accepted,
            "the run stopped after resume"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    release.send(()).unwrap();

    let state = wait_for(&service, &run).await;
    assert_eq!(state.status, "completed");
    assert!(!state.paused);
    assert_eq!(state.completed, 3);
    server.await.unwrap();
}

#[tokio::test]
async fn cancelling_a_paused_run_terminates_without_dispatching_more() {
    let dir = TempDir::new("service-run-pause-cancel");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let collection = service.create_collection("Run", Origin::Mcp).await.unwrap();
    let (url, accepted, release, server) = gated_server(2).await;
    let mut draft = rustman_service::RequestDraft {
        name: Some("gated".into()),
        url: Some(url),
        ..rustman_service::RequestDraft::default()
    };
    draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    let run = service
        .start_run(
            "requests",
            vec![request.id.clone(); 2],
            RunOptions {
                record_history: false,
                ..RunOptions::default()
            },
        )
        .unwrap();

    let first_accepted = Instant::now() + Duration::from_secs(10);
    while accepted.load(Ordering::SeqCst) == 0 {
        assert!(
            Instant::now() < first_accepted,
            "the first request never arrived"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    service.pause_run(&run).unwrap();
    let cancelling = service.cancel_run(&run).unwrap();
    assert!(!cancelling.paused);
    release.send(()).unwrap();

    let state = wait_for(&service, &run).await;
    assert_eq!(state.status, "cancelled");
    assert!(!state.paused);
    assert_eq!(accepted.load(Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test]
async fn diagnostics_compare_and_validate_without_leaking_secrets() {
    let dir = TempDir::new("service-diagnostics");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let left = service
        .create_environment(
            "left",
            [
                ("host".to_owned(), "a.test".to_owned()),
                ("token".to_owned(), "secret".to_owned()),
            ]
            .into_iter()
            .collect(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    let right = service
        .create_environment(
            "right",
            [
                ("host".to_owned(), "b.test".to_owned()),
                ("token".to_owned(), "secret".to_owned()),
            ]
            .into_iter()
            .collect(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    let compared = service
        .compare_environments(&left.id, &right.id, false)
        .unwrap();
    assert_eq!(compared["changed"][0]["key"], "host");
    assert_eq!(compared["changed"][0]["left"], "a.test");

    let report = validate_openapi(
        r#"{"openapi":"3.0.0","info":{"title":"T","version":"1"},"paths":{"/x":{"get":{"operationId":"x"}}}}"#,
    );
    assert_eq!(report["valid"], true);
    assert_eq!(report["operation_count"], 1);
    let broken = validate_openapi(r#"{"paths":{}}"#);
    assert_eq!(broken["valid"], false);
}

#[tokio::test]
async fn schema_checks_need_a_matching_body() {
    let dir = TempDir::new("service-schema");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let (url, server) = serve_once(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 19\r\n\r\n{\"id\":7,\"name\":\"x\"}",
    );
    let schema = json!({
        "type": "object",
        "required": ["id", "name"],
        "properties": {"id": {"type": "integer"}, "name": {"type": "string"}}
    });
    let result = service
        .check_api_schema(None, Some(&url), None, &schema)
        .await
        .unwrap();
    assert_eq!(result["valid"], true);
    server.join().unwrap();
}

#[tokio::test]
async fn a_small_load_test_is_bounded_and_counts_statuses() {
    let dir = TempDir::new("service-load");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let mut settings = service.settings();
    settings.permission = rustman_service::PermissionMode::FullAccess;
    service.set_settings(settings);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for stream in listener.incoming().take(4) {
            respond(stream.unwrap());
        }
    });
    let collection = service
        .create_collection("Load", Origin::Mcp)
        .await
        .unwrap();
    let mut draft = rustman_service::RequestDraft {
        name: Some("load".into()),
        url: Some(url),
        ..rustman_service::RequestDraft::default()
    };
    draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    let report = service
        .run_load_test(&request.id, 4, 2, Some(5_000), None, true)
        .await
        .unwrap();
    assert_eq!(report["requests"], 4);
    assert_eq!(report["status_counts"]["200"], 4);
    server.join().unwrap();
}

fn respond(mut stream: TcpStream) {
    let mut buf = [0_u8; 4096];
    let _ = stream.read(&mut buf);
    let body = b"{\"ok\":true}";
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

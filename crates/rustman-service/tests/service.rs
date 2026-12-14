use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustman_core::store::Change;
use rustman_core::variables::Variables;
use rustman_http::{SseOptions, SseUpdate};
use rustman_service::{
    Origin, PermissionMode, RequestDraft, RequestFilter, SendRequestOptions, Service,
    ServiceSettings,
};
use rustman_testkit::{TempDir, serve_once};
use tokio_util::sync::CancellationToken;

fn settings() -> ServiceSettings {
    ServiceSettings {
        timeout: Duration::from_secs(5),
        ..ServiceSettings::default()
    }
}

/// Child helpers are spawned by the same test binary. A fork can briefly inherit
/// another test's directory-lock descriptor until its exec image starts, so
/// reopens after `drop(service)` retry the normal single-writer check instead of
/// depending on scheduler timing.
async fn reopen_service(dir: &std::path::Path) -> Service {
    for _ in 0..50 {
        match Service::open_owned(dir).await {
            Ok(service) => return service,
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
    Service::open_owned(dir).await.unwrap()
}

async fn reopen_test_service(dir: &std::path::Path) -> Service {
    for _ in 0..50 {
        match Service::open_owned_for_tests(dir).await {
            Ok(service) => return service,
            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
    Service::open_owned_for_tests(dir).await.unwrap()
}

async fn persist_globals_eventually(dir: &std::path::Path, globals: &Variables) -> bool {
    for _ in 0..50 {
        match rustman_service::persist_globals_to_data_dir(dir, globals) {
            Ok(true) => return true,
            Ok(false) | Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    }
    rustman_service::persist_globals_to_data_dir(dir, globals).unwrap_or(false)
}

#[tokio::test]
async fn a_request_survives_a_reopen_and_keeps_its_placement() {
    let dir = TempDir::new("service-crud");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let collection = service
        .create_collection("Storefront", Origin::Mcp)
        .await
        .unwrap();
    let group = service
        .create_group(&collection.id, None, "Orders", Origin::Mcp)
        .await
        .unwrap();
    let mut draft = RequestDraft {
        name: Some("List orders".into()),
        url: Some("https://api.test/orders".into()),
        ..RequestDraft::default()
    };
    draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let request = service
        .create_request(&collection.id, Some(&group.id), &draft, Origin::Mcp)
        .await
        .unwrap();
    assert_eq!(request.group_id.as_deref(), Some(group.id.as_str()));
    service.flush().await.unwrap();
    drop(service);

    let reopened = reopen_service(dir.path()).await;
    let tree = reopened.collection_tree(&collection.id).unwrap();
    assert_eq!(tree.groups[0].name, "Orders");
    assert_eq!(tree.groups[0].requests[0].name, "List orders");
    assert_eq!(
        reopened.get_request(&request.id).unwrap().url,
        "https://api.test/orders"
    );
}

#[tokio::test]
async fn a_second_writer_is_refused() {
    let dir = TempDir::new("service-lock");
    let first = Service::open_owned(dir.path()).await.unwrap();
    let second = Service::open_owned(dir.path()).await;
    assert!(second.is_err(), "the data directory already has a writer");
    drop(first);
    assert!(Service::open_owned(dir.path()).await.is_ok());
}

#[tokio::test]
async fn the_gui_and_mcp_share_one_writer_and_one_workspace() {
    let dir = TempDir::new("service-shared");
    let gui = Service::open_owned(dir.path()).await.unwrap();
    let mcp = Service::from_store_thread(
        gui.store_thread(),
        gui.snapshot().workspace,
        gui.settings(),
        dir.path(),
        true,
    );

    let collection = gui
        .create_collection("From GUI", Origin::Gui)
        .await
        .unwrap();
    mcp.refresh().await.unwrap();
    assert!(
        mcp.list_collections()
            .iter()
            .any(|found| found.id == collection.id)
    );

    let draft = RequestDraft {
        name: Some("From MCP".into()),
        url: Some("https://api.test/mcp".into()),
        ..RequestDraft::default()
    };
    let request = mcp
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    gui.refresh().await.unwrap();
    assert_eq!(gui.get_request(&request.id).unwrap().name, "From MCP");

    // The shared connection does not take the lock: a second process still
    // can't open the directory as its writer.
    assert!(Service::open_owned(dir.path()).await.is_err());
}

#[tokio::test]
async fn scripts_run_the_way_the_gui_runs_them() {
    let dir = TempDir::new("service-send");
    let mut settings = settings();
    settings.global_pre_request_script = "set_env(\"global\", \"seen\")".into();
    let service = Service::open_owned(dir.path()).await.unwrap();
    service.set_settings(settings);
    let collection = service
        .create_collection("Scripts", Origin::Mcp)
        .await
        .unwrap();
    let env = service
        .create_environment(
            "dev",
            [("token".to_owned(), "old".to_owned())]
                .into_iter()
                .collect(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    service
        .activate_environment(Some(&env.id), Origin::Mcp)
        .await
        .unwrap();
    let (url, server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let mut draft = RequestDraft {
        name: Some("Send me".into()),
        url: Some(url),
        headers: Some(vec![rustman_core::domain::request::KeyValue {
            id: "h".into(),
            key: "X-Token".into(),
            value: "{{token}}".into(),
            enabled: true,
        }]),
        pre_request_script: Some("set_env(\"token\", \"new\")\nset_body(\"sent\")".into()),
        test_script: Some("test(\"saw sent body\", body() == \"sent\")".into()),
        body: Some("typed".into()),
        body_type: Some(rustman_core::domain::request::BodyType::Text),
        ..RequestDraft::default()
    };
    draft.method = Some(rustman_core::domain::request::HttpMethod::Post);
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();

    let outcome = service
        .send_request(
            &request.id,
            SendRequestOptions::recording(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();

    let wire = server.join().unwrap();
    assert!(wire.to_ascii_lowercase().contains("x-token: new"), "{wire}");
    assert!(wire.ends_with("\r\n\r\nsent"), "{wire}");
    assert_eq!(outcome.response.status, 200);
    assert_eq!(outcome.response.error, None);
    assert_eq!(
        outcome
            .tests
            .iter()
            .map(|test| (test.name.as_str(), test.passed))
            .collect::<Vec<_>>(),
        [("saw sent body", true)]
    );
    assert!(outcome.history_id.is_some());
    assert_eq!(
        service.get_environment(&env.id).unwrap().variables["token"],
        "new",
        "the script's env change was saved"
    );
    assert_eq!(service.list_history(10).await.unwrap().len(), 1);
    assert!(service.last_response(&request.id).is_some());
}

#[tokio::test]
async fn disabled_postman_events_are_preserved_but_never_run() {
    let service = Service::in_memory(settings()).unwrap();
    let (url, server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let mut request = rustman_core::domain::collection::SavedRequest::new_in(
        "postman".into(),
        "Disabled events".into(),
    );
    request.url = url;
    request.postman = Some(Box::new(
        rustman_core::domain::collection::PostmanRequestMetadata {
            rows: None,
            item: serde_json::json!({
                "event": [
                    {
                        "listen": "prerequest",
                        "disabled": true,
                        "script": {"exec": ["pm.environment.set('disabled-ran', 'yes');"]}
                    },
                    {
                        "listen": "test",
                        "script": {"exec": [
                            "pm.test('enabled event still runs', function () {",
                            "  pm.expect(pm.response.code).to.equal(200);",
                            "});"
                        ]}
                    }
                ]
            })
            .as_object()
            .unwrap()
            .clone(),
            request: Default::default(),
        },
    ));

    let outcome = service
        .send_draft(
            request,
            None,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    server.join().unwrap();
    assert!(outcome.script_error.is_none(), "{:?}", outcome.script_error);
    assert!(
        outcome
            .environment
            .as_ref()
            .is_none_or(|environment| !environment.variables.contains_key("disabled-ran"))
    );
    assert_eq!(outcome.tests.len(), 1, "{:?}", outcome.tests);
    assert!(outcome.tests[0].passed);
}

#[tokio::test]
async fn imported_postman_scripts_run_pre_request_and_tests() {
    let service = Service::in_memory(settings()).unwrap();
    let (url, server) = serve_once(
        &b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 22\r\nConnection: close\r\n\r\n{\"token\":\"test-token\"}"[..],
    );
    let mut request = rustman_core::domain::collection::SavedRequest::new_in(
        "postman".into(),
        "JavaScript".into(),
    );
    request.method = rustman_core::domain::request::HttpMethod::Post;
    request.url = format!("{url}/graphql");
    request.body = "before".into();
    request.body_type = rustman_core::domain::request::BodyType::Text;
    request.postman = Some(Box::new(
        rustman_core::domain::collection::PostmanRequestMetadata {
            rows: None,
            item: serde_json::json!({
                "event": [
                    {
                        "listen": "prerequest",
                        "script": {"exec": [
                            "pm.request.upsertHeader(\"X-Env\", pm.environment.get(\"token\"));",
                            "pm.request.body = \"postman-body\";",
                            "pm.environment.set(\"next\", \"second\");"
                        ]}
                    },
                    {
                        "listen": "test",
                        "script": {"exec": [
                            "pm.test(\"status\", function () { pm.response.to.have.status(200); });",
                            "pm.test(\"token\", function () {",
                            "  pm.expect(pm.response.json().token).to.equal(\"test-token\");",
                            "});"
                        ]}
                    }
                ]
            })
            .as_object()
            .unwrap()
            .clone(),
            request: Default::default(),
        },
    ));
    let environment = Some(rustman_core::domain::environment::AppEnvironment {
        id: "env".into(),
        name: "Staging".into(),
        variables: [("token".into(), "from-env".into())].into(),
        secret_keys: Default::default(),
        is_active: true,
    });

    let outcome = service
        .send_draft(
            request,
            environment,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Gui,
        )
        .await
        .unwrap();

    let wire = server.join().unwrap();
    assert!(
        wire.to_ascii_lowercase().contains("x-env: from-env"),
        "{wire}"
    );
    assert!(wire.ends_with("\r\n\r\npostman-body"), "{wire}");
    assert_eq!(
        outcome
            .tests
            .iter()
            .map(|test| (test.name.as_str(), test.passed))
            .collect::<Vec<_>>(),
        [("status", true), ("token", true)]
    );
    assert_eq!(
        outcome
            .environment
            .unwrap()
            .variables
            .get("next")
            .map(String::as_str),
        Some("second")
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn postman_send_request_uses_the_shared_pipeline_without_recursion() {
    let service = Service::in_memory(settings()).unwrap();
    service.use_in_memory_cookie_vault_for_tests();
    let (nested_url, nested_server) = serve_once(
        &b"HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: 25\r\nConnection: close\r\n\r\n{\"nested\":\"nested-token\"}"[..],
    );
    let (anonymous_url, anonymous_server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\npublic"[..]);
    let (outer_url, outer_server) = serve_once(
        &b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}"[..],
    );
    let mut request = rustman_core::domain::collection::SavedRequest::new_in(
        "postman".into(),
        "Nested JavaScript".into(),
    );
    request.method = rustman_core::domain::request::HttpMethod::Post;
    request.url = outer_url;
    request.body = "before".into();
    request.body_type = rustman_core::domain::request::BodyType::Text;
    request.auth_type = rustman_core::domain::request::AuthType::Bearer;
    request.bearer_token = "opaque-bearer".into();
    let script = format!(
        r#"pm.environment.set("token", "from-script");
pm.cookies.set("script-cookie", "from-script");
pm.test("cookie API", function () {{
  pm.expect(pm.cookies.get("script-cookie")).to.equal("from-script");
}});
const nested = await pm.sendRequest({{
  method: "POST",
  url: "{nested_url}/nested/{{{{token}}}}",
  headers: {{
    "X-Nested": pm.environment.get("token"),
    "Authorization": "Bearer explicit-script-token"
  }},
  body: {{ raw: JSON.stringify({{ from: pm.environment.get("token") }}) }}
}});
const anonymous = await pm.sendRequest("{anonymous_url}/public");
pm.request.body = JSON.stringify({{ token: nested.json().nested }});
pm.environment.set("nested-status", nested.code);
pm.environment.set("anonymous-status", anonymous.code);"#
    );
    request.postman = Some(Box::new(
        rustman_core::domain::collection::PostmanRequestMetadata {
            rows: None,
            item: serde_json::json!({
                "event": [{
                    "listen": "prerequest",
                    "script": {"exec": [script]}
                }, {
                    "listen": "test",
                    "script": {"exec": [
                        "pm.test(\"outer\", function () { pm.expect(pm.environment.get(\"nested-status\")).to.equal(\"201\"); });"
                    ]}
                }]
            })
            .as_object()
            .unwrap()
            .clone(),
            request: Default::default(),
        },
    ));
    let environment = Some(rustman_core::domain::environment::AppEnvironment {
        id: "env".into(),
        name: "Nested".into(),
        variables: [("token".into(), "from-env".into())].into(),
        secret_keys: Default::default(),
        is_active: true,
    });

    let outcome = service
        .send_draft(
            request,
            environment,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert_eq!(outcome.response.status, 200);
    assert!(outcome.script_error.is_none(), "{:?}", outcome.script_error);
    assert_eq!(
        outcome
            .environment
            .as_ref()
            .and_then(|environment| environment.variables.get("nested-status"))
            .map(String::as_str),
        Some("201")
    );
    assert!(outcome.tests.iter().all(|test| test.passed));
    let nested_wire = nested_server.join().unwrap();
    assert!(
        nested_wire.starts_with("POST /nested/from-script "),
        "{nested_wire}"
    );
    assert!(
        nested_wire
            .to_ascii_lowercase()
            .contains("authorization: bearer explicit-script-token"),
        "{nested_wire}"
    );
    assert!(
        !nested_wire
            .to_ascii_lowercase()
            .contains("authorization: bearer opaque-bearer"),
        "parent bearer auth leaked into pm.sendRequest: {nested_wire}"
    );
    assert!(
        nested_wire
            .to_ascii_lowercase()
            .contains("x-nested: from-script"),
        "{nested_wire}"
    );
    assert!(
        nested_wire.contains(r#"{"from":"from-script"}"#),
        "{nested_wire}"
    );
    let anonymous_wire = anonymous_server.join().unwrap();
    assert!(
        anonymous_wire.starts_with("GET /public "),
        "{anonymous_wire}"
    );
    assert!(
        !anonymous_wire
            .to_ascii_lowercase()
            .contains("authorization:"),
        "parent bearer auth leaked into pm.sendRequest: {anonymous_wire}"
    );
    let outer_wire = outer_server.join().unwrap();
    assert!(
        outer_wire
            .to_ascii_lowercase()
            .contains("cookie: script-cookie=from-script"),
        "{outer_wire}"
    );
    assert!(
        outer_wire.contains(r#"{"token":"nested-token"}"#),
        "{outer_wire}"
    );
}

#[tokio::test]
async fn postman_subrequests_do_not_inherit_parent_basic_authentication() {
    let service = Service::in_memory(settings()).unwrap();
    service.use_in_memory_cookie_vault_for_tests();
    let (nested_url, nested_server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let (outer_url, outer_server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let mut request = rustman_core::domain::collection::SavedRequest::new_in(
        "postman".into(),
        "Basic isolation".into(),
    );
    request.url = outer_url;
    request.auth_type = rustman_core::domain::request::AuthType::Basic;
    request.basic_user = "alice".into();
    request.basic_pass = "secret".into();
    request.postman = Some(Box::new(
        rustman_core::domain::collection::PostmanRequestMetadata {
            rows: None,
            item: serde_json::json!({
                "event": [{
                    "listen": "prerequest",
                    "script": {"exec": [
                        format!("await pm.sendRequest(\"{nested_url}/anonymous\");")
                    ]}
                }]
            })
            .as_object()
            .unwrap()
            .clone(),
            request: Default::default(),
        },
    ));
    let outcome = service
        .send_draft(
            request,
            None,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert!(outcome.script_error.is_none(), "{:?}", outcome.script_error);
    let nested_wire = nested_server.join().unwrap();
    assert!(
        !nested_wire.to_ascii_lowercase().contains("authorization:"),
        "parent Basic auth leaked into pm.sendRequest: {nested_wire}"
    );
    let outer_wire = outer_server.join().unwrap();
    assert!(
        outer_wire
            .to_ascii_lowercase()
            .contains("authorization: basic "),
        "the parent request lost its Basic auth: {outer_wire}"
    );
}

#[tokio::test]
async fn postman_subrequests_do_not_inherit_collection_authentication() {
    let service = Service::in_memory(settings()).unwrap();
    service.use_in_memory_cookie_vault_for_tests();
    let (nested_url, nested_server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let (outer_url, outer_server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let imported = rustman_formats::import::postman::import(
        r#"{
          "info": {
            "name": "Collection auth isolation",
            "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
          },
          "auth": {
            "type": "bearer",
            "bearer": [{"key": "token", "value": "collection-private-token"}]
          },
          "item": []
        }"#,
    )
    .unwrap();
    let collection = imported.collections[0].collection.clone();
    service
        .apply(vec![Change::PutCollection(collection.clone())], Origin::Mcp)
        .await
        .unwrap();
    let mut request = rustman_core::domain::collection::SavedRequest::new_in(
        collection.id.clone(),
        "Collection auth isolation".into(),
    );
    request.url = outer_url;
    request.postman = Some(Box::new(
        rustman_core::domain::collection::PostmanRequestMetadata {
            rows: None,
            item: serde_json::json!({
                "event": [{
                    "listen": "prerequest",
                    "script": {"exec": [
                        format!("await pm.sendRequest(\"{nested_url}/anonymous\");")
                    ]}
                }]
            })
            .as_object()
            .unwrap()
            .clone(),
            request: serde_json::json!({"auth": {"type": "inherit"}})
                .as_object()
                .unwrap()
                .clone(),
        },
    ));

    let outcome = service
        .send_draft(
            request,
            None,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert!(outcome.script_error.is_none(), "{:?}", outcome.script_error);
    let nested_wire = nested_server.join().unwrap();
    assert!(
        !nested_wire.to_ascii_lowercase().contains("authorization:"),
        "Collection auth leaked into pm.sendRequest: {nested_wire}"
    );
    let outer_wire = outer_server.join().unwrap();
    assert!(
        outer_wire
            .to_ascii_lowercase()
            .contains("authorization: bearer collection-private-token"),
        "the parent request did not inherit Collection auth: {outer_wire}"
    );
}

#[tokio::test]
async fn postman_subrequests_do_not_inherit_bearer_within_the_same_origin() {
    let service = Service::in_memory(settings()).unwrap();
    service.use_in_memory_cookie_vault_for_tests();
    let (origin, server) = serve_many(2, 200);
    let nested_url = format!("{origin}/nested");
    let outer_url = format!("{origin}/outer");
    let mut request = rustman_core::domain::collection::SavedRequest::new_in(
        "postman".into(),
        "Same-origin isolation".into(),
    );
    request.url = outer_url;
    request.auth_type = rustman_core::domain::request::AuthType::Bearer;
    request.bearer_token = "same-origin-private-token".into();
    request.postman = Some(Box::new(
        rustman_core::domain::collection::PostmanRequestMetadata {
            rows: None,
            item: serde_json::json!({
                "event": [{
                    "listen": "prerequest",
                    "script": {"exec": [
                        format!("await pm.sendRequest(\"{nested_url}\");")
                    ]}
                }]
            })
            .as_object()
            .unwrap()
            .clone(),
            request: Default::default(),
        },
    ));

    let outcome = service
        .send_draft(
            request,
            None,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert!(outcome.script_error.is_none(), "{:?}", outcome.script_error);
    let wires = server.join().unwrap();
    assert!(wires[0].starts_with("GET /nested HTTP/1.1"), "{wires:?}");
    assert!(
        !wires[0].to_ascii_lowercase().contains("authorization:"),
        "same-origin parent auth leaked into pm.sendRequest: {wires:?}"
    );
    assert!(
        wires[1]
            .to_ascii_lowercase()
            .contains("authorization: bearer same-origin-private-token"),
        "the outer request lost its auth: {wires:?}"
    );
}

#[tokio::test]
async fn postman_subrequests_do_not_inherit_auth_across_hosts_or_https() {
    let service = Service::in_memory(settings()).unwrap();
    service.use_in_memory_cookie_vault_for_tests();
    let (nested_url, nested_server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let cross_host_url = nested_url.replacen("127.0.0.1", "localhost", 1);
    let (outer_url, outer_server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let mut request = rustman_core::domain::collection::SavedRequest::new_in(
        "postman".into(),
        "Cross-origin isolation".into(),
    );
    request.url = outer_url;
    request.auth_type = rustman_core::domain::request::AuthType::Bearer;
    request.bearer_token = "outer-bearer-value".into();
    let script = format!(
        r#"await pm.sendRequest("{cross_host_url}");
try {{
  await pm.sendRequest("https://127.0.0.1:9/secure");
}} catch (error) {{
  pm.environment.set("scheme-error", error.message);
}}"#
    );
    request.postman = Some(Box::new(
        rustman_core::domain::collection::PostmanRequestMetadata {
            rows: None,
            item: serde_json::json!({
                "event": [{
                    "listen": "prerequest",
                    "script": {"exec": [script]}
                }]
            })
            .as_object()
            .unwrap()
            .clone(),
            request: Default::default(),
        },
    ));
    let environment = Some(rustman_core::domain::environment::AppEnvironment {
        id: "scheme-env".into(),
        name: "Scheme isolation".into(),
        variables: Default::default(),
        secret_keys: Default::default(),
        is_active: true,
    });

    let outcome = service
        .send_draft(
            request,
            environment,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert!(outcome.script_error.is_none(), "{:?}", outcome.script_error);
    let nested_wire = nested_server.join().unwrap();
    assert!(
        !nested_wire.to_ascii_lowercase().contains("authorization:"),
        "cross-host parent auth leaked into pm.sendRequest: {nested_wire}"
    );
    let outer_wire = outer_server.join().unwrap();
    assert!(
        outer_wire
            .to_ascii_lowercase()
            .contains("authorization: bearer outer-bearer-value"),
        "the outer request lost its auth: {outer_wire}"
    );
    let environment = outcome.environment.unwrap();
    let error = environment.variables.get("scheme-error").unwrap();
    assert!(!error.contains("outer-bearer-value"), "{error}");
}

#[tokio::test]
async fn postman_subrequests_use_request_timeout_without_killing_javascript_cpu() {
    let service = Service::in_memory(settings()).unwrap();
    service.use_in_memory_cookie_vault_for_tests();
    let (slow_url, slow_server) = serve_once_after(
        &b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..],
        Duration::from_millis(1500),
    );
    let (outer_url, outer_server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let mut request = rustman_core::domain::collection::SavedRequest::new_in(
        "postman".into(),
        "Subrequest timeout".into(),
    );
    request.url = outer_url;
    request.timeout_ms = Some(1000);
    let script = format!(
        r#"try {{
  await pm.sendRequest("{slow_url}/slow");
  pm.environment.set("network-call", "unexpected success");
}} catch (error) {{
  pm.environment.set("network-error", error.message);
}}
pm.environment.set("continued-after-timeout", "yes");"#
    );
    request.postman = Some(Box::new(
        rustman_core::domain::collection::PostmanRequestMetadata {
            rows: None,
            item: serde_json::json!({
                "event": [{
                    "listen": "prerequest",
                    "script": {"exec": [script]}
                }]
            })
            .as_object()
            .unwrap()
            .clone(),
            request: Default::default(),
        },
    ));
    let environment = Some(rustman_core::domain::environment::AppEnvironment {
        id: "timeout-env".into(),
        name: "Subrequest timeout".into(),
        variables: Default::default(),
        secret_keys: Default::default(),
        is_active: true,
    });

    let outcome = service
        .send_draft(
            request,
            environment,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert!(outcome.script_error.is_none(), "{:?}", outcome.script_error);
    let environment = outcome.environment.unwrap();
    assert_eq!(
        environment
            .variables
            .get("continued-after-timeout")
            .map(String::as_str),
        Some("yes")
    );
    let error = environment
        .variables
        .get("network-error")
        .unwrap_or_else(|| panic!("no timeout error: {:?}", environment.variables));
    assert!(
        error.to_ascii_lowercase().contains("time")
            || error.to_ascii_lowercase().contains("deadline"),
        "{error}"
    );
    assert!(
        !error.to_ascii_lowercase().contains("script timed out"),
        "{error}"
    );
    outer_server.join().unwrap();
    slow_server.join().unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn postman_cookies_use_native_url_matching_for_views_and_subrequests() {
    let service = Service::in_memory(settings()).unwrap();
    service.use_in_memory_cookie_vault_for_tests();
    let (allowed_url, allowed_server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let (public_url, public_server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let (outer_url, outer_server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    service
        .upsert_cookie(
            "path=visible; Path=/allowed; Max-Age=3600",
            "http://127.0.0.1/",
        )
        .unwrap();
    service
        .upsert_cookie(
            "secure=hidden; Path=/allowed; Secure; Max-Age=3600",
            "https://127.0.0.1/",
        )
        .unwrap();
    service
        .upsert_cookie(
            "wrong-path=hidden; Path=/private; Max-Age=3600",
            "http://127.0.0.1/",
        )
        .unwrap();
    service
        .upsert_cookie(
            "other-host=hidden; Path=/allowed; Max-Age=3600",
            "http://localhost/",
        )
        .unwrap();

    let mut request = rustman_core::domain::collection::SavedRequest::new_in(
        "postman".into(),
        "Native cookie matching".into(),
    );
    request.url = format!("{outer_url}/allowed/child");
    let pre_request = format!(
        r#"const matching = await pm.sendRequest("{allowed_url}/allowed/child");
const unrelated = await pm.sendRequest("{public_url}/public");
pm.environment.set("matching-status", matching.code);
pm.environment.set("unrelated-status", unrelated.code);"#
    );
    let tests = r#"pm.test("native request cookies", function () {
  pm.expect(pm.cookies.get("path")).to.equal("visible");
  pm.expect(pm.cookies.has("secure")).to.be.false;
  pm.expect(pm.cookies.has("wrong-path")).to.be.false;
  pm.expect(pm.cookies.has("other-host")).to.be.false;
});"#;
    request.postman = Some(Box::new(
        rustman_core::domain::collection::PostmanRequestMetadata {
            rows: None,
            item: serde_json::json!({
                "event": [
                    {
                        "listen": "prerequest",
                        "script": {"exec": [pre_request]}
                    },
                    {
                        "listen": "test",
                        "script": {"exec": [tests]}
                    }
                ]
            })
            .as_object()
            .unwrap()
            .clone(),
            request: Default::default(),
        },
    ));

    let outcome = service
        .send_draft(
            request,
            None,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert!(outcome.script_error.is_none(), "{:?}", outcome.script_error);
    assert_eq!(outcome.tests.len(), 1, "{:?}", outcome.tests);
    assert!(outcome.tests.iter().all(|test| test.passed));
    let allowed_wire = allowed_server.join().unwrap();
    assert!(
        allowed_wire.to_ascii_lowercase().contains("cookie:"),
        "{allowed_wire}"
    );
    assert!(
        !allowed_wire.contains("secure=hidden"),
        "a Secure cookie leaked over HTTP"
    );
    assert!(
        !allowed_wire.contains("wrong-path=hidden"),
        "a path-mismatched cookie leaked into pm.sendRequest"
    );
    assert!(
        !allowed_wire.contains("other-host=hidden"),
        "a cross-domain cookie leaked into pm.sendRequest"
    );
    let public_wire = public_server.join().unwrap();
    assert!(
        !public_wire.to_ascii_lowercase().contains("cookie:"),
        "a path-mismatched cookie leaked into pm.sendRequest: {public_wire}"
    );
    let outer_wire = outer_server.join().unwrap();
    assert!(
        outer_wire.to_ascii_lowercase().contains("cookie:"),
        "{outer_wire}"
    );
    assert!(
        !outer_wire.contains("secure=hidden"),
        "a Secure cookie leaked over HTTP: {outer_wire}"
    );
}

#[tokio::test]
async fn postman_cookies_use_the_variable_resolved_request_url() {
    let service = Service::in_memory(settings()).unwrap();
    service.use_in_memory_cookie_vault_for_tests();
    let (url, server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    service
        .upsert_cookie(
            "sid=visible; Path=/api; Max-Age=3600",
            &format!("{url}/api/user"),
        )
        .unwrap();

    let mut request = rustman_core::domain::collection::SavedRequest::new_in(
        "postman".into(),
        "Variableized cookie URL".into(),
    );
    request.url = "{{baseUrl}}/api/user".into();
    request.postman = Some(Box::new(
        rustman_core::domain::collection::PostmanRequestMetadata {
            rows: None,
            item: serde_json::json!({
                "event": [{
                    "listen": "test",
                    "script": {"exec": [
                        "pm.test('variableized cookie URL', function () {",
                        "  pm.expect(pm.cookies.get('sid')).to.equal('visible');",
                        "});"
                    ]}
                }]
            })
            .as_object()
            .unwrap()
            .clone(),
            request: Default::default(),
        },
    ));
    let environment = Some(rustman_core::domain::environment::AppEnvironment {
        id: "cookie-env".into(),
        name: "Cookie environment".into(),
        variables: [("baseUrl".into(), url.clone())].into(),
        secret_keys: Default::default(),
        is_active: true,
    });

    let outcome = service
        .send_draft(
            request,
            environment,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert!(outcome.script_error.is_none(), "{:?}", outcome.script_error);
    assert_eq!(outcome.tests.len(), 1, "{:?}", outcome.tests);
    assert!(outcome.tests.iter().all(|test| test.passed));
    let wire = server.join().unwrap();
    assert!(
        wire.to_ascii_lowercase().contains("cookie: sid=visible"),
        "{wire}"
    );
}

#[tokio::test]
async fn postman_cookie_jar_mutations_reach_the_shared_jar_and_logs_are_redacted() {
    let service = Service::in_memory(settings()).unwrap();
    service.use_in_memory_cookie_vault_for_tests();
    service
        .upsert_cookie(
            "remove-me=opaque-other-value; Path=/; Max-Age=3600",
            "http://other.example.test/",
        )
        .unwrap();
    let (url, server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let mut request = rustman_core::domain::collection::SavedRequest::new_in(
        "postman".into(),
        "Cookie Jar".into(),
    );
    request.url = url;
    let script = r#"
const jar = pm.cookies.jar();
await jar.set("https://api.jar.example/private", "token", "opaque-jar-value");
const cookie = await jar.get("https://api.jar.example/private", "token");
console.log("jar cookie " + cookie.value);
await jar.clear("http://other.example.test/");
pm.test("Cookie Jar values", function () {
  pm.expect(cookie.value).to.equal("opaque-jar-value");
});
"#;
    request.postman = Some(Box::new(
        rustman_core::domain::collection::PostmanRequestMetadata {
            rows: None,
            item: serde_json::json!({
                "event": [{
                    "listen": "prerequest",
                    "script": {"exec": [script]}
                }]
            })
            .as_object()
            .unwrap()
            .clone(),
            request: Default::default(),
        },
    ));

    let outcome = service
        .send_draft(
            request,
            None,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    server.join().unwrap();
    assert_eq!(outcome.response.status, 200);
    assert!(outcome.tests.iter().all(|test| test.passed));
    assert!(
        outcome
            .logs
            .iter()
            .all(|log| !log.text.contains("opaque-jar-value"))
    );
    let records = service.cookie_records();
    assert!(records.iter().any(|cookie| {
        cookie.domain.eq_ignore_ascii_case("api.jar.example")
            && cookie.name == "token"
            && cookie.value == "opaque-jar-value"
            && cookie.secure
            && cookie.session
            && cookie.host_only
            && cookie.path == "/"
    }));
    assert!(records.iter().all(|cookie| cookie.name != "remove-me"));
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn postman_cookie_attributes_clear_scope_and_lifetime_use_the_native_jar() {
    let dir = TempDir::new("service-postman-cookie-attributes");
    let service = Service::open_owned_for_tests(dir.path()).await.unwrap();
    let (url, server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let mut request = rustman_core::domain::collection::SavedRequest::new_in(
        "postman".into(),
        "Cookie attributes".into(),
    );
    request.url = url;
    request.postman = Some(Box::new(
        rustman_core::domain::collection::PostmanRequestMetadata {
            rows: None,
            item: serde_json::json!({
                "event": [{
                    "listen": "prerequest",
                    "script": {"exec": [r#"
const jar = pm.cookies.jar();
await jar.set("https://api.jar.example/allowed", "secure-session", "session-value", {
  path: "/allowed",
  secure: true,
  httpOnly: true,
  sameSite: "Strict"
});
await jar.set("https://api.jar.example/allowed", "persistent", "durable-value", {
  path: "/allowed",
  secure: true,
  httpOnly: true,
  expires: "Wed, 21 Oct 2030 07:28:00 GMT",
  session: false,
  sameSite: "Lax"
});
await jar.set("https://api.jar.example/allowed", "clearable", "gone", {
  path: "/allowed",
  secure: false
});
await jar.set("https://api.jar.example/private", "wrong-path", "keep", {
  path: "/private",
  secure: false
});
await jar.set("https://api.jar.example/scope", "host-parent", "keep", {
  path: "/scope",
  secure: false
});
await jar.clear("https://sub.api.jar.example/scope");
await jar.clear("http://api.jar.example/allowed");
pm.test("clear respects secure and URL scope", async function () {
  pm.expect((await jar.get("https://api.jar.example/allowed", "secure-session")).secure).to.be.true;
  pm.expect((await jar.get("https://api.jar.example/scope", "host-parent")).hostOnly).to.be.true;
});
"#]}
                }]
            })
            .as_object()
            .unwrap()
            .clone(),
            request: Default::default(),
        },
    ));

    let outcome = service
        .send_draft(
            request,
            None,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    server.join().unwrap();
    assert!(outcome.script_error.is_none(), "{:?}", outcome.script_error);
    assert!(
        outcome.tests.iter().all(|test| test.passed),
        "{:?}",
        outcome.tests
    );
    let records = service.cookie_records();
    let secure_session = records
        .iter()
        .find(|cookie| cookie.name == "secure-session")
        .expect("HTTP clear removed a Secure cookie");
    assert!(secure_session.secure && secure_session.http_only && secure_session.session);
    assert_eq!(secure_session.same_site.as_deref(), Some("Strict"));
    assert_eq!(secure_session.path, "/allowed");
    let persistent = records
        .iter()
        .find(|cookie| cookie.name == "persistent")
        .expect("persistent cookie");
    assert!(!persistent.session && persistent.secure);
    assert_eq!(persistent.same_site.as_deref(), Some("Lax"));
    assert!(records.iter().all(|cookie| cookie.name != "clearable"));
    assert!(
        records
            .iter()
            .any(|cookie| cookie.name == "wrong-path" && cookie.path == "/private")
    );
    assert!(records.iter().any(|cookie| {
        cookie.name == "host-parent" && cookie.host_only && cookie.path == "/scope"
    }));

    service.flush().await.unwrap();
    drop(service);
    let reopened = reopen_test_service(dir.path()).await;
    let names: Vec<_> = reopened
        .cookie_records()
        .into_iter()
        .map(|cookie| cookie.name)
        .collect();
    assert_eq!(names, ["persistent"], "{names:?}");
}

#[tokio::test]
async fn postman_collection_and_global_writes_flow_to_later_runs() {
    let service = Service::in_memory(settings()).unwrap();
    let (url, server) = serve_many(2, 200);
    let document = serde_json::json!({
        "info": {"name": "Script variables"},
        "item": [{
            "name": "Set values",
            "request": {"method": "GET", "url": "{{base}}/set"},
            "event": [{
                "listen": "prerequest",
                "script": {"exec": [
                    "pm.collectionVariables.set('shared', 'collection-value');",
                    "pm.globals.set('global-value', 'global-value');"
                ]}
            }]
        }, {
            "name": "Read values",
            "request": {
                "method": "GET",
                "url": "{{base}}/read",
                "header": [
                    {"key": "X-Shared", "value": "{{shared}}"},
                    {"key": "X-Global", "value": "{{global-value}}"}
                ]
            },
            "event": [{
                "listen": "prerequest",
                "script": {"exec": [
                    "pm.request.upsertHeader('X-Collection', pm.collectionVariables.get('shared'));",
                    "pm.request.upsertHeader('X-Global', pm.globals.get('global-value'));"
                ]}
            }]
        }]
    })
    .to_string();
    service
        .import_postman(&document, None, Origin::Mcp)
        .await
        .unwrap();
    let collection = service.list_collections().into_iter().next().unwrap();
    let requests: Vec<_> = service
        .collection_tree(&collection.id)
        .unwrap()
        .all_requests()
        .into_iter()
        .cloned()
        .collect();
    let environment = service
        .create_environment(
            "script variables",
            [("base".to_owned(), url)].into_iter().collect(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    service
        .activate_environment(Some(&environment.id), Origin::Mcp)
        .await
        .unwrap();
    for request in requests {
        let outcome = service
            .send_request(
                &request.id,
                SendRequestOptions::default(),
                CancellationToken::new(),
                Origin::Mcp,
            )
            .await
            .unwrap();
        assert_eq!(outcome.response.status, 200);
    }
    let wires = server.join().unwrap();
    let second = wires[1].to_ascii_lowercase();
    assert!(second.contains("x-shared: collection-value"), "{second}");
    assert!(second.contains("x-global: global-value"), "{second}");
    assert!(
        second.contains("x-collection: collection-value"),
        "{second}"
    );

    let collection = service.get_collection(&collection.id).unwrap();
    let variables = collection
        .postman
        .as_deref()
        .and_then(|metadata| metadata.document.get("variable"))
        .and_then(serde_json::Value::as_array)
        .unwrap();
    assert!(variables.iter().any(|row| {
        row.get("key").and_then(serde_json::Value::as_str) == Some("shared")
            && row.get("value").and_then(serde_json::Value::as_str) == Some("collection-value")
    }));
}

#[tokio::test]
async fn postman_global_writes_survive_a_data_dir_reopen() {
    let dir = TempDir::new("postman-global-reopen");
    let service = Service::open_owned_for_tests(dir.path()).await.unwrap();
    let (url, server) =
        serve_once("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
    let document = serde_json::json!({
        "info": {"name": "Globals"},
        "item": [{
            "name": "Set global",
            "request": {"method": "GET", "url": url},
            "event": [{
                "listen": "prerequest",
                "script": {"exec": ["pm.globals.set('persisted', 'yes');"]}
            }]
        }]
    })
    .to_string();
    service
        .import_postman(&document, None, Origin::Mcp)
        .await
        .unwrap();
    let request_id = service
        .list_requests(&RequestFilter::default())
        .into_iter()
        .next()
        .unwrap()
        .id;
    let outcome = service
        .send_request(
            &request_id,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert_eq!(
        outcome
            .globals
            .iter()
            .find(|(name, _, _)| *name == "persisted")
            .map(|(_, value, _)| value),
        Some("yes")
    );
    server.join().unwrap();
    let globals = service.settings().globals;
    service.flush().await.unwrap();
    drop(service);
    assert!(persist_globals_eventually(dir.path(), &globals).await);
    let reopened = reopen_test_service(dir.path()).await;
    assert_eq!(
        reopened
            .settings()
            .globals
            .iter()
            .find(|(name, _, _)| *name == "persisted")
            .map(|(_, value, _)| value),
        Some("yes")
    );
}

#[tokio::test]
async fn cancellation_stops_the_request() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Slow", Origin::Mcp)
        .await
        .unwrap();
    let mut draft = RequestDraft {
        url: Some("http://127.0.0.1:9/never".into()),
        ..RequestDraft::default()
    };
    draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let outcome = service
        .send_request(
            &request.id,
            SendRequestOptions::default(),
            cancel,
            Origin::Mcp,
        )
        .await;
    assert!(matches!(
        outcome,
        Err(rustman_service::ServiceError::Cancelled)
    ));
}

#[tokio::test]
async fn a_request_times_out_at_the_configured_limit() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Slow", Origin::Mcp)
        .await
        .unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (_stream, _) = listener.accept().unwrap();
        std::thread::sleep(Duration::from_secs(3));
    });
    let mut draft = RequestDraft {
        url: Some(url),
        ..RequestDraft::default()
    };
    draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    let outcome = service
        .send_request(
            &request.id,
            SendRequestOptions {
                timeout: Some(Duration::from_secs(1)),
                ..SendRequestOptions::default()
            },
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert!(
        outcome
            .response
            .error
            .as_deref()
            .is_some_and(|error| error.contains("Request timed out")),
        "{:?}",
        outcome.response.error
    );
}

#[tokio::test]
async fn read_only_refuses_writes_and_secrets() {
    let service = Service::in_memory(ServiceSettings {
        permission: PermissionMode::ReadOnly,
        ..settings()
    })
    .unwrap();
    assert!(service.create_collection("No", Origin::Mcp).await.is_err());
    let err = service
        .request_view("missing", true)
        .expect_err("secrets need full access");
    assert_eq!(err.code(), "permission_denied");
}

#[tokio::test]
async fn secret_flags_are_checked_on_every_rpc_read_path() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Secrets", Origin::Mcp)
        .await
        .unwrap();
    let environment = service
        .create_environment(
            "dev",
            [("API_TOKEN".to_owned(), "real-token".to_owned())]
                .into_iter()
                .collect(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    let draft = RequestDraft {
        name: Some("Secret request".into()),
        url: Some("https://api.test/secret".into()),
        auth_type: Some(rustman_core::domain::request::AuthType::Bearer),
        bearer_token: Some("real-token".into()),
        ..RequestDraft::default()
    };
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();

    for (method, params) in [
        (
            "requests.get",
            serde_json::json!({"id": request.id, "include_secrets": true}),
        ),
        (
            "requests.list",
            serde_json::json!({"include_secrets": true}),
        ),
        (
            "requests.search",
            serde_json::json!({"query": "Secret", "include_secrets": true}),
        ),
        (
            "collections.get",
            serde_json::json!({"id": collection.id, "include_secrets": true}),
        ),
        (
            "environments.list",
            serde_json::json!({"include_secrets": true}),
        ),
        (
            "environments.get",
            serde_json::json!({"id": environment.id, "include_secrets": true}),
        ),
    ] {
        let error = rustman_service::rpc::dispatch(&service, method, params)
            .await
            .expect_err(method);
        assert_eq!(error.code(), "permission_denied", "{method}");
    }

    let shown = rustman_service::rpc::dispatch(
        &service,
        "requests.get",
        serde_json::json!({"id": request.id}),
    )
    .await
    .unwrap();
    assert_eq!(shown["bearer_token"], "***");

    service.set_settings(ServiceSettings {
        permission: PermissionMode::FullAccess,
        ..settings()
    });
    let full = rustman_service::rpc::dispatch(
        &service,
        "requests.get",
        serde_json::json!({"id": request.id, "include_secrets": true}),
    )
    .await
    .unwrap();
    assert_eq!(full["bearer_token"], "real-token");
}

#[tokio::test]
async fn duplicate_names_are_numbered() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service.create_collection("C", Origin::Mcp).await.unwrap();
    let mut draft = RequestDraft {
        name: Some("Ping".into()),
        url: Some("https://api.test/ping".into()),
        ..RequestDraft::default()
    };
    draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    let first = service
        .duplicate_request(&request.id, None, Origin::Mcp)
        .await
        .unwrap();
    let second = service
        .duplicate_request(&request.id, None, Origin::Mcp)
        .await
        .unwrap();
    assert_eq!(first.name, "Ping copy");
    assert_eq!(second.name, "Ping copy 2");
    let listed = service.list_requests(&RequestFilter {
        collection_id: Some(collection.id.clone()),
        ..RequestFilter::default()
    });
    assert_eq!(listed.len(), 3);
}

#[tokio::test]
async fn raw_requests_do_not_need_a_saved_row() {
    let service = Service::in_memory(settings()).unwrap();
    let (url, server) = serve_once(
        &b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"[..],
    );
    let raw = rustman_service::RawRequest {
        method: rustman_core::domain::request::HttpMethod::Post,
        url,
        body: "{}".into(),
        body_type: rustman_core::domain::request::BodyType::Json,
        ..rustman_service::RawRequest::default()
    };
    let outcome = service
        .send_raw(
            raw,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    let wire = server.join().unwrap();
    assert!(wire.starts_with("POST "), "{wire}");
    assert_eq!(outcome.response.status, 201);
    assert!(outcome.history_id.is_none(), "history is opt-in here");
}

#[tokio::test]
async fn a_raw_request_uses_the_environment_it_names() {
    let service = Service::in_memory(settings()).unwrap();
    let (url, server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let target = service
        .create_environment(
            "dev",
            [("base_url".to_owned(), url)].into_iter().collect(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    let active = service
        .create_environment(
            "prod",
            [("base_url".to_owned(), "http://127.0.0.1:9".to_owned())]
                .into_iter()
                .collect(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    service
        .activate_environment(Some(&active.id), Origin::Mcp)
        .await
        .unwrap();

    let outcome = service
        .send_raw(
            rustman_service::RawRequest {
                url: "{{base_url}}/raw".into(),
                ..rustman_service::RawRequest::default()
            },
            SendRequestOptions {
                environment_id: Some(target.id.clone()),
                ..SendRequestOptions::default()
            },
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();

    assert_eq!(outcome.response.status, 200, "{:?}", outcome.response.error);
    assert!(server.join().unwrap().starts_with("GET /raw"));
}

#[tokio::test]
async fn response_secrets_stay_out_of_read_write_results() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Secrets", Origin::Mcp)
        .await
        .unwrap();
    let body = r#"{"access_token":"real-token","user":{"refresh_token":"refresh-secret","id":1}}"#;
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nSet-Cookie: sid=secret\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (url, server) = serve_once(response.into_bytes());
    let mut draft = RequestDraft {
        url: Some(url),
        ..RequestDraft::default()
    };
    draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();

    let shown = rustman_service::rpc::dispatch(
        &service,
        "requests.send",
        serde_json::json!({"id": request.id}),
    )
    .await
    .unwrap();
    let body = shown["response"]["body"].as_str().unwrap();
    assert!(
        !body.contains("real-token") && !body.contains("refresh-secret"),
        "{body}"
    );
    assert_eq!(shown["response"]["headers"]["set-cookie"], "***");
    assert_eq!(shown["response_redacted"]["secrets_masked"], true);
    assert!(server.join().unwrap().starts_with("GET "));

    let hidden = rustman_service::rpc::dispatch(
        &service,
        "requests.last_response",
        serde_json::json!({"id": request.id}),
    )
    .await
    .unwrap();
    assert!(
        !hidden["response"]["body"]
            .as_str()
            .unwrap()
            .contains("real-token")
    );

    service.set_settings(ServiceSettings {
        permission: PermissionMode::FullAccess,
        ..settings()
    });
    let raw = rustman_service::rpc::dispatch(
        &service,
        "requests.last_response",
        serde_json::json!({"id": request.id, "include_secrets": true}),
    )
    .await
    .unwrap();
    assert!(
        raw["response"]["body"]
            .as_str()
            .unwrap()
            .contains("real-token")
    );
}

#[tokio::test]
async fn plain_text_responses_need_full_access() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Text", Origin::Mcp)
        .await
        .unwrap();
    let (url, server) = serve_once(
        &b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 12\r\nConnection: close\r\n\r\nplain-secret"[..],
    );
    let draft = RequestDraft {
        url: Some(url),
        ..RequestDraft::default()
    };
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    let shown = rustman_service::rpc::dispatch(
        &service,
        "requests.send",
        serde_json::json!({"id": request.id}),
    )
    .await
    .unwrap();
    assert_eq!(shown["response"]["body"], "");
    assert_eq!(shown["response_redacted"]["body_redacted"], true);
    assert!(server.join().unwrap().starts_with("GET "));
}

#[tokio::test]
async fn a_response_value_can_be_captured_without_returning_it() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Capture", Origin::Mcp)
        .await
        .unwrap();
    let captured_value = "captured-token-value";
    let body = format!(r#"{{"data":{{"access_token":"{captured_value}"}}}}"#);
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (url, server) = serve_once(response.into_bytes());
    let draft = RequestDraft {
        url: Some(url),
        ..RequestDraft::default()
    };
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    let environment = service
        .create_environment("dev", std::collections::HashMap::new(), Origin::Mcp)
        .await
        .unwrap();
    service
        .send_request(
            &request.id,
            SendRequestOptions::recording(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    server.join().unwrap();

    let captured = rustman_service::rpc::dispatch(
        &service,
        "requests.capture_response_value",
        serde_json::json!({
            "request_id": request.id,
            "json_path": "$.data.access_token",
            "environment_id": environment.id,
            "variable_name": "access_token",
        }),
    )
    .await
    .unwrap();
    assert_eq!(captured["captured"], true);
    assert!(!captured.to_string().contains("captured-token-value"));
    assert_eq!(
        service.get_environment(&environment.id).unwrap().variables["access_token"],
        "captured-token-value"
    );
}

#[tokio::test]
async fn history_keeps_response_snapshots_for_diffing() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("History", Origin::Mcp)
        .await
        .unwrap();
    let mut ids = Vec::new();
    let mut request_ids = Vec::new();
    for body in ["{\"v\":1}", "{\"v\":2}"] {
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (url, server) = serve_once(response.into_bytes());
        let mut draft = RequestDraft {
            url: Some(url),
            ..RequestDraft::default()
        };
        draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
        let request = service
            .create_request(&collection.id, None, &draft, Origin::Mcp)
            .await
            .unwrap();
        request_ids.push(request.id.clone());
        let outcome = service
            .send_request(
                &request.id,
                SendRequestOptions::recording(),
                CancellationToken::new(),
                Origin::Mcp,
            )
            .await
            .unwrap();
        ids.push(outcome.history_id.unwrap());
        server.join().unwrap();
    }
    let compared = rustman_service::rpc::dispatch(
        &service,
        "history.compare",
        serde_json::json!({"left": ids[0], "right": ids[1]}),
    )
    .await
    .unwrap();
    assert_eq!(compared["body_equal"], false);
    assert_eq!(compared["left"]["body_available"], true);
    assert_eq!(compared["right"]["body_available"], true);

    let saved = service.get_request(&request_ids[0]).unwrap();
    let legacy = rustman_core::domain::history::HistoryEntry::new(saved, 200, 1);
    let legacy_id = legacy.id.clone();
    let thread = service.store_thread();
    thread
        .run_blocking(move |store| rustman_core::store::HistoryStore::append_history(store, legacy))
        .unwrap();
    let missing = rustman_service::rpc::dispatch(
        &service,
        "history.compare",
        serde_json::json!({"left": legacy_id, "right": format!("last:{}", request_ids[1])}),
    )
    .await
    .unwrap();
    assert!(missing["body_equal"].is_null());
}

#[tokio::test]
async fn generated_tests_are_valid_scripts() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Generated", Origin::Mcp)
        .await
        .unwrap();
    let body = r#"{"id":7,"data":{"access_token":"x"}}"#;
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (url, server) = serve_once(response.into_bytes());
    let mut draft = RequestDraft {
        url: Some(url),
        ..RequestDraft::default()
    };
    draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    service
        .send_request(
            &request.id,
            SendRequestOptions::recording(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    server.join().unwrap();

    let generated = rustman_service::rpc::dispatch(
        &service,
        "diagnostics.generate_tests",
        serde_json::json!({"id": request.id}),
    )
    .await
    .unwrap();
    let script = generated["test_script"].as_str().unwrap();
    assert!(script.contains("response.status == 200"), "{script}");
    assert!(script.contains("response.json().id != null"), "{script}");
    assert!(
        !script.contains("undefined") && !script.contains("assert("),
        "{script}"
    );
    assert_eq!(generated["validation"]["error"], serde_json::Value::Null);
    assert_eq!(generated["validation"]["failed"], 0, "{generated}");
}

#[tokio::test]
async fn collection_runs_are_serial_and_report_their_status() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Serial", Origin::Mcp)
        .await
        .unwrap();
    let env = service
        .create_environment(
            "dev",
            [("token".to_owned(), "initial".to_owned())]
                .into_iter()
                .collect(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    service
        .activate_environment(Some(&env.id), Origin::Mcp)
        .await
        .unwrap();
    let (url, server) = serve_many(2, 200);
    let mut first = RequestDraft {
        url: Some(url.clone()),
        pre_request_script: Some("set_env(\"token\", \"from-a\")".into()),
        ..RequestDraft::default()
    };
    first.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let first = service
        .create_request(&collection.id, None, &first, Origin::Mcp)
        .await
        .unwrap();
    let mut second = RequestDraft {
        url: Some(url),
        headers: Some(vec![rustman_core::domain::request::KeyValue {
            id: "h".into(),
            key: "X-Token".into(),
            value: "{{token}}".into(),
            enabled: true,
        }]),
        ..RequestDraft::default()
    };
    second.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let second = service
        .create_request(&collection.id, None, &second, Origin::Mcp)
        .await
        .unwrap();
    let run = service
        .start_run(
            "collection",
            vec![first.id.clone(), second.id.clone()],
            rustman_service::RunOptions::default(),
        )
        .unwrap();
    let state = wait_run(&service, &run).await;
    assert_eq!(state.status, "completed", "{state:?}");
    assert_eq!(state.concurrency, 1);
    assert_eq!(
        state
            .results
            .iter()
            .map(|result| result.sequence)
            .collect::<Vec<_>>(),
        [0, 1]
    );
    let wires = server.join().unwrap();
    assert!(
        wires[1].to_ascii_lowercase().contains("x-token: from-a"),
        "the second request saw the first request's env write: {wires:?}"
    );

    let cancelled =
        rustman_service::rpc::dispatch(&service, "runs.cancel", serde_json::json!({"run_id": run}))
            .await
            .unwrap();
    assert_eq!(cancelled["status"], "completed");
    assert_eq!(cancelled["cancelled"], false);
}

#[tokio::test]
async fn finished_runs_and_their_redacted_response_links_survive_a_reopen() {
    let dir = TempDir::new("run-ledger");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let collection = service
        .create_collection("Ledger", Origin::Mcp)
        .await
        .unwrap();
    let (url, server) =
        serve_once(&b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\nConnection: close\r\n\r\nfail"[..]);
    let mut draft = RequestDraft {
        name: Some("Fails once".into()),
        url: Some(url),
        ..RequestDraft::default()
    };
    draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    let run_id = service
        .start_run(
            "collection",
            vec![request.id],
            rustman_service::RunOptions {
                origin: Origin::Mcp,
                record_history: true,
                ..rustman_service::RunOptions::default()
            },
        )
        .unwrap();
    let run = wait_run(&service, &run_id).await;
    server.join().unwrap();
    assert_eq!(run.status, "failed");
    let response = rustman_service::rpc::dispatch(
        &service,
        "runs.report",
        serde_json::json!({"run_id": run_id}),
    )
    .await
    .unwrap();
    assert_eq!(response["summary"]["failed"], 1);
    let history_id = response["results"][0]["history_id"]
        .as_str()
        .expect("history response link");
    let history = rustman_service::rpc::dispatch(
        &service,
        "history.detail",
        serde_json::json!({"id": history_id}),
    )
    .await
    .unwrap();
    assert_eq!(history["status"], 500);

    service.flush().await.unwrap();
    drop(service);
    let reopened = reopen_service(dir.path()).await;
    let history = reopened.list_run_history(100).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, run_id);
    assert_eq!((history[0].passed, history[0].failed), (0, 1));
    let detail = reopened.run_history_detail(&run_id).await.unwrap();
    assert_eq!(detail.results[0].history_id.as_deref(), Some(history_id));
    assert!(
        reopened.clear_run_history(false).await.is_err(),
        "clearing must be explicit"
    );
    reopened.clear_run_history(true).await.unwrap();
    assert!(reopened.list_run_history(100).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_run_left_running_by_a_crashed_process_reopens_as_interrupted() {
    let dir = TempDir::new("run-ledger-interrupted");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let run = rustman_service::RunState {
        id: "run-interrupted".into(),
        kind: "collection".into(),
        status: "running".into(),
        paused: false,
        started_at_ms: 10,
        finished_at_ms: None,
        total: 2,
        completed: 1,
        concurrency: 1,
        results: Vec::new(),
    };
    service
        .store_thread()
        .run(move |store| {
            rustman_store::save_run(store.connection(), &run)
                .map_err(rustman_core::store::StoreError::new)
        })
        .await
        .unwrap();
    service.flush().await.unwrap();
    drop(service);

    let reopened = reopen_service(dir.path()).await;
    let history = reopened.list_run_history(100).await.unwrap();
    assert_eq!(history[0].status, "interrupted");
    assert!(history[0].finished_at_ms.is_some());
    let detail = reopened
        .run_history_detail("run-interrupted")
        .await
        .unwrap();
    assert_eq!(detail.status, "interrupted");
    assert_eq!(detail.completed, 1);
}

#[tokio::test]
async fn postman_info_uses_one_based_runner_iterations_and_zero_for_manual_sends() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Iterations", Origin::Mcp)
        .await
        .unwrap();
    let environment = service
        .create_environment("iterations", Default::default(), Origin::Mcp)
        .await
        .unwrap();
    service
        .activate_environment(Some(&environment.id), Origin::Mcp)
        .await
        .unwrap();
    let (url, server) = serve_many(3, 200);
    let mut draft = RequestDraft {
        url: Some(url),
        ..RequestDraft::default()
    };
    draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let mut request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    request.postman = Some(Box::new(
        rustman_core::domain::collection::PostmanRequestMetadata {
            rows: None,
            item: serde_json::json!({
                "event": [{
                    "listen": "test",
                    "script": {"exec": [
                        "pm.environment.set(`iteration-${pm.info.iteration}`, \"seen\");",
                        "pm.test(\"iteration is visible\", function () {",
                        "  pm.expect(pm.info.iteration).to.be.at.least(0);",
                        "});"
                    ]}
                }]
            })
            .as_object()
            .unwrap()
            .clone(),
            request: Default::default(),
        },
    ));
    service
        .apply(
            vec![Change::PutRequest(Box::new(request.clone()))],
            Origin::Mcp,
        )
        .await
        .unwrap();

    let run = service
        .start_run(
            "collection",
            vec![request.id.clone()],
            rustman_service::RunOptions {
                iterations: 2,
                ..rustman_service::RunOptions::default()
            },
        )
        .unwrap();
    let state = wait_run(&service, &run).await;
    assert_eq!(state.status, "completed", "{state:?}");
    assert_eq!(
        state
            .results
            .iter()
            .map(|result| result.iteration)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    let environment = service.get_environment(&environment.id).unwrap();
    assert_eq!(
        environment.variables.get("iteration-1").map(String::as_str),
        Some("seen")
    );
    assert_eq!(
        environment.variables.get("iteration-2").map(String::as_str),
        Some("seen")
    );

    service
        .send_request(
            &request.id,
            SendRequestOptions::recording(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    let environment = service.get_environment(&environment.id).unwrap();
    assert_eq!(
        environment.variables.get("iteration-0").map(String::as_str),
        Some("seen")
    );
    server.join().unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn concurrent_runs_isolate_environment_collection_and_global_writes() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Concurrent variables", Origin::Mcp)
        .await
        .unwrap();
    let environment = service
        .create_environment("concurrent", Default::default(), Origin::Mcp)
        .await
        .unwrap();
    service
        .activate_environment(Some(&environment.id), Origin::Mcp)
        .await
        .unwrap();
    let (url, server) = serve_many(2, 200);
    let mut requests = Vec::new();
    for (path, value) in [("one", "first"), ("two", "second")] {
        let mut draft = RequestDraft {
            url: Some(format!("{url}/{path}")),
            ..RequestDraft::default()
        };
        draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
        let mut request = service
            .create_request(&collection.id, None, &draft, Origin::Mcp)
            .await
            .unwrap();
        request.postman = Some(Box::new(
            rustman_core::domain::collection::PostmanRequestMetadata {
                rows: None,
                item: serde_json::json!({
                    "event": [{
                        "listen": "test",
                        "script": {"exec": [format!(
                            "pm.globals.set(\"winner\", \"{value}\");\
                             pm.collectionVariables.set(\"winner\", \"{value}\");\
                             pm.environment.set(\"winner\", \"{value}\");"
                        )]}
                    }]
                })
                .as_object()
                .unwrap()
                .clone(),
                request: Default::default(),
            },
        ));
        service
            .apply(
                vec![Change::PutRequest(Box::new(request.clone()))],
                Origin::Mcp,
            )
            .await
            .unwrap();
        requests.push(request);
    }

    let run = service
        .start_run(
            "collection",
            requests.iter().map(|request| request.id.clone()).collect(),
            rustman_service::RunOptions {
                concurrency: 2,
                ..rustman_service::RunOptions::default()
            },
        )
        .unwrap();
    let state = wait_run(&service, &run).await;
    assert_eq!(state.status, "completed", "{state:?}");
    assert_eq!(state.completed, 2);
    assert!(
        service
            .settings()
            .globals
            .iter()
            .all(|(name, _, _)| name != "winner"),
        "a concurrent task persisted a Global write"
    );
    let environment = service.get_environment(&environment.id).unwrap();
    assert!(!environment.variables.contains_key("winner"));
    let collection = service.get_collection(&collection.id).unwrap();
    assert!(
        collection
            .postman
            .as_ref()
            .and_then(|metadata| metadata.document.get("variable"))
            .is_none(),
        "a concurrent task persisted a Collection write"
    );
    server.join().unwrap();
}

#[tokio::test]
async fn runner_delay_spaces_request_launches_in_the_scheduler() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Delay", Origin::Mcp)
        .await
        .unwrap();
    let (url, server) = serve_many_timed(3, 200);
    let mut request_ids = Vec::new();
    for name in ["one", "two", "three"] {
        let mut draft = RequestDraft {
            name: Some(name.into()),
            url: Some(url.clone()),
            ..RequestDraft::default()
        };
        draft.method = Some(rustman_core::domain::request::HttpMethod::Get);
        request_ids.push(
            service
                .create_request(&collection.id, None, &draft, Origin::Mcp)
                .await
                .unwrap()
                .id,
        );
    }

    let delay = Duration::from_millis(250);
    let run = service
        .start_run(
            "collection",
            request_ids,
            rustman_service::RunOptions {
                concurrency: 3,
                delay,
                ..rustman_service::RunOptions::default()
            },
        )
        .unwrap();
    let state = wait_run(&service, &run).await;
    assert_eq!(state.status, "completed", "{state:?}");
    assert_eq!(
        state
            .results
            .iter()
            .map(|result| result.sequence)
            .collect::<Vec<_>>(),
        [0, 1, 2]
    );
    let launches = server.join().unwrap();
    assert_eq!(launches.len(), 3);
    // Connection setup can delay observation of the first request under a
    // loaded CI runner. The full span still proves that every launch waited in
    // the scheduler instead of sleeping independently in each request task.
    let span = launches[2] - launches[0];
    assert!(
        span >= delay * 7 / 5,
        "requests launched too close together: {launches:?}, span={span:?}"
    );
}

#[tokio::test]
async fn run_rejects_request_limit_before_dispatch() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Limit", Origin::Mcp)
        .await
        .unwrap();
    let request = service
        .create_request(&collection.id, None, &RequestDraft::default(), Origin::Mcp)
        .await
        .unwrap();
    let error = service
        .start_run(
            "collection",
            vec![request.id; 600],
            rustman_service::RunOptions {
                iterations: 2,
                ..Default::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.code(), "limit_exceeded");
    assert!(error.to_string().contains("1200"));
    assert!(error.to_string().contains("1000"));
}

#[tokio::test]
async fn stop_on_error_has_its_own_status() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Stop", Origin::Mcp)
        .await
        .unwrap();
    let (url, server) = serve_many(1, 200);
    let mut failing = RequestDraft {
        url: Some(url.clone()),
        test_script: Some("test(\"always fails\", false)".into()),
        ..RequestDraft::default()
    };
    failing.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let failing = service
        .create_request(&collection.id, None, &failing, Origin::Mcp)
        .await
        .unwrap();
    let mut second = RequestDraft {
        url: Some(url),
        ..RequestDraft::default()
    };
    second.method = Some(rustman_core::domain::request::HttpMethod::Get);
    let second = service
        .create_request(&collection.id, None, &second, Origin::Mcp)
        .await
        .unwrap();
    let run = service
        .start_run(
            "collection",
            vec![failing.id, second.id],
            rustman_service::RunOptions {
                stop_on_error: true,
                ..rustman_service::RunOptions::default()
            },
        )
        .unwrap();
    let state = wait_run(&service, &run).await;
    assert_eq!(state.status, "stopped_on_error", "{state:?}");
    assert_eq!(state.completed, 1);
    server.join().unwrap();
}

#[tokio::test]
async fn load_tests_need_full_access_and_confirmation() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Load", Origin::Mcp)
        .await
        .unwrap();
    let draft = RequestDraft {
        url: Some("http://127.0.0.1:9/never".into()),
        ..RequestDraft::default()
    };
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    let denied = rustman_service::rpc::dispatch(
        &service,
        "diagnostics.load_test",
        serde_json::json!({"id": request.id, "confirm": true}),
    )
    .await
    .expect_err("read_write may not start a load test");
    assert_eq!(denied.code(), "permission_denied");

    service.set_settings(ServiceSettings {
        permission: PermissionMode::FullAccess,
        ..settings()
    });
    let unconfirmed = rustman_service::rpc::dispatch(
        &service,
        "diagnostics.load_test",
        serde_json::json!({"id": request.id}),
    )
    .await
    .expect_err("a load test needs confirm");
    assert_eq!(unconfirmed.code(), "confirmation_required");
}

#[tokio::test]
async fn mcp_runs_follow_nested_collection_tree_order() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Order", Origin::Mcp)
        .await
        .unwrap();
    let group = service
        .create_group(&collection.id, None, "Parent", Origin::Mcp)
        .await
        .unwrap();
    let child = service
        .create_group(&collection.id, Some(&group.id), "Child", Origin::Mcp)
        .await
        .unwrap();
    let draft = RequestDraft {
        url: Some("http://127.0.0.1:9/".into()),
        ..Default::default()
    };
    let nested = service
        .create_request(&collection.id, Some(&child.id), &draft, Origin::Mcp)
        .await
        .unwrap();
    let root = service
        .create_request(&collection.id, None, &draft, Origin::Mcp)
        .await
        .unwrap();
    let parent = service
        .create_request(&collection.id, Some(&group.id), &draft, Origin::Mcp)
        .await
        .unwrap();
    for (method, params, expected) in [
        (
            "runs.collection",
            serde_json::json!({"collection_id": collection.id}),
            vec![root.id.clone(), parent.id.clone(), nested.id.clone()],
        ),
        (
            "runs.collection",
            serde_json::json!({"collection_id": collection.id, "group_id": group.id}),
            vec![parent.id.clone(), nested.id.clone()],
        ),
        (
            "runs.group",
            serde_json::json!({"group_id": group.id}),
            vec![parent.id.clone(), nested.id.clone()],
        ),
    ] {
        let response = rustman_service::rpc::dispatch(&service, method, params)
            .await
            .unwrap();
        let state = wait_run(&service, response["id"].as_str().unwrap()).await;
        assert_eq!(
            state
                .results
                .iter()
                .map(|result| result.request_id.clone())
                .collect::<Vec<_>>(),
            expected
        );
    }
}

async fn wait_run(service: &Service, run_id: &str) -> rustman_service::RunState {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let state = service.run_state(run_id).unwrap();
        if state.status != "running" {
            return state;
        }
        assert!(Instant::now() < deadline, "run did not finish: {state:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn variable_scopes_resolve_once_through_the_shared_send_pipeline() {
    let service = Service::in_memory(settings()).unwrap();
    let (url, server) =
        serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
    let mut collection = service
        .create_collection("Scopes", Origin::Mcp)
        .await
        .unwrap();
    collection.postman = serde_json::from_value(serde_json::json!({
        "variable": [
            {"key": "host", "value": "collection"},
            {"key": "path", "value": "collection"}
        ]
    }))
    .unwrap();
    service
        .apply(vec![Change::PutCollection(collection.clone())], Origin::Mcp)
        .await
        .unwrap();
    let request = service
        .create_request(
            &collection.id,
            None,
            &RequestDraft {
                name: Some("Scoped".into()),
                url: Some(format!("{url}/{{{{host}}}}/{{{{path}}}}")),
                ..RequestDraft::default()
            },
            Origin::Mcp,
        )
        .await
        .unwrap();
    let environment = service
        .create_environment(
            "dev",
            [
                ("host".to_owned(), "environment".to_owned()),
                ("path".to_owned(), "environment".to_owned()),
            ]
            .into(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    service
        .activate_environment(Some(&environment.id), Origin::Mcp)
        .await
        .unwrap();
    service.set_settings(ServiceSettings {
        globals: Variables::from_pairs([
            ("host".to_owned(), "global".to_owned()),
            ("path".to_owned(), "global".to_owned()),
        ]),
        ..settings()
    });

    let outcome = service
        .send_request(
            &request.id,
            SendRequestOptions {
                environment_id: Some(environment.id.clone()),
                variable_overrides: Variables::from_pairs([(
                    "host".to_owned(),
                    "request".to_owned(),
                )]),
                ..SendRequestOptions::default()
            },
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert_eq!(outcome.response.status, 200, "{:?}", outcome.response.error);
    assert!(
        outcome.variable_issues.is_empty(),
        "{:?}",
        outcome.variable_issues
    );
    assert_eq!(
        service.get_environment(&environment.id).unwrap().variables["host"],
        "environment"
    );
    assert!(
        server
            .join()
            .unwrap()
            .starts_with("GET /request/environment")
    );
}

#[tokio::test]
async fn sse_events_flow_through_the_shared_service_pipeline() {
    let service = Service::in_memory(settings()).unwrap();
    let stream = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
        "event: content_block_delta\n",
        "data: {\"delta\":{\"text\":\" World\"}}\n\n",
        "data: [DONE]\n\n",
    );
    let (url, server) = serve_once(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{stream}",
            stream.len()
        )
        .into_bytes(),
    );
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let sse = SseOptions::new(move |update| sink.lock().unwrap().push(update));
    let mut request =
        rustman_core::domain::collection::SavedRequest::new_in("sse".into(), "SSE".into());
    request.url = url;
    let outcome = service
        .send_draft(
            request,
            None,
            SendRequestOptions {
                sse: Some(sse),
                ..SendRequestOptions::default()
            },
            CancellationToken::new(),
            Origin::Gui,
        )
        .await
        .unwrap();
    assert_eq!(outcome.response.status, 200, "{:?}", outcome.response.error);
    let updates = seen.lock().unwrap();
    assert!(matches!(
        updates[0],
        SseUpdate::Connected { status: 200, .. }
    ));
    assert_eq!(
        updates
            .iter()
            .filter(|update| matches!(update, SseUpdate::Event(_)))
            .count(),
        3
    );
    assert!(matches!(
        updates.last(),
        Some(SseUpdate::Ended { events: 3, .. })
    ));
    server.join().unwrap();
}

#[tokio::test]
async fn request_timeout_and_redirect_policy_override_service_defaults() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Network", Origin::Mcp)
        .await
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let slow_url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut chunk = [0; 1024];
        while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
            let read = stream.read(&mut chunk).unwrap();
            assert!(read > 0);
            request.extend_from_slice(&chunk[..read]);
        }
        std::thread::sleep(Duration::from_millis(1_600));
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
    });
    let slow = service
        .create_request(
            &collection.id,
            None,
            &RequestDraft {
                url: Some(slow_url),
                timeout_ms: Some(Some(1_000)),
                ..RequestDraft::default()
            },
            Origin::Mcp,
        )
        .await
        .unwrap();
    let outcome = service
        .send_request(
            &slow.id,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert!(
        outcome
            .response
            .error
            .as_deref()
            .is_some_and(|error| error.contains("timed out"))
    );
    server.join().unwrap();

    let (redirect_url, redirect_server) = serve_once(
        b"HTTP/1.1 302 Found\r\nLocation: https://elsewhere.invalid/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
    );
    let redirect = service
        .create_request(
            &collection.id,
            None,
            &RequestDraft {
                url: Some(redirect_url),
                follow_redirects: Some(false),
                ..RequestDraft::default()
            },
            Origin::Mcp,
        )
        .await
        .unwrap();
    let outcome = service
        .send_request(
            &redirect.id,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert_eq!(outcome.response.status, 302);
    assert!(outcome.response.redirects.is_empty());
    redirect_server.join().unwrap();
}

#[tokio::test]
async fn session_cookies_from_one_send_are_replayed_to_the_same_origin() {
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("Cookies", Origin::Mcp)
        .await
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let mut wires = Vec::new();
        for index in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                let read = stream.read(&mut chunk).unwrap();
                assert!(read > 0);
                request.extend_from_slice(&chunk[..read]);
            }
            wires.push(String::from_utf8_lossy(&request).into_owned());
            let cookie = if index == 0 {
                "Set-Cookie: sid=shared; Path=/; HttpOnly\r\n"
            } else {
                ""
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\n{cookie}Content-Length: 2\r\nConnection: close\r\n\r\nok"
            );
            stream.write_all(response.as_bytes()).unwrap();
        }
        wires
    });
    for index in 0..2 {
        if index == 1 {
            let mut changed = settings();
            changed.tls.accept_invalid_certs = true;
            service.set_settings(changed);
        }
        let request = service
            .create_request(
                &collection.id,
                None,
                &RequestDraft {
                    name: Some(format!("Cookie {index}")),
                    url: Some(format!("{url}/cookie/{index}")),
                    ..RequestDraft::default()
                },
                Origin::Mcp,
            )
            .await
            .unwrap();
        let outcome = service
            .send_request(
                &request.id,
                SendRequestOptions::default(),
                CancellationToken::new(),
                Origin::Mcp,
            )
            .await
            .unwrap();
        assert_eq!(outcome.response.status, 200);
    }
    let wires = server.join().unwrap();
    assert!(!wires[0].to_ascii_lowercase().contains("cookie: sid=shared"));
    assert!(wires[1].to_ascii_lowercase().contains("cookie: sid=shared"));
}

#[tokio::test]
async fn mcp_persists_set_cookie_on_success_error_and_server_failure() {
    let dir = TempDir::new("service-mcp-cookie-statuses");
    let service = Service::open_owned_for_tests(dir.path()).await.unwrap();
    let collection = service
        .create_collection("Cookie statuses", Origin::Mcp)
        .await
        .unwrap();
    for status in [200_u16, 401, 403, 500] {
        let cookie = format!("sid{status}=value{status}; Path=/; Max-Age=3600");
        let (url, server) = serve_once(format!(
            "HTTP/1.1 {status} Test\r\nSet-Cookie: {cookie}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
        ));
        let request = service
            .create_request(
                &collection.id,
                None,
                &RequestDraft {
                    name: Some(format!("Status {status}")),
                    url: Some(format!("{url}/status/{status}")),
                    ..RequestDraft::default()
                },
                Origin::Mcp,
            )
            .await
            .unwrap();
        let outcome = service
            .send_request(
                &request.id,
                SendRequestOptions::default(),
                CancellationToken::new(),
                Origin::Mcp,
            )
            .await
            .unwrap();
        assert_eq!(outcome.response.status, status);
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        assert!(service.cookie_records().iter().any(|record| {
            record.name == format!("sid{status}") && record.value == format!("value{status}")
        }));
        server.join().unwrap();
    }
    service.flush().await.unwrap();
    drop(service);

    let reopened = reopen_test_service(dir.path()).await;
    let names: std::collections::BTreeSet<_> = reopened
        .cookie_records()
        .into_iter()
        .map(|cookie| cookie.name)
        .collect();
    for status in [200, 401, 403, 500] {
        assert!(names.contains(&format!("sid{status}")), "{names:?}");
    }
}

#[tokio::test]
async fn a_persistent_cookie_saved_by_mcp_is_replayed_after_reopening() {
    let dir = TempDir::new("service-mcp-cookie-replay");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let mut wires = Vec::new();
        for index in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut chunk = [0_u8; 1024];
            while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                let read = stream.read(&mut chunk).unwrap();
                assert!(read > 0);
                request.extend_from_slice(&chunk[..read]);
            }
            wires.push(String::from_utf8_lossy(&request).into_owned());
            let cookie = if index == 0 {
                "Set-Cookie: sid=replayed; Path=/; HttpOnly; Max-Age=3600\r\n"
            } else {
                ""
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\n{cookie}Content-Length: 2\r\nConnection: close\r\n\r\nok"
            );
            stream.write_all(response.as_bytes()).unwrap();
        }
        wires
    });

    let service = Service::open_owned_for_tests(dir.path()).await.unwrap();
    let collection = service
        .create_collection("Cookie replay", Origin::Mcp)
        .await
        .unwrap();
    let request = service
        .create_request(
            &collection.id,
            None,
            &RequestDraft {
                name: Some("Replay".into()),
                url: Some(format!("{url}/session")),
                ..RequestDraft::default()
            },
            Origin::Mcp,
        )
        .await
        .unwrap();
    let first = service
        .send_request(
            &request.id,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert_eq!(first.response.status, 200);
    assert!(first.warnings.is_empty(), "{:?}", first.warnings);
    service.flush().await.unwrap();
    drop(service);

    let service = Service::open_owned_for_tests(dir.path()).await.unwrap();
    let second = service
        .send_request(
            &request.id,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert_eq!(second.response.status, 200);
    let wires = server.join().unwrap();
    assert!(
        !wires[0]
            .to_ascii_lowercase()
            .contains("cookie: sid=replayed")
    );
    assert!(
        wires[1]
            .to_ascii_lowercase()
            .contains("cookie: sid=replayed")
    );
}

#[tokio::test]
async fn an_unchanged_mcp_cookie_jar_does_not_write_the_session_again() {
    let dir = TempDir::new("service-mcp-cookie-dirty");
    let service = Service::open_owned_for_tests(dir.path()).await.unwrap();
    let collection = service
        .create_collection("Cookie writes", Origin::Mcp)
        .await
        .unwrap();
    let (url, first_server) = serve_once(
        "HTTP/1.1 200 OK\r\nSet-Cookie: stable=value; Path=/; Max-Age=3600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
    );
    let request = service
        .create_request(
            &collection.id,
            None,
            &RequestDraft {
                name: Some("Stable".into()),
                url: Some(format!("{url}/stable")),
                ..RequestDraft::default()
            },
            Origin::Mcp,
        )
        .await
        .unwrap();
    service
        .send_request(
            &request.id,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    first_server.join().unwrap();
    service.flush().await.unwrap();

    let saved_at = service
        .store_thread()
        .run(|store| {
            store
                .connection()
                .query_row(
                    "SELECT updated_at FROM secure_blobs WHERE kind = ?1",
                    [rustman_store::SECURE_COOKIE_JAR],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(|error| rustman_core::store::StoreError::new(error.to_string()))
        })
        .await
        .unwrap();

    let (url, second_server) =
        serve_once("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
    let mut draft = service.get_request(&request.id).unwrap();
    draft.url = format!("{url}/unchanged");
    service
        .apply(
            vec![Change::PutRequest(Box::new(draft.clone()))],
            Origin::Mcp,
        )
        .await
        .unwrap();
    service
        .send_request(
            &request.id,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    second_server.join().unwrap();
    service.flush().await.unwrap();
    let saved_again = service
        .store_thread()
        .run(|store| {
            store
                .connection()
                .query_row(
                    "SELECT updated_at FROM secure_blobs WHERE kind = ?1",
                    [rustman_store::SECURE_COOKIE_JAR],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(|error| rustman_core::store::StoreError::new(error.to_string()))
        })
        .await
        .unwrap();
    assert_eq!(saved_again, saved_at, "an unchanged jar was written again");
}

#[tokio::test]
async fn a_read_only_mcp_send_keeps_cookies_in_memory_and_reports_them_unsaved() {
    let service = Service::ephemeral(settings()).unwrap();
    let (url, server) = serve_once(
        "HTTP/1.1 200 OK\r\nSet-Cookie: temp=memory; Path=/; Max-Age=3600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
    );
    let raw = rustman_service::RawRequest {
        url,
        ..rustman_service::RawRequest::default()
    };
    let outcome = service
        .send_raw(
            raw,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Mcp,
        )
        .await
        .unwrap();
    assert_eq!(outcome.response.status, 200, "{:?}", outcome.response.error);
    assert_eq!(outcome.warnings.len(), 1);
    assert!(outcome.warnings[0].contains("read-only workspace"));
    assert!(
        service
            .cookie_records()
            .iter()
            .any(|cookie| { cookie.name == "temp" && cookie.value == "memory" })
    );
    server.join().unwrap();
}

fn serve_many(count: usize, status: u16) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let mut wires = Vec::new();
        for _ in 0..count {
            let (mut stream, _) = listener.accept().unwrap();
            let mut raw = Vec::new();
            let mut buf = [0_u8; 4096];
            loop {
                let read = stream.read(&mut buf).unwrap();
                assert!(read > 0, "client closed before sending the request");
                raw.extend_from_slice(&buf[..read]);
                if raw.windows(4).any(|window| window == b"\r\n\r\n") && raw.len() < 65536 {
                    break;
                }
            }
            let body = b"{\"ok\":true}";
            let head = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
            wires.push(String::from_utf8_lossy(&raw).into_owned());
        }
        wires
    });
    (url, server)
}

fn serve_once_after(
    response: impl Into<Vec<u8>>,
    delay: Duration,
) -> (String, std::thread::JoinHandle<String>) {
    let response = response.into();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let mut raw = Vec::new();
        let mut buf = [0_u8; 4096];
        loop {
            let read = stream.read(&mut buf).unwrap();
            assert!(read > 0, "client closed before sending the request");
            raw.extend_from_slice(&buf[..read]);
            if raw.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        std::thread::sleep(delay);
        let _ = stream.write_all(&response);
        String::from_utf8_lossy(&raw).into_owned()
    });
    (url, server)
}

fn serve_many_timed(count: usize, status: u16) -> (String, std::thread::JoinHandle<Vec<Duration>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let started = Instant::now();
        let mut launches = Vec::new();
        for _ in 0..count {
            let (mut stream, _) = listener.accept().unwrap();
            launches.push(started.elapsed());
            let mut raw = Vec::new();
            let mut buf = [0_u8; 4096];
            loop {
                let read = stream.read(&mut buf).unwrap();
                assert!(read > 0, "client closed before sending the request");
                raw.extend_from_slice(&buf[..read]);
                if raw.windows(4).any(|window| window == b"\r\n\r\n") && raw.len() < 65536 {
                    break;
                }
            }
            let body = b"ok";
            let head = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
        }
        launches
    });
    (url, server)
}

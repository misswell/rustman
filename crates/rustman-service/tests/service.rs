use std::time::Duration;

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

    let reopened = Service::open_owned(dir.path()).await.unwrap();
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

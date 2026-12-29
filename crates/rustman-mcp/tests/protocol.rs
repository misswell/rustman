//! End-to-end MCP over an in-memory duplex: discovery, tools, resources and
//! prompts through the real rmcp client.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, GetPromptRequestParams, ReadResourceRequestParams};
use rustman_mcp::{Backend, RustmanServer};
use rustman_service::{PermissionMode, Service, ServiceSettings};
use rustman_testkit::serve_ntlm;
use serde_json::json;

const TOOL_NAMES: &[&str] = &[
    "batch_create_requests",
    "batch_update_requests",
    "batch_move_requests",
    "preview_import",
    "import_apipost",
    "list_import_batches",
    "rollback_import",
    "list_requests",
    "get_request",
    "create_request",
    "update_request",
    "delete_request",
    "duplicate_request",
    "search_requests",
    "send_request",
    "send_raw_request",
    "start_sse_stream",
    "poll_sse_stream",
    "cancel_sse_stream",
    "get_last_response",
    "capture_response_value",
    "list_collections",
    "get_collection",
    "create_collection",
    "update_collection",
    "delete_collection",
    "list_groups",
    "create_group",
    "update_group",
    "delete_group",
    "move_request",
    "list_environments",
    "get_environment",
    "create_environment",
    "update_environment",
    "delete_environment",
    "activate_environment",
    "get_environment_variables",
    "set_environment_variable",
    "delete_environment_variable",
    "list_cookies",
    "set_cookie",
    "delete_cookie",
    "clear_cookies",
    "run_collection",
    "run_group",
    "run_requests",
    "run_test",
    "get_test_results",
    "get_run_report",
    "cancel_run",
    "list_run_history",
    "get_run_history_detail",
    "clear_run_history",
    "rerun_failed_run",
    "list_history",
    "get_history_detail",
    "compare_responses",
    "clear_history",
    "import_curl",
    "export_curl",
    "import_postman_collection",
    "export_postman_collection",
    "import_openapi",
    "export_openapi",
    "compare_environments",
    "validate_openapi",
    "check_api_schema",
    "generate_test_cases",
    "analyze_response",
    "benchmark_request",
    "run_load_test",
];

async fn connect() -> (
    rmcp::service::RunningService<rmcp::RoleClient, ()>,
    tokio::task::JoinHandle<()>,
) {
    connect_with(ServiceSettings::default()).await
}

async fn connect_with(
    settings: ServiceSettings,
) -> (
    rmcp::service::RunningService<rmcp::RoleClient, ()>,
    tokio::task::JoinHandle<()>,
) {
    let service = Service::in_memory(settings).expect("in-memory service");
    service.use_in_memory_cookie_vault_for_tests();
    let server = RustmanServer::new(Backend::Local(service));
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    let task = tokio::spawn(async move {
        let running = server.serve(server_io).await.expect("server starts");
        let _ = running.waiting().await;
    });
    let client = ().serve(client_io).await.expect("client starts");
    (client, task)
}

#[tokio::test]
async fn all_tools_are_discoverable_with_schemas() {
    let (client, task) = connect().await;
    let tools = client.list_tools(None).await.expect("tools/list");
    assert_eq!(tools.tools.len(), TOOL_NAMES.len());
    for name in TOOL_NAMES {
        let tool = tools
            .tools
            .iter()
            .find(|tool| tool.name == *name)
            .unwrap_or_else(|| panic!("missing tool {name}"));
        assert!(
            tool.input_schema.get("type").is_some(),
            "{name} has no input schema"
        );
    }
    for name in [
        "delete_request",
        "rollback_import",
        "delete_collection",
        "delete_group",
        "delete_environment",
        "delete_environment_variable",
        "delete_cookie",
        "clear_cookies",
        "clear_history",
        "clear_run_history",
        "benchmark_request",
        "run_load_test",
    ] {
        let schema = &tools
            .tools
            .iter()
            .find(|tool| tool.name == name)
            .unwrap()
            .input_schema;
        let required = schema["required"]
            .as_array()
            .unwrap_or_else(|| panic!("{name} has no required list"));
        assert!(
            required.iter().any(|value| value == "confirm"),
            "{name} must require confirm"
        );
        assert_eq!(
            schema["properties"]["confirm"]["type"], "boolean",
            "{name} confirm must be a boolean"
        );
    }
    client.cancel().await.expect("cancel");
    task.await.expect("server task");
}

#[tokio::test]
async fn crud_and_environment_tools_reach_the_service() {
    let (client, task) = connect().await;
    let created = client
        .call_tool(
            CallToolRequestParams::new("create_collection")
                .with_arguments(json!({"name": "MCP demo"}).as_object().unwrap().clone()),
        )
        .await
        .expect("create_collection");
    let collection = created.structured_content.expect("structured result");
    let id = collection["id"].as_str().expect("collection id").to_owned();

    let listed = client
        .call_tool(
            CallToolRequestParams::new("list_collections")
                .with_arguments(json!({}).as_object().unwrap().clone()),
        )
        .await
        .expect("list_collections");
    let collections = listed
        .structured_content
        .clone()
        .unwrap_or_else(|| panic!("structured list: {listed:?}"));
    assert_eq!(collections["collections"][0]["name"], "MCP demo");

    let request = client
        .call_tool(
            CallToolRequestParams::new("create_request").with_arguments(
                json!({
                    "collection_id": id,
                    "name": "Hello",
                    "method": "GET",
                    "url": "https://example.com/hello"
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("create_request");
    let request = request.structured_content.expect("request");
    assert_eq!(request["url"], "https://example.com/hello");

    let environment = client
        .call_tool(
            CallToolRequestParams::new("create_environment").with_arguments(
                json!({"name": "Dev", "variables": {"host": "example.com"}})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .expect("create_environment");
    let environment = environment.structured_content.expect("environment");
    assert_eq!(environment["variables"]["host"], "example.com");

    let deleted = client
        .call_tool(
            CallToolRequestParams::new("delete_collection").with_arguments(
                json!({"id": id, "confirm": true})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .expect("delete_collection");
    assert_eq!(deleted.is_error, Some(false));

    client.cancel().await.expect("cancel");
    task.await.expect("server task");
}

#[tokio::test]
async fn mcp_streams_sse_events_before_the_response_ends() {
    let (client, task) = connect_with(ServiceSettings {
        permission: PermissionMode::FullAccess,
        ..ServiceSettings::default()
    })
    .await;
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind stream fixture");
    let url = format!("http://{}/events", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 4096];
        let _ = stream.read(&mut request);
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        stream.write_all(b"id: 1\ndata: first\n\n").unwrap();
        stream.flush().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        stream.write_all(b"id: 2\ndata: second\n\n").unwrap();
        stream.flush().unwrap();
    });
    let started = client
        .call_tool(
            CallToolRequestParams::new("start_sse_stream").with_arguments(
                json!({
                    "method": "GET",
                    "url": url,
                    "max_events": 8
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("start_sse_stream");
    assert_ne!(started.is_error, Some(true), "{started:?}");
    let started = started.structured_content.expect("stream state");
    let stream_id = started["id"].as_str().unwrap().to_owned();

    let deadline = Instant::now();
    let first = loop {
        let polled = client
            .call_tool(
                CallToolRequestParams::new("poll_sse_stream").with_arguments(
                    json!({"stream_id": stream_id.clone(), "after": 0})
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await
            .expect("poll_sse_stream");
        let poll = polled.structured_content.expect("stream poll");
        if poll["events"]
            .as_array()
            .is_some_and(|events| !events.is_empty())
        {
            break poll;
        }
        assert!(deadline.elapsed() < Duration::from_secs(3));
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(first["events"][0]["data"], "first");
    assert_eq!(first["events"][0]["raw"], "id: 1\ndata: first\n\n");
    assert_eq!(first["last_event_id"], "1");
    assert_eq!(first["next_after"], 1);
    assert!(matches!(
        first["status"].as_str(),
        Some("running" | "completed")
    ));
    server.join().unwrap();

    let unsafe_reconnect = client
        .call_tool(
            CallToolRequestParams::new("start_sse_stream").with_arguments(
                json!({
                    "method": "POST",
                    "url": "http://127.0.0.1:9/reconnect",
                    "auto_reconnect": true
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("unsafe reconnect response");
    assert_eq!(unsafe_reconnect.is_error, Some(true));
    assert!(
        unsafe_reconnect
            .content
            .iter()
            .any(|content| format!("{content:?}").contains("Last-Event-ID"))
    );

    client.cancel().await.expect("cancel");
    task.await.expect("server task");
}

#[tokio::test]
async fn cookie_tools_share_the_persistent_jar_and_mask_by_default() {
    let (client, task) = connect_with(ServiceSettings {
        permission: PermissionMode::FullAccess,
        ..ServiceSettings::default()
    })
    .await;
    let set = client
        .call_tool(
            CallToolRequestParams::new("set_cookie").with_arguments(
                json!({
                    "origin_url": "https://api.example.test/login",
                    "set_cookie": concat!(
                        "sid=",
                        "opaque-cookie-value",
                        "; Path=/; Secure; HttpOnly; Max-Age=3600"
                    )
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("set_cookie");
    assert_ne!(set.is_error, Some(true), "{set:?}");
    let cookie = set.structured_content.expect("cookie");
    assert_eq!(cookie["value"], "***");
    assert!(!cookie.to_string().contains("opaque-cookie-value"));

    let listed = client
        .call_tool(
            CallToolRequestParams::new("list_cookies")
                .with_arguments(json!({}).as_object().unwrap().clone()),
        )
        .await
        .expect("list_cookies");
    let listed = listed.structured_content.expect("cookies");
    assert_eq!(listed["cookies"][0]["value"], "***");
    assert!(!listed.to_string().contains("opaque-cookie-value"));

    let revealed = client
        .call_tool(
            CallToolRequestParams::new("list_cookies").with_arguments(
                json!({"include_secrets": true})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .expect("list_cookies reveal");
    assert_eq!(
        revealed.structured_content.unwrap()["cookies"][0]["value"],
        "opaque-cookie-value"
    );

    let unconfirmed = client
        .call_tool(
            CallToolRequestParams::new("delete_cookie").with_arguments(
                json!({
                    "domain": "api.example.test",
                    "path": "/",
                    "name": "sid",
                    "confirm": false
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("delete_cookie without confirmation");
    assert_eq!(unconfirmed.is_error, Some(true));
    assert_eq!(
        unconfirmed.structured_content.unwrap()["error"]["code"],
        "confirmation_required"
    );

    let deleted = client
        .call_tool(
            CallToolRequestParams::new("delete_cookie").with_arguments(
                json!({
                    "domain": "api.example.test",
                    "path": "/",
                    "name": "sid",
                    "confirm": true
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("delete_cookie");
    assert_eq!(deleted.structured_content.unwrap()["deleted"], json!(true));

    client.cancel().await.expect("cancel");
    task.await.expect("server task");
}

#[tokio::test]
async fn ntlm_send_raw_reaches_the_transport_and_keeps_credentials_private() {
    let (client, task) = connect_with(ServiceSettings {
        permission: PermissionMode::FullAccess,
        ..ServiceSettings::default()
    })
    .await;
    let (url, server) = serve_ntlm("alice", "CORP", "mcp-private-pass");
    let sent = client
        .call_tool(
            CallToolRequestParams::new("send_raw_request").with_arguments(
                json!({
                    "url": url,
                    "method": "GET",
                    "auth_type": "ntlm",
                    "ntlm_user": "alice",
                    "ntlm_pass": "mcp-private-pass",
                    "ntlm_domain": "CORP",
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("send_raw_request");
    assert_ne!(sent.is_error, Some(true), "{sent:?}");
    let sent = sent.structured_content.expect("send result");
    assert_eq!(sent["response"]["status"], 200, "{sent}");
    assert!(!sent.to_string().contains("mcp-private-pass"));
    let fixture = server.join().unwrap();
    assert!(fixture.requests[2].lines().any(|line| {
        line.to_ascii_lowercase()
            .starts_with("authorization: ntlm ")
    }),);

    client.cancel().await.expect("cancel");
    task.await.expect("server task");
}

#[tokio::test]
async fn typed_postman_environment_secrets_are_masked_in_mcp_outputs() {
    let (client, task) = connect_with(ServiceSettings {
        permission: PermissionMode::FullAccess,
        ..ServiceSettings::default()
    })
    .await;
    let secret = concat!("example-pin-", "4816");
    let document = json!({
        "name": "Imported",
        "_postman_variable_scope": "environment",
        "values": [
            {"key": "pin", "value": secret, "type": "secret", "enabled": true},
            {"key": "host", "value": "example.test", "type": "default"},
        ],
    });
    let call = async |tool: &'static str, arguments: serde_json::Value| {
        let result = client
            .call_tool(
                CallToolRequestParams::new(tool)
                    .with_arguments(arguments.as_object().expect("tool arguments").clone()),
            )
            .await
            .expect("MCP call");
        assert_ne!(result.is_error, Some(true), "{tool}: {result:?}");
        result.structured_content.expect("structured result")
    };

    let imported = call(
        "import_postman_collection",
        json!({"json": document.to_string()}),
    )
    .await;
    assert_eq!(imported["environments"], 1);
    assert!(!imported.to_string().contains(secret));

    let listed = call("list_environments", json!({})).await;
    let env = &listed["environments"][0];
    let id = env["id"].as_str().expect("imported environment id");
    assert_eq!(env["variables"]["pin"], "***");
    assert_eq!(env["variables"]["host"], "example.test");
    for tool in ["get_environment", "get_environment_variables"] {
        let shown = call(tool, json!({"id": id})).await;
        assert_eq!(shown["variables"]["pin"], "***");
        assert!(!shown.to_string().contains(secret));
    }
    let resource = client
        .read_resource(ReadResourceRequestParams::new("rustman://environments"))
        .await
        .expect("environment resource");
    let resource = serde_json::to_string(&resource).unwrap();
    assert!(!resource.contains(secret));
    assert!(resource.contains("example.test"));

    let other = call("create_environment", json!({"name": "Empty"})).await;
    let diff = call(
        "compare_environments",
        json!({"left": id, "right": other["id"]}),
    )
    .await;
    assert_eq!(
        diff["only_left"],
        json!([{"key": "host", "value": "example.test"}, {"key": "pin", "value": "***"}])
    );
    let revealed = call(
        "get_environment",
        json!({"id": id, "include_secrets": true}),
    )
    .await;
    assert_eq!(revealed["variables"]["pin"], secret);
    let collection = call("create_collection", json!({"name": "Test requests"})).await;
    let request = call(
        "create_request",
        json!({
            "collection_id": collection["id"],
            "name": "Use environment",
            "method": "GET",
            "url": "https://{{host}}/verify",
            "headers": [{"key": "X-Pin", "value": "{{pin}}"}],
        }),
    )
    .await;
    let exported = call(
        "export_curl",
        json!({"id": request["id"], "environment_id": id}),
    )
    .await;
    let command = exported["command"].as_str().expect("cURL command");
    assert!(command.contains("example.test"));
    assert!(command.contains("X-Pin: ***"));
    assert!(!command.contains(secret));

    let edited = call(
        "set_environment_variable",
        json!({"environment_id": id, "name": "pin", "value": "new-private-pin"}),
    )
    .await;
    assert_eq!(edited["variables"]["pin"], "***");

    client.cancel().await.expect("cancel");
    task.await.expect("server task");
}

#[tokio::test]
async fn resources_and_prompts_are_advertised() {
    let (client, task) = connect().await;
    let resources = client.list_resources(None).await.expect("resources/list");
    let uris: Vec<&str> = resources
        .resources
        .iter()
        .map(|resource| resource.uri.as_str())
        .collect();
    assert!(uris.contains(&"rustman://collections"));
    assert!(uris.contains(&"rustman://environments"));
    assert!(uris.contains(&"rustman://history/recent"));

    let templates = client
        .list_resource_templates(None)
        .await
        .expect("resources/templates/list");
    let templates: Vec<&str> = templates
        .resource_templates
        .iter()
        .map(|template| template.uri_template.as_str())
        .collect();
    assert!(templates.contains(&"rustman://collections/{id}"));
    assert!(templates.contains(&"rustman://requests/{id}"));
    assert!(templates.contains(&"rustman://runs/{id}"));

    let read = client
        .read_resource(ReadResourceRequestParams::new("rustman://collections"))
        .await
        .expect("resources/read");
    assert!(!read.contents.is_empty());

    let prompts = client.list_prompts(None).await.expect("prompts/list");
    let names: Vec<&str> = prompts
        .prompts
        .iter()
        .map(|prompt| prompt.name.as_str())
        .collect();
    for name in [
        "debug_api",
        "test_api",
        "test_collection",
        "compare_environments",
        "analyze_api_response",
        "generate_api_collection",
    ] {
        assert!(names.contains(&name), "missing prompt {name}");
    }

    let prompt = client
        .get_prompt(
            GetPromptRequestParams::new("debug_api")
                .with_arguments(json!({"request_id": "abc"}).as_object().unwrap().clone()),
        )
        .await
        .expect("prompts/get");
    assert_eq!(prompt.messages.len(), 1);

    client.cancel().await.expect("cancel");
    task.await.expect("server task");
}

#[tokio::test]
async fn preview_import_and_undo_over_mcp() {
    let (client, task) = connect().await;
    let item = json!({"target_type":"api","method":"POST","url":"https://example.org/send","name":"Send","request":{"header":{"parameter":[{"key":"Authorization","value":"never-expose-me"}]}}});
    let input = json!({"json":json!({"lately":{"lately_save":[item,item]}}).to_string(),"skip_duplicates":true});
    macro_rules! call {
        ($name:literal,$args:expr) => {{
            let result = client
                .call_tool(
                    CallToolRequestParams::new($name)
                        .with_arguments($args.as_object().unwrap().clone()),
                )
                .await
                .unwrap();
            assert_ne!(result.is_error, Some(true), "{result:?}");
            let value = result.structured_content.unwrap();
            assert!(!value.to_string().contains("never-expose-me"));
            value
        }};
    }
    let preview = call!("preview_import", input);
    assert_eq!(preview["requests"], 1);
    assert_eq!(preview["duplicates"], 1);
    assert_eq!(
        call!("list_collections", json!({}))["collections"],
        json!([])
    );
    let added = call!("import_apipost", input);
    assert_eq!(added["requests"], 1);
    let repeated = call!("import_apipost", input);
    assert_eq!(repeated["requests"], 0);
    assert_eq!(repeated["batch_id"], json!(null));
    let batches = call!("list_import_batches", json!({}));
    assert_eq!(batches["batches"].as_array().unwrap().len(), 1);
    assert_eq!(batches["batches"][0]["id"], added["batch_id"]);
    let undone = call!(
        "rollback_import",
        json!({"batch_id":added["batch_id"],"confirm":true})
    );
    assert_eq!(undone["rolled_back"], true);
    assert_eq!(
        call!("list_collections", json!({}))["collections"],
        json!([])
    );
    client.cancel().await.unwrap();
    task.await.unwrap();
}

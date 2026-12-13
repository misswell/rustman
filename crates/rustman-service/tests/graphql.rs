use std::time::Duration;

use rustman_core::domain::request::{AuthType, BodyType, HttpMethod, KeyValue};
use rustman_service::{Origin, RequestDraft, SendRequestOptions, Service, ServiceSettings};
use rustman_testkit::serve_once;
use tokio_util::sync::CancellationToken;

fn settings() -> ServiceSettings {
    ServiceSettings {
        timeout: Duration::from_secs(5),
        ..ServiceSettings::default()
    }
}

fn response(body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

#[tokio::test]
async fn introspection_uses_the_shared_resolution_and_auth_pipeline() {
    let body = include_str!("../../rustman-core/src/graphql/fixtures/schema.json");
    let (url, server) = serve_once(response(body));
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("GraphQL", Origin::Gui)
        .await
        .unwrap();
    let env = service
        .create_environment(
            "staging",
            [
                ("base".to_owned(), url),
                ("token".to_owned(), "resolved-token".to_owned()),
                ("user".to_owned(), "graphql-user".to_owned()),
                ("pass".to_owned(), "graphql-pass".to_owned()),
            ]
            .into_iter()
            .collect(),
            Origin::Gui,
        )
        .await
        .unwrap();
    let mut draft = RequestDraft {
        name: Some("Introspect".into()),
        url: Some("{{base}}/graphql".into()),
        body_type: Some(BodyType::GraphQL),
        body: Some("{ oldQuery }".into()),
        headers: Some(vec![KeyValue {
            id: "token".into(),
            key: "X-Token".into(),
            value: "{{token}}".into(),
            enabled: true,
        }]),
        auth_type: Some(AuthType::Basic),
        basic_user: Some("{{user}}".into()),
        basic_pass: Some("{{pass}}".into()),
        pre_request_script: Some("set_body(\"must not run\")".into()),
        ..RequestDraft::default()
    };
    draft.method = Some(HttpMethod::Post);
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Gui)
        .await
        .unwrap();

    let schema = service
        .introspect_graphql(
            &request.id,
            SendRequestOptions {
                environment_id: Some(env.id),
                ..SendRequestOptions::default()
            },
            CancellationToken::new(),
            Origin::Gui,
        )
        .await
        .unwrap();

    assert_eq!(schema.query_type, "Query");
    let wire = server.join().unwrap();
    assert!(wire.starts_with("POST /graphql "), "{wire}");
    assert!(
        wire.to_ascii_lowercase()
            .contains("x-token: resolved-token"),
        "{wire}"
    );
    assert!(
        wire.to_ascii_lowercase().contains("authorization: basic "),
        "{wire}"
    );
    assert!(wire.contains("IntrospectionQuery"), "{wire}");
    assert!(!wire.contains("must not run"), "{wire}");
    assert!(
        service
            .get_request(&request.id)
            .unwrap()
            .body
            .contains("oldQuery")
    );
}

#[tokio::test]
async fn a_bad_schema_response_names_the_failure_without_losing_the_query() {
    let (url, server) = serve_once(response(r#"{"errors":[{"message":"nope"}]}"#));
    let service = Service::in_memory(settings()).unwrap();
    let collection = service
        .create_collection("GraphQL", Origin::Gui)
        .await
        .unwrap();
    let mut draft = RequestDraft {
        name: Some("Introspect".into()),
        url: Some(format!("{url}/graphql")),
        body_type: Some(BodyType::GraphQL),
        body: Some("{ keepMe }".into()),
        ..RequestDraft::default()
    };
    draft.method = Some(HttpMethod::Post);
    let request = service
        .create_request(&collection.id, None, &draft, Origin::Gui)
        .await
        .unwrap();

    let error = service
        .introspect_graphql(
            &request.id,
            SendRequestOptions::default(),
            CancellationToken::new(),
            Origin::Gui,
        )
        .await
        .unwrap_err();

    assert!(
        error
            .to_string()
            .contains("GraphQL introspection response was invalid")
    );
    assert_eq!(service.get_request(&request.id).unwrap().body, "{ keepMe }");
    let _ = server.join();
}

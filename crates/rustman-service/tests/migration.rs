use rustman_service::{Origin, PermissionMode, Service, ServiceSettings, rpc::dispatch};
use rustman_testkit::TempDir;
use serde_json::{Value, json};

fn input() -> Value {
    json!({"json":json!({"project":{"name":"Demo"},"apis":[
        {"target_type":"api","method":"GET","url":"https://example.org/index","name":"Index"},
        {"target_type":"folder","name":"Group","children":[
            {"target_type":"api","method":"GET","url":"https://example.org/user","name":"Lookup"}
        ]}
    ],"envs":[{"name":"QA","list":{"host":"example.org"}}]}).to_string()})
}

#[tokio::test]
async fn imported_children_can_be_removed_after_reopening_without_touching_the_destination() {
    let dir = TempDir::new("persistent-import");
    let service = Service::open_owned(dir.path()).await.unwrap();
    let collection = service
        .create_collection("Existing", Origin::Mcp)
        .await
        .unwrap();
    let original = service
        .create_request(&collection.id, None, &Default::default(), Origin::Mcp)
        .await
        .unwrap();
    let mut p = input();
    p["collection_id"] = json!(collection.id);
    let result = dispatch(&service, "import.apipost", p.clone())
        .await
        .unwrap();
    assert_eq!(result["requests"], 2);
    p["skip_duplicates"] = json!(true);
    let preview = dispatch(&service, "import.preview", p).await.unwrap();
    assert_eq!(preview["duplicates"], 2);
    assert_eq!(preview["requests"], 0);
    drop(service);
    let reopened = Service::open_owned(dir.path()).await.unwrap();
    let batches = reopened.import_batches().await.unwrap();
    assert_eq!(batches.len(), 1);
    assert!(!batches[0].modified);
    let id = batches[0].id.clone();
    assert!(
        reopened
            .rollback_import(id.clone(), false, Origin::Mcp)
            .await
            .is_err()
    );
    reopened
        .rollback_import(id.clone(), true, Origin::Mcp)
        .await
        .unwrap();
    assert!(
        reopened
            .rollback_import(id, true, Origin::Mcp)
            .await
            .is_err()
    );
    reopened.refresh().await.unwrap();
    let w = reopened.snapshot().workspace;
    assert_eq!(w.collections.len(), 1);
    assert_eq!(w.requests.len(), 1);
    assert_eq!(w.requests[0].id, original.id);
    assert!(w.groups.is_empty() && w.environments.is_empty());
}

#[tokio::test]
async fn edits_and_new_descendants_each_block_rollback() {
    for edit in [true, false] {
        let service = Service::in_memory(ServiceSettings::default()).unwrap();
        dispatch(&service, "import.apipost", input()).await.unwrap();
        let w = service.snapshot().workspace;
        if edit {
            dispatch(
                &service,
                "requests.batch_update",
                json!({"items":[{"id":w.requests[0].id,"name":"Modified"}]}),
            )
            .await
            .unwrap();
        } else {
            service
                .create_request(
                    &w.collections[0].id,
                    Some(&w.groups[0].id),
                    &Default::default(),
                    Origin::Mcp,
                )
                .await
                .unwrap();
        }
        let batch = service.import_batches().await.unwrap().remove(0);
        assert!(batch.modified);
        assert!(
            service
                .rollback_import(batch.id, true, Origin::Mcp)
                .await
                .is_err()
        );
        service.refresh().await.unwrap();
        assert_eq!(
            service.snapshot().workspace.requests.len(),
            if edit { 2 } else { 3 }
        );
    }
}

#[tokio::test]
async fn request_batches_validate_before_committing_and_keep_order() {
    let s = Service::in_memory(ServiceSettings::default()).unwrap();
    let a = s.create_collection("A", Origin::Mcp).await.unwrap();
    let b = s.create_collection("B", Origin::Mcp).await.unwrap();
    let result = dispatch(
        &s,
        "requests.batch_create",
        json!({"items":[
            {"collection_id":a.id,"name":"One","url":"https://example.org/a"},
            {"collection_id":a.id,"name":"Two","url":"https://example.org/b"}
        ]}),
    )
    .await
    .unwrap();
    let ids = &result["ids"];
    assert_eq!(result["count"], 2);
    let failed = dispatch(
        &s,
        "requests.batch_update",
        json!({"items":[
            {"id":ids[0],"name":"Wrong"},{"id":"missing","name":"Two"}
        ]}),
    )
    .await;
    assert!(failed.is_err());
    s.refresh().await.unwrap();
    assert_eq!(s.snapshot().workspace.requests[0].name, "One");
    dispatch(
        &s,
        "requests.batch_update",
        json!({"items":[
            {"id":ids[0],"name":"First"},{"id":ids[1],"name":"Second"}
        ]}),
    )
    .await
    .unwrap();
    dispatch(
        &s,
        "requests.batch_move",
        json!({"items":[
            {"id":ids[1],"collection_id":b.id},{"id":ids[0],"collection_id":b.id}
        ]}),
    )
    .await
    .unwrap();
    s.refresh().await.unwrap();
    let w = s.snapshot().workspace;
    assert_eq!(w.requests[0].name, "Second");
    assert_eq!(w.requests[1].name, "First");
    assert!(w.requests.iter().all(|r| r.collection_id == b.id));
}

#[tokio::test]
async fn read_only_can_preview_but_cannot_commit_or_run_batches() {
    let s = Service::in_memory(ServiceSettings {
        permission: PermissionMode::ReadOnly,
        ..ServiceSettings::default()
    })
    .unwrap();
    assert_eq!(
        dispatch(&s, "import.preview", input()).await.unwrap()["requests"],
        2
    );
    for method in [
        "import.apipost",
        "requests.batch_update",
        "requests.batch_create",
        "requests.batch_move",
    ] {
        assert_eq!(
            dispatch(&s, method, input()).await.unwrap_err().code(),
            "permission_denied"
        );
    }
    assert!(s.import_batches().await.unwrap().is_empty());
}

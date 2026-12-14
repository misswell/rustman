use rustman_core::domain::request::{AuthType, HttpMethod};
use rustman_formats::import::{
    ExportOptions, PostmanCompatibility, import_collection, native_export, native_import, postman,
};
use serde_json::Value;

const PRIVATE: ExportOptions = ExportOptions {
    include_secrets: true,
};
const DOCUMENT: &str =
    include_str!("../../../tests/fixtures/postman/migration.postman_collection.json");

#[test]
fn postman_metadata_round_trips_after_a_native_save() {
    let input: Value = serde_json::from_str(DOCUMENT).unwrap();
    let outcome = import_collection(DOCUMENT).unwrap();
    let report = outcome.postman_report.unwrap();
    assert_eq!(report.compatibility, PostmanCompatibility::Partial);
    assert_eq!(
        (report.requests, report.folders, report.variables),
        (3, 2, 2)
    );
    assert_eq!(
        (report.scripts_preserved, report.examples_preserved),
        (4, 2)
    );
    assert_eq!(
        (
            report.scripts_enabled,
            report.scripts_disabled,
            report.variable_rows,
            report.disabled_variable_rows
        ),
        (3, 1, 2, 0)
    );
    assert_eq!(report.files_to_attach, 1);
    assert!(
        outcome
            .warnings
            .iter()
            .all(|warning| !warning.contains("digest auth"))
    );
    assert!(
        outcome
            .warnings
            .iter()
            .all(|warning| !warning.contains("local-example-secret"))
    );
    assert!(
        outcome
            .warnings
            .iter()
            .all(|warning| !warning.contains("cannot run yet"))
    );

    let native = native_export(&outcome.collections[0], PRIVATE);
    let saved = native_import(&native).unwrap().remove(0);
    let output: Value = serde_json::from_str(&postman::export(&saved, PRIVATE)).unwrap();
    assert_eq!(input["info"]["description"], output["info"]["description"]);
    for key in ["event", "auth", "variable"] {
        assert_eq!(input[key], output[key], "collection {key}");
    }
    let actual_folder = &output["item"][1];
    let expected_folder = &input["item"][1];
    assert_eq!(expected_folder["event"], actual_folder["event"]);
    let output_upload = &actual_folder["item"][0]["item"][0];
    let input_upload = &expected_folder["item"][0]["item"][0];
    assert_eq!(input_upload, output_upload);
    assert_eq!(output["item"][0]["name"], "Health");

    let exported = postman::export(&saved, ExportOptions::default());
    assert!(!exported.contains("local-example-secret"));
    assert!(!exported.contains("text/javascript"));
    assert!(!native_export(&saved, ExportOptions::default()).contains("local-example-secret"));
}

#[test]
fn saved_request_edits_win_over_its_original_postman_fields() {
    let mut outcome = import_collection(DOCUMENT).unwrap();
    let collection = &mut outcome.collections[0];
    let request = &mut collection.groups[0].groups[0].requests[0];
    assert_eq!(request.auth_type, AuthType::Basic);
    assert_eq!(request.url, "{{base}}/products/sku-123#details");
    assert_eq!(request.params.len(), 2);
    assert!(!request.params[1].enabled);
    assert!(request.pre_request_script.is_empty());
    assert!(request.test_script.is_empty());
    request.name = "Edited".to_owned();
    request.method = HttpMethod::Put;
    request.auth_type = AuthType::Bearer;
    request.bearer_token = "edited-token".to_owned();
    request.url = "{{base}}/edited".to_owned();
    let output: Value = serde_json::from_str(&postman::export(collection, PRIVATE)).unwrap();
    let item = &output["item"][1]["item"][0]["item"][0];
    assert_eq!(item["name"], "Edited");
    assert_eq!(item["request"]["method"], "PUT");
    assert_eq!(
        item["request"]["auth"]["bearer"][0]["value"],
        "edited-token"
    );
    assert!(
        item["request"]["url"]["raw"]
            .as_str()
            .unwrap()
            .starts_with("{{base}}/edited")
    );
    assert_eq!(item["event"].as_array().unwrap().len(), 2);
}

#[test]
fn raw_headers_and_disabled_bodies_survive_without_sending_a_disabled_payload() {
    let source = serde_json::json!({
        "info": {"name": "Legacy"},
        "item": [{"name": "Example", "request": {
            "method": "POST",
            "url": "https://example.test",
            "header": "X-One: first\r\nX-Two: value:two\r\n",
            "body": {"mode": "raw", "raw": "disabled payload", "disabled": true}
        }}]
    });
    let imported = postman::import(&source.to_string()).unwrap();
    let request = &imported.collections[0].requests[0];
    assert_eq!(request.headers[1].value, "value:two");
    assert_eq!(
        request.body_type,
        rustman_core::domain::request::BodyType::None
    );
    assert!(request.body.is_empty());
    let exported: Value =
        serde_json::from_str(&postman::export(&imported.collections[0], PRIVATE)).unwrap();
    assert_eq!(exported["item"][0]["request"], source["item"][0]["request"]);
}

#[test]
fn a_document_that_cannot_be_reopened_is_rejected_before_saving() {
    let document = format!(
        r#"{{"info":{{"name":"Deep"}},"item":[],"x-external":{}0{}}}"#,
        "[".repeat(122),
        "]".repeat(122)
    );
    assert!(
        postman::import(&document)
            .unwrap_err()
            .contains("too deeply to save")
    );
}

#[test]
fn an_explicit_text_only_multipart_body_keeps_its_encoding_in_a_shared_export() {
    let source = serde_json::json!({
        "info": {"name": "Forms"},
        "item": [{"name": "Labels", "request": {
            "method": "POST",
            "url": "https://example.test/labels",
            "body": {"mode": "formdata", "formdata": [{"key": "note", "value": "restock", "type": "text"}]}
        }}]
    });
    let imported = postman::import(&source.to_string()).unwrap();
    assert!(imported.collections[0].requests[0].force_multipart);
    let exported = postman::export(&imported.collections[0], ExportOptions::default());
    let exported: Value = serde_json::from_str(&exported).unwrap();
    assert_eq!(exported["item"][0]["request"]["body"]["mode"], "formdata");
}

#[test]
fn digest_inheritance_export_and_redaction() {
    let source = serde_json::json!({
        "info": {"name": "Digest"},
        "auth": {"type": "digest", "digest": [
            {"key": "username", "value": "root-user"},
            {"key": "password", "value": "root-secret"},
            {"key": "realm", "value": "manual-realm"}
        ]},
        "item": [
            {"name": "inherited", "request": {"url": "https://example.test"}},
            {"name": "folder", "auth": {"type": "digest", "digest": {
                "username": "folder-user", "password": "folder-secret"
            }}, "item": [
                {"name": "child", "request": {"url": "https://example.test", "auth": {"type": "inherit"}}},
                {"name": "override", "request": {"url": "https://example.test", "auth": {"type": "noauth"}}}
            ]}
        ]
    });
    let outcome = postman::import(&source.to_string()).unwrap();
    assert!(
        outcome
            .warnings
            .iter()
            .any(|w| w.contains("Digest options"))
    );
    let collection = &outcome.collections[0];
    let root = &collection.requests[0];
    let child = &collection.groups[0].requests[0];
    assert_eq!(
        (
            root.auth_type.clone(),
            root.digest_user.as_str(),
            root.digest_pass.as_str()
        ),
        (AuthType::Digest, "root-user", "root-secret")
    );
    assert_eq!(
        (
            child.auth_type.clone(),
            child.digest_user.as_str(),
            child.digest_pass.as_str()
        ),
        (AuthType::Digest, "folder-user", "folder-secret")
    );
    assert_eq!(collection.groups[0].requests[1].auth_type, AuthType::None);
    let private = postman::export(collection, PRIVATE);
    assert!(private.contains("root-secret") && private.contains("folder-secret"));
    let shared = postman::export(collection, ExportOptions::default());
    assert!(!shared.contains("root-secret") && !shared.contains("folder-secret"));
}

#[test]
fn digest_export_has_correct_shape_after_edit() {
    let source = serde_json::json!({"info": {"name": "Digest"}, "item": [
        {"name": "request", "request": {"url": "https://example.test", "auth": {"type": "digest", "digest": [
            {"key": "username", "value": "old"}, {"key": "password", "value": "old-secret"}
        ]}}}
    ]});
    let mut outcome = postman::import(&source.to_string()).unwrap();
    let collection = &mut outcome.collections[0];
    collection.requests[0].digest_user = "new".into();
    collection.requests[0].digest_pass = "new-secret".into();
    let exported: Value = serde_json::from_str(&postman::export(collection, PRIVATE)).unwrap();
    let auth = &exported["item"][0]["request"]["auth"];
    assert_eq!(auth["type"], "digest");
    assert_eq!(auth["digest"][0]["key"], "username");
    assert_eq!(auth["digest"][0]["value"], "new");
    assert_eq!(auth["digest"][1]["key"], "password");
    assert_eq!(auth["digest"][1]["value"], "new-secret");
    assert!(auth.get("basic").is_none());
}

#[test]
fn ntlm_round_trips_without_shared_export_password_leaks() {
    let source = serde_json::json!({"info": {"name": "NTLM"}, "item": [
        {"name": "request", "request": {"url": "https://example.test/private", "auth": {"type": "ntlm", "ntlm": [
            {"key": "username", "value": "alice"},
            {"key": "password", "value": "private-pass"},
            {"key": "domain", "value": "CORP"}
        ]}}}
    ]});
    let imported = postman::import(&source.to_string()).unwrap();
    let request = &imported.collections[0].requests[0];
    assert_eq!(
        (
            request.auth_type.clone(),
            request.ntlm_user.as_str(),
            request.ntlm_pass.as_str(),
            request.ntlm_domain.as_str(),
        ),
        (AuthType::Ntlm, "alice", "private-pass", "CORP"),
    );

    let private: Value =
        serde_json::from_str(&postman::export(&imported.collections[0], PRIVATE)).unwrap();
    assert_eq!(
        private["item"][0]["request"]["auth"],
        source["item"][0]["request"]["auth"],
    );
    let shared = postman::export(&imported.collections[0], ExportOptions::default());
    assert!(!shared.contains("private-pass"));
    assert!(shared.contains("alice"));
    assert!(shared.contains("CORP"));
}

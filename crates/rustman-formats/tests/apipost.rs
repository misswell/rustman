use rustman_core::domain::request::{AuthType, BodyType};
use rustman_formats::import::{FormatRegistry, apipost};
use serde_json::json;

#[test]
fn nested_export_has_stable_parents_no_double_query_or_local_file_access() {
    let data = json!({
        "project":{"name":"Demo"},
        "apis":[{"target_type":"folder","name":"Parent","children":[
            {"target_type":"folder","name":"Child","children":[
                {"target_type":"api","method":"POST","name":"Upload","request":{
                    "url":"https://example.org/send?a=1&b=2",
                    "auth":{"type":"bearer","bearer":{"key":"demo-token"}},
                    "header":{"parameter":[{"key":"x-id","value":"a","is_checked":-1}]},
                    "query":{"parameter":[{"key":"a","value":"1"},{"key":"c","value":"3","is_checked":"-1"}]},
                    "body":{"mode":"form-data","parameter":[{"key":"file","type":"File","filename":"/private/upload.txt","value":["/private/upload.txt"],"fileBase64":"unused"}]},
                    "event":{"pre_script":"do not execute"}
                }}
            ]}
        ]}],
        "envs":[{"name":"Dev","pre_url":"https://example.org","list":{"key1":{"value":"v","is_secret":true}}}]
    });
    let (format, outcome) = FormatRegistry::standard()
        .import_with_format(&data.to_string())
        .unwrap();
    assert_eq!(format, "ApiPost");
    let c = &outcome.collections[0];
    assert_eq!(c.collection.name, "Demo");
    assert_eq!(c.groups[0].groups[0].name, "Child");
    let r = &c.groups[0].groups[0].requests[0];
    assert_eq!(r.url, "https://example.org/send");
    assert_eq!(r.params.len(), 3);
    assert!(!r.params[1].enabled);
    assert!(!r.headers[0].enabled);
    assert_eq!(r.auth_type, AuthType::Bearer);
    assert_eq!(r.bearer_token, "demo-token");
    assert_eq!(r.body_type, BodyType::FormData);
    assert!(r.force_multipart);
    assert!(r.pre_request_script.is_empty());
    assert!(!serde_json::to_string(r).unwrap().contains("/private/"));
    assert_eq!(
        r.form_data_fields[0].file_name.as_deref(),
        Some("upload.txt")
    );
    assert!(r.form_data_fields[0].file_data.is_none());
    assert!(outcome.environments[0].secret_keys.contains("key1"));
    assert!(!outcome.environments[0].is_active);
}

#[test]
fn flat_records_resolve_late_parents_and_reject_cycles() {
    let doc = json!({"project":{"collection":[
        {"target_type":"api","method":"GET","url":"localhost:8000/test","parent_id":2},
        {"target_type":"folder","target_id":2,"name":"Folder"},
        {"target_type":"api","method":"GET","url":"https://example.org","status":-1}
    ]}});
    let outcome = apipost::import(&doc.to_string()).unwrap();
    assert_eq!(outcome.collections[0].all_requests().len(), 1);
    assert_eq!(
        outcome.collections[0].groups[0].requests[0].url,
        "http://localhost:8000/test"
    );
    let cycle = json!([{"target_type":"folder","target_id":"x","parent_id":"x"}]);
    assert!(apipost::import(&cycle.to_string()).is_err());
    assert!(apipost::import(r#"{"collection":[]}"#).is_err());
}

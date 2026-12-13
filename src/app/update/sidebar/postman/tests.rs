use super::*;

#[test]
fn native_request_auth_edit_stays_private_and_explicit() {
    let mut request = SavedRequest::new_in("collection".into(), "request".into());
    request.auth_type = rustman_core::domain::request::AuthType::Bearer;
    request.bearer_token = "local".into();
    let mut row = Row::Request(&mut request);
    row.apply(Field::Auth, Some(serde_json::json!({"type":"noauth"})));
    assert_eq!(
        request.auth_type,
        rustman_core::domain::request::AuthType::None
    );
    assert!(request.postman.is_some());
}

#[test]
fn collection_variables_are_json_rows_with_stable_keys() {
    let mut collection = Collection::new("Example".into());
    Row::Collection(&mut collection).apply(
        Field::Variables,
        Some(serde_json::json!([{"key":"token","value":"{{local}}","type":"secret"}])),
    );
    let metadata = collection.postman.unwrap();
    assert_eq!(metadata.document["variable"][0]["key"], "token");
}

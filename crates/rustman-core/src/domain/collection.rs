use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::model::OAuth1Credentials;
use super::request::{
    ApiKeyLocation, AuthType, AwsSigV4, BodyType, FormField, HttpMethod, KeyValue,
};

fn default_jwt_algo() -> String {
    "HS256".to_owned()
}

/// A named top-level container of requests and groups.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Collection {
    pub id: String,
    pub name: String,
    /// Milliseconds since the Unix epoch; collections list oldest first.
    pub created_at: i64,
    /// Where the collection was imported from, for collections that can be
    /// fetched again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<CollectionSource>,
    /// Opaque Postman fields, kept locally because they may contain secrets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postman: Option<Box<PostmanCollectionMetadata>>,
}

/// Opaque Postman fields retained at the document and `info` scopes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostmanCollectionMetadata {
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub document: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub info: Map<String, Value>,
}

/// The document a collection was imported from, and what the last fetch of
/// it returned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionSource {
    /// As typed, `{{variables}}` unexpanded.
    pub url: String,
    /// The format the document was read as, e.g. "OpenAPI spec".
    pub format: String,
    /// Milliseconds since the Unix epoch.
    pub fetched_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    /// Sent with every fetch. Values are kept only as `{{variable}}`
    /// references, see [`crate::secrets::strip_source_secrets`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<KeyValue>,
    /// The OpenAPI `operationId` each request was made from, by request id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub operations: BTreeMap<String, String>,
}

impl CollectionSource {
    /// Follows requests to the new ids `renamed` maps their old ones to;
    /// the `operationId`s of requests it doesn't name are dropped.
    pub fn rekey_operations(&mut self, renamed: &HashMap<String, String>) {
        self.operations = std::mem::take(&mut self.operations)
            .into_iter()
            .filter_map(|(id, operation)| Some((renamed.get(&id)?.clone(), operation)))
            .collect();
    }
}

/// Whether `id` may identify a collection. Ids name files in git
/// repositories, so only 1 to 64 ASCII letters, digits, `-` and `_` pass, and
/// never a name Windows reserves for a device.
pub fn is_valid_collection_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && !crate::text::is_windows_device_name(id)
}

impl Collection {
    /// An empty collection with a fresh id, created now.
    pub fn new(name: String) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            created_at: crate::time::now_millis(),
            source: None,
            postman: None,
        }
    }
}

/// Opaque Postman fields retained at item and request scope.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostmanRequestMetadata {
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub item: serde_json::Map<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub request: serde_json::Map<String, serde_json::Value>,
    /// Local row IDs to opaque Postman row data. None denotes an older save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<BTreeMap<String, PostmanRowMetadata>>,
}

/// Postman data that has no editable equivalent in a request row.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostmanRowMetadata {
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub extensions: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_sources: Option<Vec<Value>>,
}

impl PostmanRequestMetadata {
    /// Concatenate the executable lines of one Postman event. Postman stores
    /// `script.exec` as either a string or an array of source lines.
    pub fn event_source(&self, listen: &str) -> Option<String> {
        postman_event_source(&self.item, listen)
    }
}

/// Concatenate the executable source of one Postman event from collection,
/// folder or request metadata. Postman stores `script.exec` as a string or
/// a string array.
pub fn postman_event_source(metadata: &Map<String, Value>, listen: &str) -> Option<String> {
    let events = metadata.get("event")?.as_array()?;
    events
        .iter()
        .filter(|event| event.get("listen").and_then(Value::as_str) == Some(listen))
        .filter(|event| {
            !event
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                && !event
                    .get("script")
                    .and_then(|script| script.get("disabled"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
        })
        .filter_map(|event| {
            let exec = event.get("script")?.get("exec")?;
            match exec {
                Value::String(source) => Some(source.clone()),
                Value::Array(lines) => Some(
                    lines
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
                _ => None,
            }
        })
        .reduce(|mut all, source| {
            all.push('\n');
            all.push_str(&source);
            all
        })
}

/// A request as saved in a collection, a history entry or a git file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedRequest {
    pub id: String,
    pub collection_id: String,
    /// The enclosing group, or `None` for a direct child of `collection_id`.
    #[serde(default)]
    pub group_id: Option<String>,
    /// Manual order among the siblings that share this request's parent.
    #[serde(default)]
    pub sort_order: i64,
    pub name: String,
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<KeyValue>,
    pub params: Vec<KeyValue>,
    pub body: String,
    pub body_type: BodyType,
    /// GraphQL variables as typed (JSON text); the query itself is `body`.
    #[serde(default)]
    pub graphql_variables: String,
    pub auth_type: AuthType,
    pub bearer_token: String,
    pub basic_user: String,
    pub basic_pass: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub digest_user: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub digest_pass: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ntlm_domain: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ntlm_user: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ntlm_pass: String,
    #[serde(default, skip_serializing_if = "OAuth1Credentials::is_empty")]
    pub oauth1: OAuth1Credentials,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oauth_profile_id: String,
    #[serde(default, skip_serializing_if = "AwsSigV4::is_empty")]
    pub aws_sigv4: AwsSigV4,
    pub api_key_name: String,
    pub api_key_value: String,
    pub api_key_location: ApiKeyLocation,
    pub form_data_fields: Vec<FormField>,
    /// Send `FormData` as multipart even without enabled file fields.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force_multipart: bool,
    pub cookie_string: String,
    pub cookies: Vec<KeyValue>,
    #[serde(default)]
    pub jwt_secret: String,
    #[serde(default)]
    pub jwt_subject: String,
    #[serde(default = "default_jwt_algo")]
    pub jwt_algo: String,
    pub pre_request_script: String,
    pub test_script: String,
    /// This request's timeout, overriding the service default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Follow 3xx responses. Old saved requests default to the previous
    /// behaviour.
    #[serde(
        default = "default_follow_redirects",
        skip_serializing_if = "follow_redirects_is_default"
    )]
    pub follow_redirects: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postman: Option<Box<PostmanRequestMetadata>>,
}

impl SavedRequest {
    /// A copy of this request under a fresh id, in `collection_id`, named `name`.
    pub fn duplicate_in(&self, collection_id: String, name: String) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            collection_id,
            name,
            ..self.clone()
        }
    }

    /// An empty GET request directly under `collection_id`.
    pub fn new_in(collection_id: String, name: String) -> Self {
        Self::new_in_group(collection_id, None, name, 0)
    }

    /// An empty GET request under `group_id` (or the collection itself), at
    /// position `sort_order` among its siblings.
    pub fn new_in_group(
        collection_id: String,
        group_id: Option<String>,
        name: String,
        sort_order: i64,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            collection_id,
            group_id,
            sort_order,
            name,
            method: HttpMethod::Get,
            url: String::new(),
            headers: Vec::new(),
            params: Vec::new(),
            body: String::new(),
            body_type: BodyType::None,
            graphql_variables: String::new(),
            auth_type: AuthType::None,
            bearer_token: String::new(),
            basic_user: String::new(),
            basic_pass: String::new(),
            digest_user: String::new(),
            digest_pass: String::new(),
            ntlm_domain: String::new(),
            ntlm_user: String::new(),
            ntlm_pass: String::new(),
            oauth1: OAuth1Credentials::default(),
            oauth_profile_id: String::new(),
            aws_sigv4: AwsSigV4::default(),
            api_key_name: String::new(),
            api_key_value: String::new(),
            api_key_location: ApiKeyLocation::Header,
            form_data_fields: Vec::new(),
            force_multipart: false,
            cookie_string: String::new(),
            cookies: Vec::new(),
            jwt_secret: String::new(),
            jwt_subject: String::new(),
            jwt_algo: default_jwt_algo(),
            pre_request_script: String::new(),
            test_script: String::new(),
            timeout_ms: None,
            follow_redirects: true,
            postman: None,
        }
    }
}

pub const fn default_follow_redirects() -> bool {
    true
}

pub const fn follow_redirects_is_default(value: &bool) -> bool {
    *value
}

#[cfg(test)]
mod tests {
    use super::{is_valid_collection_id, postman_event_source};

    #[test]
    fn collection_ids_are_safe_file_names() {
        assert!(is_valid_collection_id(
            "9e8d7c6b-5a4f-4e3d-8c2b-1a0f9e8d7c6b"
        ));
        assert!(is_valid_collection_id("col_storefront-2"));
        assert!(is_valid_collection_id(&"a".repeat(64)));
        for bad in [
            "",
            "../../x",
            "/etc/passwd",
            "a/b",
            "a\\b",
            "a.b",
            "con",
            "Nul",
            "é",
            &"a".repeat(65),
        ] {
            assert!(!is_valid_collection_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn disabled_postman_events_are_preserved_but_never_executed() {
        let metadata = serde_json::json!({
            "event": [
                {
                    "listen": "prerequest",
                    "script": {"exec": "enabled();"}
                },
                {
                    "listen": "prerequest",
                    "disabled": true,
                    "script": {"exec": "event_disabled();"}
                },
                {
                    "listen": "prerequest",
                    "script": {"disabled": true, "exec": "script_disabled();"}
                }
            ]
        })
        .as_object()
        .unwrap()
        .clone();
        assert_eq!(
            postman_event_source(&metadata, "prerequest").as_deref(),
            Some("enabled();")
        );
        assert_eq!(metadata["event"].as_array().unwrap().len(), 3);
    }
}

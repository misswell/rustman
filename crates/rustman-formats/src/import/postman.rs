//! Postman collections: import of the v2.0 and v2.1 formats, export as v2.1.

mod inheritance;

pub use inheritance::{
    apply_inherited_auth, apply_tree_auth, auth_block, inherits_auth, set_request_auth, valid_auth,
};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use rustman_core::domain::{
    collection::{
        Collection, PostmanCollectionMetadata, PostmanRequestMetadata, PostmanRowMetadata,
        SavedRequest,
    },
    group::{ImportedCollection, ImportedGroup},
    request::{
        ApiKeyLocation, AuthType, AwsSigV4, BodyType, FormField, FormFieldType, HttpMethod,
        KeyValue, reconcile_url_params,
    },
};
use rustman_core::text::is_json_document;

use super::{ExportOptions, ImportOutcome, PostmanCompatibility, PostmanReport};

// ── The Postman format ────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct PostmanCollection {
    info: PostmanInfo,
    item: Vec<PostmanItem>,
    /// Inherited by every folder and request that doesn't set its own.
    auth: Option<Value>,
    /// The collection's variables, read by [`variables`].
    variable: Option<Value>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

#[derive(Deserialize)]
struct PostmanInfo {
    name: String,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

/// One entry of an `item` list. Postman tells a folder from a request only
/// by which field is present, so an entry is read loosely first and sorted
/// out in `TryFrom<RawItem>`. That way a broken entry is reported by name,
/// with the real reason, instead of as "did not match any variant".
///
/// Both payloads are boxed: each is hundreds of bytes, mostly unused `Option`s.
#[derive(Deserialize)]
#[serde(try_from = "RawItem")]
enum PostmanItem {
    Folder(Box<PostmanFolder>),
    Request(Box<PostmanRequestItem>),
}

#[derive(Deserialize)]
#[serde(expecting = "a Postman item (a request or a folder)")]
struct RawItem {
    #[serde(default)]
    name: String,
    item: Option<Vec<PostmanItem>>,
    /// Raw JSON, parsed in `try_from`, so its errors can name the item.
    request: Option<Value>,
    /// A folder's auth. A request's auth lives inside `request`.
    auth: Option<Value>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

struct PostmanFolder {
    name: String,
    item: Vec<PostmanItem>,
    auth: Option<PostmanAuth>,
    extra: Map<String, Value>,
}

struct PostmanRequestItem {
    name: String,
    request: PostmanRequest,
    extra: Map<String, Value>,
    original: Map<String, Value>,
}

/// Why an entry of an `item` list can't be imported. `serde_json` appends the
/// line and column of the entry.
#[derive(Debug)]
enum ItemError {
    /// No `request` and no `item`: neither a request nor a folder.
    Unrecognised { name: String },
    Request {
        name: String,
        reason: serde_json::Error,
    },
    FolderAuth {
        name: String,
        reason: serde_json::Error,
    },
}

impl std::fmt::Display for ItemError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unrecognised { name } => write!(
                f,
                "item \"{name}\" is neither a request nor a folder: it has no \"request\" or \"item\""
            ),
            Self::Request { name, reason } => write!(f, "request \"{name}\" is invalid: {reason}"),
            Self::FolderAuth { name, reason } => {
                write!(f, "folder \"{name}\" has invalid auth: {reason}")
            }
        }
    }
}

impl TryFrom<RawItem> for PostmanItem {
    type Error = ItemError;

    fn try_from(raw: RawItem) -> Result<Self, ItemError> {
        let RawItem {
            name,
            item,
            request,
            auth,
            mut extra,
        } = raw;
        if let Some(item) = item {
            let parsed_auth = auth
                .as_ref()
                .map(PostmanAuth::deserialize)
                .transpose()
                .map_err(|reason| ItemError::FolderAuth {
                    name: name.clone(),
                    reason,
                })?;
            if let Some(auth) = auth {
                extra.insert("auth".to_owned(), auth);
            }
            return Ok(Self::Folder(Box::new(PostmanFolder {
                name,
                item,
                auth: parsed_auth,
                extra,
            })));
        }
        let (request, original) = match request {
            // Both schema versions allow the short form `"request": "<url>"`.
            Some(Value::String(url)) => (PostmanRequest::from_url(url), Map::new()),
            Some(value) => {
                let parsed =
                    PostmanRequest::deserialize(&value).map_err(|reason| ItemError::Request {
                        name: name.clone(),
                        reason,
                    })?;
                let original = match value {
                    Value::Object(object) => object,
                    _ => Map::new(),
                };
                (parsed, original)
            }
            None => return Err(ItemError::Unrecognised { name }),
        };
        if let Some(auth) = auth {
            extra.insert("auth".to_owned(), auth);
        }
        Ok(Self::Request(Box::new(PostmanRequestItem {
            name,
            request,
            extra,
            original,
        })))
    }
}

#[derive(Deserialize, Default)]
struct PostmanRequest {
    method: Option<HttpMethod>,
    url: Option<PostmanUrl>,
    header: Option<PostmanHeaders>,
    body: Option<PostmanBody>,
    auth: Option<PostmanAuth>,
}

impl PostmanRequest {
    /// The short form `"request": "<url>"`, which means a plain GET.
    fn from_url(url: String) -> Self {
        Self {
            url: Some(PostmanUrl::Raw(url)),
            ..Self::default()
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PostmanUrl {
    Raw(String),
    Object(Box<PostmanUrlObject>),
}

#[derive(Deserialize)]
struct PostmanUrlObject {
    raw: Option<String>,
    protocol: Option<String>,
    /// Labels (`["api", "example", "com"]`) or the whole host as one string.
    host: Option<Value>,
    port: Option<String>,
    /// Segments, each a string or a `{"value": …}` object, or one string.
    path: Option<Value>,
    query: Option<Vec<PostmanParam>>,
    /// The values of `:name` path segments, read by [`variables`].
    variable: Option<Value>,
}

impl PostmanUrlObject {
    /// `raw`, or the URL rebuilt from its parts when a file leaves `raw` out.
    fn url(&self) -> String {
        if let Some(raw) = &self.raw {
            return raw.clone();
        }
        let mut url = String::new();
        if let Some(protocol) = &self.protocol {
            url.push_str(protocol);
            url.push_str("://");
        }
        url.push_str(&joined(self.host.as_ref(), "."));
        if let Some(port) = &self.port {
            url.push(':');
            url.push_str(port);
        }
        let path = joined(self.path.as_ref(), "/");
        if !path.is_empty() {
            url.push('/');
            url.push_str(path.trim_start_matches('/'));
        }
        url
    }
}

/// A host or path given either as one string or as a list of parts.
fn joined(parts: Option<&Value>, separator: &str) -> String {
    let part = |value: &Value| match value {
        Value::String(text) => text.clone(),
        other => other
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    };
    match parts {
        Some(Value::Array(parts)) => parts.iter().map(part).collect::<Vec<_>>().join(separator),
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

#[derive(Deserialize)]
struct PostmanHeader {
    key: String,
    value: String,
    #[serde(default)]
    disabled: bool,
}

#[derive(Deserialize)]
#[serde(untagged, expecting = "an array of header rows or raw header text")]
enum PostmanHeaders {
    Rows(Vec<PostmanHeader>),
    Text(String),
}

impl PostmanHeaders {
    fn rows(&self) -> (Vec<KeyValue>, usize) {
        match self {
            Self::Rows(headers) => (
                headers
                    .iter()
                    .map(|h| key_value(&h.key, &h.value, h.disabled))
                    .collect(),
                0,
            ),
            Self::Text(text) => {
                let mut headers = Vec::new();
                let mut skipped = 0;
                for line in text.lines().filter(|line| !line.trim().is_empty()) {
                    if let Some((key, value)) = line
                        .split_once(':')
                        .filter(|(key, _)| !key.trim().is_empty())
                    {
                        headers.push(key_value(key.trim(), value.trim(), false));
                    } else {
                        skipped += 1;
                    }
                }
                (headers, skipped)
            }
        }
    }
}

/// A query param or an `urlencoded` body field.
#[derive(Deserialize)]
struct PostmanParam {
    key: String,
    value: Option<String>,
    #[serde(default)]
    disabled: bool,
}

#[derive(Deserialize)]
struct PostmanBody {
    mode: Option<String>,
    #[serde(default)]
    disabled: bool,
    raw: Option<String>,
    options: Option<PostmanBodyOptions>,
    formdata: Option<Vec<PostmanFormField>>,
    urlencoded: Option<Vec<PostmanFormField>>,
    graphql: Option<PostmanGraphQl>,
    /// Postman's binary-file mode. Rustman never exports a local path.
    file: Option<Value>,
}

#[derive(Deserialize)]
struct PostmanBodyOptions {
    raw: Option<PostmanRawOptions>,
}

/// What a raw body's text is: `json`, `text`, `xml`, `html` or `javascript`.
#[derive(Deserialize)]
struct PostmanRawOptions {
    language: Option<String>,
}

/// Postman's GraphQL body: the query and its variables live side by side. Older
/// exports carry the variables as a JSON *string*, newer ones as an object, so
/// both shapes are accepted and normalised to text.
#[derive(Deserialize)]
struct PostmanGraphQl {
    query: Option<String>,
    variables: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PostmanFormField {
    key: String,
    value: Option<String>,
    #[serde(rename = "type", default)]
    field_type: String,
    #[serde(default)]
    disabled: bool,
    /// A file field's path: one string, or a list when it holds several files.
    src: Option<Value>,
    content_type: Option<String>,
}

impl PostmanFormField {
    /// The first file a file field names.
    fn file_name(&self) -> Option<String> {
        match self.src.as_ref()? {
            Value::String(path) => Some(path.clone()),
            Value::Array(paths) => paths.iter().find_map(Value::as_str).map(str::to_owned),
            _ => None,
        }
        .filter(|path| !path.is_empty())
    }
}

/// An `auth` block. Only the settings of schemes Rustman can send are read;
/// any other scheme is known by its `type` alone.
#[derive(Deserialize)]
struct PostmanAuth {
    #[serde(rename = "type")]
    kind: String,
    bearer: Option<AuthSettings>,
    basic: Option<AuthSettings>,
    digest: Option<AuthSettings>,
    ntlm: Option<AuthSettings>,
    awsv4: Option<AuthSettings>,
    oauth1: Option<AuthSettings>,
    apikey: Option<AuthSettings>,
    jwt: Option<AuthSettings>,
}

/// One scheme's settings: v2.1 writes a `[{"key", "value"}]` list, v2.0 a
/// plain object.
#[derive(Deserialize)]
#[serde(untagged)]
enum AuthSettings {
    List(Vec<AuthSetting>),
    Map(serde_json::Map<String, Value>),
}

#[derive(Deserialize)]
struct AuthSetting {
    key: String,
    #[serde(default)]
    value: Value,
}

impl AuthSettings {
    fn has_extra_digest_settings(&self) -> bool {
        let extra = |key: &str, value: &Value| {
            !matches!(key, "username" | "password")
                && value_text(value).is_some_and(|text| !text.is_empty())
        };
        match self {
            Self::List(list) => list.iter().any(|s| extra(&s.key, &s.value)),
            Self::Map(map) => map.iter().any(|(key, value)| extra(key, value)),
        }
    }

    /// The setting `key` as text. Booleans and numbers (`isSecretBase64Encoded:
    /// false`) come back in their JSON spelling.
    fn get(&self, key: &str) -> Option<String> {
        let value = match self {
            Self::List(list) => list.iter().find(|s| s.key == key).map(|s| &s.value),
            Self::Map(map) => map.get(key),
        };
        value_text(value?)
    }
}

/// A setting or variable value as text: numbers and booleans in their JSON
/// spelling, and `null` as nothing.
fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

/// The enabled `(key, value)` pairs of a `variable` list. An entry without a
/// key, or a list that isn't one, is skipped rather than failing the import.
fn variables(list: Option<&Value>) -> Vec<(String, String)> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|v| !v.get("disabled").and_then(Value::as_bool).unwrap_or(false))
        .filter_map(|v| {
            let key = v
                .get("key")
                .or_else(|| v.get("id"))
                .and_then(Value::as_str)?;
            let value = v.get("value").and_then(value_text).unwrap_or_default();
            (!key.is_empty()).then(|| (key.to_owned(), value))
        })
        .collect()
}

// ── Import ────────────────────────────────────────────────────────────────────

/// A v2.0 or v2.1 collection file, with warnings for what it held that
/// Rustman can't represent. Collection variables stay in the preserved
/// collection document and are resolved from Collection scope.
pub fn import(json: &str) -> Result<ImportOutcome, String> {
    let file: PostmanCollection =
        serde_json::from_str(json).map_err(|e| format!("Invalid Postman JSON: {e}"))?;
    let variable_rows = file
        .variable
        .as_ref()
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let disabled_variable_rows = file
        .variable
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|row| {
            row.get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        })
        .count();
    let variables = variables(file.variable.as_ref());
    let (collection, mut warnings) = convert(file)?;
    validate_metadata_depth(&collection)?;
    let variables: std::collections::HashMap<_, _> = variables.into_iter().collect();
    let requests = collection.all_requests();
    let mut report = PostmanReport {
        requests: requests.len(),
        folders: collection.all_groups().len(),
        variables: variables.len(),
        variable_rows,
        disabled_variable_rows,
        ..PostmanReport::default()
    };
    if let Some(metadata) = &collection.collection.postman {
        record_script_counts(&mut report, &metadata.document);
    }
    for folder in collection.all_groups() {
        if let Some(metadata) = &folder.postman {
            record_script_counts(&mut report, metadata);
        }
    }
    for request in requests {
        if let Some(metadata) = &request.postman {
            record_script_counts(&mut report, &metadata.item);
            report.examples_preserved += metadata
                .item
                .get("response")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
        }
        report.files_to_attach += request
            .form_data_fields
            .iter()
            .filter(|field| {
                field.enabled
                    && field.field_type == FormFieldType::File
                    && field.file_data.is_none()
            })
            .count();
        if request.body_type == BodyType::Binary {
            report.files_to_attach += 1;
        }
    }
    if report.files_to_attach > 0 {
        warnings.push(format!(
            "{} file references need a local file selected before sending",
            report.files_to_attach
        ));
    }
    if !warnings.is_empty() {
        report.compatibility = if report.requests == 0 && report.variables == 0 {
            PostmanCompatibility::Unsupported
        } else {
            PostmanCompatibility::Partial
        };
    }
    Ok(ImportOutcome {
        collections: vec![collection],
        environments: Vec::new(),
        warnings,
        postman_report: Some(report),
        ..ImportOutcome::default()
    })
}

fn record_script_counts(report: &mut PostmanReport, metadata: &Map<String, Value>) {
    metadata
        .get("event")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|event| event.get("script").is_some())
        .for_each(|event| {
            report.scripts_preserved += 1;
            if event
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || event
                    .get("script")
                    .and_then(|script| script.get("disabled"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                report.scripts_disabled += 1;
            } else {
                report.scripts_enabled += 1;
            }
        });
}

/// Postman fields gain enclosing objects in Rustman's saved request and
/// collection formats. Leave room below `serde_json`'s 128-level limit so
/// metadata that imports also decodes after a save.
fn validate_metadata_depth(collection: &ImportedCollection) -> Result<(), String> {
    const LIMIT: usize = 120;

    fn fits(value: &Value, remaining: usize) -> bool {
        match value {
            Value::Object(object) => {
                remaining > 0 && object.values().all(|value| fits(value, remaining - 1))
            }
            Value::Array(array) => {
                remaining > 0 && array.iter().all(|value| fits(value, remaining - 1))
            }
            _ => true,
        }
    }

    fn maps_fit<'a>(
        maps: impl IntoIterator<Item = &'a Map<String, Value>>,
        reserve: usize,
    ) -> bool {
        maps.into_iter().all(|map| {
            map.values()
                .all(|value| fits(value, LIMIT.saturating_sub(reserve)))
        })
    }

    fn items_fit(groups: &[ImportedGroup], requests: &[SavedRequest], reserve: usize) -> bool {
        requests.iter().all(|request| {
            request
                .postman
                .as_deref()
                .is_none_or(|postman| maps_fit([&postman.item, &postman.request], reserve))
        }) && groups.iter().all(|group| {
            maps_fit(group.postman.as_deref(), reserve)
                && items_fit(&group.groups, &group.requests, reserve + 2)
        })
    }

    let root_fits = collection
        .collection
        .postman
        .as_deref()
        .is_none_or(|postman| maps_fit([&postman.document, &postman.info], 0));
    if root_fits && items_fit(&collection.groups, &collection.requests, 0) {
        Ok(())
    } else {
        Err("The Postman metadata is nested too deeply to save and reopen safely.".to_owned())
    }
}

/// The collection a parsed file describes, plus warnings about what it
/// held that Rustman can't represent.
fn convert(file: PostmanCollection) -> Result<(ImportedCollection, Vec<String>), String> {
    let mut collection = Collection::new(file.info.name);
    let mut importer = Importer {
        collection_id: collection.id.clone(),
        warnings: Vec::new(),
    };
    if let Some(list) = &file.variable {
        let valid = list.as_array().is_some_and(|rows| {
            let keys: std::collections::HashSet<_> = variables(Some(list))
                .into_iter()
                .map(|(key, _)| key)
                .collect();
            keys.len() == rows.len()
        });
        if !valid {
            importer.warnings.push(
                "Collection variables include disabled, duplicate, or invalid entries that \
                 Rustman preserves but cannot resolve as Collection values"
                    .to_owned(),
            );
        }
    }
    let parsed_auth = file
        .auth
        .as_ref()
        .map(PostmanAuth::deserialize)
        .transpose()
        .map_err(|e| format!("Invalid Postman collection auth: {e}"))?;
    let root_auth = importer.auth(parsed_auth.as_ref(), &Auth::None, &collection.name);
    let mut document = file.extra;
    if let Some(auth) = file.auth {
        document.insert("auth".to_owned(), auth);
    }
    if let Some(variables) = file.variable {
        document.insert("variable".to_owned(), variables);
    }
    importer.check_extensions(&document, &["event", "auth", "variable"], "The collection");
    collection.postman = Some(Box::new(PostmanCollectionMetadata {
        document,
        info: file.info.extra,
    }));
    // Folders become groups, so the imported tree matches what the user sees
    // in Postman.
    let root = Parent {
        group_id: None,
        auth: &root_auth,
    };
    let (requests, groups) = importer.items(root, file.item);
    let converted = ImportedCollection {
        collection,
        requests,
        groups,
    };
    Ok((converted, importer.warnings))
}

/// One import run: the collection every request belongs to, at any depth,
/// and the warnings collected on the way.
struct Importer {
    collection_id: String,
    warnings: Vec<String>,
}

/// Where converted items attach, and the auth they inherit from there.
#[derive(Clone, Copy)]
struct Parent<'a> {
    /// The enclosing folder's group id; `None` at the collection root.
    group_id: Option<&'a str>,
    auth: &'a Auth,
}

impl Importer {
    fn check_extensions(&mut self, fields: &Map<String, Value>, known: &[&str], location: &str) {
        let count = fields
            .keys()
            .filter(|key| !known.contains(&key.as_str()))
            .count();
        if count > 0 {
            self.warnings.push(format!(
                "{location} has {count} additional Postman fields preserved for export only"
            ));
        }
    }

    /// One `item` list as (requests, folders). Both share one ordering
    /// sequence, as they do in Postman.
    fn items(
        &mut self,
        parent: Parent<'_>,
        items: Vec<PostmanItem>,
    ) -> (Vec<SavedRequest>, Vec<ImportedGroup>) {
        let mut requests = Vec::new();
        let mut groups = Vec::new();
        for (order, item) in (0_i64..).zip(items) {
            match item {
                PostmanItem::Request(item) => requests.push(self.request(parent, *item, order)),
                PostmanItem::Folder(folder) => groups.push(self.folder(parent, *folder, order)),
            }
        }
        (requests, groups)
    }

    fn folder(
        &mut self,
        parent: Parent<'_>,
        folder: PostmanFolder,
        sort_order: i64,
    ) -> ImportedGroup {
        let id = uuid::Uuid::new_v4().to_string();
        self.check_extensions(
            &folder.extra,
            &["id", "description", "event", "auth"],
            "A folder",
        );
        let auth = self.auth(folder.auth.as_ref(), parent.auth, &folder.name);
        let inside = Parent {
            group_id: Some(&id),
            auth: &auth,
        };
        let (requests, groups) = self.items(inside, folder.item);
        ImportedGroup {
            parent_id: parent.group_id.unwrap_or(&self.collection_id).to_owned(),
            parent_is_collection: parent.group_id.is_none(),
            name: folder.name,
            sort_order,
            requests,
            groups,
            id,
            postman: (!folder.extra.is_empty()).then(|| Box::new(folder.extra)),
        }
    }

    fn request(
        &mut self,
        parent: Parent<'_>,
        item: PostmanRequestItem,
        sort_order: i64,
    ) -> SavedRequest {
        let r = &item.request;
        // The group id is what places the request inside its folder: the
        // tree is rebuilt from it after the import is saved.
        let mut req = SavedRequest::new_in_group(
            self.collection_id.clone(),
            parent.group_id.map(str::to_owned),
            item.name.clone(),
            sort_order,
        );
        req.method = r.method.clone().unwrap_or(HttpMethod::Get);
        (req.url, req.params) = url_and_params(r.url.as_ref());
        if let Some(headers) = &r.header {
            let (rows, skipped) = headers.rows();
            req.headers = rows;
            if skipped > 0 {
                self.warnings.push(format!(
                    "A request has {skipped} unrecognized raw header lines preserved for export"
                ));
            }
        }
        ImportedBody::from_postman(r.body.as_ref()).apply_to(&mut req);
        if let Some(body) = &r.body {
            if body.mode.as_deref().is_some_and(|mode| {
                !matches!(mode, "none" | "raw" | "graphql" | "urlencoded" | "formdata")
            }) {
                self.warnings.push("A request uses an unsupported Postman body mode and was imported without a body".to_owned());
            }
            if body.formdata.iter().flatten().any(|field| {
                field.field_type == "file"
                    && field
                        .src
                        .as_ref()
                        .and_then(Value::as_array)
                        .is_some_and(|sources| sources.len() > 1)
            }) {
                self.warnings.push(
                    "A multipart field references multiple files. All paths are preserved for export and the editor shows the first"
                        .to_owned(),
                );
            }
        }
        self.auth(r.auth.as_ref(), parent.auth, &item.name)
            .apply_to(&mut req);
        let mut original = item.original;
        original.retain(|key, value| match key.as_str() {
            "method" => value.as_str() != Some(req.method.as_str()),
            "url" => *value != export_url(&req),
            "header" => *value != Value::Array(export_headers(&req)),
            "body" => *value != export_body(&req),
            _ => true,
        });
        self.check_extensions(
            &item.extra,
            &["id", "description", "auth", "event", "response"],
            "A request item",
        );
        self.check_extensions(
            &original,
            &["method", "url", "header", "body", "auth", "description"],
            "A request",
        );
        let rows = collect_row_metadata(&req, &original);
        req.postman = Some(Box::new(PostmanRequestMetadata {
            item: item.extra,
            request: original,
            rows: Some(rows),
        }));
        req
    }

    /// The auth `item` ends up with. A Postman item inherits its parent's
    /// auth unless it sets its own, so both a missing block and `inherit`
    /// mean `inherited`.
    fn auth(&mut self, own: Option<&PostmanAuth>, inherited: &Auth, item: &str) -> Auth {
        let Some(own) = own.filter(|a| a.kind != "inherit") else {
            return inherited.clone();
        };
        if own.kind == "digest"
            && own
                .digest
                .as_ref()
                .is_some_and(AuthSettings::has_extra_digest_settings)
        {
            self.warnings.push(format!(
                "\"{item}\" has Digest options that Rustman cannot apply; the server challenge determines them"
            ));
        }
        Auth::from_postman(own).unwrap_or_else(|| {
            self.warnings.push(format!(
                "\"{item}\" uses {} auth, which Rustman can't send, so it was imported without auth",
                own.kind
            ));
            Auth::None
        })
    }
}

/// The URL and its params table. A query given as `url.query` moves into the
/// table and out of the URL, so it isn't sent twice, and each path variable
/// is filled in, as Postman sends it.
fn url_and_params(url: Option<&PostmanUrl>) -> (String, Vec<KeyValue>) {
    let object = match url {
        None => return (String::new(), Vec::new()),
        Some(PostmanUrl::Raw(raw)) => return (raw.clone(), Vec::new()),
        Some(PostmanUrl::Object(object)) => object,
    };
    let raw = object.url();
    let params: Vec<KeyValue> = object
        .query
        .iter()
        .flatten()
        .map(|p| key_value(&p.key, p.value.as_deref().unwrap_or_default(), p.disabled))
        .collect();
    let fragment_start = raw.find('#').unwrap_or(raw.len());
    let (before_fragment, fragment) = raw.split_at(fragment_start);
    let url = match before_fragment.split_once('?') {
        Some((base, _)) if !params.is_empty() => format!("{base}{fragment}"),
        _ => raw,
    };
    let path_variables = variables(object.variable.as_ref());
    (with_path_variables(&url, &path_variables), params)
}

/// `url` with each `/:name` path segment that `variables` names replaced by
/// its value, or by `{{name}}` when it has none, so an environment can fill
/// it in.
fn with_path_variables(url: &str, variables: &[(String, String)]) -> String {
    let path_end = url.find(['?', '#']).unwrap_or(url.len());
    let (path, rest) = url.split_at(path_end);
    let mut out = String::with_capacity(url.len());
    for (i, segment) in path.split('/').enumerate() {
        if i > 0 {
            out.push('/');
        }
        let value = segment
            .strip_prefix(':')
            .filter(|_| i > 0)
            .and_then(|name| variables.iter().find(|(key, _)| key == name));
        match value {
            Some((name, value)) if value.is_empty() => {
                out.push_str("{{");
                out.push_str(name);
                out.push_str("}}");
            }
            Some((_, value)) => out.push_str(value),
            None => out.push_str(segment),
        }
    }
    out.push_str(rest);
    out
}

fn key_value(key: &str, value: &str, disabled: bool) -> KeyValue {
    KeyValue {
        id: uuid::Uuid::new_v4().to_string(),
        key: key.to_owned(),
        value: value.to_owned(),
        enabled: !disabled,
    }
}

fn form_field(key: &str, value: Option<&str>, disabled: bool) -> FormField {
    FormField {
        id: uuid::Uuid::new_v4().to_string(),
        key: key.to_owned(),
        value: value.unwrap_or_default().to_owned(),
        field_type: FormFieldType::Text,
        enabled: !disabled,
        file_name: None,
        file_data: None,
        mime_type: None,
    }
}

/// A `formdata` row. A file field keeps the path it named as its file name;
/// its content isn't read, so it has to be picked again before sending.
fn formdata_field(f: &PostmanFormField) -> FormField {
    let file = f.field_type == "file";
    FormField {
        field_type: if file {
            FormFieldType::File
        } else {
            FormFieldType::Text
        },
        file_name: if file { f.file_name() } else { None },
        mime_type: f.content_type.clone(),
        ..form_field(&f.key, f.value.as_deref(), f.disabled)
    }
}

/// The body fields of a `SavedRequest`, as one Postman body fills them.
struct ImportedBody {
    body_type: BodyType,
    text: String,
    graphql_variables: String,
    form_fields: Vec<FormField>,
}

impl ImportedBody {
    fn new(body_type: BodyType, text: String) -> Self {
        Self {
            body_type,
            text,
            graphql_variables: String::new(),
            form_fields: Vec::new(),
        }
    }

    fn form(body_type: BodyType, form_fields: Vec<FormField>) -> Self {
        Self {
            form_fields,
            ..Self::new(body_type, String::new())
        }
    }

    fn from_postman(body: Option<&PostmanBody>) -> Self {
        let Some(body) = body.filter(|body| !body.disabled) else {
            return Self::new(BodyType::None, String::new());
        };
        match body.mode.as_deref() {
            Some("raw") => {
                let text = body.raw.clone().unwrap_or_default();
                let language = body
                    .options
                    .as_ref()
                    .and_then(|o| o.raw.as_ref())
                    .and_then(|r| r.language.as_deref());
                Self::new(raw_body_type(language, &text), text)
            }
            Some("graphql") => Self::graphql(body.graphql.as_ref()),
            Some("file") => Self::new(
                BodyType::Binary,
                postman_binary_name(body.file.as_ref()).unwrap_or_default(),
            ),
            Some("formdata") => Self::form(
                BodyType::FormData,
                body.formdata.iter().flatten().map(formdata_field).collect(),
            ),
            Some("urlencoded") => Self::form(
                BodyType::UrlEncoded,
                body.urlencoded
                    .iter()
                    .flatten()
                    .map(formdata_field)
                    .collect(),
            ),
            _ => Self::new(BodyType::None, String::new()),
        }
    }

    fn graphql(graphql: Option<&PostmanGraphQl>) -> Self {
        let query = graphql.and_then(|g| g.query.clone()).unwrap_or_default();
        let graphql_variables = match graphql.and_then(|g| g.variables.as_ref()) {
            // Postman stores variables as a string in its own exports
            // and as an object in newer ones; both become editor text.
            Some(Value::String(text)) => text.clone(),
            Some(object @ Value::Object(_)) => {
                serde_json::to_string_pretty(object).expect("a JSON value always serializes")
            }
            _ => String::new(),
        };
        Self {
            graphql_variables,
            ..Self::new(BodyType::GraphQL, query)
        }
    }

    fn apply_to(self, req: &mut SavedRequest) {
        req.force_multipart = self.body_type == BodyType::FormData
            || self
                .form_fields
                .iter()
                .any(|field| field.field_type == FormFieldType::File);
        req.body_type = self.body_type;
        req.body = self.text;
        req.graphql_variables = self.graphql_variables;
        req.form_data_fields = self.form_fields;
    }

    fn matches(&self, req: &SavedRequest) -> bool {
        let fields = self.form_fields.iter().zip(&req.form_data_fields);
        self.body_type == req.body_type
            && (self.body_type == BodyType::FormData
                || self
                    .form_fields
                    .iter()
                    .any(|field| field.field_type == FormFieldType::File))
                == req.force_multipart
            && self.text == req.body
            && self.graphql_variables == req.graphql_variables
            && self.form_fields.len() == req.form_data_fields.len()
            && fields.into_iter().all(|(a, b)| {
                a.key == b.key
                    && a.value == b.value
                    && a.enabled == b.enabled
                    && a.field_type == b.field_type
                    && a.file_name == b.file_name
                    && a.file_data == b.file_data
                    && a.mime_type == b.mime_type
            })
    }
}

fn postman_binary_name(file: Option<&Value>) -> Option<String> {
    let file = file?;
    file.get("_rustman_binary_name")
        .and_then(Value::as_str)
        .or_else(|| {
            let source = file.get("src").unwrap_or(file);
            match source {
                Value::String(path) => Some(path.as_str()),
                Value::Array(paths) => paths.iter().find_map(Value::as_str),
                _ => None,
            }
        })
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
}

/// A raw body's type from Postman's `language`. XML and HTML keep their editor
/// modes so a round trip does not silently downgrade them to plain text. Older
/// exports have no language, so then the text itself decides.
fn raw_body_type(language: Option<&str>, text: &str) -> BodyType {
    match language {
        Some("json") => BodyType::Json,
        Some("xml") => BodyType::Xml,
        Some("html") => BodyType::Html,
        Some(_) => BodyType::Text,
        None if is_json_document(text) => BodyType::Json,
        None => BodyType::Text,
    }
}

/// A request's auth once Postman's inheritance is resolved, limited to the
/// schemes Rustman can send.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Auth {
    None,
    Bearer {
        token: String,
    },
    Basic {
        user: String,
        pass: String,
    },
    Digest {
        user: String,
        pass: String,
    },
    Ntlm {
        user: String,
        pass: String,
        domain: String,
    },
    AwsSigV4(AwsSigV4),
    OAuth1 {
        consumer_key: String,
        consumer_secret: String,
        token: String,
        token_secret: String,
    },
    ApiKey {
        name: String,
        value: String,
        location: ApiKeyLocation,
    },
    Jwt {
        secret: String,
        subject: String,
    },
}

impl Auth {
    fn resolve(raw: Option<&Value>, inherited: &Self) -> Self {
        match raw
            .filter(|value| !value.is_null())
            .and_then(|value| PostmanAuth::deserialize(value).ok())
        {
            Some(auth) if auth.kind != "inherit" => Self::from_postman(&auth).unwrap_or(Self::None),
            _ => inherited.clone(),
        }
    }
    /// `auth` as Rustman sends it, or `None` for a scheme it can't send
    /// (OAuth 2.0, presigned AWS URLs, …).
    fn from_postman(auth: &PostmanAuth) -> Option<Self> {
        let setting = |settings: &Option<AuthSettings>, key: &str| {
            settings
                .as_ref()
                .and_then(|s| s.get(key))
                .unwrap_or_default()
        };
        match auth.kind.as_str() {
            "noauth" => Some(Self::None),
            "bearer" => Some(Self::Bearer {
                token: setting(&auth.bearer, "token"),
            }),
            "basic" => Some(Self::Basic {
                user: setting(&auth.basic, "username"),
                pass: setting(&auth.basic, "password"),
            }),
            "digest" => Some(Self::Digest {
                user: setting(&auth.digest, "username"),
                pass: setting(&auth.digest, "password"),
            }),
            "ntlm" => Some(Self::Ntlm {
                user: setting(&auth.ntlm, "username"),
                pass: setting(&auth.ntlm, "password"),
                domain: setting(&auth.ntlm, "domain"),
            }),
            "awsv4"
                if auth.awsv4.is_some() && setting(&auth.awsv4, "addAuthDataToQuery") != "true" =>
            {
                Some(Self::AwsSigV4(AwsSigV4 {
                    access_key: setting(&auth.awsv4, "accessKey"),
                    secret_key: setting(&auth.awsv4, "secretKey"),
                    session_token: setting(&auth.awsv4, "sessionToken"),
                    region: setting(&auth.awsv4, "region"),
                    service: setting(&auth.awsv4, "service"),
                }))
            }
            "oauth1" => oauth1_from_postman(auth.oauth1.as_ref()),
            "apikey" => Some(Self::ApiKey {
                name: setting(&auth.apikey, "key"),
                value: setting(&auth.apikey, "value"),
                location: if setting(&auth.apikey, "in") == "query" {
                    ApiKeyLocation::Query
                } else {
                    ApiKeyLocation::Header
                },
            }),
            "jwt" => jwt_from_postman(auth.jwt.as_ref()),
            _ => None,
        }
    }

    fn apply_to(self, req: &mut SavedRequest) {
        req.auth_type = match self {
            Self::None => AuthType::None,
            Self::Bearer { token } => {
                req.bearer_token = token;
                AuthType::Bearer
            }
            Self::Basic { user, pass } => {
                req.basic_user = user;
                req.basic_pass = pass;
                AuthType::Basic
            }
            Self::Digest { user, pass } => {
                req.digest_user = user;
                req.digest_pass = pass;
                AuthType::Digest
            }
            Self::Ntlm { user, pass, domain } => {
                req.ntlm_user = user;
                req.ntlm_pass = pass;
                req.ntlm_domain = domain;
                AuthType::Ntlm
            }
            Self::AwsSigV4(config) => {
                req.aws_sigv4 = config;
                AuthType::AwsSigV4
            }
            Self::OAuth1 {
                consumer_key,
                consumer_secret,
                token,
                token_secret,
            } => {
                req.oauth1.consumer_key = consumer_key;
                req.oauth1.consumer_secret = consumer_secret;
                req.oauth1.token = token;
                req.oauth1.token_secret = token_secret;
                AuthType::OAuth1
            }
            Self::ApiKey {
                name,
                value,
                location,
            } => {
                req.api_key_name = name;
                req.api_key_value = value;
                req.api_key_location = location;
                AuthType::ApiKey
            }
            Self::Jwt { secret, subject } => {
                req.jwt_secret = secret;
                req.jwt_subject = subject;
                AuthType::JwtUser
            }
        };
    }
}

/// OAuth 1.0 settings Rustman can sign directly. Postman can also delegate
/// signing to a pre-request script or use another signature method. Keeping
/// those requests as no-auth is safer than sending different credentials or
/// silently changing the signature method.
fn oauth1_from_postman(settings: Option<&AuthSettings>) -> Option<Auth> {
    let settings = settings?;
    let signature_method = settings
        .get("signatureMethod")
        .unwrap_or_else(|| "HMAC-SHA1".to_owned());
    let add_to_header = settings
        .get("addParamsToHeader")
        .unwrap_or_else(|| "true".to_owned());
    let body_hash = settings.get("includeBodyHash").unwrap_or_default();
    if !signature_method.is_empty() && signature_method != "HMAC-SHA1" {
        return None;
    }
    if !add_to_header.is_empty() && !matches!(add_to_header.to_ascii_lowercase().as_str(), "true") {
        return None;
    }
    if matches!(body_hash.to_ascii_lowercase().as_str(), "true") {
        return None;
    }
    Some(Auth::OAuth1 {
        consumer_key: settings.get("consumerKey").unwrap_or_default(),
        consumer_secret: settings.get("consumerSecret").unwrap_or_default(),
        token: settings.get("token").unwrap_or_default(),
        token_secret: settings.get("tokenSecret").unwrap_or_default(),
    })
}

/// Postman's "JWT Bearer" scheme, when it is in the one shape Rustman signs:
/// HS256 with a plain-text secret, sent as `Authorization: Bearer`, with no
/// extra JWT headers and no claim besides `sub`. (`iat` and `exp` may be
/// there too: Rustman sets those itself when it sends.)
fn jwt_from_postman(settings: Option<&AuthSettings>) -> Option<Auth> {
    let setting = |key: &str, default: &str| {
        settings
            .and_then(|s| s.get(key))
            .unwrap_or_else(|| default.to_owned())
    };
    let signs_like_rustman = setting("algorithm", "HS256") == "HS256"
        && setting("isSecretBase64Encoded", "false") == "false"
        && setting("addTokenTo", "header") == "header"
        && setting("headerPrefix", "Bearer") == "Bearer"
        && json_object(&setting("header", ""))?.is_empty();
    if !signs_like_rustman {
        return None;
    }
    let claims = json_object(&setting("payload", ""))?;
    if claims
        .keys()
        .any(|claim| !matches!(claim.as_str(), "sub" | "iat" | "exp"))
    {
        return None;
    }
    let subject = match claims.get("sub") {
        None => String::new(),
        Some(Value::String(subject)) => subject.clone(),
        Some(_) => return None,
    };
    Some(Auth::Jwt {
        secret: setting("secret", ""),
        subject,
    })
}

/// `text` as a JSON object; blank text is an empty one.
fn json_object(text: &str) -> Option<serde_json::Map<String, Value>> {
    if text.trim().is_empty() {
        return Some(serde_json::Map::new());
    }
    serde_json::from_str(text).ok()
}

// ── Export ────────────────────────────────────────────────────────────────────

/// The collection as a Postman v2.1 file.
pub fn export(imported: &ImportedCollection, options: ExportOptions) -> String {
    let postman_order = imported.collection.postman.is_some();
    let imported = options.apply(imported);
    let (mut document, mut info) = imported.collection.postman.as_deref().map_or_else(
        || (Map::new(), Map::new()),
        |metadata| (metadata.document.clone(), metadata.info.clone()),
    );
    info.entry("_postman_id")
        .or_insert_with(|| json!(imported.collection.id));
    info.insert("name".to_owned(), json!(imported.collection.name));
    info.insert(
        "schema".to_owned(),
        json!("https://schema.getpostman.com/json/collection/v2.1.0/collection.json"),
    );
    let inherited = Auth::resolve(document.get("auth"), &Auth::None);
    normalize_auth(&mut document);
    document.insert("info".to_owned(), Value::Object(info));
    document.insert(
        "item".to_owned(),
        Value::Array(export_items(
            &imported.groups,
            &imported.requests,
            &inherited,
            postman_order,
        )),
    );

    serde_json::to_string_pretty(&document).expect("a JSON value always serializes")
}

/// An imported Postman tree has one ordering sequence across both kinds of
/// child. A native tree keeps the folders-first order of the existing export.
fn export_items(
    groups: &[ImportedGroup],
    requests: &[SavedRequest],
    inherited: &Auth,
    postman_order: bool,
) -> Vec<Value> {
    let mut items: Vec<_> = groups
        .iter()
        .map(|group| {
            (
                group.sort_order,
                export_group(group, inherited, postman_order),
            )
        })
        .chain(
            requests
                .iter()
                .map(|req| (req.sort_order, export_request(req, inherited))),
        )
        .collect();
    if postman_order {
        items.sort_by_key(|(order, _)| *order);
    }
    items.into_iter().map(|(_, item)| item).collect()
}

fn export_group(group: &ImportedGroup, parent_auth: &Auth, postman_order: bool) -> Value {
    let mut item = group.postman.as_deref().cloned().unwrap_or_default();
    let inherited = Auth::resolve(item.get("auth"), parent_auth);
    normalize_auth(&mut item);
    item.insert("name".to_owned(), json!(group.name));
    item.insert(
        "item".to_owned(),
        Value::Array(export_items(
            &group.groups,
            &group.requests,
            &inherited,
            postman_order,
        )),
    );
    Value::Object(item)
}

fn export_headers(req: &SavedRequest) -> Vec<Value> {
    let mut headers: Vec<Value> = req
        .headers
        .iter()
        .map(|h| json!({ "key": h.key, "value": h.value, "disabled": !h.enabled }))
        .collect();
    if req.auth_type == AuthType::Cookie && !req.cookie_string.is_empty() {
        // Postman has no cookie auth. The header is what Rustman sends for
        // it, so the exported request still carries the session.
        headers.push(json!({ "key": "Cookie", "value": req.cookie_string, "disabled": false }));
    }

    headers
}

fn request_fields(req: &SavedRequest) -> Map<String, Value> {
    Map::from_iter([
        ("auth".to_owned(), export_auth(req)),
        ("method".to_owned(), json!(req.method.as_str())),
        ("header".to_owned(), Value::Array(export_headers(req))),
        ("url".to_owned(), export_url(req)),
        ("body".to_owned(), export_body(req)),
    ])
}

fn export_request(req: &SavedRequest, inherited: &Auth) -> Value {
    let mut request = request_fields(req);
    let mut item = Map::new();
    if let Some(metadata) = &req.postman {
        item.clone_from(&metadata.item);
        let current = Auth::resolve(request.get("auth"), &Auth::None);
        let previous = Auth::resolve(metadata.request.get("auth"), inherited);
        if current == previous && req.auth_type != AuthType::Cookie {
            request.remove("auth");
        }
        for (key, value) in &metadata.request {
            if !request.contains_key(key) || original_matches(key, value, req) {
                request.insert(key.clone(), value.clone());
            } else if let Some(current) = request.get_mut(key) {
                merge_editable_field(key, value, current);
            }
        }
        let fallback;
        let rows = if let Some(rows) = &metadata.rows {
            rows
        } else {
            fallback = collect_row_metadata(req, &metadata.request);
            &fallback
        };
        apply_row_metadata(&mut request, req, rows, &metadata.request);
        normalize_auth(&mut request);
    }
    item.insert("name".to_owned(), json!(req.name));
    item.insert("request".to_owned(), Value::Object(request));
    Value::Object(item)
}

fn merge_editable_field(key: &str, original: &Value, current: &mut Value) {
    match key {
        "url" => {
            let (Some(original), Some(current)) = (original.as_object(), current.as_object_mut())
            else {
                return;
            };
            merge_unknown_fields(
                current,
                original,
                &["raw", "query", "host", "port", "path", "protocol", "hash"],
            );
        }
        "body" => {
            let (Some(original), Some(current)) = (original.as_object(), current.as_object_mut())
            else {
                return;
            };
            merge_unknown_fields(
                current,
                original,
                &[
                    "mode",
                    "raw",
                    "graphql",
                    "formdata",
                    "urlencoded",
                    "file",
                    "disabled",
                ],
            );
            if current.get("mode") == original.get("mode")
                && let (Some(Value::Object(current_options)), Some(Value::Object(original_options))) =
                    (current.get_mut("options"), original.get("options"))
            {
                merge_unknown_fields(current_options, original_options, &[]);
            }
        }
        _ => {}
    }
}

fn merge_unknown_fields(
    current: &mut Map<String, Value>,
    original: &Map<String, Value>,
    known: &[&str],
) {
    for (key, value) in original {
        if known.contains(&key.as_str()) {
            continue;
        }
        match (current.get_mut(key), value) {
            (Some(Value::Object(current)), Value::Object(original)) => {
                merge_unknown_fields(current, original, &[]);
            }
            (None, _) => {
                current.insert(key.clone(), value.clone());
            }
            _ => {}
        }
    }
}

// Match identical editable rows first. For indistinguishable duplicates, consume
// original occurrences in their original order; no row is matched twice.
// This is also the conservative fallback for saves made before row IDs were kept.
fn collect_row_metadata(
    req: &SavedRequest,
    original: &Map<String, Value>,
) -> std::collections::BTreeMap<String, PostmanRowMetadata> {
    let mut result = std::collections::BTreeMap::new();
    let canonical = request_fields(req);
    let (_, params) = reconcile_url_params(&req.url, &req.params);
    let headers: Vec<&str> = req.headers.iter().map(|r| r.id.as_str()).collect();
    let query: Vec<&str> = params.iter().map(|r| r.id.as_str()).collect();
    let form: Vec<&str> = req
        .form_data_fields
        .iter()
        .filter(|r| req.body_type != BodyType::UrlEncoded || r.field_type == FormFieldType::Text)
        .map(|r| r.id.as_str())
        .collect();
    for (current, source, ids, formdata) in [
        (
            canonical.get("header"),
            original.get("header"),
            &headers,
            false,
        ),
        (
            canonical.get("url").and_then(|v| v.get("query")),
            original.get("url").and_then(|v| v.get("query")),
            &query,
            false,
        ),
        (
            canonical.get("body").and_then(|v| v.get("formdata")),
            original.get("body").and_then(|v| v.get("formdata")),
            &form,
            true,
        ),
        (
            canonical.get("body").and_then(|v| v.get("urlencoded")),
            original.get("body").and_then(|v| v.get("urlencoded")),
            &form,
            false,
        ),
    ] {
        let (Some(current), Some(source)) = (
            current.and_then(Value::as_array),
            source.and_then(Value::as_array),
        ) else {
            continue;
        };
        let mut used = vec![false; source.len()];
        for (row, id) in current.iter().zip(ids.iter()) {
            let Some((index, original)) = source
                .iter()
                .enumerate()
                .find(|(i, original)| !used[*i] && same_postman_row(row, original, formdata))
            else {
                continue;
            };
            used[index] = true;
            let Some(object) = original.as_object() else {
                continue;
            };
            let known: &[&str] = if formdata {
                &["key", "value", "disabled", "type", "src", "contentType"]
            } else {
                &["key", "value", "disabled"]
            };
            let extensions = object
                .iter()
                .filter(|(k, _)| !known.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let file_sources = if formdata {
                object.get("src").and_then(Value::as_array).cloned()
            } else {
                None
            };
            result.insert(
                (*id).to_owned(),
                PostmanRowMetadata {
                    extensions,
                    file_sources,
                },
            );
        }
    }
    result
}

fn same_postman_row(current: &Value, original: &Value, formdata: bool) -> bool {
    let string = |v: &Value, key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let disabled = |v: &Value| v.get("disabled").and_then(Value::as_bool).unwrap_or(false);
    if string(current, "key") != string(original, "key")
        || string(current, "value") != string(original, "value")
        || disabled(current) != disabled(original)
    {
        return false;
    }
    if !formdata {
        return true;
    }
    let kind = |v: &Value| {
        if v.get("type").and_then(Value::as_str) == Some("file") {
            "file"
        } else {
            "text"
        }
    };
    let original_src = original
        .get("src")
        .and_then(|v| {
            v.as_str()
                .or_else(|| v.as_array().and_then(|a| a.iter().find_map(Value::as_str)))
        })
        .unwrap_or_default();
    kind(current) == kind(original)
        && string(current, "src") == original_src
        && string(current, "contentType") == string(original, "contentType")
}

fn apply_row_metadata(
    request: &mut Map<String, Value>,
    req: &SavedRequest,
    rows: &std::collections::BTreeMap<String, PostmanRowMetadata>,
    original_request: &Map<String, Value>,
) {
    let mut canonical = request_fields(req);
    let (_, params) = reconcile_url_params(&req.url, &req.params);
    let headers: Vec<&str> = req.headers.iter().map(|r| r.id.as_str()).collect();
    let query: Vec<&str> = params.iter().map(|r| r.id.as_str()).collect();
    let form: Vec<&str> = req
        .form_data_fields
        .iter()
        .filter(|r| req.body_type != BodyType::UrlEncoded || r.field_type == FormFieldType::Text)
        .map(|r| r.id.as_str())
        .collect();
    attach_rows(canonical.get_mut("header"), &headers, rows);
    attach_rows(
        canonical.get_mut("url").and_then(|v| v.get_mut("query")),
        &query,
        rows,
    );
    for field in ["formdata", "urlencoded"] {
        attach_rows(
            canonical.get_mut("body").and_then(|v| v.get_mut(field)),
            &form,
            rows,
        );
    }
    // Preserve raw Postman spelling while editable values and order still
    // match. A changed row sequence is rebuilt from local row identities.
    let preserve_header = original_request.get("header").is_some_and(|original| {
        original_matches("header", original, req) && !has_indistinguishable_rows(original, false)
    });
    if request.get("header").is_some_and(Value::is_array) && !preserve_header {
        request.insert(
            "header".into(),
            canonical.remove("header").unwrap_or_default(),
        );
    }
    let preserve_url = original_request.get("url").is_some_and(|original| {
        original_matches("url", original, req)
            && !original
                .get("query")
                .is_some_and(|query| has_indistinguishable_rows(query, false))
    });
    let preserve_body = original_request.get("body").is_some_and(|original| {
        original_matches("body", original, req)
            && ["formdata", "urlencoded"].iter().all(|field| {
                !original
                    .get(*field)
                    .is_some_and(|rows| has_indistinguishable_rows(rows, *field == "formdata"))
            })
    });
    for (outer, fields) in [
        ("url", &["query"][..]),
        ("body", &["formdata", "urlencoded"][..]),
    ] {
        let Some(target) = request.get_mut(outer).and_then(Value::as_object_mut) else {
            continue;
        };
        let Some(source) = canonical.get_mut(outer).and_then(Value::as_object_mut) else {
            continue;
        };
        for field in fields {
            if let Some(value) = source.remove(*field) {
                let preserve = if outer == "url" {
                    preserve_url
                } else {
                    preserve_body
                };
                if !preserve {
                    target.insert((*field).to_owned(), value);
                }
            } else {
                target.remove(*field);
            }
        }
    }
}

fn has_indistinguishable_rows(rows: &Value, formdata: bool) -> bool {
    let Some(rows) = rows.as_array() else {
        return false;
    };
    rows.iter().enumerate().any(|(index, left)| {
        rows.iter()
            .skip(index + 1)
            .any(|right| same_postman_row(left, right, formdata))
    })
}

fn attach_rows(
    value: Option<&mut Value>,
    ids: &[&str],
    rows: &std::collections::BTreeMap<String, PostmanRowMetadata>,
) {
    let Some(value) = value.and_then(Value::as_array_mut) else {
        return;
    };
    for (value, id) in value.iter_mut().zip(ids) {
        let (Some(row), Some(metadata)) = (value.as_object_mut(), rows.get(*id)) else {
            continue;
        };
        merge_unknown_fields(row, &metadata.extensions, &[]);
        if let Some(sources) = &metadata.file_sources
            && row.get("src").and_then(Value::as_str) == sources.iter().find_map(Value::as_str)
            && row.get("type").and_then(Value::as_str) == Some("file")
        {
            row.insert("src".to_owned(), Value::Array(sources.clone()));
        }
    }
}

/// Reuse the original Postman spelling while the corresponding editable
/// field still represents it. This also keeps source-only details such as
/// path variables and multipart file arrays out of the live request.
fn original_matches(key: &str, value: &Value, req: &SavedRequest) -> bool {
    match key {
        "method" => value.as_str().is_some_and(|name| {
            name.parse::<HttpMethod>()
                .is_ok_and(|method| method == req.method)
        }),
        "body" => Option::<PostmanBody>::deserialize(value)
            .is_ok_and(|body| ImportedBody::from_postman(body.as_ref()).matches(req)),
        "url" => Option::<PostmanUrl>::deserialize(value).is_ok_and(|url| {
            let (url, params) = url_and_params(url.as_ref());
            let (raw, params) = reconcile_url_params(&url, &params);
            let (current_raw, current_params) = reconcile_url_params(&req.url, &req.params);
            raw == current_raw && same_rows(&params, &current_params)
        }),
        "header" => {
            req.auth_type != AuthType::Cookie
                && Option::<PostmanHeaders>::deserialize(value).is_ok_and(|headers| {
                    let (rows, _) = headers
                        .as_ref()
                        .map_or_else(|| (Vec::new(), 0), PostmanHeaders::rows);
                    same_rows(&rows, &req.headers)
                })
        }
        _ => false,
    }
}

fn same_rows(left: &[KeyValue], right: &[KeyValue]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(a, b)| a.key == b.key && a.value == b.value && a.enabled == b.enabled)
}

/// v2.0 allowed auth settings as a map. v2.1 needs an attribute list.
fn normalize_auth(fields: &mut Map<String, Value>) {
    let Some(auth) = fields.get_mut("auth").and_then(Value::as_object_mut) else {
        return;
    };
    let Some(kind) = auth.get("type").and_then(Value::as_str).map(str::to_owned) else {
        return;
    };
    if let Some(settings @ Value::Object(_)) = auth.get_mut(&kind)
        && let Value::Object(map) = settings.take()
    {
        *settings = Value::Array(
            map.into_iter()
                .map(|(key, value)| json!({ "key": key, "value": value }))
                .collect(),
        );
    }
}

/// `url.raw` holds only the enabled params, so the `query` list is where a
/// disabled one survives the trip.
fn export_url(req: &SavedRequest) -> Value {
    let (raw, params) = reconcile_url_params(&req.url, &req.params);
    let query: Vec<Value> = params
        .iter()
        .map(|p| json!({ "key": p.key, "value": p.value, "disabled": !p.enabled }))
        .collect();
    if query.is_empty() {
        json!({ "raw": raw })
    } else {
        json!({ "raw": raw, "query": query })
    }
}

fn export_body(req: &SavedRequest) -> Value {
    match req.body_type {
        BodyType::Binary => json!({
            "mode": "file",
            "file": {
                "src": "",
                "_rustman_binary_name": req.body,
            },
        }),
        BodyType::Json => raw_body(&req.body, "json"),
        BodyType::Text => raw_body(&req.body, "text"),
        BodyType::Xml => raw_body(&req.body, "xml"),
        BodyType::Html => raw_body(&req.body, "html"),
        BodyType::FormData => export_form(&req.form_data_fields, req.force_multipart),
        BodyType::UrlEncoded => {
            let fields: Vec<_> = req
                .form_data_fields
                .iter()
                .filter(|f| f.field_type == FormFieldType::Text)
                .cloned()
                .collect();
            export_form(&fields, false)
        }
        BodyType::GraphQL => json!({
            "mode": "graphql",
            "graphql": {
                "query": req.body,
                "variables": req.graphql_variables,
            },
        }),
        BodyType::None => json!({ "mode": "none" }),
    }
}

fn raw_body(text: &str, language: &str) -> Value {
    json!({
        "mode": "raw",
        "raw": text,
        "options": { "raw": { "language": language } },
    })
}

/// A text-only form may go out as `urlencoded`. Any file field makes it
/// `formdata`, since `urlencoded` has no way to keep that field.
fn export_form(fields: &[FormField], force_multipart: bool) -> Value {
    if !force_multipart && !fields.iter().any(|f| f.field_type == FormFieldType::File) {
        let rows: Vec<Value> = fields
            .iter()
            .map(|f| json!({ "key": f.key, "value": f.value, "disabled": !f.enabled }))
            .collect();
        return json!({ "mode": "urlencoded", "urlencoded": rows });
    }
    let rows: Vec<Value> = fields
        .iter()
        .map(|f| {
            let field_type = match f.field_type {
                FormFieldType::File => "file",
                FormFieldType::Text => "text",
            };
            let mut row =
                json!({ "key": f.key, "value": f.value, "type": field_type, "disabled": !f.enabled });
            if f.field_type == FormFieldType::File
                && let Some(name) = &f.file_name
            {
                row["src"] = json!(name);
            }
            if let Some(mime) = &f.mime_type {
                row["contentType"] = json!(mime);
            }
            row
        })
        .collect();
    json!({ "mode": "formdata", "formdata": rows })
}

/// The native auth fields as an explicit override, including `noauth`.
fn export_auth(req: &SavedRequest) -> Value {
    let setting = |key: &str, value: &str| json!({ "key": key, "value": value, "type": "string" });
    match req.auth_type {
        // Cookie auth travels as a header; see `export_request`.
        AuthType::None | AuthType::Cookie | AuthType::OAuth2 => {
            json!({ "type": "noauth" })
        }
        AuthType::OAuth1 => json!({
            "type": "oauth1",
            "oauth1": [
                setting("consumerKey", &req.oauth1.consumer_key),
                setting("consumerSecret", &req.oauth1.consumer_secret),
                setting("token", &req.oauth1.token),
                setting("tokenSecret", &req.oauth1.token_secret),
                setting("signatureMethod", "HMAC-SHA1"),
                { "key": "addParamsToHeader", "value": true, "type": "boolean" },
            ],
        }),
        AuthType::Bearer => json!({
            "type": "bearer",
            "bearer": [setting("token", &req.bearer_token)],
        }),
        AuthType::Basic => json!({
            "type": "basic",
            "basic": [
                setting("username", &req.basic_user),
                setting("password", &req.basic_pass),
            ],
        }),
        AuthType::Digest => json!({
            "type": "digest",
            "digest": [
                setting("username", &req.digest_user),
                setting("password", &req.digest_pass),
            ],
        }),
        AuthType::Ntlm => json!({
            "type": "ntlm",
            "ntlm": [
                setting("username", &req.ntlm_user),
                setting("password", &req.ntlm_pass),
                setting("domain", &req.ntlm_domain),
            ],
        }),
        AuthType::AwsSigV4 => json!({
            "type": "awsv4",
            "awsv4": [
                setting("accessKey", &req.aws_sigv4.access_key),
                setting("secretKey", &req.aws_sigv4.secret_key),
                setting("sessionToken", &req.aws_sigv4.session_token),
                setting("region", &req.aws_sigv4.region),
                setting("service", &req.aws_sigv4.service),
                { "key": "addAuthDataToQuery", "value": false, "type": "boolean" },
            ],
        }),
        AuthType::ApiKey => json!({
            "type": "apikey",
            "apikey": [
                setting("key", &req.api_key_name),
                setting("value", &req.api_key_value),
                setting("in", req.api_key_location.as_str()),
            ],
        }),
        // The JWT Rustman signs: HS256, `sub` as the only claim it is given,
        // sent as a bearer token.
        AuthType::JwtUser => json!({
            "type": "jwt",
            "jwt": [
                setting("algorithm", "HS256"),
                setting("secret", &req.jwt_secret),
                { "key": "isSecretBase64Encoded", "value": false, "type": "boolean" },
                setting("payload", &json!({ "sub": req.jwt_subject }).to_string()),
                setting("addTokenTo", "header"),
                setting("headerPrefix", "Bearer"),
            ],
        }),
    }
}

#[cfg(test)]
mod import_export_tests {
    use super::*;
    use rustman_testkit::{blank_request, form_fields, request_variants, sample_collection};

    /// Round trips compare every field, credentials included.
    const WITH_SECRETS: ExportOptions = ExportOptions {
        include_secrets: true,
    };

    #[test]
    fn row_metadata_follows_ids_after_edits() {
        let input = json!({"info":{"name":"Rows","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},"item":[{"name":"r","request":{
            "method":"POST", "header":[
                {"key":"dup","value":"same","x-id":"first"},
                {"key":"gone","value":"x","x-id":"deleted"},
                {"key":"dup","value":"same","x-id":"second"}],
            "url":{"raw":"https://example.test", "query":[{"key":"a","value":"1","x-id":"qa"},{"key":"b","value":"2","x-id":"qb"}]},
            "body":{"mode":"formdata","formdata":[
                {"key":"one","value":"1","x-id":"one"},
                {"key":"gone","value":"x","x-id":"deleted"},
                {"key":"files","type":"file","src":["first.txt","second.txt"],"x-id":"files"}]}
        }}]});
        let mut collection = import_one(&input.to_string());
        let req = &mut collection.requests[0];
        req.headers.remove(1);
        req.headers.reverse();
        req.headers.insert(1, key_value("new", "v", false));
        req.params.reverse();
        req.params[0].value = "edited".into();
        req.form_data_fields.remove(1);
        req.form_data_fields.reverse();
        req.form_data_fields[1].value = "edited".into();
        // A save/load must keep the sidecar as well as the row IDs.
        collection = serde_json::from_str(&serde_json::to_string(&collection).unwrap()).unwrap();
        collection.requests[0].headers[0].value = "edited".into();
        let output: Value = serde_json::from_str(&export(&collection, WITH_SECRETS)).unwrap();
        let request = &output["item"][0]["request"];
        assert_eq!(request["header"][0]["x-id"], "second");
        assert!(request["header"][1].get("x-id").is_none());
        assert_eq!(request["header"][2]["x-id"], "first");
        assert_eq!(request["url"]["query"][0]["x-id"], "qb");
        assert_eq!(request["url"]["query"][1]["x-id"], "qa");
        assert_eq!(request["body"]["formdata"][0]["x-id"], "files");
        assert_eq!(
            request["body"]["formdata"][0]["src"],
            json!(["first.txt", "second.txt"])
        );
        assert_eq!(request["body"]["formdata"][1]["x-id"], "one");
        let reimported = import_one(&output.to_string());
        let again: Value = serde_json::from_str(&export(&reimported, WITH_SECRETS)).unwrap();
        assert_eq!(
            again["item"][0]["request"]["body"]["formdata"][0]["src"],
            json!(["first.txt", "second.txt"])
        );
        collection.requests[0].form_data_fields[0].file_name = Some("replacement.txt".into());
        let changed: Value = serde_json::from_str(&export(&collection, WITH_SECRETS)).unwrap();
        assert_eq!(
            changed["item"][0]["request"]["body"]["formdata"][0]["src"],
            "replacement.txt"
        );
        let stripped: Value =
            serde_json::from_str(&export(&collection, ExportOptions::default())).unwrap();
        assert!(
            stripped["item"][0]["request"]["header"][0]
                .get("x-id")
                .is_none()
        );
    }

    #[test]
    fn old_metadata_fallback_matches_content_not_position() {
        let input = json!({"info":{"name":"Old","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},"item":[{"name":"r","request":{"method":"GET","url":"https://example.test","header":[{"key":"a","value":"1","x-id":"a"},{"key":"b","value":"2","x-id":"b"}]}}]});
        let mut collection = import_one(&input.to_string());
        let req = &mut collection.requests[0];
        req.postman.as_mut().unwrap().rows = None;
        req.headers.reverse();
        req.headers.insert(0, key_value("new", "3", false));
        let output: Value = serde_json::from_str(&export(&collection, WITH_SECRETS)).unwrap();
        let rows = &output["item"][0]["request"]["header"];
        assert!(rows[0].get("x-id").is_none());
        assert_eq!(rows[1]["x-id"], "b");
        assert_eq!(rows[2]["x-id"], "a");
    }

    #[test]
    fn identical_duplicate_rows_follow_ids_when_reordered() {
        let input = json!({"info":{"name":"Duplicates","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},"item":[{"name":"r","request":{"method":"GET","url":"https://example.test","header":[{"key":"same","value":"v","x-id":"first"},{"key":"same","value":"v","x-id":"second"}]}}]});
        let mut collection = import_one(&input.to_string());
        collection.requests[0].headers.reverse();
        let output: Value = serde_json::from_str(&export(&collection, WITH_SECRETS)).unwrap();
        let rows = &output["item"][0]["request"]["header"];
        assert_eq!(rows[0]["x-id"], "second");
        assert_eq!(rows[1]["x-id"], "first");
    }

    fn fixture(name: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    fn import_one(text: &str) -> ImportedCollection {
        let mut collections = import(text).expect("imports").collections;
        assert_eq!(collections.len(), 1);
        collections.remove(0)
    }

    fn storefront() -> ImportedCollection {
        import_one(&fixture("postman-v2.1-storefront.json"))
    }

    fn group<'a>(groups: &'a [ImportedGroup], name: &str) -> &'a ImportedGroup {
        groups
            .iter()
            .find(|g| g.name == name)
            .unwrap_or_else(|| panic!("no folder {name}"))
    }

    fn request<'a>(ic: &'a ImportedCollection, name: &str) -> &'a SavedRequest {
        ic.all_requests()
            .into_iter()
            .find(|r| r.name == name)
            .unwrap_or_else(|| panic!("no request {name}"))
    }

    fn names(requests: &[SavedRequest]) -> Vec<(&str, i64)> {
        requests
            .iter()
            .map(|r| (r.name.as_str(), r.sort_order))
            .collect()
    }

    fn kvs(rows: &[KeyValue]) -> Vec<(&str, &str, bool)> {
        rows.iter()
            .map(|r| (r.key.as_str(), r.value.as_str(), r.enabled))
            .collect()
    }

    /// The URL and params a tab shows once it opens `r`. The import moves a
    /// query into the params table, so this is how two requests compare.
    fn as_opened(r: &SavedRequest) -> (String, Vec<(String, String, bool)>) {
        let (url, params) = reconcile_url_params(&r.url, &r.params);
        let params = params
            .into_iter()
            .map(|p| (p.key, p.value, p.enabled))
            .collect();
        (url, params)
    }

    fn form_rows(r: &SavedRequest) -> Vec<(String, String, FormFieldType, bool)> {
        r.form_data_fields
            .iter()
            .map(|f| {
                (
                    f.key.clone(),
                    f.value.clone(),
                    f.field_type.clone(),
                    f.enabled,
                )
            })
            .collect()
    }

    /// A collection holding only `req`.
    fn collection_of(req: SavedRequest) -> ImportedCollection {
        ImportedCollection {
            collection: sample_collection().collection,
            requests: vec![req],
            groups: Vec::new(),
        }
    }

    /// `req` exported alone and imported back.
    fn round_trip(req: SavedRequest) -> SavedRequest {
        import_one(&export(&collection_of(req), WITH_SECRETS))
            .requests
            .remove(0)
    }

    // ── v2.1 ──────────────────────────────────────────────────────────────

    #[test]
    fn v2_1_folders_become_nested_groups_in_file_order() {
        let ic = storefront();
        assert_eq!(ic.collection.name, "Storefront API");

        let top: Vec<(&str, i64)> = ic
            .groups
            .iter()
            .map(|g| (g.name.as_str(), g.sort_order))
            .collect();
        assert_eq!(top, [("Auth", 0), ("Catalog", 1)]);
        // Folders and requests share one ordering sequence per parent.
        assert_eq!(
            names(&ic.requests),
            [("Update cart note", 2), ("Delete cart", 3)]
        );

        let auth = group(&ic.groups, "Auth");
        assert_eq!(auth.parent_id, ic.collection.id);
        assert!(auth.parent_is_collection);
        assert_eq!(names(&auth.requests), [("Login", 0), ("Refresh token", 1)]);

        let catalog = group(&ic.groups, "Catalog");
        assert_eq!(names(&catalog.requests), [("Health", 1)]);
        let products = group(&catalog.groups, "Products");
        assert_eq!(products.parent_id, catalog.id);
        assert!(!products.parent_is_collection);
        assert_eq!(products.sort_order, 0);
        assert_eq!(
            names(&products.requests),
            [
                ("List products", 0),
                ("Upload product image", 1),
                ("Search (GraphQL)", 2)
            ]
        );

        assert_eq!(ic.all_requests().len(), 8);
        assert!(
            ic.all_requests()
                .iter()
                .all(|r| r.collection_id == ic.collection.id)
        );
        let mut ids: Vec<&str> = ic.all_groups().iter().map(|g| g.id.as_str()).collect();
        ids.push(&ic.collection.id);
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 4, "collection and group ids are distinct");
    }

    #[test]
    fn v2_1_methods_urls_query_params_and_headers() {
        let ic = storefront();

        let list = request(&ic, "List products");
        assert_eq!(list.method, HttpMethod::Get);
        // The query moves into `params`, so it isn't sent twice.
        assert_eq!(list.url, "{{base_url}}/products");
        assert_eq!(
            kvs(&list.params),
            [
                ("page", "2", true),
                ("limit", "20", true),
                ("sort", "price", false)
            ]
        );
        assert_eq!(
            kvs(&list.headers),
            [
                ("Accept", "application/json", true),
                ("X-Debug", "1", false)
            ]
        );

        assert_eq!(
            request(&ic, "Health").url,
            "{{base_url}}/health",
            "string URL"
        );
        assert!(request(&ic, "Health").params.is_empty());
        assert_eq!(request(&ic, "Delete cart").method, HttpMethod::Delete);
        assert_eq!(request(&ic, "Update cart note").method, HttpMethod::Put);
        assert_eq!(
            request(&ic, "Upload product image").url,
            "{{base_url}}/products/42/images",
            "a path variable takes its value"
        );
    }

    #[test]
    fn collection_variables_stay_in_collection_scope() {
        let outcome = import(&fixture("postman-v2.1-storefront.json")).unwrap();
        assert!(outcome.environments.is_empty());
        let variables = rustman_core::variables::Variables::from_postman(
            outcome.collections[0].collection.postman.as_deref(),
        );
        let mut vars: Vec<_> = variables.iter().collect();
        vars.sort_unstable_by_key(|(name, _, _)| *name);
        assert_eq!(
            vars,
            [
                ("base_url", "https://api.example.com/v1", false),
                ("token", "", false)
            ]
        );

        let outcome = import(
            r#"{"info": {"name": "c"}, "item": [], "variable": [
                {"key": "n", "value": 3}, {"key": "token", "value": "hidden", "type": "secret"},
                {"key": "off", "value": "x", "disabled": true},
                {"value": "keyless"}, "junk"]}"#,
        )
        .unwrap();
        assert!(outcome.environments.is_empty());
        let variables = rustman_core::variables::Variables::from_postman(
            outcome.collections[0].collection.postman.as_deref(),
        );
        let values: Vec<_> = variables.iter().collect();
        assert_eq!(values, [("n", "3", false), ("token", "hidden", true)]);

        let exported = export(
            &outcome.collections[0],
            ExportOptions {
                include_secrets: true,
            },
        );
        let round_trip: Value = serde_json::from_str(&exported).unwrap();
        assert_eq!(round_trip["variable"][0]["key"], "n");
        assert_eq!(round_trip["variable"][1]["type"], "secret");
        assert_eq!(round_trip["variable"][2]["disabled"], true);

        let outcome = import(r#"{"info": {"name": "c"}, "item": [], "variable": {}}"#).unwrap();
        assert!(outcome.environments.is_empty());
    }

    #[test]
    fn path_variables_take_their_values_or_become_placeholders() {
        let ic = import_one(
            r#"{"info": {"name": "c"}, "item": [{"name": "r", "request": {"method": "GET",
                "url": {"raw": "http://localhost:3000/users/:id/posts/:post/:other?q=1",
                        "query": [{"key": "q", "value": "1"}],
                        "variable": [{"key": "id", "value": "7"}, {"key": "post"}]}}}]}"#,
        );
        assert_eq!(
            ic.requests[0].url,
            "http://localhost:3000/users/7/posts/{{post}}/:other"
        );
    }

    #[test]
    fn v2_1_body_modes() {
        let ic = storefront();

        let login = request(&ic, "Login");
        assert_eq!(login.body_type, BodyType::Json);
        assert_eq!(
            login.body,
            "{\n  \"email\": \"{{email}}\",\n  \"password\": \"{{password}}\"\n}"
        );

        let upload = request(&ic, "Upload product image");
        assert_eq!(upload.body_type, BodyType::FormData);
        let fields: Vec<(&str, &str, &FormFieldType, bool)> = upload
            .form_data_fields
            .iter()
            .map(|f| (f.key.as_str(), f.value.as_str(), &f.field_type, f.enabled))
            .collect();
        assert_eq!(
            fields,
            [
                ("caption", "Front view", &FormFieldType::Text, true),
                ("image", "", &FormFieldType::File, true),
                ("draft", "true", &FormFieldType::Text, false),
            ]
        );
        assert!(
            upload
                .form_data_fields
                .iter()
                .all(|f| f.file_data.is_none())
        );

        let search = request(&ic, "Search (GraphQL)");
        assert_eq!(search.body_type, BodyType::GraphQL);
        assert_eq!(
            search.body,
            "query Search($q: String!) {\n  search(q: $q) { id name }\n}"
        );
        assert_eq!(search.graphql_variables, "{\n  \"q\": \"lamp\"\n}");

        let delete = request(&ic, "Delete cart");
        assert_eq!(
            (delete.body_type.clone(), delete.body.as_str()),
            (BodyType::None, "")
        );
    }

    #[test]
    fn v2_1_variable_placeholders_survive_verbatim() {
        let ic = storefront();
        for r in ic.all_requests() {
            assert!(r.url.starts_with("{{base_url}}/"), "{}: {}", r.name, r.url);
        }
        assert!(request(&ic, "Login").body.contains("{{password}}"));
    }

    #[test]
    fn graphql_variables_given_as_an_object_become_editor_text() {
        let text = r#"{
            "info": {"name": "G", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
            "item": [{
                "name": "Q",
                "request": {
                    "method": "POST",
                    "url": "https://example.invalid/graphql",
                    "body": {"mode": "graphql", "graphql": {"query": "{ me }", "variables": {"id": 7}}}
                }
            }]
        }"#;
        let ic = import_one(text);
        assert_eq!(ic.requests[0].graphql_variables, "{\n  \"id\": 7\n}");
    }

    #[test]
    fn standard_postman_binary_file_bodies_keep_the_selected_path() {
        let text = r#"{
            "info": {"name": "Binary", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
            "item": [{
                "name": "Upload",
                "request": {
                    "method": "PUT",
                    "url": "https://example.invalid/binary",
                    "body": {
                        "mode": "file",
                        "file": {"src": ["fixtures/front.bin", "fixtures/back.bin"]}
                    }
                }
            }]
        }"#;
        let outcome = import(text).unwrap();
        let request = outcome.collections[0].all_requests()[0];
        assert_eq!(request.body_type, BodyType::Binary);
        assert_eq!(request.body, "fixtures/front.bin");
        let report = outcome.postman_report.unwrap();
        assert_eq!(report.files_to_attach, 1);
        assert!(
            outcome
                .warnings
                .iter()
                .any(|warning| warning.contains("local file selected"))
        );
    }

    #[test]
    fn edited_fields_keep_postman_sibling_and_row_extensions() {
        let text = r#"{
            "info": {"name": "Extensions", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
            "item": [{
                "name": "Keep extras",
                "request": {
                    "method": "POST",
                    "x-request-meta": {"owner": "api"},
                    "header": [{
                        "key": "X-Value",
                        "value": "old",
                        "x-row-meta": {"header": true}
                    }],
                    "url": {
                        "raw": "https://example.invalid/old?a=1",
                        "query": [{
                            "key": "a",
                            "value": "1",
                            "disabled": false,
                            "x-row-meta": {"query": true}
                        }],
                        "variable": [{"key": "id", "value": "7"}],
                        "x-url-meta": {"url": true}
                    },
                    "body": {
                        "mode": "urlencoded",
                        "urlencoded": [{
                            "key": "field",
                            "value": "old",
                            "disabled": false,
                            "x-row-meta": {"body": true}
                        }],
                        "x-body-meta": {"body": true}
                    }
                }
            }]
        }"#;
        let mut outcome = import(text).unwrap();
        let req = &mut outcome.collections[0].requests[0];
        req.url = "https://example.invalid/changed".into();
        req.params[0].value = "2".into();
        req.headers[0].value = "new".into();
        req.form_data_fields[0].value = "new".into();

        let output: Value =
            serde_json::from_str(&export(&outcome.collections[0], WITH_SECRETS)).unwrap();
        let request = &output["item"][0]["request"];
        assert_eq!(request["x-request-meta"]["owner"], "api");
        assert_eq!(request["url"]["x-url-meta"]["url"], true);
        assert_eq!(request["url"]["variable"][0]["key"], "id");
        assert_eq!(request["url"]["query"][0]["x-row-meta"]["query"], true);
        assert_eq!(request["header"][0]["x-row-meta"]["header"], true);
        assert_eq!(request["body"]["x-body-meta"]["body"], true);
        assert_eq!(request["body"]["urlencoded"][0]["x-row-meta"]["body"], true);
        assert_eq!(request["url"]["query"][0]["value"], "2");
        assert_eq!(request["header"][0]["value"], "new");
        assert_eq!(request["body"]["urlencoded"][0]["value"], "new");
    }

    // ── v2.0 ──────────────────────────────────────────────────────────────

    #[test]
    fn v2_0_collection_imports() {
        let ic = import_one(&fixture("postman-v2.0-users.json"));
        assert_eq!(ic.collection.name, "Legacy Users API");

        let users = group(&ic.groups, "Users");
        assert_eq!(users.sort_order, 0);
        assert_eq!(
            names(&users.requests),
            [("Get user", 0), ("Create user", 1)]
        );
        assert_eq!(
            names(&ic.requests),
            [("Search users", 1), ("Upload avatar", 2)]
        );

        let get = request(&ic, "Get user");
        assert_eq!(get.method, HttpMethod::Get);
        assert_eq!(get.url, "https://api.example.com/users/1");
        assert_eq!(kvs(&get.headers), [("Accept", "application/json", true)]);
        assert_eq!(
            get.body_type,
            BodyType::None,
            "an empty body object is no body"
        );

        let create = request(&ic, "Create user");
        assert_eq!(create.method, HttpMethod::Post);
        assert_eq!(
            (create.body_type.clone(), create.body.as_str()),
            (BodyType::Json, "{\"name\": \"Ada\"}")
        );

        let search = request(&ic, "Search users");
        assert_eq!(search.url, "https://api.example.com/users");
        assert_eq!(
            kvs(&search.params),
            [("q", "ada", true), ("active", "true", true)]
        );

        let upload = request(&ic, "Upload avatar");
        assert_eq!(upload.body_type, BodyType::FormData);
        let types: Vec<(&str, &FormFieldType, bool)> = upload
            .form_data_fields
            .iter()
            .map(|f| (f.key.as_str(), &f.field_type, f.enabled))
            .collect();
        assert_eq!(
            types,
            [
                ("avatar", &FormFieldType::File, true),
                ("note", &FormFieldType::Text, true)
            ]
        );
    }

    // ── Export → import ───────────────────────────────────────────────────

    #[test]
    fn export_then_import_keeps_the_tree_and_each_request() {
        let original = sample_collection();
        let back = import_one(&export(&original, WITH_SECRETS));

        assert_eq!(back.collection.name, original.collection.name);
        let tree = |ic: &ImportedCollection| -> Vec<(String, Vec<String>)> {
            ic.all_groups()
                .iter()
                .map(|g| {
                    let mut children: Vec<String> =
                        g.groups.iter().map(|c| c.name.clone()).collect();
                    children.extend(g.requests.iter().map(|r| r.name.clone()));
                    (g.name.clone(), children)
                })
                .collect()
        };
        assert_eq!(tree(&back), tree(&original));
        assert_eq!(back.requests.len(), original.requests.len());

        for want in original.all_requests() {
            let got = request(&back, &want.name);
            assert_eq!(got.method, want.method, "{}", want.name);
            assert_eq!(as_opened(got), as_opened(want), "{}", want.name);
            assert_eq!(kvs(&got.headers), kvs(&want.headers), "{}", want.name);
            assert_eq!(got.body, want.body, "{}", want.name);
            assert_eq!(
                got.graphql_variables, want.graphql_variables,
                "{}",
                want.name
            );
            assert_eq!(got.body_type, want.body_type, "{}", want.name);
            // Only the active body is exported, so form fields only travel
            // with form-data requests.
            if want.body_type == BodyType::FormData {
                assert_eq!(form_rows(got), form_rows(want), "{}", want.name);
            }
        }
    }

    // ── Malformed input ───────────────────────────────────────────────────

    fn import_error(text: &str) -> String {
        match import(text) {
            Ok(_) => panic!("expected an error for {text:?}"),
            Err(e) => {
                assert!(e.starts_with("Invalid Postman JSON: "), "{e}");
                e
            }
        }
    }

    #[test]
    fn malformed_files_are_rejected_with_a_useful_error() {
        let e = import_error("");
        assert!(e.contains("EOF"), "{e}");

        let e = import_error("hello");
        assert!(e.contains("expected value at line 1 column 1"), "{e}");

        let full = fixture("postman-v2.1-storefront.json");
        let e = import_error(&full[..full.len() / 2]);
        assert!(e.contains("EOF while parsing"), "{e}");

        let e = import_error(r#"{"item": []}"#);
        assert!(e.contains("missing field `info`"), "{e}");

        // A Postman v1 collection is a different format altogether.
        let e = import_error(
            r#"{"id": "x", "name": "Old", "order": [], "folders": [], "requests": []}"#,
        );
        assert!(e.contains("missing field `info`"), "{e}");

        let e = import_error(r#"{"info": {"schema": "x"}, "item": []}"#);
        assert!(e.contains("missing field `name`"), "{e}");

        let e = import_error(r#"{"info": {"name": "x"}, "item": 5}"#);
        assert!(e.contains("invalid type: integer `5`"), "{e}");

        let e = import_error(
            r#"{"info": {"name": "x"}, "item": [{"name": "neither folder nor request"}]}"#,
        );
        assert!(
            e.contains(
                "item \"neither folder nor request\" is neither a request nor a folder: \
                 it has no \"request\" or \"item\""
            ),
            "{e}"
        );
        assert!(e.contains("line 1 column"), "points at the item: {e}");

        let e = import_error(
            r#"{"info": {"name": "x"}, "item": [{"name": "Bad headers", "request": {"header": 5}}]}"#,
        );
        assert!(
            e.contains(
                "request \"Bad headers\" is invalid: an array of header rows or raw header text"
            ),
            "{e}"
        );
        assert!(e.contains("line 1 column"), "points at the item: {e}");

        let e = import_error(
            r#"{"info": {"name": "x"}, "item": [{"name": "Admin", "item": [], "auth": {"basic": []}}]}"#,
        );
        assert!(
            e.contains("folder \"Admin\" has invalid auth: missing field `type`"),
            "{e}"
        );

        let e = import_error(r#"{"info": {"name": "x"}, "item": [5]}"#);
        assert!(
            e.contains("expected a Postman item (a request or a folder)"),
            "{e}"
        );

        // A Rustman export is not mistaken for a Postman collection.
        let ic = sample_collection();
        let native = crate::import::native_export(&ic, ExportOptions::default());
        import_error(&native);
    }

    // ── Regression guards ─────────────────────────────────────────────────

    #[test]
    fn requests_inside_folders_carry_their_folder_group_id() {
        // The app rebuilds the tree from `group_id` and `parent_id` once the
        // import is saved, so those must match the nesting.
        let ic = storefront();
        assert!(ic.requests.iter().all(|r| r.group_id.is_none()));
        for g in &ic.groups {
            assert_eq!(
                (g.parent_id.as_str(), g.parent_is_collection),
                (ic.collection.id.as_str(), true),
                "{}",
                g.name
            );
        }
        for g in ic.all_groups() {
            for r in &g.requests {
                assert_eq!(
                    r.group_id.as_deref(),
                    Some(g.id.as_str()),
                    "{} in {}",
                    r.name,
                    g.name
                );
            }
            for child in &g.groups {
                assert_eq!(
                    (child.parent_id.as_str(), child.parent_is_collection),
                    (g.id.as_str(), false),
                    "{} in {}",
                    child.name,
                    g.name
                );
            }
        }
    }

    #[test]
    fn request_auth_is_imported() {
        let ic = storefront();
        let bearer = request(&ic, "Update cart note");
        assert_eq!(
            (bearer.auth_type.clone(), bearer.bearer_token.as_str()),
            (AuthType::Bearer, "{{token}}")
        );
        let basic = request(&ic, "Refresh token");
        assert_eq!(basic.auth_type, AuthType::Basic);
        assert_eq!(
            (basic.basic_user.as_str(), basic.basic_pass.as_str()),
            ("storefront-web", "client-secret")
        );
        let api_key = request(&ic, "Upload product image");
        assert_eq!(api_key.auth_type, AuthType::ApiKey);
        assert_eq!(
            (
                api_key.api_key_name.as_str(),
                api_key.api_key_value.as_str()
            ),
            ("X-Api-Key", "{{api_key}}")
        );
        assert_eq!(api_key.api_key_location, ApiKeyLocation::Header);

        let original = sample_collection();
        let back = import_one(&export(&original, WITH_SECRETS));
        for want in original.all_requests() {
            assert_eq!(
                request(&back, &want.name).auth_type,
                want.auth_type,
                "{}",
                want.name
            );
        }
    }

    #[test]
    fn raw_text_body_keeps_its_type() {
        assert_eq!(
            request(&storefront(), "Update cart note").body_type,
            BodyType::Text
        );

        let original = sample_collection();
        let text = original
            .requests
            .iter()
            .find(|r| r.body_type == BodyType::Text)
            .unwrap();
        let back = import_one(&export(&original, WITH_SECRETS));
        assert_eq!(request(&back, &text.name).body_type, BodyType::Text);
    }

    #[test]
    fn export_keeps_disabled_params_and_form_fields() {
        let original = sample_collection();
        let by_id = |id: &str| -> SavedRequest {
            original
                .all_requests()
                .into_iter()
                .find(|r| r.id == id)
                .unwrap()
                .clone()
        };
        let back = import_one(&export(&original, WITH_SECRETS));

        let upload = by_id("req-patch");
        let enabled = |r: &SavedRequest| -> Vec<(String, bool)> {
            r.form_data_fields
                .iter()
                .map(|f| (f.key.clone(), f.enabled))
                .collect()
        };
        assert_eq!(
            enabled(request(&back, &upload.name)),
            enabled(&upload),
            "a disabled field must not be sent after a round trip"
        );

        let full = by_id("req-full");
        let got = request(&back, &full.name);
        assert!(
            got.params.iter().any(|p| p.key == "draft" && !p.enabled),
            "disabled param lost: {:?}",
            kvs(&got.params)
        );
    }

    #[test]
    fn request_given_as_a_url_string_imports() {
        let text = r#"{
            "info": {"name": "Short form", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
            "item": [{"name": "Ping", "request": "https://example.invalid/ping"}]
        }"#;
        let ic = import_one(text);
        assert_eq!(ic.requests[0].method, HttpMethod::Get);
        assert_eq!(ic.requests[0].url, "https://example.invalid/ping");
    }

    // ── Auth ──────────────────────────────────────────────────────────────

    /// A request's auth type and the settings that type sends.
    fn active_auth(r: &SavedRequest) -> (AuthType, Vec<&str>) {
        let settings = match r.auth_type {
            AuthType::None | AuthType::OAuth2 => vec![],
            AuthType::OAuth1 => vec![
                r.oauth1.consumer_key.as_str(),
                r.oauth1.consumer_secret.as_str(),
                r.oauth1.token.as_str(),
                r.oauth1.token_secret.as_str(),
            ],
            AuthType::Bearer => vec![r.bearer_token.as_str()],
            AuthType::Basic => vec![r.basic_user.as_str(), r.basic_pass.as_str()],
            AuthType::Digest => vec![r.digest_user.as_str(), r.digest_pass.as_str()],
            AuthType::Ntlm => vec![
                r.ntlm_user.as_str(),
                r.ntlm_pass.as_str(),
                r.ntlm_domain.as_str(),
            ],
            AuthType::AwsSigV4 => vec![
                r.aws_sigv4.access_key.as_str(),
                r.aws_sigv4.secret_key.as_str(),
                r.aws_sigv4.session_token.as_str(),
                r.aws_sigv4.region.as_str(),
                r.aws_sigv4.service.as_str(),
            ],
            AuthType::ApiKey => vec![
                r.api_key_name.as_str(),
                r.api_key_value.as_str(),
                r.api_key_location.as_str(),
            ],
            AuthType::JwtUser => vec![
                r.jwt_secret.as_str(),
                r.jwt_subject.as_str(),
                r.jwt_algo.as_str(),
            ],
            AuthType::Cookie => vec![r.cookie_string.as_str()],
        };
        (r.auth_type.clone(), settings)
    }

    #[test]
    fn every_auth_postman_can_hold_survives_export_and_import() {
        let mut covered = Vec::new();
        for want in request_variants() {
            if want.auth_type == AuthType::Cookie {
                continue; // Postman has no cookie auth: see the next test.
            }
            let got = round_trip(want.clone());
            assert_eq!(active_auth(&got), active_auth(&want), "{}", want.name);
            covered.push(active_auth(&want).0);
        }
        for auth in [
            AuthType::None,
            AuthType::Bearer,
            AuthType::Basic,
            AuthType::ApiKey,
            AuthType::JwtUser,
        ] {
            assert!(covered.contains(&auth), "{auth:?} not exercised");
        }
        let locations: Vec<ApiKeyLocation> = request_variants()
            .into_iter()
            .filter(|r| r.auth_type == AuthType::ApiKey)
            .map(|r| r.api_key_location)
            .collect();
        assert!(locations.contains(&ApiKeyLocation::Header));
        assert!(locations.contains(&ApiKeyLocation::Query));
    }

    #[test]
    fn oauth1_credentials_round_trip_and_unsupported_flows_stay_noauth() {
        let mut want = blank_request("req-oauth1", "Signed OAuth call");
        want.url = "https://api.example.invalid/oauth".into();
        want.auth_type = AuthType::OAuth1;
        want.oauth1.consumer_key = "{{consumer_key}}".to_owned();
        want.oauth1.consumer_secret = "consumer-secret".to_owned();
        want.oauth1.token = "{{token}}".to_owned();
        want.oauth1.token_secret = "token-secret".to_owned();
        let got = round_trip(want.clone());
        assert_eq!(active_auth(&got), active_auth(&want));

        let unsupported = r#"{
            "info": {
                "name": "OAuth 1 scripts",
                "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
            },
            "item": [{
                "name": "Unsupported",
                "request": {
                    "url": "https://example.invalid/oauth",
                    "auth": {
                        "type": "oauth1",
                        "oauth1": [
                            {"key": "consumerKey", "value": "key"},
                            {"key": "consumerSecret", "value": "secret"},
                            {"key": "signatureMethod", "value": "HMAC-SHA256"}
                        ]
                    }
                }
            }]
        }"#;
        assert_eq!(
            import_one(unsupported).requests[0].auth_type,
            AuthType::None
        );
    }

    #[test]
    fn aws_sigv4_round_trips_and_query_presigning_stays_noauth() {
        let mut want = blank_request("req-aws", "Signed AWS call");
        want.url = "https://execute-api.us-east-1.amazonaws.com/prod".into();
        want.auth_type = AuthType::AwsSigV4;
        want.aws_sigv4 = AwsSigV4 {
            access_key: "{{access_key}}".into(),
            secret_key: "secret".into(),
            session_token: "session".into(),
            region: "us-east-1".into(),
            service: "execute-api".into(),
        };
        let got = round_trip(want.clone());
        assert_eq!(active_auth(&got), active_auth(&want));

        let unsupported = r#"{
            "info": {
                "name": "Presigned AWS",
                "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
            },
            "item": [{
                "name": "Query signature",
                "request": {
                    "url": "https://example.invalid/object",
                    "auth": {
                        "type": "awsv4",
                        "awsv4": [
                            {"key": "accessKey", "value": "key"},
                            {"key": "secretKey", "value": "secret"},
                            {"key": "addAuthDataToQuery", "value": "true"}
                        ]
                    }
                }
            }]
        }"#;
        assert_eq!(
            import_one(unsupported).requests[0].auth_type,
            AuthType::None
        );
    }

    #[test]
    fn cookie_auth_is_exported_as_the_cookie_header_it_sends() {
        let want = request_variants()
            .into_iter()
            .find(|r| r.auth_type == AuthType::Cookie)
            .unwrap();
        let got = round_trip(want.clone());
        assert_eq!(got.auth_type, AuthType::None);
        assert_eq!(kvs(&got.headers), [("Cookie", "sid=xyz", true)]);
    }

    #[test]
    fn auth_is_inherited_from_the_collection_and_folders() {
        let ic = storefront();
        let delete = request(&ic, "Delete cart");
        assert_eq!(
            (delete.auth_type.clone(), delete.bearer_token.as_str()),
            (AuthType::Bearer, "{{token}}"),
            "no auth of its own: the collection's applies"
        );
        assert_eq!(request(&ic, "Health").auth_type, AuthType::Bearer);
        assert_eq!(
            request(&ic, "Login").auth_type,
            AuthType::None,
            "noauth overrides the collection"
        );

        let text = r#"{
            "info": {"name": "Inheritance"},
            "auth": {"type": "bearer", "bearer": [{"key": "token", "value": "root-token"}]},
            "item": [
                {
                    "name": "Admin",
                    "auth": {"type": "basic", "basic": [
                        {"key": "username", "value": "admin"},
                        {"key": "password", "value": "pw"}
                    ]},
                    "item": [
                        {"name": "Silent", "request": {"url": "https://example.invalid/a"}},
                        {"name": "Explicit", "request": {"url": "https://example.invalid/b", "auth": {"type": "inherit"}}},
                        {"name": "Public", "auth": {"type": "noauth"}, "item": [
                            {"name": "Open", "request": "https://example.invalid/c"}
                        ]}
                    ]
                },
                {"name": "Root", "request": {"url": "https://example.invalid/d", "auth": null}}
            ]
        }"#;
        let ic = import_one(text);
        for name in ["Silent", "Explicit"] {
            assert_eq!(
                active_auth(request(&ic, name)),
                (AuthType::Basic, vec!["admin", "pw"]),
                "{name}"
            );
        }
        assert_eq!(request(&ic, "Open").auth_type, AuthType::None);
        assert_eq!(
            active_auth(request(&ic, "Root")),
            (AuthType::Bearer, vec!["root-token"])
        );
    }

    #[test]
    fn v2_0_auth_settings_given_as_an_object_import() {
        let ic = import_one(&fixture("postman-v2.0-users.json"));
        assert_eq!(
            active_auth(request(&ic, "Create user")),
            (AuthType::Basic, vec!["admin", "hunter2"])
        );
        assert_eq!(request(&ic, "Get user").auth_type, AuthType::None);
    }

    #[test]
    fn a_postman_jwt_rustman_can_sign_imports_as_jwt_auth() {
        let text = r#"{
            "info": {"name": "JWT"},
            "item": [{"name": "Me", "request": {"url": "https://example.invalid/me", "auth": {
                "type": "jwt",
                "jwt": [
                    {"key": "secret", "value": "{{jwt_secret}}"},
                    {"key": "payload", "value": "{\"sub\": \"ada\", \"iat\": 1}"},
                    {"key": "algorithm", "value": "HS256"},
                    {"key": "isSecretBase64Encoded", "value": false},
                    {"key": "addTokenTo", "value": "header"},
                    {"key": "headerPrefix", "value": "Bearer"},
                    {"key": "queryParamKey", "value": "token"},
                    {"key": "header", "value": "{}"}
                ]
            }}}]
        }"#;
        assert_eq!(
            active_auth(&import_one(text).requests[0]),
            (AuthType::JwtUser, vec!["{{jwt_secret}}", "ada", "HS256"])
        );
    }

    #[test]
    fn auth_rustman_cannot_send_imports_as_none_with_a_warning() {
        let text = r#"{
            "info": {"name": "Odd auth"},
            "item": [
                {"name": "OAuth", "request": {"url": "https://example.invalid", "auth": {
                    "type": "oauth2", "oauth2": [{"key": "accessToken", "value": "t"}]
                }}},
                {"name": "Signed", "auth": {"type": "awsv4"}, "item": [
                    {"name": "Inside", "request": "https://example.invalid/s3"}
                ]},
                {"name": "RS256", "request": {"url": "https://example.invalid", "auth": {
                    "type": "jwt", "jwt": [{"key": "algorithm", "value": "RS256"}]
                }}},
                {"name": "Claims", "request": {"url": "https://example.invalid", "auth": {
                    "type": "jwt", "jwt": [{"key": "payload", "value": "{\"sub\": \"a\", \"role\": \"admin\"}"}]
                }}}
            ]
        }"#;
        let (ic, warnings) = convert(serde_json::from_str(text).unwrap()).unwrap();
        assert_eq!(ic.all_requests().len(), 4);
        assert!(
            ic.all_requests()
                .iter()
                .all(|r| r.auth_type == AuthType::None)
        );
        let dropped = |item: &str, kind: &str| {
            format!(
                "\"{item}\" uses {kind} auth, which Rustman can't send, so it was imported without auth"
            )
        };
        assert_eq!(
            warnings,
            [
                dropped("OAuth", "oauth2"),
                dropped("Signed", "awsv4"),
                dropped("RS256", "jwt"),
                dropped("Claims", "jwt"),
            ]
        );
    }

    // ── Bodies ────────────────────────────────────────────────────────────

    #[test]
    fn raw_body_type_follows_the_language_then_the_text() {
        assert_eq!(raw_body_type(Some("json"), "{{payload}}"), BodyType::Json);
        assert_eq!(raw_body_type(Some("xml"), "{{payload}}"), BodyType::Xml);
        assert_eq!(
            raw_body_type(Some("html"), "<p>{{value}}</p>"),
            BodyType::Html
        );
        for language in ["text", "javascript"] {
            assert_eq!(
                raw_body_type(Some(language), "{\"a\": 1}"),
                BodyType::Text,
                "{language}"
            );
        }
        assert_eq!(raw_body_type(None, "{\"a\": 1}"), BodyType::Json);
        assert_eq!(raw_body_type(None, "[1, 2]"), BodyType::Json);
        assert_eq!(raw_body_type(None, "<note>hi</note>"), BodyType::Text);
        assert_eq!(raw_body_type(None, ""), BodyType::Text);
    }

    #[test]
    fn xml_and_html_bodies_export_with_their_postman_languages() {
        for (body_type, language, text) in [
            (BodyType::Xml, "xml", "<note>hi</note>"),
            (BodyType::Html, "html", "<p>hi</p>"),
        ] {
            let mut req = SavedRequest::new_in("c".into(), "r".into());
            req.body_type = body_type.clone();
            req.body = text.into();
            let exported = export_body(&req);
            assert_eq!(exported["mode"], "raw");
            assert_eq!(exported["options"]["raw"]["language"], language);

            let postman: PostmanBody = serde_json::from_value(exported).unwrap();
            assert_eq!(
                ImportedBody::from_postman(Some(&postman)).body_type,
                body_type
            );
        }
    }

    #[test]
    fn urlencoded_bodies_import_as_text_form_fields() {
        let ic = storefront();
        let refresh = request(&ic, "Refresh token");
        assert_eq!(refresh.body_type, BodyType::UrlEncoded);
        assert_eq!(
            form_rows(refresh),
            [
                (
                    "grant_type".to_owned(),
                    "refresh_token".to_owned(),
                    FormFieldType::Text,
                    true
                ),
                (
                    "refresh_token".to_owned(),
                    "{{refresh_token}}".to_owned(),
                    FormFieldType::Text,
                    true
                ),
            ]
        );
    }

    #[test]
    fn forms_without_file_fields_round_trip_as_urlencoded() {
        let mut login = blank_request("req-login", "Log in");
        login.method = HttpMethod::Post;
        login.body_type = BodyType::FormData;
        let text_field = form_fields().remove(0);
        let mut off = text_field.clone();
        off.key = "remember".into();
        off.enabled = false;
        login.form_data_fields = vec![text_field, off];

        let exported: Value =
            serde_json::from_str(&export(&collection_of(login.clone()), WITH_SECRETS)).unwrap();
        assert_eq!(exported["item"][0]["request"]["body"]["mode"], "urlencoded");

        let got = round_trip(login.clone());
        assert_eq!(got.body_type, BodyType::UrlEncoded);
        assert_eq!(form_rows(&got), form_rows(&login));
    }

    #[test]
    fn a_disabled_file_field_keeps_a_form_as_formdata() {
        let upload = request_variants()
            .into_iter()
            .find(|r| r.id == "req-patch")
            .unwrap();
        assert!(
            upload
                .form_data_fields
                .iter()
                .any(|f| f.field_type == FormFieldType::File && !f.enabled)
        );
        let exported: Value =
            serde_json::from_str(&export(&collection_of(upload), WITH_SECRETS)).unwrap();
        assert_eq!(exported["item"][0]["request"]["body"]["mode"], "formdata");
    }

    #[test]
    fn file_fields_import_their_path_and_type() {
        let ic = import_one(
            r#"{"info": {"name": "c"}, "item": [{"name": "up", "request": {"method": "POST",
                "body": {"mode": "formdata", "formdata": [
                    {"key": "caption", "type": "text", "value": "hi"},
                    {"key": "img", "type": "file", "src": "front.png", "contentType": "image/png"}]}}}]}"#,
        );
        let fields = &ic.requests[0].form_data_fields;
        assert_eq!(
            (
                fields[0].file_name.as_deref(),
                fields[0].mime_type.as_deref()
            ),
            (None, None)
        );
        assert_eq!(fields[1].field_type, FormFieldType::File);
        assert_eq!(fields[1].file_name.as_deref(), Some("front.png"));
        assert_eq!(fields[1].mime_type.as_deref(), Some("image/png"));
        assert_eq!(fields[1].file_data, None, "the content is not in the file");
    }

    #[test]
    fn file_fields_keep_their_file_name_and_type_both_ways() {
        let upload = request_variants()
            .into_iter()
            .find(|r| r.id == "req-patch")
            .unwrap();
        let exported: Value =
            serde_json::from_str(&export(&collection_of(upload.clone()), WITH_SECRETS)).unwrap();
        let rows = &exported["item"][0]["request"]["body"]["formdata"];
        assert_eq!(rows[1]["src"], "front.png");
        assert_eq!(rows[1]["contentType"], "image/png");
        assert!(rows[0].get("src").is_none(), "text fields carry no file");

        let back = round_trip(upload);
        let file = &back.form_data_fields[1];
        assert_eq!(file.file_name.as_deref(), Some("front.png"));
        assert_eq!(file.mime_type.as_deref(), Some("image/png"));
    }

    #[test]
    fn a_file_field_listing_several_files_keeps_the_first() {
        let ic = import_one(
            r#"{"info": {"name": "c"}, "item": [{"name": "up", "request": {"method": "POST",
                "body": {"mode": "formdata", "formdata": [
                    {"key": "f", "type": "file", "src": ["/tmp/a.png", "/tmp/b.png"]}]}}}]}"#,
        );
        let field = &ic.requests[0].form_data_fields[0];
        assert_eq!(field.file_name.as_deref(), Some("/tmp/a.png"));
    }

    #[test]
    fn default_export_reduces_file_paths_to_names() {
        let ic = import_one(
            r#"{"info": {"name": "c"}, "item": [{"name": "up", "request": {"method": "POST",
                "body": {"mode": "formdata", "formdata": [
                    {"key": "f", "type": "file", "src": "/Users/alice/private/a.png"}]}}}]}"#,
        );
        let exported: Value = serde_json::from_str(&export(&ic, ExportOptions::default())).unwrap();
        assert_eq!(
            exported["item"][0]["request"]["body"]["formdata"][0]["src"],
            "a.png"
        );
        assert!(!exported.to_string().contains("/Users/alice/private"));
    }

    #[test]
    fn a_url_without_raw_is_rebuilt_from_its_parts() {
        let ic = import_one(
            r#"{"info": {"name": "c"}, "item": [{"name": "r", "request": {"method": "GET",
                "url": {"protocol": "https", "host": ["api", "example", "com"], "port": "8443",
                        "path": ["v1", {"type": "string", "value": "users"}],
                        "query": [{"key": "page", "value": "2"}]}}}]}"#,
        );
        let req = &ic.requests[0];
        assert_eq!(req.url, "https://api.example.com:8443/v1/users");
        assert_eq!(kvs(&req.params), [("page", "2", true)]);
    }

    #[test]
    fn custom_methods_round_trip_and_invalid_methods_are_rejected() {
        let input = r#"{"info": {"name": "c"}, "item": [{"name": "Find", "request": {"method": "PROPFIND", "url": "https://x.io"}}]}"#;
        let outcome = import(input).unwrap();
        let collection = &outcome.collections[0];
        assert_eq!(collection.requests[0].method.as_str(), "PROPFIND");
        assert!(outcome.warnings.is_empty());
        let exported = export(collection, ExportOptions::default());
        assert!(exported.contains("\"PROPFIND\""));
        assert!(import(&input.replace("PROPFIND", "BAD METHOD")).is_err());
    }

    #[test]
    fn scripts_are_preserved_without_a_skip_warning() {
        let outcome = import(
            r#"{
                "info": {"name": "Scripted"},
                "event": [{"listen": "prerequest", "script": {"exec": ["pm.globals.set('a', 1);"]}}],
                "item": [
                    {"name": "Folder", "event": [{"listen": "test", "script": {"exec": "pm.test('ok');"}}], "item": [
                        {"name": "Both", "request": "https://example.invalid", "event": [
                            {"listen": "prerequest", "script": {"exec": ["", "let a = 1;"]}},
                            {"listen": "test", "script": {"exec": ["pm.test('ok');"]}}
                        ]}
                    ]},
                    {"name": "Plain", "request": "https://example.invalid"}
                ]
            }"#,
        )
        .unwrap();
        assert_eq!(outcome.collections[0].all_requests().len(), 2);
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
        assert_eq!(outcome.postman_report.unwrap().scripts_preserved, 4);
    }

    /// Postman writes empty script blocks for items that never had a script.
    #[test]
    fn blank_or_malformed_events_import_without_a_warning() {
        for event in [
            "null",
            "[]",
            r#""junk""#,
            r#"[null, {}, {"script": null}, {"script": {}}, {"script": {"exec": [1]}}]"#,
            r#"[{"listen": "test", "script": {"exec": []}}]"#,
            r#"[{"listen": "test", "script": {"exec": ["", "  "]}}]"#,
            r#"[{"listen": "test", "script": {"exec": " \n"}}]"#,
        ] {
            let outcome = import(&format!(
                r#"{{"info": {{"name": "c"}}, "event": {event}, "item": [
                    {{"name": "r", "request": "https://example.invalid", "event": {event}}}
                ]}}"#
            ))
            .unwrap();
            assert_eq!(outcome.collections[0].requests.len(), 1, "{event}");
            assert!(
                outcome.warnings.is_empty(),
                "{event}: {:?}",
                outcome.warnings
            );
        }
    }
}

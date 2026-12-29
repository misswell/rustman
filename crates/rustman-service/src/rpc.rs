//! One JSON dispatcher over the service, shared by the GUI's IPC server and
//! the MCP server's local backend.

use std::collections::HashMap;
use std::str::FromStr;
use std::time::Duration;

use rustman_core::domain::model::OAuth1Credentials;
use rustman_core::domain::request::{ApiKeyLocation, AuthType, BodyType, HttpMethod, KeyValue};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ServiceError;
use crate::policy::Action;
use crate::service::{
    Origin, RawRequest, RequestDraft, RequestFilter, SendRequestOptions, Service,
};

/// The default response body an MCP caller sees.
pub const DEFAULT_VIEW_BYTES: usize = 256 * 1024;
/// No single result carries more than this.
pub const MAX_VIEW_BYTES: usize = 10_000_000;

/// Runs one method. Unknown names are an error, never a panic.
pub async fn dispatch(
    service: &Service,
    method: &str,
    params: Value,
) -> Result<Value, ServiceError> {
    match method {
        "ping" => Ok(json!({"pong": true, "revision": revision(service)})),
        "workspace.snapshot" => snapshot(service),
        "collections.list" => list_collections(service, params),
        "collections.get" => get_collection(service, params),
        "collections.create" => create_collection(service, params).await,
        "collections.update" => update_collection(service, params).await,
        "collections.delete" => delete_collection(service, params).await,
        "groups.list" => list_groups(service, params),
        "groups.create" => create_group(service, params).await,
        "groups.update" => update_group(service, params).await,
        "groups.delete" => delete_group(service, params).await,
        "requests.list" => list_requests(service, params),
        "requests.get" => get_request(service, params),
        "requests.batch_create" | "requests.batch_update" | "requests.batch_move" => {
            batch_requests(service, method, params).await
        }
        "import.preview" | "import.apipost" => migration(service, method, params).await,
        "import.batches" => Ok(json!({"batches":service.import_batches().await?})),
        "import.rollback" => {
            #[derive(Deserialize)]
            struct Rollback {
                batch_id: String,
                confirm: bool,
            }
            let p: Rollback = from_params(params)?;
            service
                .rollback_import(p.batch_id, p.confirm, Origin::Mcp)
                .await?;
            Ok(json!({"rolled_back":true}))
        }
        "requests.create" => create_request(service, params).await,
        "requests.update" => update_request(service, params).await,
        "requests.delete" => delete_request(service, params).await,
        "requests.duplicate" => duplicate_request(service, params).await,
        "requests.search" => search_requests(service, params),
        "requests.move" => move_request(service, params).await,
        "requests.send" => send_request(service, params).await,
        "requests.send_raw" => send_raw(service, params).await,
        "requests.last_response" => last_response(service, params),
        "requests.capture_response_value" => capture_response_value(service, params).await,
        "environments.list" => list_environments(service, params),
        "environments.get" => get_environment(service, params),
        "environments.create" => create_environment(service, params).await,
        "environments.update" => update_environment(service, params).await,
        "environments.delete" => delete_environment(service, params).await,
        "environments.activate" => activate_environment(service, params).await,
        "environments.variables" => environment_variables(service, params),
        "environments.set_variable" => set_variable(service, params).await,
        "environments.delete_variable" => delete_variable(service, params).await,
        "cookies.list" => list_cookies(service, params),
        "cookies.set" => set_cookie(service, params).await,
        "cookies.delete" => delete_cookie(service, params).await,
        "cookies.clear" => clear_cookies(service, params).await,
        "history.list" => list_history(service, params).await,
        "history.detail" => history_detail(service, params).await,
        "history.compare" => compare_responses(service, params).await,
        "history.clear" => clear_history(service, params).await,
        "runs.collection" => run_collection(service, params).await,
        "runs.group" => run_group(service, params).await,
        "runs.requests" => run_requests(service, params).await,
        "runs.test" => run_test(service, params).await,
        "runs.results" => run_results(service, params).await,
        "runs.report" => run_report(service, params).await,
        "runs.history" => run_history(service, params).await,
        "runs.history_detail" => run_history_detail(service, params).await,
        "runs.history_clear" => run_history_clear(service, params).await,
        "runs.rerun_failed" => rerun_failed(service, params).await,
        "runs.cancel" => run_cancel(service, params),
        "streams.start" => start_stream(service, params),
        "streams.poll" => poll_stream(service, params),
        "streams.cancel" => cancel_stream(service, params),
        "import.curl" => import_curl(service, params).await,
        "export.curl" => export_curl(service, params),
        "import.postman" => import_postman(service, params).await,
        "export.postman" => export_postman(service, params),
        "import.openapi" => import_openapi(service, params).await,
        "export.openapi" => export_openapi(service, params),
        "diagnostics.compare_environments" => compare_environments(service, params),
        "diagnostics.validate_openapi" => validate_openapi(params),
        "diagnostics.check_schema" => check_schema(service, params).await,
        "diagnostics.generate_tests" => generate_tests(service, params),
        "diagnostics.analyze" => analyze(service, params).await,
        "diagnostics.benchmark" => benchmark(service, params).await,
        "diagnostics.load_test" => load_test(service, params).await,
        other => Err(ServiceError::Invalid(format!("unknown method '{other}'"))),
    }
}

fn revision(service: &Service) -> u64 {
    service.snapshot().revision
}

fn to_value<T: serde::Serialize>(value: &T) -> Result<Value, ServiceError> {
    serde_json::to_value(value)
        .map_err(|e| ServiceError::Invalid(format!("couldn't serialize the result: {e}")))
}

fn snapshot(service: &Service) -> Result<Value, ServiceError> {
    let mut snapshot = service.snapshot();
    for collection in &mut snapshot.workspace.collections {
        collection.postman = None;
    }
    for group in &mut snapshot.workspace.groups {
        group.postman = None;
    }
    let requests: Vec<_> = snapshot
        .workspace
        .requests
        .iter()
        .map(|request| crate::redact::request_for_output(request, false))
        .collect();
    to_value(&json!({
        "revision": snapshot.revision,
        "active_environment": snapshot.active_environment,
        "collections": snapshot.workspace.collections,
        "groups": snapshot.workspace.groups,
        "requests": requests,
        "environments": snapshot.workspace.environments.iter()
            .map(|env| crate::redact::environment_for_output(env, false))
            .collect::<Vec<_>>(),
    }))
}

#[derive(Debug, Default, Deserialize)]
struct ListParams {
    #[serde(default)]
    collection_id: Option<String>,
    #[serde(default)]
    include_secrets: bool,
}

#[derive(Debug, Deserialize)]
struct IdParams {
    id: String,
    #[serde(default)]
    include_secrets: bool,
}

#[derive(Debug, Deserialize)]
struct IdConfirmParams {
    id: String,
    #[serde(default)]
    confirm: bool,
}

fn list_collections(service: &Service, params: Value) -> Result<Value, ServiceError> {
    #[derive(Deserialize)]
    struct Any {}
    let _: Any = from_params(params)?;
    let mut collections = service.list_collections();
    for collection in &mut collections {
        collection.postman = None;
    }
    to_value(&json!({"collections": collections}))
}

fn get_collection(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: IdParams = from_params(params)?;
    service.allow_secrets(params.include_secrets)?;
    let tree = service.collection_tree(&params.id)?;
    if params.include_secrets {
        return to_value(&tree);
    }
    let mut tree = tree;
    rustman_core::secrets::strip_postman_metadata(&mut tree);
    for request in tree.all_requests_mut() {
        *request = crate::redact::request_for_output(request, false);
    }
    to_value(&tree)
}

#[derive(Debug, Deserialize)]
struct CreateCollectionParams {
    name: String,
}

async fn create_collection(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: CreateCollectionParams = from_params(params)?;
    to_value(&service.create_collection(&params.name, Origin::Mcp).await?)
}

#[derive(Debug, Deserialize)]
struct RenameParams {
    id: String,
    name: String,
}

async fn update_collection(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: RenameParams = from_params(params)?;
    service
        .rename_collection(&params.id, &params.name, Origin::Mcp)
        .await?;
    get_collection(service, json!({"id": params.id}))
}

async fn delete_collection(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: IdConfirmParams = from_params(params)?;
    service
        .delete_collection(&params.id, params.confirm, Origin::Mcp)
        .await?;
    Ok(json!({"deleted": true}))
}

fn list_groups(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: ListParams = from_params(params)?;
    let mut groups = service.list_groups(params.collection_id.as_deref());
    for group in &mut groups {
        group.postman = None;
    }
    to_value(&json!({"groups": groups}))
}

#[derive(Debug, Deserialize)]
struct CreateGroupParams {
    collection_id: String,
    #[serde(default)]
    parent_id: Option<String>,
    name: String,
}

async fn create_group(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: CreateGroupParams = from_params(params)?;
    to_value(
        &service
            .create_group(
                &params.collection_id,
                params.parent_id.as_deref(),
                &params.name,
                Origin::Mcp,
            )
            .await?,
    )
}

async fn update_group(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: RenameParams = from_params(params)?;
    service
        .rename_group(&params.id, &params.name, Origin::Mcp)
        .await?;
    let mut group = service.get_group(&params.id)?;
    group.postman = None;
    to_value(&group)
}

async fn delete_group(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: IdConfirmParams = from_params(params)?;
    service
        .delete_group(&params.id, params.confirm, Origin::Mcp)
        .await?;
    Ok(json!({"deleted": true}))
}

#[derive(Debug, Default, Deserialize)]
struct RequestListParams {
    #[serde(default)]
    collection_id: Option<String>,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    include_secrets: bool,
}

fn list_requests(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: RequestListParams = from_params(params)?;
    service.allow_secrets(params.include_secrets)?;
    let requests = service.list_requests(&RequestFilter {
        collection_id: params.collection_id,
        group_id: params.group_id,
        query: params.query,
    });
    to_value(&json!({
        "requests": requests
            .iter()
            .map(|request| crate::redact::request_for_output(request, params.include_secrets))
            .collect::<Vec<_>>()
    }))
}

fn get_request(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: IdParams = from_params(params)?;
    to_value(&service.request_view(&params.id, params.include_secrets)?)
}

fn search_requests(service: &Service, params: Value) -> Result<Value, ServiceError> {
    #[derive(Deserialize)]
    struct Search {
        query: String,
        #[serde(default)]
        include_secrets: bool,
    }
    let params: Search = from_params(params)?;
    service.allow_secrets(params.include_secrets)?;
    let requests = service.list_requests(&RequestFilter {
        query: Some(params.query),
        ..RequestFilter::default()
    });
    to_value(&json!({
        "requests": requests
            .iter()
            .map(|request| crate::redact::request_for_output(request, params.include_secrets))
            .collect::<Vec<_>>()
    }))
}

#[derive(Debug, Default, Deserialize)]
struct KeyValueParams {
    #[serde(default)]
    key: String,
    #[serde(default)]
    value: String,
    #[serde(default = "yes")]
    enabled: bool,
}

fn yes() -> bool {
    true
}

impl From<KeyValueParams> for KeyValue {
    fn from(params: KeyValueParams) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            key: params.key,
            value: params.value,
            enabled: params.enabled,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct DraftParams {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    headers: Option<Vec<KeyValueParams>>,
    #[serde(default)]
    params: Option<Vec<KeyValueParams>>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    body_type: Option<String>,
    #[serde(default)]
    graphql_variables: Option<String>,
    #[serde(default)]
    auth_type: Option<String>,
    #[serde(default)]
    bearer_token: Option<String>,
    #[serde(default)]
    basic_user: Option<String>,
    #[serde(default)]
    basic_pass: Option<String>,
    #[serde(default)]
    digest_user: Option<String>,
    #[serde(default)]
    digest_pass: Option<String>,
    #[serde(default)]
    ntlm_user: Option<String>,
    #[serde(default)]
    ntlm_pass: Option<String>,
    #[serde(default)]
    ntlm_domain: Option<String>,
    #[serde(default)]
    oauth1: Option<OAuth1Credentials>,
    #[serde(default)]
    oauth_profile_id: Option<String>,
    #[serde(default)]
    aws_sigv4: Option<rustman_core::domain::request::AwsSigV4>,
    #[serde(default)]
    api_key_name: Option<String>,
    #[serde(default)]
    api_key_value: Option<String>,
    #[serde(default)]
    api_key_location: Option<String>,
    #[serde(default)]
    cookie_string: Option<String>,
    #[serde(default)]
    cookies: Option<Vec<KeyValueParams>>,
    #[serde(default)]
    jwt_secret: Option<String>,
    #[serde(default)]
    jwt_subject: Option<String>,
    #[serde(default)]
    pre_request_script: Option<String>,
    #[serde(default)]
    test_script: Option<String>,
    #[serde(default)]
    timeout_ms: Option<Option<u64>>,
    #[serde(default)]
    follow_redirects: Option<bool>,
}

impl TryFrom<DraftParams> for RequestDraft {
    type Error = ServiceError;

    fn try_from(params: DraftParams) -> Result<Self, Self::Error> {
        let method = params
            .method
            .map(|method| HttpMethod::from_str(&method).map_err(ServiceError::Invalid))
            .transpose()?;
        let body_type = params
            .body_type
            .map(|kind| parse_body_type(&kind))
            .transpose()?;
        let auth_type = params
            .auth_type
            .map(|kind| AuthType::from_str(&kind).map_err(ServiceError::Invalid))
            .transpose()?;
        let api_key_location = params
            .api_key_location
            .map(|location| ApiKeyLocation::from_str(&location).map_err(ServiceError::Invalid))
            .transpose()?;
        Ok(Self {
            name: params.name,
            method,
            url: params.url,
            headers: params
                .headers
                .map(|rows| rows.into_iter().map(KeyValue::from).collect()),
            params: params
                .params
                .map(|rows| rows.into_iter().map(KeyValue::from).collect()),
            body: params.body,
            body_type,
            graphql_variables: params.graphql_variables,
            auth_type,
            bearer_token: params.bearer_token,
            basic_user: params.basic_user,
            basic_pass: params.basic_pass,
            digest_user: params.digest_user,
            digest_pass: params.digest_pass,
            ntlm_user: params.ntlm_user,
            ntlm_pass: params.ntlm_pass,
            ntlm_domain: params.ntlm_domain,
            oauth1: params.oauth1,
            oauth_profile_id: params.oauth_profile_id,
            aws_sigv4: params.aws_sigv4,
            api_key_name: params.api_key_name,
            api_key_value: params.api_key_value,
            api_key_location,
            cookie_string: params.cookie_string,
            cookies: params
                .cookies
                .map(|rows| rows.into_iter().map(KeyValue::from).collect()),
            jwt_secret: params.jwt_secret,
            jwt_subject: params.jwt_subject,
            pre_request_script: params.pre_request_script,
            test_script: params.test_script,
            timeout_ms: params.timeout_ms,
            follow_redirects: params.follow_redirects,
        })
    }
}

fn parse_body_type(kind: &str) -> Result<BodyType, ServiceError> {
    Ok(match kind {
        "none" | "" => BodyType::None,
        "json" => BodyType::Json,
        "text" => BodyType::Text,
        "xml" => BodyType::Xml,
        "html" => BodyType::Html,
        "form" | "form_data" | "multipart" => BodyType::FormData,
        "urlencoded" | "url_encoded" => BodyType::UrlEncoded,
        "graphql" => BodyType::GraphQL,
        other => {
            return Err(ServiceError::Invalid(format!(
                "unknown body type '{other}'; use none, json, text, xml, html, form, urlencoded or graphql"
            )));
        }
    })
}

#[derive(Debug, Deserialize)]
struct CreateRequestParams {
    collection_id: String,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(flatten)]
    draft: DraftParams,
}

async fn migration(service: &Service, method: &str, params: Value) -> Result<Value, ServiceError> {
    #[derive(Deserialize)]
    struct Input {
        #[serde(alias = "document")]
        json: String,
        collection_id: Option<String>,
        #[serde(default)]
        skip_duplicates: bool,
    }
    let preview = method == "import.preview";
    service.authorize(if preview { Action::Read } else { Action::Write }, false)?;
    let p: Input = from_params(params)?;
    let target = p.collection_id.as_deref();
    let mut outcome = if preview {
        rustman_formats::import::import_collection(&p.json)
    } else {
        rustman_formats::import::apipost::import(&p.json)
    }
    .map_err(ServiceError::Invalid)?;
    let report = service.preview_import(&mut outcome, target, p.skip_duplicates)?;
    if preview {
        return to_value(&report);
    }
    if outcome.collections.is_empty() && outcome.environments.is_empty() {
        let mut result = to_value(&report)?;
        result["batch_id"] = Value::Null;
        return Ok(result);
    }
    let mut result = to_value(&service.import_outcome(outcome, target, Origin::Mcp).await?)?;
    result["duplicate_environments"] = json!(report.duplicate_environments);
    result["duplicates"] = json!(report.duplicates);
    result["files_to_attach"] = json!(report.files_to_attach);
    Ok(result)
}

async fn batch_requests(
    service: &Service,
    method: &str,
    params: Value,
) -> Result<Value, ServiceError> {
    use crate::workspace as tree;
    use rustman_core::domain::collection::SavedRequest;
    use rustman_core::store::Change;
    #[derive(Deserialize)]
    struct Batch {
        items: Vec<Value>,
    }
    service.authorize(Action::Write, false)?;
    let batch: Batch = from_params(params)?;
    if !(1..=500).contains(&batch.items.len()) {
        return Err(ServiceError::Invalid("Expected 1–500 items".into()));
    }
    let mut snapshot = service.snapshot();
    let w = &mut snapshot.workspace;
    let mut changes = Vec::new();
    let mut ids = Vec::new();
    for item in batch.items {
        let request = match method {
            "requests.batch_create" => {
                let p: CreateRequestParams = from_params(item)?;
                let draft = RequestDraft::try_from(p.draft)?;
                let order = tree::next_request_order(w, &p.collection_id, p.group_id.as_deref());
                let mut req = SavedRequest::new_in_group(
                    p.collection_id,
                    p.group_id,
                    "Untitled request".into(),
                    order,
                );
                draft.apply_to(&mut req);
                req
            }
            "requests.batch_update" => {
                let p: UpdateRequestParams = from_params(item)?;
                let mut req = w.requests.iter().find(|r| r.id == p.id).cloned().ok_or(
                    ServiceError::NotFound {
                        kind: "request",
                        id: p.id,
                    },
                )?;
                RequestDraft::try_from(p.draft)?.apply_to(&mut req);
                req
            }
            _ => {
                let p: MoveParams = from_params(item)?;
                let mut req = w.requests.iter().find(|r| r.id == p.id).cloned().ok_or(
                    ServiceError::NotFound {
                        kind: "request",
                        id: p.id,
                    },
                )?;
                req.sort_order = p.sort_order.unwrap_or_else(|| {
                    tree::next_request_order(w, &p.collection_id, p.group_id.as_deref())
                });
                req.collection_id = p.collection_id;
                req.group_id = p.group_id;
                req
            }
        };
        if ids.contains(&request.id) {
            return Err(ServiceError::Invalid(
                "Duplicate request ID in batch".into(),
            ));
        }
        if !w.collections.iter().any(|c| c.id == request.collection_id) {
            return Err(ServiceError::NotFound {
                kind: "collection",
                id: request.collection_id,
            });
        }
        if let Some(group) = &request.group_id
            && tree::root_collection(w, group).as_ref() != Some(&request.collection_id)
        {
            return Err(ServiceError::Invalid(
                "Missing folder or wrong collection".into(),
            ));
        }
        ids.push(request.id.clone());
        let change = Change::PutRequest(Box::new(request));
        tree::apply_change(w, &change);
        changes.push(change);
    }
    service
        .apply_checked(changes, Origin::Mcp, Some(snapshot.revision), None)
        .await?;
    Ok(json!({"ids":ids,"count":ids.len()}))
}

async fn create_request(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: CreateRequestParams = from_params(params)?;
    let draft = RequestDraft::try_from(params.draft)?;
    let request = service
        .create_request(
            &params.collection_id,
            params.group_id.as_deref(),
            &draft,
            Origin::Mcp,
        )
        .await?;
    to_value(&crate::redact::request_for_output(&request, false))
}

#[derive(Debug, Deserialize)]
struct UpdateRequestParams {
    id: String,
    #[serde(flatten)]
    draft: DraftParams,
}

async fn update_request(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: UpdateRequestParams = from_params(params)?;
    let draft = RequestDraft::try_from(params.draft)?;
    let request = service
        .update_request(&params.id, &draft, Origin::Mcp)
        .await?;
    to_value(&crate::redact::request_for_output(&request, false))
}

async fn delete_request(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: IdConfirmParams = from_params(params)?;
    service
        .delete_request(&params.id, params.confirm, Origin::Mcp)
        .await?;
    Ok(json!({"deleted": true}))
}

#[derive(Debug, Deserialize)]
struct DuplicateParams {
    id: String,
    #[serde(default)]
    name: Option<String>,
}

async fn duplicate_request(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: DuplicateParams = from_params(params)?;
    let request = service
        .duplicate_request(&params.id, params.name.as_deref(), Origin::Mcp)
        .await?;
    to_value(&crate::redact::request_for_output(&request, false))
}

#[derive(Debug, Deserialize)]
struct MoveParams {
    id: String,
    collection_id: String,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    sort_order: Option<i64>,
}

async fn move_request(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: MoveParams = from_params(params)?;
    let request = service
        .move_request(
            &params.id,
            &params.collection_id,
            params.group_id.as_deref(),
            params.sort_order,
            Origin::Mcp,
        )
        .await?;
    to_value(&crate::redact::request_for_output(&request, false))
}

#[derive(Debug, Deserialize)]
struct SendParams {
    id: String,
    #[serde(default)]
    environment_id: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    follow_redirects: Option<bool>,
    #[serde(default)]
    body_limit: Option<usize>,
    #[serde(default = "yes")]
    record_history: bool,
    #[serde(default)]
    max_response_bytes: Option<usize>,
    /// Full access only: return the body and values unmasked.
    #[serde(default)]
    include_secrets: bool,
    #[serde(default)]
    variables: std::collections::HashMap<String, String>,
}

async fn send_request(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: SendParams = from_params(params)?;
    service.allow_secrets(params.include_secrets)?;
    let outcome = service
        .send_request(
            &params.id,
            SendRequestOptions {
                environment_id: params.environment_id,
                timeout: params.timeout_ms.map(Duration::from_millis),
                follow_redirects: params.follow_redirects,
                body_limit: params.body_limit,
                record_history: params.record_history,
                persist_environment: true,
                include_secrets: params.include_secrets,
                variable_overrides: rustman_core::variables::Variables::from_pairs(
                    params.variables,
                ),
                ..SendRequestOptions::default()
            },
            tokio_util::sync::CancellationToken::new(),
            Origin::Mcp,
        )
        .await?;
    outcome_value(outcome, params.max_response_bytes, params.include_secrets)
}

fn outcome_value(
    outcome: crate::service::SendOutcome,
    max_response_bytes: Option<usize>,
    include_secrets: bool,
) -> Result<Value, ServiceError> {
    let cap = max_response_bytes
        .unwrap_or(DEFAULT_VIEW_BYTES)
        .clamp(1, MAX_VIEW_BYTES);
    let mut response = outcome.response;
    let masking = crate::redact::response_for_output(&mut response, include_secrets);
    truncate_body(&mut response, cap);
    to_value(&json!({
        "request_id": outcome.request_id,
        "url": rustman_core::secrets::redact_url(&outcome.url),
        "request": crate::redact::request_for_output(&outcome.request, include_secrets),
        "response": response,
        "response_redacted": masking,
        "tests": outcome.tests,
        "logs": outcome.logs,
        "warnings": outcome.warnings,
        "script_error": outcome.script_error,
        "variable_issues": outcome.variable_issues,
        "history_id": outcome.history_id,
    }))
}

fn truncate_body(response: &mut rustman_core::domain::response::HttpResponse, cap: usize) {
    if response.body.len() <= cap {
        return;
    }
    let mut cut = cap;
    while cut > 0 && !response.body.is_char_boundary(cut) {
        cut -= 1;
    }
    response.body.truncate(cut);
    response.body_stored = true;
}

#[derive(Debug, Deserialize)]
struct SendRawParams {
    method: String,
    url: String,
    #[serde(default)]
    headers: Vec<KeyValueParams>,
    #[serde(default)]
    params: Vec<KeyValueParams>,
    #[serde(default)]
    body: String,
    #[serde(default)]
    body_type: Option<String>,
    #[serde(default)]
    auth_type: Option<String>,
    #[serde(default)]
    bearer_token: String,
    #[serde(default)]
    basic_user: String,
    #[serde(default)]
    basic_pass: String,
    #[serde(default)]
    digest_user: String,
    #[serde(default)]
    digest_pass: String,
    #[serde(default)]
    ntlm_user: String,
    #[serde(default)]
    ntlm_pass: String,
    #[serde(default)]
    ntlm_domain: String,
    #[serde(default)]
    oauth1: Option<OAuth1Credentials>,
    #[serde(default)]
    oauth_profile_id: String,
    #[serde(default)]
    aws_sigv4: rustman_core::domain::request::AwsSigV4,
    #[serde(default)]
    api_key_name: String,
    #[serde(default)]
    api_key_value: String,
    #[serde(default)]
    api_key_location: Option<String>,
    #[serde(default)]
    cookie_string: String,
    #[serde(default)]
    jwt_secret: String,
    #[serde(default)]
    jwt_subject: String,
    #[serde(default)]
    environment_id: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    follow_redirects: Option<bool>,
    #[serde(default)]
    body_limit: Option<usize>,
    #[serde(default)]
    max_response_bytes: Option<usize>,
    #[serde(default)]
    include_secrets: bool,
    #[serde(default)]
    variables: std::collections::HashMap<String, String>,
}

fn raw_send_params(
    params: SendRawParams,
) -> Result<(RawRequest, SendRequestOptions), ServiceError> {
    let raw = RawRequest {
        method: HttpMethod::from_str(&params.method).map_err(ServiceError::Invalid)?,
        url: params.url,
        headers: params.headers.into_iter().map(KeyValue::from).collect(),
        params: params.params.into_iter().map(KeyValue::from).collect(),
        body: params.body,
        body_type: params
            .body_type
            .as_deref()
            .map_or(Ok(BodyType::None), parse_body_type)?,
        auth_type: params
            .auth_type
            .as_deref()
            .map_or(Ok(AuthType::None), |kind| {
                AuthType::from_str(kind).map_err(ServiceError::Invalid)
            })?,
        bearer_token: params.bearer_token,
        basic_user: params.basic_user,
        basic_pass: params.basic_pass,
        digest_user: params.digest_user,
        digest_pass: params.digest_pass,
        ntlm_user: params.ntlm_user,
        ntlm_pass: params.ntlm_pass,
        ntlm_domain: params.ntlm_domain,
        oauth1: params.oauth1.unwrap_or_default(),
        oauth_profile_id: params.oauth_profile_id,
        aws_sigv4: params.aws_sigv4,
        api_key_name: params.api_key_name,
        api_key_value: params.api_key_value,
        api_key_location: params
            .api_key_location
            .as_deref()
            .map_or(Ok(ApiKeyLocation::Header), |location| {
                ApiKeyLocation::from_str(location).map_err(ServiceError::Invalid)
            })?,
        cookie_string: params.cookie_string,
        jwt_secret: params.jwt_secret,
        jwt_subject: params.jwt_subject,
    };
    let options = SendRequestOptions {
        environment_id: params.environment_id,
        timeout: params.timeout_ms.map(Duration::from_millis),
        follow_redirects: params.follow_redirects,
        body_limit: params.body_limit,
        record_history: false,
        persist_environment: true,
        include_secrets: params.include_secrets,
        variable_overrides: rustman_core::variables::Variables::from_pairs(params.variables),
        ..SendRequestOptions::default()
    };
    Ok((raw, options))
}

async fn send_raw(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: SendRawParams = from_params(params)?;
    service.allow_secrets(params.include_secrets)?;
    let max_response_bytes = params.max_response_bytes;
    let include_secrets = params.include_secrets;
    let (raw, options) = raw_send_params(params)?;
    let outcome = service
        .send_raw(
            raw,
            options,
            tokio_util::sync::CancellationToken::new(),
            Origin::Mcp,
        )
        .await?;
    outcome_value(outcome, max_response_bytes, include_secrets)
}

fn last_response(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: IdParams = from_params(params)?;
    service.allow_secrets(params.include_secrets)?;
    match service.last_response(&params.id) {
        Some(mut response) => {
            let masking = crate::redact::response_for_output(&mut response, params.include_secrets);
            truncate_body(&mut response, DEFAULT_VIEW_BYTES);
            to_value(&json!({"response": response, "response_redacted": masking}))
        }
        None => Ok(json!({"response": null})),
    }
}

#[derive(Debug, Deserialize)]
struct CaptureResponseValueParams {
    request_id: String,
    /// `$.data.access_token`, `$["data"]["access-token"]` or
    /// `$.items[0].id`.
    json_path: String,
    #[serde(default)]
    environment_id: Option<String>,
    variable_name: String,
    /// Marks the variable as a credential in the response to the caller;
    /// the value itself is never returned either way.
    #[serde(default)]
    secret: bool,
}

/// Extracts a value from the last response and stores it in an environment
/// without returning it. This is how an AI captures a login token while
/// Read Write permission still keeps response secrets out of its context.
async fn capture_response_value(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: CaptureResponseValueParams = from_params(params)?;
    if params.variable_name.trim().is_empty() {
        return Err(ServiceError::Invalid(
            "a captured value needs a variable name".to_owned(),
        ));
    }
    let response = service
        .last_response(&params.request_id)
        .ok_or(ServiceError::NotFound {
            kind: "kept response",
            id: params.request_id,
        })?;
    let body: Value = serde_json::from_str(&response.body).map_err(|error| {
        ServiceError::Invalid(format!(
            "the last response isn't JSON, so a JSON path can't be read: {error}"
        ))
    })?;
    let value = json_path(&body, &params.json_path).ok_or_else(|| ServiceError::NotFound {
        kind: "JSON path",
        id: params.json_path.clone(),
    })?;
    let value = match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string(other).map_err(|error| {
            ServiceError::Invalid(format!("couldn't encode the value: {error}"))
        })?,
    };
    let environment_id = match params.environment_id {
        Some(id) => id,
        None => service
            .active_environment()
            .map(|environment| environment.id)
            .ok_or_else(|| {
                ServiceError::Invalid(
                    "there is no environment to capture into; pass environment_id".to_owned(),
                )
            })?,
    };
    let environment = service
        .set_environment_variable(
            &environment_id,
            &params.variable_name,
            &value,
            params.secret,
            Origin::Mcp,
        )
        .await?;
    to_value(&json!({
        "captured": true,
        "environment_id": environment.id,
        "variable_name": params.variable_name,
        "secret": params.secret,
    }))
}

fn json_path<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut rest = path.trim();
    rest = rest.strip_prefix('$').unwrap_or(rest);
    let mut current = root;
    while !rest.is_empty() {
        if let Some(next) = rest.strip_prefix('.') {
            let end = next.find(['.', '[']).unwrap_or(next.len());
            let key = &next[..end];
            if key.is_empty() {
                return None;
            }
            current = current.get(key)?;
            rest = &next[end..];
        } else if rest.starts_with('[') {
            let close = rest.find(']')?;
            let token = rest[1..close].trim();
            current = if let Some(inner) = token
                .strip_prefix('"')
                .and_then(|inner| inner.strip_suffix('"'))
                .or_else(|| {
                    token
                        .strip_prefix('\'')
                        .and_then(|inner| inner.strip_suffix('\''))
                }) {
                current.get(inner)?
            } else {
                current.get(token.parse::<usize>().ok()?)?
            };
            rest = &rest[close + 1..];
        } else {
            let end = rest.find(['.', '[']).unwrap_or(rest.len());
            let key = &rest[..end];
            if key.is_empty() {
                return None;
            }
            current = current.get(key)?;
            rest = &rest[end..];
        }
    }
    Some(current)
}

fn list_environments(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: ListParams = from_params(params)?;
    service.allow_secrets(params.include_secrets)?;
    to_value(&json!({
        "environments": service
            .list_environments()
            .iter()
            .map(|env| crate::redact::environment_for_output(env, params.include_secrets))
            .collect::<Vec<_>>()
    }))
}

fn get_environment(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: IdParams = from_params(params)?;
    to_value(&service.environment_view(&params.id, params.include_secrets)?)
}

#[derive(Debug, Deserialize)]
struct CreateEnvironmentParams {
    name: String,
    #[serde(default)]
    variables: HashMap<String, String>,
}

async fn create_environment(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: CreateEnvironmentParams = from_params(params)?;
    let environment = service
        .create_environment(&params.name, params.variables, Origin::Mcp)
        .await?;
    to_value(&crate::redact::environment_for_output(&environment, false))
}

#[derive(Debug, Deserialize)]
struct UpdateEnvironmentParams {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    variables: Option<HashMap<String, String>>,
}

async fn update_environment(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: UpdateEnvironmentParams = from_params(params)?;
    let environment = service
        .update_environment(
            &params.id,
            params.name.as_deref(),
            params.variables,
            Origin::Mcp,
        )
        .await?;
    to_value(&crate::redact::environment_for_output(&environment, false))
}

async fn delete_environment(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: IdConfirmParams = from_params(params)?;
    service
        .delete_environment(&params.id, params.confirm, Origin::Mcp)
        .await?;
    Ok(json!({"deleted": true}))
}

#[derive(Debug, Deserialize)]
struct ActivateParams {
    #[serde(default)]
    id: Option<String>,
}

async fn activate_environment(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: ActivateParams = from_params(params)?;
    service
        .activate_environment(params.id.as_deref(), Origin::Mcp)
        .await?;
    Ok(json!({"active_environment": params.id}))
}

#[derive(Debug, Deserialize)]
struct VariableParams {
    environment_id: String,
    name: String,
    #[serde(default)]
    value: String,
    #[serde(default)]
    secret: bool,
    #[serde(default)]
    confirm: bool,
}

async fn set_variable(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: VariableParams = from_params(params)?;
    let environment = service
        .set_environment_variable(
            &params.environment_id,
            &params.name,
            &params.value,
            params.secret,
            Origin::Mcp,
        )
        .await?;
    to_value(&crate::redact::environment_for_output(&environment, false))
}

async fn delete_variable(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: VariableParams = from_params(params)?;
    let environment = service
        .delete_environment_variable(
            &params.environment_id,
            &params.name,
            params.confirm,
            Origin::Mcp,
        )
        .await?;
    to_value(&crate::redact::environment_for_output(&environment, false))
}

#[derive(Debug, Default, Deserialize)]
struct HistoryListParams {
    #[serde(default)]
    limit: Option<usize>,
}

async fn list_history(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: HistoryListParams = from_params(params)?;
    let history = service.list_history(params.limit.unwrap_or(50)).await?;
    let history: Vec<Value> = history
        .iter()
        .map(|entry| {
            json!({
                "id": entry.id,
                "timestamp": entry.timestamp,
                "method": entry.method,
                "url": rustman_core::secrets::redact_url(&entry.url),
                "status": entry.status,
                "duration_ms": entry.duration_ms,
            })
        })
        .collect();
    to_value(&json!({
        "history": history
    }))
}

async fn history_detail(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: IdParams = from_params(params)?;
    service.allow_secrets(params.include_secrets)?;
    let mut entry = service.history_detail(&params.id).await?;
    let mut response_redacted = crate::redact::ResponseMasking::default();
    if !params.include_secrets {
        entry.request = crate::redact::request_for_output(&entry.request, false);
        entry.url = rustman_core::secrets::redact_url(&entry.url);
        if let Some(response) = &mut entry.response {
            let (shown, masking) = crate::redact::history_response_for_output(response, false);
            response.headers = shown.headers;
            response.body = shown.body;
            response.is_binary = shown.is_binary;
            response_redacted = masking;
        }
    }
    if entry.request.body.len() > DEFAULT_VIEW_BYTES {
        let original = entry.request.body.len();
        truncate_text(&mut entry.request.body, DEFAULT_VIEW_BYTES);
        entry
            .omitted
            .push(rustman_core::domain::history::OmittedPart {
                what: rustman_core::domain::history::OmittedContent::Body,
                bytes: u64::try_from(original).unwrap_or(u64::MAX),
            });
    }
    if let Some(response) = &mut entry.response
        && response.body.len() > DEFAULT_VIEW_BYTES
    {
        truncate_text(&mut response.body, DEFAULT_VIEW_BYTES);
        response.body_stored = true;
    }
    let mut value = to_value(&entry)?;
    if let Some(map) = value.as_object_mut() {
        map.insert("response_redacted".to_owned(), json!(response_redacted));
    }
    Ok(value)
}

#[derive(Debug, Deserialize)]
struct ConfirmParams {
    #[serde(default)]
    confirm: bool,
}

async fn clear_history(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: ConfirmParams = from_params(params)?;
    service.clear_history(params.confirm).await?;
    Ok(json!({"cleared": true}))
}

fn environment_variables(service: &Service, params: Value) -> Result<Value, ServiceError> {
    #[derive(Deserialize)]
    struct VariablesParams {
        id: String,
        #[serde(default)]
        include_secrets: bool,
    }
    let params: VariablesParams = from_params(params)?;
    let environment = service.environment_view(&params.id, params.include_secrets)?;
    to_value(&json!({
        "environment_id": environment.id,
        "name": environment.name,
        "variables": environment.variables,
    }))
}

// -- Cookies ----------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct CookieListParams {
    #[serde(default)]
    include_secrets: bool,
}

fn list_cookies(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: CookieListParams = from_params(params)?;
    service.allow_secrets(params.include_secrets)?;
    let cookies = service
        .cookie_records()
        .into_iter()
        .map(|mut cookie| {
            if !params.include_secrets {
                cookie.raw = redact_cookie_raw(&cookie.raw, &cookie.value);
                "***".clone_into(&mut cookie.value);
            }
            cookie
        })
        .collect::<Vec<_>>();
    to_value(&json!({"cookies": cookies}))
}

#[derive(Debug, Deserialize)]
struct SetCookieParams {
    origin_url: String,
    set_cookie: String,
    #[serde(default)]
    include_secrets: bool,
}

async fn set_cookie(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: SetCookieParams = from_params(params)?;
    service.authorize(Action::Write, false)?;
    service.allow_secrets(params.include_secrets)?;
    let mut cookie = service.upsert_cookie(&params.set_cookie, &params.origin_url)?;
    service.persist_cookie_jar().await?;
    if !params.include_secrets {
        cookie.raw = redact_cookie_raw(&cookie.raw, &cookie.value);
        "***".clone_into(&mut cookie.value);
    }
    to_value(&cookie)
}

#[derive(Debug, Deserialize)]
struct DeleteCookieParams {
    domain: String,
    path: String,
    name: String,
    #[serde(default)]
    confirm: bool,
}

async fn delete_cookie(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: DeleteCookieParams = from_params(params)?;
    service.authorize(Action::Delete, params.confirm)?;
    let deleted = service.delete_cookie(&params.domain, &params.path, &params.name);
    service.persist_cookie_jar().await?;
    Ok(json!({"deleted": deleted}))
}

#[derive(Debug, Default, Deserialize)]
struct ClearCookiesParams {
    #[serde(default)]
    confirm: bool,
}

async fn clear_cookies(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: ClearCookiesParams = from_params(params)?;
    service.authorize(Action::Delete, params.confirm)?;
    service.clear_cookies();
    service.persist_cookie_jar().await?;
    Ok(json!({"cleared": true}))
}

fn redact_cookie_raw(raw: &str, value: &str) -> String {
    if value.is_empty() {
        return raw.to_owned();
    }
    let Some(name_end) = raw.find('=') else {
        return raw.to_owned();
    };
    let value_start = name_end + 1;
    let Some(value_end) = raw[value_start..]
        .starts_with(value)
        .then_some(value_start + value.len())
    else {
        return raw.to_owned();
    };
    format!("{}***{}", &raw[..value_start], &raw[value_end..])
}

// -- Runs -------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct RunCollectionParams {
    collection_id: String,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    environment_id: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    concurrency: Option<usize>,
    #[serde(default)]
    max_requests: Option<usize>,
    #[serde(default)]
    stop_on_error: bool,
    #[serde(default)]
    iterations: Option<usize>,
    #[serde(default)]
    delay_ms: Option<u64>,
    #[serde(default)]
    iteration_data: Option<Vec<HashMap<String, String>>>,
}

#[allow(clippy::too_many_arguments)]
fn run_options(
    environment_id: Option<String>,
    timeout_ms: Option<u64>,
    concurrency: Option<usize>,
    max_requests: Option<usize>,
    stop_on_error: bool,
    iterations: Option<usize>,
    delay_ms: Option<u64>,
    iteration_data: Option<Vec<HashMap<String, String>>>,
) -> crate::RunOptions {
    crate::RunOptions {
        environment_id,
        origin: Origin::Mcp,
        timeout: timeout_ms.map(Duration::from_millis),
        concurrency: concurrency.unwrap_or(1),
        max_requests: max_requests.unwrap_or(1000),
        stop_on_error,
        isolate_environment: false,
        record_history: true,
        iterations: iterations.unwrap_or(1),
        delay: Duration::from_millis(delay_ms.unwrap_or(0)),
        iteration_data: iteration_data.unwrap_or_default(),
        variable_overrides: Default::default(),
    }
}

async fn run_collection(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: RunCollectionParams = from_params(params)?;
    let tree = service.collection_tree(&params.collection_id)?;
    let requests = match &params.group_id {
        Some(group) => {
            service.get_group(group)?;
            tree.requests_for_group(group).ok_or_else(|| {
                ServiceError::Invalid("the group does not belong to the collection".to_owned())
            })?
        }
        None => tree.all_requests(),
    };
    let ids: Vec<String> = requests
        .into_iter()
        .map(|request| request.id.clone())
        .collect();
    let id = service.start_run(
        "collection",
        ids,
        run_options(
            params.environment_id,
            params.timeout_ms,
            params.concurrency,
            params.max_requests,
            params.stop_on_error,
            params.iterations,
            params.delay_ms,
            params.iteration_data,
        ),
    )?;
    to_value(&service.run_state(&id)?)
}

#[derive(Debug, Deserialize)]
struct RunGroupParams {
    group_id: String,
    #[serde(default)]
    environment_id: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    concurrency: Option<usize>,
    #[serde(default)]
    max_requests: Option<usize>,
    #[serde(default)]
    stop_on_error: bool,
    #[serde(default)]
    iterations: Option<usize>,
    #[serde(default)]
    delay_ms: Option<u64>,
    #[serde(default)]
    iteration_data: Option<Vec<HashMap<String, String>>>,
}

async fn run_group(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: RunGroupParams = from_params(params)?;
    let workspace = service.snapshot().workspace;
    service.get_group(&params.group_id)?;
    let collection_id = crate::workspace::root_collection(&workspace, &params.group_id)
        .ok_or_else(|| ServiceError::Invalid("the group has no collection".to_owned()))?;
    let tree = service.collection_tree(&collection_id)?;
    let ids: Vec<String> = tree
        .requests_for_group(&params.group_id)
        .ok_or_else(|| ServiceError::Invalid("the group has no collection".to_owned()))?
        .into_iter()
        .map(|request| request.id.clone())
        .collect();
    let id = service.start_run(
        "group",
        ids,
        run_options(
            params.environment_id,
            params.timeout_ms,
            params.concurrency,
            params.max_requests,
            params.stop_on_error,
            params.iterations,
            params.delay_ms,
            params.iteration_data,
        ),
    )?;
    to_value(&service.run_state(&id)?)
}

fn truncate_text(text: &mut String, cap: usize) {
    if text.len() <= cap {
        return;
    }
    let mut cut = cap;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text.truncate(cut);
}

#[derive(Debug, Deserialize)]
struct RunRequestsParams {
    ids: Vec<String>,
    #[serde(default)]
    environment_id: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    concurrency: Option<usize>,
    #[serde(default)]
    stop_on_error: bool,
    #[serde(default)]
    iterations: Option<usize>,
    #[serde(default)]
    delay_ms: Option<u64>,
    #[serde(default)]
    iteration_data: Option<Vec<HashMap<String, String>>>,
}

async fn run_requests(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: RunRequestsParams = from_params(params)?;
    let id = service.start_run(
        "requests",
        params.ids,
        run_options(
            params.environment_id,
            params.timeout_ms,
            params.concurrency,
            None,
            params.stop_on_error,
            params.iterations,
            params.delay_ms,
            params.iteration_data,
        ),
    )?;
    to_value(&service.run_state(&id)?)
}

#[derive(Debug, Deserialize)]
struct RunTestParams {
    id: String,
    #[serde(default)]
    environment_id: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

async fn run_test(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: RunTestParams = from_params(params)?;
    let outcome = service
        .send_request(
            &params.id,
            SendRequestOptions {
                environment_id: params.environment_id,
                timeout: params.timeout_ms.map(Duration::from_millis),
                record_history: false,
                ..SendRequestOptions::default()
            },
            tokio_util::sync::CancellationToken::new(),
            Origin::Mcp,
        )
        .await?;
    outcome_value(outcome, None, false)
}

#[derive(Debug, Deserialize)]
struct RunIdParams {
    run_id: String,
}

async fn run_results(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: RunIdParams = from_params(params)?;
    let state = service.run_history_detail(&params.run_id).await?;
    to_value(&json!({
        "run_id": state.id,
        "status": state.status,
        "completed": state.completed,
        "total": state.total,
        "results": state.results,
    }))
}

async fn run_report(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: RunIdParams = from_params(params)?;
    let state = service.run_history_detail(&params.run_id).await?;
    let summary = state.summary();
    to_value(&json!({
        "run_id": state.id,
        "kind": state.kind,
        "status": state.status,
        "started_at_ms": state.started_at_ms,
        "finished_at_ms": state.finished_at_ms,
        "concurrency": state.concurrency,
        "total": state.total,
        "completed": state.completed,
        "summary": summary,
        "results": state.results,
    }))
}

#[derive(Debug, Deserialize)]
struct RunHistoryParams {
    #[serde(default)]
    limit: Option<usize>,
}

async fn run_history(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: RunHistoryParams = from_params(params)?;
    let runs = service.list_run_history(params.limit.unwrap_or(50)).await?;
    to_value(&json!({ "runs": runs }))
}

async fn run_history_detail(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: RunIdParams = from_params(params)?;
    let run = service.run_history_detail(&params.run_id).await?;
    to_value(&json!({
        "run": run,
        "responses_available_via": "history.detail using each result.history_id",
    }))
}

#[derive(Debug, Deserialize)]
struct ClearRunHistoryParams {
    confirm: bool,
}

async fn run_history_clear(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: ClearRunHistoryParams = from_params(params)?;
    service.clear_run_history(params.confirm).await?;
    to_value(&json!({ "cleared": true }))
}

#[derive(Debug, Deserialize)]
struct RerunFailedParams {
    run_id: String,
    #[serde(default)]
    environment_id: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    concurrency: Option<usize>,
    #[serde(default)]
    max_requests: Option<usize>,
    #[serde(default)]
    stop_on_error: bool,
    #[serde(default)]
    iterations: Option<usize>,
    #[serde(default)]
    delay_ms: Option<u64>,
    #[serde(default)]
    iteration_data: Option<Vec<HashMap<String, String>>>,
}

async fn rerun_failed(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: RerunFailedParams = from_params(params)?;
    let id = service
        .rerun_failed(
            &params.run_id,
            run_options(
                params.environment_id,
                params.timeout_ms,
                params.concurrency,
                params.max_requests,
                params.stop_on_error,
                params.iterations,
                params.delay_ms,
                params.iteration_data,
            ),
        )
        .await?;
    to_value(&service.run_state(&id)?)
}

fn run_cancel(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: RunIdParams = from_params(params)?;
    let state = service.cancel_run(&params.run_id)?;
    let cancelled = matches!(state.status.as_str(), "running" | "cancelled");
    to_value(&json!({
        "run_id": state.id,
        "status": state.status,
        "cancelled": cancelled,
    }))
}

#[derive(Debug, Deserialize)]
struct StartStreamParams {
    #[serde(flatten)]
    request: SendRawParams,
    #[serde(default)]
    max_events: Option<usize>,
    #[serde(default)]
    max_event_bytes: Option<usize>,
    #[serde(default)]
    auto_reconnect: bool,
}

fn start_stream(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: StartStreamParams = from_params(params)?;
    if params.request.include_secrets {
        return Err(ServiceError::Invalid(
            "SSE stream events are always redacted and cannot include secrets".to_owned(),
        ));
    }
    let max_events = params.max_events;
    let max_event_bytes = params.max_event_bytes;
    let environment_id = params.request.environment_id.clone();
    let timeout = params.request.timeout_ms.map(Duration::from_millis);
    let (raw, options) = raw_send_params(params.request)?;
    let state = service.start_stream(
        raw,
        options,
        crate::StreamStartOptions {
            environment_id,
            timeout,
            max_events: max_events.unwrap_or(rustman_http::DEFAULT_MAX_EVENTS),
            max_event_bytes: max_event_bytes.unwrap_or(rustman_http::DEFAULT_MAX_EVENT_BYTES),
            auto_reconnect: params.auto_reconnect,
        },
    )?;
    to_value(&state)
}

#[derive(Debug, Deserialize)]
struct PollStreamParams {
    stream_id: String,
    #[serde(default)]
    after: Option<u64>,
    #[serde(default)]
    limit: Option<usize>,
}

fn poll_stream(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: PollStreamParams = from_params(params)?;
    to_value(&service.poll_stream(
        &params.stream_id,
        params.after.unwrap_or(0),
        params.limit.unwrap_or(100),
    )?)
}

#[derive(Debug, Deserialize)]
struct StreamIdParams {
    stream_id: String,
}

fn cancel_stream(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: StreamIdParams = from_params(params)?;
    to_value(&service.cancel_stream(&params.stream_id)?)
}

// -- History comparison -----------------------------------------------------

#[derive(Debug, Deserialize)]
struct CompareResponsesParams {
    left: String,
    right: String,
    #[serde(default)]
    max_body_bytes: Option<usize>,
}

async fn compare_responses(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: CompareResponsesParams = from_params(params)?;
    service
        .compare_responses(&params.left, &params.right, params.max_body_bytes)
        .await
}

// -- Import and export ------------------------------------------------------

#[derive(Debug, Deserialize)]
struct ImportCurlParams {
    command: String,
    #[serde(default)]
    collection_id: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

async fn import_curl(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: ImportCurlParams = from_params(params)?;
    service
        .import_curl(
            &params.command,
            params.collection_id.as_deref(),
            params.name.as_deref(),
            Origin::Mcp,
        )
        .await
}

#[derive(Debug, Deserialize)]
struct ExportCurlParams {
    id: String,
    #[serde(default)]
    environment_id: Option<String>,
    #[serde(default)]
    include_secrets: bool,
}

fn export_curl(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: ExportCurlParams = from_params(params)?;
    let command = service.export_curl(
        &params.id,
        params.environment_id.as_deref(),
        params.include_secrets,
    )?;
    Ok(json!({"command": command}))
}

#[derive(Debug, Deserialize)]
struct ImportDocumentParams {
    #[serde(alias = "document", alias = "json")]
    body: String,
    #[serde(default)]
    collection_id: Option<String>,
}

async fn import_postman(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: ImportDocumentParams = from_params(params)?;
    let summary = service
        .import_postman(&params.body, params.collection_id.as_deref(), Origin::Mcp)
        .await?;
    to_value(&summary)
}

#[derive(Debug, Deserialize)]
struct ExportCollectionParams {
    collection_id: String,
    #[serde(default)]
    include_secrets: bool,
}

fn export_postman(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: ExportCollectionParams = from_params(params)?;
    Ok(json!({
        "json": service.export_postman(&params.collection_id, params.include_secrets)?
    }))
}

async fn import_openapi(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: ImportDocumentParams = from_params(params)?;
    let summary = service
        .import_openapi(&params.body, params.collection_id.as_deref(), Origin::Mcp)
        .await?;
    to_value(&summary)
}

fn export_openapi(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: ExportCollectionParams = from_params(params)?;
    service.export_openapi(&params.collection_id, params.include_secrets)
}

// -- Diagnostics ------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct CompareEnvironmentsParams {
    left: String,
    right: String,
    #[serde(default)]
    include_secrets: bool,
}

fn compare_environments(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: CompareEnvironmentsParams = from_params(params)?;
    service.compare_environments(&params.left, &params.right, params.include_secrets)
}

#[derive(Debug, Deserialize)]
struct ValidateOpenApiParams {
    document: String,
}

fn validate_openapi(params: Value) -> Result<Value, ServiceError> {
    let params: ValidateOpenApiParams = from_params(params)?;
    Ok(crate::validate_openapi(&params.document))
}

#[derive(Debug, Deserialize)]
struct CheckSchemaParams {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    environment_id: Option<String>,
    schema: Value,
}

async fn check_schema(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: CheckSchemaParams = from_params(params)?;
    service
        .check_api_schema(
            params.id.as_deref(),
            params.url.as_deref(),
            params.environment_id.as_deref(),
            &params.schema,
        )
        .await
}

#[derive(Debug, Deserialize)]
struct GenerateTestsParams {
    id: String,
}

fn generate_tests(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: GenerateTestsParams = from_params(params)?;
    service.generate_test_cases(&params.id)
}

#[derive(Debug, Default, Deserialize)]
struct AnalyzeParams {
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    history_id: Option<String>,
    #[serde(default)]
    include_secrets: bool,
}

async fn analyze(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: AnalyzeParams = from_params(params)?;
    service.allow_secrets(params.include_secrets)?;
    service
        .analyze_response(
            params.request_id.as_deref(),
            params.history_id.as_deref(),
            params.include_secrets,
        )
        .await
}

#[derive(Debug, Deserialize)]
struct BenchmarkParams {
    id: String,
    #[serde(default)]
    iterations: Option<usize>,
    #[serde(default)]
    environment_id: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    confirm: bool,
}

async fn benchmark(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: BenchmarkParams = from_params(params)?;
    service
        .benchmark_request(
            &params.id,
            params.iterations.unwrap_or(5),
            params.environment_id.as_deref(),
            params.timeout_ms,
            params.confirm,
        )
        .await
}

#[derive(Debug, Deserialize)]
struct LoadTestParams {
    id: String,
    #[serde(default)]
    requests: Option<usize>,
    #[serde(default)]
    concurrency: Option<usize>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    environment_id: Option<String>,
    #[serde(default)]
    confirm: bool,
}

async fn load_test(service: &Service, params: Value) -> Result<Value, ServiceError> {
    let params: LoadTestParams = from_params(params)?;
    service
        .run_load_test(
            &params.id,
            params.requests.unwrap_or(20),
            params.concurrency.unwrap_or(4),
            params.timeout_ms,
            params.environment_id.as_deref(),
            params.confirm,
        )
        .await
}

fn from_params<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, ServiceError> {
    if params.is_null() {
        return serde_json::from_value(Value::Object(Default::default()))
            .map_err(|e| ServiceError::Invalid(format!("invalid arguments: {e}")));
    }
    serde_json::from_value(params)
        .map_err(|e| ServiceError::Invalid(format!("invalid arguments: {e}")))
}

#[cfg(test)]
mod tests {
    use rustman_core::domain::group::Group;
    use rustman_core::store::Workspace;
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn imported_postman_metadata_is_private_in_rpc_output() {
        let service = Service::in_memory(crate::ServiceSettings {
            permission: crate::PermissionMode::FullAccess,
            ..crate::ServiceSettings::default()
        })
        .unwrap();
        let mut imported = rustman_testkit::sample_collection();
        imported.collection.postman =
            serde_json::from_value(json!({"info": {"x-private": "private-collection"}})).unwrap();
        let folder = &mut imported.groups[0].groups[0];
        folder.postman = serde_json::from_value(json!({"x-private": "private-folder"})).unwrap();
        folder.requests[0].postman =
            serde_json::from_value(json!({"item": {"x-private": "private-request"}})).unwrap();
        let id = imported.collection.id.clone();
        let old_group_id = imported.groups[0].groups[0].id.clone();
        let request_id = imported.groups[0].groups[0].requests[0].id.clone();
        service
            .import_outcome(vec![imported].into(), None, Origin::Mcp)
            .await
            .unwrap();
        for (method, params) in [
            ("workspace.snapshot", json!({})),
            ("collections.list", json!({})),
            ("collections.get", json!({"id": id})),
            ("collections.update", json!({"id": id, "name": "Renamed"})),
            ("groups.list", json!({"collection_id": id})),
        ] {
            let result = dispatch(&service, method, params).await.unwrap();
            assert!(
                !result.to_string().contains("x-private"),
                "{method}: {result}"
            );
        }
        let group_id = service
            .list_groups(Some(&id))
            .iter()
            .find(|group| group.postman.is_some())
            .map(|group| group.id.clone())
            .unwrap()
            .clone();
        assert_ne!(group_id, old_group_id);
        let new_request_id = service
            .list_groups(Some(&id))
            .into_iter()
            .find(|group| group.id == group_id)
            .and_then(|group| {
                service
                    .list_requests(&RequestFilter {
                        group_id: Some(group.id),
                        ..RequestFilter::default()
                    })
                    .first()
                    .map(|request| request.id.clone())
            })
            .unwrap();
        assert_ne!(new_request_id, request_id);
        let renamed = dispatch(
            &service,
            "groups.update",
            json!({"id": group_id, "name": "Renamed"}),
        )
        .await
        .unwrap();
        assert!(!renamed.to_string().contains("x-private"));

        let result = dispatch(
            &service,
            "collections.get",
            json!({"id": id, "include_secrets": true}),
        )
        .await
        .unwrap()
        .to_string();
        for private in ["private-collection", "private-folder", "private-request"] {
            assert!(result.contains(private), "missing {private}: {result}");
        }
    }

    #[tokio::test]
    async fn clear_history_needs_only_confirmation() {
        let service = Service::in_memory(crate::ServiceSettings::default()).unwrap();
        let result = dispatch(&service, "history.clear", json!({"confirm": true}))
            .await
            .unwrap();
        assert_eq!(result, json!({"cleared": true}));
    }

    #[tokio::test]
    async fn deleting_a_variable_requires_confirmation() {
        let service = Service::in_memory(crate::ServiceSettings::default()).unwrap();
        let environment = service
            .create_environment(
                "test",
                [("token".to_owned(), "secret".to_owned())].into(),
                Origin::Mcp,
            )
            .await
            .unwrap();
        let params = json!({"environment_id": environment.id, "name": "token"});
        let error = dispatch(&service, "environments.delete_variable", params.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code(), "confirmation_required");

        dispatch(
            &service,
            "environments.delete_variable",
            json!({
                "environment_id": environment.id,
                "name": "token",
                "confirm": true
            }),
        )
        .await
        .unwrap();
        assert!(
            service
                .get_environment(&environment.id)
                .unwrap()
                .variables
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_variable_set_as_secret_stays_masked_by_default() {
        let service = Service::in_memory(crate::ServiceSettings::default()).unwrap();
        let environment = dispatch(
            &service,
            "environments.create",
            json!({"name": "test", "variables": {}}),
        )
        .await
        .unwrap();
        let environment_id = environment["id"].as_str().unwrap();
        dispatch(
            &service,
            "environments.set_variable",
            json!({
                "environment_id": environment_id,
                "name": "login",
                "value": "opaque-login-value",
                "secret": true
            }),
        )
        .await
        .unwrap();

        let stored = service.get_environment(environment_id).unwrap();
        assert_eq!(
            stored.variables.get("login").map(String::as_str),
            Some("opaque-login-value")
        );
        assert!(stored.secret_keys.contains("login"));

        let listed = dispatch(
            &service,
            "environments.variables",
            json!({"id": environment_id, "include_secrets": false}),
        )
        .await
        .unwrap();
        assert!(!listed.to_string().contains("opaque-login-value"));
    }

    #[tokio::test]
    async fn cookie_tools_mask_values_and_require_confirmation_to_delete() {
        let service = Service::in_memory(crate::ServiceSettings::default()).unwrap();
        let cookie = dispatch(
            &service,
            "cookies.set",
            json!({
                "origin_url": "https://api.example.test/login",
                "set_cookie": concat!(
                    "sid=",
                    "opaque-cookie-value",
                    "; Path=/; Secure; HttpOnly; Max-Age=3600"
                )
            }),
        )
        .await
        .unwrap();
        assert_eq!(cookie["value"], "***");
        assert!(!cookie.to_string().contains("opaque-cookie-value"));
        assert_eq!(service.cookie_records()[0].value, "opaque-cookie-value");

        let listed = dispatch(&service, "cookies.list", json!({})).await.unwrap();
        assert_eq!(listed["cookies"][0]["value"], "***");
        assert!(!listed.to_string().contains("opaque-cookie-value"));

        let delete = json!({
            "domain": "api.example.test",
            "path": "/",
            "name": "sid"
        });
        let error = dispatch(&service, "cookies.delete", delete.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code(), "confirmation_required");
        let mut confirmed = delete;
        confirmed["confirm"] = json!(true);
        assert_eq!(
            dispatch(&service, "cookies.delete", confirmed)
                .await
                .unwrap(),
            json!({"deleted": true})
        );
        assert!(service.cookie_records().is_empty());

        dispatch(
            &service,
            "cookies.set",
            json!({
                "origin_url": "https://api.example.test/",
                "set_cookie": "other=value; Path=/; Max-Age=3600"
            }),
        )
        .await
        .unwrap();
        let error = dispatch(&service, "cookies.clear", json!({}))
            .await
            .unwrap_err();
        assert_eq!(error.code(), "confirmation_required");
        assert_eq!(
            dispatch(&service, "cookies.clear", json!({"confirm": true}))
                .await
                .unwrap(),
            json!({"cleared": true})
        );
        assert!(service.cookie_records().is_empty());
    }

    #[test]
    fn a_cyclic_group_tree_is_bounded() {
        let group = |id: &str, parent: &str| Group {
            id: id.to_owned(),
            parent_id: parent.to_owned(),
            parent_is_collection: false,
            name: id.to_owned(),
            sort_order: 0,
            postman: None,
        };
        let workspace = Workspace {
            groups: vec![group("a", "b"), group("b", "a")],
            ..Workspace::default()
        };
        let ids = crate::workspace::group_subtree(&workspace, "a");
        assert_eq!(ids.len(), 2);
        assert!(ids.contains("a") && ids.contains("b"));
    }

    #[test]
    fn history_bodies_are_cut_on_a_character_boundary() {
        let mut text = "界".repeat(100_000);
        truncate_text(&mut text, DEFAULT_VIEW_BYTES);
        assert!(text.len() <= DEFAULT_VIEW_BYTES);
        assert!(text.is_char_boundary(text.len()));
    }

    #[test]
    fn raw_body_type_names_include_xml_and_html() {
        assert_eq!(parse_body_type("xml").unwrap(), BodyType::Xml);
        assert_eq!(parse_body_type("html").unwrap(), BodyType::Html);
        assert_eq!(parse_body_type("json").unwrap(), BodyType::Json);
    }
}

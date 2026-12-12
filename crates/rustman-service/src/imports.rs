//! Import and export built on `rustman-formats`, plus OpenAPI export.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use rustman_core::domain::collection::{Collection, SavedRequest};
use rustman_core::domain::group::Group;
use rustman_core::domain::model::{Auth, Request};
use rustman_core::domain::request::{
    AuthType, BodyType, FormField, FormFieldType, HttpMethod, KeyValue,
};
use rustman_core::store::Change;
use rustman_formats::import::{ExportOptions, FormatRegistry, ImportOutcome, PostmanReport};
use serde::Serialize;
use serde_json::{Value, json};

use crate::error::ServiceError;
use crate::policy::Action;
use crate::service::{Origin, Service, WorkspaceSnapshot};

fn used_ids(snapshot: &WorkspaceSnapshot) -> HashSet<String> {
    snapshot
        .workspace
        .collections
        .iter()
        .map(|collection| collection.id.clone())
        .chain(
            snapshot
                .workspace
                .groups
                .iter()
                .map(|group| group.id.clone()),
        )
        .chain(
            snapshot
                .workspace
                .requests
                .iter()
                .map(|request| request.id.clone()),
        )
        .collect()
}

fn imported_row(key: impl Into<String>, value: impl Into<String>) -> KeyValue {
    KeyValue {
        id: uuid::Uuid::new_v4().to_string(),
        key: key.into(),
        value: value.into(),
        enabled: true,
    }
}

/// What an import added.
#[derive(Debug, Clone, Serialize)]
pub struct ImportSummary {
    pub collections: Vec<String>,
    pub requests: usize,
    pub groups: usize,
    pub environments: usize,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub postman_report: Option<PostmanReport>,
}

fn new_collection(name: &str) -> Collection {
    Collection {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.to_owned(),
        created_at: i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_millis()),
        )
        .unwrap_or(i64::MAX),
        source: None,
        postman: None,
    }
}

impl Service {
    /// Inserts an import. Every id is regenerated so an import never
    /// overwrites existing work, and a target collection appends new folders
    /// and requests under it.
    pub async fn import_outcome(
        &self,
        outcome: ImportOutcome,
        target_collection: Option<&str>,
        origin: Origin,
    ) -> Result<ImportSummary, ServiceError> {
        self.authorize(Action::Write, false)?;
        if let Some(id) = target_collection {
            self.get_collection(id)?;
        }
        let mut changes = Vec::new();
        let mut summaries = Vec::new();
        let mut requests = 0;
        let mut groups = 0;
        let existing = self.snapshot();
        let mut used_ids = used_ids(&existing);

        for environment in outcome.environments {
            let mut environment = environment;
            environment.is_active = false;
            if used_ids.contains(&environment.id) {
                environment.id = uuid::Uuid::new_v4().to_string();
            }
            used_ids.insert(environment.id.clone());
            changes.push(Change::PutEnvironment(environment));
        }

        for imported in outcome.collections {
            let collection_id = match target_collection {
                Some(target) => target.to_owned(),
                None => {
                    let mut collection = imported.collection.clone();
                    if used_ids.contains(&collection.id) {
                        collection.id = uuid::Uuid::new_v4().to_string();
                    }
                    used_ids.insert(collection.id.clone());
                    let id = collection.id.clone();
                    summaries.push(collection.name.clone());
                    changes.push(Change::PutCollection(collection));
                    id
                }
            };
            let mut group_ids: HashMap<String, String> = HashMap::new();
            for group in imported.all_groups() {
                group_ids.insert(group.id.clone(), uuid::Uuid::new_v4().to_string());
            }
            for group in imported.all_groups() {
                let id = group_ids[&group.id].clone();
                let (parent_id, parent_is_collection) =
                    if let Some(parent_id) = group_ids.get(&group.parent_id) {
                        (parent_id.clone(), false)
                    } else {
                        (collection_id.clone(), true)
                    };
                changes.push(Change::AddGroup(Group {
                    id,
                    parent_id,
                    parent_is_collection,
                    name: group.name.clone(),
                    sort_order: group.sort_order,
                    postman: group.postman.clone(),
                }));
                groups += 1;
            }
            for request in imported.all_requests() {
                let mut request = request.clone();
                request.id = uuid::Uuid::new_v4().to_string();
                request.collection_id.clone_from(&collection_id);
                request.group_id = request
                    .group_id
                    .as_ref()
                    .and_then(|id| group_ids.get(id))
                    .cloned();
                changes.push(Change::PutRequest(Box::new(request)));
                requests += 1;
            }
        }
        let mut warnings = outcome.warnings;
        let mut postman_report = outcome.postman_report;
        if target_collection.is_some()
            && let Some(report) = &mut postman_report
            && report.requests + report.folders > 0
        {
            report.compatibility = rustman_formats::import::PostmanCompatibility::Partial;
            warnings.push("Importing into an existing collection leaves the target collection's metadata in place. Import as a new collection to retain the source collection's metadata".to_owned());
        }
        let environments = changes
            .iter()
            .filter(|change| matches!(change, Change::PutEnvironment(_)))
            .count();
        self.apply(changes, origin).await?;
        Ok(ImportSummary {
            collections: summaries,
            requests,
            groups,
            environments,
            warnings,
            postman_report,
        })
    }

    /// A cURL (or HTTPie export) command as one saved request.
    pub async fn import_curl(
        &self,
        command: &str,
        collection_id: Option<&str>,
        name: Option<&str>,
        origin: Origin,
    ) -> Result<Value, ServiceError> {
        self.authorize(Action::Write, false)?;
        let parsed = rustman_formats::curl::parse(command);
        let url = parsed
            .url
            .clone()
            .ok_or_else(|| ServiceError::Invalid("the command has no URL to import".to_owned()))?;
        let collection_id = match collection_id {
            Some(id) => {
                self.get_collection(id)?;
                id.to_owned()
            }
            None => {
                let collection = new_collection("cURL imports");
                let id = collection.id.clone();
                self.apply(vec![Change::PutCollection(collection)], origin)
                    .await?;
                id
            }
        };
        let name = name.map_or_else(
            || {
                let trimmed = url.trim_end_matches('/');
                trimmed
                    .rsplit('/')
                    .next()
                    .filter(|part| !part.is_empty())
                    .unwrap_or("Imported request")
                    .to_owned()
            },
            str::to_owned,
        );
        let mut request = SavedRequest::new_in(collection_id, name);
        request.method = parsed
            .method
            .as_deref()
            .and_then(|method| HttpMethod::from_str(method).ok())
            .unwrap_or(if parsed.body.is_some() || !parsed.form.is_empty() {
                HttpMethod::Post
            } else {
                HttpMethod::Get
            });
        request.url = url;
        if let Some((user, pass)) = parsed.digest {
            request.auth_type = AuthType::Digest;
            request.digest_user = user;
            request.digest_pass = pass;
        }
        if let Some((user, pass, domain)) = parsed.ntlm {
            request.auth_type = AuthType::Ntlm;
            request.ntlm_user = user;
            request.ntlm_pass = pass;
            request.ntlm_domain = domain;
        }
        request.headers = parsed
            .header
            .iter()
            .map(|(key, value)| imported_row(key, value))
            .collect();
        if !parsed.urlencoded_fields.is_empty() {
            request.body_type = BodyType::UrlEncoded;
            request.form_data_fields = parsed
                .urlencoded_fields
                .into_iter()
                .map(|field| FormField {
                    id: uuid::Uuid::new_v4().to_string(),
                    key: field.key,
                    value: field.value,
                    field_type: FormFieldType::Text,
                    enabled: true,
                    file_name: None,
                    file_data: None,
                    mime_type: None,
                })
                .collect();
        } else if let Some(body) = parsed.body {
            request.body = body;
            request.body_type = if request.headers.iter().any(|header| {
                header.key.eq_ignore_ascii_case("content-type")
                    && header.value.to_ascii_lowercase().contains("json")
            }) {
                BodyType::Json
            } else {
                BodyType::Text
            };
        } else if !parsed.form.is_empty() {
            request.body_type = BodyType::FormData;
        }
        request.cookies = parsed
            .cookies
            .into_iter()
            .map(|(key, value)| imported_row(key, value))
            .collect();
        self.apply(vec![Change::PutRequest(Box::new(request.clone()))], origin)
            .await?;
        Ok(json!({
            "request": crate::redact::request_for_output(&request, false),
            "notes": parsed.notes,
        }))
    }

    /// A saved request as a cURL command with the environment resolved.
    pub fn export_curl(
        &self,
        id: &str,
        environment_id: Option<&str>,
        include_secrets: bool,
    ) -> Result<String, ServiceError> {
        self.authorize(Action::Read, false)?;
        if include_secrets {
            self.allow_secrets(true)?;
        }
        let saved = self.get_request(id)?;
        let saved = if include_secrets {
            saved
        } else {
            crate::redact::request_for_output(&saved, false)
        };
        let environment = match environment_id {
            Some(id) => Some(self.get_environment(id)?),
            None => self.active_environment(),
        }
        .map(|env| crate::redact::environment_for_output(&env, include_secrets));
        let model = Request::from(saved);
        let mut resolved = model.resolve(environment.as_ref());
        // Even a variable without a secret marker is a credential in this field.
        if !include_secrets && let Auth::Digest { pass, .. } = &mut resolved.auth {
            crate::redact::mask(pass);
        }
        rustman_formats::curl::export(&resolved).map_err(ServiceError::Invalid)
    }

    pub async fn import_postman(
        &self,
        document: &str,
        target_collection: Option<&str>,
        origin: Origin,
    ) -> Result<ImportSummary, ServiceError> {
        let (_, outcome) = FormatRegistry::standard()
            .import_with_format(document)
            .map_err(ServiceError::Invalid)?;
        if outcome.postman_report.is_none() {
            return Err(ServiceError::Invalid(
                "Expected a Postman collection or environment".to_owned(),
            ));
        }
        self.import_outcome(outcome, target_collection, origin)
            .await
    }

    pub fn export_postman(
        &self,
        collection_id: &str,
        include_secrets: bool,
    ) -> Result<String, ServiceError> {
        self.authorize(Action::Read, false)?;
        if include_secrets {
            self.allow_secrets(true)?;
        }
        let tree = self.collection_tree(collection_id)?;
        Ok(rustman_formats::import::postman::export(
            &tree,
            ExportOptions { include_secrets },
        ))
    }

    pub async fn import_openapi(
        &self,
        document: &str,
        target_collection: Option<&str>,
        origin: Origin,
    ) -> Result<ImportSummary, ServiceError> {
        let outcome =
            rustman_formats::import::swagger::import(document).map_err(ServiceError::Invalid)?;
        self.import_outcome(outcome, target_collection, origin)
            .await
    }

    /// A deliberately small OpenAPI 3.0 view of a collection: one operation
    /// per request, parameter rows and a JSON body example.
    pub fn export_openapi(
        &self,
        collection_id: &str,
        include_secrets: bool,
    ) -> Result<Value, ServiceError> {
        self.authorize(Action::Read, false)?;
        if include_secrets {
            self.allow_secrets(true)?;
        }
        let tree = self.collection_tree(collection_id)?;
        let mut paths = serde_json::Map::new();
        for request in tree.all_requests() {
            let request = if include_secrets {
                request.clone()
            } else {
                crate::redact::request_for_output(request, false)
            };
            let path = url_path(&request.url);
            let method = request.method.to_string().to_ascii_lowercase();
            let mut operation = serde_json::Map::new();
            operation.insert("summary".to_owned(), json!(request.name));
            operation.insert("operationId".to_owned(), json!(slug(&request.name)));
            let mut parameters = Vec::new();
            for param in &request.params {
                if !param.enabled || param.key.is_empty() {
                    continue;
                }
                parameters.push(json!({
                    "name": param.key,
                    "in": "query",
                    "required": false,
                    "schema": {"type": "string"},
                    "example": param.value,
                }));
            }
            for header in &request.headers {
                if !header.enabled || header.key.is_empty() {
                    continue;
                }
                parameters.push(json!({
                    "name": header.key,
                    "in": "header",
                    "required": false,
                    "schema": {"type": "string"},
                    "example": header.value,
                }));
            }
            if !parameters.is_empty() {
                operation.insert("parameters".to_owned(), Value::Array(parameters));
            }
            if !request.body.is_empty() {
                operation.insert(
                    "requestBody".to_owned(),
                    json!({
                        "content": {
                            "application/json": {
                                "example": serde_json::from_str::<Value>(&request.body)
                                    .unwrap_or_else(|_| json!(request.body))
                            }
                        }
                    }),
                );
            }
            operation.insert(
                "responses".to_owned(),
                json!({"200": {"description": "Successful response"}}),
            );
            let entry = paths
                .entry(path)
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
            if let Value::Object(entry) = entry {
                entry.insert(method, Value::Object(operation));
            }
        }
        Ok(json!({
            "openapi": "3.0.3",
            "info": {"title": tree.collection.name, "version": "1.0.0"},
            "paths": Value::Object(paths),
        }))
    }
}

fn url_path(url: &str) -> String {
    if let Ok(parsed) = reqwest::Url::parse(url)
        && !parsed.path().is_empty()
    {
        return parsed.path().to_owned();
    }
    if url.starts_with('/') {
        return url
            .split(['?', '#'])
            .next()
            .filter(|path| !path.is_empty())
            .unwrap_or("/")
            .to_owned();
    }
    if let Some(rest) = url.split("://").nth(1) {
        let rest = rest.split(['?', '#']).next().unwrap_or(rest);
        if let Some((_, path)) = rest.split_once('/') {
            return format!("/{path}");
        }
    }
    "/".to_owned()
}

fn slug(name: &str) -> String {
    let mut out = String::new();
    for character in name.chars() {
        if character.is_ascii_alphanumeric() {
            out.push(character.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_owned()
}

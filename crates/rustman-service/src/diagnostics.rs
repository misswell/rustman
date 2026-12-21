//! Response diffing, schema checks, response analysis and bounded load tests.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use rustman_core::domain::environment::AppEnvironment;
use rustman_core::domain::response::HttpResponse;
use rustman_core::script::{ScriptHost, ScriptInput, ScriptResponse};
use rustman_core::store::Change;
use rustman_script::Engine;
use serde_json::{Value, json};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::error::ServiceError;
use crate::policy::Action;
use crate::service::{Origin, RawRequest, SendRequestOptions, Service};

const MAX_DIFF_BYTES: usize = 10_000_000;

/// The pieces of a response a diff can compare.
#[derive(Debug, Clone)]
struct Comparable {
    label: String,
    method: String,
    url: String,
    status: Option<u16>,
    duration_ms: u64,
    headers: HashMap<String, String>,
    body: String,
    body_available: bool,
}

impl Service {
    async fn comparable(
        &self,
        reference: &str,
        max_body: usize,
    ) -> Result<Comparable, ServiceError> {
        if let Some(request_id) = reference.strip_prefix("last:") {
            let response =
                self.last_response(request_id)
                    .ok_or_else(|| ServiceError::NotFound {
                        kind: "kept response",
                        id: request_id.to_owned(),
                    })?;
            let request = self.get_request(request_id)?;
            let body = crate::redact::redact_json_text(&response.body).map(|(body, _)| body);
            return Ok(Comparable {
                label: reference.to_owned(),
                method: request.method.to_string(),
                url: request.url,
                status: Some(response.status),
                duration_ms: response.duration_ms,
                headers: safe_headers(&response.headers),
                body: body
                    .as_deref()
                    .map_or_else(String::new, |body| cut(body, max_body)),
                body_available: body.is_some(),
            });
        }
        let entry = self.history_detail(reference).await?;
        let snapshot = entry.response.as_ref();
        let body = snapshot
            .and_then(|snapshot| crate::redact::redact_json_text(&snapshot.body))
            .map(|(body, _)| body);
        Ok(Comparable {
            label: reference.to_owned(),
            method: entry.method,
            url: entry.url,
            status: u16::try_from(entry.status).ok(),
            duration_ms: u64::try_from(entry.duration_ms).unwrap_or(0),
            headers: match snapshot {
                Some(snapshot) => safe_headers(&snapshot.headers),
                None => HashMap::new(),
            },
            body: body
                .as_deref()
                .map_or_else(String::new, |body| cut(body, max_body)),
            body_available: body.is_some(),
        })
    }

    pub async fn compare_responses(
        &self,
        left: &str,
        right: &str,
        max_body: Option<usize>,
    ) -> Result<Value, ServiceError> {
        self.authorize(Action::Read, false)?;
        let cap = max_body.unwrap_or(256 * 1024).clamp(1, MAX_DIFF_BYTES);
        let left = self.comparable(left, cap).await?;
        let right = self.comparable(right, cap).await?;
        let body_equal =
            (left.body_available && right.body_available).then(|| left.body == right.body);
        let (first_difference, diff) = if body_equal == Some(false) {
            diff_lines(&left.body, &right.body)
        } else {
            (None, Vec::new())
        };
        Ok(json!({
            "left": {"label": left.label, "method": left.method,
                     "url": rustman_core::secrets::redact_url(&left.url),
                     "status": left.status, "duration_ms": left.duration_ms,
                     "body_available": left.body_available},
            "right": {"label": right.label, "method": right.method,
                      "url": rustman_core::secrets::redact_url(&right.url),
                      "status": right.status, "duration_ms": right.duration_ms,
                      "body_available": right.body_available},
            "status_equal": left.status == right.status,
            "url_equal": left.url == right.url,
            "method_equal": left.method == right.method,
            "body_equal": body_equal,
            "header_changes": header_changes(&left.headers, &right.headers),
            "first_difference_line": first_difference,
            "diff": diff,
        }))
    }

    pub fn compare_environments(
        &self,
        left: &str,
        right: &str,
        include_secrets: bool,
    ) -> Result<Value, ServiceError> {
        self.authorize(Action::Read, false)?;
        if include_secrets {
            self.allow_secrets(true)?;
        }
        let left = self.environment_view(left, include_secrets)?;
        let right = self.environment_view(right, include_secrets)?;
        let keys: HashSet<&str> = left
            .variables
            .keys()
            .chain(right.variables.keys())
            .map(String::as_str)
            .collect();
        let mut only_left = Vec::new();
        let mut only_right = Vec::new();
        let mut changed = Vec::new();
        let mut same = 0;
        let mut keys: Vec<&str> = keys.into_iter().collect();
        keys.sort_unstable();
        for key in keys {
            match (left.variables.get(key), right.variables.get(key)) {
                (Some(a), Some(b)) if a == b => same += 1,
                (Some(a), Some(b)) => changed.push(json!({"key": key, "left": a, "right": b})),
                (Some(a), None) => only_left.push(json!({"key": key, "value": a})),
                (None, Some(b)) => only_right.push(json!({"key": key, "value": b})),
                (None, None) => {}
            }
        }
        Ok(json!({
            "left": {"id": left.id, "name": left.name, "active": left.is_active},
            "right": {"id": right.id, "name": right.name, "active": right.is_active},
            "same": same,
            "only_left": only_left,
            "only_right": only_right,
            "changed": changed,
        }))
    }

    pub async fn check_api_schema(
        &self,
        id: Option<&str>,
        url: Option<&str>,
        environment_id: Option<&str>,
        schema: &Value,
    ) -> Result<Value, ServiceError> {
        self.authorize(Action::Send, false)?;
        let response = match (id, url) {
            (Some(id), None) => {
                self.send_request(
                    id,
                    SendRequestOptions {
                        environment_id: environment_id.map(str::to_owned),
                        record_history: false,
                        ..SendRequestOptions::default()
                    },
                    CancellationToken::new(),
                    Origin::Mcp,
                )
                .await?
                .response
            }
            (None, Some(url)) => {
                self.send_raw(
                    RawRequest {
                        url: url.to_owned(),
                        ..RawRequest::default()
                    },
                    SendRequestOptions {
                        environment_id: environment_id.map(str::to_owned),
                        record_history: false,
                        ..SendRequestOptions::default()
                    },
                    CancellationToken::new(),
                    Origin::Mcp,
                )
                .await?
                .response
            }
            _ => {
                return Err(ServiceError::Invalid(
                    "pass exactly one of id or url".to_owned(),
                ));
            }
        };
        if let Some(error) = &response.error {
            return Err(ServiceError::Transport(error.clone()));
        }
        let value: Value = serde_json::from_str(&response.body).map_err(|error| {
            ServiceError::Invalid(format!("the response body isn't JSON: {error}"))
        })?;
        let mut errors = Vec::new();
        validate_schema(&value, schema, "$", &mut errors);
        Ok(json!({
            "valid": errors.is_empty(),
            "status": response.status,
            "errors": errors,
        }))
    }

    pub fn generate_test_cases(&self, id: &str) -> Result<Value, ServiceError> {
        self.authorize(Action::Read, false)?;
        let request = self.get_request(id)?;
        let response = self.last_response(id);
        let mut lines = Vec::new();
        if let Some(response) = &response {
            lines.push(format!(
                "test(\"status is {}\", response.status == {})",
                response.status, response.status
            ));
            if let Some(content_type) = response
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                .map(|(_, value)| value.as_str())
            {
                lines.push(format!(
                    "test(\"content type is {}\", contains(header(\"content-type\"), {}))",
                    content_type.replace('"', ""),
                    json!(content_type)
                ));
            }
            if let Ok(json) = serde_json::from_str::<Value>(&response.body) {
                collect_assertions("response.json()", &json, &mut lines);
            }
        } else {
            lines.push(
                "test(\"successful status\", response.status >= 200 && response.status < 400)"
                    .to_owned(),
            );
        }
        let script = lines.join("\n");
        let input = response.as_ref().map_or_else(
            || ScriptInput {
                response: Some(ScriptResponse {
                    status: 200,
                    body: String::new(),
                }),
                ..ScriptInput::default()
            },
            |response| ScriptInput {
                headers: response
                    .headers
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                response: Some(ScriptResponse {
                    status: response.status,
                    body: response.body.clone(),
                }),
                ..ScriptInput::default()
            },
        );
        let validation = Engine.run(&script, input).map_or_else(
            |error| json!({"ran": true, "error": error.to_string(), "tests": [], "failed": 0}),
            |effects| {
                let tests: Vec<_> = effects
                    .into_iter()
                    .filter_map(|effect| match effect {
                        rustman_core::script::Effect::Test { name, passed } => {
                            Some(json!({"name": name, "passed": passed}))
                        }
                        _ => None,
                    })
                    .collect();
                let failed = tests
                    .iter()
                    .filter(|test| test.get("passed").and_then(Value::as_bool) != Some(true))
                    .count();
                json!({"ran": true, "error": null, "tests": tests, "failed": failed})
            },
        );
        Ok(json!({
            "request_id": request.id,
            "request_name": request.name,
            "based_on_last_response": response.is_some(),
            "tests": lines,
            "test_script": script,
            "validation": validation,
            "current_test_script": request.test_script,
        }))
    }

    pub async fn analyze_response(
        &self,
        request_id: Option<&str>,
        history_id: Option<&str>,
        include_secrets: bool,
    ) -> Result<Value, ServiceError> {
        self.authorize(Action::Read, false)?;
        if let Some(id) = request_id {
            let request = self.get_request(id)?;
            let response = self
                .last_response(id)
                .ok_or_else(|| ServiceError::NotFound {
                    kind: "kept response",
                    id: id.to_owned(),
                })?;
            if let Some(error) = &response.error {
                return Ok(json!({
                    "request": {"id": id, "name": request.name, "method": request.method.to_string(),
                                "url": rustman_core::secrets::redact_url(&request.url)},
                    "error": error,
                }));
            }
            return Ok(json!({
                "request": {"id": id, "name": request.name, "method": request.method.to_string(),
                            "url": rustman_core::secrets::redact_url(&request.url)},
                "response": summarize_response(&response, include_secrets),
            }));
        }
        if let Some(id) = history_id {
            let entry = self.history_detail(id).await?;
            let response = entry.response.as_ref().map(|snapshot| {
                let (response, masking) =
                    crate::redact::history_response_for_output(snapshot, include_secrets);
                (summarize_response(&response, include_secrets), masking)
            });
            return Ok(json!({
                "history": {"id": entry.id, "method": entry.method,
                            "url": rustman_core::secrets::redact_url(&entry.url),
                            "status": entry.status, "duration_ms": entry.duration_ms,
                            "request_name": entry.request.name},
                "response": response.as_ref().map(|(summary, _)| summary.clone()),
                "response_redacted": response.as_ref().map(|(_, masking)| *masking),
                "note": if response.is_none() {
                    Some("This history entry predates response snapshots. Send the request again or use get_last_response.")
                } else {
                    None
                },
            }));
        }
        Err(ServiceError::Invalid(
            "pass request_id or history_id".to_owned(),
        ))
    }

    pub async fn benchmark_request(
        &self,
        id: &str,
        iterations: usize,
        environment_id: Option<&str>,
        timeout_ms: Option<u64>,
        confirm: bool,
    ) -> Result<Value, ServiceError> {
        self.authorize(Action::LoadTest, confirm)?;
        let iterations = iterations.clamp(1, 100);
        let mut durations = Vec::with_capacity(iterations);
        let mut status_counts: HashMap<String, usize> = HashMap::new();
        let mut errors = Vec::new();
        let started = Instant::now();
        for _ in 0..iterations {
            let began = Instant::now();
            let outcome = self
                .send_request(
                    id,
                    SendRequestOptions {
                        environment_id: environment_id.map(str::to_owned),
                        timeout: timeout_ms.map(std::time::Duration::from_millis),
                        record_history: false,
                        ..SendRequestOptions::default()
                    },
                    CancellationToken::new(),
                    Origin::Mcp,
                )
                .await;
            durations.push(u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX));
            match outcome {
                Ok(outcome) => {
                    let key = outcome.response.error.map_or_else(
                        || outcome.response.status.to_string(),
                        |error| {
                            errors.push(error);
                            "error".to_owned()
                        },
                    );
                    *status_counts.entry(key).or_default() += 1;
                }
                Err(error) => {
                    errors.push(error.to_string());
                    *status_counts.entry("error".to_owned()).or_default() += 1;
                }
            }
        }
        Ok(json!({
            "iterations": iterations,
            "elapsed_ms": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "status_counts": status_counts,
            "errors": errors,
            "timing_ms": stats(&mut durations),
        }))
    }

    pub async fn run_load_test(
        &self,
        id: &str,
        requests: usize,
        concurrency: usize,
        timeout_ms: Option<u64>,
        environment_id: Option<&str>,
        confirm: bool,
    ) -> Result<Value, ServiceError> {
        self.authorize(Action::LoadTest, confirm)?;
        let total = requests.clamp(1, 1000);
        let concurrency = concurrency.clamp(1, 32);
        self.get_request(id)?;
        let started = Instant::now();
        let mut status_counts: HashMap<String, usize> = HashMap::new();
        let mut errors = Vec::new();
        let mut durations = Vec::with_capacity(total);
        let mut sent = 0;
        while sent < total {
            let mut tasks = JoinSet::new();
            let batch = (total - sent).min(concurrency);
            for _ in 0..batch {
                let service = self.clone();
                let id = id.to_owned();
                let environment_id = environment_id.map(str::to_owned);
                tasks.spawn(async move {
                    let began = Instant::now();
                    let outcome = service
                        .send_request(
                            &id,
                            SendRequestOptions {
                                environment_id,
                                timeout: timeout_ms.map(std::time::Duration::from_millis),
                                record_history: false,
                                ..SendRequestOptions::default()
                            },
                            CancellationToken::new(),
                            Origin::Mcp,
                        )
                        .await;
                    (
                        u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
                        outcome,
                    )
                });
            }
            sent += batch;
            while let Some(joined) = tasks.join_next().await {
                match joined {
                    Ok((duration, Ok(outcome))) => {
                        durations.push(duration);
                        let key = outcome.response.error.map_or_else(
                            || outcome.response.status.to_string(),
                            |error| {
                                errors.push(error);
                                "error".to_owned()
                            },
                        );
                        *status_counts.entry(key).or_default() += 1;
                    }
                    Ok((duration, Err(error))) => {
                        durations.push(duration);
                        errors.push(error.to_string());
                        *status_counts.entry("error".to_owned()).or_default() += 1;
                    }
                    Err(error) => errors.push(format!("a load-test task ended abruptly: {error}")),
                }
            }
        }
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(json!({
            "requests": total,
            "concurrency": concurrency,
            "elapsed_ms": elapsed_ms,
            "requests_per_second": u64::try_from(total)
                .unwrap_or(u64::MAX)
                .saturating_mul(1000)
                .checked_div(elapsed_ms)
                .unwrap_or_else(|| u64::try_from(total).unwrap_or(u64::MAX)),
            "status_counts": status_counts,
            "errors": errors,
            "timing_ms": stats(&mut durations),
        }))
    }
}

/// A bounded parse of an OpenAPI or Swagger document.
pub fn validate_openapi(document: &str) -> Value {
    let value: Value = match serde_json::from_str(document) {
        Ok(value) => value,
        Err(_) => match serde_yaml::from_str(document) {
            Ok(value) => value,
            Err(error) => {
                return json!({"valid": false, "errors": [format!("not JSON or YAML: {error}")]});
            }
        },
    };
    let mut errors = Vec::new();
    let version = value
        .get("openapi")
        .and_then(Value::as_str)
        .or_else(|| value.get("swagger").and_then(Value::as_str));
    if version.is_none() {
        errors.push("missing openapi or swagger version field".to_owned());
    }
    if value.get("info").is_none() {
        errors.push("missing info object".to_owned());
    }
    let mut operations = Vec::new();
    if let Some(paths) = value.get("paths").and_then(Value::as_object) {
        for (path, item) in paths {
            if let Some(item) = item.as_object() {
                for (method, operation) in item {
                    let method = method.to_ascii_lowercase();
                    if !matches!(
                        method.as_str(),
                        "get" | "put" | "post" | "delete" | "options" | "head" | "patch" | "trace"
                    ) {
                        continue;
                    }
                    operations.push(json!({
                        "method": method.to_ascii_uppercase(),
                        "path": path,
                        "operation_id": operation.get("operationId").and_then(Value::as_str),
                        "summary": operation.get("summary").and_then(Value::as_str),
                    }));
                }
            } else {
                errors.push(format!("path '{path}' isn't an object"));
            }
        }
    } else {
        errors.push("missing paths object".to_owned());
    }
    json!({
        "valid": errors.is_empty(),
        "version": version,
        "title": value.pointer("/info/title").and_then(Value::as_str),
        "operation_count": operations.len(),
        "operations": operations,
        "errors": errors,
    })
}

fn summarize_response(response: &HttpResponse, include_secrets: bool) -> Value {
    let mut headers = Vec::new();
    let mut header_names: Vec<&String> = response.headers.keys().collect();
    header_names.sort();
    for name in header_names {
        let sensitive = rustman_core::secrets::is_credential_name(name);
        headers.push(json!({
            "name": name,
            "value": if sensitive { "***" } else { response.headers.get(name).map_or("", String::as_str) },
        }));
    }
    let json_body = serde_json::from_str::<Value>(&response.body).ok();
    json!({
        "status": response.status,
        "status_text": response.status_text,
        "duration_ms": response.duration_ms,
        "body_size": response.body_size,
        "body_stored": response.body_stored,
        "is_binary": response.is_binary,
        "redirects": response.redirects.len(),
        "headers": headers,
        "content_type": response.headers.iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            .map(|(_, value)| value.clone()),
        "json": json_body.as_ref().map(shape),
        "body_preview": (json_body.is_none() && include_secrets)
            .then(|| cut(&response.body, 512)),
    })
}

fn shape(value: &Value) -> Value {
    match value {
        Value::Object(map) => json!({
            "type": "object",
            "keys": map.keys().collect::<Vec<_>>(),
            "fields": map.iter().map(|(key, value)| (key.clone(), shape(value))).collect::<serde_json::Map<_, _>>(),
        }),
        Value::Array(items) => json!({
            "type": "array",
            "length": items.len(),
            "items": items.first().map(shape),
        }),
        Value::String(text) => json!({"type": "string", "length": text.chars().count()}),
        Value::Number(_) => json!({"type": "number"}),
        Value::Bool(_) => json!({"type": "boolean"}),
        Value::Null => json!({"type": "null"}),
    }
}

fn collect_assertions(path: &str, value: &Value, lines: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if let Some(child_path) = field_path(path, key) {
                    lines.push(format!(
                        "test({}, {} != null)",
                        json!(format!("{key} exists")),
                        child_path
                    ));
                    collect_assertions(&child_path, child, lines);
                } else {
                    lines.push(format!(
                        "test({}, contains({}, {}))",
                        json!(format!("{key} exists")),
                        path,
                        json!(key)
                    ));
                }
            }
        }
        Value::Array(_) => {
            lines.push(format!(
                "test({}, {} != null)",
                json!(format!("{path} is present")),
                path
            ));
            // The script engine has no indexing, so only the array's
            // presence is checkable; its items are covered by the response
            // shape instead.
        }
        _ => {}
    }
}

/// A `.field` path the script parser accepts, or `None` for names that need
/// bracket notation the interpreter doesn't support.
fn field_path(parent: &str, key: &str) -> Option<String> {
    let mut chars = key.chars();
    let first = chars.next()?;
    if !(first.is_alphabetic() || first == '_') {
        return None;
    }
    if !chars.all(|ch| ch.is_alphanumeric() || ch == '_') {
        return None;
    }
    if matches!(key, "let" | "if" | "else" | "true" | "false" | "null") {
        return None;
    }
    Some(format!("{parent}.{key}"))
}

fn validate_schema(value: &Value, schema: &Value, path: &str, errors: &mut Vec<Value>) {
    if let Some(kind) = schema.get("type").and_then(Value::as_str) {
        let matches = match kind {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "number" => value.is_number(),
            "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
            "boolean" => value.is_boolean(),
            "null" => value.is_null(),
            _ => true,
        };
        if !matches {
            errors.push(json!({"path": path, "error": format!("expected {kind}")}));
            return;
        }
    }
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
        && !allowed.contains(value)
    {
        errors.push(json!({"path": path, "error": "value isn't in enum"}));
    }
    if let Some(object) = value.as_object() {
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for key in required.iter().filter_map(Value::as_str) {
                if !object.contains_key(key) {
                    errors.push(json!({"path": path, "error": format!("missing required property '{key}'")}));
                }
            }
        }
        if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
            for (key, child) in properties {
                if let Some(found) = object.get(key) {
                    validate_schema(found, child, &format!("{path}.{key}"), errors);
                }
            }
        }
    }
    if let (Some(items), Some(schema)) = (value.as_array(), schema.get("items")) {
        for (index, item) in items.iter().enumerate() {
            validate_schema(item, schema, &format!("{path}[{index}]"), errors);
        }
    }
}

fn diff_lines(left: &str, right: &str) -> (Option<usize>, Vec<Value>) {
    let left_lines: Vec<&str> = left.lines().collect();
    let right_lines: Vec<&str> = right.lines().collect();
    let mut first = None;
    let mut changes = Vec::new();
    let mut index = 0;
    while index < left_lines.len() || index < right_lines.len() {
        let a = left_lines.get(index).copied();
        let b = right_lines.get(index).copied();
        if a != b {
            if first.is_none() {
                first = Some(index + 1);
            }
            if changes.len() < 200 {
                changes.push(json!({"line": index + 1, "left": a, "right": b}));
            }
        }
        index += 1;
    }
    (first, changes)
}

fn header_changes(left: &HashMap<String, String>, right: &HashMap<String, String>) -> Vec<Value> {
    let mut names: Vec<&String> = left.keys().chain(right.keys()).collect();
    names.sort();
    names.dedup();
    let mut changes = Vec::new();
    for name in names {
        let sensitive = rustman_core::secrets::is_credential_name(name);
        let mask = |value: Option<&String>| {
            value.map(|value| {
                if sensitive {
                    "***".to_owned()
                } else {
                    value.clone()
                }
            })
        };
        let a = left.get(name);
        let b = right.get(name);
        if a != b {
            changes.push(json!({"name": name, "left": mask(a), "right": mask(b)}));
        }
    }
    changes
}

fn stats(values: &mut [u64]) -> Value {
    if values.is_empty() {
        return json!({"min": 0, "max": 0, "average": 0, "p50": 0, "p95": 0});
    }
    values.sort_unstable();
    let sum: u128 = values.iter().map(|value| u128::from(*value)).sum();
    let count = u64::try_from(values.len()).unwrap_or(1);
    let percentile = |p: usize| {
        let index = ((values.len() - 1) * p) / 100;
        values[index]
    };
    json!({
        "min": values[0],
        "max": values[values.len() - 1],
        "average": u64::try_from(sum / u128::from(count)).unwrap_or(u64::MAX),
        "p50": percentile(50),
        "p95": percentile(95),
    })
}

fn cut(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_owned();
    }
    let mut end = cap;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Header values for a diff: credential-looking names keep their name but
/// not their value.
fn safe_headers(headers: &HashMap<String, String>) -> HashMap<String, String> {
    headers
        .iter()
        .map(|(name, value)| {
            (
                name.clone(),
                if rustman_core::secrets::is_credential_name(name) {
                    "***".to_owned()
                } else {
                    value.clone()
                },
            )
        })
        .collect()
}

/// Formats a variable row for the environment comparison output.
#[allow(dead_code)]
fn variable_view(environment: &AppEnvironment) -> Value {
    json!({
        "id": environment.id,
        "name": environment.name,
        "active": environment.is_active,
    })
}

/// Kept so an imported environment can be saved without touching the active one.
#[allow(dead_code)]
fn deactivate(environment: &mut AppEnvironment) {
    environment.is_active = false;
    let _ = Change::ActivateEnvironment { id: None };
}

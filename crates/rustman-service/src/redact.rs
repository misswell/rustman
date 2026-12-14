//! What a read returns when secrets aren't explicitly requested.

use rustman_core::domain::collection::SavedRequest;
use rustman_core::domain::environment::AppEnvironment;
use rustman_core::domain::request::BodyType;
use rustman_core::domain::response::HttpResponse;
use rustman_core::domain::run::RunState;
use rustman_core::secrets::{
    is_credential_name, is_secret_value, redact_url, strip_local_file_paths,
};
use serde::Serialize;
use serde_json::Value;

/// Replaces a credential a caller isn't allowed to see.
const MASK: &str = "***";

pub(crate) fn mask(value: &mut String) {
    if is_secret_value(value) {
        MASK.clone_into(value);
    }
}

/// Whether a JSON key names a credential. [`is_credential_name`] covers
/// `access_token`, `refresh_token`, `client_secret`, `api_key`, `password`
/// and the like; these extra spellings are common in response bodies.
fn is_sensitive_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    is_credential_name(name)
        || matches!(
            lower.as_str(),
            "pwd" | "pass" | "credential" | "credentials" | "private-key"
        )
}

/// Recursively masks a JSON value. A sensitive key masks its whole subtree,
/// so `"tokens": ["a", "b"]` and `"auth": {"value": "x"}` don't leak.
fn mask_json(value: &mut Value, sensitive: bool, masked: &mut bool) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                let child_sensitive = sensitive || is_sensitive_name(key);
                if child_sensitive {
                    mask_json(child, true, masked);
                } else if matches!(child, Value::Object(_) | Value::Array(_)) {
                    mask_json(child, false, masked);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                mask_json(item, sensitive, masked);
            }
        }
        Value::String(text) if sensitive && is_secret_value(text) => {
            MASK.clone_into(text);
            *masked = true;
        }
        _ => {}
    }
}

/// Masks the credential-looking fields of a JSON document. `None` means the
/// text isn't JSON, which the caller may need to treat as opaque.
pub(crate) fn redact_json_text(text: &str) -> Option<(String, bool)> {
    let mut value: Value = serde_json::from_str(text).ok()?;
    let mut masked = false;
    mask_json(&mut value, false, &mut masked);
    let redacted = serde_json::to_string(&value).ok()?;
    Some((redacted, masked))
}

/// Script literals assigned to credential names. The script engine has no
/// regular expressions, so this walks quoted spans rather than trying to
/// parse the language.
fn redact_script(script: &str) -> (String, bool) {
    let mut out = String::with_capacity(script.len());
    let mut masked = false;
    for line in script.split_inclusive('\n') {
        let (redacted, changed) = redact_script_line(line);
        out.push_str(&redacted);
        masked |= changed;
    }
    (out, masked)
}

fn redact_script_line(line: &str) -> (String, bool) {
    let spans = quoted_spans(line);
    if spans.is_empty() {
        return (line.to_owned(), false);
    }
    let mut targets = Vec::new();
    // `set_env("token", "…")` and `set_header("Authorization", "…")` keep
    // the first argument and mask the second when the name is a credential.
    if (line.contains("set_env(") || line.contains("set_header("))
        && spans.len() >= 2
        && is_sensitive_name(&spans[0].2)
    {
        targets.push(spans[1].clone());
    }
    // `let token = "…"` (and `let access_token = "…"`).
    if let Some(eq) = line.find('=') {
        let lhs = line[..eq]
            .trim()
            .strip_prefix("let ")
            .unwrap_or_default()
            .trim();
        if is_sensitive_name(lhs) && !lhs.is_empty() && !spans.is_empty() && spans[0].0 >= eq {
            targets.extend(spans.iter().cloned());
        }
    }
    if targets.is_empty() {
        return (line.to_owned(), false);
    }
    // Replace from the end so earlier byte offsets stay valid.
    targets.sort_by_key(|span| std::cmp::Reverse(span.0));
    let mut out = line.to_owned();
    let mut masked = false;
    for span in &targets {
        mask_span(&mut out, span, &mut masked);
    }
    (out, masked)
}

/// `(start, end, contents)` for each double-quoted literal on a line.
fn quoted_spans(line: &str) -> Vec<(usize, usize, String)> {
    let mut spans = Vec::new();
    let mut start = None;
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        match start {
            None => {
                if ch == '"' {
                    start = Some(index);
                    escaped = false;
                }
            }
            Some(open) => {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    spans.push((open, index + 1, line[open + 1..index].to_owned()));
                    start = None;
                }
            }
        }
    }
    spans
}

fn mask_span(out: &mut String, span: &(usize, usize, String), masked: &mut bool) {
    if !is_secret_value(&span.2) {
        return;
    }
    out.replace_range(span.0..span.1, &format!("\"{MASK}\""));
    *masked = true;
}

/// `request` as a tool may show it. With `include_secrets`, it is returned
/// unchanged; that flag is checked against the permission mode by the
/// caller.
pub fn request_for_output(request: &SavedRequest, include_secrets: bool) -> SavedRequest {
    if include_secrets {
        return request.clone();
    }
    let mut out = request.clone();
    out.postman = None;
    for field in [
        &mut out.bearer_token,
        &mut out.basic_pass,
        &mut out.digest_pass,
        &mut out.ntlm_pass,
        &mut out.oauth1.consumer_key,
        &mut out.oauth1.consumer_secret,
        &mut out.oauth1.token,
        &mut out.oauth1.token_secret,
        &mut out.api_key_value,
        &mut out.jwt_secret,
        &mut out.cookie_string,
    ] {
        mask(field);
    }
    for field in out.aws_sigv4.credentials_mut() {
        mask(field);
    }
    for header in &mut out.headers {
        if is_credential_name(&header.key) {
            mask(&mut header.value);
        }
    }
    for cookie in &mut out.cookies {
        mask(&mut cookie.value);
    }
    for param in &mut out.params {
        if is_credential_name(&param.key) {
            mask(&mut param.value);
        }
    }
    if !matches!(
        out.body_type,
        BodyType::None | BodyType::FormData | BodyType::UrlEncoded
    ) && let Some((body, _)) = redact_json_text(&out.body)
    {
        out.body = body;
    }
    if let Some((variables, _)) = redact_json_text(&out.graphql_variables) {
        out.graphql_variables = variables;
    }
    for field in &mut out.form_data_fields {
        if is_sensitive_name(&field.key) {
            mask(&mut field.value);
        }
    }
    let (script, _) = redact_script(&out.pre_request_script);
    out.pre_request_script = script;
    let (script, _) = redact_script(&out.test_script);
    out.test_script = script;
    out.url = redact_url(&out.url);
    strip_local_file_paths(&mut out);
    out
}

/// What masking did to a response, so a caller can say the raw body was
/// withheld rather than silently making it look empty.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub(crate) struct ResponseMasking {
    pub secrets_masked: bool,
    /// The body wasn't JSON, so it was withheld from a non-full-access
    /// reader.
    pub body_redacted: bool,
}

/// Masks a response in place. JSON bodies keep their shape with credential
/// fields masked; every other non-empty body is withheld unless the caller
/// is in full-access mode and explicitly asked for raw content.
pub(crate) fn response_for_output(
    response: &mut HttpResponse,
    include_secrets: bool,
) -> ResponseMasking {
    if include_secrets {
        return ResponseMasking::default();
    }
    let mut masking = ResponseMasking::default();
    for (name, value) in &mut response.headers {
        if is_sensitive_name(name) {
            mask(value);
            masking.secrets_masked |= value == MASK;
        }
    }
    for redirect in &mut response.redirects {
        redirect.to = redact_url(&redirect.to);
    }
    if response.body.is_empty() {
        return masking;
    }
    match redact_json_text(&response.body) {
        Some((body, masked)) => {
            response.body = body;
            masking.secrets_masked |= masked;
        }
        None => {
            response.body.clear();
            masking.body_redacted = true;
        }
    }
    masking
}

/// A redacted response snapshot as an `HttpResponse`, for history reads.
pub(crate) fn history_response_for_output(
    response: &rustman_core::domain::history::HistoryResponse,
    include_secrets: bool,
) -> (HttpResponse, ResponseMasking) {
    let mut response = HttpResponse {
        status_text: String::new(),
        headers: response
            .headers
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        body: response.body.clone(),
        body_size: response.body_size,
        body_stored: response.body_stored,
        is_binary: response.is_binary,
        ..HttpResponse::default()
    };
    let masking = response_for_output(&mut response, include_secrets);
    (response, masking)
}

/// The run ledger never stores a response body directly. It links to the
/// normal redacted-on-read history row and keeps only diagnostics and
/// assertions here, with any URL, JSON credential or script-reported secret
/// masked before SQLite sees it.
pub(crate) fn run_state_for_storage(mut run: RunState) -> RunState {
    for result in &mut run.results {
        result.url = redact_url(&result.url);
        for test in &mut result.tests {
            mask_if_secret(&mut test.name);
        }
        for log in &mut result.logs {
            redact_diagnostic(&mut log.text);
        }
        if let Some(error) = &mut result.script_error {
            redact_diagnostic(error);
        }
        if let Some(error) = &mut result.error {
            redact_diagnostic(error);
        }
    }
    run
}

fn redact_diagnostic(text: &mut String) {
    if let Some((json, _)) = redact_json_text(text) {
        *text = json;
    } else {
        mask_if_secret(text);
    }
}

fn mask_if_secret(text: &mut String) {
    if is_secret_value(text) {
        MASK.clone_into(text);
    }
}

/// `environment` as a tool may show it. Explicit secrets and credentials
/// recognized by name are both masked.
pub fn environment_for_output(env: &AppEnvironment, include_secrets: bool) -> AppEnvironment {
    if include_secrets {
        return env.clone();
    }
    let mut out = env.clone();
    for (name, value) in &mut out.variables {
        if env.secret_keys.contains(name) || (is_credential_name(name) && is_secret_value(value)) {
            MASK.clone_into(value);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use rustman_core::domain::request::{
        ApiKeyLocation, AuthType, BodyType, FormField, FormFieldType, HttpMethod, KeyValue,
    };

    use super::*;

    fn request() -> SavedRequest {
        let mut request = SavedRequest::new_in("c".into(), "r".into());
        request.method = HttpMethod::Post;
        request.url = "https://user:hunter2@api.test/x?api_key=abc".into();
        request.auth_type = AuthType::Bearer;
        request.bearer_token = "real-token".into();
        request.basic_pass = "hunter2".into();
        request.digest_pass = "digest-pass".into();
        request.api_key_value = "k".into();
        request.api_key_location = ApiKeyLocation::Header;
        request.headers = vec![
            KeyValue {
                id: "h".into(),
                key: "Authorization".into(),
                value: "Bearer real-token".into(),
                enabled: true,
            },
            KeyValue {
                id: "h2".into(),
                key: "Accept".into(),
                value: "application/json".into(),
                enabled: true,
            },
        ];
        request.params = vec![KeyValue {
            id: "p".into(),
            key: "access_token".into(),
            value: "secret".into(),
            enabled: true,
        }];
        request.body_type = BodyType::Json;
        request
    }

    #[test]
    fn durable_run_history_redacts_urls_and_diagnostics() {
        let run = RunState {
            id: "run".into(),
            kind: "collection".into(),
            status: "failed".into(),
            paused: false,
            started_at_ms: 1,
            finished_at_ms: Some(2),
            total: 1,
            completed: 1,
            concurrency: 1,
            results: vec![rustman_core::domain::run::RunResult {
                sequence: 0,
                iteration: 1,
                request_id: "r".into(),
                name: "r".into(),
                method: "GET".into(),
                url: "https://api.test/x?api_key=real-secret".into(),
                status: Some(500),
                body_size: 0,
                duration_ms: 1,
                tests_passed: 0,
                tests_failed: 0,
                tests: Vec::new(),
                script_error: Some("real-secret".into()),
                error: Some(r#"{"token":"real-secret"}"#.into()),
                variable_issues: Vec::new(),
                logs: vec![rustman_core::script::ScriptLog {
                    source: rustman_core::script::ScriptSource::PreRequest,
                    text: "real-secret".into(),
                }],
                history_id: Some("h".into()),
            }],
        };
        let stored = run_state_for_storage(run);
        let json = serde_json::to_string(&stored).unwrap();
        assert!(!json.contains("real-secret"), "{json}");
        assert!(stored.results[0].url.contains("api_key=***"));
    }

    #[test]
    fn credentials_are_masked_and_ordinary_values_survive() {
        let shown = request_for_output(&request(), false);
        assert_eq!(shown.bearer_token, MASK);
        assert_eq!(shown.basic_pass, MASK);
        assert_eq!(shown.digest_pass, MASK);
        assert_eq!(shown.api_key_value, MASK);
        assert_eq!(shown.headers[0].value, MASK);
        assert_eq!(shown.headers[1].value, "application/json");
        assert_eq!(shown.params[0].value, MASK);
        assert!(!shown.url.contains("hunter2"));
    }

    #[test]
    fn placeholders_are_not_masked() {
        let mut request = request();
        request.bearer_token = "{{token}}".into();
        assert_eq!(
            request_for_output(&request, false).bearer_token,
            "{{token}}"
        );
    }

    #[test]
    fn include_secrets_returns_the_original() {
        let request = request();
        assert_eq!(
            request_for_output(&request, true).bearer_token,
            "real-token"
        );
    }

    #[test]
    fn file_capabilities_are_shown_as_names_only_by_default() {
        let mut request = request();
        request.body_type = BodyType::Binary;
        request.body = "/Users/alice/private/raw.bin".into();
        request.form_data_fields = vec![FormField {
            id: "f".into(),
            key: "avatar".into(),
            value: String::new(),
            field_type: FormFieldType::File,
            enabled: true,
            file_name: Some(r"C:\Users\alice\private\avatar.png".into()),
            file_data: None,
            mime_type: None,
        }];
        let shown = request_for_output(&request, false);
        assert_eq!(shown.body, "raw.bin");
        assert_eq!(
            shown.form_data_fields[0].file_name.as_deref(),
            Some("avatar.png")
        );
    }

    #[test]
    fn environment_credentials_are_masked_by_name() {
        let env = AppEnvironment {
            id: "e".into(),
            name: "e".into(),
            variables: HashMap::from([
                ("API_TOKEN".into(), "abc".into()),
                ("BASE_URL".into(), "https://api.test".into()),
            ]),
            secret_keys: Default::default(),
            is_active: true,
        };
        let shown = environment_for_output(&env, false);
        assert_eq!(shown.variables["API_TOKEN"], MASK);
        assert_eq!(shown.variables["BASE_URL"], "https://api.test");
    }

    #[test]
    fn json_bodies_and_variables_are_masked_recursively() {
        let mut request = request();
        request.body =
            r#"{"user":"a","access_token":"real","nested":{"refresh_token":"r","id":1}}"#.into();
        request.body_type = BodyType::Json;
        request.graphql_variables = r#"{"password":"hunter2","id":1}"#.into();
        let shown = request_for_output(&request, false);
        assert!(!shown.body.contains("real"));
        assert!(!shown.body.contains("\"r\""));
        assert!(shown.body.contains("\"user\":\"a\""));
        assert!(!shown.graphql_variables.contains("hunter2"));
    }

    #[test]
    fn script_literals_for_credentials_are_masked() {
        let mut request = request();
        request.pre_request_script =
            "let token = \"real-token\"\nset_env(\"API_TOKEN\", \"abc\")\nprint(\"token\")".into();
        let shown = request_for_output(&request, false);
        assert!(!shown.pre_request_script.contains("real-token"));
        assert!(!shown.pre_request_script.contains("\"abc\""));
        assert!(shown.pre_request_script.contains("print(\"token\")"));
    }

    #[test]
    fn response_json_and_headers_are_masked_but_plain_text_is_withheld() {
        let mut response = HttpResponse {
            headers: HashMap::from([
                ("Set-Cookie".into(), "sid=abc".into()),
                ("Content-Type".into(), "application/json".into()),
            ]),
            body: r#"{"access_token":"real","user":{"id":1}}"#.into(),
            ..HttpResponse::default()
        };
        let masking = response_for_output(&mut response, false);
        assert!(masking.secrets_masked && !masking.body_redacted);
        assert!(!response.body.contains("real"));
        assert_eq!(response.headers["Set-Cookie"], MASK);

        let text = HttpResponse {
            body: "a plain token".into(),
            ..HttpResponse::default()
        };
        let mut withheld = text.clone();
        let masking = response_for_output(&mut withheld, false);
        assert!(masking.body_redacted);
        assert!(withheld.body.is_empty());
        let mut shown = text;
        assert!(!response_for_output(&mut shown, true).body_redacted);
        assert_eq!(shown.body, "a plain token");
    }
}

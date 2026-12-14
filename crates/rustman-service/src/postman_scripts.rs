//! Bridge between imported Postman events and the sandboxed JavaScript host.

use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::Arc;

use rustman_core::domain::collection::{SavedRequest, postman_event_source};
use rustman_core::domain::environment::AppEnvironment;
use rustman_core::domain::model::{BodyKind, Request};
use rustman_core::domain::request::{HttpMethod, KeyValue};
use rustman_core::domain::response::HttpResponse;
use rustman_core::script::{ScriptLog, ScriptSource, ScriptsOutcome, TestResult};
use rustman_core::variables::{Scope, VariableContext};
use rustman_http::CookieWrite;
use rustman_postman_js::{
    CookieJarAction, CookieJarMutation, CookieView, Header, RequestView, ResponseView, ScriptInfo,
    ScriptInput, VariableScopes,
};
use tokio_util::sync::CancellationToken;

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) async fn run(
    service: &crate::Service,
    origin: crate::Origin,
    metadata: &serde_json::Map<String, serde_json::Value>,
    phase: Phase,
    request: &mut Request,
    environment: &mut Option<AppEnvironment>,
    context: &mut VariableContext<'_>,
    response: Option<&HttpResponse>,
    iteration: u64,
    persist_shared_scopes: bool,
    cancel: &CancellationToken,
) -> ScriptsOutcome {
    let Some(source) = postman_event_source(metadata, phase.event()) else {
        return ScriptsOutcome::default();
    };
    let source_kind = phase.script_source();
    let script_request = request.clone();
    let (resolved_script_request, issues) = script_request.resolve_with(context);
    if !issues.is_empty() {
        return ScriptsOutcome {
            error: Some(format!(
                "Postman {} error: the cookie URL could not be resolved: {}",
                phase.label(),
                issues
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            ..ScriptsOutcome::default()
        };
    }
    let request_url = resolved_script_request.full_url();
    let mut before_headers = request_view(request);
    request_url.clone_into(&mut before_headers.url);
    let cookie_records = service.cookie_records();
    let request_cookie_records = match service.cookie_records_for_url(&request_url) {
        Ok(cookies) => cookies,
        Err(error) => {
            return ScriptsOutcome {
                error: Some(format!(
                    "Postman {} error: cookies for the resolved URL are unavailable: {error}",
                    phase.label()
                )),
                ..ScriptsOutcome::default()
            };
        }
    };
    let mut cookie_redactions: Vec<_> = cookie_records
        .iter()
        .map(|cookie| cookie.value.clone())
        .filter(|value| !value.is_empty())
        .collect();
    let input = ScriptInput {
        scopes: variable_scopes(environment.as_ref(), context),
        request: before_headers.clone(),
        response: response.map(to_response),
        request_cookies: request_cookie_records
            .into_iter()
            .map(to_cookie_view)
            .collect(),
        cookies: cookie_records.into_iter().map(to_cookie_view).collect(),
        info: ScriptInfo {
            event_name: phase.event().to_owned(),
            iteration,
            request_name: request.name.clone(),
            request_id: request.id.to_string(),
        },
    };
    let base = SavedRequest::from(request.clone());
    let collection_id = base.collection_id.clone();
    let environment_snapshot = environment.clone();
    let variables = context.effective_variables();
    let cancel_for_request = cancel.clone();
    let service_for_subrequests = service.clone();
    let handler: rustman_postman_js::SubrequestHandler =
        Arc::new(move |subrequest, request_cancel| {
            let service = service_for_subrequests.clone();
            let base = base.clone();
            let nested_environment = environment_snapshot.clone();
            let variables = variables.clone();
            let origin = origin;
            let fallback_cancel = cancel_for_request.clone();
            Box::pin(async move {
                let cancel = if request_cancel.is_cancelled() {
                    request_cancel
                } else {
                    fallback_cancel
                };
                let live_variables = live_subrequest_variables(&variables, &subrequest.variables);
                let worker = tokio::task::spawn_blocking(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|error| format!("pm.sendRequest worker failed: {error}"))?;
                    runtime.block_on(service.send_postman_subrequest(
                        subrequest,
                        base,
                        nested_environment,
                        crate::SendRequestOptions {
                            variable_overrides: live_variables,
                            ..crate::SendRequestOptions::default()
                        },
                        cancel,
                        origin,
                    ))
                });
                worker
                    .await
                    .map_err(|error| format!("pm.sendRequest worker failed: {error}"))?
            })
        });
    let output = match rustman_postman_js::execute_with_subrequests_isolated(
        input,
        source,
        cancel.clone(),
        std::time::Duration::from_secs(2),
        handler,
    )
    .await
    {
        Ok(output) => output,
        Err(error) => {
            return ScriptsOutcome {
                error: Some(format!("Postman {} error: {error}", phase.label())),
                ..ScriptsOutcome::default()
            };
        }
    };
    cookie_redactions.extend(output.cookies_set.values().cloned());
    cookie_redactions.extend(
        output
            .cookie_jar_mutations
            .iter()
            .filter_map(|mutation| mutation.value.clone()),
    );
    let mut outcome = ScriptsOutcome::default();
    if let Some(error) = output.error {
        let mut error = error;
        redact_text(context, &cookie_redactions, &mut error);
        outcome.error = Some(format!("Postman {} error: {error}", phase.label()));
        return outcome;
    }
    let mut request_error = None;
    if let Some(method) = output.request_method.as_deref()
        && method != before_headers.method
    {
        match HttpMethod::from_str(method) {
            Ok(method) => request.method = method,
            Err(error) => request_error = Some(error),
        }
    }
    if let Some(url) = output.request_url.as_deref()
        && url != before_headers.url
    {
        url.clone_into(&mut request.url);
    }
    if let Some(body) = output.request_body.as_deref()
        && body != before_headers.body
    {
        body.clone_into(&mut request.body.text);
        if matches!(
            request.body.kind,
            BodyKind::None | BodyKind::Form | BodyKind::UrlEncoded
        ) {
            request.body.kind = BodyKind::Text;
        }
    }
    if let Some(headers) = output.request_headers
        && headers != before_headers.headers
    {
        let disabled: Vec<_> = request
            .headers
            .iter()
            .filter(|header| !header.enabled)
            .cloned()
            .collect();
        request.headers = headers
            .into_iter()
            .map(|header| KeyValue {
                id: uuid::Uuid::new_v4().to_string(),
                key: header.key,
                value: header.value,
                enabled: true,
            })
            .chain(disabled)
            .collect();
    }

    apply_environment(
        environment,
        &output.environment_set,
        &output.environment_unset,
        context,
    );
    context.set_environment(environment.as_ref());
    let legacy_cookie_changes = !output.cookies_set.is_empty() || !output.cookies_unset.is_empty();
    if legacy_cookie_changes
        && let Err(error) = apply_cookie_changes(
            service,
            &request_url,
            &output.cookies_set,
            &output.cookies_unset,
        )
        .await
    {
        outcome.error = Some(format!("Postman {} error: {error}", phase.label()));
        return outcome;
    }
    let jar_cookie_changes = !output.cookie_jar_mutations.is_empty();
    if jar_cookie_changes
        && let Err(error) = apply_cookie_jar_mutations(service, &output.cookie_jar_mutations)
    {
        outcome.error = Some(format!("Postman {} error: {error}", phase.label()));
        return outcome;
    }
    if (legacy_cookie_changes || jar_cookie_changes)
        && let Err(error) = service.persist_cookie_jar().await
    {
        if matches!(error, crate::ServiceError::WorkspaceInUse(_)) {
            log::warn!("{error}");
        } else {
            outcome.error = Some(format!("Postman {} error: {error}", phase.label()));
            return outcome;
        }
    }
    context.apply_script_scope(
        Scope::Collection,
        &output.collection_set,
        &output.collection_unset,
    );
    let collection_secrets: Vec<_> = context
        .variables_for_scope(Scope::Collection)
        .iter()
        .filter(|(_, _, secret)| *secret)
        .map(|(name, _, _)| name.to_owned())
        .collect();
    if persist_shared_scopes
        && (!output.collection_set.is_empty() || !output.collection_unset.is_empty())
        && let Err(error) = persist_collection_variables(
            service,
            &collection_id,
            &output.collection_set,
            &output.collection_unset,
            &collection_secrets,
            origin,
        )
        .await
    {
        outcome.error = Some(format!("Postman {} error: {error}", phase.label()));
        return outcome;
    }
    context.apply_script_scope(Scope::Global, &output.globals_set, &output.globals_unset);
    if persist_shared_scopes && (!output.globals_set.is_empty() || !output.globals_unset.is_empty())
    {
        let mut globals = service.settings().globals;
        for name in &output.globals_unset {
            globals.remove(name);
        }
        for (name, value) in &output.globals_set {
            globals.insert(
                name.clone(),
                value.clone(),
                context
                    .variables_for_scope(Scope::Global)
                    .iter()
                    .any(|(candidate, _, secret)| candidate == name && secret),
            );
        }
        service.update_globals(globals, origin);
    }
    context.apply_script_scope(Scope::Local, &output.variables_set, &output.variables_unset);
    outcome.env_changed =
        !output.environment_set.is_empty() || !output.environment_unset.is_empty();
    outcome.tests = output
        .tests
        .into_iter()
        .map(|test| TestResult {
            name: redacted(context, &cookie_redactions, test.name),
            passed: test.passed,
        })
        .collect();
    outcome.logs = output
        .logs
        .into_iter()
        .map(|log| ScriptLog {
            source: source_kind,
            text: redacted(context, &cookie_redactions, log.message),
        })
        .collect();
    if let Some(error) = request_error {
        outcome.error = Some(format!("Postman {} error: {error}", phase.label()));
    }
    outcome
}

fn to_cookie_view(cookie: rustman_http::CookieRecord) -> CookieView {
    CookieView {
        domain: cookie.domain,
        path: cookie.path,
        name: cookie.name,
        value: cookie.value,
        secure: cookie.secure,
        http_only: cookie.http_only,
        host_only: cookie.host_only,
        expires: cookie.expires,
        session: cookie.session,
        same_site: cookie.same_site,
    }
}

async fn persist_collection_variables(
    service: &crate::Service,
    collection_id: &str,
    set: &BTreeMap<String, String>,
    unset: &[String],
    secrets: &[String],
    origin: crate::Origin,
) -> Result<(), String> {
    let mut collection = service
        .get_collection(collection_id)
        .map_err(|error| error.to_string())?;
    let metadata = collection.postman.get_or_insert_with(Box::default).as_mut();
    let rows = metadata
        .document
        .entry("variable")
        .or_insert_with(|| serde_json::Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| "Collection variable metadata is not an array".to_owned())?;
    rows.retain(|row| {
        let name = row
            .get("key")
            .or_else(|| row.get("id"))
            .and_then(serde_json::Value::as_str);
        name.is_none_or(|name| !unset.iter().any(|removed| removed == name))
    });
    for (name, value) in set {
        let mut updated = false;
        for row in rows.iter_mut() {
            let matches = row
                .get("key")
                .or_else(|| row.get("id"))
                .and_then(serde_json::Value::as_str)
                == Some(name.as_str());
            if matches {
                row["value"] = serde_json::Value::String(value.clone());
                if secrets.contains(name) {
                    row["type"] = serde_json::Value::String("secret".to_owned());
                }
                updated = true;
            }
        }
        if !updated {
            rows.push(serde_json::json!({
                "key": name,
                "value": value,
                "type": if secrets.contains(name) { "secret" } else { "default" }
            }));
        }
    }
    service
        .apply(
            vec![rustman_core::store::Change::PutCollection(collection)],
            origin,
        )
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

async fn apply_cookie_changes(
    service: &crate::Service,
    request_url: &str,
    set: &BTreeMap<String, String>,
    unset: &[String],
) -> Result<(), String> {
    for name in unset {
        service
            .delete_cookies_for_url(request_url, Some(name))
            .map_err(|error| error.to_string())?;
    }
    let parsed =
        url::Url::parse(request_url).map_err(|_| "the request URL is invalid".to_owned())?;
    for (name, value) in set {
        validate_cookie_name_value(name, value)?;
        service
            .upsert_structured_cookie(
                &CookieWrite {
                    name: name.clone(),
                    value: value.clone(),
                    path: Some("/".to_owned()),
                    domain: None,
                    secure: parsed.scheme() == "https",
                    http_only: false,
                    host_only: true,
                    expires: None,
                    session: true,
                    same_site: None,
                },
                request_url,
            )
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn apply_cookie_jar_mutations(
    service: &crate::Service,
    mutations: &[CookieJarMutation],
) -> Result<(), String> {
    for mutation in mutations {
        let parsed = url::Url::parse(&mutation.url)
            .map_err(|_| "a Cookie Jar operation has an invalid URL".to_owned())?;
        match mutation.action {
            CookieJarAction::Set => {
                let name = mutation.name.as_deref().unwrap_or_default();
                let value = mutation.value.as_deref().unwrap_or_default();
                let expires = mutation
                    .expires
                    .clone()
                    .filter(|expires| !expires.trim().is_empty());
                service
                    .upsert_structured_cookie(
                        &CookieWrite {
                            name: name.to_owned(),
                            value: value.to_owned(),
                            path: mutation.path.clone(),
                            domain: mutation.domain.clone(),
                            secure: mutation
                                .secure
                                .unwrap_or_else(|| parsed.scheme() == "https"),
                            http_only: mutation.http_only.unwrap_or(false),
                            host_only: mutation.host_only.unwrap_or(mutation.domain.is_none()),
                            expires: expires.clone(),
                            session: mutation.session.unwrap_or(expires.is_none()),
                            same_site: mutation.same_site.clone(),
                        },
                        &mutation.url,
                    )
                    .map_err(|error| error.to_string())?;
            }
            CookieJarAction::Unset => {
                let name = mutation.name.as_deref().unwrap_or_default();
                service
                    .delete_cookies_for_url(&mutation.url, Some(name))
                    .map_err(|error| error.to_string())?;
            }
            CookieJarAction::Clear => {
                service
                    .delete_cookies_for_url(&mutation.url, None)
                    .map_err(|error| error.to_string())?;
            }
        }
    }
    Ok(())
}

fn validate_cookie_name_value(name: &str, value: &str) -> Result<(), String> {
    if name.is_empty()
        || !name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
    {
        return Err(format!("invalid Cookie name {name:?}"));
    }
    if value
        .chars()
        .any(|character| character.is_control() || matches!(character, ';' | '='))
    {
        return Err(format!("invalid value for Cookie {name:?}"));
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) enum Phase {
    PreRequest,
    Test,
}

impl Phase {
    const fn event(self) -> &'static str {
        match self {
            Self::PreRequest => "prerequest",
            Self::Test => "test",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::PreRequest => "pre-request",
            Self::Test => "test",
        }
    }

    const fn script_source(self) -> ScriptSource {
        match self {
            Self::PreRequest => ScriptSource::PreRequest,
            Self::Test => ScriptSource::Test,
        }
    }
}

fn live_subrequest_variables(
    baseline: &rustman_core::variables::Variables,
    live: &BTreeMap<String, String>,
) -> rustman_core::variables::Variables {
    let secret_values: Vec<_> = baseline
        .iter()
        .filter(|(_, value, secret)| *secret && !value.is_empty())
        .map(|(_, value, _)| value.to_owned())
        .collect();
    let mut variables = rustman_core::variables::Variables::default();
    for (name, value) in live {
        let sensitive = baseline
            .iter()
            .any(|(candidate, _, secret)| candidate == name && secret)
            || rustman_core::secrets::is_credential_name(name)
            || secret_values
                .iter()
                .any(|secret| value.contains(secret.as_str()));
        variables.insert(name.clone(), value.clone(), sensitive);
    }
    variables
}

fn variable_scopes(
    environment: Option<&AppEnvironment>,
    context: &VariableContext<'_>,
) -> VariableScopes {
    let scope_map = |scope| {
        context
            .variables_for_scope(scope)
            .iter()
            .map(|(name, value, _)| (name.to_owned(), value.to_owned()))
            .collect::<BTreeMap<_, _>>()
    };
    VariableScopes {
        environment: environment
            .map(|environment| {
                environment
                    .variables
                    .iter()
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect()
            })
            .unwrap_or_default(),
        collection: scope_map(Scope::Collection),
        globals: scope_map(Scope::Global),
        variables: context
            .variables_for_scope(Scope::Local)
            .iter()
            .chain(context.variables_for_scope(Scope::Request).iter())
            .map(|(name, value, _)| (name.to_owned(), value.to_owned()))
            .collect(),
        iteration_data: scope_map(Scope::Iteration),
        secret_keys: environment
            .map(|environment| environment.secret_keys.iter().cloned().collect())
            .unwrap_or_default(),
    }
}

fn request_view(request: &Request) -> RequestView {
    RequestView {
        method: request.method.to_string(),
        url: request.url.clone(),
        headers: request
            .headers
            .iter()
            .filter(|header| header.enabled)
            .map(|header| Header {
                key: header.key.clone(),
                value: header.value.clone(),
            })
            .collect(),
        body: request.body.text.clone(),
    }
}

fn to_response(response: &HttpResponse) -> ResponseView {
    ResponseView {
        code: response.status,
        status: response.status_text.clone(),
        response_time: response.duration_ms,
        headers: response
            .headers
            .iter()
            .map(|(key, value)| Header {
                key: key.clone(),
                value: value.clone(),
            })
            .collect(),
        body: response.body.clone(),
    }
}

fn apply_environment(
    environment: &mut Option<AppEnvironment>,
    set: &BTreeMap<String, String>,
    unset: &[String],
    context: &VariableContext<'_>,
) {
    let Some(environment) = environment.as_mut() else {
        return;
    };
    for name in unset {
        environment.variables.remove(name);
        environment.secret_keys.remove(name);
    }
    for (name, value) in set {
        environment.variables.insert(name.clone(), value.clone());
        if context.contains_secret(value) || rustman_core::secrets::is_credential_name(name) {
            environment.secret_keys.insert(name.clone());
        }
    }
}

fn redacted(context: &VariableContext<'_>, cookie_values: &[String], mut text: String) -> String {
    redact_text(context, cookie_values, &mut text);
    text
}

fn redact_text(context: &VariableContext<'_>, cookie_values: &[String], text: &mut String) {
    context.redact(text);
    for value in cookie_values {
        if !value.is_empty() && text.contains(value) {
            *text = text.replace(value, "***");
        }
    }
}

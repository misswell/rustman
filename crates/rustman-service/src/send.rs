//! The shared send pipeline: scripts, transport, tests and history.

use rustman_core::domain::collection::SavedRequest;
use rustman_core::domain::environment::AppEnvironment;
use rustman_core::domain::history::HistoryEntry;
use rustman_core::domain::model::{Auth, Request};
use rustman_core::domain::request::ApiKeyLocation;
use rustman_core::domain::resolved::ResolvedRequest;
use rustman_core::domain::response::HttpResponse;
use rustman_core::run::{Runner, SendOptions as TransportOptions};
use rustman_core::script::{ScriptsOutcome, Sent, prepare_with_context, run_tests_for_sent};
use rustman_core::store::Change;
use rustman_core::variables::{Scope, VariableContext};
use rustman_script::Engine;
use tokio_util::sync::CancellationToken;

use crate::ServiceSettings;
use crate::error::ServiceError;
use crate::policy::{Action, check_url, redirect_guard};
use crate::service::{Origin, RawRequest, SendOutcome, SendRequestOptions, Service};

struct ExecutionContext<'a> {
    url: &'a str,
    settings: &'a ServiceSettings,
    options: &'a SendRequestOptions,
    sse: Option<rustman_http::SseOptions>,
    cancel: &'a CancellationToken,
    request_timeout: Option<std::time::Duration>,
    follow_redirects: bool,
}

struct SendCompletion {
    request_id: String,
    display_url: String,
    request: SavedRequest,
    snapshot: HttpResponse,
    environment: Option<AppEnvironment>,
    response: HttpResponse,
    tests: ScriptsOutcome,
    prepared: ScriptsOutcome,
    variable_issues: Vec<rustman_core::variables::VariableIssue>,
    warnings: Vec<String>,
}

struct PreparedExecution<'a, 'r> {
    resolved: ResolvedRequest<'r>,
    url: String,
    model: &'r Request,
    environment: &'a mut Option<AppEnvironment>,
    context: &'a mut VariableContext<'r>,
    settings: &'a ServiceSettings,
    options: &'a SendRequestOptions,
    cancel: &'a CancellationToken,
    request_timeout: Option<std::time::Duration>,
    follow_redirects: bool,
    script_input: Option<Sent>,
    origin: Origin,
}

impl Service {
    /// Sends a saved request exactly as the GUI would: its own pre-request
    /// script and the global one, the environment after them, then the test
    /// scripts against the response.
    pub async fn send_request(
        &self,
        id: &str,
        options: SendRequestOptions,
        cancel: CancellationToken,
        origin: Origin,
    ) -> Result<SendOutcome, ServiceError> {
        self.authorize(Action::Send, false)?;
        let saved = self.get_request(id)?;
        let environment = match options.environment_id.as_deref() {
            Some(id) => Some(self.get_environment(id)?),
            None => self.active_environment(),
        };
        self.send_saved(saved, environment, options, cancel, origin)
            .await
    }

    /// Sends a draft that has not been saved. The GUI uses this so its Send
    /// button and every other entry point share one pipeline.
    pub async fn send_draft(
        &self,
        saved: SavedRequest,
        environment: Option<AppEnvironment>,
        options: SendRequestOptions,
        cancel: CancellationToken,
        origin: Origin,
    ) -> Result<SendOutcome, ServiceError> {
        self.send_saved(saved, environment, options, cancel, origin)
            .await
    }

    /// Sends a request assembled from raw parts, without saving it. The
    /// global pre-request script still runs, so variables set there are
    /// available.
    pub async fn send_raw(
        &self,
        raw: RawRequest,
        options: SendRequestOptions,
        cancel: CancellationToken,
        origin: Origin,
    ) -> Result<SendOutcome, ServiceError> {
        self.authorize(Action::Send, false)?;
        if raw.url.trim().is_empty() {
            return Err(ServiceError::Invalid("the request has no URL".to_owned()));
        }
        let mut saved = SavedRequest::new_in("mcp-raw".to_owned(), "Raw request".to_owned());
        saved.id = format!("raw-{}", uuid::Uuid::new_v4());
        saved.method = raw.method;
        saved.url = raw.url;
        saved.headers = raw.headers;
        saved.params = raw.params;
        saved.body = raw.body;
        saved.body_type = raw.body_type;
        saved.auth_type = raw.auth_type;
        saved.bearer_token = raw.bearer_token;
        saved.basic_user = raw.basic_user;
        saved.basic_pass = raw.basic_pass;
        saved.digest_user = raw.digest_user;
        saved.digest_pass = raw.digest_pass;
        saved.ntlm_user = raw.ntlm_user;
        saved.ntlm_pass = raw.ntlm_pass;
        saved.ntlm_domain = raw.ntlm_domain;
        saved.oauth1 = raw.oauth1;
        saved.oauth_profile_id = raw.oauth_profile_id;
        saved.aws_sigv4 = raw.aws_sigv4;
        saved.api_key_name = raw.api_key_name;
        saved.api_key_value = raw.api_key_value;
        saved.api_key_location = raw.api_key_location;
        saved.cookie_string = raw.cookie_string;
        saved.jwt_secret = raw.jwt_secret;
        saved.jwt_subject = raw.jwt_subject;
        let environment = match options.environment_id.as_deref() {
            Some(id) => Some(self.get_environment(id)?),
            None => self.active_environment(),
        };
        self.send_saved(saved, environment, options, cancel, origin)
            .await
    }

    async fn send_saved(
        &self,
        mut saved: SavedRequest,
        mut env: Option<AppEnvironment>,
        options: SendRequestOptions,
        cancel: CancellationToken,
        origin: Origin,
    ) -> Result<SendOutcome, ServiceError> {
        let settings = self.settings();
        let request_timeout = saved.timeout_ms.map(std::time::Duration::from_millis);
        let follow_redirects = options.follow_redirects.unwrap_or(saved.follow_redirects);
        let collection = self.apply_collection_auth(&mut saved);
        let mut model = Request::from(saved);
        let mut context =
            VariableContext::new(env.as_ref(), collection.as_ref(), &settings.globals)
                .with_overrides(Scope::Iteration, options.iteration_variables.clone())
                .with_overrides(Scope::Local, options.local_variables.clone())
                .with_overrides(Scope::Request, options.variable_overrides.clone());
        let mut prepared = prepare_with_context(
            &Engine,
            &settings.global_pre_request_script,
            &mut model,
            env.as_mut(),
            Some(&mut context),
        );
        redact_scripts(&context, &mut prepared);
        if prepared.env_changed {
            context.set_environment(env.as_ref());
        }
        if options.persist_environment && prepared.env_changed {
            self.persist_env(env.as_ref(), origin).await?;
        }
        let request_id = model.id.to_string();
        let output_model = model.clone();
        let (resolved, variable_issues) = model.resolve_with(&mut context);
        if prepared.error.is_some() || !variable_issues.is_empty() {
            let error = prepared.error.clone().unwrap_or_else(|| {
                format!(
                    "Request not sent: {}",
                    variable_issues
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            });
            return Ok(blocked_outcome(
                SavedRequest::from(output_model),
                env,
                prepared,
                variable_issues,
                &context,
                error,
            ));
        }

        let script_input =
            has_test_scripts(&settings, &model).then(|| Sent::from_resolved(&resolved));
        let url = resolved.full_url();
        let mut display_url = match &resolved.auth {
            Auth::ApiKey {
                name,
                location: ApiKeyLocation::Query,
                ..
            } => rustman_core::secrets::redact_url_with_query_key(&url, Some(name)),
            _ => rustman_core::secrets::redact_url(&url),
        };
        context.redact(&mut display_url);
        let (response, tests, warnings) = self
            .execute_and_test(PreparedExecution {
                resolved,
                url,
                model: &model,
                environment: &mut env,
                context: &mut context,
                settings: &settings,
                options: &options,
                cancel: &cancel,
                request_timeout,
                follow_redirects,
                script_input,
                origin,
            })
            .await?;

        let mut sent = SavedRequest::from(output_model);
        if prepared.body.is_some() || !prepared.headers.is_empty() {
            redact_effects(&context, &mut sent);
        }
        let mut snapshot = response.clone();
        redact_response(&context, &mut snapshot);
        self.complete_send(
            SendCompletion {
                request_id,
                display_url,
                request: sent,
                snapshot,
                environment: env,
                response,
                tests,
                prepared,
                variable_issues,
                warnings,
            },
            &options,
            origin,
        )
        .await
    }

    async fn execute_resolved(
        &self,
        mut resolved: ResolvedRequest<'_>,
        execution: &ExecutionContext<'_>,
    ) -> Result<HttpResponse, ServiceError> {
        let oauth = if let Auth::OAuth2 { profile_id } = &resolved.auth {
            let token = self
                .oauth_bearer(
                    execution.settings,
                    profile_id,
                    execution.url,
                    execution.cancel,
                )
                .await?;
            let credentials = (profile_id.clone(), token.clone());
            resolved.auth = Auth::Bearer { token };
            Some(credentials)
        } else {
            None
        };
        let mut transport = self.transport(execution.settings)?;
        if let Some(upload) = &execution.options.upload {
            transport = transport.with_upload(upload.clone(), execution.cancel.clone());
        }
        if let Some(sse) = &execution.sse {
            transport = transport.with_sse(sse.clone(), execution.cancel.clone());
        }
        if let Some(download) = &execution.options.download {
            transport = transport.with_download(download.clone(), execution.cancel.clone());
        }
        let runner = Runner::new(
            transport,
            TransportOptions {
                timeout: execution
                    .settings
                    .clamped_timeout(execution.options.timeout.or(execution.request_timeout)),
                body_limit: execution
                    .settings
                    .clamped_body_limit(execution.options.body_limit),
                guard: Some(redirect_guard(execution.settings.network.clone())),
                follow_redirects: execution.follow_redirects,
            },
        );
        let run = tokio::select! {
            biased;
            () = execution.cancel.cancelled() => return Err(ServiceError::Cancelled),
            execution = runner.execute(resolved) => execution,
        };
        if execution.cancel.is_cancelled() && run.outcome.is_err() {
            return Err(ServiceError::Cancelled);
        }
        let response = HttpResponse::from(run);
        if let Some((profile_id, token)) = oauth {
            self.observe_oauth_response(&profile_id, &token, &response);
        }
        Ok(response)
    }

    fn apply_collection_auth(
        &self,
        saved: &mut SavedRequest,
    ) -> Option<rustman_core::domain::collection::Collection> {
        let workspace = self
            .inner
            .workspace
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let collection = workspace
            .collections
            .iter()
            .find(|collection| collection.id == saved.collection_id);
        if let Some(collection) = collection {
            rustman_formats::import::postman::apply_inherited_auth(
                saved,
                collection,
                &workspace.groups,
            );
        }
        collection.cloned()
    }

    async fn execute_and_test(
        &self,
        request: PreparedExecution<'_, '_>,
    ) -> Result<(HttpResponse, ScriptsOutcome, Vec<String>), ServiceError> {
        let origin = request.origin;
        let cookie_snapshot = if origin == Origin::Mcp {
            match self.cookie_jar_json() {
                Ok(json) => Some(json),
                Err(error) => {
                    log::warn!("couldn't snapshot MCP cookies before sending: {error}");
                    None
                }
            }
        } else {
            None
        };
        let execution = ExecutionContext {
            url: &request.url,
            settings: request.settings,
            options: request.options,
            sse: request.options.sse.as_ref().map(|sse| {
                sse.clone()
                    .with_redactions(request.context.redaction_values())
            }),
            cancel: request.cancel,
            request_timeout: request.request_timeout,
            follow_redirects: request.follow_redirects,
        };
        let response = match check_url(&request.settings.network, &request.url, true).await {
            Err(error) => Ok(HttpResponse {
                error: Some(error.to_string()),
                ..HttpResponse::default()
            }),
            Ok(_) => self.execute_resolved(request.resolved, &execution).await,
        };
        let warnings = self
            .persist_mcp_cookie_changes(origin, cookie_snapshot)
            .await;
        let response = response?;
        let mut tests = request
            .script_input
            .map_or_else(ScriptsOutcome::default, |sent| {
                run_tests_for_sent(
                    &Engine,
                    &request.settings.global_test_script,
                    request.model,
                    &response,
                    request.environment.as_mut(),
                    Some(request.context),
                    &sent,
                )
            });
        redact_scripts(request.context, &mut tests);
        if request.options.persist_environment && tests.env_changed {
            self.persist_env(request.environment.as_ref(), request.origin)
                .await?;
        }
        Ok((response, tests, warnings))
    }

    async fn complete_send(
        &self,
        completion: SendCompletion,
        options: &SendRequestOptions,
        origin: Origin,
    ) -> Result<SendOutcome, ServiceError> {
        let SendCompletion {
            request_id,
            display_url,
            request: sent,
            snapshot,
            environment,
            response: initial_response,
            mut tests,
            mut prepared,
            variable_issues,
            warnings,
        } = completion;
        let history = options.record_history.then(|| {
            HistoryEntry::new(
                fresh_history_request(&sent),
                i32::from(initial_response.status),
                i64::try_from(initial_response.duration_ms).unwrap_or(i64::MAX),
            )
            .with_response(&snapshot)
        });
        if let Some(entry) = &history {
            self.append_history(entry.clone()).await?;
        }
        let response = if origin == Origin::Mcp && !options.include_secrets {
            snapshot.clone()
        } else {
            initial_response
        };
        self.cache_response(&request_id, snapshot);
        let logs = prepared
            .logs
            .drain(..)
            .chain(tests.logs.drain(..))
            .collect();
        Ok(SendOutcome {
            request_id,
            url: display_url,
            request: sent,
            environment,
            response,
            tests: tests.tests,
            logs,
            warnings,
            script_error: tests.error,
            variable_issues,
            history_id: history.as_ref().map(|entry| entry.id.clone()),
            history,
        })
    }

    async fn persist_env(
        &self,
        env: Option<&AppEnvironment>,
        origin: Origin,
    ) -> Result<(), ServiceError> {
        if self.writable()
            && let Some(env) = env
        {
            self.apply(vec![Change::PutEnvironment(env.clone())], origin)
                .await?;
        }
        Ok(())
    }

    async fn persist_mcp_cookie_changes(
        &self,
        origin: Origin,
        before: Option<String>,
    ) -> Vec<String> {
        if origin != Origin::Mcp {
            return Vec::new();
        }
        let Some(before) = before else {
            return vec![
                "MCP cookie changes couldn't be checked or saved for this request".to_owned(),
            ];
        };
        let after = match self.cookie_jar_json() {
            Ok(json) => json,
            Err(error) => {
                log::warn!("couldn't inspect MCP cookies after sending: {error}");
                return vec![
                    "Cookies changed during the MCP request but couldn't be read".to_owned(),
                ];
            }
        };
        if after == before {
            return Vec::new();
        }
        if !self.writable() {
            return vec![
                "Cookies changed during the MCP request but can't be saved in the read-only \
                 workspace; they remain available in memory for this session"
                    .to_owned(),
            ];
        }
        if let Err(error) = self.persist_cookie_jar().await {
            log::warn!("couldn't save cookies changed by an MCP request: {error}");
            return vec![
                "Cookies changed during the MCP request but couldn't be saved; they remain \
                 available in memory for this session"
                    .to_owned(),
            ];
        }
        Vec::new()
    }

    async fn append_history(&self, entry: HistoryEntry) -> Result<(), ServiceError> {
        if !self.writable() {
            return Ok(());
        }
        let store = self.inner.store.clone();
        store
            .run(move |store| rustman_core::store::HistoryStore::append_history(store, entry))
            .await?;
        Ok(())
    }

    fn cache_response(&self, request_id: &str, response: HttpResponse) {
        let mut responses = self
            .inner
            .responses
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if responses.len() >= 64 {
            responses.clear();
        }
        responses.insert(request_id.to_owned(), response);
    }
}

fn redact_scripts(context: &VariableContext<'_>, scripts: &mut ScriptsOutcome) {
    for log in &mut scripts.logs {
        context.redact(&mut log.text);
    }
    for test in &mut scripts.tests {
        context.redact(&mut test.name);
    }
    if let Some(error) = &mut scripts.error {
        context.redact(error);
    }
}

fn has_test_scripts(settings: &ServiceSettings, request: &Request) -> bool {
    !settings.global_test_script.trim().is_empty() || !request.scripts.test.trim().is_empty()
}

fn blocked_outcome(
    mut request: SavedRequest,
    environment: Option<AppEnvironment>,
    prepared: ScriptsOutcome,
    variable_issues: Vec<rustman_core::variables::VariableIssue>,
    context: &VariableContext<'_>,
    error: String,
) -> SendOutcome {
    redact_effects(context, &mut request);
    SendOutcome {
        request_id: request.id.clone(),
        url: rustman_core::secrets::redact_url(&request.url),
        request,
        environment,
        response: HttpResponse {
            error: Some(error),
            ..HttpResponse::default()
        },
        tests: Vec::new(),
        logs: prepared.logs,
        warnings: Vec::new(),
        script_error: prepared.error,
        variable_issues,
        history: None,
        history_id: None,
    }
}

fn redact_response(context: &VariableContext<'_>, response: &mut HttpResponse) {
    for value in response.headers.values_mut() {
        context.redact(value);
    }
    context.redact(&mut response.body);
    for redirect in &mut response.redirects {
        context.redact(&mut redirect.to);
    }
    if let Some(error) = &mut response.error {
        context.redact(error);
    }
}

fn redact_effects(context: &VariableContext<'_>, request: &mut SavedRequest) {
    for row in &mut request.headers {
        context.redact(&mut row.value);
    }
    context.redact(&mut request.body);
}

/// History entries get an id of their own, so opening one doesn't reopen the
/// tab that sent it.
fn fresh_history_request(sent: &SavedRequest) -> SavedRequest {
    let mut request = sent.clone();
    request.id = uuid::Uuid::new_v4().to_string();
    // Opaque examples and scripts can exceed the history body budget.
    request.postman = None;
    rustman_core::secrets::strip_secrets(&mut request);
    request.url = rustman_core::secrets::redact_url(&request.url);
    request
}

#[cfg(test)]
mod tests {
    use rustman_core::domain::collection::PostmanRequestMetadata;

    use super::{SavedRequest, fresh_history_request};

    #[test]
    fn history_keeps_the_request_body_without_postman_metadata() {
        let mut sent = SavedRequest::new_in("collection".to_owned(), "Request".to_owned());
        sent.body = "sent body".to_owned();
        sent.url = "https://user:hunter2@example.test/path?api_key=also-secret".to_owned();
        sent.bearer_token = "opaque-token".to_owned();
        let mut metadata = PostmanRequestMetadata::default();
        metadata
            .item
            .insert("response".to_owned(), serde_json::json!(["example"]));
        sent.postman = Some(Box::new(metadata));

        let snapshot = fresh_history_request(&sent);

        assert_ne!(snapshot.id, sent.id);
        assert_eq!(snapshot.body, sent.body);
        assert!(snapshot.postman.is_none());
        assert!(!snapshot.url.contains("hunter2"));
        assert!(!snapshot.url.contains("also-secret"));
        assert!(snapshot.bearer_token.is_empty());
        assert!(sent.postman.is_some());
    }
}

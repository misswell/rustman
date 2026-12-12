//! The shared send pipeline: scripts, transport, tests and history.

use rustman_core::domain::collection::SavedRequest;
use rustman_core::domain::environment::AppEnvironment;
use rustman_core::domain::history::HistoryEntry;
use rustman_core::domain::model::{Auth, Request};
use rustman_core::domain::request::ApiKeyLocation;
use rustman_core::domain::resolved::ResolvedRequest;
use rustman_core::domain::response::HttpResponse;
use rustman_core::run::{Runner, SendOptions as TransportOptions};
use rustman_core::script::{prepare, run_tests};
use rustman_core::store::Change;
use rustman_core::variables::{Resolver, Scope};
use rustman_script::Engine;
use tokio_util::sync::CancellationToken;

use crate::ServiceSettings;
use crate::error::ServiceError;
use crate::policy::{Action, check_url, redirect_guard};
use crate::service::{Origin, RawRequest, SendOutcome, SendRequestOptions, Service};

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
        saved: SavedRequest,
        environment: Option<AppEnvironment>,
        options: SendRequestOptions,
        cancel: CancellationToken,
        origin: Origin,
    ) -> Result<SendOutcome, ServiceError> {
        let settings = self.settings();
        let mut env = environment;
        let mut model = Request::from(saved);
        let prepared = prepare(
            &Engine,
            &settings.global_pre_request_script,
            &mut model,
            env.as_mut(),
        );
        if options.persist_environment && prepared.env_changed {
            self.persist_env(env.as_ref(), origin).await?;
        }
        let request_id = model.id.to_string();
        if let Some(error) = prepared.error {
            let outcome = SendOutcome {
                request_id,
                url: model.url.clone(),
                request: SavedRequest::from(model),
                environment: env,
                response: HttpResponse {
                    error: Some(error.clone()),
                    ..HttpResponse::default()
                },
                tests: Vec::new(),
                logs: prepared.logs,
                script_error: Some(error),
                variable_issues: Vec::new(),
                history: None,
                history_id: None,
            };
            return Ok(outcome);
        }

        let (variables, variable_issues) =
            variables_for_send(self, &model, env.as_ref(), &options, &settings.globals);
        let resolved = model.resolve(Some(&variables));
        let url = resolved.full_url();
        let display_url = match &resolved.auth {
            Auth::ApiKey {
                name,
                location: ApiKeyLocation::Query,
                ..
            } => rustman_core::secrets::redact_url_with_query_key(&url, Some(name)),
            _ => url.clone(),
        };
        let response = match check_url(&settings.network, &url, true).await {
            Err(error) => HttpResponse {
                error: Some(error.to_string()),
                ..HttpResponse::default()
            },
            Ok(_) => {
                self.execute_resolved(resolved, &url, &settings, &options, &cancel)
                    .await?
            }
        };
        let tests = run_tests(
            &Engine,
            &settings.global_test_script,
            &model,
            &response,
            env.as_mut(),
        );
        if options.persist_environment && tests.env_changed {
            self.persist_env(env.as_ref(), origin).await?;
        }

        let sent = SavedRequest::from(model);
        let history = options.record_history.then(|| {
            HistoryEntry::new(
                fresh_history_request(&sent),
                i32::from(response.status),
                i64::try_from(response.duration_ms).unwrap_or(i64::MAX),
            )
            .with_response(&response)
        });
        if let Some(entry) = &history {
            self.append_history(entry.clone()).await?;
        }
        self.cache_response(&request_id, &response);

        Ok(SendOutcome {
            request_id,
            url: display_url,
            request: sent,
            environment: env,
            response,
            tests: tests.tests,
            logs: prepared.logs.into_iter().chain(tests.logs).collect(),
            script_error: tests.error,
            variable_issues,
            history_id: history.as_ref().map(|entry| entry.id.clone()),
            history,
        })
    }

    async fn execute_resolved(
        &self,
        mut resolved: ResolvedRequest<'_>,
        url: &str,
        settings: &ServiceSettings,
        options: &SendRequestOptions,
        cancel: &CancellationToken,
    ) -> Result<HttpResponse, ServiceError> {
        let oauth = if let Auth::OAuth2 { profile_id } = &resolved.auth {
            let token = self.oauth_bearer(settings, profile_id, url, cancel).await?;
            let credentials = (profile_id.clone(), token.clone());
            resolved.auth = Auth::Bearer { token };
            Some(credentials)
        } else {
            None
        };
        let mut transport = self.transport(settings)?;
        if let Some(download) = &options.download {
            transport = transport.with_download(download.clone(), cancel.clone());
        }
        let runner = Runner::new(
            transport,
            TransportOptions {
                timeout: settings.clamped_timeout(options.timeout),
                body_limit: settings.clamped_body_limit(options.body_limit),
                guard: Some(redirect_guard(settings.network.clone())),
            },
        );
        let execution = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(ServiceError::Cancelled),
            execution = runner.execute(resolved) => execution,
        };
        if cancel.is_cancelled() && execution.outcome.is_err() {
            return Err(ServiceError::Cancelled);
        }
        let response = HttpResponse::from(execution);
        if let Some((profile_id, token)) = oauth {
            self.observe_oauth_response(&profile_id, &token, &response);
        }
        Ok(response)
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

    fn cache_response(&self, request_id: &str, response: &HttpResponse) {
        let mut responses = self
            .inner
            .responses
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if responses.len() >= 64 {
            responses.clear();
        }
        responses.insert(request_id.to_owned(), response.clone());
    }
}

fn collection_for(
    service: &Service,
    id: &str,
) -> Option<rustman_core::domain::collection::Collection> {
    service
        .snapshot()
        .workspace
        .collections
        .into_iter()
        .find(|collection| collection.id == id)
}

fn variables_for_send(
    service: &Service,
    model: &Request,
    environment: Option<&AppEnvironment>,
    options: &SendRequestOptions,
    globals: &rustman_core::variables::Variables,
) -> (AppEnvironment, Vec<rustman_core::variables::VariableIssue>) {
    let collection = collection_for(service, model.collection_id.as_str());
    Resolver::new(environment, collection.as_ref(), globals)
        .with_overrides(Scope::Iteration, options.iteration_variables.clone())
        .with_overrides(Scope::Local, options.local_variables.clone())
        .with_overrides(Scope::Request, options.variable_overrides.clone())
        .snapshot()
}

/// History entries get an id of their own, so opening one doesn't reopen the
/// tab that sent it.
fn fresh_history_request(sent: &SavedRequest) -> SavedRequest {
    let mut request = sent.clone();
    request.id = uuid::Uuid::new_v4().to_string();
    // Opaque examples and scripts can exceed the history body budget.
    request.postman = None;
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
        let mut metadata = PostmanRequestMetadata::default();
        metadata
            .item
            .insert("response".to_owned(), serde_json::json!(["example"]));
        sent.postman = Some(Box::new(metadata));

        let snapshot = fresh_history_request(&sent);

        assert_ne!(snapshot.id, sent.id);
        assert_eq!(snapshot.body, sent.body);
        assert!(snapshot.postman.is_none());
        assert!(sent.postman.is_some());
    }
}

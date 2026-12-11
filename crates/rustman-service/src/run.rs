//! Asynchronous collection/folder runs over the shared send pipeline.

use std::collections::HashMap;
use std::sync::PoisonError;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::error::ServiceError;
use crate::policy::Action;
use crate::service::{Origin, SendRequestOptions, Service};

/// Options for a batch run.
#[derive(Debug, Clone)]
pub struct RunOptions {
    pub environment_id: Option<String>,
    pub timeout: Option<Duration>,
    /// Parallel requests, clamped to 1..=32.
    pub concurrency: usize,
    /// Safety cap on requests sent, clamped to 1..=1000.
    pub max_requests: usize,
    pub stop_on_error: bool,
    /// Concurrent requests get their own environment copy and don't write
    /// it back. Otherwise two tasks would each write a whole stale object.
    pub isolate_environment: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            environment_id: None,
            timeout: None,
            concurrency: 1,
            max_requests: 1000,
            stop_on_error: false,
            isolate_environment: false,
        }
    }
}

impl RunOptions {
    fn clamped(mut self) -> Self {
        self.concurrency = self.concurrency.clamp(1, 32);
        self.max_requests = self.max_requests.clamp(1, 1000);
        self
    }
}

/// One request's outcome inside a run.
#[derive(Debug, Clone, Serialize)]
pub struct RunResult {
    /// Position in the original request list, so concurrent completion
    /// order never becomes the reporting order.
    pub sequence: usize,
    pub request_id: String,
    pub name: String,
    pub status: Option<u16>,
    pub duration_ms: u64,
    pub tests_passed: usize,
    pub tests_failed: usize,
    pub tests: Vec<rustman_core::script::TestResult>,
    pub script_error: Option<String>,
    pub error: Option<String>,
    pub history_id: Option<String>,
}

impl RunResult {
    fn passed(&self) -> bool {
        self.error.is_none() && self.script_error.is_none() && self.tests_failed == 0
    }
}

/// The live state of one run.
#[derive(Debug, Clone, Serialize)]
pub struct RunState {
    pub id: String,
    pub kind: String,
    /// "running", "completed", "failed", "cancelled" or `stopped_on_error`
    pub status: String,
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
    pub total: usize,
    pub completed: usize,
    pub concurrency: usize,
    pub results: Vec<RunResult>,
}

#[derive(Debug, Serialize)]
pub struct RunSummary {
    pub requests: usize,
    pub completed: usize,
    pub passed: usize,
    pub failed: usize,
    pub tests: usize,
    pub tests_failed: usize,
    pub duration_ms: u64,
    pub average_ms: u64,
    pub status_counts: HashMap<String, usize>,
}

impl RunState {
    pub fn summary(&self) -> RunSummary {
        let duration_ms = self
            .finished_at_ms
            .map_or(0, |finished| finished.saturating_sub(self.started_at_ms));
        let passed = self.results.iter().filter(|result| result.passed()).count();
        let tests = self.results.iter().map(|result| result.tests.len()).sum();
        let tests_failed = self.results.iter().map(|result| result.tests_failed).sum();
        let mut status_counts: HashMap<String, usize> = HashMap::new();
        for result in &self.results {
            let key = result
                .status
                .map_or_else(|| "error".to_owned(), |status| status.to_string());
            *status_counts.entry(key).or_default() += 1;
        }
        RunSummary {
            requests: self.results.len(),
            completed: self.completed,
            passed,
            failed: self.results.len().saturating_sub(passed),
            tests,
            tests_failed,
            duration_ms,
            average_ms: if self.results.is_empty() {
                0
            } else {
                duration_ms / u64::try_from(self.results.len()).unwrap_or(1)
            },
            status_counts,
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

impl Service {
    /// Starts a run and returns at once with its id. `ids` is already
    /// resolved; request order is preserved.
    pub fn start_run(
        &self,
        kind: impl Into<String>,
        ids: Vec<String>,
        options: RunOptions,
    ) -> Result<String, ServiceError> {
        self.authorize(Action::Run, false)?;
        if ids.is_empty() {
            return Err(ServiceError::Invalid(
                "the run has no requests to send".to_owned(),
            ));
        }
        let kind = kind.into();
        let mut options = options.clamped();
        // A collection is usually login → token → business request. Running
        // its requests in parallel would race the shared environment, so the
        // kind decides: Collection and Group are always serial; only a list
        // of already-chosen requests may opt into parallelism.
        if matches!(kind.as_str(), "collection" | "group") {
            options.concurrency = 1;
        }
        options.isolate_environment = kind == "requests" && options.concurrency > 1;
        let ids: Vec<String> = ids.into_iter().take(options.max_requests).collect();
        // Every id must exist before a run is created, so a typo doesn't
        // turn into a half-finished run.
        let workspace = self.snapshot().workspace;
        for id in &ids {
            if !workspace.requests.iter().any(|request| request.id == *id) {
                return Err(ServiceError::NotFound {
                    kind: "request",
                    id: id.clone(),
                });
            }
        }
        let handle = tokio::runtime::Handle::try_current().map_err(|_| {
            ServiceError::Invalid("no async runtime is running to schedule a run".to_owned())
        })?;
        let run_id = format!("run-{}", uuid::Uuid::new_v4());
        let state = RunState {
            id: run_id.clone(),
            kind,
            status: "running".to_owned(),
            started_at_ms: now_ms(),
            finished_at_ms: None,
            total: ids.len(),
            completed: 0,
            concurrency: options.concurrency,
            results: Vec::new(),
        };
        self.inner
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(run_id.clone(), state);
        let cancel = CancellationToken::new();
        self.inner
            .run_cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(run_id.clone(), cancel.clone());
        let service = self.clone();
        let scheduled = run_id.clone();
        handle.spawn(async move {
            service.execute_run(&scheduled, ids, options, cancel).await;
        });
        Ok(run_id)
    }

    pub fn run_state(&self, id: &str) -> Result<RunState, ServiceError> {
        self.inner
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
            .ok_or_else(|| ServiceError::NotFound {
                kind: "run",
                id: id.to_owned(),
            })
    }

    pub fn cancel_run(&self, id: &str) -> Result<RunState, ServiceError> {
        let state = self.run_state(id)?;
        if state.status != "running" {
            // Cancelling a finished run is a no-op, not a claim that it was
            // cancelled.
            return Ok(state);
        }
        if let Some(cancel) = self
            .inner
            .run_cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
        {
            cancel.cancel();
        }
        Ok(state)
    }

    async fn execute_run(
        &self,
        run_id: &str,
        ids: Vec<String>,
        options: RunOptions,
        cancel: CancellationToken,
    ) {
        let isolated_environment = options
            .isolate_environment
            .then(|| match options.environment_id.as_deref() {
                Some(id) => self.get_environment(id).ok(),
                None => self.active_environment(),
            })
            .flatten();
        let mut tasks = JoinSet::new();
        let mut next = 0;
        let mut saw_failure = false;
        let mut cancel_seen = false;
        let mut recorded = 0_usize;
        while (next < ids.len() && !(options.stop_on_error && saw_failure)) || !tasks.is_empty() {
            while tasks.len() < options.concurrency
                && next < ids.len()
                && !(options.stop_on_error && saw_failure)
                && !cancel.is_cancelled()
            {
                let id = ids[next].clone();
                let sequence = next;
                next += 1;
                let service = self.clone();
                let token = cancel.child_token();
                let options = options.clone();
                let environment = isolated_environment.clone();
                tasks.spawn(async move {
                    service
                        .run_one(&id, sequence, environment, &options, token)
                        .await
                });
            }
            if tasks.is_empty() {
                break;
            }
            tokio::select! {
                joined = tasks.join_next() => {
                    match joined {
                        Some(Ok(result)) => {
                            if !result.passed() {
                                saw_failure = true;
                            }
                            self.record_run_result(run_id, result);
                            recorded += 1;
                        }
                        Some(Err(error)) => {
                            log::warn!("a run task ended abruptly: {error}");
                        }
                        None => break,
                    }
                }
                () = cancel.cancelled() => {
                    cancel_seen = true;
                    tasks.abort_all();
                    break;
                }
            }
        }
        let cancelled = cancel_seen || (cancel.is_cancelled() && recorded < ids.len());
        let stopped_on_error =
            !cancelled && options.stop_on_error && saw_failure && recorded < ids.len();
        let status = if cancelled {
            "cancelled"
        } else if stopped_on_error {
            "stopped_on_error"
        } else if saw_failure {
            "failed"
        } else {
            "completed"
        };
        self.finish_run(run_id, status);
    }

    fn record_run_result(&self, run_id: &str, result: RunResult) {
        if let Some(state) = self
            .inner
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(run_id)
        {
            state.completed += 1;
            state.results.push(result);
            state.results.sort_by_key(|result| result.sequence);
        }
    }

    fn finish_run(&self, run_id: &str, status: &str) {
        self.inner
            .run_cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(run_id);
        if let Some(state) = self
            .inner
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(run_id)
        {
            state.finished_at_ms = Some(now_ms());
            status.clone_into(&mut state.status);
        }
    }

    async fn run_one(
        &self,
        id: &str,
        sequence: usize,
        environment: Option<rustman_core::domain::environment::AppEnvironment>,
        options: &RunOptions,
        cancel: CancellationToken,
    ) -> RunResult {
        let name = self
            .get_request(id)
            .map_or_else(|_| id.to_owned(), |request| request.name);
        let started = Instant::now();
        let send_options = SendRequestOptions {
            environment_id: options.environment_id.clone(),
            timeout: options.timeout,
            body_limit: None,
            record_history: true,
            persist_environment: !options.isolate_environment,
            ..SendRequestOptions::default()
        };
        let outcome = if options.isolate_environment {
            match self.get_request(id) {
                Ok(saved) => {
                    self.send_draft(saved, environment, send_options, cancel, Origin::Mcp)
                        .await
                }
                Err(error) => Err(error),
            }
        } else {
            self.send_request(id, send_options, cancel, Origin::Mcp)
                .await
        };
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match outcome {
            Ok(outcome) => {
                let tests_failed = outcome.tests.iter().filter(|test| !test.passed).count();
                RunResult {
                    sequence,
                    request_id: id.to_owned(),
                    name,
                    status: Some(outcome.response.status),
                    duration_ms,
                    tests_passed: outcome.tests.len().saturating_sub(tests_failed),
                    tests_failed,
                    tests: outcome.tests,
                    script_error: outcome.script_error,
                    error: outcome.response.error,
                    history_id: outcome.history_id,
                }
            }
            Err(error) => RunResult {
                sequence,
                request_id: id.to_owned(),
                name,
                status: None,
                duration_ms,
                tests_passed: 0,
                tests_failed: 0,
                tests: Vec::new(),
                script_error: None,
                error: Some(error.to_string()),
                history_id: None,
            },
        }
    }
}

//! Asynchronous collection/folder runs over the shared send pipeline.

use crate::automation::{Execution, Step};
use std::collections::HashMap;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use rustman_core::domain::run::{RunHistorySummary, RunResult, RunState};

use crate::error::ServiceError;
use crate::policy::Action;
use crate::service::{Origin, SendRequestOptions, Service};

/// Options for a batch run.
#[derive(Debug, Clone)]
pub struct RunOptions {
    pub origin: Origin,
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
    pub record_history: bool,
    pub iterations: usize,
    pub delay: Duration,
    pub iteration_data: Vec<HashMap<String, String>>,
    pub variable_overrides: rustman_core::variables::Variables,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            environment_id: None,
            origin: Origin::Gui,
            timeout: None,
            concurrency: 1,
            max_requests: 1000,
            stop_on_error: false,
            isolate_environment: false,
            record_history: true,
            iterations: 1,
            delay: Duration::ZERO,
            iteration_data: Vec::new(),
            variable_overrides: Default::default(),
        }
    }
}

impl RunOptions {
    fn clamped(mut self) -> Self {
        self.concurrency = self.concurrency.clamp(1, 32);
        self.max_requests = self.max_requests.clamp(1, 1000);
        self.iterations = self.iterations.clamp(1, 1000);
        self
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

#[derive(Clone)]
pub(crate) struct RunControl {
    cancel: CancellationToken,
    pause: watch::Sender<bool>,
}

impl RunControl {
    pub(crate) fn new() -> (Self, watch::Receiver<bool>) {
        let (pause, receiver) = watch::channel(false);
        (
            Self {
                cancel: CancellationToken::new(),
                pause,
            },
            receiver,
        )
    }

    fn pause(&self) {
        self.pause.send_replace(true);
    }

    fn resume(&self) {
        self.pause.send_replace(false);
    }
}

struct RunPlan {
    options: RunOptions,
    scenario: Option<Arc<Execution>>,
}

#[derive(Clone, Copy)]
struct RunPosition {
    sequence: usize,
    iteration: usize,
}

/// Wait while paused, and report `true` when cancellation won the race.
async fn wait_until_resumed(pause: &mut watch::Receiver<bool>, cancel: &CancellationToken) -> bool {
    loop {
        if !*pause.borrow() {
            return false;
        }
        tokio::select! {
            changed = pause.changed() => {
                if changed.is_err() {
                    return true;
                }
            }
            () = cancel.cancelled() => return true,
        }
    }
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
        self.schedule(kind.into(), ids, options, None)
    }

    /// A scenario has one private set of bindings, reset for each data row.
    pub fn start_scenario(
        &self,
        name: &str,
        mut steps: Vec<Step>,
        mut options: RunOptions,
    ) -> Result<String, ServiceError> {
        steps.retain(|s| s.enabled);
        let plan = Execution::new(steps).map_err(ServiceError::Invalid)?;
        let ids = plan.ids();
        if let Some(id) = &options.environment_id {
            self.get_environment(id)?;
        }
        options.concurrency = 1;
        options.record_history = false;
        self.schedule(
            format!("flow:{}", rustman_core::text::head_capped(name, 96)),
            ids,
            options,
            Some(Arc::new(plan)),
        )
    }

    fn schedule(
        &self,
        kind: String,
        ids: Vec<String>,
        options: RunOptions,
        scenario: Option<Arc<Execution>>,
    ) -> Result<String, ServiceError> {
        self.authorize(Action::Run, false)?;
        if ids.is_empty() {
            return Err(ServiceError::Invalid(
                "the run has no requests to send".to_owned(),
            ));
        }
        let mut options = options.clamped();
        // Collection and Folder runs default to one worker because scripts
        // commonly carry a token forward. A caller that explicitly chooses
        // more workers gets independent environment copies, so concurrent
        // tasks cannot overwrite each other's stale snapshots.
        options.isolate_environment = scenario.is_some() || options.concurrency > 1;
        let requested = ids.len().saturating_mul(options.iterations);
        if requested > options.max_requests {
            return Err(ServiceError::Limit(format!(
                "the run requires {requested} requests, exceeding the limit of {}",
                options.max_requests
            )));
        }
        let base_ids = ids;
        // Every id must exist before a run is created, so a typo doesn't
        // turn into a half-finished run.
        let workspace = self.snapshot().workspace;
        for id in &base_ids {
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
        let mut work = Vec::new();
        for iteration in 0..options.iterations {
            for id in &base_ids {
                work.push((id.clone(), iteration));
            }
        }
        let run_id = format!("run-{}", uuid::Uuid::new_v4());
        let state = RunState {
            id: run_id.clone(),
            kind,
            status: "running".to_owned(),
            paused: false,
            started_at_ms: now_ms(),
            finished_at_ms: None,
            total: work.len(),
            completed: 0,
            concurrency: options.concurrency,
            results: Vec::new(),
        };
        self.inner
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(run_id.clone(), state.clone());
        let (control, pause) = RunControl::new();
        self.inner
            .run_controls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(run_id.clone(), control.clone());
        let service = self.clone();
        let scheduled = run_id.clone();
        handle.spawn(async move {
            service.persist_run_state(state).await;
            service
                .execute_run(
                    &scheduled,
                    work,
                    Arc::new(RunPlan { options, scenario }),
                    control.cancel.clone(),
                    pause,
                )
                .await;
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

    pub async fn list_run_history(
        &self,
        limit: usize,
    ) -> Result<Vec<RunHistorySummary>, ServiceError> {
        let wanted = limit.clamp(1, 100);
        let store = self.inner.store.clone();
        store
            .run(move |store| {
                rustman_store::run_history_summaries(store.connection(), wanted)
                    .map_err(rustman_core::store::StoreError::new)
            })
            .await
            .map_err(|error| ServiceError::Store(error.to_string()))
    }

    pub async fn run_history_detail(&self, id: &str) -> Result<RunState, ServiceError> {
        if let Some(state) = self
            .inner
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
        {
            return Ok(state);
        }
        let lookup = id.to_owned();
        let store = self.inner.store.clone();
        let found = store
            .run(move |store| {
                rustman_store::run_history_entry(store.connection(), &lookup)
                    .map_err(rustman_core::store::StoreError::new)
            })
            .await
            .map_err(|error| ServiceError::Store(error.to_string()))?;
        found.ok_or_else(|| ServiceError::NotFound {
            kind: "run",
            id: id.to_owned(),
        })
    }

    pub async fn clear_run_history(&self, confirm: bool) -> Result<(), ServiceError> {
        if !confirm {
            return Err(ServiceError::Invalid(
                "clearing run history requires confirmation".to_owned(),
            ));
        }
        self.inner
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, run| run.status == "running");
        let store = self.inner.store.clone();
        store
            .run(|store| {
                rustman_store::clear_run_history(store.connection())
                    .map_err(rustman_core::store::StoreError::new)
            })
            .await
            .map_err(|error| ServiceError::Store(error.to_string()))
    }

    pub async fn rerun_failed(
        &self,
        id: &str,
        options: RunOptions,
    ) -> Result<String, ServiceError> {
        let run = self.run_history_detail(id).await?;
        if run.kind.starts_with("flow:") {
            return Err(ServiceError::Invalid(
                "Rerun the full scenario to restore its bindings".into(),
            ));
        }
        let ids = run.failed_request_ids();
        if ids.is_empty() {
            return Err(ServiceError::Invalid(
                "the run has no failed requests to rerun".to_owned(),
            ));
        }
        self.start_run("rerun_failed", ids, options)
    }

    pub fn cancel_run(&self, id: &str) -> Result<RunState, ServiceError> {
        let mut state = self.run_state(id)?;
        if state.status != "running" {
            // Cancelling a finished run is a no-op, not a claim that it was
            // cancelled.
            return Ok(state);
        }
        let controls = self
            .inner
            .run_controls
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(cancel) = controls.get(id) {
            cancel.resume();
            cancel.cancel.cancel();
            state.paused = false;
            self.set_paused_flag(id, false);
        }
        drop(controls);
        Ok(state)
    }

    /// Stop dispatching new requests. Requests already in flight finish
    /// normally, and their results are recorded while the run is paused.
    pub fn pause_run(&self, id: &str) -> Result<RunState, ServiceError> {
        self.set_run_paused(id, true)
    }

    /// Resume dispatching from the current request boundary.
    pub fn resume_run(&self, id: &str) -> Result<RunState, ServiceError> {
        self.set_run_paused(id, false)
    }

    fn set_run_paused(&self, id: &str, paused: bool) -> Result<RunState, ServiceError> {
        let state = self.run_state(id)?;
        if state.status != "running" {
            return Ok(state);
        }
        let controls = self
            .inner
            .run_controls
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(control) = controls.get(id) else {
            drop(controls);
            return self.run_state(id);
        };
        if paused {
            control.pause();
        } else {
            control.resume();
        }
        self.set_paused_flag(id, paused);
        drop(controls);
        self.run_state(id)
    }

    fn set_paused_flag(&self, id: &str, paused: bool) {
        if let Some(state) = self
            .inner
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(id)
            && state.status == "running"
        {
            state.paused = paused;
        }
    }

    #[allow(clippy::too_many_lines)] // One loop keeps pause/cancel/result ordering auditable.
    async fn execute_run(
        &self,
        run_id: &str,
        work: Vec<(String, usize)>,
        plan: Arc<RunPlan>,
        cancel: CancellationToken,
        mut pause: watch::Receiver<bool>,
    ) {
        let options = &plan.options;
        let isolated_environment = options
            .isolate_environment
            .then(|| match options.environment_id.as_deref() {
                Some(id) => self.get_environment(id).ok(),
                None => self.active_environment(),
            })
            .flatten();
        let mut tasks = JoinSet::new();
        let mut next = 0;
        let total = work.len();
        let mut saw_failure = false;
        let mut cancel_seen = false;
        let mut recorded = 0_usize;
        let mut in_flight = HashMap::new();
        let mut next_launch_at = tokio::time::Instant::now();
        let mut prepared = None;
        while next < total || !tasks.is_empty() {
            if cancel.is_cancelled() {
                cancel_seen = true;
                tasks.abort_all();
                break;
            }
            let paused_now = *pause.borrow();
            let stopped = options.stop_on_error && saw_failure;
            if !paused_now && !stopped && tasks.len() < options.concurrency && next < total {
                let now = tokio::time::Instant::now();
                // Scenario checks run after the predecessor, before any wait or I/O.
                if let Some(flow) = &plan.scenario
                    && prepared != Some(next)
                {
                    let iteration = work[next].1;
                    if next == 0 || iteration != work[next - 1].1 {
                        flow.reset();
                    }
                    let row = options
                        .iteration_data
                        .get(iteration % options.iteration_data.len().max(1));
                    if !flow.should_run(next, row) {
                        next += 1;
                        recorded += 1;
                        if let Some(state) = self
                            .inner
                            .runs
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .get_mut(run_id)
                        {
                            state.completed += 1;
                        }
                        continue;
                    }
                    prepared = Some(next);
                    next_launch_at = next_launch_at.max(now);
                }
                let launch_at = next_launch_at
                    + Duration::from_millis(
                        plan.scenario
                            .as_ref()
                            .and_then(|p| p.step(next).delay())
                            .unwrap_or_default(),
                    );
                if now < launch_at {
                    tokio::select! {
                        joined = tasks.join_next_with_id(), if !tasks.is_empty() => {
                            self.record_task_join(
                                run_id,
                                joined,
                                &mut in_flight,
                                &mut saw_failure,
                                &mut recorded,
                            );
                        }
                        () = tokio::time::sleep_until(launch_at) => {}
                        () = cancel.cancelled() => {
                            cancel_seen = true;
                            tasks.abort_all();
                            break;
                        }
                        changed = pause.changed() => {
                            if changed.is_err() {
                                cancel_seen = true;
                                tasks.abort_all();
                                break;
                            }
                        }
                    }
                    continue;
                }
                let (id, iteration) = work[next].clone();
                let position = RunPosition {
                    sequence: next,
                    iteration,
                };
                next += 1;
                let service = self.clone();
                let token = cancel.child_token();
                let scheduled_delay = options.delay;
                let task_plan = Arc::clone(&plan);
                let environment = isolated_environment.clone();
                let iteration_data = if options.iteration_data.is_empty() {
                    HashMap::new()
                } else {
                    options.iteration_data[iteration % options.iteration_data.len()].clone()
                };
                let scheduled_id = id.clone();
                let task_id = tasks.spawn(async move {
                    service
                        .run_one(
                            &id,
                            position,
                            environment,
                            iteration_data,
                            &task_plan,
                            token,
                        )
                        .await
                });
                in_flight.insert(task_id.id(), (scheduled_id, position));
                next_launch_at = now + scheduled_delay;
                continue;
            }
            if tasks.is_empty() {
                if next >= total || (options.stop_on_error && saw_failure) {
                    break;
                }
                if wait_until_resumed(&mut pause, &cancel).await {
                    cancel_seen = true;
                    tasks.abort_all();
                    break;
                }
                continue;
            }
            tokio::select! {
                joined = tasks.join_next_with_id() => {
                    self.record_task_join(
                        run_id,
                        joined,
                        &mut in_flight,
                        &mut saw_failure,
                        &mut recorded,
                    );
                }
                () = cancel.cancelled() => {
                    cancel_seen = true;
                    tasks.abort_all();
                    break;
                }
                changed = pause.changed(), if paused_now => {
                    if changed.is_err() {
                        cancel_seen = true;
                        tasks.abort_all();
                        break;
                    }
                }
            }
        }
        let cancelled = cancel_seen || (cancel.is_cancelled() && recorded < total);
        let stopped_on_error =
            !cancelled && options.stop_on_error && saw_failure && recorded < total;
        let status = if cancelled {
            "cancelled"
        } else if stopped_on_error {
            "stopped_on_error"
        } else if saw_failure {
            "failed"
        } else {
            "completed"
        };
        self.finish_run(run_id, status).await;
    }

    fn record_task_join(
        &self,
        run_id: &str,
        joined: Option<Result<(tokio::task::Id, RunResult), tokio::task::JoinError>>,
        in_flight: &mut HashMap<tokio::task::Id, (String, RunPosition)>,
        saw_failure: &mut bool,
        recorded: &mut usize,
    ) {
        let Some(joined) = joined else {
            return;
        };
        let result = match joined {
            Ok((task_id, result)) => {
                in_flight.remove(&task_id);
                result
            }
            Err(error) => {
                let task_id = error.id();
                let request = in_flight.remove(&task_id);
                log::warn!("a run task ended abruptly: {error}");
                match request {
                    Some((request_id, position)) => {
                        self.failed_task_result(&request_id, position, &error)
                    }
                    None => return,
                }
            }
        };
        if !result.passed() {
            *saw_failure = true;
        }
        self.record_run_result(run_id, result);
        *recorded += 1;
    }

    fn failed_task_result(
        &self,
        request_id: &str,
        position: RunPosition,
        error: &tokio::task::JoinError,
    ) -> RunResult {
        let name = self
            .get_request(request_id)
            .map_or_else(|_| request_id.to_owned(), |request| request.name);
        RunResult {
            sequence: position.sequence,
            iteration: position.iteration + 1,
            request_id: request_id.to_owned(),
            name,
            method: "?".to_owned(),
            url: String::new(),
            status: None,
            body_size: 0,
            duration_ms: 0,
            tests_passed: 0,
            tests_failed: 0,
            tests: Vec::new(),
            script_error: None,
            error: Some(format!("run task failed: {error}")),
            variable_issues: Vec::new(),
            logs: Vec::new(),
            history_id: None,
        }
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
            let reorder = state
                .results
                .last()
                .is_some_and(|prev| prev.sequence > result.sequence);
            state.results.push(result);
            if reorder {
                state.results.sort_by_key(|result| result.sequence);
            }
        }
    }

    async fn finish_run(&self, run_id: &str, status: &str) {
        self.inner
            .run_controls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(run_id);
        let finished = if let Some(state) = self
            .inner
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(run_id)
        {
            state.finished_at_ms = Some(now_ms());
            state.paused = false;
            status.clone_into(&mut state.status);
            Some(state.clone())
        } else {
            None
        };
        if let Some(state) = finished {
            self.persist_run_state(state).await;
        }
    }

    async fn persist_run_state(&self, state: RunState) {
        let state = crate::redact::run_state_for_storage(state);
        let store = self.inner.store.clone();
        if let Err(error) = store
            .run(move |store| {
                rustman_store::save_run(store.connection(), &state)
                    .map_err(rustman_core::store::StoreError::new)
            })
            .await
        {
            log::warn!("run history could not be saved: {error}");
        }
    }

    #[allow(clippy::too_many_lines)] // Keep the common send path and run result mapping together.
    async fn run_one(
        &self,
        id: &str,
        position: RunPosition,
        environment: Option<rustman_core::domain::environment::AppEnvironment>,
        iteration_data: HashMap<String, String>,
        plan: &RunPlan,
        cancel: CancellationToken,
    ) -> RunResult {
        let options = &plan.options;
        let sequence = position.sequence;
        let name = self.get_request(id).map_or_else(
            |_| id.to_owned(),
            |request| {
                if plan.scenario.is_some()
                    && (request.name.contains("://") || request.name.contains('?'))
                {
                    format!("Step #{}", position.sequence + 1)
                } else {
                    request.name
                }
            },
        );
        let started = Instant::now();
        let mut send_options = SendRequestOptions {
            environment_id: options.environment_id.clone(),
            timeout: options.timeout,
            body_limit: None,
            record_history: options.record_history,
            ephemeral_response: plan.scenario.is_some(),
            persist_environment: !options.isolate_environment,
            persist_shared_script_scopes: !options.isolate_environment,
            iteration_variables: rustman_core::variables::Variables::from_pairs(iteration_data),
            variable_overrides: options.variable_overrides.clone(),
            script_iteration: u64::try_from(position.iteration.saturating_add(1))
                .unwrap_or(u64::MAX),
            ..SendRequestOptions::default()
        };
        let blocked = plan
            .scenario
            .as_ref()
            .is_some_and(|p| !p.prepare(&mut send_options.variable_overrides));
        let outcome = if blocked {
            Err(ServiceError::Invalid(
                "Skipped · missing upstream binding".into(),
            ))
        } else if options.isolate_environment {
            match self.get_request(id) {
                Ok(saved) => {
                    self.send_draft(saved, environment, send_options, cancel, options.origin)
                        .await
                }
                Err(error) => Err(error),
            }
        } else {
            self.send_request(id, send_options, cancel, options.origin)
                .await
        };
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let outcome = match (&plan.scenario, outcome) {
            (Some(p), Ok(mut sent)) => {
                // Never keep interpolated URLs, script output or dynamic test names in scenario history.
                sent.url.clear();
                sent.logs.clear();
                sent.variable_issues.clear();
                for (i, test) in sent.tests.iter_mut().enumerate() {
                    test.name = format!("Script #{}", i + 1);
                }
                sent.script_error = sent.script_error.map(|_| "Script error".into());
                if sent.response.error.is_some() {
                    p.block_if_capturing(sequence);
                    sent.response.error = Some("Request failed".into());
                    Ok(sent)
                } else if p.step(sequence).checks.is_empty() {
                    Ok(sent)
                } else {
                    let checks = Arc::clone(p);
                    tokio::task::spawn_blocking(move || {
                        sent.tests.extend(checks.evaluate(sequence, &sent.response));
                        sent
                    })
                    .await
                    .map_err(|_| {
                        p.block_if_capturing(sequence);
                        ServiceError::Invalid("Assertion worker failed".into())
                    })
                }
            }
            (Some(p), Err(_)) if !blocked => {
                p.block_if_capturing(sequence);
                Err(ServiceError::Invalid("Scenario request failed".into()))
            }
            (_, other) => other,
        };
        match outcome {
            Ok(outcome) => {
                let tests_failed = outcome.tests.iter().filter(|test| !test.passed).count();
                RunResult {
                    sequence: position.sequence,
                    iteration: position.iteration + 1,
                    request_id: id.to_owned(),
                    name,
                    method: outcome.request.method.to_string(),
                    url: outcome.url,
                    status: Some(outcome.response.status),
                    body_size: outcome.response.body_size,
                    duration_ms,
                    tests_passed: outcome.tests.len().saturating_sub(tests_failed),
                    tests_failed,
                    tests: outcome.tests,
                    script_error: outcome.script_error,
                    error: outcome.response.error,
                    variable_issues: outcome
                        .variable_issues
                        .iter()
                        .map(ToString::to_string)
                        .collect(),
                    logs: outcome.logs,
                    history_id: outcome.history_id,
                }
            }
            Err(error) => RunResult {
                sequence: position.sequence,
                iteration: position.iteration + 1,
                request_id: id.to_owned(),
                name,
                method: "?".to_owned(),
                url: String::new(),
                status: None,
                body_size: 0,
                duration_ms,
                tests_passed: 0,
                tests_failed: 0,
                tests: Vec::new(),
                script_error: None,
                error: Some(error.to_string()),
                variable_issues: Vec::new(),
                logs: Vec::new(),
                history_id: None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ServiceSettings;

    async fn panicking_task() -> RunResult {
        panic!("intentional run task panic")
    }

    #[tokio::test]
    async fn join_errors_are_recorded_as_failed_requests() {
        let service = Service::in_memory(ServiceSettings::default()).unwrap();
        let run_id = "run-join-error";
        let position = RunPosition {
            sequence: 7,
            iteration: 1,
        };
        service
            .inner
            .runs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                run_id.to_owned(),
                RunState {
                    id: run_id.to_owned(),
                    kind: "collection".to_owned(),
                    status: "running".to_owned(),
                    paused: false,
                    started_at_ms: now_ms(),
                    finished_at_ms: None,
                    total: 1,
                    completed: 0,
                    concurrency: 1,
                    results: Vec::new(),
                },
            );

        let mut tasks = JoinSet::new();
        let task = tasks.spawn(panicking_task());
        let mut in_flight =
            HashMap::from([(task.id(), ("request-from-join-error".to_owned(), position))]);
        let joined = tasks.join_next_with_id().await;
        let mut saw_failure = false;
        let mut recorded = 0;
        service.record_task_join(
            run_id,
            joined,
            &mut in_flight,
            &mut saw_failure,
            &mut recorded,
        );
        assert!(saw_failure);
        assert_eq!(recorded, 1);
        let state = service.run_state(run_id).unwrap();
        assert_eq!(state.completed, 1);
        assert_eq!(state.results[0].sequence, 7);
        assert_eq!(state.results[0].request_id, "request-from-join-error");
        assert!(
            state.results[0]
                .error
                .as_deref()
                .is_some_and(|error| error.contains("run task failed"))
        );
        service.finish_run(run_id, "failed").await;
        assert_eq!(service.run_state(run_id).unwrap().status, "failed");
    }
}

//! Shared data for collection runs and their durable history.

use std::collections::HashMap;
use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::script::{ScriptLog, TestResult};

/// One request's outcome inside a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunResult {
    /// Position in the original request list, so concurrent completion
    /// order never becomes the reporting order.
    pub sequence: usize,
    pub iteration: usize,
    pub request_id: String,
    pub name: String,
    pub method: String,
    pub url: String,
    pub status: Option<u16>,
    pub body_size: usize,
    pub duration_ms: u64,
    pub tests_passed: usize,
    pub tests_failed: usize,
    pub tests: Vec<TestResult>,
    pub script_error: Option<String>,
    pub error: Option<String>,
    pub variable_issues: Vec<String>,
    pub logs: Vec<ScriptLog>,
    pub history_id: Option<String>,
}

impl RunResult {
    pub fn passed(&self) -> bool {
        self.error.is_none()
            && self.script_error.is_none()
            && self.tests_failed == 0
            && self.status.is_some_and(|status| status < 400)
    }
}

/// The live or finished state of one run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunState {
    pub id: String,
    pub kind: String,
    /// "running", "completed", "failed", "cancelled" or `stopped_on_error`.
    pub status: String,
    /// No new requests are dispatched. Requests already in flight may finish.
    pub paused: bool,
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
    pub total: usize,
    pub completed: usize,
    pub concurrency: usize,
    pub results: Vec<RunResult>,
}

/// Aggregate results for one run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

    /// Request ids that failed, in first-run order. Iterations are collapsed
    /// so rerunning failed requests does not multiply the same failure.
    pub fn failed_request_ids(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut ids = Vec::new();
        for result in &self.results {
            if !result.passed() && seen.insert(result.request_id.clone()) {
                ids.push(result.request_id.clone());
            }
        }
        ids
    }
}

/// A bounded list row for durable run history. Reading the detail loads the
/// request results separately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunHistorySummary {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
    pub total: usize,
    pub completed: usize,
    pub passed: usize,
    pub failed: usize,
}

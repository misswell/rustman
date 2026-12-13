use std::io::{self, Write};
use std::path::Path;

#[cfg(test)]
use rustman_core::run::Run;
use rustman_core::secrets::redact_url;
use rustman_core::text::human_size;
use rustman_service::RunResult;
use serde::Serialize;

/// How one request went.
#[derive(Debug, Serialize)]
pub(crate) struct Outcome {
    pub(crate) name: String,
    pub(crate) method: String,
    pub(crate) url: String,
    /// `0` when no response came back.
    pub(crate) status: u16,
    pub(crate) duration_ms: u64,
    pub(crate) size: usize,
    /// Why nothing came back, or why a script didn't run to the end.
    pub(crate) error: Option<String>,
    pub(crate) tests: Vec<TestOutcome>,
    pub(crate) variable_issues: Vec<String>,
    pub(crate) passed: bool,
    #[serde(skip)]
    pub(crate) iteration: usize,
    #[serde(skip)]
    pub(crate) logs: Vec<rustman_core::script::ScriptLog>,
}

#[derive(Debug, Serialize)]
pub(crate) struct TestOutcome {
    pub(crate) name: String,
    pub(crate) passed: bool,
}

impl Outcome {
    #[cfg(test)]
    pub(crate) fn new(name: &str, run: Run) -> Self {
        let response = run.response.unwrap_or_default();
        let error = response.error.or(run.pre_request.error).or(run.tests.error);
        let tests: Vec<TestOutcome> = run
            .tests
            .tests
            .into_iter()
            .map(|t| TestOutcome {
                name: t.name,
                passed: t.passed,
            })
            .collect();
        Self {
            name: name.to_owned(),
            method: run.request.method.to_string(),
            url: redact_url(&run.url),
            status: response.status,
            duration_ms: response.duration_ms,
            size: response.body_size,
            passed: error.is_none() && response.status < 400 && tests.iter().all(|t| t.passed),
            error,
            tests,
            variable_issues: Vec::new(),
            iteration: 1,
            logs: Vec::new(),
        }
    }

    /// Project the shared Runner result into the CLI's stable report shape.
    pub(crate) fn from_run(result: &RunResult) -> Self {
        let error = result.error.clone().or_else(|| result.script_error.clone());
        let tests: Vec<TestOutcome> = result
            .tests
            .iter()
            .map(|test| TestOutcome {
                name: test.name.clone(),
                passed: test.passed,
            })
            .collect();
        Self {
            name: result.name.clone(),
            method: result.method.clone(),
            url: redact_url(&result.url),
            status: result.status.unwrap_or(0),
            duration_ms: result.duration_ms,
            size: result.body_size,
            passed: error.is_none()
                && result.status.is_some_and(|status| status < 400)
                && tests.iter().all(|test| test.passed),
            error,
            tests,
            variable_issues: result.variable_issues.clone(),
            iteration: result.iteration,
            logs: result.logs.clone(),
        }
    }
}

/// `STATUS  TIME  SIZE  METHOD NAME`, the error after it if any, then a line
/// per failed test.
pub(crate) fn line(out: &mut impl Write, outcome: &Outcome) -> io::Result<()> {
    let (status, time, size) = if outcome.status == 0 {
        ("ERR".to_owned(), "-".to_owned(), "-".to_owned())
    } else {
        (
            outcome.status.to_string(),
            format!("{} ms", outcome.duration_ms),
            human_size(outcome.size),
        )
    };
    write!(
        out,
        "{status:<6} {time:>8}  {size:>9}  {} {}",
        outcome.method, outcome.name
    )?;
    match &outcome.error {
        Some(error) => writeln!(out, "  {error}")?,
        None => writeln!(out)?,
    }
    for test in outcome.tests.iter().filter(|t| !t.passed) {
        writeln!(out, "{:>29}failed: {}", "", test.name)?;
    }
    for issue in &outcome.variable_issues {
        writeln!(out, "{:>29}variable: {issue}", "")?;
    }
    Ok(())
}

pub(crate) fn summary(out: &mut impl Write, outcomes: &[Outcome]) -> io::Result<()> {
    let failed = failures(outcomes);
    let noun = if outcomes.len() == 1 {
        "request"
    } else {
        "requests"
    };
    writeln!(out, "\n{} {noun}, {failed} failed", outcomes.len())
}

pub(crate) fn json(out: &mut impl Write, outcomes: &[Outcome]) -> io::Result<()> {
    #[derive(Serialize)]
    struct Report<'a> {
        requests: &'a [Outcome],
        total: usize,
        failed: usize,
    }
    let report = Report {
        requests: outcomes,
        total: outcomes.len(),
        failed: failures(outcomes),
    };
    serde_json::to_writer_pretty(&mut *out, &report)?;
    writeln!(out)
}

pub(crate) fn failures(outcomes: &[Outcome]) -> usize {
    outcomes.iter().filter(|o| !o.passed).count()
}

pub(crate) fn write_report(path: &Path, kind: &str, outcomes: &[Outcome]) -> Result<(), String> {
    #[derive(Serialize)]
    struct FileOutcome<'a> {
        #[serde(flatten)]
        outcome: &'a Outcome,
        iteration: usize,
        logs: &'a [rustman_core::script::ScriptLog],
    }
    let requests: Vec<_> = outcomes
        .iter()
        .map(|outcome| FileOutcome {
            outcome,
            iteration: outcome.iteration,
            logs: &outcome.logs,
        })
        .collect();
    let bytes = match kind {
        "json" => serde_json::to_vec_pretty(&serde_json::json!({
            "requests": requests,
            "total": outcomes.len(),
            "passed": outcomes.len() - failures(outcomes),
            "failed": failures(outcomes),
            "skipped": 0,
            "duration_ms": outcomes.iter().map(|outcome| outcome.duration_ms).sum::<u64>(),
        }))
        .map_err(|error| format!("cannot serialize JSON report: {error}"))?,
        "html" => html_report(outcomes).into_bytes(),
        "junit" => junit_report(outcomes).into_bytes(),
        other => return Err(format!("unknown report kind '{other}'")),
    };
    std::fs::write(path, bytes).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

fn html_report(outcomes: &[Outcome]) -> String {
    let mut html = String::from(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Rustman report</title>\
         <style>body{font-family:system-ui,sans-serif;margin:2rem;color:#202124}\
         table{border-collapse:collapse;width:100%}td,th{border:1px solid #ddd;padding:.45rem}\
         .pass{color:#16794b}.fail{color:#b42318}</style></head><body>",
    );
    html.push_str(&format!(
        "<h1>Rustman report</h1><p>{} requests, {} passed, {} failed, 0 skipped</p><table>\
         <tr><th>Result</th><th>Status</th><th>Duration</th><th>Method</th><th>Name</th><th>Iteration</th><th>Tests</th><th>Logs</th><th>Error</th></tr>",
        outcomes.len(),
        outcomes.len() - failures(outcomes),
        failures(outcomes)
    ));
    for outcome in outcomes {
        let class = if outcome.passed { "pass" } else { "fail" };
        html.push_str(&format!(
            "<tr><td class=\"{class}\">{}</td><td>{}</td><td>{} ms</td><td>{}</td><td>{}</td>\
             <td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            if outcome.passed { "PASS" } else { "FAIL" },
            outcome.status,
            outcome.duration_ms,
            html_escape(&outcome.method),
            html_escape(&outcome.name),
            outcome.iteration,
            html_escape(&test_details(outcome)),
            html_escape(&log_details(outcome)),
            html_escape(outcome.error.as_deref().unwrap_or(""))
        ));
    }
    html.push_str("</table></body></html>");
    html
}

fn junit_report(outcomes: &[Outcome]) -> String {
    let failed = failures(outcomes);
    let seconds = outcomes
        .iter()
        .map(|outcome| outcome.duration_ms)
        .sum::<u64>() as f64
        / 1000.0;
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <testsuite name=\"Rustman\" tests=\"{}\" failures=\"{failed}\" skipped=\"0\" time=\"{seconds:.3}\">",
        outcomes.len()
    );
    for outcome in outcomes {
        xml.push_str(&format!(
            "<testcase name=\"{}\" classname=\"{}\" time=\"{:.3}\">",
            xml_escape(&outcome.name),
            xml_escape(&outcome.url),
            outcome.duration_ms as f64 / 1000.0
        ));
        xml.push_str(&format!(
            "<system-out>{}</system-out>",
            xml_escape(&format!(
                "status={} iteration={} tests={} logs={}",
                outcome.status,
                outcome.iteration,
                test_details(outcome),
                log_details(outcome)
            ))
        ));
        if !outcome.passed {
            xml.push_str(&format!(
                "<failure message=\"{}\">{}</failure>",
                xml_escape(
                    outcome
                        .error
                        .as_deref()
                        .unwrap_or("request or assertion failed")
                ),
                xml_escape(&format!(
                    "status={} method={} tests={}",
                    outcome.status,
                    outcome.method,
                    outcome.tests.len()
                ))
            ));
        }
        xml.push_str("</testcase>");
    }
    xml.push_str("</testsuite>");
    xml
}

fn test_details(outcome: &Outcome) -> String {
    outcome
        .tests
        .iter()
        .map(|test| {
            format!(
                "{}: {}",
                test.name,
                if test.passed { "passed" } else { "failed" }
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn log_details(outcome: &Outcome) -> String {
    outcome
        .logs
        .iter()
        .map(|log| log.text.as_str())
        .collect::<Vec<_>>()
        .join("; ")
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn xml_escape(text: &str) -> String {
    html_escape(text).replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use rustman_core::domain::collection::SavedRequest;
    use rustman_core::domain::response::HttpResponse;
    use rustman_core::script::{ScriptsOutcome, TestResult};

    use super::*;

    fn outcome(status: u16, error: Option<&str>, tests: &[(&str, bool)]) -> Outcome {
        let request = SavedRequest::new_in("c".into(), "List items".into()).into();
        let run = Run {
            request,
            url: "https://x.io/items".into(),
            pre_request: ScriptsOutcome::default(),
            response: Some(HttpResponse {
                status,
                duration_ms: 12,
                body_size: 1536,
                error: error.map(Into::into),
                ..HttpResponse::default()
            }),
            tests: ScriptsOutcome {
                tests: tests
                    .iter()
                    .map(|(name, passed)| TestResult {
                        name: (*name).to_owned(),
                        passed: *passed,
                    })
                    .collect(),
                ..ScriptsOutcome::default()
            },
        };
        Outcome::new("List items", run)
    }

    fn printed(write: impl Fn(&mut Vec<u8>) -> io::Result<()>) -> String {
        let mut out = Vec::new();
        write(&mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_line_shows_status_time_size_name_and_failed_tests() {
        assert_eq!(
            printed(|out| line(out, &outcome(200, None, &[]))),
            "200       12 ms     1.5 KB  GET List items\n"
        );
        assert_eq!(
            printed(|out| line(out, &outcome(0, Some("Connection failed: refused"), &[]))),
            "ERR           -          -  GET List items  Connection failed: refused\n"
        );
        assert_eq!(
            printed(|out| line(out, &outcome(200, None, &[("ok", true), ("has id", false)]))),
            "200       12 ms     1.5 KB  GET List items\n                             failed: has id\n"
        );
    }

    #[test]
    fn failures_are_errors_statuses_from_400_and_failed_tests() {
        let outcomes = [
            outcome(200, None, &[("ok", true)]),
            outcome(399, None, &[]),
            outcome(400, None, &[]),
            outcome(0, Some("x"), &[]),
            outcome(200, None, &[("no", false)]),
        ];
        assert_eq!(failures(&outcomes), 3);
        assert_eq!(
            printed(|out| summary(out, &outcomes)),
            "\n5 requests, 3 failed\n"
        );
    }
}

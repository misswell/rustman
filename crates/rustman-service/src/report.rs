//! Report renderers over the shared durable run model.

use rustman_core::domain::run::RunState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportFormat {
    Json,
    Html,
    Junit,
}

impl ReportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Html => "html",
            Self::Junit => "xml",
        }
    }
}

pub fn render(run: &RunState, format: ReportFormat) -> Result<Vec<u8>, String> {
    match format {
        ReportFormat::Json => serde_json::to_vec_pretty(&serde_json::json!({
            "run": run,
            "summary": run.summary(),
            "skipped": run.completed.saturating_sub(run.results.len()),
        }))
        .map_err(|error| format!("run report couldn't be serialized: {error}")),
        ReportFormat::Html => Ok(html(run).into_bytes()),
        ReportFormat::Junit => Ok(junit(run).into_bytes()),
    }
}

fn html(run: &RunState) -> String {
    let summary = run.summary();
    let skipped = run.completed.saturating_sub(summary.requests);
    let max = run
        .results
        .iter()
        .map(|r| r.duration_ms)
        .max()
        .unwrap_or_default();
    let rate = summary
        .passed
        .saturating_mul(100)
        .checked_div(summary.requests)
        .map_or_else(|| "—".to_owned(), |n| format!("{n}%"));
    let mut html = String::from(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Rustman run</title>\
         <style>body{font-family:system-ui,sans-serif;margin:2rem;color:#202124}\
         table{border-collapse:collapse;width:100%}td,th{border:1px solid #ddd;padding:.45rem}\
         .pass{color:#16794b}.fail{color:#b42318}</style></head><body>",
    );
    html.push_str(&format!(
        "<h1>{}</h1><p>Rustman run {} · {} · {} requests · {} passed · {} failed · {} ms</p><p>Pass rate {rate} · {skipped} skipped · {}/{} checks passed · slowest {max} ms</p>\
         <table><tr><th>Result</th><th>Status</th><th>Iteration</th><th>Duration</th>\
         <th>Method</th><th>Name</th><th>Tests</th><th>Logs</th><th>Error</th></tr>",
        escape(run.kind.trim_start_matches("flow:")),
        escape(&run.id),
        escape(&run.status),
        summary.requests,
        summary.passed,
        summary.failed,
        summary.duration_ms,
        summary.tests.saturating_sub(summary.tests_failed),
        summary.tests
    ));
    for result in &run.results {
        let passed = result.passed();
        let tests = result
            .tests
            .iter()
            .map(|test| {
                format!(
                    "{} {}",
                    if test.passed { "PASS" } else { "FAIL" },
                    test.name
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        let logs = result
            .logs
            .iter()
            .map(|log| format!("{}: {}", log.source.label(), log.text))
            .collect::<Vec<_>>()
            .join("; ");
        html.push_str(&format!(
            "<tr><td class=\"{}\">{}</td><td>{}</td><td>{}</td><td>{} ms</td>\
             <td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            if passed { "pass" } else { "fail" },
            if passed { "PASS" } else { "FAIL" },
            result
                .status
                .map_or_else(|| "ERR".to_owned(), |value| value.to_string()),
            result.iteration,
            result.duration_ms,
            escape(&result.method),
            escape(&result.name),
            escape(&tests),
            escape(&logs),
            escape(
                result
                    .error
                    .as_deref()
                    .or(result.script_error.as_deref())
                    .unwrap_or_default()
            )
        ));
    }
    html.push_str("</table></body></html>");
    html
}

fn junit(run: &RunState) -> String {
    let summary = run.summary();
    let seconds = summary.duration_ms as f64 / 1000.0;
    // A guarded step consumes a position but creates no HTTP result. Only
    // scenarios have sequence gaps, and their runner caps the plan at 1000.
    let skipped = if run.kind.starts_with("flow:") {
        run.completed.min(1000).saturating_sub(summary.requests)
    } else {
        0
    };
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <testsuite name=\"Rustman run {}\" tests=\"{}\" failures=\"{}\" skipped=\"{skipped}\" time=\"{seconds:.3}\">",
        xml_escape(&run.id),
        summary.requests + skipped,
        summary.failed
    );
    for result in &run.results {
        xml.push_str(&format!(
            "<testcase name=\"{}\" classname=\"{}\" time=\"{:.3}\">",
            xml_escape(&result.name),
            xml_escape(&result.url),
            result.duration_ms as f64 / 1000.0
        ));
        let tests = result
            .tests
            .iter()
            .map(|test| format!("{}={}", test.name, test.passed))
            .collect::<Vec<_>>()
            .join(" ");
        xml.push_str(&format!(
            "<system-out>{}</system-out>",
            xml_escape(&format!(
                "status={} iteration={} tests={}",
                result.status.unwrap_or(0),
                result.iteration,
                tests
            ))
        ));
        if !result.passed() {
            let failure = result
                .error
                .as_deref()
                .or(result.script_error.as_deref())
                .unwrap_or("request or assertion failed");
            xml.push_str(&format!(
                "<failure message=\"{}\">{}</failure>",
                xml_escape(failure),
                xml_escape(failure)
            ));
        }
        xml.push_str("</testcase>");
    }
    if skipped > 0 {
        let sent: std::collections::HashSet<_> = run.results.iter().map(|r| r.sequence).collect();
        for i in (0..run.completed.min(1000))
            .filter(|i| !sent.contains(i))
            .take(skipped)
        {
            xml.push_str(&format!(
                r#"<testcase name="Step #{}"><skipped message="Condition not met"/></testcase>"#,
                i + 1
            ));
        }
    }
    xml.push_str("</testsuite>");
    xml
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use rustman_core::domain::run::RunResult;

    use super::*;

    fn run() -> RunState {
        RunState {
            id: "run".into(),
            kind: "collection".into(),
            status: "failed".into(),
            paused: false,
            started_at_ms: 1,
            finished_at_ms: Some(26),
            total: 1,
            completed: 1,
            concurrency: 1,
            results: vec![RunResult {
                sequence: 0,
                iteration: 1,
                request_id: "r".into(),
                name: "<request>".into(),
                method: "GET".into(),
                url: "https://api.test/x".into(),
                status: Some(500),
                body_size: 0,
                duration_ms: 20,
                tests_passed: 0,
                tests_failed: 1,
                tests: Vec::new(),
                script_error: None,
                error: Some("<server error>".into()),
                variable_issues: Vec::new(),
                logs: Vec::new(),
                history_id: None,
            }],
        }
    }

    #[test]
    fn all_formats_report_the_shared_run_and_escape_markup() {
        let run = run();
        let json: serde_json::Value =
            serde_json::from_slice(&render(&run, ReportFormat::Json).unwrap()).unwrap();
        assert_eq!(json["run"]["id"], "run");
        assert_eq!(json["run"]["results"][0]["status"], 500);
        assert_eq!(json["summary"]["failed"], 1);

        let html = String::from_utf8(render(&run, ReportFormat::Html).unwrap()).unwrap();
        assert!(html.contains("&lt;request&gt;"));
        assert!(!html.contains("<request>"));

        let junit = String::from_utf8(render(&run, ReportFormat::Junit).unwrap()).unwrap();
        assert!(junit.contains("failures=\"1\""));
        assert!(junit.contains("&lt;server error&gt;"));
    }
}

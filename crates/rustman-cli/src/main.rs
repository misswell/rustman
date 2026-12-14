//! `rustman-cli`: sends the requests of a Rustman collection from the
//! command line, for scripts and CI.

mod args;
mod report;
mod source;

use std::io::{self, Write};
use std::process::ExitCode;

use rustman_core::domain::group::{Group, ImportedCollection};
use rustman_core::store::Change;
use rustman_service::{Origin, PermissionMode, Service, ServiceSettings};

use crate::args::{Command, RunOptions, USAGE};
use crate::report::Outcome;

fn main() -> ExitCode {
    if rustman_service::run_postman_worker_if_requested() {
        return ExitCode::SUCCESS;
    }
    if log::set_logger(&StderrLog).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
    match args::utf8(std::env::args_os().skip(1)).and_then(args::parse) {
        Ok(Command::Run(options)) => match run(&options) {
            Ok(0) => ExitCode::SUCCESS,
            Ok(_) => ExitCode::FAILURE,
            Err(e) => {
                eprintln!("rustman-cli: {e}");
                ExitCode::from(2)
            }
        },
        Ok(Command::Help) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Command::Version) => {
            println!("rustman-cli {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rustman-cli: {e}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// The library crates' warnings, such as a saved request that couldn't be
/// read, on stderr.
struct StderrLog;

fn ready_sequences(
    sequences: impl IntoIterator<Item = usize>,
    cursor: usize,
    finished: bool,
) -> Vec<usize> {
    let mut next = cursor;
    let mut ready = Vec::new();
    for sequence in sequences {
        if sequence < next {
            continue;
        }
        if !finished && sequence != next {
            break;
        }
        ready.push(sequence);
        next = sequence + 1;
    }
    ready
}

impl log::Log for StderrLog {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Warn && metadata.target().starts_with("rustman")
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("rustman-cli: {}", record.args());
        }
    }

    fn flush(&self) {}
}

/// Sends the requests in order, reporting each as it finishes, and returns
/// how many failed.
#[allow(clippy::too_many_lines)]
fn run(options: &RunOptions) -> Result<usize, String> {
    let loaded = source::load(options)?;
    let requests: Vec<(String, String)> = loaded
        .collections
        .iter()
        .flat_map(ImportedCollection::all_requests)
        .filter(|r| {
            options
                .request
                .as_ref()
                .is_none_or(|wanted| r.id == *wanted || r.name == *wanted)
        })
        .map(|request| (request.id.clone(), request.name.clone()))
        .collect();
    if requests.is_empty() {
        return Err(match &options.request {
            Some(wanted) => format!("no request is called '{wanted}'"),
            None => "the collection has no requests".to_owned(),
        });
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start the async runtime: {e}"))?;

    let output_error = |e: io::Error| format!("cannot write the results: {e}");
    let ids: Vec<String> = requests.into_iter().map(|(id, _)| id).collect();
    let (outcomes, cookies_json, globals) = runtime.block_on(async {
        let service = service_for(&loaded, options).await?;
        let mut out = io::stdout().lock();
        let iteration_data = options
            .data
            .as_deref()
            .map(load_iteration_data)
            .transpose()?
            .unwrap_or_default();
        let run_id = service
            .start_run(
                "requests",
                ids,
                rustman_service::RunOptions {
                    origin: Origin::Cli,
                    environment_id: Some(loaded.env.id.clone()),
                    timeout: Some(options.timeout),
                    concurrency: options.concurrency,
                    stop_on_error: options.stop_on_error,
                    record_history: false,
                    iterations: options.iterations,
                    delay: options.delay,
                    iteration_data,
                    variable_overrides: loaded.overrides.clone(),
                    ..rustman_service::RunOptions::default()
                },
            )
            .map_err(|error| error.to_string())?;
        let mut outcomes = Vec::new();
        let mut next_sequence = 0;
        loop {
            let state = service
                .run_state(&run_id)
                .map_err(|error| error.to_string())?;
            let ready = ready_sequences(
                state.results.iter().map(|result| result.sequence),
                next_sequence,
                state.status != "running",
            );
            for result in state
                .results
                .iter()
                .filter(|result| ready.binary_search(&result.sequence).is_ok())
            {
                let outcome = Outcome::from_run(result);
                if !options.json {
                    report::line(&mut out, &outcome).map_err(output_error)?;
                }
                outcomes.push(outcome);
                next_sequence = result.sequence + 1;
            }
            if state.status != "running" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
        if options.json {
            report::json(&mut out, &outcomes)
        } else {
            report::summary(&mut out, &outcomes)
        }
        .map_err(output_error)?;
        out.flush().map_err(output_error)?;
        Ok::<_, String>((
            outcomes,
            service.cookie_jar_json().ok(),
            service.settings().globals,
        ))
    })?;
    if let Some(cookies_json) = cookies_json
        && loaded.cookies_json.as_deref().unwrap_or("[]") != cookies_json
    {
        match runtime.block_on(Service::persist_cookie_jar_to_data_dir(
            &loaded.data_dir,
            &cookies_json,
        )) {
            Ok(true) => {}
            Ok(false) => eprintln!(
                "rustman-cli: cookies from this run were not saved because no writable Rustman data directory is available"
            ),
            Err(error) => eprintln!("rustman-cli: cookies from this run were not saved: {error}"),
        }
    }
    if globals != loaded.globals {
        match rustman_service::persist_globals_to_data_dir(&loaded.data_dir, &globals) {
            Ok(true) => {}
            Ok(false) => eprintln!(
                "rustman-cli: Globals from this run were applied in memory but not saved because no writable Rustman data directory is available"
            ),
            Err(error) => eprintln!("rustman-cli: Globals from this run were not saved: {error}"),
        }
    }
    if let (Some(kind), Some(path)) = (options.report.as_deref(), options.output.as_deref()) {
        report::write_report(path, kind, &outcomes)?;
    }
    Ok(report::failures(&outcomes))
}

fn load_iteration_data(
    path: &std::path::Path,
) -> Result<Vec<std::collections::HashMap<String, String>>, String> {
    let extension = path
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let rows: Vec<std::collections::HashMap<String, String>> = match extension.as_str() {
        "json" => {
            let text = std::fs::read_to_string(path)
                .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
            let values: Vec<serde_json::Map<String, serde_json::Value>> =
                serde_json::from_str(&text)
                    .map_err(|error| format!("iteration JSON is invalid: {error}"))?;
            values
                .into_iter()
                .map(|row| {
                    row.into_iter()
                        .map(|(key, value)| {
                            let value = match value {
                                serde_json::Value::String(value) => value,
                                other => other.to_string(),
                            };
                            (key, value)
                        })
                        .collect()
                })
                .collect()
        }
        "csv" => {
            let mut reader = csv::ReaderBuilder::new()
                .trim(csv::Trim::All)
                .from_path(path)
                .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
            let headers = reader
                .headers()
                .map_err(|error| format!("iteration CSV has no header: {error}"))?
                .clone();
            reader
                .records()
                .map(|record| {
                    let record =
                        record.map_err(|error| format!("iteration CSV is invalid: {error}"))?;
                    Ok(headers
                        .iter()
                        .zip(record.iter())
                        .map(|(key, value)| (key.to_owned(), value.to_owned()))
                        .collect())
                })
                .collect::<Result<_, String>>()?
        }
        _ => {
            return Err(format!(
                "iteration data must be a .json or .csv file, not {}",
                path.display()
            ));
        }
    };
    if rows.is_empty() {
        return Err(format!("iteration data in {} is empty", path.display()));
    }
    Ok(rows)
}

/// Loads the CLI's sources into an in-memory service. The service owns the
/// send pipeline, so scripts, variable changes and history behave as in the
/// GUI, while a CLI run never opens the app's database for writing.
async fn service_for(loaded: &source::Loaded, options: &RunOptions) -> Result<Service, String> {
    let mut settings = ServiceSettings {
        timeout: options.timeout,
        permission: PermissionMode::FullAccess,
        global_pre_request_script: if options.scripts {
            loaded.global.pre_request.clone()
        } else {
            String::new()
        },
        global_test_script: if options.scripts {
            loaded.global.test.clone()
        } else {
            String::new()
        },
        globals: loaded.globals.clone(),
        tls: loaded.local_settings.tls,
        client_certificates: loaded.local_settings.client_certificates.clone(),
        oauth_profiles: loaded.local_settings.oauth_profiles.clone(),
        ..ServiceSettings::default()
    };
    settings.tls.accept_invalid_certs = options.insecure;
    let service = Service::in_memory_for_workspace_with_cookies(
        settings,
        &loaded.data_dir,
        loaded.cookies_json.as_deref(),
    )
    .map_err(|error| error.to_string())?;

    let mut changes = Vec::new();
    for imported in &loaded.collections {
        changes.push(Change::PutCollection(imported.collection.clone()));
        changes.extend(
            imported
                .all_groups()
                .into_iter()
                .map(Group::from)
                .map(Change::AddGroup),
        );
        changes.extend(imported.all_requests().into_iter().map(|request| {
            let mut request = request.clone();
            if !options.scripts {
                request.pre_request_script.clear();
                request.test_script.clear();
            }
            Change::PutRequest(Box::new(request))
        }));
    }
    let mut environment = loaded.env.clone();
    environment.is_active = true;
    changes.push(Change::PutEnvironment(environment));
    service
        .apply(changes, Origin::Cli)
        .await
        .map_err(|error| error.to_string())?;
    Ok(service)
}

#[cfg(test)]
mod cursor_tests {
    use super::ready_sequences;

    #[test]
    fn waits_for_missing_sequence_and_never_repeats_results() {
        assert!(ready_sequences([1], 0, false).is_empty());
        assert_eq!(ready_sequences([0, 1], 0, false), [0, 1]);
        assert_eq!(ready_sequences([0, 1, 2], 2, true), [2]);
        assert_eq!(ready_sequences([1, 3], 0, true), [1, 3]);
    }
}

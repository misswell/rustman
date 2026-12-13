//! `rustman-cli`: sends the requests of a Rustman collection from the
//! command line, for scripts and CI.

mod args;
mod report;
mod source;

use std::io::{self, Write};
use std::process::ExitCode;

use rustman_core::domain::group::{Group, ImportedCollection};
use rustman_core::store::Change;
use rustman_service::{Origin, PermissionMode, SendRequestOptions, Service, ServiceSettings};
use tokio_util::sync::CancellationToken;

use crate::args::{Command, RunOptions, USAGE};
use crate::report::Outcome;

fn main() -> ExitCode {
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
    let (outcomes, cookies_json) = runtime.block_on(async {
        let service = service_for(&loaded, options).await?;
        let mut out = io::stdout().lock();
        let mut outcomes = Vec::with_capacity(requests.len());
        for (id, name) in requests {
            let outcome = service
                .send_request(
                    &id,
                    SendRequestOptions {
                        environment_id: Some(loaded.env.id.clone()),
                        timeout: Some(options.timeout),
                        record_history: false,
                        variable_overrides: loaded.overrides.clone(),
                        ..SendRequestOptions::default()
                    },
                    CancellationToken::new(),
                    Origin::Cli,
                )
                .await
                .map_or_else(
                    |error| Outcome::failed(&name, error.to_string()),
                    |sent| Outcome::from_send(&name, &sent),
                );
            if !options.json {
                report::line(&mut out, &outcome).map_err(output_error)?;
            }
            outcomes.push(outcome);
        }
        if options.json {
            report::json(&mut out, &outcomes)
        } else {
            report::summary(&mut out, &outcomes)
        }
        .map_err(output_error)?;
        out.flush().map_err(output_error)?;
        Ok::<_, String>((outcomes, service.cookie_jar_json().ok()))
    })?;
    if let Some(cookies_json) = cookies_json
        && loaded.cookies_json.as_deref().unwrap_or("[]") != cookies_json
    {
        match source::persist_cookie_jar(&loaded.data_dir, &cookies_json) {
            Ok(true) => {}
            Ok(false) => eprintln!(
                "rustman-cli: cookies from this run were not saved because no writable Rustman data directory is available"
            ),
            Err(error) => eprintln!("rustman-cli: cookies from this run were not saved: {error}"),
        }
    }
    Ok(report::failures(&outcomes))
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

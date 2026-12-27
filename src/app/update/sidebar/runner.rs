use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use iced::Task;

use crate::app::AppState;
use crate::message::{Message, RunnerMsg, SidebarMsg};

pub(super) fn handle(state: &mut AppState, msg: RunnerMsg) -> Task<Message> {
    if state.runner.busy()
        && matches!(
            msg,
            RunnerMsg::CollectionSelected(_)
                | RunnerMsg::FolderSelected(_)
                | RunnerMsg::ClearRequest
                | RunnerMsg::Start
                | RunnerMsg::RerunFailed(_)
        )
    {
        return Task::none();
    }
    match msg {
        RunnerMsg::ResultPage { history, page } => {
            if history {
                state.runner.history_page = page;
            } else {
                state.runner.result_page = page;
            }
        }
        RunnerMsg::ClearRequest => state.runner.request_id = None,
        RunnerMsg::CollectionSelected(id) => {
            state.runner.request_id = None;
            state.runner.collection_id = Some(id);
            state.runner.folder_id = None;
            state.runner.run_id = None;
            state.runner.run = None;
        }
        RunnerMsg::FolderSelected(id) => {
            state.runner.request_id = None;
            state.runner.folder_id = (!id.is_empty()).then_some(id);
            state.runner.run_id = None;
            state.runner.run = None;
        }
        RunnerMsg::EnvironmentSelected(id) => {
            state.runner.environment_id = (!id.is_empty()).then_some(id);
        }
        RunnerMsg::IterationsChanged(value) => state.runner.iterations = value,
        RunnerMsg::DelayChanged(value) => state.runner.delay_ms = value,
        RunnerMsg::ConcurrencyChanged(value) => state.runner.concurrency = value,
        RunnerMsg::StopOnErrorToggled(value) => state.runner.stop_on_error = value,
        RunnerMsg::ChooseDataFile => return choose_data_file(),
        RunnerMsg::DataFileLoaded(result) => match result {
            Ok(Some((file_name, rows))) => {
                state.runner.data_file_name = Some(file_name);
                state.runner.iteration_data = rows;
                state.runner.error = None;
            }
            Ok(None) => {}
            Err(error) => state.runner.error = Some(error),
        },
        RunnerMsg::ClearDataFile => {
            state.runner.data_file_name = None;
            state.runner.iteration_data.clear();
        }
        RunnerMsg::Start => return start(state),
        RunnerMsg::Started(result) => {
            state.runner.starting = false;
            match result {
                Ok(run_id) => {
                    state.runner.result_page = 0;
                    state.runner.run_id = Some(run_id.clone());
                    state.runner.selected_history = None;
                    state.runner.history_detail = None;
                    state.runner.response_detail = None;
                    state.runner.error = None;
                    return poll(state, run_id);
                }
                Err(error) => state.runner.error = Some(error),
            }
        }
        RunnerMsg::Pause => return set_paused(state, true),
        RunnerMsg::Resume => return set_paused(state, false),
        RunnerMsg::Cancel => {
            let Some(service) = state.service.clone() else {
                return Task::none();
            };
            let Some(run_id) = state.runner.run_id.clone() else {
                return Task::none();
            };
            return Task::perform(
                async move {
                    service
                        .cancel_run(&run_id)
                        .map_err(|error| error.to_string())
                },
                |result| Message::Sidebar(SidebarMsg::Runner(RunnerMsg::Ticked(result))),
            );
        }
        RunnerMsg::Ticked(result) => match result {
            Ok(run) => {
                let running = run.status == "running";
                let run_id = state
                    .runner
                    .run_id
                    .clone()
                    .unwrap_or_else(|| run.id.clone());
                state.runner.run = Some(run);
                state.runner.error = None;
                if running {
                    return poll(state, run_id);
                }
                return load_history(state);
            }
            Err(error) => {
                state.runner.run_id = None;
                state.runner.run = None;
                state.runner.error = Some(error)
            }
        },
        RunnerMsg::LoadHistory => return load_history(state),
        RunnerMsg::HistoryLoaded(result) => match result {
            Ok(history) => {
                state.runner.history = history;
                state.runner.error = None;
            }
            Err(error) => state.runner.error = Some(error),
        },
        RunnerMsg::HistoryOpened(id) => {
            state.runner.selected_history = Some(id.clone());
            return open_history(state, id);
        }
        RunnerMsg::HistoryDetailLoaded(id, _)
            if state.runner.selected_history.as_ref() != Some(&id) =>
        {
            return Task::none();
        }
        RunnerMsg::HistoryDetailLoaded(_, result) => match result {
            Ok(run) => {
                state.runner.history_page = 0;
                state.runner.history_detail = Some(run);
                state.runner.response_detail = None;
                state.runner.error = None;
            }
            Err(error) => state.runner.error = Some(error),
        },
        RunnerMsg::ClearHistory => return clear_history(state),
        RunnerMsg::HistoryCleared(result) => match result {
            Ok(()) => {
                state.runner.history.clear();
                state.runner.selected_history = None;
                state.runner.history_detail = None;
                state.runner.response_detail = None;
                state.runner.error = None;
            }
            Err(error) => state.runner.error = Some(error),
        },
        RunnerMsg::ResponseOpened(id) => return open_response(state, id),
        RunnerMsg::ResponseLoaded(result) => match *result {
            Ok(entry) => {
                state.runner.response_detail = entry.response.is_some().then_some(entry);
                state.runner.error = None;
            }
            Err(error) => {
                state.runner.error = Some(error);
                state.runner.response_detail = None;
            }
        },
        RunnerMsg::RerunFailed(id) => return rerun_failed(state, id),
        RunnerMsg::RerunFinished(result) => {
            state.runner.starting = false;
            match result {
                Ok(run_id) => {
                    state.runner.result_page = 0;
                    state.runner.run_id = Some(run_id.clone());
                    state.runner.history_detail = None;
                    state.runner.response_detail = None;
                    state.runner.error = None;
                    return poll(state, run_id);
                }
                Err(error) => state.runner.error = Some(error),
            }
        }
        RunnerMsg::ExportReport(format) => return export_report(state, format),
        RunnerMsg::ReportExported(result) => match result {
            Ok(Some(path)) => {
                state.runner.error = None;
                state.status_message = Some(format!(
                    "Run report exported to {}",
                    path.file_name()
                        .and_then(std::ffi::OsStr::to_str)
                        .unwrap_or("the selected file")
                ));
            }
            Ok(None) => {}
            Err(error) => state.runner.error = Some(error),
        },
    }
    Task::none()
}

fn start(state: &mut AppState) -> Task<Message> {
    let Some(service) = state.service.clone() else {
        state.runner.error = Some("The shared workspace service isn't available.".to_owned());
        return Task::none();
    };
    let options = match run_options(state) {
        Ok(options) => options,
        Err(error) => {
            state.runner.error = Some(error);
            return Task::none();
        }
    };
    let collection_id = state.runner.collection_id.clone().or_else(|| {
        state
            .collections
            .first()
            .map(|collection| collection.id.clone())
    });
    let Some(collection_id) = collection_id else {
        state.runner.error = Some("Create a collection before running it.".to_owned());
        return Task::none();
    };
    state.runner.collection_id = Some(collection_id.clone());
    state.runner.starting = true;
    state.runner.run_id = None;
    state.runner.run = None;
    state.runner.error = None;
    let folder = state.runner.folder_id.clone();
    let request = state.runner.request_id.clone();
    Task::perform(
        async move {
            // Resolve the selection off the UI thread. A missing single request
            // must never silently widen a run to the entire collection.
            // The shared service has its own snapshot. Refresh through the
            // FIFO store thread after the GUI's pending saves.
            service.refresh().await.map_err(|e| e.to_string())?;
            let (kind, ids) = if let Some(id) = request {
                let saved = service.get_request(&id).map_err(|e| e.to_string())?;
                if saved.collection_id != collection_id {
                    return Err("Request moved to a different collection.".into());
                }
                ("request", vec![id])
            } else {
                let tree = service
                    .collection_tree(&collection_id)
                    .map_err(|e| e.to_string())?;
                let (kind, requests) = if let Some(folder) = folder {
                    (
                        "folder",
                        tree.requests_for_group(&folder).ok_or_else(|| {
                            "The selected folder is no longer in this collection.".to_owned()
                        })?,
                    )
                } else {
                    ("collection", tree.all_requests())
                };
                (kind, requests.into_iter().map(|r| r.id.clone()).collect())
            };
            if ids.is_empty() {
                return Err("The collection has no requests.".into());
            }
            service
                .start_run(kind, ids, options)
                .map_err(|error| error.to_string())
        },
        |result| Message::Sidebar(SidebarMsg::Runner(RunnerMsg::Started(result))),
    )
}

fn set_paused(state: &AppState, paused: bool) -> Task<Message> {
    let Some(service) = state.service.clone() else {
        return Task::none();
    };
    let Some(run_id) = state.runner.run_id.clone() else {
        return Task::none();
    };
    Task::perform(
        async move {
            let result = if paused {
                service.pause_run(&run_id)
            } else {
                service.resume_run(&run_id)
            };
            result.map_err(|error| error.to_string())
        },
        |result| Message::Sidebar(SidebarMsg::Runner(RunnerMsg::Ticked(result))),
    )
}

fn run_options(state: &AppState) -> Result<rustman_service::RunOptions, String> {
    let iterations = state
        .runner
        .iterations
        .parse::<usize>()
        .ok()
        .filter(|value| (1..=1000).contains(value))
        .ok_or_else(|| "Iterations must be between 1 and 1000.".to_owned())?;
    let delay_ms = state
        .runner
        .delay_ms
        .parse::<u64>()
        .map_err(|_| "Delay must be milliseconds.".to_owned())?;
    let concurrency = state
        .runner
        .concurrency
        .parse::<usize>()
        .ok()
        .filter(|value| (1..=32).contains(value))
        .ok_or_else(|| "Concurrency must be between 1 and 32.".to_owned())?;
    Ok(rustman_service::RunOptions {
        origin: rustman_service::Origin::Gui,
        environment_id: state.runner.environment_id.clone(),
        concurrency,
        stop_on_error: state.runner.stop_on_error,
        record_history: true,
        iterations,
        delay: Duration::from_millis(delay_ms),
        iteration_data: state.runner.iteration_data.clone(),
        ..rustman_service::RunOptions::default()
    })
}

fn load_history(state: &AppState) -> Task<Message> {
    let Some(service) = state.service.clone() else {
        return Task::none();
    };
    Task::perform(
        async move {
            service
                .list_run_history(100)
                .await
                .map_err(|error| error.to_string())
        },
        |result| Message::Sidebar(SidebarMsg::Runner(RunnerMsg::HistoryLoaded(result))),
    )
}

fn open_history(state: &AppState, id: String) -> Task<Message> {
    let Some(service) = state.service.clone() else {
        return Task::none();
    };
    let wanted = id.clone();
    Task::perform(
        async move {
            service
                .run_history_detail(&id)
                .await
                .map_err(|error| error.to_string())
        },
        move |result| {
            Message::Sidebar(SidebarMsg::Runner(RunnerMsg::HistoryDetailLoaded(
                wanted.clone(),
                result,
            )))
        },
    )
}

fn open_response(state: &AppState, id: String) -> Task<Message> {
    let Some(service) = state.service.clone() else {
        return Task::none();
    };
    Task::perform(
        async move {
            service
                .history_detail(&id)
                .await
                .map_err(|error| error.to_string())
        },
        |result| {
            Message::Sidebar(SidebarMsg::Runner(RunnerMsg::ResponseLoaded(Box::new(
                result,
            ))))
        },
    )
}

fn clear_history(state: &AppState) -> Task<Message> {
    let Some(service) = state.service.clone() else {
        return Task::none();
    };
    Task::perform(
        async move {
            service
                .clear_run_history(true)
                .await
                .map_err(|error| error.to_string())
        },
        |result| Message::Sidebar(SidebarMsg::Runner(RunnerMsg::HistoryCleared(result))),
    )
}

fn rerun_failed(state: &mut AppState, id: String) -> Task<Message> {
    let Some(service) = state.service.clone() else {
        return Task::none();
    };
    let options = match run_options(state) {
        Ok(options) => options,
        Err(error) => {
            return Task::done(Message::Sidebar(SidebarMsg::Runner(
                RunnerMsg::RerunFinished(Err(error)),
            )));
        }
    };
    state.runner.starting = true;
    state.runner.run_id = None;
    state.runner.run = None;
    Task::perform(
        async move {
            service.refresh().await.map_err(|e| e.to_string())?;
            service
                .rerun_failed(&id, options)
                .await
                .map_err(|error| error.to_string())
        },
        |result| Message::Sidebar(SidebarMsg::Runner(RunnerMsg::RerunFinished(result))),
    )
}

fn export_report(state: &AppState, format: rustman_service::report::ReportFormat) -> Task<Message> {
    let run = state
        .runner
        .history_detail
        .as_ref()
        .or(state.runner.run.as_ref())
        .cloned();
    let Some(run) = run else {
        return Task::done(Message::Sidebar(SidebarMsg::Runner(
            RunnerMsg::ReportExported(Err("There is no run to export yet.".to_owned())),
        )));
    };
    Task::perform(
        async move {
            let bytes = rustman_service::report::render(&run, format)
                .map_err(|error| format!("Run report couldn't be rendered: {error}"))?;
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Export Runner report")
                .set_file_name(format!("rustman-run-{}.{}", run.id, format.extension()))
                .save_file()
                .await
            else {
                return Ok(None);
            };
            let path = file.path().to_path_buf();
            tokio::task::spawn_blocking(move || {
                super::super::import::write_atomically(&path, &bytes)
            })
            .await
            .map_err(|_| "Report worker unavailable".to_owned())?
            .map_err(|error| format!("Run report couldn't be written: {error}"))?;
            Ok(Some(file.path().to_path_buf()))
        },
        |result| Message::Sidebar(SidebarMsg::Runner(RunnerMsg::ReportExported(result))),
    )
}

/// Pick CSV/JSON iteration data and parse it into transient rows. Only the
/// display name enters app state; the selected path is dropped here.
fn choose_data_file() -> Task<Message> {
    Task::perform(
        async {
            let file = rfd::AsyncFileDialog::new()
                .set_title("Choose Runner iteration data")
                .add_filter("CSV or JSON", &["csv", "json"])
                .pick_file()
                .await?;
            let name = file.file_name();
            let result = match crate::services::files::read_capped(
                file.path(),
                ITERATION_FILE_LIMIT,
            )
            .await
            {
                Err(error) => Err(error.describe(&name, ITERATION_FILE_LIMIT)),
                Ok(bytes) => match String::from_utf8(bytes) {
                    Err(_) => Err(format!("{name} isn't UTF-8 text.")),
                    Ok(text) => match parse_iteration_data(&name, &text) {
                        Ok(rows) => Ok((name, rows)),
                        Err(error) => Err(error),
                    },
                },
            };
            Some(result)
        },
        |result| match result {
            Some(Ok((file_name, rows))) => Message::Sidebar(SidebarMsg::Runner(
                RunnerMsg::DataFileLoaded(Ok(Some((file_name, rows)))),
            )),
            Some(Err(error)) => {
                Message::Sidebar(SidebarMsg::Runner(RunnerMsg::DataFileLoaded(Err(error))))
            }
            None => Message::Sidebar(SidebarMsg::Runner(RunnerMsg::DataFileLoaded(Ok(None)))),
        },
    )
}

const ITERATION_FILE_LIMIT: usize = 10 * 1024 * 1024;
const ITERATION_ROW_LIMIT: usize = 1000;

fn parse_iteration_data(
    file_name: &str,
    text: &str,
) -> Result<Vec<HashMap<String, String>>, String> {
    let extension = Path::new(file_name)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let rows = match extension.as_str() {
        "json" => parse_json_rows(text)?,
        "csv" => parse_csv_rows(text)?,
        _ => return Err(format!("{file_name}: iteration data must be CSV or JSON.")),
    };
    if rows.is_empty() {
        return Err(format!("{file_name}: iteration data is empty."));
    }
    if rows.len() > ITERATION_ROW_LIMIT {
        return Err(format!(
            "{file_name}: iteration data has {} rows; the limit is {ITERATION_ROW_LIMIT}.",
            rows.len()
        ));
    }
    Ok(rows)
}

fn parse_json_rows(text: &str) -> Result<Vec<HashMap<String, String>>, String> {
    let values: Vec<serde_json::Map<String, serde_json::Value>> = serde_json::from_str(text)
        .map_err(|error| format!("iteration JSON is invalid: {error}"))?;
    Ok(values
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
        .collect())
}

fn parse_csv_rows(text: &str) -> Result<Vec<HashMap<String, String>>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut records = Vec::new();
    let mut record = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut after_quote = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if quoted {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                    after_quote = true;
                }
            } else {
                field.push(ch);
            }
            continue;
        }
        if after_quote {
            match ch {
                ',' => {
                    record.push(finish_csv_field(&mut field));
                    after_quote = false;
                }
                '\n' | '\r' => {
                    if ch == '\r' && chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    record.push(finish_csv_field(&mut field));
                    records.push(std::mem::take(&mut record));
                    after_quote = false;
                }
                value if value.is_whitespace() => {}
                _ => return Err("iteration CSV has text after a closing quote.".to_owned()),
            }
            continue;
        }
        match ch {
            '"' if field.trim().is_empty() => {
                field.clear();
                quoted = true;
            }
            ',' => record.push(finish_csv_field(&mut field)),
            '\n' | '\r' => {
                if ch == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                record.push(finish_csv_field(&mut field));
                if !record.iter().all(String::is_empty) {
                    records.push(std::mem::take(&mut record));
                } else {
                    record.clear();
                }
            }
            value => field.push(value),
        }
    }
    if quoted {
        return Err("iteration CSV has an unclosed quoted field.".to_owned());
    }
    if !field.is_empty() || !record.is_empty() || after_quote {
        record.push(finish_csv_field(&mut field));
        if !record.iter().all(String::is_empty) {
            records.push(record);
        }
    }
    let Some(headers) = records.first().cloned() else {
        return Err("iteration CSV has no header.".to_owned());
    };
    if headers.iter().any(String::is_empty) {
        return Err("iteration CSV has an empty header.".to_owned());
    }
    let mut unique = std::collections::HashSet::new();
    if headers.iter().any(|header| !unique.insert(header.as_str())) {
        return Err("iteration CSV has duplicate headers.".to_owned());
    }
    records
        .into_iter()
        .skip(1)
        .map(|row| {
            if row.len() > headers.len() {
                return Err(format!(
                    "iteration CSV row has {} values but {} headers.",
                    row.len(),
                    headers.len()
                ));
            }
            Ok(headers
                .iter()
                .enumerate()
                .map(|(index, header)| {
                    (header.clone(), row.get(index).cloned().unwrap_or_default())
                })
                .collect())
        })
        .collect()
}

fn finish_csv_field(field: &mut String) -> String {
    std::mem::take(field).trim().to_owned()
}

fn poll(state: &AppState, run_id: String) -> Task<Message> {
    let Some(service) = state.service.clone() else {
        return Task::none();
    };
    Task::perform(
        async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            service
                .run_state(&run_id)
                .map_err(|error| error.to_string())
        },
        |result| Message::Sidebar(SidebarMsg::Runner(RunnerMsg::Ticked(result))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn runner_data_accepts_json_scalars_and_quoted_csv() {
        let json = parse_iteration_data(
            "rows.json",
            r#"[{"name":"one","attempts":2,"enabled":true}]"#,
        )
        .unwrap();
        assert_eq!(json[0]["name"], "one");
        assert_eq!(json[0]["attempts"], "2");
        assert_eq!(json[0]["enabled"], "true");

        let csv = parse_iteration_data(
            "rows.csv",
            " name , note ,empty\n one , \"hello, world\" ,\n",
        )
        .unwrap();
        assert_eq!(csv[0]["name"], "one");
        assert_eq!(csv[0]["note"], "hello, world");
        assert_eq!(csv[0]["empty"], "");
    }

    #[test]
    fn runner_data_rejects_ambiguous_or_empty_csv() {
        assert_eq!(
            parse_iteration_data("bad.csv", "name,name\none,two\n").unwrap_err(),
            "iteration CSV has duplicate headers."
        );
        assert_eq!(
            parse_iteration_data("empty.csv", "name\n").unwrap_err(),
            "empty.csv: iteration data is empty."
        );
    }

    #[test]
    fn data_file_loading_is_transient_and_clearable() {
        let dir = TempDir::new("runner-data-state");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let rows = vec![HashMap::from([("name".to_owned(), "one".to_owned())])];
        let _ = handle(
            &mut state,
            RunnerMsg::DataFileLoaded(Ok(Some(("rows.csv".to_owned(), rows.clone())))),
        );
        assert_eq!(state.runner.data_file_name.as_deref(), Some("rows.csv"));
        assert_eq!(state.runner.iteration_data, rows);
        let session =
            serde_json::to_string(&crate::app::session::session_from_state(&state)).unwrap();
        assert!(
            !session.contains("rows.csv"),
            "the iteration file name must not enter the saved session"
        );

        let _ = handle(&mut state, RunnerMsg::ClearDataFile);
        assert!(state.runner.data_file_name.is_none());
        assert!(state.runner.iteration_data.is_empty());
    }

    #[test]
    fn a_poll_draws_the_paused_state_without_changing_the_run_status() {
        let dir = TempDir::new("runner-paused-state");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let run = rustman_service::RunState {
            id: "run-1".to_owned(),
            kind: "collection".to_owned(),
            status: "running".to_owned(),
            paused: true,
            started_at_ms: 1,
            finished_at_ms: None,
            total: 2,
            completed: 1,
            concurrency: 1,
            results: Vec::new(),
        };
        let _ = handle(&mut state, RunnerMsg::Ticked(Ok(run)));
        let run = state.runner.run.as_ref().expect("run state");
        assert!(run.paused);
        assert_eq!(run.status, "running");
        assert_eq!(run.completed, 1);
    }
}

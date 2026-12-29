mod clash;
mod merge;
mod refresh;
#[cfg(test)]
mod source_tests;
mod url;

use std::fmt::Write as _;

use iced::Task;
use rustman_core::run::SendOptions;
use tokio_util::sync::CancellationToken;

use crate::app::AppState;
use crate::jobs::JobKind;
use crate::message::{AppMsg, ImportMsg, Message, MigrationDialog, RequestMsg};
use crate::services::http::ReqwestTransport;
use crate::services::import::ImportOutcome;
use crate::services::source::{self, Fetch, Fetched};

pub(super) fn handle(state: &mut AppState, msg: ImportMsg) -> Task<Message> {
    match msg {
        ImportMsg::Review(generation, result) => {
            if state.import_jobs.is_current(JobKind::Parse, generation) {
                match result {
                    Ok(mut dialog) => {
                        if let Some(MigrationDialog::Preview(data)) = &mut dialog {
                            let (outcome, report) = data.as_mut();
                            report.id_conflicts |= outcome
                                .collections
                                .iter()
                                .any(|c| clash::clash(state, c).is_some());
                            outcome.environments = clash::take_environments(state, outcome);
                            if outcome.environments.len() != report.environments {
                                report.environments = outcome.environments.len();
                                report.warnings.push(
                                    "Existing environments with the same name will be kept.".into(),
                                );
                            }
                        }
                        state.migration = dialog;
                    }
                    Err(e) => state.status_message = Some(format!("Import: {e}")),
                }
            }
            Task::none()
        }
        ImportMsg::CloseReview => {
            state.import_jobs.cancel(JobKind::Parse);
            state.migration = None;
            Task::none()
        }
        ImportMsg::BatchHistory => {
            state.import_dialog_open = false;
            let Some(service) = state.service.clone() else {
                return unavailable();
            };
            let (generation, _) = state.import_jobs.start(JobKind::Parse);
            Task::perform(
                async move {
                    service
                        .import_batches()
                        .await
                        .map(|b| Some(MigrationDialog::History(b)))
                        .map_err(|e| e.to_string())
                },
                move |r| Message::Import(ImportMsg::Review(generation, r)),
            )
        }
        ImportMsg::ConfirmUndo(id) => {
            if let Some(MigrationDialog::History(batches)) = &state.migration
                && let Some(batch) = batches.iter().find(|b| b.id == id && !b.modified)
            {
                state.migration = Some(MigrationDialog::Confirm(batch.clone()));
            }
            Task::none()
        }
        ImportMsg::UndoBatch => {
            let Some(MigrationDialog::Confirm(batch)) = state.migration.take() else {
                return Task::none();
            };
            let Some(service) = state.service.clone() else {
                return unavailable();
            };
            Task::perform(
                async move {
                    service.refresh().await?;
                    service
                        .rollback_import(batch.id, true, rustman_service::Origin::Gui)
                        .await?;
                    Ok::<_, rustman_service::ServiceError>(None)
                },
                |r| Message::Import(ImportMsg::BatchFinished(r.map_err(|e| e.to_string()))),
            )
        }
        ImportMsg::CommitImport(skip) => {
            let Some(MigrationDialog::Preview(data)) = state.migration.take() else {
                return Task::none();
            };
            let (mut outcome, report) = *data;
            if report.id_conflicts && skip {
                state.status_message = Some("Review the collection ID conflict first.".into());
                return Task::none();
            }
            // Preserve the original replace/copy workflow for native ID conflicts.
            if outcome
                .collections
                .iter()
                .any(|c| clash::clash(state, c).is_some())
            {
                return handle(state, ImportMsg::CollectionsImported(outcome));
            }
            let Some(service) = state.service.clone() else {
                return unavailable();
            };
            Task::perform(
                async move {
                    service.refresh().await?;
                    if skip {
                        service.preview_import(&mut outcome, None, true)?;
                        if outcome.collections.is_empty() && outcome.environments.is_empty() {
                            return Err(rustman_service::ServiceError::Invalid(
                                "All items already exist. No changes made.".into(),
                            ));
                        }
                    }
                    service
                        .import_outcome(outcome, None, rustman_service::Origin::Gui)
                        .await
                        .map(Some)
                },
                |r| Message::Import(ImportMsg::BatchFinished(r.map_err(|e| e.to_string()))),
            )
        }
        ImportMsg::BatchFinished(result) => {
            match result {
                Ok(Some(report)) => {
                    if let Some(postman) = report.postman_report {
                        state.sidebar.postman_report = Some((postman.summary(), report.warnings));
                    }
                    state.status_message = Some(format!(
                        "Imported {} requests · {}",
                        report.requests, report.batch_id
                    ));
                }
                Ok(None) => state.status_message = Some("Import rolled back".into()),
                Err(e) => {
                    state.status_message = Some(e);
                    return Task::none();
                }
            }
            Task::done(Message::App(AppMsg::ExternalWorkspaceChanged))
        }

        ImportMsg::ImportCollectionFile => {
            state.import_dialog_open = false;
            pick_collection_file(state)
        }

        ImportMsg::ImportCollectionFolder => {
            state.import_dialog_open = false;
            pick_bruno_folder(state)
        }

        ImportMsg::OpenExportDialog(col_id) => {
            state.export_dialog_collection = Some(col_id);
            state.sidebar.export_include_secrets = false;
            state.sidebar.context_menu = None;
            Task::none()
        }

        ImportMsg::ExportIncludeSecretsToggled => {
            state.sidebar.export_include_secrets = !state.sidebar.export_include_secrets;
            Task::none()
        }

        ImportMsg::CloseExportDialog => {
            state.export_dialog_collection = None;
            Task::none()
        }

        ImportMsg::ExportCollectionJson(col_id) => {
            export_collection(state, &col_id, Format::Rustman)
        }
        ImportMsg::ExportCollection(col_id) => export_collection(state, &col_id, Format::Postman),

        ImportMsg::ExportAllCollections => {
            let all: Vec<crate::domain::group::ImportedCollection> = state
                .collections
                .iter()
                .map(|c| crate::app::tree::collection_from_state(state, c))
                .collect();
            if all.is_empty() {
                state.status_message = Some("Nothing to export — no collections yet".to_owned());
                return Task::none();
            }
            let json = crate::services::import::native_export_all(
                &all,
                crate::services::import::ExportOptions::default(),
            );
            let file_name = "rustman-collections.json".to_owned();
            save_json(file_name, "Export All Collections", json)
        }

        ImportMsg::SampleRequested => Task::batch([
            Task::done(Message::Request(RequestMsg::UrlChanged(
                crate::ui::start::SAMPLE_URL.to_owned(),
            ))),
            Task::done(Message::Request(RequestMsg::Send)),
        ]),

        ImportMsg::CollectionsImported(outcome) => {
            add(state, outcome);
            Task::none()
        }

        ImportMsg::ClosePostmanReport => {
            state.sidebar.postman_report = None;
            Task::none()
        }

        ImportMsg::ClashResolved(choice) => {
            clash::resolve(state, choice);
            Task::none()
        }

        ImportMsg::ExportDone(path) => {
            state.status_message = Some(format!("Exported to {path}"));
            Task::none()
        }

        ImportMsg::ExportFailed(e) => {
            state.status_message = Some(format!("Export failed: {e}"));
            Task::none()
        }

        ImportMsg::Error(e) => {
            state.status_message = Some(format!("Import error: {e}"));
            Task::none()
        }

        ImportMsg::Url(msg) => url::handle(state, msg),
        ImportMsg::Refresh(msg) => refresh::handle(state, msg),
    }
}

fn add(state: &mut AppState, outcome: ImportOutcome) {
    clash::add(state, outcome);
}

fn report_import(
    state: &mut AppState,
    outcome: ImportOutcome,
    imported: usize,
    environments_added: usize,
) {
    outcome.log_warnings();
    state.status_message = Some(if let Some(report) = outcome.postman_report {
        let counts = format!(
            "{} · {environments_added} environments added",
            report.summary()
        );
        state.sidebar.postman_report = Some((counts.clone(), outcome.warnings.clone()));
        let mut status = counts;
        append_warnings(&mut status, &outcome.warnings);
        status
    } else {
        import_summary(imported, &outcome.warnings)
    });
}

/// Fetches `what` off the UI thread with the app's HTTP client, so its TLS
/// settings and timeout apply, `{{variables}}` from the active environment
/// and bodies capped like imported files. `done` wraps the outcome unless
/// `cancel` fires first.
fn fetch_source(
    state: &AppState,
    what: Fetch,
    cancel: CancellationToken,
    done: impl FnOnce(Result<Fetched, String>) -> Message + Send + 'static,
) -> Task<Message> {
    let transport = match ReqwestTransport::with_tls(state.tls_options) {
        Ok(transport) => transport,
        Err(e) => {
            return Task::done(done(Err(format!("Couldn't set up the HTTP client: {e}"))));
        }
    };
    let env = state.active_env().cloned();
    let options = SendOptions {
        timeout: state.request_timeout(),
        body_limit: crate::consts::IMPORT_FILE_LIMIT,
        guard: None,
        follow_redirects: true,
    };
    Task::perform(
        async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                outcome = source::fetch(&transport, what, env.as_ref(), &options) => Some(outcome),
            }
        },
        move |outcome| outcome.map_or(Message::App(AppMsg::Noop), done),
    )
}

#[derive(Debug, Clone, Copy)]
enum Format {
    Postman,
    Rustman,
}

/// Closes the Export dialog and saves the collection in `format`, with
/// secrets only when the dialog's switch was on.
fn export_collection(state: &mut AppState, col_id: &str, format: Format) -> Task<Message> {
    state.export_dialog_collection = None;
    let Some((name, json)) = exported(state, col_id, format) else {
        return Task::none();
    };
    match format {
        Format::Postman => save_json(
            format!("{name}.postman_collection.json"),
            "Export Postman Collection",
            json,
        ),
        Format::Rustman => save_json(
            format!("{name}.rustman.json"),
            "Export Rustman Collection",
            json,
        ),
    }
}

/// The collection's name and its export as JSON.
fn exported(state: &AppState, col_id: &str, format: Format) -> Option<(String, String)> {
    let collection = state.collections.iter().find(|c| c.id == col_id)?;
    let imported = crate::app::tree::collection_from_state(state, collection);
    let options = crate::services::import::ExportOptions {
        include_secrets: state.sidebar.export_include_secrets,
    };
    let json = match format {
        Format::Postman => crate::services::import::postman::export(&imported, options),
        Format::Rustman => crate::services::import::native_export(&imported, options),
    };
    Some((collection.name.clone(), json))
}

fn unavailable() -> Task<Message> {
    Task::done(Message::Import(ImportMsg::Error(
        "Workspace unavailable".into(),
    )))
}

fn review_file(
    state: &mut AppState,
    read: impl std::future::Future<Output = Option<Result<ImportOutcome, String>>> + Send + 'static,
) -> Task<Message> {
    let Some(service) = state.service.clone() else {
        return unavailable();
    };
    let (generation, cancel) = state.import_jobs.start(JobKind::Parse);
    Task::perform(
        async move {
            let Some(result) = read.await else {
                return Ok(None);
            };
            let mut outcome = result?;
            if cancel.is_cancelled() {
                return Ok(None);
            }
            service.refresh().await.map_err(|e| e.to_string())?;
            tokio::task::spawn_blocking(move || {
                let report = service
                    .preview_import(&mut outcome, None, false)
                    .map_err(|e| e.to_string())?;
                Ok(Some(MigrationDialog::Preview(Box::new((outcome, report)))))
            })
            .await
            .map_err(|e| e.to_string())?
        },
        move |r| Message::Import(ImportMsg::Review(generation, r)),
    )
}

fn pick_collection_file(state: &mut AppState) -> Task<Message> {
    review_file(state, async {
        let file = rfd::AsyncFileDialog::new()
            .add_filter("JSON | YAML | Bruno", &["json", "yml", "yaml", "bru"])
            .set_title("Import a collection (ApiPost, Postman, Bruno, OpenAPI, HTTPie or Rustman)")
            .pick_file()
            .await?;
        let limit = crate::consts::IMPORT_FILE_LIMIT;
        Some(
            match crate::services::files::read_capped(file.path(), limit).await {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    tokio::task::spawn_blocking(move || {
                        crate::services::import::import_collection(&text)
                    })
                    .await
                    .unwrap_or_else(|e| Err(format!("Import task failed: {e}")))
                }
                Err(e) => Err(e.describe(&file.file_name(), limit)),
            },
        )
    })
}

fn pick_bruno_folder(state: &mut AppState) -> Task<Message> {
    review_file(state, async {
        let folder = rfd::AsyncFileDialog::new()
            .set_title("Import Bruno project folder")
            .pick_folder()
            .await?;
        let path = folder.path().to_path_buf();
        let outcome =
            tokio::task::spawn_blocking(move || crate::services::import::import_bruno_dir(&path))
                .await
                .unwrap_or_else(|e| Err(format!("Bruno import task failed: {e}")));
        Some(outcome)
    })
}

/// Warnings listed in the import summary; the rest are counted.
const WARNINGS_LISTED: usize = 3;

/// "Imported 12 requests · 2 warnings: …", naming what didn't carry over.
fn import_summary(requests: usize, warnings: &[String]) -> String {
    let mut summary = format!(
        "Imported {requests} request{}",
        if requests == 1 { "" } else { "s" }
    );
    append_warnings(&mut summary, warnings);
    summary
}

fn append_warnings(summary: &mut String, warnings: &[String]) {
    if warnings.is_empty() {
        return;
    }
    let s = if warnings.len() == 1 { "" } else { "s" };
    let _ = write!(summary, " · {} warning{s}: ", warnings.len());
    summary.push_str(&rustman_core::text::listed(warnings, WARNINGS_LISTED));
}

/// Ask where to save `json`, write it, and report the outcome. Cancelling
/// the dialog is silent; a failed write is reported, never shown as success.
fn save_json(file_name: String, title: &'static str, json: String) -> Task<Message> {
    Task::perform(
        async move {
            let file = rfd::AsyncFileDialog::new()
                .set_file_name(&file_name)
                .add_filter("JSON", &["json"])
                .set_title(title)
                .save_file()
                .await?;
            let path = file.path().to_path_buf();
            let written = tokio::task::spawn_blocking({
                let path = path.clone();
                move || write_atomically(&path, json.as_bytes())
            })
            .await
            .map_err(std::io::Error::other)
            .and_then(|r| r);
            Some(
                written
                    .map(|()| path.display().to_string())
                    .map_err(|e| format!("{}: {e}", path.display())),
            )
        },
        |outcome| match outcome {
            Some(Ok(path)) => Message::Import(ImportMsg::ExportDone(path)),
            Some(Err(e)) => Message::Import(ImportMsg::ExportFailed(e)),
            None => Message::App(AppMsg::Noop),
        },
    )
}

/// Writes beside `path`, then renames over it, so a failed write never
/// destroys the file being replaced. Owner-only permissions keep an export
/// that includes secrets out of other users' reach.
pub(super) fn write_atomically(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        // A leftover from a killed export is replaced without following a
        // symlink someone may have left at the temp path.
        let mut file = match options.open(&tmp) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = std::fs::remove_file(&tmp);
                options.open(&tmp)?
            }
            other => other?,
        };
        file.write_all(bytes)?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        // Best effort: the write error is the one worth reporting.
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{import_summary, write_atomically};
    use crate::services::import::ImportOutcome;
    use crate::test_support::TempDir;

    const POSTMAN_WITH_DEFAULTS: &str = r#"{"info":{"name":"Shop","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"base","value":"https://shop.example"}],
        "item":[{"name":"List","request":{"method":"GET","url":"{{base}}/items"}}]}"#;

    #[test]
    fn apipost_preview_cancel_commit_and_confirmed_undo() {
        use crate::message::{ImportMsg, MigrationDialog};
        let dir = TempDir::new("apipost-preview");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let before = state.collections.len();
        let preview = |state: &mut crate::app::AppState| {
            let task = super::review_file(state, async {
                Some(crate::services::import::import_collection(
                    r#"{"project":{"name":"Preview"},"apis":[{"target_type":"api","method":"GET","url":"https://example.org/path"}]}"#,
                ))
            });
            crate::app::settle(state, task);
            assert!(matches!(state.migration, Some(MigrationDialog::Preview(_))));
            assert_eq!(state.collections.len(), before);
        };
        let send = |state: &mut crate::app::AppState, msg| {
            let task = super::handle(state, msg);
            crate::app::settle(state, task);
        };
        preview(&mut state);
        send(&mut state, ImportMsg::CloseReview);
        assert!(state.migration.is_none());
        preview(&mut state);
        send(&mut state, ImportMsg::CommitImport(false));
        assert_eq!(
            state.collections.len(),
            before + 1,
            "{:?}",
            state.status_message
        );
        send(&mut state, ImportMsg::BatchHistory);
        let Some(MigrationDialog::History(batches)) = &state.migration else {
            panic!("missing batch")
        };
        let id = batches[0].id.clone();
        send(&mut state, ImportMsg::ConfirmUndo(id));
        assert_eq!(state.collections.len(), before + 1);
        send(&mut state, ImportMsg::UndoBatch);
        assert_eq!(state.collections.len(), before);
    }

    #[test]
    fn the_import_summary_names_what_did_not_carry_over() {
        let clean: ImportOutcome = vec![crate::test_support::sample_collection()].into();
        let requests = clean.collections[0].all_requests().len();
        assert_eq!(
            import_summary(requests, &[]),
            format!("Imported {requests} requests")
        );
        let warnings = [
            "PROPFIND imported as GET".to_owned(),
            "Digest auth isn't supported".to_owned(),
        ];
        assert_eq!(
            import_summary(requests, &warnings),
            format!(
                "Imported {requests} requests · 2 warnings: PROPFIND imported as GET; Digest auth isn't supported"
            )
        );
        let many: Vec<String> = (1..=5).map(|i| format!("w{i}")).collect();
        assert!(import_summary(requests, &many).ends_with("w1; w2; w3; and 2 more"));
    }

    #[test]
    fn secrets_leave_with_an_export_only_when_the_switch_is_on() {
        let dir = TempDir::new("export-secrets");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let mut collection = crate::test_support::sample_collection();
        collection.requests[0].auth_type = crate::domain::request::AuthType::Bearer;
        collection.requests[0].bearer_token = "s3cret-token".into();
        let id = collection.collection.id.clone();
        crate::app::tree::insert_collection(&mut state, collection);
        let send = |state: &mut crate::app::AppState, msg| {
            let _ = crate::app::update::update(state, crate::message::Message::Import(msg));
        };
        send(&mut state, super::ImportMsg::OpenExportDialog(id.clone()));
        for format in [super::Format::Postman, super::Format::Rustman] {
            assert!(
                !super::exported(&state, &id, format)
                    .unwrap()
                    .1
                    .contains("s3cret-token"),
                "{format:?} strips by default"
            );
        }
        send(&mut state, super::ImportMsg::ExportIncludeSecretsToggled);
        for format in [super::Format::Postman, super::Format::Rustman] {
            assert!(
                super::exported(&state, &id, format)
                    .unwrap()
                    .1
                    .contains("s3cret-token"),
                "{format:?} keeps them when asked"
            );
        }
        send(&mut state, super::ImportMsg::OpenExportDialog(id));
        assert!(
            !state.sidebar.export_include_secrets,
            "every export starts with secrets left out"
        );
    }

    #[test]
    fn the_sample_request_fills_in_the_url_then_sends() {
        let dir = TempDir::new("start-card");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let sample = crate::app::update::update(
            &mut state,
            crate::message::Message::Import(super::ImportMsg::SampleRequested),
        );
        assert_eq!(sample.units(), 2);
    }

    #[test]
    fn importing_a_postman_file_reports_its_warnings() {
        let postman = r#"{"info":{"name":"Dav","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
            "item":[{"name":"Find","request":{"method":"PROPFIND","url":"https://dav.example/files","body":{"mode":"unsupported"}}}]}"#;
        let outcome =
            crate::services::import::import_collection(postman).expect("valid Postman file");
        assert_eq!(
            outcome.collections[0].requests[0].method.as_str(),
            "PROPFIND"
        );
        assert_eq!(outcome.warnings.len(), 1);
        let dir = TempDir::new("postman-warnings");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let _ = crate::app::update::update(
            &mut state,
            crate::message::Message::Import(super::ImportMsg::CollectionsImported(outcome)),
        );
        assert!(
            state
                .status_message
                .as_deref()
                .is_some_and(|m| m.contains("1 warning"))
        );
    }

    #[test]
    fn postman_collection_variables_stay_in_collection_scope() {
        let dir = TempDir::new("postman-variables");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let outcome = crate::services::import::import_collection(POSTMAN_WITH_DEFAULTS).unwrap();
        super::add(&mut state, outcome);
        assert!(state.environments.is_empty());
        let variables = rustman_core::variables::Variables::from_postman(
            state.collections[0].postman.as_deref(),
        );
        assert_eq!(
            variables.iter().collect::<Vec<_>>(),
            [("base", "https://shop.example", false)]
        );
        let (summary, warnings) = state.sidebar.postman_report.as_ref().unwrap();
        assert!(summary.contains("0 environments added"));
        assert!(warnings.is_empty());
        let _ = state.db();
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert!(reloaded.environments.is_empty());
        let variables = rustman_core::variables::Variables::from_postman(
            reloaded.collections[0].postman.as_deref(),
        );
        assert_eq!(
            variables.iter().collect::<Vec<_>>(),
            [("base", "https://shop.example", false)]
        );
        let mut context = rustman_core::variables::VariableContext::new(
            None,
            Some(&reloaded.collections[0]),
            &rustman_core::variables::Variables::default(),
        );
        assert_eq!(
            context.resolve("{{base}}/items").0,
            "https://shop.example/items"
        );
    }

    #[test]
    fn a_failed_postman_collection_import_rolls_back_the_tree() {
        let dir = TempDir::new("postman-atomic-import");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        state
            .db()
            .execute_batch(
                "CREATE TRIGGER reject_import BEFORE INSERT ON requests BEGIN
                    SELECT RAISE(ABORT, 'test rejection');
                 END;",
            )
            .unwrap();

        let outcome = crate::services::import::import_collection(POSTMAN_WITH_DEFAULTS).unwrap();
        super::add(&mut state, outcome);

        assert_eq!(state.store.as_ref().unwrap().failed_so_far().len(), 1);
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert!(reloaded.collections.is_empty());
        assert!(reloaded.environments.is_empty());
    }

    #[test]
    fn postman_collection_clash_keeps_variables_in_each_copy() {
        use crate::message::ClashChoice;

        let dir = TempDir::new("postman-clash-defaults");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let outcome = crate::services::import::import_collection(POSTMAN_WITH_DEFAULTS).unwrap();
        crate::app::tree::insert_collection(&mut state, outcome.collections[0].clone());

        super::add(&mut state, outcome.clone());
        assert!(state.sidebar.import_clash.is_some());
        assert!(state.environments.is_empty());
        super::clash::resolve(&mut state, ClashChoice::Skip);
        assert!(state.environments.is_empty());

        super::add(&mut state, outcome);
        super::clash::resolve(&mut state, ClashChoice::Copy);
        assert!(state.environments.is_empty());
        assert_eq!(state.collections.len(), 2);
        for collection in &state.collections {
            let variables =
                rustman_core::variables::Variables::from_postman(collection.postman.as_deref());
            assert_eq!(
                variables.iter().collect::<Vec<_>>(),
                [("base", "https://shop.example", false)]
            );
        }
    }

    #[test]
    fn a_standalone_postman_environment_needs_no_collection() {
        let dir = TempDir::new("postman-environment-only");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let outcome = crate::services::import::import_collection(
            r#"{"name":"Shop","_postman_variable_scope":"environment","values":[{"key":"base","value":"https://shop.example"}]}"#,
        )
        .unwrap();
        super::add(&mut state, outcome);
        assert!(state.collections.is_empty());
        assert_eq!(state.active_env().unwrap().name, "Shop");
        let _ = state.db();
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(reloaded.active_env().unwrap().name, "Shop");
    }

    #[test]
    fn an_export_replaces_the_file_whole() {
        let dir = TempDir::new("export");
        let path = dir.path().join("out.json");
        std::fs::write(&path, b"old").unwrap();
        write_atomically(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert!(!dir.path().join("out.json.tmp").exists());
    }

    #[test]
    fn importing_a_bruno_project_dir_adds_collection_and_environment() {
        let proj = TempDir::new("bruno-gui-proj");
        std::fs::write(
            proj.path().join("bruno.json"),
            r#"{"version":"1","name":"Acme Bruno","type":"collection"}"#,
        )
        .unwrap();
        std::fs::write(
            proj.path().join("ping.bru"),
            "meta {\n  name: Ping\n  type: http\n  seq: 1\n}\n\nget {\n  url: {{base}}/ping\n}\n",
        )
        .unwrap();
        let envs = proj.path().join("environments");
        std::fs::create_dir(&envs).unwrap();
        std::fs::write(
            envs.join("Local.bru"),
            "vars {\n  base: http://localhost:8080\n}\n",
        )
        .unwrap();

        let outcome =
            crate::services::import::import_bruno_dir(proj.path()).expect("valid Bruno dir");
        let dir = TempDir::new("bruno-gui-state");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let _ = crate::app::update::update(
            &mut state,
            crate::message::Message::Import(super::ImportMsg::CollectionsImported(outcome)),
        );
        assert_eq!(state.collections.len(), 1);
        assert_eq!(state.collections[0].name, "Acme Bruno");
        assert_eq!(state.environments.len(), 1);
        assert_eq!(state.environments[0].name, "Local");
        assert_eq!(
            state.environments[0]
                .variables
                .get("base")
                .map(String::as_str),
            Some("http://localhost:8080")
        );
        assert!(
            state
                .status_message
                .as_deref()
                .is_some_and(|m| m.contains("Imported 1 request")),
            "{:?}",
            state.status_message
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_export_is_not_world_readable_and_does_not_follow_a_temp_symlink() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new("export-mode");
        let path = dir.path().join("out.json");
        let victim = dir.path().join("victim");
        std::fs::write(&victim, b"untouched").unwrap();
        std::os::unix::fs::symlink(&victim, dir.path().join("out.json.tmp")).unwrap();
        write_atomically(&path, b"secret").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"secret");
        assert_eq!(std::fs::read(&victim).unwrap(), b"untouched");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o077,
            0
        );
    }

    #[test]
    fn a_failed_export_leaves_the_target_alone() {
        let dir = TempDir::new("export-fail");
        let target = dir.path().join("taken");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("keep"), b"data").unwrap();
        assert!(
            write_atomically(&target, b"new").is_err(),
            "a file can't replace a directory"
        );
        assert_eq!(std::fs::read(target.join("keep")).unwrap(), b"data");
        assert!(
            !dir.path().join("taken.tmp").exists(),
            "the temp file is cleaned up"
        );
    }
}

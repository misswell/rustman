use iced::Task;
#[cfg(test)]
use rustman_core::script::run_tests;
use rustman_core::store::WorkspaceStore;

use crate::app::AppState;
#[cfg(test)]
use crate::app::scripting::Engine;
use crate::app::session::{AUTOSAVE_PAUSE, persist_session, save_before_exit};
use crate::domain::response::{BinaryPreviewKind, HttpResponse};
use crate::jobs::JobKind;
use crate::message::{AppMsg, FormatTarget, Message};
use crate::services::http::HttpResult;
use crate::state::response_view::inspect::JsonPreview;
use crate::state::tabs::{RequestTabState, TestResult};

/// Largest binary response, in bytes, we will try to render a rich preview for.
///
/// The spreadsheet path decodes the entire document in one go, so an oversized
/// download would tie up a blocking worker and can exhaust memory. Past this
/// the UI shows the plain "too large to preview" note instead.
const PREVIEW_BYTE_LIMIT: usize = 32 * 1024 * 1024;

/// What a response shows besides its raw body.
enum Preview {
    /// Text, laid out for the viewer off the UI thread.
    Text,
    /// A spreadsheet small enough to parse for a preview.
    Spreadsheet,
    /// Binary with no preview: an image, a PDF, an archive, or a spreadsheet
    /// past [`PREVIEW_BYTE_LIMIT`].
    Nothing,
}

impl Preview {
    fn of(resp: &HttpResponse) -> Self {
        if !resp.is_binary {
            Preview::Text
        } else if matches!(resp.binary_preview_kind(), BinaryPreviewKind::Spreadsheet)
            && resp.body_size <= PREVIEW_BYTE_LIMIT
        {
            Preview::Spreadsheet
        } else {
            Preview::Nothing
        }
    }
}

fn prepare_viewer_body(
    body: String,
    is_xml: bool,
    use_tabs: bool,
    preview: &mut JsonPreview,
) -> (String, &'static str) {
    if let Ok(mut json) = serde_json::from_str::<serde_json::Value>(&body) {
        preview.apply(&mut json);
        return (rustman_core::text::pretty_value(&json, use_tabs), "json");
    }
    if is_xml && let Some(formatted) = crate::services::format::pretty_xml(&body, use_tabs) {
        return (formatted, "xml");
    }
    (body, "txt")
}

pub(super) fn build_viewer(t: &mut RequestTabState) -> Task<Message> {
    let Some(response) = t.response.as_ref() else {
        return Task::none();
    };
    let body = response.body.clone();
    let tab_id = t.id.clone();
    t.viewer_processing = true;
    let mut preview = JsonPreview {
        reveal: t.inspector.json.reveal,
        expanded: t.inspector.json.expanded,
        ..Default::default()
    };
    let (parse_generation, parse_cancel) = t.jobs.start(JobKind::Parse);
    let use_tabs = t.body_indent_tabs;
    let body_is_xml = t.response.as_ref().is_some_and(HttpResponse::is_xml);
    Task::perform(
        async move {
            tokio::select! {
                biased;
                () = parse_cancel.cancelled() => AppMsg::Noop,
                built = tokio::task::spawn_blocking(move || {
                    (prepare_viewer_body(body, body_is_xml, use_tabs, &mut preview), preview)
                }) => match built {
                    Ok(((content_text, syntax), preview)) => AppMsg::ViewerReady {
                        generation: parse_generation,
                        tab_id,
                        content_text,
                        preview,
                        syntax,
                    },
                    Err(_) => AppMsg::Noop,
                },
            }
        },
        Message::App,
    )
}

/// Moves the keyboard focus into the active tab's URL bar. The operation
/// runs on the next view, so it finds a tab opened in the same update.
pub(super) fn focus_url_bar(state: &mut AppState) -> Task<Message> {
    super::finish_title_edit(state);
    state.tabs.reveal_active();
    state.tabs.active_tab_mut().workbench.page = crate::state::workbench::Page::Debug;
    // Code editors keep their own focus flag (they take no part in iced's
    // focus operations) and only drop it on an outside click. Moving focus
    // by keyboard must blur them explicitly, or the body editor keeps
    // receiving keystrokes alongside the URL bar.
    let tab = state.tabs.active_tab_mut();
    tab.body_editor.lose_focus();
    tab.graphql_variables_editor.lose_focus();
    tab.pre_request_editor.lose_focus();
    tab.test_editor.lose_focus();
    tab.response_editor.lose_focus();
    iced::widget::operation::focus(crate::ui::request::url_bar::URL_EDITOR_ID)
}

/// Whether the process may end at once once the session is saved: no git
/// job is writing a working tree and no update is replacing the binary.
fn nothing_left_to_write(state: &AppState) -> bool {
    #[cfg(feature = "self-update")]
    if matches!(state.update, crate::app::UpdateState::Installing) {
        return false;
    }
    !state.git.jobs.is_busy()
}

pub(super) fn handle(state: &mut AppState, msg: AppMsg) -> Task<Message> {
    crate::app::request_ops::invalidate_stale_graphql_schemas(state);
    match msg {
        AppMsg::UploadProgress {
            tab_id,
            generation,
            progress,
        } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id)
                && tab.jobs.is_current(JobKind::Request, generation)
                && tab.is_loading
            {
                tab.upload_progress = Some(progress);
            }
        }
        AppMsg::DownloadProgress {
            tab_id,
            generation,
            received,
            total,
        } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id)
                && tab.jobs.is_current(JobKind::Request, generation)
                && tab.is_loading
            {
                tab.download_progress = Some((received, total));
            }
        }
        AppMsg::DownloadSaved {
            tab_id,
            generation,
            path,
        } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id)
                && tab.jobs.is_current(JobKind::Request, generation)
                && tab.is_loading
            {
                tab.download_saved = Some(path);
            }
        }
        AppMsg::DownloadDestination {
            tab_id,
            generation,
            path,
        } => {
            return crate::app::request_ops::start_chosen_download(state, tab_id, generation, path);
        }
        AppMsg::GraphQLSchemaLoaded {
            tab_id,
            generation,
            identity,
            result,
        } => {
            let identity = *identity;
            let Some(tab) = state.tabs.get(&tab_id) else {
                return Task::none();
            };
            if !tab.jobs.is_current(JobKind::Graphql, generation) {
                return Task::none();
            }
            let current_identity = crate::app::request_ops::graphql_schema_identity(state, tab);
            let requested_identity = tab.graphql_schema_request_identity.as_ref();
            if tab.body_type != crate::domain::request::BodyType::GraphQL
                || requested_identity != Some(&identity)
                || current_identity != identity
            {
                if let Some(tab) = state.tabs.get_mut(&tab_id) {
                    tab.invalidate_graphql_context();
                }
                return Task::none();
            }
            let Some(tab) = state.tabs.get_mut(&tab_id) else {
                return Task::none();
            };
            tab.graphql_schema_loading = false;
            tab.graphql_schema_request_identity = None;
            match result {
                Ok(schema) => {
                    tab.graphql_schema = Some(schema);
                    tab.graphql_schema_identity = Some(identity);
                    tab.graphql_schema_error = None;
                    tab.refresh_graphql_assistance();
                }
                Err(error) => {
                    if tab.graphql_schema_identity.as_ref() != Some(&identity) {
                        tab.graphql_schema = None;
                        tab.graphql_schema_identity = None;
                        tab.graphql_candidates.clear();
                        tab.graphql_diagnostics.clear();
                        tab.graphql_documentation = None;
                    }
                    tab.graphql_schema_error = Some(error.clone());
                    state.status_message = Some(format!("GraphQL schema refresh failed: {error}"));
                }
            }
        }
        AppMsg::CookiePersistenceFinished(result) => {
            if let Err(error) = result {
                state.status_message = Some(format!(
                    "Cookies changed in memory but couldn't be saved: {error}"
                ));
            }
        }
        AppMsg::SseUpdate {
            tab_id,
            generation,
            update,
        } => {
            let is_active = state.tabs.active_tab().id == tab_id;
            let mut follow = false;
            if let Some(tab) = state.tabs.get_mut(&tab_id)
                && tab.jobs.is_current(JobKind::Request, generation)
            {
                let is_event = matches!(&update, rustman_http::SseUpdate::Event(_));
                tab.sse.update(update);
                follow = is_event && is_active && tab.sse_view == crate::state::sse::View::Events;
            }
            if follow {
                return iced::widget::operation::scroll_to(
                    crate::ui::response::sse::SSE_SCROLL_ID,
                    iced::widget::scrollable::AbsoluteOffset {
                        x: None,
                        y: Some(f32::MAX),
                    },
                );
            }
        }
        AppMsg::HttpResponse { generation, result } => {
            let HttpResult { tab_id, outcome } = *result;
            let timeout_ms = u64::try_from(state.request_timeout().as_millis()).unwrap_or(u64::MAX);
            let Some(tab) = state.tabs.get_mut(&tab_id) else {
                return Task::none();
            };
            if !tab.jobs.is_current(JobKind::Request, generation) {
                return Task::none();
            }
            state.cookies = state
                .service
                .as_ref()
                .map(rustman_service::Service::cookie_records)
                .unwrap_or_default();
            tab.is_loading = false;
            tab.download_progress = None;
            tab.upload_progress = None;
            tab.viewer_processing = true;
            if let Some(error) = outcome.response.error.clone() {
                tab.sse.fail(error);
            }
            tab.response_texts
                .request
                .set(crate::ui::response::report::request_summary(
                    &outcome.request,
                    &outcome.url,
                ));
            let preview = Preview::of(&outcome.response);
            tab.set_response(outcome.response, timeout_ms);
            if tab.body_type == crate::domain::request::BodyType::GraphQL
                && tab
                    .response
                    .as_ref()
                    .is_some_and(|response| !response.is_binary)
            {
                let errors = tab
                    .response
                    .as_ref()
                    .and_then(|response| {
                        rustman_core::graphql::response_errors(&response.body).ok()
                    })
                    .unwrap_or_default();
                tab.refresh_graphql_assistance();
                tab.graphql_diagnostics
                    .extend(errors.into_iter().map(|error| {
                        let position = error
                            .locations
                            .first()
                            .copied()
                            .unwrap_or(rustman_core::graphql::Position { line: 1, column: 1 });
                        let path = error
                            .path
                            .iter()
                            .map(|segment| match segment {
                                rustman_core::graphql::PathSegment::Field(field) => field.clone(),
                                rustman_core::graphql::PathSegment::Index(index) => {
                                    format!("[{index}]")
                                }
                            })
                            .collect::<Vec<_>>()
                            .join(".");
                        rustman_core::graphql::Diagnostic {
                            message: if path.is_empty() {
                                error.message
                            } else {
                                format!("{} ({path})", error.message)
                            },
                            position,
                        }
                    }));
            }
            tab.inspector.history_id = outcome.history_id.clone();

            let globals_text = outcome.globals.to_lines();
            if state.global_variables_editor.text() != globals_text {
                state.global_variables_editor =
                    iced::widget::text_editor::Content::with_text(&globals_text);
            }
            if let Some(environment) = outcome.environment {
                state.sidebar.sync_env_rows(&environment);
                match state
                    .environments
                    .iter_mut()
                    .find(|existing| existing.id == environment.id)
                {
                    Some(existing) => *existing = environment,
                    None => state.environments.push(environment),
                }
            }
            if let Some(entry) = outcome.history {
                state.history.insert(0, entry.summary());
            }
            if state.history.len() > 100 {
                state.history.truncate(100);
            }
            if !outcome.variable_issues.is_empty() {
                state.status_message = Some(format!(
                    "Variable issues: {}",
                    outcome
                        .variable_issues
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("; ")
                ));
            }

            let Some(t) = state.tabs.get_mut(&tab_id) else {
                return Task::none();
            };
            t.test_results = outcome
                .tests
                .into_iter()
                .map(|test| TestResult {
                    name: test.name,
                    passed: test.passed,
                })
                .collect();
            t.script_error = outcome.script_error;
            t.extend_script_logs(outcome.logs);

            return match preview {
                Preview::Text => build_viewer(t),
                Preview::Nothing => {
                    t.response_preview = crate::state::tabs::ResponsePreview::None;
                    t.viewer_processing = false;
                    Task::none()
                }
                Preview::Spreadsheet => {
                    t.response_preview = crate::state::tabs::ResponsePreview::None;
                    t.viewer_processing = false;
                    let Some(bytes) = t.response.as_ref().and_then(|r| r.binary_data.clone())
                    else {
                        return Task::none();
                    };
                    let (generation, cancel) = t.jobs.start(JobKind::Parse);
                    Task::perform(
                        async move {
                            tokio::select! {
                                biased;
                                () = cancel.cancelled() => AppMsg::Noop,
                                parsed = tokio::task::spawn_blocking(move || {
                                    crate::services::spreadsheet::parse_first_sheet(&bytes)
                                }) => match parsed {
                                    Ok(result) => AppMsg::SpreadsheetPreviewReady { generation, tab_id, result },
                                    Err(_) => AppMsg::Noop,
                                },
                            }
                        },
                        Message::App,
                    )
                }
            };
        }
        AppMsg::ViewerReady {
            generation,
            tab_id,
            content_text,
            preview,
            syntax,
        } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id)
                && tab.jobs.is_current(JobKind::Parse, generation)
            {
                tab.inspector.json = preview;
                tab.set_viewer_content(content_text, syntax);
                tab.html_fallback_text = tab
                    .response
                    .as_ref()
                    .and_then(crate::services::format::html_preview_text);
                tab.response_texts
                    .html
                    .set(tab.html_fallback_text.clone().unwrap_or_default());
                tab.viewer_processing = false;
            }
        }
        AppMsg::SpreadsheetPreviewReady {
            generation,
            tab_id,
            result,
        } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id)
                && tab.jobs.is_current(JobKind::Parse, generation)
            {
                if let Ok(sheet) = &result {
                    tab.response_texts.spreadsheet.set(format!(
                        "{}\n\n{}\n{}",
                        sheet.summary, sheet.header, sheet.body
                    ));
                }
                tab.response_preview = crate::state::tabs::ResponsePreview::Spreadsheet(result);
            }
        }
        AppMsg::Formatted {
            generation,
            tab_id,
            target,
            text,
        } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id)
                && tab.jobs.is_current(JobKind::Format, generation)
            {
                match target {
                    FormatTarget::RequestBody => {
                        tab.modified = true;
                        return tab
                            .replace_body_text(text)
                            .map(|m| Message::Request(crate::message::RequestMsg::BodyEdited(m)));
                    }
                }
            }
        }
        AppMsg::WindowCloseRequested(id) => {
            save_before_exit(state);
            if state.git.jobs.is_busy() && state.git.close_when_idle.replace(id).is_none() {
                state.status_message =
                    Some("Closing once git is done; close again to quit now".to_owned());
                return Task::none();
            }
            // Everything is on disk. Shutting the runtime down would wait on
            // any blocking task still running (pretty-printing a big body,
            // say) while this process keeps the database locked.
            if !cfg!(test) && nothing_left_to_write(state) {
                crate::app::ipc::stop(state);
                std::process::exit(0);
            }
            return iced::window::close(id);
        }
        AppMsg::OpenUrl(url) => {
            return Task::perform(
                async move {
                    open::that_detached(&url).map_err(|e| format!("Couldn't open {url}: {e}"))
                },
                |opened| Message::App(opened.map_or_else(AppMsg::OpenFailed, |()| AppMsg::Noop)),
            );
        }
        AppMsg::OpenFailed(error) => {
            log::warn!("{error}");
            state.status_message = Some(error);
        }
        AppMsg::AutoSaveSession => {
            if state.session_changed_at.elapsed() >= AUTOSAVE_PAUSE {
                persist_session(state);
            }
        }
        AppMsg::McpHttpPoll => crate::app::ipc::poll_http(state),
        AppMsg::GlobalsChanged(globals) => {
            let text = globals.to_lines();
            if state.global_variables_editor.text() != text {
                state.global_variables_editor =
                    iced::widget::text_editor::Content::with_text(&text);
            }
        }
        AppMsg::ExternalWorkspaceChanged => {
            let Some(store) = state.store.as_ref() else {
                return Task::none();
            };
            let read = store.read(|store| store.load_workspace());
            return Task::perform(read, |result| {
                Message::App(AppMsg::WorkspaceReloaded(result))
            });
        }
        AppMsg::WorkspaceReloaded(Ok(workspace)) => {
            state.replace_workspace(workspace);
            state.cookies = state
                .service
                .as_ref()
                .map(rustman_service::Service::cookie_records)
                .unwrap_or_default();
        }
        AppMsg::WorkspaceReloaded(Err(error)) => {
            log::warn!("couldn't re-read the workspace after an MCP change: {error}");
            state.status_message = Some(format!("Couldn't show MCP changes: {error}"));
        }
        AppMsg::StoreFailed(error) => {
            state.storage_error = Some(format!("Couldn't save: {error}"));
            // The failed write may have been the session's.
            state.session_dirty = true;
        }
        AppMsg::RequestSaveFailed { tab_id, error } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id) {
                tab.modified = true;
            }
            state.status_message = Some(format!("Couldn't save the request: {error}"));
        }
        AppMsg::SpinnerTick => {
            state.spinner_frame = state.spinner_frame.wrapping_add(1);
        }
        AppMsg::DismissStatus(shown) => {
            if state.status_message.as_deref() == Some(shown.as_str()) {
                state.status_message = None;
            }
        }
        AppMsg::FocusUrlBar => return focus_url_bar(state),
        AppMsg::CycleTab(step) => {
            let count = state.tabs.tabs.len();
            if count > 1 {
                let next = (state.tabs.active as isize + step as isize).rem_euclid(count as isize);
                return Task::done(Message::Request(crate::message::RequestMsg::SwitchTab(
                    next as usize,
                )));
            }
        }
        AppMsg::MenuToggled(menu) => {
            // One menu at a time: a dropdown opening puts the tab strip's
            // context menu away.
            state.chrome.tab_menu = None;
            state.chrome.open_menu = (state.chrome.open_menu != Some(menu)).then_some(menu);
        }
        AppMsg::MenuDismissed => state.chrome.open_menu = None,
        AppMsg::TabStripScrolled {
            offset,
            viewport,
            content,
        } => {
            state.chrome.strip = crate::app::StripScroll {
                offset,
                viewport,
                content,
            };
        }
        AppMsg::FocusNextField => {
            return if state.modal_open() {
                crate::ui::widgets::focus_nav::focus_next_in(crate::ui::layout::MODAL_ID)
            } else {
                crate::ui::widgets::focus_nav::focus_next()
            };
        }
        AppMsg::FocusPreviousField => {
            return if state.modal_open() {
                crate::ui::widgets::focus_nav::focus_previous_in(crate::ui::layout::MODAL_ID)
            } else {
                crate::ui::widgets::focus_nav::focus_previous()
            };
        }
        AppMsg::Noop => {}
    }
    Task::none()
}

#[cfg(test)]
mod format_tests {
    use super::prepare_viewer_body;
    use crate::app::AppState;
    use crate::consts::BODY_PASTE_LIMIT;
    use crate::domain::request::BodyType;
    use crate::message::{Message, RequestMsg};
    use crate::test_support::TempDir;

    fn run(state: &mut AppState, msg: RequestMsg) {
        let task = crate::app::update::update(state, Message::Request(msg));
        crate::app::settle(state, task);
    }

    fn with_body(dir: &TempDir, body: &str) -> AppState {
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab = state.tabs.active_tab_mut();
        tab.body_type = BodyType::Json;
        tab.reset_body_editor(body);
        tab.modified = false;
        state
    }

    #[test]
    fn formatting_a_formatted_body_leaves_the_tab_unmodified() {
        let dir = TempDir::new("format-noop");
        let mut state = with_body(&dir, "{\n  \"a\": 1\n}");
        run(&mut state, RequestMsg::FormatBody);
        assert!(!state.tabs.active_tab().modified);
    }

    #[test]
    fn xml_bodies_use_the_xml_formatter() {
        let dir = TempDir::new("format-xml");
        let mut state = with_body(&dir, "");
        let tab = state.tabs.active_tab_mut();
        tab.body_type = BodyType::Xml;
        tab.reset_body_editor("<root><a>1</a></root>");
        tab.modified = false;

        run(&mut state, RequestMsg::FormatBody);
        let tab = state.tabs.active_tab();
        assert!(tab.modified);
        assert_eq!(tab.body_editor.content(), "<root>\n  <a>1</a>\n</root>");
        assert_eq!(tab.body_editor.syntax(), "xml");
    }

    #[test]
    fn json_disclosure_is_local_to_the_view_and_resets_on_new_responses() {
        use crate::domain::response::HttpResponse;
        use crate::message::ResponseMsg;
        use crate::state::response_view::inspect::{Action, Report};

        let dir = TempDir::new("json-disclosure");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let long = "文".repeat(121);
        let body = serde_json::json!({
            "user": [{"refreshToken": "private", "tokenCount": 13}],
            "client_secret": {"nested": "hidden"},
            "description": long, "boundary": "字".repeat(120)
        })
        .to_string();
        let tab = state.tabs.active_tab_mut();
        tab.set_response(
            HttpResponse {
                body: body.clone(),
                ..Default::default()
            },
            1000,
        );
        let task = super::build_viewer(tab);
        crate::app::settle(&mut state, task);
        let tab = state.tabs.active_tab();
        assert!(!tab.viewer_full.contains("private"));
        assert!(!tab.viewer_full.contains("hidden"));
        assert!(tab.viewer_full.contains("13"));
        assert!(!tab.viewer_full.contains(&long));
        assert!(tab.viewer_full.contains(&"字".repeat(120)));
        assert_eq!(tab.response_body_for_copy(), body);
        let toggle = |state: &mut AppState, action| {
            let task =
                crate::app::update::update(state, Message::Response(ResponseMsg::Inspect(action)));
            crate::app::settle(state, task);
        };
        toggle(&mut state, Action::ToggleMaximize);
        assert!(state.tabs.active_tab().inspector.maximized);
        toggle(&mut state, Action::ToggleMaximize);
        assert!(!state.tabs.active_tab().inspector.maximized);
        toggle(&mut state, Action::ToggleLongText);
        assert!(state.tabs.active_tab().viewer_full.contains(&long));
        assert!(!state.tabs.active_tab().viewer_full.contains("private"));
        toggle(&mut state, Action::Raw(true));
        assert_eq!(state.tabs.active_tab().viewer_full, body);
        toggle(&mut state, Action::Raw(false));
        assert!(!state.tabs.active_tab().viewer_full.contains("private"));
        toggle(&mut state, Action::ToggleSecrets);
        assert!(state.tabs.active_tab().viewer_full.contains("private"));
        toggle(&mut state, Action::ToggleSecrets);
        assert!(!state.tabs.active_tab().viewer_full.contains("private"));
        toggle(&mut state, Action::ToggleSecrets);
        let tab = state.tabs.active_tab_mut();
        tab.set_response(HttpResponse::default(), 1000);
        assert!(!tab.inspector.json.reveal && !tab.inspector.json.expanded);
        for baseline in [None, Some("{}")] {
            let report = Report::build(&body, baseline).unwrap();
            assert!(
                report
                    .lines
                    .iter()
                    .all(|l| !l.label.contains("private") && !l.label.contains("hidden"))
            );
        }
        let diff = Report::build(r#"{"token":"new"}"#, Some(r#"{"token":"old"}"#)).unwrap();
        assert_eq!(diff.lines.len(), 1);
        assert!(!diff.lines[0].label.contains("new"));
    }

    #[test]
    fn xml_response_bodies_use_the_xml_viewer_syntax() {
        let (body, syntax) = prepare_viewer_body(
            "<root><item>1</item></root>".to_owned(),
            true,
            false,
            &mut Default::default(),
        );
        assert_eq!(body, "<root>\n  <item>1</item>\n</root>");
        assert_eq!(syntax, "xml");

        let (body, syntax) = prepare_viewer_body(
            "<root><item>1</item></root>".to_owned(),
            false,
            false,
            &mut Default::default(),
        );
        assert_eq!(body, "<root><item>1</item></root>");
        assert_eq!(syntax, "txt");
    }

    /// A large body is swapped in whole rather than pasted through the
    /// editor's history, and still undoes in one step.
    #[test]
    fn a_large_body_formats_in_one_undoable_step() {
        let dir = TempDir::new("format-large");
        let mut minified = String::from("[");
        while minified.len() <= BODY_PASTE_LIMIT {
            minified.push_str("{\"id\":1,\"name\":\"x\"},");
        }
        minified.push_str("{}]");
        let mut state = with_body(&dir, &minified);

        run(&mut state, RequestMsg::FormatBody);
        let tab = state.tabs.active_tab();
        assert!(tab.modified);
        assert_eq!(
            tab.body_editor.content(),
            crate::services::format::pretty_json(&minified, false).unwrap()
        );

        run(&mut state, RequestMsg::Undo);
        assert_eq!(state.tabs.active_tab().body_editor.content(), minified);
    }
}

#[cfg(test)]
mod response_tests {
    use super::*;
    use crate::domain::collection::SavedRequest;
    use crate::domain::environment::AppEnvironment;
    use crate::domain::history::HistoryEntry;
    use crate::state::tabs::make_code_editor;
    use crate::test_support::TempDir;

    fn env(id: &str, is_active: bool) -> AppEnvironment {
        AppEnvironment {
            id: id.into(),
            name: id.into(),
            variables: [("token".to_owned(), "old".to_owned())].into(),
            secret_keys: Default::default(),
            is_active,
        }
    }

    /// The tab's request as it is now, and the generation it was sent under.
    fn send(state: &mut AppState) -> (u64, crate::domain::model::Request) {
        let tab = state.tabs.active_tab_mut();
        let (generation, _) = tab.jobs.start(JobKind::Request);
        (generation, tab.to_request())
    }

    fn respond(
        state: &mut AppState,
        generation: u64,
        request: crate::domain::model::Request,
        environment: Option<AppEnvironment>,
    ) {
        let response = HttpResponse {
            status: 200,
            ..Default::default()
        };
        let entry = HistoryEntry::new(SavedRequest::from(request.clone()), 200, 0);
        let tab_id = state.tabs.active_tab().id.clone();
        let mut result = HttpResult::from_test_parts(tab_id, request, environment, response);
        result.outcome.history_id = Some(entry.id.clone());
        result.outcome.history = Some(entry);
        let _ = handle(
            state,
            AppMsg::HttpResponse {
                generation,
                result: Box::new(result),
            },
        );
    }

    #[test]
    fn cancelled_or_superseded_download_messages_are_ignored() {
        let dir = TempDir::new("download-generation");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab = state.tabs.active_tab_mut();
        tab.is_loading = true;
        let tab_id = tab.id.clone();
        let (old, _) = tab.jobs.start(JobKind::Request);
        let (current, _) = tab.jobs.start(JobKind::Request);
        let _ = handle(
            &mut state,
            AppMsg::DownloadProgress {
                tab_id: tab_id.clone(),
                generation: old,
                received: 99,
                total: None,
            },
        );
        let _ = handle(
            &mut state,
            AppMsg::DownloadDestination {
                tab_id: tab_id.clone(),
                generation: old,
                path: None,
            },
        );
        assert!(state.tabs.active_tab().is_loading);
        assert_eq!(state.tabs.active_tab().download_progress, None);
        let _ = handle(
            &mut state,
            AppMsg::DownloadProgress {
                tab_id: tab_id.clone(),
                generation: current,
                received: 7,
                total: Some(10),
            },
        );
        assert_eq!(
            state.tabs.active_tab().download_progress,
            Some((7, Some(10)))
        );
        let _ = crate::app::update::update(
            &mut state,
            Message::Request(crate::message::RequestMsg::Abort),
        );
        let _ = handle(
            &mut state,
            AppMsg::DownloadSaved {
                tab_id,
                generation: current,
                path: "stale".into(),
            },
        );
        assert!(!state.tabs.active_tab().is_loading);
        assert!(state.tabs.active_tab().download_progress.is_none());
        assert!(state.tabs.active_tab().download_saved.is_none());
    }

    /// Ctrl+Enter sends again while a request is out. When the new send's
    /// pre-request script fails, that failure is the outcome, not the late
    /// response of the send it replaced.
    #[test]
    fn a_resend_whose_script_fails_shows_the_failure_not_the_older_response() {
        let dir = TempDir::new("response-resend-script");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state
            .tabs
            .active_tab_mut()
            .set_url("http://127.0.0.1:9/slow".to_owned());
        let (generation, request) = send(&mut state);
        state.tabs.active_tab_mut().is_loading = true;

        state.tabs.active_tab_mut().pre_request_editor = make_code_editor("set_env(", "txt");
        let task = crate::app::update::update(
            &mut state,
            Message::Request(crate::message::RequestMsg::Send),
        );
        crate::app::settle(&mut state, task);
        respond(&mut state, generation, request, None);

        let tab = state.tabs.active_tab();
        assert!(!tab.is_loading);
        let shown = tab
            .response
            .as_ref()
            .and_then(|r| r.error.as_deref())
            .unwrap_or_default();
        assert!(shown.starts_with("Pre-request script error"), "{shown:?}");
        let kind = tab
            .response_view
            .as_ref()
            .and_then(|v| v.failure.as_ref())
            .map(|f| f.kind);
        assert_eq!(kind, Some(crate::state::response_view::FailureKind::Script));
    }

    #[test]
    fn test_scripts_write_to_the_environment_the_request_was_sent_with() {
        let dir = TempDir::new("response-env");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.active_tab_mut().test_editor =
            make_code_editor("set_env(\"token\", \"new\")", "txt");
        state.environments = vec![env("a", true), env("b", false)];
        for environment in &state.environments {
            state.sidebar.open_environment(environment);
        }
        let (generation, request) = send(&mut state);
        state.environments[0].is_active = false;
        state.environments[1].is_active = true;
        let mut sent_with = env("a", true);
        sent_with
            .variables
            .insert("token".to_owned(), "new".to_owned());
        respond(&mut state, generation, request, Some(sent_with));
        assert_eq!(state.environments[0].variables["token"], "new");
        assert_eq!(state.sidebar.env_edit_rows["a"][0].value, "new");
        assert_eq!(state.sidebar.env_edit_rows["b"][0].value, "old");
        assert_eq!(
            state.environments[1].variables["token"], "old",
            "switched to after the send"
        );
    }

    #[test]
    fn script_globals_update_the_shared_editor() {
        let dir = TempDir::new("script-globals");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let mut globals = rustman_core::variables::Variables::default();
        globals.insert("from-script".into(), "value".into(), false);
        let _ = handle(&mut state, AppMsg::GlobalsChanged(globals));
        assert_eq!(state.global_variables_editor.text(), "from-script=value");
    }

    /// The test-script run on a response, which happens on the UI thread.
    /// Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "bench: test-script run per response"]
    fn test_script_run_time() {
        let mut tab = crate::state::tabs::RequestTabState::new();
        tab.test_editor = make_code_editor("test(\"ok\", status() == 200)", "txt");
        let request = tab.to_request();
        let response = HttpResponse {
            status: 200,
            body: "{}".into(),
            ..Default::default()
        };
        let runs = 20;
        for (label, script) in [("no scripts", ""), ("one global test", "test(\"g\", true)")] {
            let start = std::time::Instant::now();
            for _ in 0..runs {
                std::hint::black_box(run_tests(&Engine, script, &request, &response, None));
            }
            println!("{label}: {:?} per response", start.elapsed() / runs);
        }
    }

    #[test]
    fn a_timeout_too_short_to_use_is_reported_as_the_one_used() {
        let dir = TempDir::new("response-timeout");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        for (typed, used) in [(0, 30_000), (500, 30_000), (4_500, 4_500)] {
            state.default_timeout_ms = typed;
            assert_eq!(
                state.request_timeout(),
                std::time::Duration::from_millis(used)
            );
            assert_eq!(state.timeout_overridden(), typed != used);
        }
        state.default_timeout_ms = 500;
        let (generation, request) = send(&mut state);
        let tab_id = state.tabs.active_tab().id.clone();
        let result = HttpResult::from_test_parts(
            tab_id,
            request,
            None,
            HttpResponse {
                error: Some("Request timed out: operation timed out".into()),
                ..Default::default()
            },
        );
        let _ = handle(
            &mut state,
            AppMsg::HttpResponse {
                generation,
                result: Box::new(result),
            },
        );
        let failure = state
            .tabs
            .active_tab()
            .response_view
            .as_ref()
            .and_then(|v| v.failure.clone())
            .unwrap();
        assert_eq!(failure.title, "Timed out after 30 s");
    }

    #[test]
    fn history_keeps_what_was_sent_under_an_id_of_its_own() {
        let dir = TempDir::new("response-history");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state
            .tabs
            .active_tab_mut()
            .set_url("https://sent.example/a".to_owned());
        for _ in 0..2 {
            let (generation, request) = send(&mut state);
            state
                .tabs
                .active_tab_mut()
                .set_url("https://edited.example/b".to_owned());
            respond(&mut state, generation, request, None);
            state
                .tabs
                .active_tab_mut()
                .set_url("https://sent.example/a".to_owned());
        }
        let [newer, older] = &state.history[..2] else {
            panic!("two entries")
        };
        assert_eq!(newer.url, "https://sent.example/a");
        assert_ne!(newer.id, older.id);
        assert_ne!(newer.id, state.tabs.active_tab().id);
    }
}

#[cfg(test)]
mod exit_tests {
    use super::*;
    use crate::state::git::GitJob;
    use crate::test_support::TempDir;

    #[test]
    fn the_process_ends_at_once_only_while_nothing_else_writes() {
        let dir = TempDir::new("fast-exit");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        assert!(nothing_left_to_write(&state));

        state.git.jobs.push(GitJob::Refresh);
        assert!(
            !nothing_left_to_write(&state),
            "a git job may be writing the working tree"
        );
    }
}

#[cfg(test)]
mod graphql_identity_tests {
    use super::*;
    use crate::domain::request::BodyType;
    use crate::message::RequestMsg;
    use crate::test_support::TempDir;

    const QUERY: &str = "query { user }";

    fn app(name: &str) -> (TempDir, AppState) {
        let dir = TempDir::new(name);
        let state = crate::app::scratch_state(dir.path().to_path_buf());
        (dir, state)
    }

    fn schema() -> rustman_core::graphql::Schema {
        rustman_core::graphql::Schema::parse(include_str!(
            "../../../crates/rustman-core/src/graphql/fixtures/schema.json"
        ))
        .unwrap()
    }

    fn graphql_tab(state: &mut AppState) {
        let tab = state.tabs.active_tab_mut();
        tab.body_type = BodyType::GraphQL;
        tab.set_url("https://first.test/graphql".to_owned());
        tab.reset_body_editor(QUERY);
    }

    fn current_identity(state: &AppState) -> crate::state::tabs::GraphqlSchemaIdentity {
        crate::app::request_ops::graphql_schema_identity(state, state.tabs.active_tab())
    }

    #[test]
    fn a_result_for_a_different_identity_is_dropped_without_clearing_the_query() {
        let (_dir, mut state) = app("graphql-result-identity");
        graphql_tab(&mut state);
        let identity = current_identity(&state);
        let tab_id = state.tabs.active_tab().id.clone();
        let tab = state.tabs.active_tab_mut();
        tab.graphql_schema_request_identity = Some(identity.clone());
        let (generation, _) = tab.jobs.start(JobKind::Graphql);
        let mut stale_identity = identity;
        stale_identity.url = "https://old.test/graphql".to_owned();

        let _ = handle(
            &mut state,
            AppMsg::GraphQLSchemaLoaded {
                tab_id,
                generation,
                identity: Box::new(stale_identity),
                result: Ok(schema()),
            },
        );

        let tab = state.tabs.active_tab();
        assert_eq!(tab.body_editor.content(), QUERY);
        assert!(tab.graphql_schema.is_none());
        assert!(tab.graphql_schema_request_identity.is_none());
    }

    #[test]
    fn a_result_from_an_older_generation_is_dropped() {
        let (_dir, mut state) = app("graphql-result-generation");
        graphql_tab(&mut state);
        let identity = current_identity(&state);
        let tab_id = state.tabs.active_tab().id.clone();
        let tab = state.tabs.active_tab_mut();
        tab.graphql_schema_request_identity = Some(identity.clone());
        let (old_generation, _) = tab.jobs.start(JobKind::Graphql);
        let _ = tab.jobs.start(JobKind::Graphql);

        let _ = handle(
            &mut state,
            AppMsg::GraphQLSchemaLoaded {
                tab_id,
                generation: old_generation,
                identity: Box::new(identity),
                result: Ok(schema()),
            },
        );

        let tab = state.tabs.active_tab();
        assert!(tab.graphql_schema.is_none());
        assert_eq!(tab.body_editor.content(), QUERY);
        assert!(tab.graphql_schema_request_identity.is_some());
    }

    #[test]
    fn a_failed_refresh_at_a_new_endpoint_keeps_the_query_but_not_the_old_schema() {
        let (_dir, mut state) = app("graphql-refresh-failure");
        graphql_tab(&mut state);
        state.tabs.active_tab_mut().graphql_schema = Some(schema());
        let identity = current_identity(&state);
        state.tabs.active_tab_mut().graphql_schema_identity = Some(identity);
        let old_has_schema = state.tabs.active_tab().graphql_schema.is_some();
        assert!(old_has_schema);

        let _ = crate::app::update::update(
            &mut state,
            Message::Request(RequestMsg::UrlChanged(
                "https://second.test/graphql".to_owned(),
            )),
        );
        assert!(state.tabs.active_tab().graphql_schema.is_none());

        let identity = current_identity(&state);
        let tab_id = state.tabs.active_tab().id.clone();
        let tab = state.tabs.active_tab_mut();
        tab.graphql_schema_request_identity = Some(identity.clone());
        let (generation, _) = tab.jobs.start(JobKind::Graphql);
        let _ = handle(
            &mut state,
            AppMsg::GraphQLSchemaLoaded {
                tab_id,
                generation,
                identity: Box::new(identity),
                result: Err("introspection failed".to_owned()),
            },
        );

        let tab = state.tabs.active_tab();
        assert_eq!(tab.body_editor.content(), QUERY);
        assert!(tab.graphql_schema.is_none());
        assert_eq!(
            tab.graphql_schema_error.as_deref(),
            Some("introspection failed")
        );
    }
}

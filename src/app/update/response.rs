use iced::{Task, clipboard};

use crate::app::AppState;
use crate::domain::response::HttpResponse;
use crate::message::{Message, ResponseMsg, ResponseTab};
use crate::services::format::{self, BodySearch};
use crate::state::tabs::{RequestTabState, editor_message_edits_content};

pub(super) fn handle(state: &mut AppState, msg: ResponseMsg) -> Task<Message> {
    match msg {
        ResponseMsg::Cookies(msg) => return cookies(state, msg),
        ResponseMsg::SseView(view) => state.tabs.active_tab_mut().sse_view = view,
        ResponseMsg::CopySse => {
            let tab = state.tabs.active_tab();
            let text = match tab.sse_view {
                crate::state::sse::View::Events => tab.sse.events_text(),
                crate::state::sse::View::Raw => tab.sse.raw(),
                crate::state::sse::View::Headers => tab.sse.headers_text(),
            };
            state.status_message = Some("Copied!".to_owned());
            return clipboard::write::<Message>(text);
        }
        ResponseMsg::Inspect(action) => return inspect(state, action),
        ResponseMsg::TabSelected(t) => {
            state.tabs.active_tab_mut().active_response_tab = t;
        }
        ResponseMsg::CopyBody => {
            let body = state.tabs.active_tab().response_body_for_copy();
            state.status_message = Some("Copied!".to_owned());
            return clipboard::write::<Message>(body);
        }
        ResponseMsg::CopyPage => {
            let text = crate::ui::response::report::copy_text(state.tabs.active_tab());
            state.status_message = Some("Copied!".to_owned());
            return clipboard::write::<Message>(text);
        }
        ResponseMsg::PageEdited(page, action) => {
            if let Some(text) = state.tabs.active_tab_mut().response_texts.page_mut(page) {
                text.perform(action);
            }
        }
        ResponseMsg::SaveBody => {
            let tab = state.tabs.active_tab();
            let Some(resp) = tab.response.as_ref() else {
                return Task::none();
            };
            // Binary bodies keep their bytes separately; text bodies are
            // their own bytes. Either way, only save when the full body is
            // still in memory — oversized downloads are truncated or dropped
            // and saving those would silently write partial data.
            let data = if resp.is_binary {
                resp.binary_data.clone()
            } else if resp.body_stored {
                None
            } else {
                Some(resp.body.as_bytes().to_vec())
            };
            let Some(bytes) = data else {
                state.status_message = Some(
                    "This response was too large to keep in memory, so it can't be saved here."
                        .to_owned(),
                );
                return Task::none();
            };
            let file_name = suggested_file_name(resp);

            return Task::perform(
                async move {
                    let file = rfd::AsyncFileDialog::new()
                        .set_file_name(&file_name)
                        .set_title("Save response body")
                        .save_file()
                        .await?;
                    match tokio::fs::write(file.path(), &bytes).await {
                        Ok(()) => Some(Ok(file.path().to_string_lossy().to_string())),
                        Err(e) => Some(Err(e.to_string())),
                    }
                },
                |result| match result {
                    Some(Ok(path)) => Message::Response(ResponseMsg::BodySaved(Ok(path))),
                    Some(Err(e)) => Message::Response(ResponseMsg::BodySaved(Err(e))),
                    None => Message::App(crate::message::AppMsg::Noop),
                },
            );
        }
        ResponseMsg::BodySaved(Ok(path)) => {
            state.status_message = Some(format!("Response saved to {path}"));
        }
        ResponseMsg::BodySaved(Err(e)) => {
            state.status_message = Some(format!("Could not save response: {e}"));
        }
        ResponseMsg::OpenBodyInBrowser => {
            let tab = state.tabs.active_tab();
            let Some(resp) = tab.response.as_ref() else {
                return Task::none();
            };
            if resp.is_binary || resp.body_stored {
                state.status_message =
                    Some("Only complete text responses can be opened in the browser.".to_owned());
                return Task::none();
            }
            let html = resp.body.clone();
            // Write to a temp file and hand it to the system opener. This
            // gives a fully rendered page (CSS and scripts included, in the
            // browser's own sandbox) without embedding a web engine; relative
            // assets won't resolve, since the file has no original URL base.
            return Task::perform(
                async move {
                    let path = std::env::temp_dir().join(format!(
                        "rustman-preview-{}-{}.html",
                        std::process::id(),
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis())
                            .unwrap_or(0)
                    ));
                    tokio::fs::write(&path, html.as_bytes())
                        .await
                        .map_err(|e| e.to_string())?;
                    open::that(&path).map_err(|e| e.to_string())?;
                    Ok(())
                },
                |result| Message::Response(ResponseMsg::BodyOpened(result)),
            );
        }
        ResponseMsg::BodyOpened(Ok(())) => {
            state.status_message = Some("HTML opened in your browser".to_owned());
        }
        ResponseMsg::BodyOpened(Err(e)) => {
            state.status_message = Some(format!("Could not open browser: {e}"));
        }
        ResponseMsg::ViewerEdited(msg) => {
            use iced_code_editor::Message as EditorMessage;
            let tab = state.tabs.active_tab_mut();
            // The editor's own find dialog would only search the page it
            // holds (large bodies are paged), so its search shortcuts drive
            // the app's whole-body find bar instead (issue #71).
            match msg {
                EditorMessage::OpenSearch | EditorMessage::OpenSearchReplace => {
                    return open_search(tab);
                }
                EditorMessage::FindNext | EditorMessage::FindPrevious => {
                    if !tab.viewer_search.open || tab.viewer_search.query.is_empty() {
                        return open_search(tab);
                    }
                    return step_search(tab, matches!(msg, EditorMessage::FindNext));
                }
                // Escape in the viewer closes the bar; the editor still gets
                // the message below (it also collapses extra cursors).
                EditorMessage::CloseSearch if tab.viewer_search.open => {
                    tab.viewer_search.close();
                }
                _ => {}
            }
            // Keep mouse selection, navigation, scrolling, and Copy working,
            // while rejecting actions that would modify the response preview.
            if editor_message_edits_content(&msg) || matches!(msg, EditorMessage::VimKey(_)) {
                return Task::none();
            }
            // The user moved on their own: the next Enter/F3 continues from
            // where they are now, not from the last match.
            if matches!(
                msg,
                EditorMessage::MouseClick(_)
                    | EditorMessage::DoubleClick(_)
                    | EditorMessage::TripleClick(_)
                    | EditorMessage::ArrowKey(..)
                    | EditorMessage::PageUp
                    | EditorMessage::PageDown
                    | EditorMessage::Home(_)
                    | EditorMessage::End(_)
                    | EditorMessage::CtrlHome
                    | EditorMessage::CtrlEnd
                    | EditorMessage::SubmitGotoLine
                    | EditorMessage::SelectAll
            ) {
                tab.viewer_search.forget_position();
            }
            let task = tab
                .response_editor
                .update(&msg)
                .map(|m| Message::Response(ResponseMsg::ViewerEdited(m)));
            // A match on another page was revealed into a freshly built page
            // editor, which only now learns its real viewport size. Reveal
            // once more with real metrics so the match lands in view.
            if matches!(msg, EditorMessage::Scrolled(_))
                && let Some(at) = tab.viewer_search.reveal_pending.take()
                && at.elapsed() < REVEAL_RETRY_WINDOW
            {
                return Task::batch([task, reveal_current(tab)]);
            }
            return task;
        }
        ResponseMsg::ViewerPagePrev => {
            let tab = state.tabs.active_tab_mut();
            let page = tab.viewer_page.saturating_sub(1);
            tab.show_viewer_page(page);
            tab.viewer_search.forget_position();
        }
        ResponseMsg::ViewerPageNext => {
            let tab = state.tabs.active_tab_mut();
            let page = (tab.viewer_page + 1).min(tab.viewer_page_count().saturating_sub(1));
            tab.show_viewer_page(page);
            tab.viewer_search.forget_position();
        }
        ResponseMsg::FailureDetailsToggled => {
            let tab = state.tabs.active_tab_mut();
            tab.failure_details_open = !tab.failure_details_open;
        }
        ResponseMsg::SearchOpen => {
            let tab = state.tabs.active_tab_mut();
            if tab.is_loading || tab.response.as_ref().is_none_or(|r| r.error.is_some()) {
                return Task::none();
            }
            tab.active_response_tab = ResponseTab::Body;
            return open_search(tab);
        }
        ResponseMsg::SearchClose => return close_search(state.tabs.active_tab_mut()),
        ResponseMsg::SearchQueryChanged(query) => {
            let tab = state.tabs.active_tab_mut();
            if tab.viewer_full.len() <= format::SEARCH_AS_YOU_TYPE_BYTES {
                return refine_search(tab, |search, text| search.set_query(text, &query));
            }
            let edit = tab.viewer_search.defer_query(&query);
            let tab_id = tab.id.clone();
            return Task::perform(
                async { tokio::time::sleep(format::SEARCH_SETTLE).await },
                move |()| Message::Response(ResponseMsg::SearchSettled { tab_id, edit }),
            );
        }
        ResponseMsg::SearchSettled { tab_id, edit } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id)
                && tab.viewer_search.unscanned == Some(edit)
            {
                return refine_search(tab, BodySearch::rescan);
            }
        }
        ResponseMsg::SearchToggleCase => {
            return refine_search(state.tabs.active_tab_mut(), BodySearch::toggle_case);
        }
        ResponseMsg::SearchNext => return step_search(state.tabs.active_tab_mut(), true),
        ResponseMsg::SearchPrev => return step_search(state.tabs.active_tab_mut(), false),
        ResponseMsg::ConsoleEdited(action) => {
            if !action.is_edit() {
                state.tabs.active_tab_mut().console_editor.perform(action);
            }
        }
        ResponseMsg::CopyConsole => {
            state.status_message = Some("Copied!".to_owned());
            return clipboard::write::<Message>(crate::state::console::full_text(
                &state.tabs.active_tab().script_logs,
            ));
        }
        ResponseMsg::ClearConsole => state.tabs.active_tab_mut().set_script_logs(Vec::new()),
    }
    Task::none()
}

fn cookies(state: &mut AppState, msg: crate::state::cookies::CookieMsg) -> Task<Message> {
    use crate::state::cookies::{CookieEditor, CookieMsg};

    match msg {
        CookieMsg::Open(record) => {
            let fallback = cookie_origin(&state.tabs.active_tab().url);
            state.cookie_editor = Some(CookieEditor::open(record.as_ref(), fallback));
        }
        CookieMsg::OriginChanged(value) => {
            if let Some(editor) = &mut state.cookie_editor {
                editor.origin = value;
                editor.error = None;
            }
        }
        CookieMsg::SetCookieChanged(value) => {
            if let Some(editor) = &mut state.cookie_editor {
                editor.set_cookie = value;
                editor.error = None;
            }
        }
        CookieMsg::Save => {
            let Some(mut editor) = state.cookie_editor.take() else {
                return Task::none();
            };
            let Some(service) = state.service.clone() else {
                editor.error = Some("Cookies need the local service.".to_owned());
                state.cookie_editor = Some(editor);
                return Task::none();
            };
            match service.upsert_cookie(&editor.set_cookie, &editor.origin) {
                Ok(cookie) => {
                    if let Some((domain, path, name)) = editor.existing
                        && (domain != cookie.domain || path != cookie.path || name != cookie.name)
                    {
                        service.delete_cookie(&domain, &path, &name);
                    }
                    refresh_cookies(state);
                    state.status_message = Some("Cookie saved.".to_owned());
                    return persist_cookies(service);
                }
                Err(error) => {
                    editor.error = Some(error.to_string());
                    state.cookie_editor = Some(editor);
                }
            }
        }
        CookieMsg::Close => state.cookie_editor = None,
        CookieMsg::Delete { domain, path, name } => {
            if let Some(service) = state.service.clone() {
                service.delete_cookie(&domain, &path, &name);
                refresh_cookies(state);
                state.status_message = Some("Cookie deleted.".to_owned());
                return persist_cookies(service);
            }
        }
        CookieMsg::Clear => {
            if let Some(service) = state.service.clone() {
                service.clear_cookies();
                refresh_cookies(state);
                state.status_message = Some("Cookies cleared.".to_owned());
                return persist_cookies(service);
            }
        }
    }
    Task::none()
}

fn persist_cookies(service: rustman_service::Service) -> Task<Message> {
    Task::perform(
        async move {
            service
                .persist_cookie_jar()
                .await
                .map_err(|error| error.to_string())
        },
        |result| Message::App(crate::message::AppMsg::CookiePersistenceFinished(result)),
    )
}

fn refresh_cookies(state: &mut AppState) {
    state.cookies = state
        .service
        .as_ref()
        .map(rustman_service::Service::cookie_records)
        .unwrap_or_default();
}

fn cookie_origin(url: &str) -> String {
    let candidate = if url.contains("://") {
        url.to_owned()
    } else {
        format!("https://{url}")
    };
    reqwest::Url::parse(&candidate)
        .ok()
        .and_then(|url| {
            let host = url.host_str()?;
            Some(format!("{}://{host}/", url.scheme()))
        })
        .unwrap_or_else(|| "https://example.test/".to_owned())
}

fn inspect(
    state: &mut AppState,
    action: crate::state::response_view::inspect::Action,
) -> Task<Message> {
    use crate::state::response_view::inspect::Action;

    if state.chrome.open_menu == Some(crate::message::MenuId::ResponseDisplay)
        && !matches!(action, Action::Ready { .. })
    {
        state.chrome.open_menu = None;
    }
    if matches!(action, Action::ToggleMaximize) {
        let tab = state.tabs.active_tab_mut();
        tab.inspector.maximized = !tab.inspector.maximized;
        return Task::none();
    }
    if state.tabs.active_tab().viewer_processing {
        return Task::none();
    }
    if matches!(action, Action::Diff) {
        let own = state.tabs.active_tab().inspector.history_id.clone();
        let panel = Action::DiffPanel(crate::state::response_view::inspect::Panel::diff(
            &state.history,
            own.as_deref(),
            None,
        ));
        return inspect(state, panel);
    }

    let tab = state.tabs.active_tab_mut();
    match action {
        Action::Raw(raw) => tab.show_raw(raw),
        Action::ToggleMaximize => unreachable!("handled above"),
        Action::ToggleSecrets | Action::ToggleLongText => {
            if tab.viewer_full_syntax != "json"
                || tab.inspector.raw
                || tab.inspector.panel.is_some()
            {
                return Task::none();
            }
            let preview = &mut tab.inspector.json;
            if matches!(action, Action::ToggleSecrets) {
                preview.reveal = !preview.reveal;
            } else {
                preview.expanded = !preview.expanded;
            }
            return super::app_msg::build_viewer(tab);
        }
        Action::Tree => {
            let Some(body) = tab
                .response
                .as_ref()
                .filter(|response| !response.is_binary)
                .map(|response| response.body.clone())
            else {
                tab.inspector.panel =
                    Some(crate::state::response_view::inspect::Panel::with_problem(
                        crate::state::response_view::inspect::Problem::Unavailable,
                    ));
                return Task::none();
            };
            tab.inspector.panel = Some(Default::default());
            return start_report(tab, body, None);
        }
        Action::Diff => unreachable!("handled before borrowing the tab"),
        Action::DiffPanel(panel) => {
            let selected = panel.selected.as_ref().map(|baseline| baseline.id.clone());
            tab.inspector.panel = Some(panel);
            if let Some(id) = selected {
                return compare_response(state, id);
            }
        }
        Action::Compare(id) => return compare_response(state, id),
        Action::Toggle(index) => {
            if let Some(panel) = &mut tab.inspector.panel {
                panel.toggle(index);
            }
        }
        Action::Page(page) => {
            if let Some(panel) = &mut tab.inspector.panel {
                panel.page = page.min(panel.pages().saturating_sub(1));
            }
        }
        Action::Ready {
            tab_id,
            generation,
            result,
        } => {
            if tab.id != tab_id || !tab.jobs.is_current(crate::jobs::JobKind::Parse, generation) {
                return Task::none();
            }
            if let Some(panel) = &mut tab.inspector.panel {
                panel.finish(result);
            }
        }
    }
    Task::none()
}

fn start_report(
    tab: &mut RequestTabState,
    body: String,
    baseline: Option<String>,
) -> Task<Message> {
    use crate::jobs::JobKind;
    use crate::message::ResponseMsg;
    use crate::state::response_view::inspect::{Action, Problem, Report};

    let tab_id = tab.id.clone();
    let (generation, cancel) = tab.jobs.start(JobKind::Parse);
    Task::perform(
        async move {
            let result = tokio::select! {
                biased;
                () = cancel.cancelled() => return None,
                result = tokio::task::spawn_blocking(move || {
                    Report::build(&body, baseline.as_deref())
                }) => match result {
                    Ok(result) => result.map_err(|_| Problem::Worker),
                    Err(_) => Err(Problem::Worker),
                }
            };
            Some(Action::Ready {
                tab_id,
                generation,
                result,
            })
        },
        |action| match action {
            Some(action) => Message::Response(ResponseMsg::Inspect(action)),
            None => Message::App(crate::message::AppMsg::Noop),
        },
    )
}

fn compare_response(state: &mut AppState, id: String) -> Task<Message> {
    use crate::message::ResponseMsg;
    use crate::services::storage;
    use crate::state::response_view::inspect::{Action, Problem};
    use rustman_core::store::StoreError;

    let tab = state.tabs.active_tab_mut();
    let Some(body) = tab
        .response
        .as_ref()
        .filter(|response| !response.is_binary)
        .map(|response| response.body.clone())
    else {
        return Task::none();
    };
    if let Some(panel) = &mut tab.inspector.panel {
        panel.selected = panel
            .choices
            .as_ref()
            .and_then(|choices| choices.iter().find(|choice| choice.id == id))
            .cloned();
    }
    let Some(store) = &state.store else {
        if let Some(panel) = &mut tab.inspector.panel {
            panel.finish(Err(Problem::Unavailable));
        }
        return Task::none();
    };
    let tab_id = tab.id.clone();
    let (generation, cancel) = tab.jobs.start(crate::jobs::JobKind::Parse);
    let read = store.read(move |store| {
        storage::history_entry(store.connection(), &id).map_err(StoreError::new)
    });
    Task::perform(
        async move {
            let baseline = match read.await {
                Ok(Some(entry)) => entry.response.map(|response| response.body),
                Ok(None) => None,
                Err(_) => None,
            };
            let Some(baseline) = baseline else {
                let result = Err(Problem::NoSnapshot);
                return Some(Action::Ready {
                    tab_id,
                    generation,
                    result,
                });
            };
            let result = tokio::select! {
                biased;
                () = cancel.cancelled() => return None,
                result = tokio::task::spawn_blocking(move || {
                    crate::state::response_view::inspect::Report::build(&body, Some(&baseline))
                }) => match result {
                    Ok(result) => result.map_err(|_| Problem::Worker),
                    Err(_) => Err(Problem::Worker),
                }
            };
            Some(Action::Ready {
                tab_id,
                generation,
                result,
            })
        },
        |action| match action {
            Some(action) => Message::Response(ResponseMsg::Inspect(action)),
            None => Message::App(crate::message::AppMsg::Noop),
        },
    )
}

/// How long after a page-switching reveal the first `Scrolled` of the new
/// page editor still counts as its initial layout (see `reveal_pending`).
const REVEAL_RETRY_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

/// Collapsed folds nest; opening this many levels around a match covers any
/// real document, and each extra `unfold_at` is a cheap no-op.
const MAX_UNFOLD_DEPTH: usize = 16;

/// Show the find bar and move the keyboard into its field. The viewer drops
/// focus first: its focus is tracked separately from iced's, and a viewer
/// that still thought it was focused would also act on the keys typed into
/// the field (arrows, Ctrl+A, Escape).
fn open_search(tab: &mut RequestTabState) -> Task<Message> {
    tab.viewer_search.open(&tab.viewer_full);
    tab.response_editor.lose_focus();
    let id = crate::ui::response::body::SEARCH_INPUT_ID;
    Task::batch([
        iced::widget::operation::focus(id),
        iced::widget::operation::select_all(id),
    ])
}

/// Hide the find bar and give the keyboard back to the viewer, leaving the
/// last match selected there (so Ctrl+C copies it).
fn close_search(tab: &mut RequestTabState) -> Task<Message> {
    tab.viewer_search.close();
    tab.response_editor.request_focus();
    tab.response_editor
        .update(&iced_code_editor::Message::CanvasFocusGained)
        .map(|m| Message::Response(ResponseMsg::ViewerEdited(m)))
}

/// Rescan with `rescan`, refining in place: keep the current match while it
/// still matches, else move to the next one after it (or after the cursor
/// when there is none yet) — not back to the top.
fn refine_search(
    tab: &mut RequestTabState,
    rescan: impl FnOnce(&mut BodySearch, &str),
) -> Task<Message> {
    let anchor = search_anchor(tab);
    rescan(&mut tab.viewer_search, &tab.viewer_full);
    if tab.viewer_search.select_from(anchor).is_some() {
        return reveal_current(tab);
    }
    Task::none()
}

/// Next/previous match across all pages, wrapping at either end. A query
/// still waiting for its scan lands on its first match instead.
fn step_search(tab: &mut RequestTabState, forward: bool) -> Task<Message> {
    if tab.viewer_search.unscanned.is_some() {
        return refine_search(tab, BodySearch::rescan);
    }
    let anchor = viewer_cursor_offset(tab);
    if tab.viewer_search.step(forward, anchor).is_none() {
        return Task::none();
    }
    reveal_current(tab)
}

/// Where a changed query starts looking: the current match if there is one
/// (typing refines it in place), else the viewer cursor.
fn search_anchor(tab: &RequestTabState) -> usize {
    tab.viewer_search
        .current_range()
        .map_or_else(|| viewer_cursor_offset(tab), |r| r.start)
}

/// Byte offset in `viewer_full` of the viewer's cursor.
fn viewer_cursor_offset(tab: &RequestTabState) -> usize {
    let (start, end) = tab.viewer_page_span();
    let page = tab.viewer_full.get(start..end).unwrap_or("");
    let (line, col) = tab.response_editor.cursor_position();
    start + format::offset_in_page(page, line, col)
}

/// Bring the current match into the viewer: switch to the page holding it
/// (rebuilding the page editor), then select it there, which scrolls it into
/// view. Offsets are mapped to the page buffer's line and `char` column —
/// the editor's coordinates.
fn reveal_current(tab: &mut RequestTabState) -> Task<Message> {
    let Some(range) = tab.viewer_search.current_range() else {
        return Task::none();
    };
    let (pos, chars) = format::match_selection(&tab.viewer_full, &tab.viewer_page_starts, range);
    if pos.page != tab.viewer_page {
        tab.show_viewer_page(pos.page);
        tab.viewer_search.reveal_pending = Some(std::time::Instant::now());
    }
    select_in_viewer(&mut tab.response_editor, pos.line, pos.col, chars)
}

/// Select `chars` characters from (`line`, `col`) in the viewer editor and
/// scroll them into view. The editor has no public "select range" call, so
/// this is a caret jump plus Shift+Right steps — exactly what a user would
/// do, and bounded by the (clamped) query length.
fn select_in_viewer(
    editor: &mut iced_code_editor::CodeEditor,
    line: usize,
    col: usize,
    chars: usize,
) -> Task<Message> {
    use iced_code_editor::{ArrowDirection, Message as EditorMessage};
    // A match inside a collapsed block would be selected but invisible.
    for _ in 0..MAX_UNFOLD_DEPTH {
        editor.unfold_at(line);
    }
    let mut task = editor.update(&EditorMessage::GotoPosition(line, col));
    for _ in 0..chars {
        // Each step returns the scroll for the caret's new spot; only the
        // last one matters.
        task = editor.update(&EditorMessage::ArrowKey(ArrowDirection::Right, true));
    }
    task.map(|m| Message::Response(ResponseMsg::ViewerEdited(m)))
}

/// Best-effort default filename for saving a binary response. Prefers the
/// server's `Content-Disposition` filename, then picks an extension from the
/// content type, so a PDF saves as `response.pdf` rather than `response.bin`.
fn suggested_file_name(resp: &HttpResponse) -> String {
    if let Some(disposition) = header(resp, "content-disposition")
        && let Some(name) = filename_from_disposition(disposition)
    {
        return name;
    }

    let content_type = header(resp, "content-type").unwrap_or_default();
    format!("response.{}", extension_for_content_type(content_type))
}

fn header<'a>(resp: &'a HttpResponse, name: &str) -> Option<&'a str> {
    resp.headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn filename_from_disposition(value: &str) -> Option<String> {
    let lower = value.to_ascii_lowercase();
    let start = lower.find("filename=")? + "filename=".len();
    let rest = value.get(start..)?.trim_start();
    let name = if let Some(quoted) = rest.strip_prefix('"') {
        quoted.split('"').next().unwrap_or(quoted)
    } else {
        rest.split(';').next().unwrap_or(rest).trim()
    };
    sanitize_file_name(name)
}

/// Keep just the final path component and drop control characters, so a
/// malicious header can't steer the save dialog out of the chosen folder.
fn sanitize_file_name(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = base.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

fn extension_for_content_type(content_type: &str) -> &'static str {
    let content_type = content_type.to_ascii_lowercase();
    if content_type.contains("pdf") {
        "pdf"
    } else if content_type.contains("zip") {
        "zip"
    } else if content_type.contains("png") {
        "png"
    } else if content_type.contains("jpeg") || content_type.contains("jpg") {
        "jpg"
    } else if content_type.contains("gif") {
        "gif"
    } else if content_type.contains("webp") {
        "webp"
    } else if content_type.contains("svg") {
        "svg"
    } else if content_type.contains("json") {
        "json"
    } else if content_type.contains("html") {
        "html"
    } else if content_type.contains("xml") {
        "xml"
    } else if content_type.contains("text") {
        "txt"
    } else {
        "bin"
    }
}

#[cfg(test)]
mod body_search_tests {
    use super::*;
    use crate::consts::VIEWER_PAGE_BYTES;
    use crate::test_support::TempDir;
    use iced_code_editor::Message as EditorMessage;

    /// A JSON-ish body of several viewer pages with "Needle" on page 1 and
    /// "needle" on the last page, plus a scratch app state showing it.
    fn paged_state() -> (AppState, TempDir, String) {
        let dir = TempDir::new("search");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        // ~1.5 pages per filler block, so the first needle lands past page 0.
        let line = "  {\"id\": 1, \"name\": \"filler\"},\n";
        let filler = line.repeat(VIEWER_PAGE_BYTES * 3 / 2 / line.len());
        let body = format!(
            "[\n{filler}  {{\"€\": \"Needle one\"}},\n{filler}{filler}  {{\"€\": \"needle two\"}}\n]"
        );
        let tab = state.tabs.active_tab_mut();
        tab.response = Some(HttpResponse::default());
        tab.set_viewer_content(body.clone(), "json");
        assert!(state.tabs.active_tab().viewer_page_count() >= 3);
        (state, dir, body)
    }

    fn send(state: &mut AppState, msg: ResponseMsg) {
        let _ = handle(state, msg);
    }

    /// Types `query` into the find bar, then pauses so it gets scanned.
    fn search_for(state: &mut AppState, query: &str) {
        send(state, ResponseMsg::SearchQueryChanged(query.into()));
        let tab = state.tabs.active_tab();
        if let Some(edit) = tab.viewer_search.unscanned {
            send(
                state,
                ResponseMsg::SearchSettled {
                    tab_id: tab.id.clone(),
                    edit,
                },
            );
        }
    }

    /// What the viewer has selected, read back from its page buffer: the
    /// caret ends at the match end after the Shift+Right selection.
    fn selected_word(tab: &RequestTabState, chars: usize) -> String {
        let (line, col) = tab.response_editor.cursor_position();
        let content = tab.response_editor.content();
        let text = content.split('\n').nth(line).unwrap_or("");
        text.chars().skip(col - chars).take(chars).collect()
    }

    #[test]
    fn ctrl_f_in_the_viewer_opens_the_whole_body_find_bar() {
        let (mut state, _dir, _) = paged_state();
        send(
            &mut state,
            ResponseMsg::ViewerEdited(EditorMessage::OpenSearch),
        );
        assert!(state.tabs.active_tab().viewer_search.open);

        // Escape in the viewer closes it again.
        send(
            &mut state,
            ResponseMsg::ViewerEdited(EditorMessage::CloseSearch),
        );
        assert!(!state.tabs.active_tab().viewer_search.open);
    }

    /// Issue #71: typing a query must find matches on pages other than the
    /// one shown, and stepping must switch pages and wrap around.
    #[test]
    fn matches_on_other_pages_are_found_and_navigated_with_wraparound() {
        let (mut state, _dir, body) = paged_state();
        send(&mut state, ResponseMsg::SearchOpen);
        search_for(&mut state, "NEEDLE");

        let tab = state.tabs.active_tab();
        assert_eq!(tab.viewer_search.matches.len(), 2, "both pages searched");
        let first_page =
            format::locate_in_pages(&body, &tab.viewer_page_starts, body.find("Needle").unwrap())
                .page;
        let last_page = tab.viewer_page_count() - 1;
        assert!(first_page > 0, "first match is not on the initial page");
        assert_eq!(
            tab.viewer_page, first_page,
            "typing jumps to the first match"
        );
        assert_eq!(tab.viewer_search.counter().as_deref(), Some("1 / 2"));
        assert_eq!(selected_word(tab, 6), "Needle");

        send(&mut state, ResponseMsg::SearchNext);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.viewer_page, last_page);
        assert_eq!(tab.viewer_search.counter().as_deref(), Some("2 / 2"));
        assert_eq!(selected_word(tab, 6), "needle");

        // F3 in the viewer steps the same whole-body search, wrapping.
        send(
            &mut state,
            ResponseMsg::ViewerEdited(EditorMessage::FindNext),
        );
        let tab = state.tabs.active_tab();
        assert_eq!(tab.viewer_page, first_page, "next wraps to the first match");
        assert_eq!(tab.viewer_search.counter().as_deref(), Some("1 / 2"));

        send(&mut state, ResponseMsg::SearchPrev);
        let tab = state.tabs.active_tab();
        assert_eq!(
            tab.viewer_page, last_page,
            "previous wraps to the last match"
        );
        assert_eq!(tab.viewer_search.counter().as_deref(), Some("2 / 2"));
    }

    #[test]
    fn case_toggle_and_no_results() {
        let (mut state, _dir, _) = paged_state();
        send(&mut state, ResponseMsg::SearchOpen);
        search_for(&mut state, "needle");
        send(&mut state, ResponseMsg::SearchToggleCase);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.viewer_search.matches.len(), 1, "only the lowercase one");
        assert_eq!(selected_word(tab, 6), "needle");

        search_for(&mut state, "absent");
        let tab = state.tabs.active_tab();
        assert_eq!(tab.viewer_search.counter().as_deref(), Some("No results"));
        send(&mut state, ResponseMsg::SearchNext); // must be a harmless no-op
    }

    /// A new response replaces the searched text: the old match index is
    /// dropped and the open bar's counter reflects the new body.
    #[test]
    fn new_viewer_content_resets_the_search() {
        let (mut state, _dir, _) = paged_state();
        send(&mut state, ResponseMsg::SearchOpen);
        search_for(&mut state, "needle");
        assert!(state.tabs.active_tab().viewer_search.current.is_some());

        let tab = state.tabs.active_tab_mut();
        tab.set_viewer_content(
            "{\"needle\": 1, \"other\": \"needle\", \"x\": \"NEEDLE\"}".to_owned(),
            "json",
        );
        assert_eq!(tab.viewer_search.current, None);
        assert_eq!(tab.viewer_search.counter().as_deref(), Some("3 results"));
        assert_eq!(tab.viewer_page, 0);
    }

    /// Search state is viewer chrome, not part of the saved session.
    #[test]
    fn search_messages_do_not_dirty_the_session() {
        for msg in [
            ResponseMsg::SearchOpen,
            ResponseMsg::SearchClose,
            ResponseMsg::SearchQueryChanged("x".into()),
            ResponseMsg::SearchSettled {
                tab_id: "t".into(),
                edit: 1,
            },
            ResponseMsg::SearchToggleCase,
            ResponseMsg::SearchNext,
            ResponseMsg::SearchPrev,
        ] {
            assert!(!super::super::marks_session_dirty(&Message::Response(msg)));
        }
    }

    /// Typing over a body too big to scan per keystroke only stores the
    /// query; the scan runs once, for the last edit, when typing settles —
    /// or at once when Enter asks for a match.
    #[test]
    fn a_large_body_is_scanned_once_typing_settles() {
        let (mut state, _dir, _) = paged_state();
        assert!(state.tabs.active_tab().viewer_full.len() > format::SEARCH_AS_YOU_TYPE_BYTES);
        send(&mut state, ResponseMsg::SearchOpen);
        send(&mut state, ResponseMsg::SearchQueryChanged("n".into()));
        let first = state
            .tabs
            .active_tab()
            .viewer_search
            .unscanned
            .expect("deferred");
        send(&mut state, ResponseMsg::SearchQueryChanged("needle".into()));
        let tab_id = state.tabs.active_tab().id.clone();

        let search = &state.tabs.active_tab().viewer_search;
        assert_eq!(search.query, "needle", "the field shows what was typed");
        assert!(search.matches.is_empty(), "nothing scanned yet");
        assert_eq!(search.counter(), None, "no stale count while typing");

        send(
            &mut state,
            ResponseMsg::SearchSettled {
                tab_id: tab_id.clone(),
                edit: first,
            },
        );
        assert!(
            state.tabs.active_tab().viewer_search.matches.is_empty(),
            "a superseded edit is not scanned"
        );

        send(&mut state, ResponseMsg::SearchNext);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.viewer_search.matches.len(), 2);
        assert_eq!(
            tab.viewer_search.counter().as_deref(),
            Some("1 / 2"),
            "Enter lands on the first match"
        );
        assert_eq!(selected_word(tab, 6), "Needle");

        assert_eq!(state.tabs.active_tab().viewer_search.unscanned, None);
        send(
            &mut state,
            ResponseMsg::SearchSettled {
                tab_id,
                edit: first + 1,
            },
        );
        assert_eq!(
            state.tabs.active_tab().viewer_search.counter().as_deref(),
            Some("1 / 2"),
            "a late settle changes nothing"
        );
    }

    #[test]
    fn a_small_body_is_searched_as_you_type() {
        let (mut state, _dir, _) = paged_state();
        state
            .tabs
            .active_tab_mut()
            .set_viewer_content("{\"needle\": 1}".to_owned(), "json");
        send(&mut state, ResponseMsg::SearchOpen);
        send(&mut state, ResponseMsg::SearchQueryChanged("needle".into()));
        let search = &state.tabs.active_tab().viewer_search;
        assert_eq!(search.unscanned, None);
        assert_eq!(search.counter().as_deref(), Some("1 / 1"));
    }

    /// Ctrl+F reaches the app only when no editor took it; without a
    /// response there is nothing to search.
    #[test]
    fn search_opens_only_over_a_response() {
        let (mut state, _dir, _) = paged_state();
        state.tabs.active_tab_mut().response = None;
        send(&mut state, ResponseMsg::SearchOpen);
        assert!(!state.tabs.active_tab().viewer_search.open);

        state.tabs.active_tab_mut().response = Some(HttpResponse::default());
        state.tabs.active_tab_mut().active_response_tab = ResponseTab::Headers;
        send(&mut state, ResponseMsg::SearchOpen);
        let tab = state.tabs.active_tab();
        assert!(tab.viewer_search.open);
        assert_eq!(tab.active_response_tab, ResponseTab::Body);
    }

    /// Alt+↑/↓, Shift+Alt+↑/↓ and Ctrl+/ edit lines in a code editor; the
    /// viewer shows the response, and Copy body copies what it shows.
    #[test]
    fn line_shortcuts_leave_the_response_as_received() {
        let (mut state, _dir, _) = paged_state();
        state
            .tabs
            .active_tab_mut()
            .set_viewer_content("{\n  \"a\": 1,\n  \"b\": 2\n}".to_owned(), "json");
        let shown = state.tabs.active_tab().response_editor.content();
        for msg in [
            EditorMessage::MoveLineDown,
            EditorMessage::MoveLineUp,
            EditorMessage::DuplicateLineDown,
            EditorMessage::DuplicateLineUp,
            EditorMessage::ToggleComment,
        ] {
            send(
                &mut state,
                ResponseMsg::ViewerEdited(EditorMessage::ArrowKey(
                    iced_code_editor::ArrowDirection::Down,
                    false,
                )),
            );
            send(&mut state, ResponseMsg::ViewerEdited(msg.clone()));
            assert_eq!(
                state.tabs.active_tab().response_editor.content(),
                shown,
                "{msg:?}"
            );
        }
    }
}

#[cfg(test)]
mod console_tests {
    use iced::widget::text_editor::{Action, Edit};
    use rustman_core::script::{ScriptLog, ScriptSource};

    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn the_console_selects_but_never_edits_and_clear_empties_it() {
        let dir = TempDir::new("console");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let logs = vec![ScriptLog {
            source: ScriptSource::Test,
            text: "hi".into(),
        }];
        state.tabs.active_tab_mut().set_script_logs(logs.clone());

        for action in [
            Action::SelectAll,
            Action::Edit(Edit::Insert('x')),
            Action::Edit(Edit::Delete),
        ] {
            let _ = handle(&mut state, ResponseMsg::ConsoleEdited(action));
        }
        let tab = state.tabs.active_tab();
        assert_eq!(tab.console_editor.text(), "[test] hi");
        assert_eq!(
            tab.console_editor.selection().as_deref(),
            Some("[test] hi"),
            "Ctrl+A still selects"
        );
        assert_eq!(tab.script_logs, logs);

        let _ = handle(&mut state, ResponseMsg::ClearConsole);
        let tab = state.tabs.active_tab();
        assert!(tab.script_logs.is_empty());
        assert_eq!(tab.console_editor.text(), "");
    }
}

#[cfg(test)]
mod sse_copy_tests {
    use rustman_http::{SseEvent, SseUpdate};

    use super::*;
    use crate::state::sse::View;
    use crate::test_support::TempDir;

    /// What `task` puts on the clipboard.
    fn copied(task: Task<Message>) -> Option<String> {
        use futures_util::StreamExt;
        use iced_runtime::{Action, clipboard::Action as Clipboard};
        let stream = iced_runtime::task::into_stream(task)?;
        let written: Vec<String> = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(
                stream
                    .filter_map(|action| async move {
                        match action {
                            Action::Clipboard(Clipboard::Write { contents, .. }) => Some(contents),
                            _ => None,
                        }
                    })
                    .collect(),
            );
        written.into_iter().next()
    }

    #[test]
    fn copy_sse_copies_the_selected_view() {
        let dir = TempDir::new("sse-copy");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab = state.tabs.active_tab_mut();
        tab.sse.update(SseUpdate::Connected {
            status: 200,
            content_type: "text/event-stream".into(),
            headers: vec![("content-type".into(), "text/event-stream".into())],
        });
        tab.sse.update(SseUpdate::Event(SseEvent {
            event: Some("delta".into()),
            data: "hello".into(),
            id: Some("1".into()),
            retry: None,
            comments: Vec::new(),
            raw: "event: delta\nid: 1\ndata: hello\n\n".into(),
            received_at_ms: 0,
            truncated: false,
        }));

        for (view, expected) in [
            (View::Headers, "content-type: text/event-stream"),
            (View::Events, "event: delta\nid: 1\ndata: hello\n\n"),
            (View::Raw, "event: delta\nid: 1\ndata: hello\n\n"),
        ] {
            state.tabs.active_tab_mut().sse_view = view;
            let task = handle(&mut state, ResponseMsg::CopySse);
            assert_eq!(copied(task).as_deref(), Some(expected), "{view:?}");
            assert_eq!(state.status_message.as_deref(), Some("Copied!"));
        }
    }
}

#[cfg(test)]
mod response_text_tests {
    use iced::widget::text_editor::{Action, Edit};

    use super::*;
    use crate::domain::response::{HttpResponse, Performance};
    use crate::message::ResponsePage;
    use crate::test_support::TempDir;

    fn copied(task: Task<Message>) -> Option<String> {
        use futures_util::StreamExt;
        use iced_runtime::{Action, clipboard::Action as Clipboard};
        let stream = iced_runtime::task::into_stream(task)?;
        let written: Vec<String> = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(
                stream
                    .filter_map(|action| async move {
                        match action {
                            Action::Clipboard(Clipboard::Write { contents, .. }) => Some(contents),
                            _ => None,
                        }
                    })
                    .collect(),
            );
        written.into_iter().next()
    }

    #[test]
    fn response_pages_select_but_never_edit_and_copy_their_report() {
        let dir = TempDir::new("response-text");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab = state.tabs.active_tab_mut();
        tab.set_response(
            HttpResponse {
                status: 200,
                status_text: "OK".into(),
                headers: [("X-Test".to_owned(), "1".to_owned())]
                    .into_iter()
                    .collect(),
                body_size: 2,
                duration_ms: 12,
                performance: Some(Performance {
                    request_id: "rustman-id-test".into(),
                    started_unix_ms: 1_700_000_000_000,
                    protocol: "HTTP/1.1".into(),
                    prepare_us: 10,
                    response_us: 11_000,
                    download_us: 900,
                    total_us: 12_000,
                    request_headers_bytes: 40,
                    request_body_bytes: Some(0),
                    response_headers_bytes: 30,
                }),
                ..Default::default()
            },
            1_000,
        );
        crate::ui::response::report::sync_active(&mut state);

        for page in [ResponsePage::Headers, ResponsePage::Performance] {
            let before = match page {
                ResponsePage::Headers => state
                    .tabs
                    .active_tab()
                    .response_texts
                    .headers
                    .source()
                    .to_owned(),
                ResponsePage::Performance => state
                    .tabs
                    .active_tab()
                    .response_texts
                    .performance
                    .source()
                    .to_owned(),
                _ => unreachable!(),
            };
            let _ = handle(
                &mut state,
                ResponseMsg::PageEdited(page, Action::Edit(Edit::Insert('x'))),
            );
            let _ = handle(&mut state, ResponseMsg::PageEdited(page, Action::SelectAll));
            let tab = state.tabs.active_tab();
            let text = match page {
                ResponsePage::Headers => &tab.response_texts.headers,
                ResponsePage::Performance => &tab.response_texts.performance,
                _ => unreachable!(),
            };
            assert_eq!(text.source(), before, "{page:?}");
            assert_eq!(
                text.content().text(),
                before,
                "edits must not change the report"
            );
            assert_eq!(text.content().selection().as_deref(), Some(before.as_str()));
        }

        state.tabs.active_tab_mut().active_response_tab = ResponseTab::Headers;
        let task = handle(&mut state, ResponseMsg::CopyPage);
        assert_eq!(copied(task).as_deref(), Some("X-Test: 1\n"));
        assert_eq!(state.status_message.as_deref(), Some("Copied!"));

        state.tabs.active_tab_mut().active_response_tab = ResponseTab::Performance;
        let task = handle(&mut state, ResponseMsg::CopyPage);
        let copied = copied(task).expect("performance report copied");
        assert!(copied.contains("rustman-id-test"));
        assert!(copied.contains("HTTP/1.1"));
    }
}

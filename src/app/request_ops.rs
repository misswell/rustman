use iced::Task;
use rustman_core::store::{Change, WorkspaceStore};
use rustman_service::{Origin, SendOutcome, SendRequestOptions};

use crate::{
    domain::collection::SavedRequest,
    domain::request::BodyType,
    domain::response::HttpResponse,
    jobs::JobKind,
    message::{AppMsg, FormatTarget, Message},
    services::format,
    services::http::HttpResult,
    state::tabs::RequestTabState,
};

use super::AppState;

pub(crate) fn format_body(
    tab: &mut RequestTabState,
    text: String,
    target: FormatTarget,
) -> Task<Message> {
    let use_tabs = tab.body_indent_tabs;
    let body_type = tab.body_type.clone();
    let tab_id = tab.id.clone();
    let (generation, cancel) = tab.jobs.start(JobKind::Format);
    Task::perform(
        async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => AppMsg::Noop,
                out = tokio::task::spawn_blocking(move || {
                    let formatted = match body_type {
                        BodyType::Json => format::pretty_json(&text, use_tabs),
                        BodyType::Xml => format::pretty_xml(&text, use_tabs),
                        _ => None,
                    };
                    formatted.filter(|pretty| *pretty != text)
                }) => {
                    match out {
                        Ok(Some(text)) => AppMsg::Formatted { generation, tab_id, target, text },
                        _ => AppMsg::Noop,
                    }
                }
            }
        },
        Message::App,
    )
}

/// Ends the active tab's send before anything went out, with `error` as its
/// outcome. A send still out from before is dropped: its late response
/// would otherwise land over this one.
fn fail_before_sending(state: &mut AppState, error: String) {
    let tab = state.tabs.active_tab_mut();
    tab.jobs.cancel(JobKind::Request);
    tab.is_loading = false;
    tab.response = Some(crate::domain::response::HttpResponse {
        error: Some(error),
        ..Default::default()
    });
}

/// Sends the active tab through the same application service as the CLI and
/// MCP. The tab's generation token still decides whether the result lands.
pub(crate) fn send_request(state: &mut AppState) -> Task<Message> {
    let Some(service) = state.service.clone() else {
        fail_before_sending(
            state,
            "The shared workspace service isn't available.".to_owned(),
        );
        return Task::none();
    };
    super::ipc::sync_service_settings(state);
    let active = state.tabs.active_tab();
    let mut request = SavedRequest::from(active.to_request());
    if let Some((collection_id, _)) = &active.saved_as {
        request.collection_id.clone_from(collection_id);
    }
    let environment = state.active_env().cloned();
    let timeout = state.request_timeout();

    let tab = state.tabs.active_tab_mut();
    tab.is_loading = true;
    tab.response = None;
    tab.test_results.clear();
    tab.script_error = None;
    tab.set_script_logs(Vec::new());
    let (generation, cancel) = tab.jobs.start(JobKind::Request);

    let tab_id = tab.id.clone();
    Task::perform(
        async move {
            let service_cancel = cancel.clone();
            tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                outcome = service.send_draft(
                    request,
                    environment,
                    SendRequestOptions {
                        timeout: Some(timeout),
                        record_history: true,
                        ..SendRequestOptions::default()
                    },
                    service_cancel,
                    Origin::Gui,
                ) => {
                    Some(match outcome {
                        Ok(outcome) => HttpResult { tab_id, outcome },
                        Err(rustman_service::ServiceError::Cancelled) => return None,
                        Err(error) => send_error_result(tab_id, error.to_string()),
                    })
                }
            }
        },
        move |outcome| match outcome {
            Some(result) => Message::App(AppMsg::HttpResponse {
                generation,
                result: Box::new(result),
            }),
            None => Message::App(AppMsg::Noop),
        },
    )
}

fn send_error_result(tab_id: String, error: String) -> HttpResult {
    HttpResult {
        tab_id,
        outcome: SendOutcome {
            request_id: String::new(),
            url: String::new(),
            request: SavedRequest::new_in(String::new(), String::new()),
            environment: None,
            response: HttpResponse {
                error: Some(error),
                ..HttpResponse::default()
            },
            tests: Vec::new(),
            logs: Vec::new(),
            script_error: None,
            variable_issues: Vec::new(),
            history: None,
            history_id: None,
        },
    }
}

/// Where a saved request lives.
pub(crate) struct Placement {
    pub collection_id: String,
    pub group_id: Option<String>,
    pub sort_order: i64,
}

impl Placement {
    /// After the last request directly in `group_id`, or in the collection's
    /// root without one.
    pub(crate) fn last_in(
        state: &AppState,
        collection_id: String,
        group_id: Option<String>,
    ) -> Self {
        let parent = group_id.as_deref().unwrap_or(&collection_id);
        let sort_order = state.requests.get(&collection_id).map_or(0, |reqs| {
            crate::app::tree::next_request_order(reqs, parent, group_id.is_none())
        });
        Self {
            collection_id,
            group_id,
            sort_order,
        }
    }
}

/// The request tab `tab_id` is saved as and where it lives, while that
/// place still exists. A request missing from a live collection goes back
/// to its root.
pub(crate) fn current_placement(state: &AppState, tab_id: &str) -> Option<(String, Placement)> {
    let (collection_id, request_id) = state
        .tabs
        .tabs
        .iter()
        .find(|t| t.id == tab_id)?
        .saved_as
        .clone()?;
    if !state.collections.iter().any(|c| c.id == collection_id) {
        return None;
    }
    let existing = state
        .requests
        .get(&collection_id)
        .and_then(|reqs| reqs.iter().find(|r| r.id == request_id));
    let placement = match existing {
        Some(r)
            if r.group_id
                .as_ref()
                .is_some_and(|g| !state.groups.iter().any(|x| &x.id == g)) =>
        {
            return None;
        }
        Some(r) => Placement {
            collection_id,
            group_id: r.group_id.clone(),
            sort_order: r.sort_order,
        },
        None => Placement::last_in(state, collection_id, None),
    };
    Some((request_id, placement))
}

/// Writes tab `tab_id` as request `request_id` at `placement`, binds the
/// tab to it and reveals it in the tree.
pub(crate) fn save_request(
    state: &mut AppState,
    tab_id: &str,
    request_id: String,
    placement: Placement,
) -> Task<Message> {
    let Some(tab) = state.tabs.get_mut(tab_id) else {
        return Task::none();
    };
    let mut model = tab.to_request();
    model.id = request_id.clone().into();
    model.collection_id = placement.collection_id.clone().into();
    model.group_id = placement.group_id.clone().map(Into::into);
    model.sort_order = placement.sort_order;
    let req = SavedRequest::from(model);
    tab.saved_as = Some((placement.collection_id.clone(), request_id.clone()));
    tab.last_edit = None;
    // Saved once the write is queued; one that fails marks the tab unsaved
    // again (`AppMsg::RequestSaveFailed`).
    match &state.store {
        Some(store) if store.writable() => {
            tab.modified = false;
            state.status_message = Some("Saved!".to_owned());
            let (tab_id, request) = (tab_id.to_owned(), Box::new(req.clone()));
            store.write_with(
                move |store| store.apply(&[Change::PutRequest(request)]),
                move |error| Message::App(AppMsg::RequestSaveFailed { tab_id, error }),
            );
        }
        Some(_) => {
            state.status_message =
                Some("Couldn't save the request: this window is read-only".to_owned())
        }
        None => {
            state.status_message =
                Some("Couldn't save the request: the database isn't open".to_owned())
        }
    }
    let bucket = state
        .requests
        .entry(placement.collection_id.clone())
        .or_default();
    match bucket.iter_mut().find(|r| r.id == request_id) {
        Some(existing) => *existing = req,
        None => bucket.push(req),
    }
    reveal(state, &placement);
    Task::none()
}

fn reveal(state: &mut AppState, placement: &Placement) {
    let Some(mut current) = placement.group_id.clone() else {
        state
            .sidebar
            .expanded
            .insert(placement.collection_id.clone());
        return;
    };
    for _ in 0..=state.groups.len() {
        state.sidebar.expanded.insert(current.clone());
        let Some(g) = state.groups.iter().find(|g| g.id == current) else {
            break;
        };
        if g.parent_is_collection {
            state.sidebar.expanded.insert(g.parent_id.clone());
            break;
        }
        current = g.parent_id.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::environment::AppEnvironment;
    use crate::domain::request::{BodyType, HttpMethod, KeyValue};
    use crate::state::tabs::make_code_editor;
    use crate::test_support::{TempDir, serve_once};

    #[test]
    fn scripts_shape_the_request_that_is_sent_and_test_what_was_sent() {
        let dir = TempDir::new("send-with-scripts");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.environments = vec![AppEnvironment {
            id: "env".into(),
            name: "env".into(),
            variables: [("token".to_owned(), "old".to_owned())].into(),
            secret_keys: Default::default(),
            is_active: true,
        }];
        let (url, server) =
            serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
        let tab = state.tabs.active_tab_mut();
        tab.url = url;
        tab.method = HttpMethod::Post;
        tab.body_type = BodyType::Text;
        tab.reset_body_editor("typed");
        tab.headers = vec![KeyValue {
            id: "h".into(),
            key: "X-Token".into(),
            value: "{{token}}".into(),
            enabled: true,
        }];
        tab.pre_request_editor =
            make_code_editor("set_env(\"token\", \"new\")\nset_body(\"sent\")", "txt");
        tab.test_editor =
            make_code_editor("test(\"saw the sent body\", body() == \"sent\")", "txt");

        let task = send_request(&mut state);
        crate::app::settle(&mut state, task);

        let tab = state.tabs.active_tab();
        assert_eq!(tab.response.as_ref().and_then(|r| r.error.clone()), None);
        let wire = server.join().unwrap();
        assert!(
            wire.to_ascii_lowercase().contains("x-token: new"),
            "set_env then {{{{token}}}}: {wire}"
        );
        assert!(
            wire.ends_with("\r\n\r\nsent"),
            "set_body is what goes out: {wire}"
        );
        assert_eq!(tab.script_error, None);
        let results: Vec<_> = tab
            .test_results
            .iter()
            .map(|t| (t.name.as_str(), t.passed))
            .collect();
        assert_eq!(
            results,
            [("saw the sent body", true)],
            "body() in a test is the body sent"
        );
    }

    #[test]
    fn a_failed_pre_request_script_shows_this_sends_logs_not_the_last_ones() {
        use rustman_core::script::{ScriptLog, ScriptSource};
        let dir = TempDir::new("send-script-fails");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.global_pre_request_editor =
            iced::widget::text_editor::Content::with_text("print(\"this send\")");
        let tab = state.tabs.active_tab_mut();
        tab.url = "http://127.0.0.1:9".into();
        tab.pre_request_editor = make_code_editor("set_env(", "txt");
        tab.set_script_logs(vec![ScriptLog {
            source: ScriptSource::Test,
            text: "last send".into(),
        }]);
        tab.test_results = vec![crate::state::tabs::TestResult {
            name: "old".into(),
            passed: true,
        }];

        let task = send_request(&mut state);
        crate::app::settle(&mut state, task);

        let tab = state.tabs.active_tab();
        assert_eq!(
            tab.script_logs,
            [ScriptLog {
                source: ScriptSource::GlobalPreRequest,
                text: "this send".into()
            }]
        );
        assert_eq!(tab.console_editor.text(), "[global pre] this send");
        assert!(tab.test_results.is_empty());
        assert!(
            tab.script_error
                .as_deref()
                .is_some_and(|e| e.starts_with("Pre-request script error"))
        );
    }

    #[test]
    fn revealing_a_request_in_a_folder_cycle_ends() {
        use crate::domain::group::Group;
        let dir = TempDir::new("reveal-cycle");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let group = |id: &str, parent: &str| Group {
            id: id.into(),
            parent_id: parent.into(),
            parent_is_collection: false,
            name: id.into(),
            sort_order: 0,
            postman: None,
        };
        state.groups = vec![group("a", "b"), group("b", "a")];
        let placement = Placement {
            collection_id: "c".into(),
            group_id: Some("a".into()),
            sort_order: 0,
        };

        reveal(&mut state, &placement);

        assert!(state.sidebar.expanded.contains("a") && state.sidebar.expanded.contains("b"));
    }
}

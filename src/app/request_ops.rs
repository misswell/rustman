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
    state::tabs::{GraphqlEnvironmentIdentity, GraphqlSchemaIdentity, RequestTabState},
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
fn fail_before_sending(state: &mut AppState, tab_id: &str, error: String) {
    let timeout_ms = u64::try_from(state.request_timeout().as_millis()).unwrap_or(u64::MAX);
    let Some(tab) = state.tabs.get_mut(tab_id) else {
        return;
    };
    tab.jobs.cancel(JobKind::Request);
    tab.response_texts.request.set("");
    tab.is_loading = false;
    tab.upload_progress = None;
    tab.set_response(
        crate::domain::response::HttpResponse {
            error: Some(error),
            ..Default::default()
        },
        timeout_ms,
    );
}

/// Sends the active tab through the same application service as the CLI and
/// MCP. The tab's generation token still decides whether the result lands.
pub(crate) fn send_request(state: &mut AppState) -> Task<Message> {
    let tab_id = state.tabs.active_tab().id.clone();
    start_request(state, tab_id, None)
}

fn key_value_identity(rows: &[crate::domain::request::KeyValue]) -> Vec<(String, String, bool)> {
    rows.iter()
        .map(|row| (row.key.clone(), row.value.clone(), row.enabled))
        .collect()
}

fn serialize_postman<T: serde::Serialize>(metadata: Option<&T>) -> Option<String> {
    metadata.and_then(|metadata| serde_json::to_string(metadata).ok())
}

/// The exact context a GraphQL schema was fetched for. `RequestTabState` does
/// not carry its folder id, so recover it from the saved request that the
/// service will use for inherited collection/folder auth.
pub(crate) fn graphql_schema_identity(
    state: &AppState,
    tab: &RequestTabState,
) -> GraphqlSchemaIdentity {
    let collection_id = tab.saved_as.as_ref().map(|(id, _)| id.clone());
    let saved_request = tab
        .saved_as
        .as_ref()
        .and_then(|(collection_id, request_id)| {
            state
                .requests
                .get(collection_id)?
                .iter()
                .find(|request| &request.id == request_id)
        });
    let group_id = saved_request.and_then(|request| request.group_id.clone());
    let collection = collection_id.as_deref().and_then(|id| {
        state
            .collections
            .iter()
            .find(|collection| collection.id == id)
    });
    let collection_postman =
        collection.and_then(|collection| serialize_postman(collection.postman.as_deref()));
    let folder_postman = match (collection_id.as_deref(), group_id.as_deref()) {
        (Some(collection_id), Some(group_id)) => rustman_core::domain::group::Group::ancestors(
            &state.groups,
            Some(group_id),
            collection_id,
        )
        .unwrap_or_default()
        .into_iter()
        .map(|group| {
            (
                group.id.clone(),
                group.parent_id.clone(),
                group.parent_is_collection,
                serialize_postman(group.postman.as_deref()),
            )
        })
        .collect(),
        _ => Vec::new(),
    };
    let environment = state.active_env().map(|environment| {
        let mut variables = environment
            .variables
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<Vec<_>>();
        variables.sort_unstable_by(|left, right| left.0.cmp(&right.0));
        GraphqlEnvironmentIdentity {
            id: environment.id.clone(),
            variables,
            secret_keys: environment.secret_keys.iter().cloned().collect(),
        }
    });
    GraphqlSchemaIdentity {
        method: tab.method.clone(),
        url: tab.url.clone(),
        params: key_value_identity(&tab.params),
        headers: key_value_identity(&tab.headers),
        auth: tab.auth_settings(),
        timeout_ms: tab.timeout_ms,
        follow_redirects: tab.follow_redirects,
        collection_id,
        group_id,
        collection_postman,
        folder_postman,
        environment,
        global_variables: state.global_variables_editor.text(),
    }
}

fn graphql_identity_is_stale(tab: &RequestTabState, current: &GraphqlSchemaIdentity) -> bool {
    (tab.graphql_schema.is_some() && tab.graphql_schema_identity.is_none())
        || tab
            .graphql_schema_identity
            .as_ref()
            .is_some_and(|identity| identity != current)
        || tab
            .graphql_schema_request_identity
            .as_ref()
            .is_some_and(|identity| identity != current)
        || (tab.graphql_schema_loading && tab.graphql_schema_request_identity.is_none())
}

/// Environment, collection and folder edits arrive outside `RequestMsg`.
/// Compare their live identity whenever the app handles a later update, and
/// cancel any schema result from the old context.
pub(crate) fn invalidate_stale_graphql_context(state: &mut AppState, tab_id: &str) {
    let stale = state.tabs.get(tab_id).is_some_and(|tab| {
        let current = graphql_schema_identity(state, tab);
        graphql_identity_is_stale(tab, &current)
    });
    if stale && let Some(tab) = state.tabs.get_mut(tab_id) {
        tab.invalidate_graphql_context();
    }
}

pub(crate) fn invalidate_stale_graphql_schemas(state: &mut AppState) {
    let stale_ids = state
        .tabs
        .tabs
        .iter()
        .filter_map(|tab| {
            if tab.graphql_schema.is_none()
                && !tab.graphql_schema_loading
                && tab.graphql_schema_identity.is_none()
                && tab.graphql_schema_request_identity.is_none()
            {
                return None;
            }
            let current = graphql_schema_identity(state, tab);
            graphql_identity_is_stale(tab, &current).then(|| tab.id.clone())
        })
        .collect::<Vec<_>>();
    for tab_id in stale_ids {
        if let Some(tab) = state.tabs.get_mut(&tab_id) {
            tab.invalidate_graphql_context();
        }
    }
}

pub(crate) fn fetch_graphql_schema(state: &mut AppState) -> Task<Message> {
    let tab_id = state.tabs.active_tab().id.clone();
    invalidate_stale_graphql_context(state, &tab_id);
    let Some(service) = state.service.clone() else {
        let tab = state.tabs.active_tab_mut();
        tab.jobs.cancel(JobKind::Graphql);
        tab.graphql_schema_request_identity = None;
        tab.graphql_schema_loading = false;
        tab.graphql_schema_error = Some("The shared workspace service isn't available.".into());
        return Task::none();
    };
    super::ipc::sync_service_settings(state);
    let environment = state.active_env().cloned();
    let identity = {
        let tab = state.tabs.active_tab();
        graphql_schema_identity(state, tab)
    };
    let tab = state.tabs.active_tab_mut();
    let mut request = SavedRequest::from(tab.to_request());
    if let Some((collection_id, _)) = &tab.saved_as {
        request.collection_id.clone_from(collection_id);
        request.group_id = state
            .requests
            .get(collection_id)
            .and_then(|requests| {
                requests
                    .iter()
                    .find(|saved| Some(&saved.id) == tab.saved_as.as_ref().map(|(_, id)| id))
            })
            .and_then(|saved| saved.group_id.clone());
    }
    tab.graphql_schema_loading = true;
    tab.graphql_schema_error = None;
    tab.graphql_schema_request_identity = Some(identity.clone());
    let (generation, cancel) = tab.jobs.start(JobKind::Graphql);
    Task::perform(
        async move {
            tokio::select! {
                biased;
                () = cancel.cancelled() => None,
                result = service.introspect_graphql_draft(
                    request,
                    environment,
                    SendRequestOptions {
                        timeout: None,
                        ..SendRequestOptions::default()
                    },
                    cancel.clone(),
                    Origin::Gui,
                ) => Some(result.map_err(|error| error.to_string())),
            }
        },
        move |result| match result {
            Some(result) => Message::App(AppMsg::GraphQLSchemaLoaded {
                tab_id,
                generation,
                identity: Box::new(identity),
                result,
            }),
            None => Message::App(AppMsg::Noop),
        },
    )
}

pub(crate) fn send_and_save(state: &mut AppState) -> Task<Message> {
    let tab = state.tabs.active_tab_mut();
    let tab_id = tab.id.clone();
    let (generation, cancel) = tab.jobs.start(JobKind::Request);
    Task::perform(
        async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                file = rfd::AsyncFileDialog::new().set_title("Save response").save_file() => {
                    Some(file.map(|file| file.path().to_path_buf()))
                }
            }
        },
        move |result| match result {
            Some(path) => Message::App(AppMsg::DownloadDestination {
                tab_id,
                generation,
                path,
            }),
            None => Message::App(AppMsg::Noop),
        },
    )
}

pub(crate) fn start_chosen_download(
    state: &mut AppState,
    tab_id: String,
    generation: u64,
    path: Option<std::path::PathBuf>,
) -> Task<Message> {
    let Some(tab) = state.tabs.get(&tab_id) else {
        return Task::none();
    };
    if !tab.jobs.is_current(JobKind::Request, generation) {
        return Task::none();
    }
    let Some(path) = path else {
        return Task::none();
    };
    let env = state.environments.iter().find(|env| env.is_active);
    let url = rustman_core::template::resolve_url(&tab.url, env);
    let sent = crate::state::response_view::Sent::new(&tab.method, &url, std::time::Instant::now());
    if let Some(tab) = state.tabs.get_mut(&tab_id) {
        tab.sent = Some(sent);
    }
    start_request(state, tab_id, Some(path))
}

fn start_request(
    state: &mut AppState,
    tab_id: String,
    download: Option<std::path::PathBuf>,
) -> Task<Message> {
    let Some(service) = state.service.clone() else {
        fail_before_sending(
            state,
            &tab_id,
            "The shared workspace service isn't available.".to_owned(),
        );
        return Task::none();
    };
    super::ipc::sync_service_settings(state);
    let Some(active) = state.tabs.get(&tab_id) else {
        return Task::none();
    };
    let checks = state
        .chrome
        .designs
        .get(crate::state::workbench::key(active))
        .filter(|d| d.check_on_send || d.checks.iter().any(|c| c.enabled))
        .cloned();
    let english = state.language.is_english();
    let mut request = SavedRequest::from(active.to_request());
    if let Some((collection_id, _)) = &active.saved_as {
        request.collection_id.clone_from(collection_id);
    }
    let environment = state.active_env().cloned();
    let Some(tab) = state.tabs.get_mut(&tab_id) else {
        return Task::none();
    };
    tab.is_loading = true;
    tab.download_progress = None;
    tab.upload_progress = None;
    tab.download_saved = None;
    tab.sse.begin();
    tab.response = None;
    tab.response_texts.request.set("");
    tab.test_results.clear();
    tab.script_error = None;
    tab.graphql_diagnostics.clear();
    tab.set_script_logs(Vec::new());
    let (generation, cancel) = tab.jobs.start(JobKind::Request);

    let tab_id = tab.id.clone();
    let binary = (request.body_type == BodyType::Binary)
        .then(|| tab.uploads.binary.clone())
        .flatten();
    let fields: Vec<_> = request
        .form_data_fields
        .iter()
        .filter(|f| {
            request.body_type == BodyType::FormData
                && f.enabled
                && f.field_type == crate::domain::request::FormFieldType::File
                && f.file_data.is_none()
        })
        .filter_map(|f| {
            tab.uploads
                .fields
                .get(&f.id)
                .map(|path| (f.id.clone(), path.clone()))
        })
        .collect();
    let uploading = binary.is_some() || !fields.is_empty();
    if download.is_some() || uploading {
        use futures_util::SinkExt as _;
        return Task::stream(iced::stream::channel(
            8,
            move |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
                let (tx, mut rx) = tokio::sync::mpsc::channel(8);
                // Retain the latest byte count without queuing a GUI event for every chunk.
                let (upload_tx, mut upload_rx) = tokio::sync::watch::channel(None);
                let (sse_tx, mut sse_rx) = tokio::sync::mpsc::unbounded_channel();
                let sse = rustman_http::SseOptions::new(move |update| {
                    let _ = sse_tx.send(update);
                });
                let upload = uploading.then(|| {
                    let mut upload = rustman_http::RequestUpload::new(move |progress| {
                        upload_tx.send_replace(Some(progress));
                    });
                    if let Some(path) = binary {
                        upload = upload.binary(path);
                    }
                    for (id, path) in fields {
                        upload = upload.field(id, path);
                    }
                    upload
                });
                let options = SendRequestOptions {
                    timeout: None,
                    record_history: true,
                    upload,
                    sse: Some(sse),
                    download: download.clone().map(|path| {
                        rustman_http::ResponseDownload::new(path, move |progress| {
                            let _ = tx.try_send((progress.received, progress.total));
                        })
                    }),
                    ..SendRequestOptions::default()
                };
                let service_cancel = cancel.clone();
                let send =
                    service.send_draft(request, environment, options, service_cancel, Origin::Gui);
                tokio::pin!(send);
                loop {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return,
                        Some(update) = sse_rx.recv() => {
                            let _ = output.send(Message::App(AppMsg::SseUpdate {
                                tab_id: tab_id.clone(),
                                generation,
                                update,
                            })).await;
                        }
                        result = &mut send => {
                            let result = match result {
                                Ok(outcome) => {
                                    if let Some(path) = download && outcome.response.error.is_none() {
                                        let _ = output.send(Message::App(AppMsg::DownloadSaved { tab_id: tab_id.clone(), generation, path })).await;
                                    }
                                    HttpResult { tab_id, outcome:crate::services::contract::checked(outcome,checks,english).await }
                                }
                                Err(rustman_service::ServiceError::Cancelled) => return,
                                Err(error) => send_error_result(tab_id, error.to_string()),
                            };
                            let _ = output.send(Message::App(AppMsg::HttpResponse { generation, result: Box::new(result) })).await;
                            return;
                        }
                        Ok(()) = upload_rx.changed() => {
                            let latest = *upload_rx.borrow_and_update();
                            if let Some(progress) = latest {
                                let _ = output.send(Message::App(AppMsg::UploadProgress {
                                    tab_id: tab_id.clone(), generation, progress,
                                })).await;
                            }
                        }
                        Some((received, total)) = rx.recv() => {
                            let _ = output.send(Message::App(AppMsg::DownloadProgress { tab_id: tab_id.clone(), generation, received, total })).await;
                        }
                    }
                }
            },
        ));
    }
    use futures_util::SinkExt as _;
    Task::stream(iced::stream::channel(
        16,
        move |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
            let (sse_tx, mut sse_rx) = tokio::sync::mpsc::unbounded_channel();
            let sse = rustman_http::SseOptions::new(move |update| {
                let _ = sse_tx.send(update);
            });
            let service_cancel = cancel.clone();
            let send = service.send_draft(
                request,
                environment,
                SendRequestOptions {
                    timeout: None,
                    record_history: true,
                    sse: Some(sse),
                    ..SendRequestOptions::default()
                },
                service_cancel,
                Origin::Gui,
            );
            tokio::pin!(send);
            loop {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    Some(update) = sse_rx.recv() => {
                        let _ = output.send(Message::App(AppMsg::SseUpdate {
                            tab_id: tab_id.clone(),
                            generation,
                            update,
                        })).await;
                    }
                    result = &mut send => {
                        let result = match result {
                            Ok(outcome) => HttpResult { tab_id, outcome:crate::services::contract::checked(outcome,checks,english).await },
                            Err(rustman_service::ServiceError::Cancelled) => return,
                            Err(error) => send_error_result(tab_id, error.to_string()),
                        };
                        let _ = output.send(Message::App(AppMsg::HttpResponse {
                            generation,
                            result: Box::new(result),
                        })).await;
                        return;
                    }
                }
            }
        },
    ))
}

fn send_error_result(tab_id: String, error: String) -> HttpResult {
    HttpResult {
        tab_id,
        outcome: SendOutcome {
            request_id: String::new(),
            url: String::new(),
            request: SavedRequest::new_in(String::new(), String::new()),
            environment: None,
            globals: rustman_core::variables::Variables::default(),
            response: HttpResponse {
                error: Some(error),
                ..HttpResponse::default()
            },
            tests: Vec::new(),
            logs: Vec::new(),
            warnings: Vec::new(),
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
    invalidate_stale_graphql_context(state, tab_id);
    let previous_binding = state.tabs.get(tab_id).and_then(|tab| tab.saved_as.clone());
    let previous_group = previous_binding
        .as_ref()
        .and_then(|(collection_id, saved_id)| {
            state
                .requests
                .get(collection_id)?
                .iter()
                .find(|request| &request.id == saved_id)
                .and_then(|request| request.group_id.clone())
        });
    let Some(tab) = state.tabs.get_mut(tab_id) else {
        return Task::none();
    };
    let mut model = tab.to_request();
    model.id = request_id.clone().into();
    model.collection_id = placement.collection_id.clone().into();
    model.group_id = placement.group_id.clone().map(Into::into);
    model.sort_order = placement.sort_order;
    let req = SavedRequest::from(model);
    if previous_binding
        .as_ref()
        .is_none_or(|(collection_id, saved_id)| {
            collection_id != &placement.collection_id || saved_id != &request_id
        })
        || previous_group != placement.group_id
    {
        tab.invalidate_graphql_context();
    }
    crate::state::workbench::bind(&mut state.chrome.designs, tab, &request_id);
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
    fn sse_events_reach_the_tab_before_the_stream_closes() {
        use futures_util::StreamExt as _;
        use std::io::{Read as _, Write as _};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind stream server");
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                let read = socket.read(&mut chunk).unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
            }
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            socket.write_all(b"data: first\n\n").unwrap();
            socket.flush().unwrap();
            // Stay open until the test saw the first event in the tab state.
            release_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            socket.write_all(b"data: second\n\n").unwrap();
            socket.flush().unwrap();
        });

        let dir = TempDir::new("sse-live");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        {
            let tab = state.tabs.active_tab_mut();
            tab.url = url;
            tab.method = HttpMethod::Get;
        }
        let task = send_request(&mut state);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut stream = iced_runtime::task::into_stream(task).expect("task stream");
            let mut seen_first = false;
            let mut finished = false;
            while !finished {
                let action =
                    tokio::time::timeout(std::time::Duration::from_secs(10), stream.next())
                        .await
                        .expect("the stream test timed out")
                        .expect("task stream ended before the response");
                let iced_runtime::Action::Output(message) = action else {
                    continue;
                };
                let final_message = matches!(&message, Message::App(AppMsg::HttpResponse { .. }));
                let _ = crate::app::update::update(&mut state, message);
                if !seen_first
                    && state
                        .tabs
                        .active_tab()
                        .sse
                        .events()
                        .any(|e| e.data == "first")
                {
                    let tab = state.tabs.active_tab();
                    assert!(tab.is_loading, "the stream is still open");
                    assert!(
                        tab.sse.shows_panel(),
                        "the live SSE panel replaced the spinner"
                    );
                    assert!(tab.sse.headers().iter().any(|(name, value)| {
                        name.eq_ignore_ascii_case("content-type")
                            && value.contains("text/event-stream")
                    }));
                    release_tx.send(()).unwrap();
                    seen_first = true;
                }
                if final_message {
                    finished = true;
                }
            }
            assert!(
                seen_first,
                "first event must update state while the stream is open"
            );
        });
        server.join().unwrap();
        let tab = state.tabs.active_tab();
        assert!(!tab.is_loading);
        assert_eq!(
            tab.sse
                .events()
                .map(|event| event.data.as_str())
                .collect::<Vec<_>>(),
            ["first", "second"]
        );
    }

    #[test]
    fn cancelled_save_dialog_preserves_the_previous_response_and_sent_metadata() {
        let dir = TempDir::new("cancel-save-dialog");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab = state.tabs.active_tab_mut();
        tab.set_response(
            HttpResponse {
                status: 200,
                body: "previous".into(),
                ..Default::default()
            },
            30_000,
        );
        tab.sent = Some(crate::state::response_view::Sent::new(
            &tab.method,
            "https://example.test",
            std::time::Instant::now(),
        ));
        let _dialog = send_and_save(&mut state);
        let tab = state.tabs.active_tab_mut();
        let tab_id = tab.id.clone();
        let (generation, _) = tab.jobs.start(JobKind::Request);
        let _ = start_chosen_download(&mut state, tab_id, generation, None);
        let tab = state.tabs.active_tab();
        assert_eq!(
            tab.response.as_ref().map(|response| response.body.as_str()),
            Some("previous")
        );
        assert!(tab.response_view.is_some());
        assert!(tab.sent.is_some());
        assert!(!tab.is_loading);
    }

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

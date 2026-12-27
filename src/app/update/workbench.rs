mod automation;
mod models;
use crate::app::AppState;
use crate::domain::collection::SavedRequest;
use crate::jobs::JobKind;
use crate::message::{Message, RequestMsg, RunnerMsg, SidebarMsg, SidebarPanel};
use crate::state::workbench::{self, Action, Mock, Page, edit, get};
use iced::Task;
use iced::widget::text_editor;
use rustman_core::text::head_capped;

// These are notes and authored fixtures, not another response store.
const EXAMPLE_LIMIT: usize = workbench::models::TEXT_LIMIT;
const NOTES_LIMIT: usize = 4096;

pub(super) fn handle(state: &mut AppState, action: Action) -> Task<Message> {
    let t = state.tokens();
    let tab = state.tabs.active_tab();
    match action {
        Action::Model(msg) => return models::handle(state, msg),
        Action::Automation(msg) => return automation::handle(state, msg),
        Action::New(_) | Action::WebSocket => {
            super::finish_title_edit(state);
            state.chrome.open_menu = None;
            if !state.tabs.shows_start() {
                state.tabs.new_tab();
            }
            let tab = state.tabs.active_tab_mut();
            match action {
                Action::New(kind) => {
                    tab.method = crate::domain::request::HttpMethod::Post;
                    tab.body_type = kind;
                    tab.active_request_tab = crate::message::RequestTab::Body;
                    tab.reset_body_editor(
                        if tab.body_type == crate::domain::request::BodyType::GraphQL {
                            "query {\n  __typename\n}"
                        } else {
                            "{}"
                        },
                    );
                }
                _ => tab.set_url("wss://".to_owned()),
            }
            return super::app_msg::focus_url_bar(state);
        }
        Action::Select(page) => {
            state.tabs.reveal_active();
            super::finish_title_edit(state);
            state.chrome.open_menu = None;
            let tab = state.tabs.active_tab_mut();
            tab.pre_request_editor.lose_focus();
            tab.test_editor.lose_focus();
            tab.body_editor.lose_focus();
            tab.graphql_variables_editor.lose_focus();
            tab.response_editor.lose_focus();
            let view = &mut tab.workbench;
            if view.page != page {
                view.filter.clear();
                view.list_page = 0;
                view.stage = None;
            }
            view.page = page;
            models::refresh(state);
        }
        Action::SaveAs => {
            state.chrome.open_menu = None;
            return super::save_dialog::save_as(state);
        }
        Action::Stage(stage) => edit(state).stage = stage,
        Action::Heading(s) => edit(state).heading = head_capped(&s, 256).to_owned(),
        Action::Field(field, value) => {
            let fields = &mut edit(state).fields;
            if value.is_empty() {
                fields.remove(&field);
            } else if fields.len() < 128 || fields.contains_key(&field) {
                fields.insert(field, head_capped(&value, 256).to_owned());
            }
        }
        Action::Notes(action) => {
            let example = matches!(tab.workbench.page, Page::Mock | Page::Models);
            let limit = if example { EXAMPLE_LIMIT } else { NOTES_LIMIT };
            if matches!(&action,text_editor::Action::Edit(text_editor::Edit::Paste(s)) if s.len()>limit)
            {
                state.status_message = Some(format!(
                    "{} {limit} B",
                    t.tr("Text too large · limit", "文本超出上限")
                ));
                return Task::none();
            }
            let Some(editor) = &mut state.tabs.active_tab_mut().workbench.editor else {
                return Task::none();
            };
            let changes = action.is_edit();
            editor.perform(action);
            if !changes {
                return Task::none();
            }
            let value = editor.text();
            if value.len() > limit {
                models::refresh(state);
                state.status_message = Some(format!(
                    "{} {limit} B",
                    t.tr("Text too large · limit", "文本超出上限")
                ));
            } else if example {
                models::set_text(state, value);
            } else {
                edit(state).description = value;
            }
        }
        Action::Filter(s) => {
            let page = &mut state.tabs.active_tab_mut().workbench;
            page.filter = head_capped(&s, 128).to_owned();
            page.list_page = 0;
        }
        Action::StageFilter(stage) => {
            let view = &mut state.tabs.active_tab_mut().workbench;
            view.stage = stage;
            view.list_page = 0;
        }
        Action::ListPage(index) => state.tabs.active_tab_mut().workbench.list_page = index,
        Action::OpenDesign(id) => {
            let _ = super::sidebar::handle(state, SidebarMsg::RequestOpened(id.clone()));
            if workbench::key(state.tabs.active_tab()) == id {
                return handle(state, Action::Select(Page::Design));
            }
        }
        Action::Term(s) => {
            state.tabs.active_tab_mut().workbench.term = head_capped(&s, 128).to_owned()
        }
        Action::Definition(s) => {
            state.tabs.active_tab_mut().workbench.definition = head_capped(&s, 256).to_owned()
        }
        Action::SaveTerm => {
            let view = &mut state.tabs.active_tab_mut().workbench;
            let key = view.term.trim();
            if !key.is_empty() && !view.definition.trim().is_empty() {
                std::sync::Arc::make_mut(&mut state.chrome.dictionary)
                    .insert(key.to_owned(), view.definition.trim().to_owned());
                view.term.clear();
                view.definition.clear();
                view.filter.clear();
                view.list_page = 0;
            }
        }
        Action::EditTerm(key) => {
            if let Some(value) = state.chrome.dictionary.get(&key) {
                let view = &mut state.tabs.active_tab_mut().workbench;
                view.term = key;
                view.definition = value.clone();
            }
        }
        Action::RemoveTerm(key) => {
            std::sync::Arc::make_mut(&mut state.chrome.dictionary).remove(&key);
        }
        Action::UseTerm(field, name) => {
            if let Some(value) = state.chrome.dictionary.get(&name).cloned() {
                return handle(state, Action::Field(field, value));
            }
        }
        Action::CopyDoc => {
            let doc = crate::ui::workbench::document(tab, get(state), t);
            state.status_message = Some(t.tr("Markdown copied", "已复制 Markdown 文档").into());
            return iced::clipboard::write(doc);
        }
        Action::CaseName(s) => {
            state.tabs.active_tab_mut().workbench.case_name = head_capped(&s, 128).to_owned()
        }
        Action::AddCase => return add_case(state),
        Action::Run(id) => return open_runner(state, id),
        Action::Status(ref s) | Action::Delay(ref s) => {
            let id = tab.workbench.panel.selected.clone();
            models::invalidate(state);
            if let Some(r) = edit(state).reply_mut(&id) {
                let target = if matches!(action, Action::Status(_)) {
                    &mut r.status
                } else {
                    &mut r.delay
                };
                *target = head_capped(s, 12).to_owned();
            }
        }
        Action::Start => return start(state),
        Action::Stop => {
            let tab = state.tabs.active_tab_mut();
            tab.jobs.cancel(JobKind::Mock);
            tab.workbench.mock = Mock::Off;
        }
        Action::Listener {
            tab_id,
            generation,
            result,
        } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id)
                && tab.jobs.is_current(JobKind::Mock, generation)
            {
                tab.workbench.mock = match result {
                    Ok(url) => Mock::Live(url),
                    Err(error) => {
                        state.status_message = Some(error);
                        Mock::Off
                    }
                };
            }
        }
        Action::CopyMock | Action::TryMock => {
            let Mock::Live(url) = &tab.workbench.mock else {
                return Task::none();
            };
            let url = url.clone();
            if matches!(action, Action::CopyMock) {
                return iced::clipboard::write(url);
            }
            // A fresh draft avoids copying the original request's authentication.
            state.tabs.new_tab();
            let tab = state.tabs.active_tab_mut();
            tab.title = "Mock".into();
            tab.set_url(url);
        }
        Action::Script(post) => {
            let tab = state.tabs.active_tab_mut();
            tab.pre_request_editor.lose_focus();
            tab.test_editor.lose_focus();
            tab.workbench.post_script = post;
        }
        Action::Snippet(code) => {
            let post = tab.workbench.post_script;
            let editor = if post {
                &tab.test_editor
            } else {
                &tab.pre_request_editor
            };
            let mut source = editor.content();
            if !source.is_empty() {
                source.push('\n');
            }
            source.push_str(code);
            let msg = if post {
                RequestMsg::TestScriptEdited
            } else {
                RequestMsg::PreRequestScriptEdited
            };
            let _ = super::request::handle(state, msg(iced_code_editor::Message::SelectAll));
            return super::request::handle(state, msg(iced_code_editor::Message::Paste(source)));
        }
        Action::Path(key, value) => {
            let values = &mut state.tabs.active_tab_mut().workbench.path_values;
            if values.len() < 64 || values.contains_key(&key) {
                values.insert(key, head_capped(&value, 1024).to_owned());
            }
        }
        Action::ApplyPath => {
            let url = workbench::apply_path(&tab.url, &tab.workbench.path_values);
            if url == tab.url {
                return Task::none();
            }
            if url.len() > crate::consts::URL_GUARD_LEN {
                state.status_message = Some(t.tr("URL too large", "URL 过长").into());
                return Task::none();
            }
            let task = super::request::handle(
                state,
                RequestMsg::Pasted(Box::new(RequestMsg::UrlChanged(url.clone()))),
            );
            let tab = state.tabs.active_tab_mut();
            tab.set_url(url);
            tab.workbench.path_values.clear();
            return task;
        }
        Action::EditLargeBody => state.tabs.active_tab_mut().body_preview = None,
    }
    Task::none()
}

fn add_case(state: &mut AppState) -> Task<Message> {
    let t = state.tokens();
    let tab = state.tabs.active_tab();
    if !state.store.as_ref().is_some_and(|store| store.writable()) {
        state.status_message = Some(
            t.tr(
                "Can't save cases in a read-only window",
                "当前窗口只读，无法保存用例",
            )
            .into(),
        );
        return Task::none();
    }
    if tab.saved_as.is_none() {
        return super::save_dialog::save(state);
    }
    if tab.url.trim().is_empty() || tab.workbench.case_name.trim().is_empty() {
        return Task::none();
    }
    let title = format!(
        "{} · {}",
        head_capped(&tab.title, 100),
        t.tr("Cases", "用例")
    );
    let mut case = SavedRequest::from(tab.to_request());
    case.name = tab.workbench.case_name.trim().into();
    case.id = uuid::Uuid::new_v4().to_string();
    // A separate suite keeps negative cases out of ordinary collection runs.
    let id = get(state)
        .case_collection
        .clone()
        .filter(|id| state.collections.iter().any(|c| &c.id == id))
        .unwrap_or_else(|| super::sidebar::new_collection(state, &title));
    case.collection_id = id.clone();
    case.group_id = None;
    let siblings = state.requests.entry(id.clone()).or_default();
    case.sort_order = crate::app::tree::next_request_order(siblings, &id, true);
    siblings.push(case.clone());
    state.write(vec![rustman_core::store::Change::PutRequest(Box::new(
        case,
    ))]);
    edit(state).case_collection = Some(id);
    state.tabs.active_tab_mut().workbench.case_name.clear();
    state.status_message = Some(t.tr("Case saved", "已保存接口用例").into());
    Task::none()
}

fn open_runner(state: &mut AppState, id: String) -> Task<Message> {
    state.sidebar.context_menu = None;
    state.sidebar.panel = SidebarPanel::Runner;
    state.sidebar.collapsed = false;
    let (collection, folder, request) = if state.collections.iter().any(|c| c.id == id) {
        (id, None, None)
    } else if let Some(collection) = crate::app::tree::root_collection_of(&state.groups, &id) {
        (collection, Some(id), None)
    } else if let Some(r) = state.requests.values().flatten().find(|r| r.id == id) {
        (r.collection_id.clone(), None, Some(id))
    } else {
        return Task::none();
    };
    if state.runner.busy() {
        state.status_message = Some(
            state
                .tokens()
                .tr("A run is active", "已有任务正在运行")
                .into(),
        );
        return Task::none();
    }
    state.runner.request_id = request;
    state.runner.collection_id = Some(collection);
    state.runner.folder_id = folder;
    state.runner.environment_id = state.active_env().map(|e| e.id.clone());
    state.runner.run_id = None;
    state.runner.run = None;
    state.runner.history_detail = None;
    state.runner.response_detail = None;
    state.runner.error = None;
    super::sidebar::handle(state, SidebarMsg::Runner(RunnerMsg::LoadHistory))
}

fn start(state: &mut AppState) -> Task<Message> {
    use futures_util::SinkExt as _;
    let t = state.tokens();
    let design = state
        .chrome
        .designs
        .get(workbench::key(state.tabs.active_tab()))
        .cloned()
        .unwrap_or_default();
    if design.fallback.code().is_none() || design.fallback.delay_ms().is_none() {
        state.status_message = Some(
            t.tr(
                "HTTP 200–599 · 0–30000 ms",
                "状态码应为 200–599，延时应为 0–30000 ms",
            )
            .into(),
        );
        return Task::none();
    }
    let tab = state.tabs.active_tab_mut();
    let tab_id = tab.id.clone();
    let (generation, cancel) = tab.jobs.start(JobKind::Mock);
    tab.workbench.mock = Mock::Starting;
    Task::stream(iced::stream::channel(
        2,
        move |mut out: iced::futures::channel::mpsc::Sender<Message>| async move {
            let notify = |result| {
                Message::Workbench(Action::Listener {
                    tab_id: tab_id.clone(),
                    generation,
                    result,
                })
            };
            let result = serve(design, cancel, |url| out.send(notify(Ok(url)))).await;
            if let Err(e) = result {
                let _ = out.send(notify(Err(format!("Mock error · {e}")))).await;
            }
        },
    ))
}

// Each activation gets an ephemeral port and a fresh private path prefix.
// No proxy, request log, persistent cookie jar or file access.
async fn serve<F: Future<Output = Result<(), iced::futures::channel::mpsc::SendError>>>(
    design: std::sync::Arc<workbench::Design>,
    cancel: tokio_util::sync::CancellationToken,
    ready: impl FnOnce(String) -> F,
) -> std::io::Result<()> {
    let plan = tokio::task::spawn_blocking(move || {
        crate::services::contract::mock::Plan::compile(&design)
    })
    .await
    .map_err(std::io::Error::other)?
    .map_err(std::io::Error::other)?;
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let route = format!("/mock/{}", uuid::Uuid::new_v4());
    let url = format!("http://{}{route}", listener.local_addr()?);
    let app = plan.router(route, cancel.clone());
    if cancel.is_cancelled() || ready(url).await.is_err() {
        return Ok(());
    }
    axum::serve(listener, app)
        .with_graceful_shutdown(cancel.cancelled_owned())
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::update::update;
    use crate::domain::request::{BodyType, KeyValue};
    use crate::state::workbench::{Design, Stage};
    use crate::test_support::TempDir;
    use futures_util::StreamExt as _;
    use std::time::Duration;

    fn action(state: &mut AppState, action: Action) {
        let _ = update(state, Message::Workbench(action));
    }

    fn save(state: &mut AppState) -> String {
        use crate::app::request_ops::{Placement, save_request};
        let cid = super::super::sidebar::new_collection(state, "Projects");
        let tab_id = state.tabs.active_tab().id.clone();
        let placement = Placement::last_in(state, cid, None);
        let _ = save_request(state, &tab_id, "account".into(), placement);
        workbench::key(state.tabs.active_tab()).to_owned()
    }

    #[test]
    fn mock_rejects_invalid_settings_and_a_late_ready_message() {
        let dir = TempDir::new("mock-validation");
        let mut state = crate::app::scratch_state(dir.path().to_owned());
        action(&mut state, Action::Select(Page::Mock));
        assert!(!state.tabs.shows_start());
        action(&mut state, Action::Status("4000".into()));
        action(&mut state, Action::Start);
        assert!(matches!(state.tabs.active_tab().workbench.mock, Mock::Off));
        assert!(state.tabs.active_tab().modified);
        action(&mut state, Action::Status("200".into()));
        action(&mut state, Action::Delay("300001".into()));
        action(&mut state, Action::Start);
        assert!(matches!(state.tabs.active_tab().workbench.mock, Mock::Off));
        action(
            &mut state,
            Action::Notes(text_editor::Action::Edit(text_editor::Edit::Paste(
                std::sync::Arc::new("a".repeat(EXAMPLE_LIMIT + 1)),
            ))),
        );
        assert!(get(&state).fallback.example.is_empty());
        let tab = state.tabs.active_tab_mut();
        let tab_id = tab.id.clone();
        let (generation, token) = tab.jobs.start(JobKind::Mock);
        action(&mut state, Action::Stop);
        assert!(token.is_cancelled());
        action(
            &mut state,
            Action::Listener {
                tab_id,
                generation,
                result: Ok("late".into()),
            },
        );
        assert!(matches!(state.tabs.active_tab().workbench.mock, Mock::Off));
    }

    #[test]
    fn path_edit_is_scoped_encoded_and_undoable() {
        let dir = TempDir::new("path");
        let mut state = crate::app::scratch_state(dir.path().to_owned());
        let url = "https://{{host}}:8090/items/:id/{id}/{{env}}?q=:id#frag";
        state.tabs.active_tab_mut().set_url(url.into());
        action(&mut state, Action::Path("id".into(), "测 /?#".into()));
        action(&mut state, Action::ApplyPath);
        let id = "%E6%B5%8B%20%2F%3F%23";
        let actual = &state.tabs.active_tab().url;
        assert_eq!(actual, &url.replace("/:id/{id}", &format!("/{id}/{id}")));
        assert_eq!(state.tabs.active_tab().url_editor.text(), *actual);
        let _ = update(&mut state, Message::Request(RequestMsg::Undo));
        assert_eq!(state.tabs.active_tab().url, url);
        assert_eq!(
            workbench::apply_path("https://:id@host/:id", &[("id".into(), "a".into())].into()),
            "https://:id@host/a"
        );
    }

    #[test]
    fn cases_docs_and_dictionary_survive_restart_without_replacing_the_original() {
        let dir = TempDir::new("workbench");
        {
            let mut state = crate::app::scratch_state(dir.path().to_owned());
            state
                .tabs
                .active_tab_mut()
                .set_url("https://example.test/orders/:id".into());
            action(&mut state, Action::Select(Page::Design));
            action(&mut state, Action::Stage(Stage::Testing));
            action(
                &mut state,
                Action::Notes(text_editor::Action::Edit(text_editor::Edit::Insert('好'))),
            );
            action(&mut state, Action::Term("id".into()));
            action(&mut state, Action::Definition("order number".into()));
            action(&mut state, Action::SaveTerm);
            action(&mut state, Action::UseTerm("Path.id".into(), "id".into()));
            let saved = save(&mut state);
            assert_eq!(saved, "account");
            action(&mut state, Action::Select(Page::Mock));
            action(&mut state, Action::Status("202".into()));
            action(
                &mut state,
                Action::Notes(text_editor::Action::Edit(text_editor::Edit::Insert('A'))),
            );
            use crate::state::workbench::models::{Edit, RuleEdit, TermEdit};
            action(&mut state, Action::Model(Edit::AddRule));
            action(
                &mut state,
                Action::Model(Edit::Rule(
                    0,
                    RuleEdit::Term(0, TermEdit::Key("code".into())),
                )),
            );
            action(&mut state, Action::Status("404".into()));
            action(&mut state, Action::Model(Edit::OpenResponses));
            action(&mut state, Action::Model(Edit::AddField));
            action(&mut state, Action::Model(Edit::Auto(true)));
            action(&mut state, Action::Select(Page::Cases));
            state
                .tabs
                .active_tab_mut()
                .set_url("https://example.test/orders/404".into());
            action(&mut state, Action::CaseName("missing".into()));
            action(&mut state, Action::AddCase);
            action(&mut state, Action::Run(saved));
            assert_eq!(state.runner.request_id.as_deref(), Some("account"));
            let suite = get(&state).case_collection.clone().unwrap();
            action(&mut state, Action::Run(suite.clone()));
            assert_eq!(state.runner.request_id, None);
            assert_eq!(state.runner.collection_id, Some(suite));
            assert!(state.runner.run_id.is_none());
            crate::app::session::save_before_exit(&mut state);
        }
        let state = crate::app::scratch_state(dir.path().to_owned());
        let d = get(&state);
        assert_eq!(d.stage, Stage::Testing);
        assert_eq!(d.description, "好");
        assert_eq!(d.fallback.example, "A");
        assert_eq!(d.fallback.status, "202");
        assert_eq!(d.rules[0].terms[0].key, "code");
        assert_eq!(d.rules[0].target, d.replies[0].id);
        assert_eq!(d.replies[0].model.params.len(), 1);
        assert_eq!(d.replies[0].status, "404");
        assert!(d.check_on_send);
        assert_eq!(d.fields["Path.id"], state.chrome.dictionary["id"]);
        assert!(matches!(state.tabs.active_tab().workbench.mock, Mock::Off));
        let cases = &state.requests[d.case_collection.as_ref().unwrap()];
        assert_eq!(cases.len(), 1);
        assert_eq!(cases[0].name, "missing");
        assert_eq!(cases[0].url, "https://example.test/orders/404");
        assert_ne!(cases[0].id, "account");
        assert!(
            state
                .requests
                .values()
                .flatten()
                .any(|r| r.id == "account" && r.url.ends_with(":id"))
        );
    }

    #[test]
    fn parameters_fill_gaps_and_undo_together() {
        use crate::services::contract::Payload;
        use crate::state::workbench::models::{Edit, Field, Kind, Source};
        let dir = TempDir::new("model-fill");
        let mut state = crate::app::scratch_state(dir.path().to_owned());
        let url = "https://example.test/orders/:id?before=keep";
        let tab = state.tabs.active_tab_mut();
        tab.set_url(url.into());
        tab.params = crate::domain::request::sync_params_from_url(url, &[]);
        tab.headers.push(KeyValue {
            key: "X-Source".into(),
            value: "manual".into(),
            ..KeyValue::new_empty()
        });
        action(&mut state, Action::Select(Page::Models));
        let mut fields =
            Payload::request(&SavedRequest::from(state.tabs.active_tab().to_request()))
                .infer(Default::default())
                .unwrap();
        let id = fields.iter_mut().find(|f| f.key == "id").unwrap();
        id.required = true;
        id.kind = Kind::Integer;
        id.example = "42".into();
        for (source, key, sample) in [
            (Source::Header, "x-source", "new"),
            (Source::Query, "page", "2"),
            (Source::Query, "before", "replacement"),
            (Source::Form, "zip", "123"),
            (Source::Cookie, "lang", "en"),
        ] {
            fields.push(Field {
                source,
                key: key.into(),
                example: sample.into(),
                required: true,
                ..Default::default()
            });
        }
        edit(&mut state).request.params = fields;
        action(&mut state, Action::Model(Edit::Fill));
        let tab = state.tabs.active_tab();
        assert_eq!(tab.url, "https://example.test/orders/42?before=keep&page=2");
        assert_eq!(tab.headers.len(), 2);
        assert_eq!(tab.headers[0].value, "manual");
        assert_eq!(tab.body_type, BodyType::UrlEncoded);
        assert_eq!(tab.form_fields[0].value, "123");
        assert_eq!(tab.headers[1].key, "Cookie");
        assert_eq!(tab.headers[1].value, "lang=en");
        Payload::request(&SavedRequest::from(tab.to_request()))
            .check(&get(&state).request)
            .unwrap();
        let _ = update(&mut state, Message::Request(RequestMsg::Undo));
        let tab = state.tabs.active_tab();
        assert_eq!(tab.url, url);
        assert!(tab.form_fields.is_empty() && tab.cookies.is_empty());
        assert_eq!(tab.headers.len(), 1);
        assert_eq!(tab.body_type, BodyType::None);
    }

    #[test]
    fn request_summary_and_markdown_omit_values_and_fixtures() {
        let mut tab = crate::state::tabs::RequestTabState::new();
        tab.set_url(
            "https://secret-name:secret-pw@host.test/items/:id?any=secret-q#secret-frag".into(),
        );
        tab.headers.push(KeyValue {
            key: "X-Example".into(),
            value: "secret-header".into(),
            ..KeyValue::new_empty()
        });
        tab.body_type = BodyType::Json;
        tab.reset_body_editor("secret-body");
        let d = Design {
            heading: "Find order /orders/{id}".into(),
            fallback: workbench::models::Reply {
                example: "secret-example".into(),
                ..Default::default()
            },
            ..Design::default()
        };
        let doc = crate::ui::workbench::document(&tab, &d, crate::ui::theme::Tokens::for_theme(0));
        let report = crate::ui::response::report::request_summary(
            &SavedRequest::from(tab.to_request()),
            &tab.url,
        );
        assert!(doc.contains(&d.heading));
        for text in [doc, report] {
            assert!(!text.contains("secret-"));
            assert!(text.contains("X-Example"));
        }
    }

    #[test]
    fn large_body_preview_cannot_replace_the_sent_or_saved_buffer() {
        let mut tab = crate::state::tabs::RequestTabState::new();
        tab.body_type = BodyType::Text;
        let source = "字".repeat(crate::consts::VIEWER_PAGE_BYTES / 3 + 2);
        tab.reset_body_editor(&source);
        assert!(tab.body_preview.as_ref().unwrap().1.len() <= 2048);
        assert_eq!(tab.to_request().body.text, source);
        let saved = SavedRequest::from(tab.to_request());
        let restored = crate::state::tabs::RequestTabState::from_saved(&saved);
        assert_eq!(restored.body_editor.content(), source);
        let _ = tab.replace_body_text("small".into());
        assert!(tab.body_preview.is_none());
        assert_eq!(tab.to_request().body.text, "small");
    }

    #[test]
    fn mock_through_real_send_scripts_and_single_request_run() {
        use iced_runtime::Action::Output;
        let dir = TempDir::new("local-mock");
        let mut state = crate::app::scratch_state(dir.path().to_owned());
        edit(&mut state).fallback.example = r#"{"ok":true}"#.into();
        edit(&mut state).fallback.delay = "5".into();
        let source = state.tabs.active_tab().id.clone();
        let task = handle(&mut state, Action::Start);
        let mut listener = iced_runtime::task::into_stream(task).unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(12), async {
                    let Some(Output(ready)) = listener.next().await else {
                        panic!("no address published")
                    };
                    let _ = update(&mut state, ready);
                    let Mock::Live(url) = &state.tabs.active_tab().workbench.mock else {
                        panic!("not live")
                    };
                    let url = url.clone();
                    assert!(url.starts_with("http://127.0.0.1:"));
                    action(&mut state, Action::TryMock);
                    assert_eq!(state.tabs.active_tab().url, url);
                    action(
                        &mut state,
                        Action::Snippet(r#"set_header("Accept", "application/json")"#),
                    );
                    action(&mut state, Action::Script(true));
                    action(
                        &mut state,
                        Action::Snippet(r#"test("Status 200", response.status == 200)"#),
                    );
                    action(&mut state, Action::Snippet("print(response.status)"));
                    let saved = save(&mut state);
                    edit(&mut state).check_on_send = true;
                    edit(&mut state)
                        .checks
                        .push(rustman_service::automation::Check::default());
                    edit(&mut state).fallback.model.schema =
                        r#"{"type":"object","required":["ok"]}"#.into();
                    let exercise = async {
                        let task = update(&mut state, Message::Request(RequestMsg::Send));
                        let mut messages = iced_runtime::task::into_stream(task).unwrap();
                        while let Some(event) = messages.next().await {
                            if let Output(message) = event {
                                let _ = update(&mut state, message);
                            }
                        }
                        let tab = state.tabs.active_tab();
                        assert_eq!(tab.response.as_ref().unwrap().body, r#"{"ok":true}"#);
                        assert!(tab.script_error.is_none(), "{:?}", tab.script_error);
                        assert_eq!(tab.test_results.len(), 4);
                        assert!(
                            tab.test_results.iter().all(|test| test.passed),
                            "{:?}",
                            tab.test_results
                        );
                        assert!(!tab.script_logs.is_empty());
                        assert!(tab.response_texts.request.source().contains("/mock/"));
                        action(&mut state, Action::Run(saved));
                        state.runner.iterations = "2".into();
                        let mut task = update(
                            &mut state,
                            Message::Sidebar(SidebarMsg::Runner(RunnerMsg::Start)),
                        );
                        while let Some(mut messages) = iced_runtime::task::into_stream(task) {
                            task = Task::none();
                            while let Some(event) = messages.next().await {
                                if let Output(message) = event {
                                    task = update(&mut state, message);
                                }
                            }
                        }
                        assert!(state.runner.error.is_none(), "{:?}", state.runner.error);
                        let run = state.runner.run.as_ref().unwrap();
                        assert_eq!(run.total, 2);
                        assert_eq!(run.summary().passed, 2);
                        // A newly created case is on the GUI store queue and must
                        // be visible to the Runner without restarting the app.
                        action(&mut state, Action::CaseName("success".into()));
                        action(&mut state, Action::AddCase);
                        let suite = get(&state).case_collection.clone().unwrap();
                        action(&mut state, Action::Run(suite));
                        state.runner.iterations = "1".into();
                        let mut task = update(
                            &mut state,
                            Message::Sidebar(SidebarMsg::Runner(RunnerMsg::Start)),
                        );
                        while let Some(mut messages) = iced_runtime::task::into_stream(task) {
                            task = Task::none();
                            while let Some(event) = messages.next().await {
                                if let Output(message) = event {
                                    task = update(&mut state, message);
                                }
                            }
                        }
                        assert!(state.runner.error.is_none(), "{:?}", state.runner.error);
                        assert_eq!(state.runner.run.as_ref().unwrap().summary().passed, 1);
                    };
                    tokio::select! {
                        ()=exercise=>(),
                        _=listener.next()=>panic!("server stopped early"),
                    }
                    state.tabs.close(&source);
                    assert!(listener.next().await.is_none());
                    let endpoint = url
                        .strip_prefix("http://")
                        .unwrap()
                        .split('/')
                        .next()
                        .unwrap();
                    assert!(tokio::net::TcpStream::connect(endpoint).await.is_err());
                })
                .await
                .expect("local mock and runner timed out");
            });
    }
}

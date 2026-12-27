use super::{Action, AppState, JobKind, Message, Page, Task, edit, get, head_capped, text_editor};
use crate::services::contract::{Payload, shape};
use crate::state::workbench::models::*;

pub(super) fn invalidate(state: &mut AppState) {
    let tab = state.tabs.active_tab_mut();
    if tab.workbench.panel.busy {
        tab.jobs.cancel(JobKind::Model);
    }
    let p = &mut tab.workbench.panel;
    p.busy = false;
    p.removing = false;
    p.notice = None;
    p.confirm = None;
}
pub(super) fn refresh(state: &mut AppState) {
    invalidate(state);
    let view = &state.tabs.active_tab().workbench;
    let d = get(state);
    let p = &view.panel;
    let source: Option<&str> = match view.page {
        Page::Mock => Some(&p.reply(d).example),
        Page::Design => Some(&d.description),
        Page::Models => match p.section {
            Section::Example => Some(p.sample(d)),
            Section::Schema => Some(p.model(d).schema.as_str()),
            Section::Fields => None,
        },
        _ => None,
    };
    let content = source.map(|s| Box::new(text_editor::Content::with_text(s)));
    let selected = d.reply(&p.selected).is_some();
    let view = &mut state.tabs.active_tab_mut().workbench;
    if !selected {
        view.panel.selected.clear();
    }
    view.editor = content;
}
pub(super) fn set_text(state: &mut AppState, text: String) {
    invalidate(state);
    let view = &state.tabs.active_tab().workbench;
    let reply = view.page == Page::Mock || view.panel.response;
    let schema = view.page == Page::Models && view.panel.section == Section::Schema;
    let id = view.panel.selected.clone();
    let d = edit(state);
    if reply {
        if let Some(r) = d.reply_mut(&id) {
            if schema {
                r.model.schema = text
            } else {
                r.example = text
            }
        }
    } else if schema {
        d.request.schema = text
    } else {
        d.request_example = text
    }
}
fn model(state: &mut AppState) -> Option<&mut Model> {
    let p = &state.tabs.active_tab().workbench.panel;
    if !p.response {
        return Some(&mut edit(state).request);
    }
    let id = p.selected.clone();
    edit(state).reply_mut(&id).map(|r| &mut r.model)
}
fn note(state: &mut AppState, ok: bool, msg: String) {
    state.tabs.active_tab_mut().workbench.panel.notice = Some((ok, msg));
}
pub(super) fn handle(state: &mut AppState, msg: Edit) -> Task<Message> {
    let t = state.tokens();
    if let Edit::Done {
        tab,
        generation,
        result,
    } = msg
    {
        let Some(target) = state.tabs.get_mut(&tab) else {
            return Task::none();
        };
        if !target.jobs.is_current(JobKind::Model, generation) {
            return Task::none();
        }
        target.workbench.panel.busy = false;
        // Never attach a result to a different active editor after a tab change.
        if state.tabs.active_tab().id == tab {
            finish(state, result);
        }
        return Task::none();
    }
    if let Edit::Work(op) = msg {
        return work(state, op);
    }
    if matches!(msg, Edit::RemoveReply) && !state.tabs.active_tab().workbench.panel.removing {
        state.tabs.active_tab_mut().workbench.panel.removing = true;
        return Task::none();
    }
    invalidate(state);
    let p = &mut state.tabs.active_tab_mut().workbench.panel;
    let id = p.selected.clone();
    match msg {
        Edit::OpenResponses => {
            p.response = true;
            p.page = 0;
            return super::handle(state, Action::Select(Page::Models));
        }
        Edit::Side(response) => {
            p.response = response;
            p.page = 0;
            refresh(state)
        }
        Edit::Section(section) => {
            p.section = section;
            p.page = 0;
            refresh(state)
        }
        Edit::FieldPage(page) => p.page = page.min((MAX_ROWS - 1) / PER_PAGE),
        Edit::Choose(key) => {
            let Some(_) = get(state).reply(&key) else {
                return Task::none();
            };
            let p = &mut state.tabs.active_tab_mut().workbench.panel;
            p.selected = key;
            p.page = 0;
            refresh(state)
        }
        Edit::AddReply(copy) => {
            let d = get(state);
            if d.replies.len() >= MAX_REPLIES {
                return Task::none();
            }
            let mut r = if copy {
                d.reply(&id).cloned().unwrap_or_default()
            } else {
                Reply::default()
            };
            r.id = uuid::Uuid::new_v4().to_string();
            r.name = format!("{} {}", t.tr("Response", "响应"), d.replies.len() + 1);
            let p = &mut state.tabs.active_tab_mut().workbench.panel;
            p.selected = r.id.clone();
            p.response = true;
            p.page = 0;
            edit(state).replies.push(r);
            refresh(state)
        }
        Edit::RemoveReply if !id.is_empty() => {
            if get(state).rules.iter().any(|r| r.target == id) {
                note(
                    state,
                    false,
                    t.tr(
                        "Reassign this response in Mock rules first.",
                        "请先修改引用此响应的 Mock 规则。",
                    )
                    .into(),
                );
            } else {
                edit(state).replies.retain(|r| r.id != id);
                state.tabs.active_tab_mut().workbench.panel.selected.clear();
                refresh(state);
            }
        }
        Edit::Name(name) => {
            if let Some(r) = edit(state).reply_mut(&id) {
                r.name = head_capped(&name, 96).into()
            }
        }
        Edit::Format(format) => {
            if let Some(m) = model(state) {
                m.format = format
            }
        }
        Edit::AddField => {
            if let Some(m) = model(state)
                && m.params.len() < MAX_ROWS
            {
                let page = m.params.len() / PER_PAGE;
                m.params.push(Field {
                    source: Source::Body,
                    ..Default::default()
                });
                state.tabs.active_tab_mut().workbench.panel.page = page;
            }
        }
        Edit::Fill => return fill(state),
        Edit::Field(index, change) => {
            let url = &state.tabs.active_tab().url;
            let index_for_key = if let FieldEdit::Key(key) = &change {
                segment(url, key)
            } else {
                None
            };
            if let Some(m) = model(state)
                && let Some(f) = m.params.get_mut(index)
            {
                match change {
                    FieldEdit::Source(v) => {
                        f.source = v;
                        f.path_index = None;
                    }
                    FieldEdit::Key(v) => {
                        f.key = head_capped(&v, 256).into();
                        if f.source == Source::Path {
                            f.path_index = index_for_key;
                        }
                    }
                    FieldEdit::Kind(v) => f.kind = v,
                    FieldEdit::Required(v) => f.required = v,
                    FieldEdit::Example(v) => f.example = head_capped(&v, 1024).into(),
                    FieldEdit::Note(v) => f.note = head_capped(&v, 256).into(),
                    FieldEdit::Remove => {
                        m.params.remove(index);
                        let page = m.params.len().saturating_sub(1) / PER_PAGE;
                        let p = &mut state.tabs.active_tab_mut().workbench.panel;
                        p.page = p.page.min(page);
                    }
                }
            }
        }
        Edit::Auto(v) => edit(state).check_on_send = v,
        Edit::AddRule => {
            let n = get(state).rules.len();
            if n >= MAX_RULES {
                return Task::none();
            }
            if get(state).replies.is_empty() {
                let _ = handle(state, Edit::AddReply(true));
            }
            let p = &mut state.tabs.active_tab_mut().workbench.panel;
            p.rule = n;
            let d = edit(state);
            let target = d
                .reply(&id)
                .filter(|_| !id.is_empty())
                .or_else(|| d.replies.first())
                .map(|r| r.id.clone())
                .unwrap_or_default();
            d.rules.push(Rule {
                name: format!("{} {}", t.tr("Rule", "规则"), n + 1),
                enabled: true,
                target,
                terms: vec![Condition::default()],
                ..Default::default()
            });
        }
        Edit::ShowRule(n) => p.rule = n.min(MAX_RULES - 1),
        Edit::Rule(i, delta) => {
            let d = edit(state);
            let n = d.rules.len();
            let Some(r) = d.rules.get_mut(i) else {
                return Task::none();
            };
            match delta {
                RuleEdit::Name(s) => r.name = head_capped(&s, 96).into(),
                RuleEdit::Enabled(b) => r.enabled = b,
                RuleEdit::Any(b) => r.any = b,
                RuleEdit::Target(s) => r.target = s,
                RuleEdit::Move(down) => {
                    let other = if down {
                        i.saturating_add(1)
                    } else {
                        i.saturating_sub(1)
                    };
                    if other < n {
                        d.rules.swap(i, other);
                        state.tabs.active_tab_mut().workbench.panel.rule = other;
                    }
                }
                RuleEdit::Remove => {
                    d.rules.remove(i);
                    state.tabs.active_tab_mut().workbench.panel.rule = i.min(n.saturating_sub(2));
                }
                RuleEdit::Add => {
                    if r.terms.len() < MAX_TERMS {
                        r.terms.push(Condition::default())
                    }
                }
                RuleEdit::Term(j, change) => {
                    let len = r.terms.len();
                    if let Some(c) = r.terms.get_mut(j) {
                        match change {
                            TermEdit::Source(v) => {
                                c.source = v;
                                c.key.clear();
                            }
                            TermEdit::Op(v) => c.op = v,
                            TermEdit::Key(v) => c.key = head_capped(&v, 256).into(),
                            TermEdit::Value(v) => c.value = head_capped(&v, 512).into(),
                            TermEdit::Remove => {
                                if len > 1 {
                                    r.terms.remove(j);
                                }
                            }
                        }
                    }
                }
            }
        }
        _ => (),
    }
    Task::none()
}

fn work(state: &mut AppState, op: Operation) -> Task<Message> {
    let t = state.tokens();
    let tab = state.tabs.active_tab();
    let p = &tab.workbench.panel;
    let d = get(state);
    let m = p.model(d);
    let confirm = match op {
        Operation::Apply => true,
        Operation::Sample => !p.sample(d).is_empty(),
        Operation::Schema => !m.schema.is_empty(),
        _ => false,
    };
    if confirm && p.confirm != Some(op) {
        state.tabs.active_tab_mut().workbench.panel.confirm = Some(op);
        note(
            state,
            false,
            t.tr(
                "Click again to replace the current content.",
                "再次点击同一按钮确认替换原内容。",
            )
            .into(),
        );
        return Task::none();
    }
    let mut live = None;
    if matches!(op, Operation::FromLive | Operation::CheckLive) {
        let payload = if p.response {
            tab.response
                .as_ref()
                .ok_or_else(|| t.tr("Send a request first.", "请先发送请求。").to_owned())
                .and_then(Payload::response)
        } else if tab.body_preview.is_some() {
            Err("512 KiB · body limit".into())
        } else {
            Ok(Payload::request(&super::SavedRequest::from(
                tab.to_request(),
            )))
        };
        match payload {
            Ok(v) => live = Some(v),
            Err(e) => {
                note(state, false, e);
                return Task::none();
            }
        }
    }
    let model = m.clone();
    let response = p.response;
    let status = p.reply(d).code();
    let sample = p.sample(d).to_owned();
    let id = tab.id.clone();
    invalidate(state);
    let tab = state.tabs.active_tab_mut();
    tab.workbench.panel.busy = true;
    let (generation, cancel) = tab.jobs.start(JobKind::Model);
    Task::perform(
        async move {
            tokio::select! {
                _=cancel.cancelled()=>Err("cancelled".to_owned()),
                res=tokio::task::spawn_blocking(move||{
                    match op{
                        Operation::FromLive|Operation::Infer=>{
                            let fields=if let Some(payload)=live{payload.infer(model.format)?}else{shape::infer(&shape::parse(&sample,model.format)?)?};
                            Ok(Output::Fields(fields))
                        }
                        Operation::Schema=>Ok(Output::Schema(shape::render(&shape::build(&model)?)?)),
                        Operation::Sample=>Ok(Output::Sample(shape::generate(&model)?)),
                        Operation::CheckLive|Operation::Check|Operation::Apply=>{
                            if response&&status.is_none(){return Err("HTTP 200–599".into())}
                            if let Some(payload)=live{
                                if response&&payload.status!=status{return Err(format!("HTTP {} ≠ {}",payload.status.unwrap_or_default(),status.unwrap_or_default()))}
                                payload.check(&model)?;
                            }else{shape::check(&model,&sample)?;}
                            if matches!(op,Operation::Apply){Ok(Output::Applied(sample,model.format))}else{Ok(Output::Checked)}
                        }
                    }
                })=>res.unwrap_or_else(|_|Err("Model".to_owned()))
            }
        },
        move |result| {
            Message::Workbench(Action::Model(Edit::Done {
                tab: id.clone(),
                generation,
                result,
            }))
        },
    )
}

fn finish(state: &mut AppState, result: Result<Output, String>) {
    let t = state.tokens();
    match result {
        Err(e) => {
            note(
                state,
                false,
                format!("{} · {}", t.tr("Check", "请检查"), head_capped(&e, 512)),
            );
            return;
        }
        Ok(Output::Fields(fields)) => {
            if let Some(m) = model(state) {
                let mut combined = m.params.clone();
                for f in fields {
                    if !combined
                        .iter()
                        .any(|old| old.source == f.source && old.key == f.key)
                    {
                        combined.push(f)
                    }
                }
                if combined.len() > MAX_ROWS {
                    note(state, false, "128 fields".into());
                    return;
                }
                m.params = combined;
                let p = &mut state.tabs.active_tab_mut().workbench.panel;
                p.section = Section::Fields;
                p.page = 0;
                refresh(state);
            }
        }
        Ok(Output::Schema(s)) => {
            if let Some(m) = model(state) {
                m.schema = s
            }
            state.tabs.active_tab_mut().workbench.panel.section = Section::Schema;
            refresh(state);
        }
        Ok(Output::Sample(s)) => {
            state.tabs.active_tab_mut().workbench.panel.section = Section::Example;
            set_text(state, s);
            refresh(state);
        }
        Ok(Output::Applied(text, format)) => {
            use crate::domain::request::BodyType;
            let tab = state.tabs.active_tab_mut();
            tab.checkpoint(crate::state::tabs::Keeps::Body);
            tab.body_type = match format {
                Format::Text => BodyType::Text,
                Format::Html => BodyType::Html,
                Format::Xml => BodyType::Xml,
                Format::Binary => BodyType::Binary,
                Format::Json => BodyType::Json,
                Format::Auto => {
                    if serde_json::from_str::<serde_json::Value>(&text).is_ok() {
                        BodyType::Json
                    } else {
                        BodyType::Text
                    }
                }
            };
            tab.reset_body_editor(&text);
            tab.modified = true;
            tab.last_edit = None;
            tab.active_request_tab = crate::message::RequestTab::Body;
            let _ = super::handle(state, Action::Select(Page::Debug));
            return;
        }
        Ok(Output::Checked) => {
            note(state, true, t.tr("Validation passed", "校验通过").into());
            return;
        }
    }
    note(state, true, t.tr("Model updated", "模型已更新").into())
}

fn segment(url: &str, key: &str) -> Option<usize> {
    use crate::state::workbench::{parameter, path};
    path(url)
        .split('/')
        .skip(1)
        .position(|s| parameter(s) == Some(key))
}

// Filling from a model is additive. Even disabled rows belong to the user.
fn fill(state: &mut AppState) -> Task<Message> {
    use crate::domain::request::{
        BodyType, FormField, FormFieldType, KeyValue, sync_url_from_params,
    };
    use crate::message::RequestTab;
    use crate::state::{tabs::Keeps, workbench::apply_path};
    let t = state.tokens();
    let tab = state.tabs.active_tab();
    let mut path = std::collections::BTreeMap::new();
    let mut query = Vec::new();
    let mut headers = Vec::new();
    let mut cookies = Vec::new();
    let mut form: Vec<FormField> = Vec::new();
    for f in get(state)
        .request
        .params
        .iter()
        .filter(|f| !f.example.is_empty() && !f.key.is_empty())
    {
        let kv = || KeyValue {
            key: f.key.clone(),
            value: f.example.clone(),
            ..KeyValue::new_empty()
        };
        match f.source {
            Source::Path => {
                path.entry(f.key.clone())
                    .or_insert_with(|| f.example.clone());
            }
            Source::Query if !tab.params.iter().chain(&query).any(|p| p.key == f.key) => {
                query.push(kv())
            }
            Source::Header
                if !tab
                    .headers
                    .iter()
                    .chain(&headers)
                    .any(|h| h.key.eq_ignore_ascii_case(&f.key)) =>
            {
                headers.push(kv())
            }
            Source::Cookie
                if !tab.cookies.iter().chain(&cookies).any(|h| h.key == f.key)
                    && !tab
                        .cookie_string
                        .split(';')
                        .any(|c| c.trim().split_once('=').is_some_and(|(k, _)| k == f.key)) =>
            {
                cookies.push(kv())
            }
            Source::Form
                if matches!(
                    tab.body_type,
                    BodyType::None | BodyType::FormData | BodyType::UrlEncoded
                ) && !tab.form_fields.iter().chain(&form).any(|r| r.key == f.key) =>
            {
                form.push(FormField {
                    id: uuid::Uuid::new_v4().to_string(),
                    key: f.key.clone(),
                    value: f.example.clone(),
                    field_type: FormFieldType::Text,
                    enabled: true,
                    file_name: None,
                    file_data: None,
                    mime_type: None,
                })
            }
            _ => (),
        }
    }
    // script_cookies is only exposed to scripts. Use the actual Cookie header,
    // without overriding a configured cookie auth profile or existing header.
    if !cookies.is_empty()
        && tab.auth_type != crate::domain::request::AuthType::Cookie
        && !tab
            .headers
            .iter()
            .chain(&headers)
            .any(|h| h.key.eq_ignore_ascii_case("cookie"))
    {
        let pairs = cookies
            .iter()
            .filter(|c| {
                !c.key.contains([';', '=', '\r', '\n']) && !c.value.contains([';', '\r', '\n'])
            })
            .map(|c| format!("{}={}", c.key, c.value))
            .collect::<Vec<_>>();
        if !pairs.is_empty() {
            headers.push(KeyValue {
                key: "Cookie".into(),
                value: pairs.join("; "),
                ..KeyValue::new_empty()
            });
        }
    }
    let mut url = apply_path(&tab.url, &path);
    let focus = if !query.is_empty() || url != tab.url {
        RequestTab::Params
    } else if !headers.is_empty() {
        RequestTab::Headers
    } else if !form.is_empty() {
        RequestTab::Body
    } else {
        note(
            state,
            false,
            t.tr(
                "No missing parameters with examples. Form fields require a form or empty body.",
                "没有可填入的缺失参数。表单示例仅用于表单或空请求体。",
            )
            .into(),
        );
        return Task::none();
    };
    if !query.is_empty() {
        let mut params = tab.params.clone();
        params.extend_from_slice(&query);
        url = sync_url_from_params(&url, &params);
    }
    if url.len() > crate::consts::URL_GUARD_LEN {
        note(state, false, t.tr("URL too large", "URL 过长").into());
        return Task::none();
    }
    let tab = state.tabs.active_tab_mut();
    tab.checkpoint(if form.is_empty() {
        Keeps::Fields
    } else {
        Keeps::Form
    });
    if tab.url != url {
        tab.set_url(url);
    }
    if !form.is_empty() && tab.body_type == BodyType::None {
        tab.body_type = BodyType::UrlEncoded;
    }
    tab.form_fields.extend(form);
    tab.params.extend(query);
    tab.headers.extend(headers);
    tab.params_bulk = None;
    tab.headers_bulk = None;
    tab.modified = true;
    tab.last_edit = None;
    tab.active_request_tab = focus;
    super::handle(state, Action::Select(Page::Debug))
}

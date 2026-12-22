//! Collections from a URL: the Import dialog's URL form, and the Refresh
//! dialog that fetches one again.

use iced::widget::{Space, column, container, row, text};
use iced::{Element, Padding};

use crate::app::AppState;
use crate::message::{ImportMsg, Message, RefreshMsg, UrlMsg};
use crate::state::source::RefreshPhase;
use crate::ui::theme::{
    MONO, SPACE_MD, SPACE_XS, Tokens, UI_FONT_MEDIUM, line, line_md, line_sm, text_md, text_sm,
};
use crate::ui::widgets::shortcut_guard::guard_input;

use super::locations::name_field;
use super::{Dialog, MEDIUM, cancel, confirm, label, note, paragraph, title};

const HEADER_NAME_WIDTH: f32 = 148.0;

/// The URL, one header to send with it, and how the last fetch went.
pub(super) fn url_form<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let form = &state.url_import;
    let send = |msg| Message::Import(ImportMsg::Url(msg));
    let url = guard_input(
        name_field(t, "https://api.example.com/openapi.json", &form.url)
            .on_input(move |s| send(UrlMsg::UrlChanged(s)))
            .on_submit(send(UrlMsg::Submitted)),
    );
    let header = row![
        guard_input(
            name_field(t, t.tr("Header", "请求头"), &form.header_name)
                .on_input(move |s| send(UrlMsg::HeaderNameChanged(s)))
                .on_submit(send(UrlMsg::Submitted))
                .width(HEADER_NAME_WIDTH),
        ),
        guard_input(
            name_field(t, "Bearer {{token}}", &form.header_value)
                .on_input(move |s| send(UrlMsg::HeaderValueChanged(s)))
                .on_submit(send(UrlMsg::Submitted)),
        ),
    ]
    .spacing(SPACE_MD);
    let status = match (&form.error, form.fetching) {
        (_, true) => note(t.tr("Fetching…", "正在获取…"), t.on_raised.text_muted),
        (Some(error), false) => note(error.as_str(), t.on_raised.status.error),
        (None, false) => note(
            t.tr("{{variables}} come from the active environment. Refresh resends a header value only when it uses a {{variable}}.", "{{variables}} 来自当前环境。刷新时，仅当请求头的值使用了 {{variable}} 才会重新发送。"),
            t.on_raised.text_muted,
        ),
    };
    column![
        label(t, t.tr("From a URL", "从 URL 导入")),
        url,
        Space::new().height(SPACE_MD),
        header,
        status
    ]
    .into()
}

pub(in crate::ui::layout) fn refresh_dialog(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let Some(refresh) = &state.refresh else {
        return Space::new().into();
    };
    let collection = state
        .collections
        .iter()
        .find(|c| c.id == refresh.collection_id);
    let name = collection.map_or("", |c| c.name.as_str());
    let url = collection
        .and_then(|c| c.source.as_ref())
        .map_or("", |s| s.url.as_str());
    let send = |msg| Message::Import(ImportMsg::Refresh(msg));
    let close = send(RefreshMsg::Closed);
    let (body, footer): (Element<'_, Message>, Vec<Element<'_, Message>>) = match &refresh.phase {
        RefreshPhase::Fetching => (
            paragraph(t, t.tr("Fetching the latest version…", "正在获取最新版本…")),
            vec![cancel(t, t.tr("Cancel", "取消"), close.clone())],
        ),
        RefreshPhase::UpToDate => (
            paragraph(
                t,
                t.tr(
                    "Up to date: the source hasn't changed since it was last fetched.",
                    "已是最新：来源自上次获取后没有变化。",
                ),
            ),
            vec![cancel(t, t.tr("Close", "关闭"), close.clone())],
        ),
        RefreshPhase::Failed(error) => (
            text(error.as_str())
                .size(text_md())
                .line_height(line(line_md()))
                .color(t.on_raised.status.error)
                .into(),
            vec![cancel(t, t.tr("Close", "关闭"), close.clone())],
        ),
        RefreshPhase::Ready { summary, .. } => {
            let mut body = column![
                text(summary.counts())
                    .size(text_md())
                    .line_height(line(line_md()))
                    .font(UI_FONT_MEDIUM)
                    .color(t.text)
            ];
            for detail in summary.details() {
                body = body.push(
                    text(detail)
                        .size(text_sm())
                        .line_height(line(line_sm()))
                        .color(t.on_raised.text_muted),
                );
            }
            let body = body.push(Space::new().height(SPACE_MD)).push(paragraph(
                t,
                t.tr("Requests keep their ids, so open tabs stay linked, and unsaved edits in tabs are kept. Auth, secrets and scripts set here stay.", "请求保留原有 ID，因此打开的标签页仍保持关联，未保存的编辑也会保留。此处设置的认证、敏感信息和脚本也会保留。"),
            ));
            (
                body.spacing(SPACE_XS).into(),
                vec![
                    cancel(t, t.tr("Cancel", "取消"), close.clone()),
                    confirm(
                        t,
                        t.tr("Update collection", "更新集合"),
                        send(RefreshMsg::Confirmed),
                    ),
                ],
            )
        }
    };
    let subtitle = text(url)
        .size(text_sm())
        .line_height(line(line_md()))
        .font(MONO)
        .color(t.on_raised.text_muted)
        .wrapping(iced_core::text::Wrapping::None);
    Dialog {
        width: MEDIUM,
        title: title(
            t,
            t.tr("Refresh “{name}”", "刷新“{name}”")
                .replace("{name}", name),
        ),
        subtitle: Some(
            container(subtitle)
                .padding(Padding {
                    top: SPACE_XS,
                    ..Padding::ZERO
                })
                .into(),
        ),
        body,
        footer,
        dismiss: close,
    }
    .view(t)
}

#[cfg(test)]
mod tests {
    use crate::domain::collection::CollectionSource;
    use crate::state::source::{RefreshPhase, RefreshSummary, SourceRefresh};

    #[test]
    fn the_url_form_every_refresh_phase_and_the_refresh_button_render() {
        let dir = crate::test_support::TempDir::new("source-dialogs");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.import_dialog_open = true;
        state.url_import.url = "https://x.io/openapi.json".into();
        let _ = super::super::import_dialog(&state);
        state.url_import.fetching = true;
        let _ = super::super::import_dialog(&state);
        state.url_import.fetching = false;
        state.url_import.error = Some("The server answered 404 Not Found.".into());
        let _ = super::super::import_dialog(&state);

        let mut collection = rustman_testkit::sample_collection();
        collection.collection.source = Some(CollectionSource {
            url: "https://x.io/openapi.json".into(),
            format: "OpenAPI spec".into(),
            fetched_at: 0,
            etag: None,
            last_modified: None,
            headers: Vec::new(),
            operations: Default::default(),
        });
        let id = collection.collection.id.clone();
        crate::app::tree::insert_collection(&mut state, collection.clone());
        state.sidebar.context_menu = Some(id.clone());
        let _ = crate::ui::sidebar::collections::view(&state);

        let ready = RefreshPhase::Ready {
            merged: Box::new(collection),
            summary: RefreshSummary {
                added: vec!["New".into()],
                ..RefreshSummary::default()
            },
        };
        for phase in [
            RefreshPhase::Fetching,
            RefreshPhase::UpToDate,
            RefreshPhase::Failed("offline".into()),
            ready,
        ] {
            state.refresh = Some(SourceRefresh {
                collection_id: id.clone(),
                phase,
                jobs: Default::default(),
            });
            let _ = super::refresh_dialog(&state);
        }
    }
}

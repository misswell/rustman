//! The Headers tab: a key-value table, with value suggestions on a
//! Content-Type row.

use std::borrow::Cow;

use iced::Element;
use iced::widget::{row, text};

use crate::domain::request::{ApiKeyLocation, AuthType};
use crate::message::{AppMsg, MenuId, Message, RequestMsg, RequestTab};
use crate::state::tabs::{AUTH_ROW_ID, RequestTabState};
use crate::ui::components::icon_button::{IconSize, icon_button, icon_button_toggled};
use crate::ui::components::kv_table::{Actions, Row, kv_table};
use crate::ui::components::menu::{self, Align, Entry, Item};
use crate::ui::components::{scroll, tooltip};
use crate::ui::icons;
use crate::ui::theme::{SPACE_XS, TEXT_CAPTION, TEXT_SM, Tokens};
use crate::ui::widgets::kv_table as bulk;

const CONTENT_TYPE_SUGGESTIONS: &[&str] = &[
    "application/json",
    "application/xml",
    "text/plain",
    "text/html",
    "text/css",
    "text/javascript",
    "application/javascript",
    "application/x-www-form-urlencoded",
    "multipart/form-data",
    "application/octet-stream",
    "application/pdf",
    "application/zip",
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/svg+xml",
    "audio/mpeg",
    "video/mp4",
    "application/graphql-response+json",
    "application/ld+json",
    "application/merge-patch+json",
    "application/problem+json",
    "application/vnd.api+json",
    "application/yaml",
    "text/csv",
    "text/xml",
    "application/grpc",
    "application/x-protobuf",
    "application/x-ndjson",
];

const HELP: &str =
    "No custom headers. Content-Type comes from the body type, and auth headers from the Auth tab.";
/// Width of the suggestions menu.
const MENU_WIDTH: f32 = 320.0;

const ACTIONS: Actions<Message> = Actions {
    toggle: |i| Message::Request(RequestMsg::HeaderToggled(i)),
    key: |i, s| Message::Request(RequestMsg::HeaderKeyChanged(i, s)),
    value: |i, s| Message::Request(RequestMsg::HeaderValueChanged(i, s)),
    remove: |i| Message::Request(RequestMsg::HeaderRemoved(i)),
    append: |field, s| Message::Request(RequestMsg::HeaderAppended(field, s)),
    paste: Message::pasted,
};

pub fn view<'a>(
    tab: &'a RequestTabState,
    open_menu: Option<MenuId>,
    t: &'a Tokens,
) -> Element<'a, Message> {
    if let Some(content) = &tab.headers_bulk {
        return bulk::bulk_panel(
            content,
            |a| Message::Request(RequestMsg::HeadersBulkEdited(a)),
            Message::Request(RequestMsg::HeadersBulkToggle),
        );
    }
    let mut rows: Vec<Row<'_, Message>> = Vec::new();
    // The Auth tab's settings as the header they send, so the table shows
    // everything that goes out; edits here write back into the Auth tab.
    if let Some((key, value)) = tab.auth_header_row() {
        rows.push(Row {
            id: AUTH_ROW_ID,
            enabled: true,
            key: Cow::Owned(key),
            value: Cow::Owned(value),
            suffix: Some(auth_suffix(tab, t)),
        });
    }
    rows.extend(tab.headers.iter().enumerate().map(|(i, h)| {
        Row {
            id: h.id.as_str(),
            enabled: h.enabled,
            key: Cow::Borrowed(h.key.as_str()),
            value: Cow::Borrowed(h.value.as_str()),
            suffix: h
                .key
                .eq_ignore_ascii_case("content-type")
                .then(|| suggestions(i, &h.id, open_menu == Some(MenuId::HeaderSuggestions(i)), t)),
        }
    }));
    scroll::vertical(t, kv_table(t, rows, ACTIONS, t.tr("Add header", "添加请求头"), Some(t.tr(HELP, "没有自定义请求头。Content-Type 由正文类型决定；认证请求头来自 Auth 标签，并显示在上方。")))).into()
}

/// The auth row's trailing badge: it says where auth is edited and, for a
/// query API key, that the pair goes in the URL instead of a header.
fn auth_suffix<'a>(tab: &RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let mut content = row![].spacing(SPACE_XS).align_y(iced::Alignment::Center);
    if tab.auth_type == AuthType::ApiKey && tab.api_key_location == ApiKeyLocation::Query {
        content = content.push(
            text(t.tr("Query", "查询参数"))
                .size(TEXT_CAPTION)
                .color(t.text_muted),
        );
    }
    let link = icon_button(t, icons::lock().size(TEXT_SM), IconSize::Small)
        .on_press(Message::Request(RequestMsg::TabSelected(RequestTab::Auth)));
    content
        .push(tooltip(
            t,
            link,
            t.tr(
                "Auth headers are edited in the Auth tab",
                "认证请求头在 Auth 标签页中编辑",
            ),
            None,
        ))
        .into()
}

fn suggestions<'a>(row: usize, id: &str, open: bool, t: &'a Tokens) -> Element<'a, Message> {
    let trigger = icon_button_toggled(
        t,
        icons::chevron_down().size(TEXT_SM),
        IconSize::Small,
        open,
    )
    .on_press(Message::App(AppMsg::MenuToggled(
        MenuId::HeaderSuggestions(row),
    )));
    let panel = open.then(|| {
        let entries: Vec<Entry<'_, Message>> = CONTENT_TYPE_SUGGESTIONS
            .iter()
            .map(|s| {
                Item::new(
                    *s,
                    Message::Request(RequestMsg::HeaderValueChanged(
                        id.to_owned(),
                        (*s).to_owned(),
                    )),
                )
                .into()
            })
            .collect();
        menu::panel(t, entries, MENU_WIDTH)
    });
    menu::popover(
        trigger,
        panel,
        Align::End,
        Message::App(AppMsg::MenuDismissed),
    )
}

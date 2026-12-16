//! The Headers tab: a key-value table, with value suggestions on a
//! Content-Type row.

use std::borrow::Cow;

use iced::widget::{responsive, row, text, text_editor};
use iced::{Background, Border, Element, Length};
use iced_core::text::Wrapping;

use crate::domain::request::{ApiKeyLocation, AuthType};
use crate::message::{AppMsg, MenuId, Message, RequestMsg, RequestTab};
use crate::state::tabs::{AUTH_ROW_ID, RequestTabState};
use crate::ui::components::icon_button::{IconSize, icon_button, icon_button_toggled};
use crate::ui::components::kv_table::{Actions, Row, kv_table};
use crate::ui::components::menu::{self, Align, Entry, Item};
use crate::ui::components::{field, scroll, tooltip};
use crate::ui::icons;
use crate::ui::theme::{
    LINE_SM, MONO, RADIUS_SM, SPACE_MD, SPACE_XS, TEXT_CAPTION, TEXT_SM, Tokens, line,
};
use crate::ui::widgets::focus_watch::focus_watch;
use crate::ui::widgets::kv_table as bulk;
use crate::ui::widgets::shortcut_guard::editor_binding;
use crate::ui::widgets::text_area;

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
/// How tall an expanded value textarea may grow: past this the editor scrolls
/// inside the row instead of pushing the table down any further.
const VALUE_MAX_HEIGHT: f32 = 120.0;

const ACTIONS: Actions<Message> = Actions {
    toggle: |i| Message::Request(RequestMsg::HeaderToggled(i)),
    key: |i, s| Message::Request(RequestMsg::HeaderKeyChanged(i, s)),
    value: |i, s| Message::Request(RequestMsg::HeaderValueChanged(i, s)),
    remove: |i| Message::Request(RequestMsg::HeaderRemoved(i)),
    append: |field, s| Message::Request(RequestMsg::HeaderAppended(field, s)),
    paste: Message::pasted,
    value_press: Some(|id| Message::Request(RequestMsg::HeaderValueEditStarted(id))),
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
    // A value cell opens as a wrapped textarea while it is being edited. The
    // editor is seeded from the row, so the row keeps the canonical value.
    let editing = tab.header_value_editor.as_ref();
    let mut rows: Vec<Row<'_, Message>> = Vec::new();
    // The Auth tab's settings as the header they send, so the table shows
    // everything that goes out; edits here write back into the Auth tab.
    if let Some((key, value)) = tab.auth_header_row() {
        let value: Cow<'a, str> = Cow::Owned(value);
        let value_editor = editing
            .filter(|editor| editor.row == AUTH_ROW_ID)
            .map(|editor| value_editor(AUTH_ROW_ID, value.clone(), &editor.content, t));
        rows.push(Row {
            id: AUTH_ROW_ID,
            enabled: true,
            key: Cow::Owned(key),
            value,
            value_editor,
            suffix: Some(auth_suffix(tab, t)),
        });
    }
    rows.extend(tab.headers.iter().enumerate().map(|(i, h)| {
        let value = Cow::Borrowed(h.value.as_str());
        let value_editor = editing
            .filter(|editor| editor.row == h.id)
            .map(|editor| value_editor(&h.id, value.clone(), &editor.content, t));
        Row {
            id: h.id.as_str(),
            enabled: h.enabled,
            key: Cow::Borrowed(h.key.as_str()),
            value,
            value_editor,
            suffix: h
                .key
                .eq_ignore_ascii_case("content-type")
                .then(|| suggestions(i, &h.id, open_menu == Some(MenuId::HeaderSuggestions(i)), t)),
        }
    }));
    scroll::vertical(t, kv_table(t, rows, ACTIONS, t.tr("Add header", "添加请求头"), Some(t.tr(HELP, "没有自定义请求头。Content-Type 由正文类型决定；认证请求头来自 Auth 标签，并显示在上方。")))).into()
}

/// Widget id of a row's expanded value editor, so the click that opens it can
/// move the focus into it.
pub(crate) fn value_editor_id(row_id: &str) -> iced::widget::Id {
    iced::widget::Id::from(format!("kv-value-editor-{row_id}"))
}

/// The row's value open as a wrapped textarea.
///
/// The height is reserved from the same wrap estimate the row lays out with,
/// so the table grows around the text before the editor measures it. Past
/// [`VALUE_MAX_HEIGHT`] the editor scrolls inside the row, like the URL bar.
fn value_editor<'a>(
    row_id: &'a str,
    value: Cow<'a, str>,
    content: &'a text_editor::Content,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let id = value_editor_id(row_id);
    let focused = Message::Request(RequestMsg::HeaderValueEditStarted(row_id.to_owned()));
    let blurred = Message::Request(RequestMsg::HeaderValueEditEnded(row_id.to_owned()));
    responsive(move |size| {
        let lines = text_area::wrapped_lines(&value, size.width - 2.0 * SPACE_MD - 2.0, TEXT_SM);
        let height = (LINE_SM * lines as f32 + 2.0 * SPACE_XS).min(VALUE_MAX_HEIGHT);
        let edited = row_id.to_owned();
        let editor = text_editor(content)
            .id(id.clone())
            .key_binding(editor_binding)
            .on_action(move |action| {
                Message::Request(RequestMsg::HeaderValueEdited(edited.clone(), action))
            })
            .placeholder("Value")
            .font(MONO)
            .size(TEXT_SM)
            .line_height(line(LINE_SM))
            .height(Length::Fixed(height))
            .padding([SPACE_XS, SPACE_MD])
            .wrapping(Wrapping::WordOrGlyph)
            .style(move |_, _| value_editor_style(t));
        focus_watch(editor, focused.clone(), blurred.clone()).into()
    })
    .height(Length::Shrink)
    .into()
}

/// The editing cell gets a box of its own, unlike the borderless inputs it
/// replaces: the row is taller than a strip, and the outline is what says
/// which row is being edited (the URL bar makes the same move in its wand).
fn value_editor_style(t: &Tokens) -> text_editor::Style {
    text_editor::Style {
        background: Background::Color(t.surface),
        border: Border {
            color: t.border_strong,
            width: 1.0,
            radius: RADIUS_SM.into(),
        },
        placeholder: t.text_subtle,
        value: t.text,
        selection: field::selection(t),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::request::KeyValue;
    use crate::ui::theme::{TABLE_ROW_HEIGHT, TEXT_MD, UI_FONT};
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::operation::{self, Operation, Outcome};
    use iced::{Pixels, Rectangle, Size};
    use iced_runtime::user_interface::{Cache, UserInterface};

    /// Bounds of the editor with `id`, so the test can measure the row the
    /// table opened for it.
    struct EditorBounds {
        id: iced::widget::Id,
        bounds: Option<Rectangle>,
    }

    impl Operation<Rectangle> for EditorBounds {
        fn traverse(&mut self, children: &mut dyn FnMut(&mut dyn Operation<Rectangle>)) {
            if self.bounds.is_none() {
                children(&mut operation::black_box(self));
            }
        }

        fn focusable(
            &mut self,
            id: Option<&iced::widget::Id>,
            bounds: Rectangle,
            _: &mut dyn iced::advanced::widget::operation::Focusable,
        ) {
            if id == Some(&self.id) {
                self.bounds = Some(bounds);
            }
        }

        fn finish(&self) -> Outcome<Rectangle> {
            self.bounds.map_or(Outcome::None, Outcome::Some)
        }
    }

    fn bounds_of(tab: &RequestTabState, row: &str) -> Rectangle {
        let t = Tokens::for_theme(0);
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            UI_FONT,
            Pixels(TEXT_MD),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(
            view(tab, None, t),
            Size::new(700.0, 400.0),
            Cache::default(),
            &mut renderer,
        );
        let mut probe = EditorBounds {
            id: value_editor_id(row),
            bounds: None,
        };
        ui.operate(&renderer, &mut operation::black_box(&mut probe));
        match probe.finish() {
            Outcome::Some(bounds) => bounds,
            _ => panic!("the expanded value editor is on screen"),
        }
    }

    /// The edited cell renders a wrapped textarea, and the row grows around
    /// it instead of clipping the text to one line.
    #[test]
    fn the_edited_value_wraps_into_a_taller_row() {
        let mut tab = RequestTabState::new();
        let value = format!("Bearer {}", "a".repeat(200));
        tab.headers.push(KeyValue {
            id: "h".into(),
            key: "Authorization".into(),
            value: value.clone(),
            enabled: true,
        });
        tab.header_value_editor = Some(crate::state::tabs::HeaderValueEditor::open("h", &value));
        let wrapped = bounds_of(&tab, "h");
        assert!(
            wrapped.height > TABLE_ROW_HEIGHT,
            "a wrapped value needs more than one table row: {wrapped:?}"
        );
    }
}

//! The Headers tab: a key-value table, with value suggestions on a
//! Content-Type row.

use std::borrow::Cow;

use iced::Element;
use iced::widget::{row, text};

use crate::domain::request::{ApiKeyLocation, AuthType};
use crate::message::{AppMsg, MenuId, Message, RequestMsg, RequestTab};
use crate::state::tabs::{AUTH_ROW_ID, RequestTabState};
use crate::ui::components::icon_button::{IconSize, icon_button, icon_button_toggled};
use crate::ui::components::kv_table::{Actions, Row, TableLayout, expanded_value_editor, kv_table};
use crate::ui::components::menu::{self, Align, Entry, Item};
use crate::ui::components::tooltip;
use crate::ui::icons;
use crate::ui::theme::{SPACE_XS, Tokens, text_caption, text_sm};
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
    resize: |p| Message::Layout(crate::message::LayoutMsg::KeyPercentChanged(p)),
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
    layout: TableLayout,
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
            .map(|editor| {
                expanded_value_editor(
                    AUTH_ROW_ID,
                    value.clone(),
                    &editor.content,
                    t,
                    Message::Request(RequestMsg::HeaderValueEditStarted(AUTH_ROW_ID.to_owned())),
                    Message::Request(RequestMsg::HeaderValueEditEnded(AUTH_ROW_ID.to_owned())),
                    |row, action| Message::Request(RequestMsg::HeaderValueEdited(row, action)),
                )
            });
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
        let value_editor = editing.filter(|editor| editor.row == h.id).map(|editor| {
            let id = h.id.clone();
            expanded_value_editor(
                &h.id,
                value.clone(),
                &editor.content,
                t,
                Message::Request(RequestMsg::HeaderValueEditStarted(id.clone())),
                Message::Request(RequestMsg::HeaderValueEditEnded(id.clone())),
                |row, action| Message::Request(RequestMsg::HeaderValueEdited(row, action)),
            )
        });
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
    kv_table(t, rows, layout, ACTIONS, t.tr("Add header", "添加请求头"), Some(t.tr(HELP, "没有自定义请求头。Content-Type 由正文类型决定；认证请求头来自 Auth 标签，并显示在上方。")))
}

/// The auth row's trailing badge: it says where auth is edited and, for a
/// query API key, that the pair goes in the URL instead of a header.
fn auth_suffix<'a>(tab: &RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let mut content = row![].spacing(SPACE_XS).align_y(iced::Alignment::Center);
    if tab.auth_type == AuthType::ApiKey && tab.api_key_location == ApiKeyLocation::Query {
        content = content.push(
            text(t.tr("Query", "查询参数"))
                .size(text_caption())
                .color(t.text_muted),
        );
    }
    let link = icon_button(t, icons::lock().size(text_sm()), IconSize::Small)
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
        icons::chevron_down().size(text_sm()),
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
    use crate::ui::theme::{UI_FONT, table_row_height, text_md};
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
            Pixels(text_md()),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(
            view(tab, None, t, TableLayout::new(700.0, None)),
            Size::new(700.0, 400.0),
            Cache::default(),
            &mut renderer,
        );
        let mut probe = EditorBounds {
            id: crate::ui::components::kv_table::value_editor_id(row),
            bounds: None,
        };
        ui.operate(&renderer, &mut operation::black_box(&mut probe));
        match probe.finish() {
            Outcome::Some(bounds) => bounds,
            _ => panic!("the expanded value editor is on screen"),
        }
    }

    /// A left press on a value cell opens the textarea: the press guard runs
    /// before the one-line input, which would otherwise capture the click.
    #[test]
    fn clicking_a_value_cell_opens_the_textarea() {
        use iced::Event;
        use iced::mouse;
        let mut tab = RequestTabState::new();
        tab.headers.push(KeyValue {
            id: "h".into(),
            key: "Authorization".into(),
            value: format!("Bearer {}", "a".repeat(200)),
            enabled: true,
        });
        let t = Tokens::for_theme(0);
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            UI_FONT,
            Pixels(text_md()),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(
            view(&tab, None, t, TableLayout::new(700.0, None)),
            Size::new(700.0, 400.0),
            Cache::default(),
            &mut renderer,
        );
        struct InputBounds(iced::widget::Id, Option<Rectangle>);
        impl Operation<Rectangle> for InputBounds {
            fn traverse(&mut self, children: &mut dyn FnMut(&mut dyn Operation<Rectangle>)) {
                children(&mut operation::black_box(self));
            }
            fn focusable(
                &mut self,
                id: Option<&iced::widget::Id>,
                bounds: Rectangle,
                _: &mut dyn iced::advanced::widget::operation::Focusable,
            ) {
                if id == Some(&self.0) {
                    self.1 = Some(bounds);
                }
            }
            fn finish(&self) -> Outcome<Rectangle> {
                self.1.map_or(Outcome::None, Outcome::Some)
            }
        }
        let mut probe = InputBounds(
            crate::ui::components::kv_table::input_id("h", crate::message::KvField::Value),
            None,
        );
        ui.operate(&renderer, &mut operation::black_box(&mut probe));
        let Outcome::Some(bounds) = probe.finish() else {
            panic!("the value input is on screen");
        };
        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let release = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
        let mut messages = Vec::new();
        ui.update(
            &[press, release],
            mouse::Cursor::Available(bounds.center()),
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
        assert!(
            messages.iter().any(|m| matches!(
                m,
                Message::Request(RequestMsg::HeaderValueEditStarted(id)) if id == "h"
            )),
            "the press must open the expanded editor: {messages:?}"
        );
    }

    #[test]
    fn dragging_the_header_divider_changes_the_column_share() {
        use iced::{Event, Point, mouse};
        let tab = RequestTabState::new();
        let t = Tokens::for_theme(0);
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            UI_FONT,
            Pixels(text_md()),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(
            view(&tab, None, t, TableLayout::new(700.0, Some(35))),
            Size::new(700.0, 400.0),
            Cache::default(),
            &mut renderer,
        );
        let mut messages = Vec::new();
        let end = Point::new(315.0, 12.0);
        ui.update(
            &[
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                Event::Mouse(mouse::Event::CursorMoved { position: end }),
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            ],
            mouse::Cursor::Available(Point::new(245.0, 12.0)),
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
        assert!(messages.iter().any(|m| matches!(
            m,
            Message::Layout(crate::message::LayoutMsg::KeyPercentChanged(45))
        )));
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
        tab.header_value_editor = Some(crate::state::tabs::ValueEditor::open("h", &value));
        let wrapped = bounds_of(&tab, "h");
        assert!(
            wrapped.height > table_row_height(),
            "a wrapped value needs more than one table row: {wrapped:?}"
        );
    }
}

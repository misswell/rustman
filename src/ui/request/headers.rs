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
    expand_value: |id| Message::Request(RequestMsg::HeaderValueEditStarted(id)),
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
    // Only the overflow marker opens the wrapped editor. Inline edits use
    // the row's existing input.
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
    use iced::advanced::widget::operation::{self, Operation};
    use iced::{Event, Pixels, Rectangle, Size, mouse};
    use iced_runtime::user_interface::{Cache, UserInterface};

    #[derive(Default)]
    struct Cells {
        bounds: Vec<(iced::widget::Id, Rectangle)>,
        focused: Option<iced::widget::Id>,
        overflow: Option<Rectangle>,
    }

    impl Operation for Cells {
        fn traverse(&mut self, children: &mut dyn FnMut(&mut dyn Operation)) {
            children(self);
        }

        fn focusable(
            &mut self,
            id: Option<&iced::widget::Id>,
            bounds: Rectangle,
            state: &mut dyn operation::Focusable,
        ) {
            if let Some(id) = id {
                self.bounds.push((id.clone(), bounds));
                if state.is_focused() {
                    self.focused = Some(id.clone());
                }
            }
        }

        fn text(&mut self, _: Option<&iced::widget::Id>, bounds: Rectangle, text: &str) {
            if text == "…" {
                self.overflow = Some(bounds);
            }
        }
    }

    impl Cells {
        fn get(&self, id: &iced::widget::Id) -> Rectangle {
            self.bounds
                .iter()
                .find(|(cell, _)| cell == id)
                .expect("cell is on screen")
                .1
        }
    }

    fn renderer() -> iced::Renderer {
        iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            UI_FONT,
            Pixels(text_md()),
            Some("tiny-skia"),
        ))
        .expect("software renderer")
    }

    fn table<'a>(
        tab: &'a RequestTabState,
        cache: Cache,
        renderer: &mut iced::Renderer,
    ) -> (
        UserInterface<'a, Message, iced::Theme, iced::Renderer>,
        Cells,
    ) {
        let t = Tokens::for_theme(0);
        let mut ui = UserInterface::build(
            view(tab, None, t, TableLayout::new(700.0, None)),
            Size::new(700.0, 400.0),
            cache,
            renderer,
        );
        let mut cells = Cells::default();
        ui.operate(renderer, &mut cells);
        (ui, cells)
    }

    #[test]
    fn editing_preserves_cell_positions() {
        use crate::message::KvField;
        use crate::ui::components::kv_table::input_id;
        use crate::ui::theme::{Density, set_density};

        let mut tab = RequestTabState::new();
        for (id, value) in [("short", "sample".to_owned()), ("long", "x".repeat(200))] {
            tab.headers.push(KeyValue {
                id: id.into(),
                key: "Example".into(),
                value,
                enabled: true,
            });
        }

        let mut renderer = renderer();
        let click = [
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        ];
        for density in [Density::Compact, Density::Standard, Density::Spacious] {
            set_density(density);
            let (mut ui, before) = table(&tab, Cache::default(), &mut renderer);
            let mut messages = Vec::new();
            for row in ["short", "long"] {
                let id = input_id(row, KvField::Value);
                ui.update(
                    &click,
                    mouse::Cursor::Available(before.get(&id).center()),
                    &mut renderer,
                    &mut iced::advanced::clipboard::Null,
                    &mut messages,
                );
                assert!(
                    messages.is_empty(),
                    "clicking the text should only focus it: {messages:?}"
                );
                let (rebuilt, after) = table(&tab, ui.into_cache(), &mut renderer);
                assert_eq!(after.focused, Some(id));
                assert_eq!(after.bounds, before.bounds);
                ui = rebuilt;
            }
            ui.update(
                &click,
                mouse::Cursor::Available(before.overflow.expect("long value marker").center()),
                &mut renderer,
                &mut iced::advanced::clipboard::Null,
                &mut messages,
            );
            assert!(
                matches!(
                    messages.as_slice(),
                    [Message::Request(RequestMsg::HeaderValueEditStarted(id))] if id == "long"
                ),
                "{messages:?}"
            );
        }
        set_density(Density::Standard);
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

    #[test]
    fn the_explicitly_expanded_value_wraps_into_a_taller_row() {
        let mut tab = RequestTabState::new();
        let value = format!("Bearer {}", "a".repeat(200));
        tab.headers.push(KeyValue {
            id: "h".into(),
            key: "Authorization".into(),
            value: value.clone(),
            enabled: true,
        });
        tab.header_value_editor = Some(crate::state::tabs::ValueEditor::open("h", &value));
        let (_, cells) = table(&tab, Cache::default(), &mut renderer());
        let wrapped = cells.get(&crate::ui::components::kv_table::value_editor_id("h"));
        assert!(
            wrapped.height > table_row_height(),
            "a wrapped value needs more than one table row: {wrapped:?}"
        );
    }
}

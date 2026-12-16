//! The URL row: one 36 px field holding the method menu and the URL, then
//! Send (or Cancel), the "…" menu for import and cURL export, and the
//! environment chip.

use iced::advanced::widget::operation::scrollable::{AbsoluteOffset, Scrollable};
use iced::advanced::widget::{Id, Operation};
use iced::widget::{Space, column, container, responsive, row, text, text_editor};
use iced::{
    Alignment, Background, Border, Color, Element, Length, Padding, Rectangle, Task, Vector,
};

use crate::domain::environment::AppEnvironment;
use crate::domain::request::HttpMethod;
use crate::message::{AppMsg, MenuId, Message, RequestMsg, SidebarMsg, SidebarPanel};
use crate::state::tabs::RequestTabState;
use crate::ui::components::button::{Size, Variant, button};
use crate::ui::components::hover_box::hover_box;
use crate::ui::components::icon_button::{IconSize, icon_button_toggled};
use crate::ui::components::menu::{self, Align, Entry, Item};
use crate::ui::components::tooltip::shortcut;
use crate::ui::components::{Surface, field, scroll, status_dot, tooltip};
use crate::ui::icons;
use crate::ui::theme::{
    CONTROL_XL, LINE_MD, MONO, RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_XS, TEXT_CAPTION, TEXT_MD,
    TEXT_SM, Tokens, line,
};
use crate::ui::widgets::text_area;

/// Widget id of the URL editor, for Ctrl+L focus.
pub const URL_EDITOR_ID: &str = "url-bar";
const METHOD_FIELD_ID: &str = "url-method";

/// Width of the method menu inside the field.
const METHOD_WIDTH: f32 = 92.0;
/// Width of the "…" and environment menus.
const MENU_WIDTH: f32 = 280.0;
/// Expanded URLs longer than this are cut for the preview line.
const PREVIEW_MAX_BYTES: usize = 256;
/// How tall the editing textarea may grow: past this a URL scrolls inside
/// the field instead of pushing the request page down any further.
const URL_MAX_HEIGHT: f32 = 120.0;

pub fn view<'a>(
    tab: &'a RequestTabState,
    env: Option<&'a AppEnvironment>,
    collection: Option<&'a crate::domain::collection::Collection>,
    globals: &rustman_core::variables::Variables,
    environments: &'a [AppEnvironment],
    open_menu: Option<MenuId>,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let ws = tab.is_websocket();
    let lead: Element<'a, Message> = if ws {
        ws_badge(t)
    } else {
        method_menu(tab, open_menu == Some(MenuId::Method), t)
    };
    let lead = lead_field(lead, t);
    let mut bar = row![lead, url_field(tab, t)]
        .spacing(SPACE_XS)
        .align_y(if tab.url_expanded {
            Alignment::Start
        } else {
            Alignment::Center
        })
        .padding([SPACE_MD, SPACE_LG]);
    bar = bar.push(if ws {
        ws_action(tab, t)
    } else {
        send_or_cancel(tab, t)
    });
    if !ws {
        if !tab.is_loading {
            bar = bar.push(tooltip(
                t,
                crate::ui::components::icon_button::icon_button(
                    t,
                    icons::import(),
                    IconSize::Large,
                )
                .on_press_maybe(
                    (!tab.url.trim().is_empty())
                        .then_some(Message::Request(RequestMsg::SendAndSave)),
                ),
                t.tr("Send and save response", "发送并保存响应"),
                None,
            ));
        }
        bar = bar.push(actions_menu(open_menu == Some(MenuId::UrlActions), t));
    }
    // The environment chip sits a step further out than the other controls.
    bar = bar.push(
        container(env_menu(
            env,
            environments,
            open_menu == Some(MenuId::Environment),
            t,
        ))
        .padding(Padding {
            left: SPACE_MD,
            ..Padding::ZERO
        }),
    );
    let mut outer = column![bar];
    if let Some(preview) = expanded_url(tab, env, collection, globals, ws, t) {
        outer = outer.push(preview);
    }
    outer.into()
}

fn lead_field<'a>(lead: Element<'a, Message>, t: &'a Tokens) -> Element<'a, Message> {
    hover_box(
        container(lead)
            .id(METHOD_FIELD_ID)
            .height(Length::Fixed(CONTROL_XL))
            .width(Length::Shrink),
        move |hovered| container::Style {
            background: Some(Background::Color(t.surface)),
            border: Border {
                color: field::field_border(t, Surface::Canvas, hovered),
                width: 1.0,
                radius: RADIUS_SM.into(),
            },
            ..Default::default()
        },
    )
}

fn url_field<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    use crate::ui::widgets::focus_watch::focus_watch;
    use iced_core::text::Wrapping;

    // Editing grows the field into a wrapped textarea: a long address reads
    // as a whole instead of one horizontally scrolled line, and Enter is
    // dropped by the editor's handler either way, so it still cannot insert
    // a line break. Losing the focus collapses it back into the strip.
    let expanded = tab.url_expanded;
    let focused = Message::Request(RequestMsg::UrlFocusChanged(true));
    let blurred = Message::Request(RequestMsg::UrlFocusChanged(false));
    let viewport = responsive(move |size| {
        let expanded_height = expanded.then(|| expanded_height(&tab.url, size.width));
        // A fixed height draws the paragraph from its padding's top edge, not
        // from the middle: giving the editor the whole strip rode a one-line
        // URL high and left the slack below it. Size the editor by the text it
        // holds and let the centred container below place it on the midline.
        let editor_height = expanded_height.map(|field| {
            (LINE_MD * wrapped_lines(&tab.url, size.width) as f32 + 2.0 * SPACE_XS).min(field)
        });
        let editor = text_editor(&tab.url_editor)
            .id(URL_EDITOR_ID)
            .placeholder(t.tr(
                "Enter a URL, or paste a cURL command",
                "输入 URL，或粘贴 cURL 命令",
            ))
            .on_action(|action| Message::Request(RequestMsg::UrlEdited(action)))
            .key_binding(url_key_binding)
            .font(MONO)
            .size(TEXT_MD)
            .line_height(line(LINE_MD))
            .height(editor_height.map_or(Length::Shrink, Length::Fixed))
            .padding([SPACE_XS, SPACE_LG])
            .wrapping(if expanded {
                Wrapping::WordOrGlyph
            } else {
                Wrapping::None
            })
            .style(move |_, _| editor_style(t));
        // Both modes keep the same widget tree. Replacing the scrollable with
        // a different container would make iced rebuild the editor on the
        // click that expands it, losing focus and the selection that click
        // just started.
        let width = tab.url.lines().map(text_width).fold(0.0, f32::max) + 2.0 * SPACE_LG + 2.0;
        let watched: Element<'a, Message> =
            focus_watch(editor, focused.clone(), blurred.clone()).into();
        let id = url_scroll_id(tab);
        let content = container(watched)
            .center_y(Length::Fill)
            .width(Length::Fixed(if expanded {
                size.width
            } else {
                width.max(size.width)
            }))
            .height(expanded_height.map_or(Length::Fill, Length::Fixed));
        let scrollable = scroll::horizontal(t, content)
            .id(id.clone())
            .width(Length::Fill)
            .height(expanded_height.map_or(Length::Fill, Length::Fixed));
        let scroller =
            crate::ui::widgets::wheel_horizontal::editor_scroller(scrollable, id, !expanded);
        container(scroller)
            .width(Length::Fill)
            .height(Length::Fixed(expanded_height.unwrap_or(CONTROL_XL)))
            .into()
    })
    .height(Length::Shrink);
    let field = container(viewport)
        .height(if expanded {
            Length::Shrink
        } else {
            Length::Fixed(CONTROL_XL)
        })
        .width(Length::Fill);
    hover_box(field, move |hovered| container::Style {
        background: Some(Background::Color(t.surface)),
        border: Border {
            color: url_field_border(t, expanded, hovered),
            width: 1.0,
            radius: RADIUS_SM.into(),
        },
        ..Default::default()
    })
}

/// Key handling for the URL editor.
///
/// iced's `text_editor` has no undo history, and `Binding::from_key_press`
/// falls through to inserting the first printable character of `text`
/// without looking at the command/control modifiers. Command chords arrive
/// with `text = "z"` and an input method can do the same for Ctrl+Z, so a
/// history chord that the app's `KeyGuard` left to the field (for instance
/// while a code editor still claims the history key) typed `z` instead of
/// undoing. Route history chords to the request undo stack and keep other
/// command chords from typing; leave the editor's own Copy/Cut/Paste/Select
/// All bindings (and AltGr text) to iced.
fn url_key_binding(key: text_editor::KeyPress) -> Option<text_editor::Binding<Message>> {
    use text_editor::Binding;

    if !matches!(key.status, text_editor::Status::Focused { .. }) {
        return None;
    }
    if let Some(redo) =
        crate::ui::widgets::key_guard::history_key(&key.key, key.physical_key, key.modifiers)
    {
        return Some(Binding::Custom(Message::Request(if redo {
            RequestMsg::Redo
        } else {
            RequestMsg::Undo
        })));
    }
    let command_chord =
        (key.modifiers.command() || key.modifiers.control() || key.modifiers.logo())
            && !key.modifiers.alt();
    match Binding::from_key_press(key) {
        Some(Binding::Insert(_)) if command_chord => None,
        binding => binding,
    }
}

fn url_field_border(t: &Tokens, expanded: bool, hovered: bool) -> Color {
    if expanded {
        t.accent
    } else {
        field::field_border(t, Surface::Canvas, hovered)
    }
}

/// How tall the editing textarea is for `url` in a field `width` wide: one
/// line is the strip's own height, every wrapped line adds its pitch. Past
/// [`URL_MAX_HEIGHT`] the editor scrolls inside instead of pushing the page
/// down further.
fn expanded_height(url: &str, width: f32) -> f32 {
    let lines = wrapped_lines(url, width);
    (LINE_MD * lines as f32 + (CONTROL_XL - LINE_MD)).min(URL_MAX_HEIGHT)
}

/// Wrapped display lines the editor will need for `url` in a field `width`
/// wide. Both the strip's height and the editor's own box are derived from
/// this, so the text and the field cannot disagree about how many lines there
/// are.
fn wrapped_lines(url: &str, width: f32) -> usize {
    text_area::wrapped_lines(url, width - 2.0 * SPACE_LG - 2.0, TEXT_MD)
}

fn text_width(text: &str) -> f32 {
    text_area::text_width(text, TEXT_MD)
}

fn url_scroll_id(tab: &RequestTabState) -> Id {
    Id::from(format!("url-scroll-{}", tab.id))
}

pub(crate) fn reveal_cursor(tab: &RequestTabState, url: &str) -> Task<Message> {
    let cursor = tab.url_editor.cursor().position;
    let Some(prefix) = url
        .lines()
        .nth(cursor.line)
        .and_then(|line| line.get(..cursor.column))
    else {
        return Task::none();
    };
    iced::advanced::widget::operate(RevealCursor {
        id: url_scroll_id(tab),
        x: text_width(prefix) + SPACE_LG,
    })
    .discard()
}

struct RevealCursor {
    id: Id,
    x: f32,
}

impl Operation<()> for RevealCursor {
    fn traverse(&mut self, children: &mut dyn FnMut(&mut dyn Operation<()>)) {
        children(self);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        content: Rectangle,
        translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        if id == Some(&self.id) && content.width > bounds.width {
            let margin = SPACE_LG.min(bounds.width / 2.0);
            let offset = translation
                .x
                .clamp(self.x + margin - bounds.width, self.x - margin)
                .max(0.0);
            if (offset - translation.x).abs() > 0.5 {
                state.scroll_to(AbsoluteOffset {
                    x: Some(offset),
                    y: None,
                });
            }
        }
    }
}

fn editor_style(t: &Tokens) -> text_editor::Style {
    text_editor::Style {
        background: Background::Color(Color::TRANSPARENT),
        border: Border::default(),
        placeholder: t.text_subtle,
        value: t.text,
        selection: field::selection(t),
    }
}

fn method_menu<'a>(tab: &'a RequestTabState, open: bool, t: &'a Tokens) -> Element<'a, Message> {
    let method = tab.method.as_str();
    let label = method.get(..12).map_or_else(
        || method.to_owned(),
        |prefix| {
            if method.len() > 12 {
                format!("{prefix}…")
            } else {
                prefix.to_owned()
            }
        },
    );
    let width = method_field_width(&label);
    let trigger = iced::widget::button(
        row![
            text(label)
                .font(MONO)
                .size(TEXT_SM)
                .color(t.method_color(method)),
            Space::new().width(Length::Fill),
            icons::chevron_down().size(TEXT_SM).color(t.text_muted),
        ]
        .align_y(Alignment::Center)
        .height(Length::Fill),
    )
    .on_press(Message::App(AppMsg::MenuToggled(MenuId::Method)))
    .width(width)
    .height(Length::Fill)
    .padding(Padding {
        left: SPACE_LG,
        right: SPACE_MD,
        ..Padding::ZERO
    })
    .style(move |_, status| method_trigger_style(t, status, open));
    let panel = open.then(|| menu::panel(t, method_entries(tab, t), width + SPACE_LG * 4.0));
    menu::popover(
        trigger,
        panel,
        Align::Start,
        Message::App(AppMsg::MenuDismissed),
    )
}

fn method_field_width(label: &str) -> f32 {
    METHOD_WIDTH.max(text_width(label) + 40.0)
}

fn method_trigger_style(
    t: &Tokens,
    status: iced::widget::button::Status,
    open: bool,
) -> iced::widget::button::Style {
    use iced::widget::button::Status;
    let lit = open || matches!(status, Status::Hovered | Status::Pressed);
    iced::widget::button::Style {
        background: lit.then_some(Background::Color(t.surface_hover)),
        border: Border {
            radius: RADIUS_SM.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn method_entries<'a>(tab: &RequestTabState, t: &'a Tokens) -> Vec<Entry<'a, Message>> {
    let mut entries: Vec<_> = HttpMethod::all()
        .iter()
        .map(|m| {
            Item::new(
                m.as_str(),
                Message::Request(RequestMsg::MethodChanged(m.clone())),
            )
            .styled(t.on_raised.methods.for_method(m.as_str()), MONO)
            .checked(&tab.method == m)
            .into()
        })
        .collect();
    entries.push(Entry::Separator);
    entries.push(
        Item::new(
            t.tr("Custom…", "自定义…"),
            Message::Request(RequestMsg::CustomMethodOpened),
        )
        .checked(matches!(tab.method, HttpMethod::Custom(_)))
        .into(),
    );
    entries
}

fn ws_badge(t: &Tokens) -> Element<'_, Message> {
    container(text("WS").font(MONO).size(TEXT_SM).color(t.accent_text))
        .center_y(Length::Fill)
        .width(METHOD_WIDTH)
        .padding(Padding {
            left: SPACE_LG,
            ..Padding::ZERO
        })
        .into()
}

fn send_or_cancel<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let hero = |label, variant| {
        crate::ui::components::button::fixed(t, label, variant, Size::Hero, Size::Hero.min_width())
    };
    if tab.is_loading {
        return tooltip(
            t,
            hero(t.tr("Cancel", "取消"), Variant::Secondary)
                .on_press(Message::Request(RequestMsg::Abort)),
            t.tr("Cancel", "取消"),
            Some("Esc".to_owned()),
        );
    }
    let ready = !tab.url.trim().is_empty();
    tooltip(
        t,
        hero(t.tr("Send", "发送"), Variant::Primary)
            .on_press_maybe(ready.then_some(Message::Request(RequestMsg::Send))),
        t.tr("Send", "发送"),
        Some(shortcut("Enter")),
    )
}

fn ws_action<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let (label, variant, msg) = if tab.ws.connected {
        (
            t.tr("Disconnect", "断开连接"),
            Variant::Secondary,
            Some(RequestMsg::WsDisconnect),
        )
    } else if tab.ws.connecting {
        (t.tr("Connecting…", "连接中…"), Variant::Primary, None)
    } else {
        (
            t.tr("Connect", "连接"),
            Variant::Primary,
            Some(RequestMsg::WsConnect),
        )
    };
    button(t, label, variant, Size::Hero)
        .on_press_maybe(msg.map(Message::Request))
        .into()
}

fn actions_menu(open: bool, t: &Tokens) -> Element<'_, Message> {
    let trigger = icon_button_toggled(t, icons::ellipsis(), IconSize::Large, open)
        .on_press(Message::App(AppMsg::MenuToggled(MenuId::UrlActions)));
    let panel = open.then(|| {
        menu::panel(
            t,
            vec![
                Item::new(
                    t.tr("Import cURL / HTTPie…", "导入 cURL / HTTPie…"),
                    Message::Request(RequestMsg::OpenImportDialog),
                )
                .icon(icons::import())
                .shortcut(shortcut("I"))
                .into(),
                Item::new(
                    t.tr("Copy as cURL", "复制为 cURL"),
                    Message::Request(RequestMsg::ExportCurl),
                )
                .icon(icons::curl())
                .shortcut(shortcut("E"))
                .into(),
            ],
            MENU_WIDTH,
        )
    });
    tooltip(
        t,
        menu::popover(
            trigger,
            panel,
            Align::End,
            Message::App(AppMsg::MenuDismissed),
        ),
        t.tr("Import cURL, copy as cURL", "导入 cURL、复制为 cURL"),
        None,
    )
}

fn env_menu<'a>(
    env: Option<&'a AppEnvironment>,
    environments: &'a [AppEnvironment],
    open: bool,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let (dot, name) = match env {
        Some(e) => (t.status.success, e.name.as_str()),
        None => (t.text_subtle, t.tr("No environment", "无环境")),
    };
    let trigger = iced::widget::button(
        row![
            status_dot::dot(dot),
            text(name).size(TEXT_SM),
            icons::chevron_down().size(TEXT_SM).color(t.text_muted),
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center)
        .height(Length::Fill),
    )
    .on_press(Message::App(AppMsg::MenuToggled(MenuId::Environment)))
    .height(CONTROL_XL)
    .padding(Padding {
        left: SPACE_LG,
        right: SPACE_MD,
        ..Padding::ZERO
    })
    .style(move |_, status| env_chip_style(t, status, open));
    let panel = open.then(|| menu::panel(t, env_entries(env, environments), MENU_WIDTH));
    tooltip(
        t,
        menu::popover(
            trigger,
            panel,
            Align::End,
            Message::App(AppMsg::MenuDismissed),
        ),
        t.tr("Environment", "环境"),
        None,
    )
}

fn env_chip_style(
    t: &Tokens,
    status: iced::widget::button::Status,
    open: bool,
) -> iced::widget::button::Style {
    use iced::widget::button::Status;
    let lit = open || matches!(status, Status::Hovered | Status::Pressed);
    iced::widget::button::Style {
        background: lit.then_some(Background::Color(t.hover)),
        text_color: t.text,
        border: Border {
            color: t.border,
            width: 1.0,
            radius: RADIUS_SM.into(),
        },
        ..Default::default()
    }
}

fn env_entries<'a>(
    active: Option<&AppEnvironment>,
    environments: &'a [AppEnvironment],
) -> Vec<Entry<'a, Message>> {
    let select = |id: &str| Message::Sidebar(SidebarMsg::EnvironmentSelected(id.to_owned()));
    let mut entries: Vec<Entry<'a, Message>> = environments
        .iter()
        .map(|e| {
            Item::new(e.name.as_str(), select(&e.id))
                .checked(active.is_some_and(|a| a.id == e.id))
                .into()
        })
        .collect();
    entries.push(
        Item::new(
            crate::ui::theme::Palette::tokens().tr("No environment", "无环境"),
            select(""),
        )
        .checked(active.is_none())
        .into(),
    );
    entries.push(Entry::Separator);
    entries.push(
        Item::new(
            crate::ui::theme::Palette::tokens().tr("Manage environments…", "管理环境…"),
            Message::Sidebar(SidebarMsg::PanelSelected(SidebarPanel::Environments)),
        )
        .icon(icons::environments())
        .into(),
    );
    entries
}

/// The URL with `{{variables}}` expanded, under the field, when the active
/// environment changes what is sent.
fn expanded_url<'a>(
    tab: &RequestTabState,
    env: Option<&AppEnvironment>,
    collection: Option<&crate::domain::collection::Collection>,
    globals: &rustman_core::variables::Variables,
    ws: bool,
    t: &'a Tokens,
) -> Option<Element<'a, Message>> {
    if ws || !tab.url.contains("{{") {
        return None;
    }
    let mut resolver = rustman_core::variables::Resolver::new(env, collection, globals);
    let (expanded, _) = resolver.resolve(&tab.url);
    let mut url = rustman_core::template::with_default_scheme(&expanded);
    resolver.redact(&mut url);
    if url.len() > PREVIEW_MAX_BYTES {
        url = format!(
            "{}…",
            rustman_core::text::head_capped(&url, PREVIEW_MAX_BYTES)
        );
    }
    Some(
        container(text(url).size(TEXT_CAPTION).font(MONO).color(t.text_muted))
            .padding(Padding {
                left: SPACE_LG + method_field_width(tab.method.as_str()) + SPACE_XS + SPACE_LG,
                bottom: SPACE_XS,
                ..Padding::ZERO
            })
            .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::advanced::widget::operation::{self, Outcome, focusable};
    use iced::advanced::{clipboard, renderer::Headless};
    use iced::{Event, Pixels, Point, Size, mouse};
    use iced_runtime::user_interface::{Cache, UserInterface};

    #[derive(Default)]
    struct ScrollPosition {
        bounds: Rectangle,
        offset: f32,
    }

    impl Operation<()> for ScrollPosition {
        fn traverse(&mut self, children: &mut dyn FnMut(&mut dyn Operation<()>)) {
            children(self);
        }

        fn scrollable(
            &mut self,
            _: Option<&Id>,
            bounds: Rectangle,
            _: Rectangle,
            translation: Vector,
            _: &mut dyn Scrollable,
        ) {
            self.bounds = bounds;
            self.offset = translation.x;
        }
    }

    #[derive(Default)]
    struct FocusTarget {
        id: Option<Id>,
        bounds: Option<Rectangle>,
    }

    impl Operation<Rectangle> for FocusTarget {
        fn traverse(&mut self, children: &mut dyn FnMut(&mut dyn Operation<Rectangle>)) {
            if self.bounds.is_none() {
                children(&mut operation::black_box(self));
            }
        }

        fn focusable(
            &mut self,
            id: Option<&Id>,
            bounds: Rectangle,
            _: &mut dyn iced::advanced::widget::operation::Focusable,
        ) {
            if id.is_some_and(|id| self.id.as_ref() == Some(id)) {
                self.bounds = Some(bounds);
            }
        }

        fn finish(&self) -> Outcome<Rectangle> {
            self.bounds.map_or(Outcome::None, Outcome::Some)
        }
    }

    #[derive(Default)]
    struct ContainerTarget {
        id: Option<Id>,
        bounds: Option<Rectangle>,
    }

    impl Operation<Rectangle> for ContainerTarget {
        fn traverse(&mut self, children: &mut dyn FnMut(&mut dyn Operation<Rectangle>)) {
            if self.bounds.is_none() {
                children(&mut operation::black_box(self));
            }
        }

        fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
            if id.is_some_and(|id| self.id.as_ref() == Some(id)) {
                self.bounds = Some(bounds);
            }
        }

        fn finish(&self) -> Outcome<Rectangle> {
            self.bounds.map_or(Outcome::None, Outcome::Some)
        }
    }

    #[test]
    fn a_long_url_scrolls_with_the_mouse_wheel_and_selection_drag() {
        let mut tab = RequestTabState::new();
        tab.set_url(format!(
            "https://example.test/{}?tail=visible",
            "very-long-path/".repeat(30)
        ));
        let tokens = Tokens::for_theme(0);
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::UI_FONT,
            Pixels(TEXT_MD),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let view = url_field(&tab, tokens);
        let mut ui = UserInterface::build(
            view,
            Size::new(420.0, CONTROL_XL),
            Cache::default(),
            &mut renderer,
        );
        let mut position = ScrollPosition::default();
        ui.operate(&renderer, &mut position);
        assert_eq!(position.offset, 0.0);
        let center = position.bounds.center();
        let wheel = Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
        });
        let mut messages = Vec::new();
        ui.update(
            &[wheel],
            mouse::Cursor::Available(center),
            &mut renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        ui.operate(&renderer, &mut position);
        assert!(position.offset > 0.0, "the wheel reveals more of the URL");

        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        ui.update(
            &[press],
            mouse::Cursor::Available(center),
            &mut renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        let before_drag = position.offset;
        let edge = Point::new(position.bounds.x + position.bounds.width - 2.0, center.y);
        let moved = Event::Mouse(mouse::Event::CursorMoved { position: edge });
        ui.update(
            &[moved],
            mouse::Cursor::Available(edge),
            &mut renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        ui.operate(&renderer, &mut position);
        assert!(
            position.offset > before_drag,
            "dragging a selection to the edge scrolls it further"
        );
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::Request(RequestMsg::UrlEdited(_)))),
            "dragging selects the URL text while the edge scrolls: {messages:?}"
        );
    }

    /// The editing textarea holds the whole address on wrapped lines and
    /// stays bounded.
    #[test]
    fn the_expanded_field_grows_with_the_wrapped_url() {
        let one_line = expanded_height("https://a.test", 600.0);
        assert_eq!(one_line, CONTROL_XL, "a short URL keeps the strip's height");
        let wrapped = expanded_height(&format!("https://a.test/{}", "segment/".repeat(40)), 600.0);
        assert!(wrapped > one_line, "a long URL takes more lines: {wrapped}");
        let absurd = expanded_height(&format!("https://a.test/{}", "x".repeat(20_000)), 600.0);
        assert_eq!(
            absurd, URL_MAX_HEIGHT,
            "a pathological URL stops at the cap"
        );
    }

    #[test]
    fn wrapping_uses_the_url_fields_own_width_not_the_method_column() {
        let url = "http://localhost:8086/dop-ai-gateway/v1/qwenwork/chat/completions";
        let narrow = expanded_height(url, 420.0);
        let wide = expanded_height(url, 700.0);
        assert!(
            narrow > wide,
            "a narrower URL field must reserve more lines: narrow={narrow}, wide={wide}"
        );
        assert!(
            narrow >= LINE_MD * 2.0 + (CONTROL_XL - LINE_MD),
            "the reported height must include every wrapped line: {narrow}"
        );
    }

    #[test]
    fn the_collapsed_url_text_is_vertically_centered() {
        let mut tab = RequestTabState::new();
        tab.set_url("https://example.test/".to_owned());
        let tokens = Tokens::for_theme(0);
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::UI_FONT,
            Pixels(TEXT_MD),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let view = url_field(&tab, tokens);
        let mut ui = UserInterface::build(
            view,
            Size::new(420.0, CONTROL_XL),
            Cache::default(),
            &mut renderer,
        );
        let mut scroll = ScrollPosition::default();
        ui.operate(&renderer, &mut scroll);
        let mut target = FocusTarget {
            id: Some(URL_EDITOR_ID.into()),
            bounds: None,
        };
        ui.operate(&renderer, &mut operation::black_box(&mut target));
        let Outcome::Some(target) = target.finish() else {
            panic!("the collapsed URL editor is on screen");
        };
        assert!(
            (target.center().y - scroll.bounds.center().y).abs() < 0.5,
            "URL text and field share a vertical center: editor={target:?}, field={:?}",
            scroll.bounds
        );
    }

    #[test]
    fn the_method_control_stays_one_row_high_when_the_url_expands() {
        let mut tab = RequestTabState::new();
        tab.url_expanded = true;
        tab.set_url(format!("https://example.test/{}", "segment/".repeat(30)));
        let tokens = Tokens::for_theme(0);
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::UI_FONT,
            Pixels(TEXT_MD),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let lead = lead_field(method_menu(&tab, false, tokens), tokens);
        let edit = url_field(&tab, tokens);
        let view: Element<'_, Message> = row![lead, edit]
            .spacing(SPACE_XS)
            .align_y(Alignment::Start)
            .into();
        let mut ui = UserInterface::build(
            view,
            Size::new(600.0, 200.0),
            Cache::default(),
            &mut renderer,
        );
        let mut method = ContainerTarget {
            id: Some(METHOD_FIELD_ID.into()),
            bounds: None,
        };
        ui.operate(&renderer, &mut operation::black_box(&mut method));
        let Outcome::Some(method) = method.finish() else {
            panic!("the method control is on screen");
        };
        let mut url = ScrollPosition::default();
        ui.operate(&renderer, &mut url);
        assert!(
            (method.height - CONTROL_XL).abs() < f32::EPSILON,
            "the method stays a fixed row while the URL grows: method={method:?}, url={:?}",
            url.bounds
        );
        assert!(
            url.bounds.height > CONTROL_XL,
            "the URL, not the method, owns the extra height: {:?}",
            url.bounds
        );
    }

    #[test]
    fn the_focused_textarea_expands_after_the_first_wrapped_line() {
        let mut tab = RequestTabState::new();
        tab.url_expanded = true;
        tab.set_url(format!(
            "https://api.example.test/{}?query=value",
            "very-long-segment/".repeat(8)
        ));
        let tokens = Tokens::for_theme(0);
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::UI_FONT,
            Pixels(TEXT_MD),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let view = url_field(&tab, tokens);
        let mut ui = UserInterface::build(
            view,
            Size::new(420.0, 200.0),
            Cache::default(),
            &mut renderer,
        );
        let mut scroll = ScrollPosition::default();
        ui.operate(&renderer, &mut scroll);
        assert!(
            scroll.bounds.height > CONTROL_XL,
            "the focused field grows for the wrapped URL: {:?}",
            scroll.bounds
        );
        assert!(
            scroll.bounds.height <= URL_MAX_HEIGHT,
            "the focused field stays bounded: {:?}",
            scroll.bounds
        );

        let mut target = FocusTarget {
            id: Some(URL_EDITOR_ID.into()),
            bounds: None,
        };
        ui.operate(&renderer, &mut operation::black_box(&mut target));
        let target = match target.finish() {
            Outcome::Some(target) => target,
            _ => panic!("the expanded URL editor is on screen"),
        };
        assert!(
            target.height <= scroll.bounds.height,
            "the textarea grows with the field but never past it: editor={target:?}, field={:?}",
            scroll.bounds
        );
        assert!(
            (target.center().y - scroll.bounds.center().y).abs() < 0.5,
            "the wrapped text sits on the field's midline: editor={target:?}, field={:?}",
            scroll.bounds
        );
    }

    #[test]
    fn the_focused_url_field_uses_the_accent_outline() {
        let tokens = Tokens::for_theme(0);
        assert_eq!(url_field_border(tokens, true, false), tokens.accent);
        assert_eq!(url_field_border(tokens, false, true), tokens.border_strong);
        assert_eq!(url_field_border(tokens, false, false), tokens.border);
    }

    /// The click that starts an edit is what the field grows on: the watcher
    /// reads the editor's focus after the same event.
    #[test]
    fn clicking_the_url_field_reports_the_focus() {
        let mut tab = RequestTabState::new();
        tab.set_url("https://example.test/".to_owned());
        let tokens = Tokens::for_theme(0);
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::UI_FONT,
            Pixels(TEXT_MD),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let view = url_field(&tab, tokens);
        let mut ui = UserInterface::build(
            view,
            Size::new(420.0, CONTROL_XL),
            Cache::default(),
            &mut renderer,
        );
        let mut messages = Vec::new();
        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let point = Point::new(300.0, CONTROL_XL / 2.0);
        ui.update(
            &[press],
            mouse::Cursor::Available(point),
            &mut renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::Request(RequestMsg::UrlFocusChanged(true)))),
            "the field reports the focus it just took: {messages:?}"
        );
        let cache = ui.into_cache();

        // The application handles UrlFocusChanged(true) by expanding this tab.
        // Rebuilding the view with the preserved cache must not recreate the
        // editor or drop the focus and cursor state from the click.
        tab.url_expanded = true;
        let view = url_field(&tab, tokens);
        let mut ui = UserInterface::build(view, Size::new(420.0, 100.0), cache, &mut renderer);
        let mut focused = focusable::is_focused(URL_EDITOR_ID.into());
        ui.operate(&renderer, &mut operation::black_box(&mut focused));
        assert!(
            matches!(focused.finish(), Outcome::Some(true)),
            "expanding keeps the URL editor focused and selectable"
        );

        let mut scroll = ScrollPosition::default();
        ui.operate(&renderer, &mut scroll);
        assert_eq!(
            scroll.bounds.height, CONTROL_XL,
            "the expanded viewport keeps a full editing row"
        );
        let mut target = FocusTarget {
            id: Some(URL_EDITOR_ID.into()),
            bounds: None,
        };
        ui.operate(&renderer, &mut operation::black_box(&mut target));
        let target = target.finish();
        let target = match target {
            Outcome::Some(target) => target,
            _ => panic!("the expanded URL editor is on screen"),
        };
        assert_eq!(
            target.height,
            LINE_MD + 2.0 * SPACE_XS,
            "the editor is sized by its one line, not the whole row"
        );
        assert!(
            (target.center().y - CONTROL_XL / 2.0).abs() < 0.5,
            "the focused one-line URL keeps the strip's vertical center: {target:?}"
        );
        let expanded_point = target.center();
        let mut messages = Vec::new();
        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        ui.update(
            &[press],
            mouse::Cursor::Available(expanded_point),
            &mut renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        let moved = Event::Mouse(mouse::Event::CursorMoved {
            position: Point::new(expanded_point.x + 40.0, expanded_point.y),
        });
        ui.update(
            &[moved],
            mouse::Cursor::Available(Point::new(expanded_point.x + 40.0, expanded_point.y)),
            &mut renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::Request(RequestMsg::UrlEdited(_)))),
            "the expanded editor still receives selection updates: {messages:?}"
        );
    }

    fn env(id: &str, name: &str) -> AppEnvironment {
        AppEnvironment {
            id: id.to_owned(),
            name: name.to_owned(),
            variables: std::collections::HashMap::new(),
            secret_keys: Default::default(),
            is_active: false,
        }
    }

    #[test]
    fn the_environment_menu_lists_each_environment_then_none_and_manage() {
        let envs = [env("a", "Local"), env("b", "Staging")];
        assert_eq!(env_entries(Some(&envs[0]), &envs).len(), 5);
    }

    fn press(
        letter: &str,
        code: iced::keyboard::key::Code,
        modifiers: iced::keyboard::Modifiers,
        text: Option<&str>,
    ) -> text_editor::KeyPress {
        use iced::keyboard::{Key, key};
        text_editor::KeyPress {
            key: Key::Character(letter.into()),
            modified_key: Key::Character(letter.into()),
            physical_key: key::Physical::Code(code),
            modifiers,
            text: text.map(Into::into),
            status: text_editor::Status::Focused { is_hovered: false },
        }
    }

    #[test]
    fn history_chords_undo_instead_of_typing_z_into_the_url() {
        use iced::keyboard::Modifiers;
        use iced::keyboard::key::Code;

        let command = if cfg!(target_os = "macos") {
            Modifiers::LOGO
        } else {
            Modifiers::CTRL
        };
        let z = |modifiers, text| press("z", Code::KeyZ, modifiers, text);
        assert!(matches!(
            url_key_binding(z(command, Some("z"))),
            Some(text_editor::Binding::Custom(Message::Request(
                RequestMsg::Undo
            )))
        ));
        assert!(matches!(
            url_key_binding(z(command | Modifiers::SHIFT, Some("z"))),
            Some(text_editor::Binding::Custom(Message::Request(
                RequestMsg::Redo
            )))
        ));
        assert!(matches!(
            url_key_binding(z(Modifiers::CTRL, Some("z"))),
            Some(text_editor::Binding::Custom(Message::Request(
                RequestMsg::Undo
            ))),
        ));
        assert!(matches!(
            url_key_binding(z(Modifiers::CTRL | Modifiers::SHIFT, Some("z"))),
            Some(text_editor::Binding::Custom(Message::Request(
                RequestMsg::Redo
            ))),
        ));
        assert!(matches!(
            url_key_binding(z(Modifiers::empty(), Some("z"))),
            Some(text_editor::Binding::Insert('z'))
        ));
    }

    #[test]
    fn command_chords_that_are_not_editor_bindings_never_type() {
        use iced::keyboard::Modifiers;
        use iced::keyboard::key::Code;

        let command = if cfg!(target_os = "macos") {
            Modifiers::LOGO
        } else {
            Modifiers::CTRL
        };
        assert!(url_key_binding(press("b", Code::KeyB, command, Some("b"))).is_none());
        assert!(matches!(
            url_key_binding(press("v", Code::KeyV, command, Some("v"))),
            Some(text_editor::Binding::Paste)
        ));
        assert!(matches!(
            url_key_binding(press("z", Code::KeyZ, Modifiers::ALT, Some("Ω"))),
            Some(text_editor::Binding::Insert('Ω'))
        ));
        let mut unfocused = press("z", Code::KeyZ, command, Some("z"));
        unfocused.status = text_editor::Status::Active;
        assert!(url_key_binding(unfocused).is_none());
    }
}

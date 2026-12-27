//! The open-request tab strip: 100–180 px tabs (method, title, close or
//! unsaved dot), the new-request button and the open-tabs menu.
//! The active tab opens into the page below it.

mod strip;

use std::hash::{Hash, Hasher};

use iced::widget::{
    Space, button, column, container, hover, mouse_area, row, scrollable, stack, text,
};
use iced::{Alignment, Background, Element, Length, Padding};

use crate::app::AppState;
use crate::message::{AppMsg, MenuId, Message, PaletteMsg, RequestMsg};
use crate::state::tabs::{RequestTabState, StripLabel, TabManager};
use crate::ui::components::Surface;
use crate::ui::components::icon_button::{IconSize, icon_button, icon_button_toggled};
use crate::ui::components::kbd::{KeyCap, kbd};
use crate::ui::components::menu::{self, Align, Entry, Item};
use crate::ui::components::tooltip::shortcut;
use crate::ui::components::{hairline, status_dot, tooltip};
use crate::ui::icons;
use crate::ui::sidebar::collections::method_label;
use crate::ui::theme::{
    CONTROL_MD, HAIRLINE, ICON_LG, MONO, RADIUS_XS, SPACE_LG, SPACE_MD, SPACE_XS, TAB_STRIP_HEIGHT,
    Tokens, text_caption, text_md, text_sm,
};
use crate::ui::tree_label::{Face, Measured, baseline_shift, on_baseline};

/// Widget id of the strip's scrollable, so the active tab can be revealed.
pub const TAB_STRIP_ID: &str = "tab-strip";

const TAB_MIN: f32 = 100.0;
const TAB_MAX: f32 = 180.0;
/// Space a tab spends besides its title: padding, the method, the gap and
/// the 20 px close/dot slot, plus a small text measuring allowance.
const PAD_LEFT: f32 = SPACE_LG;
const PAD_RIGHT: f32 = SPACE_XS + 2.0;
const END_SLOT: f32 = 20.0;
/// Width of the tab-strip search when native decorations are on.
const SEARCH_WIDTH: f32 = 220.0;
/// Below this window width the tab-strip search collapses to an icon.
const SEARCH_COLLAPSE_BELOW: f32 = 1100.0;
const MENU_WIDTH: f32 = 400.0;
const TAB_MENU_WIDTH: f32 = 230.0;

/// The method as the strip shows it: names longer than four characters keep
/// their first three (`DELETE` → `DEL`), as in the collection tree's column,
/// so tabs spend their width on the URL instead.
fn method_text(tab: &RequestTabState) -> String {
    crate::ui::sidebar::collections::short_method(method_name(tab))
}

/// The method as written, for the colour that belongs to it: `DEL` still
/// means `DELETE`.
fn method_name(tab: &RequestTabState) -> &str {
    if tab.is_websocket() {
        "WS"
    } else {
        tab.method.as_str()
    }
}

/// A dot instead of the close button: edits not yet saved, or a request
/// that was never saved at all.
pub(crate) fn has_unsaved_changes(tab: &RequestTabState) -> bool {
    tab.modified || (tab.saved_as.is_none() && !tab.url.trim().is_empty())
}

/// The tab width for a title `title_width` wide, and the title's budget.
fn tab_geometry(method_width: f32, title_width: f32) -> (f32, f32) {
    let chrome =
        PAD_LEFT + method_width + SPACE_MD + SPACE_MD + END_SLOT + PAD_RIGHT + 2.0 * HAIRLINE;
    let width = (chrome + title_width).clamp(TAB_MIN, TAB_MAX);
    (width, width - chrome)
}

fn label_key(tab: &RequestTabState) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (
        tab.display_name(),
        method_text(tab),
        text_sm().to_bits(),
        text_caption().to_bits(),
    )
        .hash(&mut h);
    h.finish()
}

/// Refreshes each tab's strip label whose title, URL or method changed.
pub(crate) fn sync_strip_labels(tabs: &mut TabManager) {
    for tab in &mut tabs.tabs {
        let key = label_key(tab);
        if tab.strip_label.key == key && key != 0 {
            continue;
        }
        let method = Measured::new(method_text(tab), text_caption(), Face::Mono).width();
        let title = Measured::new(tab.display_name(), text_sm(), Face::Regular);
        let (width, budget) = tab_geometry(method, title.width());
        let fitted = title.fitted(budget);
        tab.strip_label = StripLabel {
            key,
            cut: fitted.is_some(),
            text: fitted.unwrap_or_else(|| title.into_text()),
            width,
        };
    }
}

pub(super) fn multi_tab_bar<'a>(
    state: &'a AppState,
    show_search: bool,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let window_width = state.chrome.window.map_or(f32::MAX, |w| w.width);
    let base = column![
        Space::new().height(TAB_STRIP_HEIGHT - HAIRLINE),
        hairline(t)
    ];
    let mut strip = row![strip_tabs(state, t)]
        .align_y(Alignment::Center)
        .height(TAB_STRIP_HEIGHT);
    if !state.tabs.shows_start() {
        // Outside the scroller, so overflowing tabs can never carry the
        // new-request button off-screen. It sits left of the open-tabs menu,
        // which is pinned the same way.
        strip = strip
            .push(Space::new().width(SPACE_XS))
            .push(new_tab_button(t))
            .push(open_tabs_menu(state, t));
    }
    if show_search {
        strip = strip.push(compact_search(t, window_width < SEARCH_COLLAPSE_BELOW));
    }
    container(stack![
        base,
        strip.padding(Padding {
            right: SPACE_MD,
            ..Padding::ZERO
        })
    ])
    .width(Length::Fill)
    .style(move |_| super::style::fill(t.rail))
    .into()
}

/// Leave the scrolling content unobscured: the last visible tab's close
/// button must remain visible even when more tabs are off screen.
fn strip_tabs<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let tabs: Element<'a, Message> = if state.tabs.shows_start() {
        row![Space::new().width(SPACE_XS), new_tab_button(t)]
            .height(TAB_STRIP_HEIGHT)
            .align_y(Alignment::Center)
            .into()
    } else {
        strip::view(&state.tabs, state.chrome.tab_menu.as_deref(), t)
    };
    let scroller = scrollable(tabs)
        .id(TAB_STRIP_ID)
        .direction(scrollable::Direction::Horizontal(
            scrollable::Scrollbar::new().width(0).scroller_width(0),
        ))
        .on_scroll(|v| {
            Message::App(AppMsg::TabStripScrolled {
                offset: v.absolute_offset().x,
                viewport: v.bounds().width,
                content: v.content_bounds().width,
            })
        })
        .width(Length::Fill);
    crate::ui::widgets::wheel_horizontal::wheel_horizontal(scroller)
}

/// The scroll offset that brings tab `index` fully into a `viewport` wide
/// strip scrolled to `offset`, or `None` when it is already visible.
pub fn reveal_offset(widths: &[f32], index: usize, viewport: f32, offset: f32) -> Option<f32> {
    let start: f32 = widths.iter().take(index).sum();
    let end = start + widths.get(index)?;
    if start < offset {
        Some(start)
    } else if end > offset + viewport {
        Some(end - viewport)
    } else {
        None
    }
}

/// Scrolls the strip so the active tab is in view.
pub(crate) fn reveal_active_tab(state: &AppState) -> iced::Task<Message> {
    let widths: Vec<f32> = state
        .tabs
        .tabs
        .iter()
        .map(|tab| tab.strip_label.width)
        .collect();
    let strip = state.chrome.strip;
    let viewport = if strip.viewport > 0.0 {
        strip.viewport
    } else {
        estimated_viewport(state)
    };
    match reveal_offset(&widths, state.tabs.active, viewport, strip.offset) {
        Some(x) => iced::widget::operation::scroll_to(
            TAB_STRIP_ID,
            scrollable::AbsoluteOffset {
                x: Some(x),
                y: None,
            },
        ),
        None => iced::Task::none(),
    }
}

/// The strip's width before it has reported one: the window less the
/// sidebar and the strip's own trailing controls.
fn estimated_viewport(state: &AppState) -> f32 {
    let window = state
        .chrome
        .window
        .map_or(crate::app::WINDOW_SIZE.width, |w| w.width);
    let sidebar = if state.sidebar.collapsed {
        0.0
    } else {
        state.sidebar_width + HAIRLINE
    };
    window - crate::ui::theme::RAIL_WIDTH - sidebar - CONTROL_MD - SPACE_MD - SPACE_XS - CONTROL_MD
}

fn tab_view<'a>(
    tab: &'a RequestTabState,
    active: bool,
    menu_tab_id: Option<&str>,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let label = &tab.strip_label;
    // A tooltip from this tab or a neighbor can cover the tab menu.
    let show_tooltip = menu_tab_id.is_none();
    let method_color = t.method_color(method_name(tab));
    let content = |end: Element<'a, Message>| {
        row![
            on_baseline(
                text(method_text(tab))
                    .font(MONO)
                    .size(text_caption())
                    .color(method_color),
                baseline_shift(text_sm(), Face::Regular, text_caption(), Face::Mono),
            ),
            text(label.text.as_str())
                .size(text_sm())
                .wrapping(iced_core::text::Wrapping::None)
                .width(Length::Fill),
            end,
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center)
        .padding(Padding {
            left: PAD_LEFT,
            right: PAD_RIGHT,
            ..Padding::ZERO
        })
        .height(Length::Fill)
    };
    let rest: Element<'a, Message> = if has_unsaved_changes(tab) {
        container(status_dot::dot(if active {
            t.accent_text
        } else {
            t.text_muted
        }))
        .center(END_SLOT)
        .into()
    } else {
        Space::new().width(END_SLOT).into()
    };
    // Hover draws on top of the base. Cover the dot without painting the
    // label a second time or changing the tab's hit area.
    let close = container(close_button(&tab.id, show_tooltip, t))
        .center(END_SLOT)
        .style(move |_| super::style::fill(if active { t.canvas } else { t.rail }));
    let body = hover(
        content(rest),
        container(close)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::End)
            .align_y(Alignment::Center)
            .padding(Padding {
                right: PAD_RIGHT,
                ..Padding::ZERO
            }),
    );
    let card = container(body)
        .width(label.width)
        .height(TAB_STRIP_HEIGHT)
        .style(move |_| tab_style(t, active));
    // Overlay the marker so switching tabs never shifts the text or hit area.
    let marker = crate::ui::components::tab_bar::indicator(t.tab_indicator, active);
    let card = stack![card, marker];
    let card: Element<'a, Message> = if show_tooltip && (label.cut || !tab.url.trim().is_empty()) {
        tooltip(t, card, tab_hover_text(tab), None)
    } else {
        card.into()
    };
    let tab_id = tab.id.clone();
    let area: Element<'a, Message> = mouse_area(card)
        .on_middle_press(Message::Request(RequestMsg::CloseTab(tab_id.clone())))
        .on_right_press(Message::Request(RequestMsg::TabMenuOpened(tab_id.clone())))
        .into();
    if menu_tab_id != Some(tab.id.as_str()) {
        return area;
    }
    menu::popover(
        area,
        Some(tab_menu(t, &tab_id)),
        Align::Start,
        Message::Request(RequestMsg::TabMenuClosed),
    )
}

/// The tab strip's right-click menu: work on this tab without switching to
/// it first.
fn tab_menu<'a>(t: &'a Tokens, tab_id: &str) -> Element<'a, Message> {
    use crate::message::TabCommand;
    let cmd = |label: &str, command| {
        Item::new(
            label,
            Message::Request(RequestMsg::TabBatch(tab_id.to_owned(), command)),
        )
    };
    let entries: Vec<Entry<'a, Message>> = vec![
        Item::new(
            t.tr("Close tab", "关闭当前标签"),
            Message::Request(RequestMsg::CloseTab(tab_id.to_owned())),
        )
        .icon(icons::close())
        .shortcut(shortcut("W"))
        .into(),
        cmd(t.tr("Close other tabs", "关闭其他标签"), TabCommand::Others).into(),
        cmd(t.tr("Close all tabs", "关闭所有标签"), TabCommand::All).into(),
        cmd(
            t.tr("Close tabs to the left", "关闭左侧标签"),
            TabCommand::Left,
        )
        .into(),
        cmd(
            t.tr("Close tabs to the right", "关闭右侧标签"),
            TabCommand::Right,
        )
        .into(),
        Entry::Separator,
        cmd(t.tr("Save all tabs", "保存所有标签"), TabCommand::SaveAll).into(),
        Item::new(
            t.tr("Duplicate tab", "复制标签页"),
            Message::Request(RequestMsg::DuplicateTab(tab_id.to_owned())),
        )
        .icon(icons::copy())
        .into(),
        Item::new(
            t.tr("Copy as cURL", "复制为 cURL"),
            Message::Request(RequestMsg::CopyTabCurl(tab_id.to_owned())),
        )
        .icon(icons::curl())
        .into(),
        Entry::Separator,
        cmd(
            t.tr("Force close other tabs", "强制关闭其他所有标签"),
            TabCommand::ForceOthers,
        )
        .styled(t.status.error, crate::ui::theme::UI_FONT)
        .into(),
        cmd(
            t.tr("Force close all tabs", "强制关闭所有标签"),
            TabCommand::ForceAll,
        )
        .styled(t.status.error, crate::ui::theme::UI_FONT)
        .into(),
    ];
    menu::panel(t, entries, TAB_MENU_WIDTH)
}

/// Show the route behind short labels without putting query values in the tooltip.
fn tab_hover_text(tab: &RequestTabState) -> String {
    let address = tab.url.trim().split(['?', '#']).next().unwrap_or_default();
    let address = rustman_core::secrets::redact_url(address);
    let cap = crate::consts::HOVER_TIP_BYTES;
    let url = crate::services::format::head_capped(&address, cap);
    let name = crate::services::format::head_capped(tab.display_name(), cap);
    if url.is_empty() {
        name.to_owned()
    } else {
        format!("{name}\n{} {url}", method_name(tab))
    }
}

fn close_button<'a>(id: &str, show_tooltip: bool, t: &'a Tokens) -> Element<'a, Message> {
    let x = button(container(icons::close().size(text_sm())).center(Length::Fill))
        .on_press(Message::Request(RequestMsg::CloseTab(id.to_owned())))
        .width(END_SLOT)
        .height(END_SLOT)
        .padding(0)
        .style(move |_, status| {
            let mut style = crate::ui::components::icon_button::style(t, status, false);
            style.border.radius = RADIUS_XS.into();
            style
        });
    if show_tooltip {
        tooltip(t, x, t.tr("Close", "关闭"), Some(shortcut("W")))
    } else {
        x.into()
    }
}

fn tab_style(t: &Tokens, active: bool) -> container::Style {
    container::Style {
        background: active.then_some(Background::Color(t.canvas)),
        text_color: Some(if active { t.text } else { t.text_muted }),
        ..Default::default()
    }
}

fn new_tab_button(t: &Tokens) -> Element<'_, Message> {
    // A right click reads the clipboard instead: a copied curl command
    // opens as its own request, without a tab switch or a paste step.
    let button = mouse_area(icon_button(
        t,
        icons::plus().size(ICON_LG),
        IconSize::Medium,
    ))
    .interaction(iced::mouse::Interaction::Pointer)
    .on_press(Message::Request(RequestMsg::NewTab))
    .on_right_press(Message::Request(RequestMsg::NewTabFromClipboard));
    tooltip(
        t,
        button,
        t.tr(
            "New request (right-click to paste from the clipboard)",
            "新建请求（右键从剪切板新建）",
        ),
        Some(shortcut("T")),
    )
}

fn open_tabs_menu<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let open = state.chrome.open_menu == Some(MenuId::OpenTabs);
    let trigger = icon_button_toggled(t, icons::chevron_down(), IconSize::Medium, open)
        .on_press(Message::App(AppMsg::MenuToggled(MenuId::OpenTabs)));
    let panel = open.then(|| {
        let entries: Vec<Entry<'a, Message>> = state
            .tabs
            .tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| {
                let method = on_baseline(
                    method_label(
                        &method_text(tab),
                        text_caption(),
                        t.on_raised.methods.for_method(method_name(tab)),
                    ),
                    baseline_shift(text_sm() + 1.0, Face::Regular, text_caption(), Face::Mono),
                );
                Item::new(
                    tab.display_name(),
                    Message::Request(RequestMsg::SwitchTab(i)),
                )
                .lead(method)
                .dot(has_unsaved_changes(tab).then_some(t.on_raised.text_muted))
                .checked(i == state.tabs.active)
                .into()
            })
            .collect();
        menu::panel(t, entries, MENU_WIDTH)
    });
    tooltip(
        t,
        menu::popover(
            trigger,
            panel,
            Align::End,
            Message::App(AppMsg::MenuDismissed),
        ),
        t.tr("All open tabs", "所有打开的标签页"),
        None,
    )
}

fn compact_search(t: &Tokens, collapsed: bool) -> Element<'_, Message> {
    let open = Message::Palette(PaletteMsg::Open);
    if collapsed {
        return tooltip(
            t,
            icon_button(t, icons::search(), IconSize::Medium).on_press(open),
            t.tr("Search or run command", "搜索或运行命令"),
            Some(shortcut("K")),
        );
    }
    let field = button(
        row![
            container(icons::search().size(text_md() + 1.0)).center(ICON_LG),
            text(t.tr("Search or run command", "搜索或运行命令")).size(text_sm()),
            Space::new().width(Length::Fill),
            kbd(t, KeyCap::Text(PALETTE_KEYS), Surface::Canvas),
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center)
        .height(Length::Fill),
    )
    .on_press(open)
    .width(SEARCH_WIDTH)
    .height(CONTROL_MD)
    .padding(Padding {
        left: SPACE_MD,
        right: SPACE_XS - 1.0,
        ..Padding::ZERO
    })
    .style(move |_, status| super::title_bar::search_style(t, status));
    container(field)
        .padding(Padding {
            left: SPACE_MD,
            ..Padding::ZERO
        })
        .into()
}

#[cfg(target_os = "macos")]
const PALETTE_KEYS: &str = "Cmd K";
#[cfg(not(target_os = "macos"))]
const PALETTE_KEYS: &str = "Ctrl K";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::sidebar::collections::{method_column, short_method};

    fn tab_with_url(url: &str) -> RequestTabState {
        let mut tab = RequestTabState::new();
        tab.url = url.to_owned();
        tab
    }

    #[test]
    fn websocket_tabs_are_labelled_ws_not_a_method() {
        for url in [
            "ws://localhost:8080",
            "WSS://UPPER.example.com",
            "  wss://x.example.com",
        ] {
            assert_eq!(method_text(&tab_with_url(url)), "WS", "{url}");
        }
        assert_eq!(
            method_text(&tab_with_url("https://example.com/wss://nested")),
            "GET"
        );
    }

    #[test]
    fn names_follow_the_last_path_segment_until_the_user_names_the_tab() {
        let mut tab = tab_with_url("https://api.example.com/用户/getUserInfo/?id=3#details");
        assert_eq!(tab.display_name(), "getUserInfo");
        assert!(!tab_hover_text(&tab).contains("id=3"));
        tab.title = "List users".to_owned();
        assert_eq!(tab.display_name(), "List users");
        tab.saved_as = Some(("col".to_owned(), "req".to_owned()));
        assert_eq!(tab.display_name(), "List users");
        assert_eq!(tab_with_url("").display_name(), "New Request");
        assert_eq!(
            tab_with_url("https://u:p@host.test/?key=x").display_name(),
            "host.test"
        );
        assert_eq!(tab_with_url("{{base}}/用户/").display_name(), "用户");
    }

    #[test]
    fn tabs_are_between_100_and_180_px_wide() {
        let short = tab_geometry(20.0, 10.0).0;
        let long = tab_geometry(20.0, 900.0).0;
        assert!((short - TAB_MIN).abs() < f32::EPSILON);
        assert!((long - TAB_MAX).abs() < f32::EPSILON);
        let (mid, budget) = tab_geometry(20.0, 60.0);
        assert!(mid > TAB_MIN && mid < TAB_MAX);
        assert!(
            (budget - 60.0).abs() < 1e-3,
            "a title that fits keeps its width"
        );
    }

    #[test]
    fn long_titles_are_cut_to_fit_and_labels_refresh_only_on_change() {
        let mut tabs = TabManager::default();
        tabs.tabs[0].url = format!("https://api.example.com/{}", "segment".repeat(20));
        sync_strip_labels(&mut tabs);
        let label = tabs.tabs[0].strip_label.clone();
        assert!(label.cut && label.text.ends_with('…'));
        assert!((label.width - TAB_MAX).abs() < f32::EPSILON);
        sync_strip_labels(&mut tabs);
        assert_eq!(
            tabs.tabs[0].strip_label, label,
            "unchanged inputs keep the label"
        );
        tabs.tabs[0].url = "https://a.io".to_owned();
        sync_strip_labels(&mut tabs);
        assert_eq!(tabs.tabs[0].strip_label.text, "a.io");
    }

    #[test]
    fn font_scale_remeasures_cached_tab_widths() {
        let mut tabs = TabManager::default();
        tabs.tabs[0].url = "https://test.dev".into();
        sync_strip_labels(&mut tabs);
        let before = tabs.tabs[0].strip_label.width;
        let old_scale = crate::ui::theme::font_scale();
        crate::ui::theme::set_font_scale(1.25);
        sync_strip_labels(&mut tabs);
        crate::ui::theme::set_font_scale(old_scale);
        assert!(tabs.tabs[0].strip_label.width > before);
    }

    #[test]
    fn revealing_scrolls_only_as_far_as_needed() {
        let widths = [150.0, 150.0, 150.0, 150.0];
        assert_eq!(
            reveal_offset(&widths, 0, 300.0, 0.0),
            None,
            "already visible"
        );
        assert_eq!(
            reveal_offset(&widths, 3, 300.0, 0.0),
            Some(300.0),
            "off the right edge"
        );
        assert_eq!(
            reveal_offset(&widths, 0, 300.0, 200.0),
            Some(0.0),
            "off the left edge"
        );
        assert_eq!(
            reveal_offset(&widths, 1, 300.0, 100.0),
            None,
            "fully inside"
        );
        assert_eq!(reveal_offset(&widths, 9, 300.0, 0.0), None, "no such tab");
    }

    #[test]
    fn active_tab_joins_the_editor_and_keeps_the_primary_fill_for_send() {
        for idx in 0..crate::ui::theme::THEMES.len() {
            let t = Tokens::for_theme(idx);
            let active = tab_style(t, true);
            assert_eq!(active.background, Some(Background::Color(t.canvas)));
            assert_eq!(active.text_color, Some(t.text));
            assert_ne!(t.canvas, t.rail);
            assert_ne!(t.canvas, t.accent_fill);
            assert_eq!(tab_style(t, false).background, None);
        }
    }

    #[test]
    fn unsaved_means_edited_or_never_saved() {
        let mut tab = tab_with_url("https://a.io");
        assert!(
            has_unsaved_changes(&tab),
            "a typed URL that was never saved"
        );
        tab.saved_as = Some(("c".to_owned(), "r".to_owned()));
        assert!(!has_unsaved_changes(&tab));
        tab.modified = true;
        assert!(has_unsaved_changes(&tab));
        assert!(
            !has_unsaved_changes(&RequestTabState::new()),
            "a blank new tab"
        );
    }

    #[test]
    fn the_open_tabs_menu_fits_every_method_with_a_gap() {
        for method in crate::domain::request::HttpMethod::all() {
            let label =
                Measured::new(short_method(method.as_str()), text_caption(), Face::Mono).width();
            assert!(
                method_column() >= label + SPACE_MD,
                "{} leaves {:.1}px",
                method.as_str(),
                method_column() - label
            );
        }
    }
}

#[cfg(test)]
mod tab_menu_tests {
    use super::*;
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::{Id, Operation};
    use iced::{Pixels, Rectangle};
    use iced_runtime::user_interface::{Cache, UserInterface};

    use crate::app::AppState;
    use crate::test_support::TempDir;
    use crate::ui::layout::sync_strip_labels;

    /// Every text drawn in one frame, menus included: menu items live in
    /// an overlay, which `operate` walks after the base tree.
    #[derive(Default)]
    struct Texts(Vec<String>);

    impl Operation for Texts {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn text(&mut self, _id: Option<&Id>, _bounds: Rectangle, text: &str) {
            self.0.push(text.to_owned());
        }
    }

    fn window_texts(state: &AppState) -> Vec<String> {
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::UI_FONT,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(
            crate::ui::layout::view(state),
            iced::Size::new(1280.0, 800.0),
            Cache::default(),
            &mut renderer,
        );
        let mut texts = Texts::default();
        ui.operate(&renderer, &mut texts);
        texts.0
    }

    fn two_tabs(name: &str) -> (TempDir, AppState) {
        let dir = TempDir::new(name);
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state
            .tabs
            .active_tab_mut()
            .set_url("https://first.test/a".into());
        state.tabs.new_tab();
        state
            .tabs
            .active_tab_mut()
            .set_url("https://second.test/b".into());
        // The strip's labels are the reducer's job; a test that sets URLs
        // directly has to rebuild them itself.
        sync_strip_labels(&mut state.tabs);
        (dir, state)
    }

    /// The left edge of the first tab's label, as laid out.
    fn first_label(state: &AppState) -> Rectangle {
        #[derive(Default)]
        struct Labels(Vec<Rectangle>);

        impl Operation for Labels {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
                operate(self);
            }

            fn text(&mut self, _id: Option<&Id>, bounds: Rectangle, text: &str) {
                if text == "a" {
                    self.0.push(bounds);
                }
            }
        }

        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::UI_FONT,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(
            crate::ui::layout::view(state),
            iced::Size::new(1280.0, 800.0),
            Cache::default(),
            &mut renderer,
        );
        let mut labels = Labels::default();
        ui.operate(&renderer, &mut labels);
        labels
            .0
            .into_iter()
            .next()
            .expect("the first tab's label is on screen")
    }

    fn click_tab(state: &AppState, at: iced::Point, button: iced::mouse::Button) -> Vec<Message> {
        use iced::mouse;
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::UI_FONT,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(
            crate::ui::layout::view(state),
            iced::Size::new(1280.0, 800.0),
            Cache::default(),
            &mut renderer,
        );
        let mut messages = Vec::new();
        let press = iced::Event::Mouse(mouse::Event::ButtonPressed(button));
        let release = iced::Event::Mouse(mouse::Event::ButtonReleased(button));
        let _ = ui.update(
            &[press, release],
            mouse::Cursor::Available(at),
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
        messages
    }

    #[test]
    fn dragging_draws_between_slots_without_rebuilding_and_releases_outside() {
        use iced::time::{Duration, Instant};
        use iced::{Event, Point, mouse, window};
        use iced_runtime::user_interface::State;

        let (_dir, mut state) = two_tabs("tab-drag-frames");
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::UI_FONT,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let size = iced::Size::new(500.0, TAB_STRIP_HEIGHT);
        let mut ui = UserInterface::build(
            strip_tabs(&state, state.tokens()),
            size,
            Cache::default(),
            &mut renderer,
        );
        let mut messages = Vec::new();
        let cursor = |x, y| mouse::Cursor::Available(Point::new(x, y));
        let mut clipboard = iced::advanced::clipboard::Null;
        let _ = ui.update(
            &[Event::Mouse(mouse::Event::ButtonPressed(
                mouse::Button::Left,
            ))],
            cursor(30.0, 14.0),
            &mut renderer,
            &mut clipboard,
            &mut messages,
        );
        assert!(
            matches!(
                messages.as_slice(),
                [Message::Request(RequestMsg::TabPressed(0))]
            ),
            "{messages:?}"
        );
        let cache = ui.into_cache();
        messages.clear();
        state.tabs.switch_to(0);
        let mut ui = UserInterface::build(
            strip_tabs(&state, state.tokens()),
            size,
            cache,
            &mut renderer,
        );
        let mut frames = Vec::new();
        for x in [50.0, 75.0, 180.0] {
            let pointer = cursor(x, 14.0);
            let _ = ui.update(
                &[Event::Mouse(mouse::Event::CursorMoved {
                    position: Point::new(x, 14.0),
                })],
                pointer,
                &mut renderer,
                &mut clipboard,
                &mut messages,
            );
            let redraw = Event::Window(window::Event::RedrawRequested(
                Instant::now() + Duration::from_secs(1),
            ));
            let (status, _) = ui.update(
                &[redraw],
                pointer,
                &mut renderer,
                &mut clipboard,
                &mut messages,
            );
            assert!(matches!(
                status,
                State::Updated {
                    redraw_request: window::RedrawRequest::Wait,
                    has_layout_changed: false,
                    ..
                }
            ));
            assert!(messages.is_empty(), "{messages:?}");
            ui.draw(
                &mut renderer,
                &crate::ui::theme::Palette::iced_theme(),
                &iced::advanced::renderer::Style {
                    text_color: state.tokens().text,
                },
                pointer,
            );
            frames.push(renderer.screenshot(
                iced::Size::new(500, TAB_STRIP_HEIGHT as u32),
                1.0,
                iced::Color::BLACK,
            ));
        }
        // The active marker moves by exactly the pointer delta within one slot.
        assert_ne!(&frames[0][30 * 4..31 * 4], &frames[1][30 * 4..31 * 4]);
        assert_eq!(&frames[0][30 * 4..31 * 4], &frames[1][55 * 4..56 * 4]);
        // Neighbouring text must stay behind the moving card.
        let width = state.tabs.tabs[0].strip_label.width as usize;
        for y in 5..TAB_STRIP_HEIGHT as usize - 5 {
            let card = |x| ((y * 500 + x + 6) * 4)..((y * 500 + x + width - 6) * 4);
            assert_eq!(&frames[0][card(20)], &frames[1][card(45)], "row {y}");
        }
        let _ = ui.update(
            &[Event::Mouse(mouse::Event::ButtonReleased(
                mouse::Button::Left,
            ))],
            cursor(180.0, 100.0),
            &mut renderer,
            &mut clipboard,
            &mut messages,
        );
        assert!(
            matches!(messages.as_slice(), [Message::Request(RequestMsg::TabDropped { id, to: 1 })] if id == &state.tabs.tabs[0].id),
            "{messages:?}"
        );
    }

    #[test]
    fn clicking_the_hover_close_button_targets_the_unsaved_tab_without_selecting_it() {
        let (_dir, state) = two_tabs("close-hover");
        let label = first_label(&state);
        let at = iced::Point::new(
            label.x + label.width + SPACE_MD + END_SLOT / 2.0,
            label.y + label.height / 2.0,
        );
        let messages = click_tab(&state, at, iced::mouse::Button::Left);
        assert!(
            messages.iter().any(|m| matches!(m,
                Message::Request(RequestMsg::CloseTab(id)) if id == &state.tabs.tabs[0].id
            )),
            "{messages:?}"
        );
        assert!(
            !messages
                .iter()
                .any(|m| matches!(m, Message::Request(RequestMsg::TabPressed(_))))
        );
    }

    /// A right press on a tab asks for its menu, and the menu then draws.
    #[test]
    fn a_right_press_on_a_tab_opens_its_menu() {
        let (_dir, mut state) = two_tabs("tab-menu-press");
        let target = state.tabs.tabs[0].id.clone();
        let label = first_label(&state);
        let at = iced::Point::new(label.x + 4.0, label.y + label.height / 2.0);
        let messages = click_tab(&state, at, iced::mouse::Button::Right);
        assert!(
            messages.iter().any(|m| matches!(m, crate::message::Message::Request(RequestMsg::TabMenuOpened(id)) if id == &target)),
            "the first tab's menu was asked for: {messages:?}"
        );
        assert!(
            !messages.iter().any(|m| matches!(
                m,
                crate::message::Message::Request(RequestMsg::SwitchTab(_))
            )),
            "a right press never switches tabs: {messages:?}"
        );
        // What the reducer does with that message is the menu's state; the
        // frame test below draws it.
        state.chrome.tab_menu = Some(target);
        let texts = window_texts(&state);
        assert!(texts.iter().any(|t| t == "Duplicate tab"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Copy as cURL"), "{texts:?}");
        for label in [
            "Close tab",
            "Close other tabs",
            "Close all tabs",
            "Save all tabs",
            "Force close other tabs",
            "Force close all tabs",
        ] {
            assert!(texts.iter().any(|s| s == label), "{label}: {texts:?}");
        }
    }

    /// The strip's context menu is drawn only for the tab it was opened on.
    #[test]
    fn the_strip_menu_shows_on_the_tab_it_was_opened_for() {
        let (_dir, mut state) = two_tabs("tab-menu-frame");
        let idle = window_texts(&state);
        assert!(
            !idle.iter().any(|t| t == "Duplicate tab"),
            "no menu before a right press: {idle:?}"
        );

        state.chrome.tab_menu = Some(state.tabs.tabs[0].id.clone());
        let open = window_texts(&state);
        assert!(open.iter().any(|t| t == "Duplicate tab"), "{open:?}");
        assert!(open.iter().any(|t| t == "Copy as cURL"), "{open:?}");
    }

    /// With tabs overflowing, the new-request button is pinned outside the
    /// scroller: a click where it sits still starts a request, where the old
    /// in-scroller button had already scrolled off the right edge.
    #[test]
    fn the_new_tab_button_stays_visible_when_tabs_overflow() {
        use iced::advanced::widget::operation::Scrollable;

        #[derive(Default)]
        struct Scroller(Option<Rectangle>);

        impl Operation for Scroller {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
                operate(self);
            }

            fn scrollable(
                &mut self,
                id: Option<&Id>,
                bounds: Rectangle,
                _content_bounds: Rectangle,
                _translation: iced::Vector,
                _state: &mut dyn Scrollable,
            ) {
                if id.is_some_and(|id| id == &Id::new(TAB_STRIP_ID)) {
                    self.0 = Some(bounds);
                }
            }
        }

        let (_dir, mut state) = two_tabs("tab-strip-overflow");
        for i in 0..12 {
            state.tabs.new_tab();
            state
                .tabs
                .active_tab_mut()
                .set_url(format!("https://overflow{i}.test/{}", "segment/".repeat(8)));
        }
        sync_strip_labels(&mut state.tabs);

        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::UI_FONT,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(
            crate::ui::layout::view(&state),
            iced::Size::new(1280.0, 800.0),
            Cache::default(),
            &mut renderer,
        );
        let mut scroller = Scroller::default();
        ui.operate(&renderer, &mut scroller);
        let strip = scroller.0.expect("the tab strip scroller is laid out");
        assert!(
            strip.width < 12.0 * TAB_MIN,
            "the tabs overflow the strip: {strip:?}"
        );
        assert!(
            strip.width > 500.0,
            "the scroller fills the strip, so the button sits outside it: {strip:?}"
        );

        // The row is scroller, gap, new-request button, open-tabs menu.
        let button = iced::Point::new(
            strip.x + strip.width + SPACE_XS + CONTROL_MD / 2.0,
            strip.y + strip.height / 2.0,
        );
        let press =
            iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left));
        let release = iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
            iced::mouse::Button::Left,
        ));
        let mut messages = Vec::new();
        let _ = ui.update(
            &[press, release],
            iced::mouse::Cursor::Available(button),
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, crate::message::Message::Request(RequestMsg::NewTab))),
            "the new-request button is clickable past the overflowing tabs: {messages:?}"
        );
    }

    #[test]
    fn a_tab_menu_suppresses_title_tooltips_across_the_strip() {
        use iced::advanced::widget::Tree;

        fn contains_tooltip(tree: &Tree, tag: iced::advanced::widget::tree::Tag) -> bool {
            tree.tag == tag
                || tree
                    .children
                    .iter()
                    .any(|child| contains_tooltip(child, tag))
        }

        let (_dir, mut state) = two_tabs("tab-menu-tooltip");
        for tab in &mut state.tabs.tabs {
            tab.title = "Saved request".to_owned();
            tab.saved_as = Some(("collection".to_owned(), tab.id.clone()));
        }
        sync_strip_labels(&mut state.tabs);
        let tokens = state.tokens();
        let sample: Element<'_, Message> = tooltip(tokens, Space::new(), "Tooltip", None);
        let tooltip_tag = sample.as_widget().tag();
        let opened = state.tabs.tabs[0].id.as_str();

        for (index, tab) in state.tabs.tabs.iter().enumerate() {
            let idle = Tree::new(tab_view(tab, false, None, tokens));
            let open = Tree::new(tab_view(tab, false, Some(opened), tokens));
            assert!(
                contains_tooltip(&idle, tooltip_tag),
                "tab {index} normally offers a tooltip"
            );
            assert!(
                !contains_tooltip(&open, tooltip_tag),
                "tab {index} has no tooltip while the menu is open"
            );
        }
    }
}

#[cfg(test)]
mod tab_label_tests {
    use super::*;

    fn label_for(url: &str) -> String {
        let mut tab = RequestTabState::new();
        tab.set_url(url.to_owned());
        tab.display_name().to_owned()
    }

    #[test]
    fn non_ascii_urls_never_panic() {
        for url in ["日本", "дом", "日本語のパス", "é", "🦀🦀"] {
            assert_eq!(label_for(url), url);
        }
    }

    #[test]
    fn schemes_are_trimmed() {
        assert_eq!(label_for("https://x.io/a"), "a");
        assert_eq!(label_for("WSS://x.io"), "x.io");
        assert_eq!(label_for("https://日本.jp"), "日本.jp");
    }
}

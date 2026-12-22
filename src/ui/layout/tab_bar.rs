//! The open-request tab strip: 100–180 px tabs (method, title, close or
//! unsaved dot), the new-request button, an overflow fade, and the
//! open-tabs menu. The active tab opens into the page below it.

use std::hash::{Hash, Hasher};

use iced::widget::{
    Space, button, column, container, hover, mouse_area, row, scrollable, stack, text,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, gradient};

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
    CONTROL_MD, HAIRLINE, ICON_LG, MONO, RADIUS_XS, SPACE_LG, SPACE_MD, SPACE_XL, SPACE_XS,
    TAB_STRIP_HEIGHT, Tokens, text_caption, text_md, text_sm,
};
use crate::ui::tree_label::{Face, Measured, baseline_shift, on_baseline};

/// Widget id of the strip's scrollable, so the active tab can be revealed.
pub const TAB_STRIP_ID: &str = "tab-strip";

const TAB_MIN: f32 = 100.0;
const TAB_MAX: f32 = 180.0;
/// Space a tab spends besides its title: padding, the method, the gap and
/// the 20 px close/dot slot, plus its two side borders.
const PAD_LEFT: f32 = SPACE_LG;
const PAD_RIGHT: f32 = SPACE_XS + 2.0;
const END_SLOT: f32 = 20.0;
/// Width of the fade over the strip's right edge when tabs overflow.
const FADE: f32 = SPACE_XL + SPACE_MD;
/// Width of the tab-strip search when native decorations are on.
const SEARCH_WIDTH: f32 = 220.0;
/// Below this window width the tab-strip search collapses to an icon.
const SEARCH_COLLAPSE_BELOW: f32 = 1100.0;
const MENU_WIDTH: f32 = 400.0;
/// The tab strip's context menu, wide enough for its two items.
const TAB_MENU_WIDTH: f32 = 200.0;

/// What a tab is called: a saved request's name, else its URL without the
/// scheme (which is the same on every tab), else its title.
pub(crate) fn tab_label(tab: &RequestTabState) -> &str {
    let url = tab.url.trim();
    if is_named(tab) || url.is_empty() {
        return tab.title.as_str();
    }
    for scheme in ["https://", "http://", "wss://", "ws://"] {
        // `get` rather than slicing: the URL is user text, and a byte index
        // can land inside a multi-byte character.
        if url.len() > scheme.len()
            && url
                .get(..scheme.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(scheme))
        {
            return &url[scheme.len()..];
        }
    }
    url
}

/// A saved request the user named (saving keeps "New Request" otherwise).
fn is_named(tab: &RequestTabState) -> bool {
    let title = tab.title.trim();
    tab.saved_as.is_some() && !title.is_empty() && title != "New Request"
}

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
    (tab_label(tab), method_text(tab)).hash(&mut h);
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
        let title = Measured::new(tab_label(tab), text_sm(), Face::Regular);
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
    stack![
        base,
        strip.padding(Padding {
            right: SPACE_MD,
            ..Padding::ZERO
        })
    ]
    .width(Length::Fill)
    .into()
}

/// The scrolling row of tabs, with a fade over the right edge while it
/// overflows. The new-request button lives outside this scroller (see
/// `multi_tab_bar`) except on the start screen, where a single pristine tab
/// can never overflow it.
fn strip_tabs<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let content_width: f32 = state
        .tabs
        .tabs
        .iter()
        .map(|tab| tab.strip_label.width)
        .sum::<f32>();
    iced::widget::responsive(move |size| {
        let mut tabs = row![].height(TAB_STRIP_HEIGHT).align_y(Alignment::Center);
        if !state.tabs.shows_start() {
            let menu_tab_id = state.chrome.tab_menu.as_deref();
            for (i, tab) in state.tabs.tabs.iter().enumerate() {
                tabs = tabs.push(tab_view(tab, i, i == state.tabs.active, menu_tab_id, t));
            }
        } else {
            tabs = tabs
                .push(Space::new().width(SPACE_XS))
                .push(new_tab_button(t));
        }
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
        let scroller = crate::ui::widgets::wheel_horizontal::wheel_horizontal(scroller);
        // The strip itself hears the press, the moves and the release: a
        // tab's own area only reports the press, which is also the click
        // that switches to it, and dragging must keep working past its edge.
        let dragging = state.chrome.tab_drag.is_some_and(|drag| drag.dragging);
        let scroller: Element<'a, Message> = mouse_area(scroller)
            .on_move(|p| Message::Request(RequestMsg::TabDragMoved(p.x)))
            .on_release(Message::Request(RequestMsg::TabDragReleased))
            .interaction(if dragging {
                iced::mouse::Interaction::Grabbing
            } else {
                iced::mouse::Interaction::None
            })
            .into();
        let strip = state.chrome.strip;
        let left = strip.offset > 0.5;
        let right = content_width - strip.offset > size.width + 0.5;
        if !(left || right) {
            return scroller;
        }
        let mut layers = stack![scroller];
        if left {
            layers = layers.push(
                container(fade(t, false))
                    .width(Length::Fill)
                    .align_x(Alignment::Start),
            );
        }
        if right {
            layers = layers.push(
                container(fade(t, true))
                    .width(Length::Fill)
                    .align_x(Alignment::End),
            );
        }
        layers.into()
    })
    .into()
}

/// A fade over one edge of the strip; `rightward` fades toward the right.
fn fade(t: &Tokens, rightward: bool) -> Element<'_, Message> {
    let (from, to) = (Color { a: 0.0, ..t.canvas }, t.canvas);
    let (start, end) = if rightward { (from, to) } else { (to, from) };
    container(Space::new().width(FADE).height(TAB_STRIP_HEIGHT - HAIRLINE))
        .style(move |_| container::Style {
            background: Some(Background::Gradient(
                gradient::Linear::new(std::f32::consts::FRAC_PI_2)
                    .add_stop(0.0, start)
                    .add_stop(1.0, end)
                    .into(),
            )),
            ..Default::default()
        })
        .into()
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
    index: usize,
    active: bool,
    menu_tab_id: Option<&str>,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let label = &tab.strip_label;
    // A tooltip from this tab or a neighbor can cover the tab menu.
    let show_tooltip = menu_tab_id.is_none();
    // The active tab is filled with the primary button's color, so its
    // contents switch to the text meant for that fill.
    let method_color = if active {
        t.on_accent
    } else {
        t.method_color(method_name(tab))
    };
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
            t.on_accent
        } else {
            t.text_muted
        }))
        .center(END_SLOT)
        .into()
    } else if active {
        close_button(&tab.id, show_tooltip, active, t)
    } else {
        Space::new().width(END_SLOT).into()
    };
    let body = hover(
        content(rest),
        content(close_button(&tab.id, show_tooltip, active, t)),
    );
    let card = container(body)
        .width(label.width)
        .height(TAB_STRIP_HEIGHT)
        .style(move |_| tab_style(t, active, index == 0));
    let card: Element<'a, Message> = if show_tooltip && (label.cut || is_named(tab)) {
        tooltip(t, card, tab_hover_text(tab), None)
    } else {
        card.into()
    };
    let tab_id = tab.id.clone();
    let area: Element<'a, Message> = mouse_area(card)
        .on_press(Message::Request(RequestMsg::TabPressed(index)))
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
    let entries: Vec<Entry<'a, Message>> = vec![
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
    ];
    menu::panel(t, entries, TAB_MENU_WIDTH)
}

/// The full title, and for a named request the URL it points at.
fn tab_hover_text(tab: &RequestTabState) -> String {
    let url = crate::services::format::head_capped(tab.url.trim(), crate::consts::HOVER_TIP_BYTES);
    if is_named(tab) && !url.is_empty() {
        format!("{}\n{} {url}", tab.title, method_text(tab))
    } else {
        tab_label(tab).to_owned()
    }
}

fn close_button<'a>(
    id: &str,
    show_tooltip: bool,
    active: bool,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let x = button(container(icons::close().size(text_sm())).center(Length::Fill))
        .on_press(Message::Request(RequestMsg::CloseTab(id.to_owned())))
        .width(END_SLOT)
        .height(END_SLOT)
        .padding(0)
        .style(move |_, status| {
            use iced::widget::button::Status;
            let mut style = crate::ui::components::icon_button::style(t, status, false);
            if active {
                // On the accent fill the muted icon and dark hover tint would
                // disappear; use the fill's text color and a light tint.
                let hovered = matches!(status, Status::Hovered | Status::Pressed);
                style.background = hovered.then_some(Background::Color(Color {
                    a: 0.16,
                    ..t.on_accent
                }));
                style.text_color = t.on_accent;
            }
            style.border.radius = RADIUS_XS.into();
            style
        });
    if show_tooltip {
        tooltip(t, x, t.tr("Close", "关闭"), Some(shortcut("W")))
    } else {
        x.into()
    }
}

/// The active tab wears the primary button's fill, so it reads as selected
/// in every theme; inactive tabs stay flat. Its side border shares the fill
/// so no hairline cuts through it.
fn tab_style(t: &Tokens, active: bool, first: bool) -> container::Style {
    container::Style {
        background: active.then_some(Background::Color(t.accent_fill)),
        text_color: Some(if active { t.on_accent } else { t.text_muted }),
        border: Border::default(),
        shadow: iced::Shadow::default(),
        snap: true,
    }
    .border(if active && !first {
        Border {
            color: t.accent_fill,
            width: HAIRLINE,
            radius: 0.0.into(),
        }
    } else {
        Border::default()
    })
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
                Item::new(tab_label(tab), Message::Request(RequestMsg::SwitchTab(i)))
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
    fn tab_label_prefers_saved_name_then_schemeless_url() {
        let mut tab = tab_with_url("https://api.example.com/users");
        assert_eq!(tab_label(&tab), "api.example.com/users");
        tab.title = "List users".to_owned();
        tab.saved_as = Some(("col".to_owned(), "req".to_owned()));
        assert_eq!(tab_label(&tab), "List users");
        assert_eq!(tab_label(&tab_with_url("")), "New Request");
        let mut unnamed = tab_with_url("https://api.example.com/orders");
        unnamed.saved_as = Some(("col".to_owned(), "req".to_owned()));
        assert_eq!(tab_label(&unnamed), "api.example.com/orders");
        assert_eq!(tab_label(&tab_with_url("https://")), "https://");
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
        tabs.tabs[0].url = format!("https://api.example.com/{}", "segment/".repeat(20));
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

    /// The selected tab has to stand out in every theme: it wears the same
    /// fill as the Send button and the text color meant for that fill.
    #[test]
    fn the_active_tab_wears_the_primary_fill_in_every_theme() {
        for idx in 0..crate::ui::theme::THEMES.len() {
            let t = Tokens::for_theme(idx);
            let active = tab_style(t, true, false);
            assert_eq!(
                active.background,
                Some(Background::Color(t.accent_fill)),
                "theme {idx} background"
            );
            assert_eq!(active.text_color, Some(t.on_accent), "theme {idx} text");
            assert_eq!(
                active.border.color, t.accent_fill,
                "theme {idx} side border"
            );
            assert_eq!(
                tab_style(t, false, false).background,
                None,
                "theme {idx} idle"
            );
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
                if text.starts_with("first.test") {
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

    fn right_press(state: &AppState, at: iced::Point) -> Vec<crate::message::Message> {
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
        let press = iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right));
        let _ = ui.update(
            &[press],
            mouse::Cursor::Available(at),
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
        messages
    }

    /// A right press on a tab asks for its menu, and the menu then draws.
    #[test]
    fn a_right_press_on_a_tab_opens_its_menu() {
        let (_dir, mut state) = two_tabs("tab-menu-press");
        let target = state.tabs.tabs[0].id.clone();
        let label = first_label(&state);
        let at = iced::Point::new(label.x + 4.0, label.y + label.height / 2.0);
        let messages = right_press(&state, at);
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
            let idle = Tree::new(tab_view(tab, index, false, None, tokens));
            let open = Tree::new(tab_view(tab, index, false, Some(opened), tokens));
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
        tab_label(&tab).to_owned()
    }

    #[test]
    fn non_ascii_urls_never_panic() {
        for url in ["日本", "дом", "日本語のパス", "ws:/日", "é", "🦀🦀"] {
            assert_eq!(label_for(url), url);
        }
    }

    #[test]
    fn schemes_are_trimmed() {
        assert_eq!(label_for("https://x.io/a"), "x.io/a");
        assert_eq!(label_for("WSS://x.io"), "x.io");
        assert_eq!(label_for("https://日本.jp"), "日本.jp");
    }
}

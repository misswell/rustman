use iced::border::Radius;
use iced::theme::Mode;
use iced::widget::{Space, column, container, row, stack, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, Shadow};

use crate::app::AppState;
use crate::message::{AppMsg, MenuId, Message, SettingsMsg};
use crate::ui::components::menu::{self, Align, Item};
use crate::ui::icons;
use crate::ui::theme::{
    CLIENT_COUNT, CONTROL_LG, CONTROL_MD, CONTROL_SM, Density, FONT_SCALE_LEVELS, HAIRLINE,
    ICON_SM, ORIGINAL_THEME_COUNT, RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_XS, THEMES, Tokens, UiFont,
    text_caption, text_sm, theme_variant,
};

use super::{body_text, hint, rule};

// Three columns at the regular dialog width, fewer when zoomed in.
const MAX_CELL_WIDTH: f32 = 286.0;
const GAP: f32 = SPACE_LG;
const PREVIEW_HEIGHT: f32 = 54.0;
const PREVIEW_RAIL: f32 = 10.0;
const PREVIEW_SIDEBAR: f32 = 34.0;
const PREVIEW_URL: f32 = 12.0;
const PREVIEW_SEND: f32 = 18.0;
const BAR: f32 = 3.0;
const BAR_RADIUS: f32 = 2.0;
const SMALL_RADIUS: f32 = 3.0;
/// Interface zoom levels offered by the menu.
pub const ZOOM_LEVELS: [f64; 8] = [0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
const ZOOM_MENU_WIDTH: f32 = 120.0;
const FONT_FAMILY_MENU_WIDTH: f32 = 140.0;
const FONT_SIZE_MENU_WIDTH: f32 = 170.0;

pub fn view<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let mode = if state.follow_system {
        Mode::None
    } else if t.dark {
        Mode::Dark
    } else {
        Mode::Light
    };
    let modes = [
        (t.tr("Light", "亮色"), Mode::Light),
        (t.tr("Dark", "暗色"), Mode::Dark),
        (t.tr("System", "跟随系统"), Mode::None),
    ]
    .map(|(label, value)| (label, mode == value, SettingsMsg::ThemeModeChanged(value)));
    let densities = [
        (t.tr("Compact", "紧凑"), Density::Compact),
        (t.tr("Standard", "标准"), Density::Standard),
        (t.tr("Spacious", "宽松"), Density::Spacious),
    ]
    .map(|(label, value)| {
        (
            label,
            state.density == value,
            SettingsMsg::DensityChanged(value),
        )
    });
    let layouts = [
        (
            t.tr("Side by side", "左右排列"),
            state.horizontal_layout,
            SettingsMsg::LayoutDirectionToggled,
        ),
        (
            t.tr("Stacked", "上下排列"),
            !state.horizontal_layout,
            SettingsMsg::LayoutDirectionToggled,
        ),
    ];
    let field = |label, control: Element<'a, Message>| {
        column![hint(t, label), control]
            .spacing(SPACE_XS)
            .width(Length::Fill)
    };
    let clients = (ORIGINAL_THEME_COUNT..ORIGINAL_THEME_COUNT + CLIENT_COUNT)
        .map(|index| theme_variant(index, 0, t.dark));
    let originals = THEMES
        .iter()
        .take(ORIGINAL_THEME_COUNT)
        .enumerate()
        .filter_map(|(i, spec)| (spec.dark == t.dark).then_some(i));
    let current = THEMES.get(state.theme_idx).map_or("", |spec| spec.name);
    let title = match current.rsplit_once(' ') {
        Some((family, "Light")) => format!("{family} {}", t.tr("Light", "亮色")),
        Some((family, "Dark")) => format!("{family} {}", t.tr("Dark", "暗色")),
        _ => current.to_owned(),
    };
    let cards = clients
        .chain(originals)
        .map(|index| theme_card(t, index, index == state.theme_idx));
    column![
        choices(t, t.tr("Color mode", "颜色模式"), modes),
        grid([
            field(t.tr("Interface font", "界面字体"), font_family(state, t)).into(),
            field(t.tr("Font size", "字号"), font_size(state, t)).into(),
            field(t.tr("Interface zoom", "界面缩放"), zoom(state, t)).into(),
        ]),
        choices(t, t.tr("Density", "界面密度"), densities),
        column![
            choices(t, t.tr("Request and response", "请求与响应"), layouts),
            hint(
                t,
                t.tr(
                    "Narrow workspaces stack the panes automatically.",
                    "工作区较窄时自动上下排列，变宽后恢复。"
                )
            ),
        ]
        .spacing(SPACE_XS),
        rule(t),
        row![
            body_text(t, t.tr("Theme", "主题")).font(crate::ui::theme::UI_FONT_MEDIUM),
            Space::new().width(Length::Fill),
            hint(t, title)
        ]
        .align_y(Alignment::Center),
        grid(cards),
    ]
    .spacing(SPACE_LG)
    .into()
}

fn choices<'a, const N: usize>(
    t: &'static Tokens,
    title: &'static str,
    items: [(&'static str, bool, SettingsMsg); N],
) -> Element<'a, Message> {
    let mut group = row![].spacing(2);
    for (label, active, msg) in items {
        group = group.push(choice(t, label, active, msg, false));
    }
    let control = container(group)
        .padding(2)
        .width(Length::FillPortion(2))
        .style(move |_| container::Style {
            background: Some(t.surface.into()),
            border: Border {
                radius: RADIUS_SM.into(),
                width: HAIRLINE,
                color: t.on_raised.border,
            },
            ..Default::default()
        });
    row![body_text(t, title).width(Length::FillPortion(1)), control]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center)
        .into()
}

fn choice<'a>(
    t: &'static Tokens,
    label: &'static str,
    active: bool,
    msg: SettingsMsg,
    compact: bool,
) -> Element<'a, Message> {
    let label = text(label)
        .size(if compact { text_caption() } else { text_sm() })
        .wrapping(iced_core::text::Wrapping::None);
    let width = if compact {
        Length::Shrink
    } else {
        Length::Fill
    };
    iced::widget::button(container(label).center_x(width).center_y(Length::Fill))
        .padding([0.0, if compact { SPACE_XS } else { SPACE_MD }])
        .width(width)
        .height(if compact { CONTROL_SM } else { CONTROL_MD })
        .on_press(if active {
            Message::App(AppMsg::Noop)
        } else {
            Message::Settings(msg)
        })
        .style(move |_, status| {
            let hover = matches!(
                status,
                iced::widget::button::Status::Hovered | iced::widget::button::Status::Pressed
            );
            iced::widget::button::Style {
                background: if active {
                    Some(t.accent_soft.into())
                } else if hover {
                    Some(t.on_raised.hover.into())
                } else {
                    None
                },
                text_color: if active {
                    t.on_accent_soft
                } else {
                    t.on_raised.text_muted
                },
                border: Border {
                    radius: SMALL_RADIUS.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        })
        .into()
}

fn grid<'a>(cells: impl IntoIterator<Item = Element<'a, Message>>) -> Element<'a, Message> {
    iced::widget::grid(cells)
        .fluid(MAX_CELL_WIDTH)
        .height(Length::Shrink)
        .spacing(GAP)
        .into()
}

/// A selectable card: a preview on top, its name and a check below.
fn card<'a>(
    t: &'static Tokens,
    preview: Element<'a, Message>,
    name: &'static str,
    index: usize,
    on: bool,
) -> Element<'a, Message> {
    let mut label = row![
        text(name).size(text_sm()).color(t.text),
        Space::new().width(Length::Fill)
    ]
    .align_y(Alignment::Center);
    if index >= ORIGINAL_THEME_COUNT {
        for (text, dark) in [(t.tr("Light", "亮色"), false), (t.tr("Dark", "暗色"), true)] {
            let variant = theme_variant(index, 0, dark);
            label = label.push(choice(
                t,
                text,
                on && variant == index,
                SettingsMsg::ThemeChanged(variant),
                true,
            ));
        }
    } else if on {
        label = label.push(icons::check().size(ICON_SM).color(t.accent_text));
    }
    let label = container(label)
        .height(CONTROL_LG)
        .align_y(Alignment::Center)
        .padding(Padding {
            left: SPACE_LG,
            right: SPACE_MD,
            ..Padding::ZERO
        });
    let ring = container(Space::new().width(Length::Fill).height(Length::Fill)).style(move |_| {
        container::Style {
            border: Border {
                color: if on { t.accent } else { Color::TRANSPARENT },
                width: 2.0 * HAIRLINE,
                radius: RADIUS_SM.into(),
            },
            ..Default::default()
        }
    });
    let button = iced::widget::button(column![preview, label])
        .on_press(Message::Settings(SettingsMsg::ThemeChanged(index)))
        .width(Length::Fill)
        .padding(HAIRLINE)
        .style(move |_, status| {
            use iced::widget::button::Status;
            let color = if matches!(status, Status::Hovered | Status::Pressed) {
                t.border_strong
            } else {
                t.on_raised.border
            };
            iced::widget::button::Style {
                background: None,
                text_color: t.text,
                border: Border {
                    color,
                    width: HAIRLINE,
                    radius: RADIUS_SM.into(),
                },
                shadow: Shadow::default(),
                ..Default::default()
            }
        });
    stack![button, ring].into()
}

/// The preview area: the given fill, rounded only at the card's top, with
/// a hairline under it.
fn preview_frame<'a>(
    fill: Color,
    line: Color,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    container(content)
        .width(Length::Fill)
        .height(PREVIEW_HEIGHT)
        .style(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border {
                color: line,
                width: 0.0,
                radius: Radius {
                    top_left: RADIUS_SM - HAIRLINE,
                    top_right: RADIUS_SM - HAIRLINE,
                    bottom_right: 0.0,
                    bottom_left: 0.0,
                },
            },
            ..Default::default()
        })
        .into()
}

fn theme_card<'a>(t: &'static Tokens, index: usize, on: bool) -> Element<'a, Message> {
    let p = Tokens::for_theme(index);
    let name = THEMES.get(index).map_or("", |theme| theme.name);
    let label = name.rsplit_once(' ').map_or(name, |(family, _)| family);
    let bar = |width: f32, color: Color| -> Element<'a, Message> {
        container(Space::new().width(width).height(BAR))
            .style(move |_| container::Style {
                background: Some(Background::Color(color)),
                border: Border {
                    radius: BAR_RADIUS.into(),
                    ..Default::default()
                },
                ..Default::default()
            })
            .into()
    };
    let divided =
        |content: Element<'a, Message>, width: f32, fill: Color| -> Element<'a, Message> {
            let panel = container(content)
                .width(width)
                .height(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(fill)),
                    ..Default::default()
                });
            row![panel, vline(p.border)].width(width + HAIRLINE).into()
        };
    let side = column![
        bar(18.0, p.methods.get),
        bar(14.0, p.methods.post),
        bar(20.0, p.text_subtle),
        bar(12.0, p.methods.delete)
    ]
    .spacing(SPACE_XS + 2.0)
    .padding([SPACE_MD, 5.0]);
    let url = container(row![
        Space::new().width(Length::Fill),
        container(Space::new().width(PREVIEW_SEND).height(Length::Fill)).style(move |_| {
            container::Style {
                background: Some(Background::Color(p.accent_fill)),
                ..Default::default()
            }
        })
    ])
    .height(PREVIEW_URL)
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(p.surface)),
        border: Border {
            color: p.border,
            width: HAIRLINE,
            radius: SMALL_RADIUS.into(),
        },
        ..Default::default()
    })
    .clip(true);
    let code = |key: f32, value: f32, color: Color| {
        row![bar(key, p.syntax.key), bar(value, color)].spacing(SPACE_XS)
    };
    let main = column![
        bar(22.0, p.tab_indicator),
        url,
        code(22.0, 30.0, p.syntax.string),
        code(16.0, 14.0, p.syntax.number),
        code(26.0, 20.0, p.syntax.literal),
    ]
    .spacing(SPACE_XS)
    .padding([6.0, SPACE_MD])
    .width(Length::Fill);
    let preview = column![
        preview_frame(
            p.canvas,
            t.on_raised.border,
            row![
                divided(
                    Space::new().width(PREVIEW_RAIL).height(Length::Fill).into(),
                    PREVIEW_RAIL,
                    p.rail
                ),
                divided(side.into(), PREVIEW_SIDEBAR, p.sidebar),
                main,
            ]
        ),
        hline(t.on_raised.border),
    ];
    card(t, preview.into(), label, index, on)
}

fn selector<'a>(
    state: &'a AppState,
    t: &'static Tokens,
    menu_id: MenuId,
    current: String,
    width: f32,
    entries: Vec<(String, bool, Message)>,
) -> Element<'a, Message> {
    let open = state.chrome.open_menu == Some(menu_id);
    let label = row![
        text(current)
            .size(text_sm())
            .color(t.text)
            .width(Length::Fill),
        icons::chevron_down()
            .size(ICON_SM)
            .color(t.on_raised.text_muted),
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);
    let trigger = iced::widget::button(container(label).center_y(Length::Fill))
        .on_press(Message::App(AppMsg::MenuToggled(menu_id)))
        .height(CONTROL_MD)
        .width(Length::Fill)
        .padding(Padding {
            left: SPACE_LG + HAIRLINE,
            right: SPACE_MD + HAIRLINE,
            ..Padding::ZERO
        })
        .style(move |_, status| {
            use iced::widget::button::Status;
            iced::widget::button::Style {
                background: Some(Background::Color(t.surface)),
                text_color: t.text,
                border: Border {
                    color: if open || matches!(status, Status::Hovered) {
                        t.border_strong
                    } else {
                        t.border
                    },
                    width: HAIRLINE,
                    radius: RADIUS_SM.into(),
                },
                ..Default::default()
            }
        });
    let panel = open.then(|| {
        let items = entries
            .into_iter()
            .map(|(label, checked, message)| Item::new(label, message).checked(checked).into())
            .collect();
        menu::panel(t, items, width)
    });
    menu::popover(
        trigger,
        panel,
        Align::End,
        Message::App(AppMsg::MenuDismissed),
    )
}

fn zoom<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let entries = ZOOM_LEVELS
        .iter()
        .map(|&level| {
            (
                zoom_label(level),
                (state.ui_scale - level).abs() < f64::EPSILON,
                Message::Settings(SettingsMsg::ZoomSelected(level)),
            )
        })
        .collect();
    selector(
        state,
        t,
        MenuId::SettingsZoom,
        zoom_label(state.ui_scale),
        ZOOM_MENU_WIDTH,
        entries,
    )
}

fn font_family<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let entries = UiFont::ALL
        .iter()
        .map(|&font| {
            (
                ui_font_label(font, t).to_owned(),
                font == state.ui_font,
                Message::Settings(SettingsMsg::FontFamilyChanged(font)),
            )
        })
        .collect();
    selector(
        state,
        t,
        MenuId::SettingsFontFamily,
        ui_font_label(state.ui_font, t).to_owned(),
        FONT_FAMILY_MENU_WIDTH,
        entries,
    )
}

fn font_size<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let entries = FONT_SCALE_LEVELS
        .iter()
        .map(|&scale| {
            (
                font_size_label(scale, t),
                (state.font_scale - scale).abs() < 1e-4,
                Message::Settings(SettingsMsg::FontSizeChanged(scale)),
            )
        })
        .collect();
    selector(
        state,
        t,
        MenuId::SettingsFontSize,
        font_size_label(state.font_scale, t),
        FONT_SIZE_MENU_WIDTH,
        entries,
    )
}

fn ui_font_label(font: UiFont, t: &Tokens) -> &'static str {
    match font {
        UiFont::Inter => "Inter",
        UiFont::System => t.tr("System", "系统"),
        UiFont::Serif => t.tr("Serif", "衬线"),
        UiFont::Mono => t.tr("Monospace", "等宽"),
    }
}

fn font_size_label(scale: f32, t: &Tokens) -> String {
    let percent = scale * 100.0;
    let name = match percent.round() as i32 {
        90 => Some(t.tr("Small", "小")),
        100 => Some(t.tr("Default", "标准")),
        110 => Some(t.tr("Large", "大")),
        120 => Some(t.tr("Larger", "特大")),
        _ => None,
    };
    match name {
        Some(name) => format!("{name} · {percent:.0}%"),
        None => format!("{percent:.0}%"),
    }
}

/// "100%".
pub fn zoom_label(scale: f64) -> String {
    format!("{:.0}%", scale * 100.0)
}

fn vline<'a>(color: Color) -> Element<'a, Message> {
    container(Space::new().width(HAIRLINE).height(Length::Fill))
        .style(move |_| container::Style {
            background: Some(Background::Color(color)),
            ..Default::default()
        })
        .into()
}

fn hline<'a>(color: Color) -> Element<'a, Message> {
    container(Space::new().width(Length::Fill).height(HAIRLINE))
        .style(move |_| container::Style {
            background: Some(Background::Color(color)),
            ..Default::default()
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_levels_read_as_percentages() {
        assert_eq!(zoom_label(1.0), "100%");
        assert_eq!(zoom_label(1.25), "125%");
        assert!(
            ZOOM_LEVELS.contains(&1.0),
            "the default is one of the choices"
        );
    }

    #[test]
    fn font_labels_name_each_choice() {
        let english = Tokens::for_theme(0);
        let chinese = Tokens::for_language(0, crate::ui::i18n::Language::SimplifiedChinese);
        assert_eq!(font_size_label(1.0, english), "Default · 100%");
        assert_eq!(font_size_label(0.9, english), "Small · 90%");
        assert_eq!(font_size_label(1.2, chinese), "特大 · 120%");
        assert_eq!(ui_font_label(UiFont::Inter, chinese), "Inter");
        assert_eq!(ui_font_label(UiFont::System, chinese), "系统");
        assert_eq!(ui_font_label(UiFont::Mono, english), "Monospace");
    }
}

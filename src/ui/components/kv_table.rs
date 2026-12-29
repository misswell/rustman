//! Key-value tables (params, headers): 32 px rows, a checkbox column, a
//! resizable name column, the value after a hairline, delete on hover, and a trailing
//! placeholder row that turns into a real row as soon as it is typed in. A
//! value expands only when the user presses its overflow marker.

use std::borrow::Cow;

use iced::widget::{
    Space, checkbox, column, container, hover, mouse_area, responsive, row, text, text_editor,
    text_input,
};
use iced::{Alignment, Background, Border, Element, Font, Length, Padding, mouse};
use iced_core::text::Wrapping;

use crate::message::KvField;
use crate::ui::components::hover_box::hover_box;
use crate::ui::components::icon_button::IconSize;
use crate::ui::components::{field, icon_button, tooltip};
use crate::ui::icons;
use crate::ui::theme::{
    CONTROL_LG, HAIRLINE, MONO, RADIUS_SM, RADIUS_XS, SPACE_LG, SPACE_MD, SPACE_XS, Tokens,
    UI_FONT, line, line_sm, table_row_height, text_sm,
};
use crate::ui::widgets::focus_watch::focus_watch;
use crate::ui::widgets::shortcut_guard::{editor_binding, guard_input};
use crate::ui::widgets::text_area;

/// Percent of the width up to the value column's hairline.
const KEY_PORTION: u16 = 35;

#[derive(Clone, Copy)]
pub struct TableLayout {
    width: f32,
    percent: u16,
}

impl TableLayout {
    pub fn new(width: f32, saved: Option<u16>) -> Self {
        let width = width.max(1.0);
        // Allow a standard header such as "Accept-Language" to fit at larger text sizes.
        let name = EDGE_CELL + 2.0 * SPACE_MD + 9.0 * text_sm();
        let auto = ((100.0 * name / width).ceil() as u16).clamp(KEY_PORTION, 46);
        Self {
            width,
            percent: saved.unwrap_or(auto).clamp(
                ((EDGE_CELL + SPACE_MD + 4.0 * text_sm()) * 100.0 / width)
                    .ceil()
                    .clamp(20.0, 46.0) as u16,
                70,
            ),
        }
    }
    fn split(self) -> f32 {
        self.width * f32::from(self.percent) / 100.0
    }
}

/// Side of the checkbox and delete cells.
const EDGE_CELL: f32 = CONTROL_LG;
const CHECKBOX: f32 = 14.0;
/// How tall an expanded value textarea may grow: past this the editor scrolls
/// inside the row instead of pushing the table down any further.
const VALUE_MAX_HEIGHT: f32 = 120.0;

pub struct Row<'a, M> {
    /// What the row's messages carry.
    pub id: &'a str,
    pub enabled: bool,
    /// Owned when a row's text is derived rather than stored (the auth row
    /// the Headers table mirrors).
    pub key: Cow<'a, str>,
    pub value: Cow<'a, str>,
    /// When set, this replaces the value input and the row grows to its
    /// height: the cell is being edited as a wrapped textarea.
    pub value_editor: Option<Element<'a, M>>,
    /// Shown after the value input (a header's value suggestions).
    pub suffix: Option<Element<'a, M>>,
}

/// The id of a data row's input, shared by the table and whatever moves the
/// focus into a cell: typing in the placeholder row makes a data row there,
/// and the focus has to follow the text into it.
pub fn input_id(row_id: &str, field: KvField) -> iced::widget::Id {
    let field = match field {
        KvField::Key => "key",
        KvField::Value => "value",
    };
    iced::widget::Id::from(format!("kv-{field}-{row_id}"))
}

/// What each part of a row publishes; `append` comes from the placeholder row.
pub struct Actions<M> {
    pub resize: fn(u16) -> M,
    pub toggle: fn(String) -> M,
    pub key: fn(String, String) -> M,
    pub value: fn(String, String) -> M,
    pub remove: fn(String) -> M,
    pub append: fn(KvField, String) -> M,
    /// The overflow marker opens a wrapped editor for a long value.
    pub expand_value: fn(String) -> M,
    /// Marks a cell's edit as a paste.
    pub paste: fn(M) -> M,
}

impl<M> Clone for Actions<M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M> Copy for Actions<M> {}

pub fn kv_table<'a, M: Clone + 'a>(
    t: &'a Tokens,
    rows: Vec<Row<'a, M>>,
    layout: TableLayout,
    actions: Actions<M>,
    placeholder: &'a str,
    help: Option<&'a str>,
) -> Element<'a, M> {
    let percent = layout.percent;
    let empty = rows.is_empty();
    let mut table = column![];
    for r in rows {
        table = table.push(data_row(t, r, actions, layout));
    }
    table = table.push(placeholder_row(t, actions, placeholder, percent));
    let mut content = column![table];
    if let (true, Some(help)) = (empty, help) {
        content = content.push(
            container(
                text(help)
                    .size(text_sm())
                    .line_height(line(line_sm()))
                    .color(t.text_muted),
            )
            .padding(SPACE_LG),
        );
    }
    // Keep the grip reachable even after scrolling down a long list.
    let header = {
        let width = layout.width;
        let split = layout.split();
        let label = |name| {
            text(name)
                .size(crate::ui::theme::text_caption())
                .color(t.text_muted)
        };
        let grip = crate::ui::widgets::sidebar_splitter::sidebar_splitter(t, split, move |x| {
            (actions.resize)((x / width * 100.0).round() as u16)
        });
        container(
            row![
                container(label(t.tr("Name", "名称")))
                    .padding(Padding {
                        left: EDGE_CELL + SPACE_MD,
                        ..Padding::ZERO
                    })
                    .width(split),
                grip,
                container(label(t.tr("Value", "值"))).padding([0.0, SPACE_MD]),
            ]
            .align_y(Alignment::Center)
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(t.sidebar)),
            ..Default::default()
        })
    }
    .height(crate::ui::theme::CONTROL_SM);
    column![
        header,
        super::hairline(t),
        container(super::scroll::vertical(t, content))
            .clip(true)
            .height(Length::Fill)
    ]
    .into()
}

/// Widget id of a row's expanded value editor, so the click that opens it can
/// move the focus into it.
pub fn value_editor_id(row_id: &str) -> iced::widget::Id {
    iced::widget::Id::from(format!("kv-value-editor-{row_id}"))
}

/// A row's value open as a wrapped textarea.
///
/// The height is reserved from the same wrap estimate the row lays out with,
/// so the table grows around the text before the editor measures it. Past
/// [`VALUE_MAX_HEIGHT`] the editor scrolls inside the row, like the URL bar.
pub fn expanded_value_editor<'a, M: Clone + 'a>(
    row_id: &'a str,
    value: Cow<'a, str>,
    content: &'a text_editor::Content,
    t: &'a Tokens,
    focused: M,
    blurred: M,
    edited: fn(String, text_editor::Action) -> M,
) -> Element<'a, M> {
    let id = value_editor_id(row_id);
    responsive(move |size| {
        let lines = text_area::wrapped_lines(&value, size.width - 2.0 * SPACE_MD - 2.0, text_sm());
        let height = (line_sm() * lines as f32 + 2.0 * SPACE_XS).min(VALUE_MAX_HEIGHT);
        let editor = text_editor(content)
            .id(id.clone())
            .key_binding(editor_binding)
            .on_action(move |action| edited(row_id.to_owned(), action))
            .placeholder(t.tr("Value", "值"))
            .font(MONO)
            .size(text_sm())
            .line_height(line(line_sm()))
            .height(Length::Fixed(height))
            .padding([SPACE_XS, SPACE_MD])
            .wrapping(Wrapping::WordOrGlyph)
            .style(move |_, _| value_editor_style(t));
        focus_watch(editor, focused.clone(), blurred.clone()).into()
    })
    .height(Length::Shrink)
    .into()
}

/// The inline and expanded value editors share the same focus outline.
fn value_editor_style(t: &Tokens) -> text_editor::Style {
    text_editor::Style {
        background: Background::Color(t.surface),
        border: Border {
            color: t.accent,
            width: HAIRLINE,
            radius: RADIUS_SM.into(),
        },
        placeholder: t.text_subtle,
        value: t.text,
        selection: field::selection(t),
    }
}

/// Keep the real input in the same position in the widget tree across edits.
/// A capped hint beside it must never become the value that is sent.
fn with_overflow<'a, M: Clone + 'a>(
    t: &'a Tokens,
    input: Element<'a, M>,
    value: &str,
    width: f32,
    value_key: Option<&str>,
    expand: Option<M>,
) -> Element<'a, M> {
    use crate::ui::tree_label::Face;
    let mut line = row![input].align_y(Alignment::Center);
    let budget = width - 2.0 * SPACE_MD;
    if value.len() as f32 * text_sm() > budget && crate::ui::request::cell::is_inline(value) {
        let mut remaining = budget;
        if value.chars().any(|c| {
            remaining -= Face::Mono.advance(c, text_sm());
            remaining < 0.0
        }) {
            let marker = text("…").size(text_sm()).color(t.text_muted);
            let hint = if value_key.is_some_and(rustman_core::secrets::is_credential_name) {
                t.tr("Click to expand", "点击展开").to_owned()
            } else {
                let head = rustman_core::text::head_capped(value, crate::consts::HOVER_TIP_BYTES);
                if head.len() < value.len() {
                    format!("{head}…")
                } else {
                    head.to_owned()
                }
            };
            let marker = container(marker).padding([0.0, SPACE_XS]);
            let marker: Element<'a, M> = match expand {
                Some(message) => mouse_area(marker)
                    .on_press(message)
                    .interaction(mouse::Interaction::Pointer)
                    .into(),
                None => marker.into(),
            };
            line = line.push(tooltip(t, marker, hint, None));
        }
    }
    line.into()
}

fn data_row<'a, M: Clone + 'a>(
    t: &'a Tokens,
    r: Row<'a, M>,
    a: Actions<M>,
    layout: TableLayout,
) -> Element<'a, M> {
    let id = r.id;
    let key = cell(
        t,
        t.tr("Key", "键"),
        r.key.as_ref(),
        MONO,
        Some((id, KvField::Key)),
        move |s| (a.key)(id.to_owned(), s),
        a.paste,
    );
    let key = with_overflow(t, key, &r.key, layout.split() - EDGE_CELL, None, None);
    let expanded = r.value_editor.is_some();
    let value: Element<'a, M> = match r.value_editor {
        Some(editor) => editor,
        None => {
            let input = cell(
                t,
                t.tr("Value", "值"),
                r.value.as_ref(),
                MONO,
                Some((id, KvField::Value)),
                move |s| (a.value)(id.to_owned(), s),
                a.paste,
            );
            let suffix = if r.suffix.is_some() {
                IconSize::Small.side()
            } else {
                0.0
            };
            let width = layout.width - layout.split() - EDGE_CELL - HAIRLINE - suffix;
            // Let the input handle the click so the caret lands under the pointer
            // without replacing the widget or reflowing the table.
            with_overflow(
                t,
                input,
                &r.value,
                width,
                Some(&r.key),
                Some((a.expand_value)(id.to_owned())),
            )
        }
    };
    let mut value_cell = row![value].align_y(if expanded {
        Alignment::Start
    } else {
        Alignment::Center
    });
    if let Some(suffix) = r.suffix {
        value_cell = value_cell.push(suffix);
    }
    let check = checkbox(r.enabled)
        .on_toggle(move |_| (a.toggle)(id.to_owned()))
        .size(CHECKBOX)
        .spacing(0)
        .style(move |_, status| checkbox_style(t, status));
    // Cull the tick glyph when only a sliver of its row is on screen.
    let check = container(container(check).clip(true))
        .width(EDGE_CELL)
        .padding(Padding {
            left: SPACE_LG,
            ..Padding::ZERO
        });
    // The label column ends once the checkbox is drawn, not on the row's
    // midline: an expanded value must not drag the checkbox down with it.
    let check = if expanded {
        check
    } else {
        check.center_y(Length::Fill)
    };
    let base = framed(
        t,
        columns(
            t,
            layout.percent,
            check.into(),
            key,
            value_cell.into(),
            expanded,
        ),
        expanded,
    );
    let remove = icon_button(t, icons::close().size(text_sm()), IconSize::Small)
        .on_press_with(move || (a.remove)(id.to_owned()));
    let remove = tooltip(t, remove, t.tr("Remove", "删除"), None);
    let tinted = hover_box(base, move |hovered| container::Style {
        background: hovered.then_some(Background::Color(t.hover)),
        ..Default::default()
    });
    hover(
        tinted,
        row![
            Space::new().width(Length::Fill),
            container(remove).center(EDGE_CELL)
        ],
    )
}

fn placeholder_row<'a, M: Clone + 'a>(
    t: &'a Tokens,
    a: Actions<M>,
    placeholder: &'a str,
    percent: u16,
) -> Element<'a, M> {
    framed(
        t,
        columns(
            t,
            percent,
            Space::new().width(EDGE_CELL).into(),
            cell(
                t,
                placeholder,
                "",
                UI_FONT,
                None,
                move |s| (a.append)(KvField::Key, s),
                a.paste,
            ),
            cell(
                t,
                t.tr("Value", "值"),
                "",
                UI_FONT,
                None,
                move |s| (a.append)(KvField::Value, s),
                a.paste,
            ),
            false,
        ),
        false,
    )
}

/// Use the same proportion for data, editor and placeholder rows.
fn columns<'a, M: Clone + 'a>(
    t: &'a Tokens,
    percent: u16,
    lead: Element<'a, M>,
    key: Element<'a, M>,
    value: Element<'a, M>,
    expanded: bool,
) -> iced::widget::Row<'a, M> {
    let align = if expanded {
        Alignment::Start
    } else {
        Alignment::Center
    };
    let key = if expanded {
        container(key).width(Length::Fill)
    } else {
        container(key).width(Length::Fill).center_y(Length::Fill)
    };
    let value: Element<'a, M> = if expanded {
        crate::ui::widgets::natural_height::natural_height(container(value).width(Length::Fill))
            .into()
    } else {
        container(value)
            .width(Length::Fill)
            .center_y(Length::Fill)
            .into()
    };
    row![
        row![lead, key]
            .width(Length::FillPortion(percent))
            .align_y(align),
        row![
            super::line(t.table_rule, HAIRLINE.into(), Length::Fill),
            value,
            Space::new().width(EDGE_CELL),
        ]
        .width(Length::FillPortion(100 - percent))
        .align_y(align),
    ]
    .align_y(align)
}

/// A density-sized row with its bottom hairline. An expanded row is as tall as the
/// textarea it holds, with a little breathing room around the text.
fn framed<'a, M: 'a>(
    t: &'a Tokens,
    content: iced::widget::Row<'a, M>,
    expanded: bool,
) -> Element<'a, M> {
    if expanded {
        return column![
            content.padding([SPACE_XS, 0.0]).align_y(Alignment::Start),
            super::line(t.table_rule, Length::Fill, HAIRLINE.into())
        ]
        .into();
    }
    column![
        content
            .height(table_row_height() - HAIRLINE)
            .align_y(Alignment::Center),
        super::line(t.table_rule, Length::Fill, HAIRLINE.into())
    ]
    .into()
}

/// Keep the same insets on focus so only the border and caret change.
fn cell<'a, M: Clone + 'a>(
    t: &'a Tokens,
    placeholder: &str,
    value: &str,
    font: Font,
    id: Option<(&str, KvField)>,
    on_input: impl Fn(String) -> M + Copy + 'a,
    paste: fn(M) -> M,
) -> Element<'a, M> {
    if !crate::ui::request::cell::is_inline(value) {
        return crate::ui::request::cell::preview(value, t);
    }
    let mut input = text_input(placeholder, value);
    if let Some((row, field)) = id {
        input = input.id(input_id(row, field));
    }
    let is_value = matches!(id, Some((_, KvField::Value)));
    let inset = if is_value { SPACE_XS } else { 0.0 };
    guard_input(
        input
            .on_input(on_input)
            .on_paste(move |s| paste(on_input(s)))
            .font(font)
            .size(text_sm())
            .padding([inset, SPACE_MD])
            .style(move |_, status| {
                let mut style = field::cell(t, status);
                if is_value && matches!(status, text_input::Status::Focused { .. }) {
                    let focus = value_editor_style(t);
                    style.background = focus.background;
                    style.border = focus.border;
                }
                style
            }),
    )
}

pub(crate) fn checkbox_style(
    t: &Tokens,
    status: iced::widget::checkbox::Status,
) -> iced::widget::checkbox::Style {
    use iced::widget::checkbox::Status;
    let checked = matches!(
        status,
        Status::Active { is_checked: true }
            | Status::Hovered { is_checked: true }
            | Status::Disabled { is_checked: true }
    );
    iced::widget::checkbox::Style {
        background: Background::Color(if checked { t.accent_soft } else { t.surface }),
        icon_color: t.on_accent_soft,
        border: Border {
            color: if checked {
                t.accent_text
            } else {
                t.border_strong
            },
            width: HAIRLINE,
            radius: RADIUS_XS.into(),
        },
        text_color: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::widget::checkbox::Status;

    #[test]
    fn checked_boxes_use_a_quiet_fill_and_a_visible_tick() {
        let t = Tokens::for_theme(0);
        let on = checkbox_style(t, Status::Active { is_checked: true });
        assert_eq!(on.background, Background::Color(t.accent_soft));
        assert_eq!(on.icon_color, t.on_accent_soft);
        let off = checkbox_style(t, Status::Active { is_checked: false });
        assert_eq!(off.border.color, t.border_strong);
    }
}

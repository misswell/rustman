//! Key-value tables (params, headers): 32 px rows, a checkbox column, a
//! resizable name column, the value after a hairline, delete on hover, and a trailing
//! placeholder row that turns into a real row as soon as it is typed in. A
//! row whose value is open as a textarea grows to the text instead.

use std::borrow::Cow;

use iced::advanced::widget::{Operation, Tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, overlay, renderer};
use iced::widget::{
    Space, checkbox, column, container, hover, responsive, row, text, text_editor, text_input,
};
use iced::{
    Alignment, Background, Border, Element, Event, Font, Length, Padding, Rectangle, Size, Vector,
};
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
    /// Clicking a value cell asks to open it as a textarea. `None` where the
    /// table offers no expanded editing.
    pub value_press: Option<fn(String) -> M>,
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

/// The editing cell gets a box of its own, unlike the borderless inputs it
/// replaces: the row is taller than a strip, and the outline is what says
/// which row is being edited (the URL bar makes the same move in its wand).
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

/// Captures a left press inside its bounds before the wrapped widget sees it.
///
/// iced's `mouse_area` delegates to its child first and then gives up if the
/// child captured the press; a `text_input` always does, so the press never
/// reached the handler that opens the expanded editor.
struct PressArea<'a, M, Theme, Renderer> {
    content: Element<'a, M, Theme, Renderer>,
    on_press: M,
}

fn press_area<'a, M: Clone + 'a>(
    content: impl Into<Element<'a, M>>,
    on_press: M,
) -> Element<'a, M> {
    Element::new(PressArea {
        content: content.into(),
        on_press,
    })
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for PressArea<'_, Message, Theme, Renderer>
where
    Message: Clone,
    Renderer: renderer::Renderer,
{
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if matches!(
            event,
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                | Event::Touch(iced::touch::Event::FingerPressed { .. })
        ) && cursor.is_over(layout.bounds())
        {
            shell.publish(self.on_press.clone());
            shell.capture_event();
            return;
        }
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message: 'a, Theme: 'a, Renderer: 'a> From<PressArea<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: Clone,
    Renderer: renderer::Renderer + 'a,
{
    fn from(area: PressArea<'a, Message, Theme, Renderer>) -> Self {
        Element::new(area)
    }
}

/// Keep the real input in the same position in the widget tree across edits.
/// A capped hint beside it must never become the value that is sent.
fn with_overflow<'a, M: 'a>(
    t: &'a Tokens,
    input: Element<'a, M>,
    value: &str,
    width: f32,
    value_key: Option<&str>,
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
                t.tr("Click to edit", "点击编辑").to_owned()
            } else {
                let head = rustman_core::text::head_capped(value, crate::consts::HOVER_TIP_BYTES);
                if head.len() < value.len() {
                    format!("{head}…")
                } else {
                    head.to_owned()
                }
            };
            line = line.push(tooltip(
                t,
                container(marker).padding([0.0, SPACE_XS]),
                hint,
                None,
            ));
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
        Some(input_id(id, KvField::Key)),
        move |s| (a.key)(id.to_owned(), s),
        a.paste,
    );
    let key = with_overflow(t, key, &r.key, layout.split() - EDGE_CELL, None);
    let expanded = r.value_editor.is_some();
    let value: Element<'a, M> = match r.value_editor {
        Some(editor) => editor,
        None => {
            let input = cell(
                t,
                t.tr("Value", "值"),
                r.value.as_ref(),
                MONO,
                Some(input_id(id, KvField::Value)),
                move |s| (a.value)(id.to_owned(), s),
                a.paste,
            );
            let suffix = if r.suffix.is_some() {
                IconSize::Small.side()
            } else {
                0.0
            };
            let width = layout.width - layout.split() - EDGE_CELL - HAIRLINE - suffix;
            let input = with_overflow(t, input, &r.value, width, Some(&r.key));
            // A press opens the expanded textarea instead of placing a caret
            // in the one-line input: `PressArea` captures the press before the
            // input sees it, so the input never takes the focus the textarea
            // is about to. (`mouse_area` runs its child first, so the input
            // captured the click and the press message never fired.)
            match a.value_press {
                Some(press) => press_area(input, press(id.to_owned())),
                None => input,
            }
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

/// A borderless input; values too large to edit inline show a preview.
fn cell<'a, M: Clone + 'a>(
    t: &'a Tokens,
    placeholder: &str,
    value: &str,
    font: Font,
    id: Option<iced::widget::Id>,
    on_input: impl Fn(String) -> M + Copy + 'a,
    paste: fn(M) -> M,
) -> Element<'a, M> {
    if !crate::ui::request::cell::is_inline(value) {
        return crate::ui::request::cell::preview(value, t);
    }
    let mut input = text_input(placeholder, value);
    if let Some(id) = id {
        input = input.id(id);
    }
    guard_input(
        input
            .on_input(on_input)
            .on_paste(move |s| paste(on_input(s)))
            .font(font)
            .size(text_sm())
            .padding([0.0, SPACE_MD])
            .style(move |_, status| field::cell(t, status)),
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

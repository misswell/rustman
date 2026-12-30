use std::ops::Range;

use iced::widget::text::Wrapping;
use iced::widget::{Space, container, hover, row, stack, text, text_editor};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::app::tree::{DropZones, NodeKind, drop_zones};
use crate::domain::request::HttpMethod;
use crate::message::{Message, SidebarMsg};
use crate::state::sidebar::{Rename, TreeDrag, rename_input_id};
use crate::ui::components::click_outside::click_outside;
use crate::ui::components::icon_button::{IconSize, icon_button, icon_button_toggled};
use crate::ui::components::menu::{self, Align};
use crate::ui::components::{Surface, button, field, tooltip};
use crate::ui::icons;
use crate::ui::theme::{
    CONTROL_SM, ICON_LG, ICON_MD, ICON_SM, MONO, RADIUS_SM, SPACE_MD, SPACE_XS, TAB_INDICATOR,
    Tokens, line, line_md, row_height, text_caption, text_md, text_sm,
};
use crate::ui::tree_label::{Face, Measured, baseline_shift, on_baseline};
use crate::ui::widgets::shortcut_guard::{command_chord, guard_editor_binding};

use super::cache::Line;
use super::drag_row::drag_row;
use super::menu::{refresh_message, row_menu};
use super::model::{Row, RowKind};
use super::short_method;

/// The chevron box in front of collection and folder names.
const DISCLOSURE: f32 = ICON_LG;
/// Keep nested requests readable in a narrow sidebar.
const INDENT: f32 = ICON_LG;
const FOLDER_LEAD: f32 = DISCLOSURE + SPACE_XS + ICON_MD + SPACE_MD;
/// Room kept free at the right for the "…" button.
const ACTIONS: f32 = CONTROL_SM + SPACE_MD;
const RENAME_PADDING: f32 = SPACE_XS + 2.0;
fn rename_long_height() -> f32 {
    3.0 * line_md() + 8.0
}

/// Gap between the method column and the name after it.
pub const METHOD_GAP: f32 = SPACE_MD;

/// Width of the method column alone: the widest short method label, on the
/// spacing grid. The tree uses this width to align request names while
/// keeping method labels at the start of their nesting level.
pub fn method_label_width() -> f32 {
    let widest = HttpMethod::all()
        .iter()
        .map(|m| Measured::new(short_method(m.as_str()), text_caption(), Face::Mono).width())
        .fold(0.0, f32::max);
    (widest / SPACE_XS).ceil() * SPACE_XS
}

/// [`method_label_width`] plus [`METHOD_GAP`]: the row width the method takes
/// before the name starts.
pub fn method_column() -> f32 {
    method_label_width() + METHOD_GAP
}

/// The method of a row: right-aligned in [`method_label_width`], for the
/// history list and the open-tabs menu. Callers put [`METHOD_GAP`]
/// between this and the name.
pub fn method_label<'a, M: 'a>(method: &str, size: f32, color: Color) -> Element<'a, M> {
    text(short_method(method))
        .size(size)
        .font(MONO)
        .color(color)
        .width(method_label_width())
        .align_x(Alignment::End)
        .wrapping(Wrapping::None)
        .into()
}

/// What the rows of one frame share.
pub struct Context<'a> {
    pub t: &'static Tokens,
    pub selected: Option<&'a str>,
    pub renaming: Option<&'a Rename>,
    pub rename_height: f32,
    pub menu: Option<&'a str>,
    pub drag: Option<Drag<'a>>,
}

/// An active drag: the dragged row and the rows nested under it.
pub struct Drag<'a> {
    pub state: &'a TreeDrag,
    pub kind: NodeKind,
    pub index: usize,
    pub subtree: Range<usize>,
}

impl<'a> Drag<'a> {
    pub fn find(drag: &'a TreeDrag, lines: &[Line]) -> Option<Self> {
        if !drag.active {
            return None;
        }
        let index = lines
            .iter()
            .position(|l| l.row.id == drag.item && l.row.node_kind().is_some())?;
        let depth = lines[index].row.depth;
        let end = lines[index + 1..]
            .iter()
            .position(|l| l.row.depth <= depth)
            .map_or(lines.len(), |n| index + 1 + n);
        Some(Drag {
            state: drag,
            kind: lines[index].row.node_kind()?,
            index,
            subtree: index + 1..end,
        })
    }
}

/// The row element for `line`, the `index`th visible row.
pub fn view<'a>(cx: &Context<'a>, index: usize, line: &Line) -> Element<'a, Message> {
    let row = &line.row;
    if let RowKind::Empty {
        parent_is_collection,
    } = row.kind
    {
        return empty_row(cx.t, row.id.clone(), row.depth, parent_is_collection);
    }
    let selected =
        cx.selected == Some(row.id.as_str()) && matches!(row.kind, RowKind::Request { .. });
    if let Some(rename) = cx.renaming.filter(|rename| rename.target.id() == row.id)
        && let Some(editor) = &rename.editor
    {
        return row_frame(cx, index, line, selected, Some(editor));
    }
    let menu_open = cx.menu == Some(row.id.as_str());
    let panel = menu_open.then(|| row_menu(cx.t, row));
    let base = draggable(cx, index, line, selected);
    let actions = actions_button(cx.t, row, menu_open);
    if cx.drag.is_some() {
        return base;
    }
    if !(selected || menu_open) {
        return hover(base, actions);
    }
    let anchored = stack![base, actions];
    menu::popover(
        anchored,
        panel,
        Align::End,
        Message::Sidebar(SidebarMsg::ContextMenuClosed),
    )
}

fn row_frame<'a>(
    cx: &Context<'_>,
    index: usize,
    line: &Line,
    selected: bool,
    editor: Option<&'a text_editor::Content>,
) -> Element<'a, Message> {
    let t = cx.t;
    let row = &line.row;
    let dragged = cx.drag.as_ref().is_some_and(|d| d.index == index);
    let fill = if selected {
        Some(t.accent_soft)
    } else if dragged {
        Some(t.hover)
    } else {
        None
    };
    let (height, right) = if editor.is_some() {
        (cx.rename_height, SPACE_MD)
    } else {
        (row_height(), actions_width(row))
    };
    let input = editor.map(|editor| rename_input(t, row, editor, height));
    let indent = row_indent(row);
    let padded = |indent: f32| {
        container(body(t, line, input))
            .height(Length::Fill)
            .align_y(Alignment::Center)
            .padding(Padding {
                left: indent,
                right,
                ..Padding::ZERO
            })
    };
    let inner: Element<'a, Message> = if selected {
        let bar =
            container(Space::new().width(TAB_INDICATOR).height(Length::Fill)).style(move |_| {
                container::Style {
                    background: Some(Background::Color(t.accent)),
                    ..Default::default()
                }
            });
        row![bar, padded(indent - TAB_INDICATOR)].into()
    } else {
        padded(indent).into()
    };
    container(inner)
        .width(Length::Fill)
        .height(height)
        .style(move |_| container::Style {
            background: fill.map(Background::Color),
            ..Default::default()
        })
        .into()
}

fn draggable(
    cx: &Context<'_>,
    index: usize,
    line: &Line,
    selected: bool,
) -> Element<'static, Message> {
    let t = cx.t;
    let row = &line.row;
    let id = row.id.clone();
    let row_kind = row.node_kind();
    let open = row.is_open();
    let content = row_frame(cx, index, line, selected, None);
    let mut gesture = drag_row(content)
        .on_press(
            Message::Sidebar(SidebarMsg::ItemPressed(id.clone())),
            Message::Sidebar(SidebarMsg::ItemDragEnd),
        )
        .on_drag_start(Message::Sidebar(SidebarMsg::ItemDragStarted(id.clone())))
        .on_right_press(Message::Sidebar(SidebarMsg::ContextMenuOpened(id.clone())))
        .hover_background((!selected).then_some(t.hover), 0.0)
        .indicator_colors(t.accent, t.accent_soft);
    if let (Some(drag), Some(row_kind)) = (&cx.drag, row_kind) {
        gesture = gesture.dragging(true).indicator(
            drag.state
                .target
                .as_ref()
                .filter(|d| d.id == id)
                .map(|d| d.position),
        );
        if let Some((zones, after_allowed)) = drop_slots(drag, index, row_kind, open) {
            let hover_id = id.clone();
            gesture = gesture.drop_target(
                zones,
                after_allowed,
                move |position| {
                    Message::Sidebar(SidebarMsg::ItemDragHover {
                        id: hover_id.clone(),
                        position,
                    })
                },
                Message::Sidebar(SidebarMsg::ItemDragLeave(id)),
            );
        }
    }
    gesture.into()
}

/// The drop zones the row at `index` offers the active drag, and whether
/// "after" is among them.
fn drop_slots(
    drag: &Drag<'_>,
    index: usize,
    target: NodeKind,
    open: bool,
) -> Option<(DropZones, bool)> {
    let zones = drop_zones(
        drag.kind,
        target,
        index == drag.index,
        drag.subtree.contains(&index),
    );
    (zones != DropZones::default()).then_some((zones, !open))
}

pub fn label_size(row: &Row) -> f32 {
    if matches!(row.kind, RowKind::Collection { .. }) {
        text_md()
    } else {
        text_sm()
    }
}

/// Keep folders distinct from the requests beneath them.
pub fn face(row: &Row) -> Face {
    if matches!(
        row.kind,
        RowKind::Collection { .. } | RowKind::Folder { .. }
    ) {
        Face::Medium
    } else {
        Face::Regular
    }
}

/// Room for the label of `row` in a tree `width` px wide.
pub fn label_budget(row: &Row, width: f32) -> f32 {
    width - row_indent(row) - lead_width(row) - actions_width(row)
}

/// Room kept free at the right for the row's buttons.
fn actions_width(row: &Row) -> f32 {
    match row.kind {
        RowKind::Collection {
            refreshable: true, ..
        } => ACTIONS + CONTROL_SM,
        _ => ACTIONS,
    }
}

fn lead_width(row: &Row) -> f32 {
    match row.kind {
        RowKind::Request { .. } => method_column(),
        _ => FOLDER_LEAD,
    }
}

fn body<'a>(
    t: &'static Tokens,
    line: &Line,
    input: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    let (lead, gap): (Element<'static, Message>, f32) = match &line.row.kind {
        RowKind::Request { method, .. } => (
            on_baseline(
                text(short_method(method.as_str()))
                    .size(text_caption())
                    .font(MONO)
                    .color(t.method_color(method.as_str()))
                    .width(method_label_width())
                    .wrapping(Wrapping::None),
                baseline_shift(text_sm(), Face::Regular, text_caption(), Face::Mono),
            ),
            METHOD_GAP,
        ),
        RowKind::Collection { expanded, .. } | RowKind::Folder { expanded } => {
            if let Some(input) = input {
                return input;
            }
            let chevron = if *expanded {
                icons::chevron_down()
            } else {
                icons::chevron_right()
            };
            let is_collection = matches!(line.row.kind, RowKind::Collection { .. });
            let icon = if is_collection {
                icons::collections()
            } else {
                icons::folder()
            };
            let lead: Element<'static, Message> = row![
                container(chevron.size(ICON_SM).color(t.text_muted))
                    .center_x(DISCLOSURE)
                    .center_y(DISCLOSURE),
                icon.size(ICON_MD).color(if is_collection && *expanded {
                    t.accent_text
                } else {
                    t.text_muted
                }),
            ]
            .spacing(SPACE_XS)
            .align_y(Alignment::Center)
            .into();
            (lead, SPACE_MD)
        }
        RowKind::Empty { .. } => (Space::new().into(), 0.0),
    };
    if let Some(input) = input {
        // Keep the method on the first line and count the input's left padding
        // as part of the existing gap before the name.
        return row![container(lead).center_y(row_height() - SPACE_XS), input]
            .spacing(gap - RENAME_PADDING)
            .into();
    }
    let label = line.label.view(line.fitted.as_deref(), t.text, t);
    row![lead, label]
        .spacing(gap)
        .align_y(Alignment::Center)
        .into()
}

/// The "…" menu button, after a Refresh button on collections imported
/// from a URL.
fn actions_button(t: &'static Tokens, item: &Row, open: bool) -> Element<'static, Message> {
    let more = icon_button_toggled(t, icons::more(), IconSize::Small, open).on_press(
        Message::Sidebar(SidebarMsg::ContextMenuOpened(item.id.clone())),
    );
    let mut buttons = row![].align_y(Alignment::Center);
    if let RowKind::Collection {
        refreshable: true, ..
    } = item.kind
    {
        let refresh = icon_button(t, icons::refresh(), IconSize::Small)
            .on_press(refresh_message(item.id.clone()));
        buttons = buttons.push(tooltip(
            t,
            refresh,
            t.tr("Refresh from source", "从来源刷新"),
            None,
        ));
    }
    container(buttons.push(more))
        .width(Length::Fill)
        .height(row_height())
        .align_x(Alignment::End)
        .align_y(Alignment::Center)
        .padding(Padding {
            right: SPACE_XS,
            ..Padding::ZERO
        })
        .into()
}

pub fn rename_height(line: &Line, width: f32) -> f32 {
    if line.row.name.contains(['\r', '\n']) {
        return rename_long_height();
    }
    let width = width - row_indent(&line.row) - SPACE_MD;
    if matches!(line.row.kind, RowKind::Request { .. }) {
        let available = (width - method_column() - RENAME_PADDING - 2.0).max(1.0);
        let lines = (line.label.width() / available).ceil().clamp(1.0, 3.0);
        return row_height() + ((lines - 1.0) * request_line_height()).ceil();
    }
    let inner_width = width - 2.0 * RENAME_PADDING;
    if line.label.width() + 2.0 > inner_width {
        rename_long_height()
    } else {
        row_height()
    }
}

fn row_indent(row: &Row) -> f32 {
    SPACE_MD + row.depth as f32 * INDENT
}

fn request_line_height() -> f32 {
    iced::widget::text::LineHeight::default()
        .to_absolute(text_sm().into())
        .0
}

// Use the same first-line box as the centered, single-line request label.
pub(super) fn request_padding() -> Padding {
    let inset = (row_height() - SPACE_XS - request_line_height()) / 2.0;
    [inset, RENAME_PADDING].into()
}

fn rename_input<'a>(
    t: &'static Tokens,
    row: &Row,
    editor: &'a text_editor::Content,
    height: f32,
) -> Element<'a, Message> {
    use text_editor::Status;

    let (pitch, padding) = if matches!(row.kind, RowKind::Request { .. }) {
        (request_line_height(), request_padding())
    } else {
        (line_md(), [2.0, RENAME_PADDING].into())
    };
    click_outside(
        text_editor(editor)
            .id(rename_input_id())
            .placeholder(t.tr("Name", "名称"))
            .on_action(|action| Message::Sidebar(SidebarMsg::RenameEditorAction(action)))
            .key_binding(rename_key_binding)
            .font(face(row).font())
            .size(label_size(row))
            .line_height(line(pitch))
            .height(height - SPACE_XS)
            .padding(padding)
            .wrapping(Wrapping::WordOrGlyph)
            .style(move |_, status| text_editor::Style {
                background: Background::Color(t.surface),
                border: Border {
                    color: field::field_border(
                        t,
                        Surface::Canvas,
                        matches!(status, Status::Hovered | Status::Focused { .. }),
                    ),
                    width: 1.0,
                    radius: RADIUS_SM.into(),
                },
                placeholder: t.text_subtle,
                value: t.text,
                selection: field::selection(t),
            }),
        Message::Sidebar(SidebarMsg::RenameFinished),
    )
}

fn rename_key_binding(key: text_editor::KeyPress) -> Option<text_editor::Binding<Message>> {
    use text_editor::Binding;

    let chord = command_chord(key.modifiers);
    if let Some(redo) =
        crate::ui::widgets::key_guard::history_key(&key.key, key.physical_key, key.modifiers)
    {
        return Some(Binding::Custom(Message::Sidebar(if redo {
            SidebarMsg::RenameRedo
        } else {
            SidebarMsg::RenameUndo
        })));
    }
    let binding = match Binding::from_key_press(key) {
        Some(Binding::Enter) => Some(Binding::Custom(Message::Sidebar(
            SidebarMsg::RenameFinished,
        ))),
        Some(Binding::Unfocus) => Some(Binding::Custom(Message::Sidebar(SidebarMsg::CancelRename))),
        binding => binding,
    };
    guard_editor_binding(chord, binding)
}

/// The child row of an open collection or folder that has none: an action
/// rather than a dead "empty" label.
fn empty_row(
    t: &'static Tokens,
    parent_id: String,
    depth: usize,
    parent_is_collection: bool,
) -> Element<'static, Message> {
    let content = row![
        icons::plus().size(ICON_SM),
        text(t.tr("Add a request", "添加请求")).size(text_sm()),
    ]
    .spacing(SPACE_XS + 2.0)
    .align_y(Alignment::Center);
    let add = iced::widget::button(content)
        .on_press(Message::Sidebar(SidebarMsg::NewRequestIn {
            parent_id,
            parent_is_collection,
        }))
        .padding([0.0, SPACE_XS])
        .height(CONTROL_SM)
        .style(move |_, status| button::style(t, button::Variant::Ghost, status));
    container(add)
        .padding(Padding {
            left: SPACE_MD + depth as f32 * INDENT - SPACE_XS,
            ..Padding::ZERO
        })
        .height(row_height())
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::keyboard::{Key, Modifiers, key};

    #[test]
    fn methods_longer_than_four_characters_keep_three() {
        assert_eq!(short_method("OPTIONS"), "OPT");
        assert_eq!(short_method("DELETE"), "DEL");
        assert_eq!(short_method("PATCH"), "PAT");
        for kept in ["GET", "POST", "PUT", "HEAD"] {
            assert_eq!(
                short_method(kept),
                kept,
                "four characters or fewer stay whole"
            );
        }
    }

    #[test]
    fn the_method_column_fits_the_widest_method_and_is_one_gap_wide() {
        let widest = HttpMethod::all()
            .iter()
            .map(|m| Measured::new(short_method(m.as_str()), text_caption(), Face::Mono).width())
            .fold(0.0, f32::max);
        for method in HttpMethod::all() {
            let label =
                Measured::new(short_method(method.as_str()), text_caption(), Face::Mono).width();
            assert!(
                method_label_width() >= label,
                "{} needs {:.1}px in {:.1}px",
                method.as_str(),
                label,
                method_label_width()
            );
        }
        assert!(
            method_label_width() - widest <= SPACE_XS,
            "no dead space around the widest method"
        );
        assert_eq!(
            method_column(),
            method_label_width() + METHOD_GAP,
            "lead width is column plus one gap"
        );
        assert_eq!(method_column() % SPACE_XS, 0.0, "on the spacing grid");
    }

    fn rename_press(modifiers: Modifiers) -> text_editor::KeyPress {
        text_editor::KeyPress {
            key: Key::Character("z".into()),
            modified_key: Key::Character("z".into()),
            physical_key: key::Physical::Code(key::Code::KeyZ),
            modifiers,
            text: Some("z".into()),
            status: text_editor::Status::Focused { is_hovered: false },
        }
    }

    /// The method label's baseline meets the name's after layout: the
    /// correction has to reach the laid-out text, not just the metrics.
    #[test]
    fn the_method_label_baseline_meets_the_name() {
        use iced::advanced::renderer::Headless;
        use iced::advanced::widget::{Id, Operation};
        use iced::{Pixels, Rectangle};
        use iced_runtime::user_interface::{Cache, UserInterface};

        #[derive(Default)]
        struct Texts(Vec<(String, Rectangle)>);

        impl Operation for Texts {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
                operate(self);
            }

            fn text(&mut self, _id: Option<&Id>, bounds: Rectangle, text: &str) {
                self.0.push((text.to_owned(), bounds));
            }
        }

        let t = Tokens::for_theme(0);
        let line = Line {
            row: Row {
                id: "request".into(),
                name: "New Request".into(),
                depth: 1,
                kind: RowKind::Request {
                    collection_id: "collection".into(),
                    method: HttpMethod::Options,
                },
            },
            label: Measured::new("New Request", text_sm(), Face::Regular),
            fitted: None,
        };
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::UI_FONT,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(
            body(t, &line, None),
            iced::Size::new(400.0, 60.0),
            Cache::default(),
            &mut renderer,
        );
        let mut texts = Texts::default();
        ui.operate(&renderer, &mut texts);
        let method = find(&texts.0, "OPT");
        let name = find(&texts.0, "New Request");
        // The two fonts have different ascenders even at the same size.
        let method_baseline = method.y + text_caption() * 1.02;
        let name_baseline = name.y + text_sm() * 0.968_75;
        assert!(
            (method_baseline - name_baseline).abs() < 0.5,
            "method at {method:?}, name at {name:?}"
        );

        fn find(texts: &[(String, Rectangle)], wanted: &str) -> Rectangle {
            texts
                .iter()
                .find(|(text, _)| text == wanted)
                .unwrap_or_else(|| panic!("'{wanted}' is laid out: {texts:?}"))
                .1
        }
    }

    #[test]
    fn command_z_undoes_instead_of_inserting_a_z() {
        let command = if cfg!(target_os = "macos") {
            Modifiers::LOGO
        } else {
            Modifiers::CTRL
        };
        assert!(matches!(
            rename_key_binding(rename_press(command)),
            Some(text_editor::Binding::Custom(Message::Sidebar(
                SidebarMsg::RenameUndo
            )))
        ));
        assert!(matches!(
            rename_key_binding(rename_press(command | Modifiers::SHIFT)),
            Some(text_editor::Binding::Custom(Message::Sidebar(
                SidebarMsg::RenameRedo
            )))
        ));
        assert!(matches!(
            rename_key_binding(rename_press(Modifiers::empty())),
            Some(text_editor::Binding::Insert('z'))
        ));
    }

    #[test]
    fn shortcut_chords_do_not_type_into_a_rename() {
        let s = text_editor::KeyPress {
            key: iced::keyboard::Key::Character("s".into()),
            modified_key: iced::keyboard::Key::Character("s".into()),
            physical_key: iced::keyboard::key::Physical::Code(iced::keyboard::key::Code::KeyS),
            modifiers: Modifiers::CTRL,
            text: Some("s".into()),
            status: text_editor::Status::Focused { is_hovered: false },
        };
        assert!(rename_key_binding(s).is_none());
    }
}

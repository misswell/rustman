//! Environments: one row each, the active one marked like a selection, and
//! each expanded environment with its own two-column table.

use iced::widget::{Space, column, container, hover, row, stack, text, text_editor, text_input};
use iced::{Alignment, Background, Element, Length, Padding};

use crate::app::AppState;
use crate::domain::environment::AppEnvironment;
use crate::message::{Message, SidebarMsg};
use crate::state::sidebar::{EnvEditRow, RenameTarget, rename_input_id, shadowed};
use crate::ui::components::button::{self, Size, Variant, button_with_icon};
use crate::ui::components::click_outside::click_outside;
use crate::ui::components::icon_button::{IconSize, icon_button, icon_button_toggled};
use crate::ui::components::menu::{self, Align, Entry, Item};
use crate::ui::components::{Surface, field, hairline, scroll, tooltip};
use crate::ui::icons;
use crate::ui::theme::{
    CONTROL_SM, HAIRLINE, ICON_LG, ICON_SM, MONO, RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_XL,
    SPACE_XS, TAB_INDICATOR, TAB_STRIP_HEIGHT, Tokens, UI_FONT, UI_FONT_MEDIUM, line, line_md,
    line_sm, row_height, text_caption, text_lg, text_md, text_sm,
};
use crate::ui::tree_label::{Face, baseline_shift, on_baseline};
use crate::ui::widgets::shortcut_guard::{command_chord, guard_editor_binding, guard_input};

/// The chevron box in front of each name, as in the collections tree.
const DISCLOSURE: f32 = ICON_LG;
/// Where names and variables start: under the parent's name.
const INSET: f32 = SPACE_MD + DISCLOSURE + SPACE_XS;
/// Room kept free at the right for the row's "…" or remove button.
const ACTIONS: f32 = CONTROL_SM + SPACE_MD;
/// Share of a variable row given to the key.
const KEY_PORTION: u16 = 2;
const VALUE_PORTION: u16 = 3;
const MENU_WIDTH: f32 = 200.0;
/// Two lines at rest, six before the editor scrolls its own contents.
fn value_editor_min_height() -> f32 {
    2.0 * line_sm() + 2.0 * SPACE_XS
}
fn value_editor_max_height() -> f32 {
    6.0 * line_sm() + 2.0 * SPACE_XS
}

pub fn view(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let body: Element<'_, Message> = if state.environments.is_empty() {
        empty_state(t)
    } else {
        let mut list = column![].padding([SPACE_XS, 0.0]);
        let query = state.sidebar.environment_filter.trim().to_lowercase();
        let mut shown = 0;
        for env in &state.environments {
            if !query.is_empty()
                && state.sidebar.filtered_environment_edit.as_ref() != Some(&env.id)
                && !env.name.to_lowercase().contains(&query)
                && !env
                    .variables
                    .keys()
                    .any(|key| key.to_lowercase().contains(&query))
                && !state
                    .sidebar
                    .env_edit_rows
                    .get(&env.id)
                    .is_some_and(|rows| rows.iter().any(|r| r.key.to_lowercase().contains(&query)))
            {
                continue;
            }
            shown += 1;
            let rows = state.sidebar.env_edit_rows.get(&env.id);
            // Keep a stable parent per environment so opening an earlier one
            // does not shift later editors into a different widget tree.
            let mut section = column![environment_row(state, t, env, rows.is_some())];
            if let Some(rows) = rows {
                section = section.push(variables(t, &env.id, rows));
            }
            list = list.push(section);
        }
        if shown == 0 {
            list = list.push(super::no_matches(t));
        }
        column![
            super::search(
                t,
                t.tr("Environment or key", "搜索环境或变量名"),
                &state.sidebar.environment_filter,
                SidebarMsg::EnvironmentFilter
            ),
            scroll::vertical(t, list).height(Length::Fill)
        ]
        .height(Length::Fill)
        .into()
    };
    super::undo::layer(
        state,
        column![header(t), hairline(t), body]
            .height(Length::Fill)
            .into(),
    )
}

fn header<'a>(t: &'static Tokens) -> Element<'a, Message> {
    let new = button_with_icon(
        t,
        icons::plus(),
        t.tr("New", "新建"),
        Variant::Secondary,
        Size::Regular,
    )
    .on_press(Message::Sidebar(SidebarMsg::EnvironmentCreated));
    container(
        row![
            text(t.tr("Environments", "环境"))
                .size(text_lg())
                .font(UI_FONT_MEDIUM)
                .color(t.text),
            Space::new().width(Length::Fill),
            new,
        ]
        .align_y(Alignment::Center),
    )
    .height(TAB_STRIP_HEIGHT - HAIRLINE)
    .padding(Padding {
        left: SPACE_LG,
        right: SPACE_MD,
        ..Padding::ZERO
    })
    .align_y(Alignment::Center)
    .into()
}

fn environment_row<'a>(
    state: &'a AppState,
    t: &'static Tokens,
    env: &'a AppEnvironment,
    open: bool,
) -> Element<'a, Message> {
    if let Some(rename) = state
        .sidebar
        .renaming
        .as_ref()
        .filter(|r| r.target.id() == env.id)
        && let Some(editor) = &rename.editor
    {
        return rename_row(t, editor);
    }
    let chevron = if open {
        icons::chevron_down()
    } else {
        icons::chevron_right()
    };
    let mut content = row![
        container(chevron.size(ICON_SM).color(t.text_muted))
            .center_x(DISCLOSURE)
            .center_y(DISCLOSURE),
        Space::new().width(SPACE_XS),
        text(env.name.as_str())
            .size(text_md())
            .font(if env.is_active {
                UI_FONT_MEDIUM
            } else {
                UI_FONT
            })
            .color(t.text)
            .width(Length::Fill)
            .wrapping(iced_core::text::Wrapping::None),
    ]
    .align_y(Alignment::Center);
    if env.is_active {
        content = content.push(on_baseline(
            text(t.tr("Active", "当前使用"))
                .size(text_caption())
                .font(UI_FONT_MEDIUM)
                .color(t.accent_text),
            baseline_shift(text_md(), Face::Medium, text_caption(), Face::Medium),
        ));
    }
    let active = env.is_active;
    let fill = active.then_some(t.accent_soft);
    let inset = if active {
        SPACE_MD - TAB_INDICATOR
    } else {
        SPACE_MD
    };
    let padded = container(content)
        .height(Length::Fill)
        .align_y(Alignment::Center)
        .padding(Padding {
            left: inset,
            right: ACTIONS,
            ..Padding::ZERO
        });
    let inner: Element<'a, Message> = if active {
        row![accent_bar(t), padded].into()
    } else {
        padded.into()
    };
    let base = iced::widget::button(inner)
        .on_press(Message::Sidebar(SidebarMsg::EnvironmentToggleEdit(
            env.id.clone(),
        )))
        .width(Length::Fill)
        .height(row_height())
        .padding(0)
        .style(move |_, status| {
            use iced::widget::button::Status;
            let hovered = matches!(status, Status::Hovered | Status::Pressed);
            iced::widget::button::Style {
                background: fill.or(hovered.then_some(t.hover)).map(Background::Color),
                text_color: t.text,
                ..Default::default()
            }
        });
    let base = iced::widget::mouse_area(base).on_right_press(Message::Sidebar(
        SidebarMsg::ContextMenuOpened(env.id.clone()),
    ));
    let menu_open = state.sidebar.context_menu.as_deref() == Some(env.id.as_str());
    let more = icon_button_toggled(t, icons::more(), IconSize::Small, menu_open).on_press(
        Message::Sidebar(SidebarMsg::ContextMenuOpened(env.id.clone())),
    );
    let actions = container(more)
        .width(Length::Fill)
        .height(row_height())
        .align_x(Alignment::End)
        .align_y(Alignment::Center)
        .padding(Padding {
            right: SPACE_XS,
            ..Padding::ZERO
        });
    if !menu_open {
        return hover(base, actions);
    }
    let panel = menu::panel(t, environment_menu(t, env), MENU_WIDTH);
    menu::popover(
        stack![base, actions],
        Some(panel),
        Align::End,
        Message::Sidebar(SidebarMsg::ContextMenuClosed),
    )
}

fn environment_menu(t: &'static Tokens, env: &AppEnvironment) -> Vec<Entry<'static, Message>> {
    let side = Message::Sidebar;
    let mut entries = Vec::new();
    if !env.is_active {
        entries.push(
            Item::new(
                t.tr("Use this environment", "使用此环境"),
                side(SidebarMsg::EnvironmentSelected(env.id.clone())),
            )
            .icon(icons::check())
            .into(),
        );
    }
    entries.push(
        Item::new(
            t.tr("Rename", "重命名"),
            side(SidebarMsg::RenameStarted(RenameTarget::Environment {
                id: env.id.clone(),
            })),
        )
        .icon(icons::edit())
        .into(),
    );
    entries.push(
        Item::new(
            t.tr("Duplicate environment", "复制环境"),
            side(SidebarMsg::DuplicateEnvironment(env.id.clone())),
        )
        .icon(icons::copy())
        .into(),
    );
    entries.push(Entry::Separator);
    entries.push(
        Item::new(
            t.tr("Delete", "删除"),
            side(SidebarMsg::EnvironmentDeleted(env.id.clone())),
        )
        .icon(icons::trash())
        .styled(t.on_raised.status.error, UI_FONT)
        .into(),
    );
    entries
}

fn accent_bar<'a>(t: &'static Tokens) -> Element<'a, Message> {
    container(Space::new().width(TAB_INDICATOR).height(Length::Fill))
        .style(move |_| container::Style {
            background: Some(Background::Color(t.accent)),
            ..Default::default()
        })
        .into()
}

fn rename_row<'a>(t: &'static Tokens, editor: &'a text_editor::Content) -> Element<'a, Message> {
    use text_editor::Status;

    // Clicking away commits the name, the way closing the field does in
    // every other inline editor here.
    let input = click_outside(
        text_editor(editor)
            .id(rename_input_id())
            .placeholder(t.tr("Name", "名称"))
            .on_action(|action| Message::Sidebar(SidebarMsg::RenameEditorAction(action)))
            .key_binding(rename_key_binding)
            .font(UI_FONT)
            .size(text_md())
            .line_height(line(line_md()))
            .padding([2.0, SPACE_XS + 2.0])
            .wrapping(iced_core::text::Wrapping::WordOrGlyph)
            .style(move |_, status| text_editor::Style {
                background: Background::Color(t.surface),
                border: iced::Border {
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
    );
    container(input)
        .padding(Padding {
            left: INSET - SPACE_XS - 2.0,
            right: SPACE_MD,
            ..Padding::ZERO
        })
        .height(row_height())
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .into()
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

/// The open environment's variables: key and value cells that stay
/// borderless until focused, a remove button on hover, and an add row.
fn variables<'a>(
    t: &'static Tokens,
    env_id: &'a str,
    rows: &'a [EnvEditRow],
) -> Element<'a, Message> {
    let columns = row![
        text(t.tr("Variable", "变量"))
            .size(text_caption())
            .font(UI_FONT_MEDIUM)
            .color(t.text_muted)
            .width(Length::FillPortion(KEY_PORTION)),
        text(t.tr("Value", "值"))
            .size(text_caption())
            .font(UI_FONT_MEDIUM)
            .color(t.text_muted)
            .width(Length::FillPortion(VALUE_PORTION)),
    ]
    .spacing(SPACE_MD);
    let mut table = column![
        container(columns)
            .height(CONTROL_SM)
            .align_y(Alignment::End)
            .padding(Padding {
                left: INSET,
                right: ACTIONS,
                bottom: SPACE_XS,
                ..Padding::ZERO
            })
    ];
    for (index, variable) in rows.iter().enumerate() {
        table = table.push(variable_row(t, env_id, variable, shadowed(rows, index)));
    }
    let add = iced::widget::button(
        row![
            icons::plus().size(ICON_SM),
            text(t.tr("Add variable", "添加变量")).size(text_sm())
        ]
        .spacing(SPACE_XS + 2.0)
        .align_y(Alignment::Center),
    )
    .on_press(Message::Sidebar(SidebarMsg::EnvironmentVarAdded(
        env_id.to_owned(),
    )))
    .padding([0.0, SPACE_XS])
    .height(CONTROL_SM)
    .style(move |_, status| button::style(t, Variant::Ghost, status));
    table
        .push(
            container(add)
                .height(row_height())
                .align_y(Alignment::Center)
                .padding(Padding {
                    left: INSET - SPACE_XS,
                    ..Padding::ZERO
                }),
        )
        .push(Space::new().height(SPACE_XS))
        .into()
}

/// One variable. A key repeating an earlier row's is shown in the error
/// color, since only the first row's value is used.
fn variable_row<'a>(
    t: &'static Tokens,
    env_id: &'a str,
    variable: &'a EnvEditRow,
    duplicate: bool,
) -> Element<'a, Message> {
    let id = variable.id.as_str();
    let cell = |placeholder: &'static str, value: &'a str| {
        text_input(placeholder, value)
            .size(text_sm())
            .font(MONO)
            .padding([SPACE_XS, SPACE_XS + 2.0])
            .style(move |_, status| field::cell(t, status))
    };
    let key_cell = guard_input(
        cell(t.tr("name", "名称"), &variable.key)
            .style(move |_, status| iced::widget::text_input::Style {
                value: if duplicate { t.status.error } else { t.text },
                ..field::cell(t, status)
            })
            .on_input(move |k| {
                Message::Sidebar(SidebarMsg::EnvironmentVarKeyChanged(
                    env_id.to_owned(),
                    id.to_owned(),
                    k,
                ))
            })
            .width(Length::FillPortion(KEY_PORTION)),
    );
    let value_cell = container(
        text_editor(variable.editor())
            .placeholder(t.tr("value", "值"))
            .size(text_sm())
            .font(MONO)
            .line_height(line(line_sm()))
            .padding([SPACE_XS, SPACE_XS + 2.0])
            .min_height(value_editor_min_height())
            .max_height(value_editor_max_height())
            .style(move |_, status| value_editor_style(t, status))
            .key_binding({
                let env_id = env_id.to_owned();
                let row = id.to_owned();
                move |key| value_key_binding(key, env_id.clone(), row.clone())
            })
            .on_action(move |action| {
                Message::Sidebar(SidebarMsg::EnvironmentVarValueAction(
                    env_id.to_owned(),
                    id.to_owned(),
                    action,
                ))
            }),
    )
    .width(Length::FillPortion(VALUE_PORTION));
    let base = container(
        row![key_cell, value_cell]
            .spacing(SPACE_MD)
            .align_y(Alignment::Start),
    )
    .padding(Padding {
        left: INSET - SPACE_XS - 2.0,
        right: ACTIONS,
        ..Padding::ZERO
    });
    let remove = icon_button(t, icons::close(), IconSize::Small).on_press(Message::Sidebar(
        SidebarMsg::EnvironmentVarRemoved(env_id.to_owned(), id.to_owned()),
    ));
    let actions = container(remove)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::End)
        .align_y(Alignment::Center)
        .padding(Padding {
            right: SPACE_XS,
            ..Padding::ZERO
        });
    // The hint rides on the hover layer, which spans the row: wrapping the
    // fields instead would rebuild them, and drop the focus of the one being
    // typed in, as the name turns into a duplicate.
    let actions: Element<'a, Message> = if duplicate {
        tooltip::tooltip(
            t,
            actions,
            t.tr(
                "Duplicate name: only the first row's value is used",
                "名称重复：只使用第一行的值",
            ),
            None,
        )
    } else {
        actions.into()
    };
    hover(base, actions)
}

fn value_key_binding(
    key: text_editor::KeyPress,
    env_id: String,
    row: String,
) -> Option<text_editor::Binding<Message>> {
    use text_editor::Binding;

    let chord = command_chord(key.modifiers);
    if matches!(key.status, text_editor::Status::Focused { .. })
        && let Some(redo) =
            crate::ui::widgets::key_guard::history_key(&key.key, key.physical_key, key.modifiers)
    {
        return Some(Binding::Custom(Message::Sidebar(
            SidebarMsg::EnvironmentVarValueHistory(env_id, row, redo),
        )));
    }
    guard_editor_binding(chord, Binding::from_key_press(key))
}

fn value_editor_style(t: &Tokens, _status: text_editor::Status) -> text_editor::Style {
    text_editor::Style {
        background: Background::Color(iced::Color::TRANSPARENT),
        border: iced::Border::default(),
        placeholder: t.text_subtle,
        value: t.text,
        selection: field::selection(t),
    }
}

fn empty_state<'a>(t: &'static Tokens) -> Element<'a, Message> {
    let create = button_with_icon(
        t,
        icons::plus(),
        t.tr("Create an environment", "创建环境"),
        Variant::Secondary,
        Size::Regular,
    )
    .on_press(Message::Sidebar(SidebarMsg::EnvironmentCreated));
    container(
        column![
            text(t.tr("No environments yet", "还没有环境")).size(text_md()).line_height(line(line_md())).font(UI_FONT_MEDIUM).color(t.text),
            text(t.tr("Environments hold variables such as base_url. Use them as {{base_url}} in URLs, params, headers and bodies.", "环境用于保存变量，例如 base_url。可在 URL、参数、请求头和请求体中使用 {{base_url}}。"))
                .size(text_sm())
                .line_height(line(line_sm()))
                .color(t.text_muted),
            Space::new().height(SPACE_XS),
            create,
        ]
        .spacing(SPACE_XS),
    )
    .padding([SPACE_XL, SPACE_LG])
    .into()
}

#[cfg(test)]
mod tests {
    use iced::advanced::widget::Tree;
    use iced::advanced::widget::tree::Tag;
    use iced::keyboard::{Key, Modifiers, key};

    use super::*;

    type InputState = iced::widget::text_input::State<
        <iced::Renderer as iced::advanced::text::Renderer>::Paragraph,
    >;

    fn first_input(tree: &mut Tree) -> Option<&mut InputState> {
        if tree.tag == Tag::of::<InputState>() {
            return Some(tree.state.downcast_mut::<InputState>());
        }
        tree.children.iter_mut().find_map(first_input)
    }

    fn contains_tag(tree: &Tree, tag: Tag) -> bool {
        tree.tag == tag || tree.children.iter().any(|child| contains_tag(child, tag))
    }

    /// iced rebuilds a widget's state, focus included, when its place in
    /// the tree changes kind. Typing a name that repeats an earlier one
    /// flags the row, and the field being typed in must keep the keyboard.
    #[test]
    fn the_name_field_keeps_focus_when_it_becomes_a_duplicate() {
        let t = crate::ui::theme::Tokens::for_theme(0);
        let typed = |key: &str| EnvEditRow::new(key.to_owned(), "x".to_owned());
        let (before, after) = (typed("bas"), typed("base"));
        let mut tree = Tree::new(variable_row(t, "env", &before, false));
        first_input(&mut tree).expect("the name field").focus();

        tree.diff(variable_row(t, "env", &after, true));
        assert!(first_input(&mut tree).is_some_and(|input| input.is_focused()));
    }

    #[test]
    fn the_value_field_is_a_multiline_text_editor() {
        let t = crate::ui::theme::Tokens::for_theme(0);
        let variable = EnvEditRow::new("payload".to_owned(), "first\nsecond".to_owned());
        let editor: Element<'_, Message> = text_editor(variable.editor())
            .on_action(|_| Message::Sidebar(SidebarMsg::ContextMenuClosed))
            .into();
        let editor_tag = Tree::new(editor).tag;
        let tree = Tree::new(variable_row(t, "env", &variable, false));

        assert!(contains_tag(&tree, editor_tag));
    }

    fn value_press(modifiers: Modifiers) -> text_editor::KeyPress {
        text_editor::KeyPress {
            key: Key::Character("z".into()),
            modified_key: Key::Character("z".into()),
            physical_key: key::Physical::Code(key::Code::KeyZ),
            modifiers,
            text: Some("z".into()),
            status: text_editor::Status::Focused { is_hovered: false },
        }
    }

    #[test]
    fn command_z_undos_and_shift_command_z_redos_without_typing_z() {
        let command = if cfg!(target_os = "macos") {
            Modifiers::LOGO
        } else {
            Modifiers::CTRL
        };
        assert!(matches!(
            value_key_binding(
                value_press(command),
                "env".into(),
                "row".into()
            ),
            Some(text_editor::Binding::Custom(Message::Sidebar(
                SidebarMsg::EnvironmentVarValueHistory(env, row, false)
            ))) if env == "env" && row == "row"
        ));
        assert!(matches!(
            value_key_binding(
                value_press(command | Modifiers::SHIFT),
                "env".into(),
                "row".into()
            ),
            Some(text_editor::Binding::Custom(Message::Sidebar(
                SidebarMsg::EnvironmentVarValueHistory(env, row, true)
            ))) if env == "env" && row == "row"
        ));
        assert!(matches!(
            value_key_binding(value_press(Modifiers::empty()), "env".into(), "row".into()),
            Some(text_editor::Binding::Insert('z'))
        ));
    }

    #[test]
    fn shortcut_chords_do_not_type_into_environment_fields() {
        use crate::ui::widgets::shortcut_guard::shortcut_text_chord;
        let press = |letter: &str, code: key::Code, modifiers: Modifiers| {
            let key = Key::Character(letter.into());
            shortcut_text_chord(&key, key::Physical::Code(code), modifiers, Some(letter))
        };
        for modifiers in [Modifiers::CTRL, Modifiers::LOGO] {
            assert!(press("s", key::Code::KeyS, modifiers));
            assert!(press("w", key::Code::KeyW, modifiers));
            assert!(!press("s", key::Code::KeyS, Modifiers::empty()));
        }
        let ctrl_s = text_editor::KeyPress {
            key: Key::Character("s".into()),
            modified_key: Key::Character("s".into()),
            physical_key: key::Physical::Code(key::Code::KeyS),
            modifiers: Modifiers::CTRL,
            text: Some("s".into()),
            status: text_editor::Status::Focused { is_hovered: false },
        };
        assert!(value_key_binding(ctrl_s, "env".into(), "row".into()).is_none());
    }
}

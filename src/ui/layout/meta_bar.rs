//! The request meta row: half the tab strip's height, between it and the
//! URL row. It carries what names and steers a request without being part of
//! the address: the title (click to rename it), the breadcrumb of the saved
//! request, the environment chip, and the row actions that used to sit after
//! Send (send and save, import/copy a command).

use iced::widget::{container, row, text, text_editor};
use iced::{Alignment, Background, Border, Element, Length, Padding};

use crate::app::AppState;
use crate::domain::environment::AppEnvironment;
use crate::message::{AppMsg, MenuId, Message, RequestMsg, SidebarMsg, SidebarPanel};
use crate::state::tabs::RequestTabState;
use crate::state::title_edit::TITLE_EDITOR_ID;
use crate::ui::components::click_outside::click_outside;
use crate::ui::components::icon_button::{IconSize, icon_button, icon_button_toggled};
use crate::ui::components::menu::{self, Align, Entry, Item};
use crate::ui::components::tooltip::{shortcut, tooltip};
use crate::ui::components::{Surface, field, status_dot};
use crate::ui::icons;
use crate::ui::theme::{
    ICON_SM, META_ROW_HEIGHT, RADIUS_SM, RADIUS_XS, SPACE_LG, SPACE_MD, SPACE_XS, Tokens, UI_FONT,
    UI_FONT_MEDIUM, line, text_sm,
};
use crate::ui::widgets::key_guard::history_key;
use crate::ui::widgets::shortcut_guard::{command_chord, guard_editor_binding};
use crate::ui::widgets::typing_scope::typing_scope;

pub(crate) const META_ROW_ID: &str = "request-meta";
const TITLE_BUTTON_ID: &str = "meta-title";
const ENV_TRIGGER_ID: &str = "meta-env";
const ACTIONS_TRIGGER_ID: &str = "meta-actions";
const SEND_SAVE_ID: &str = "meta-send-save";

/// Text height inside the row: 1 px of air above and below the glyph box.
const TEXT_LINE: f32 = META_ROW_HEIGHT - 2.0;
const MENU_WIDTH: f32 = 280.0;
/// The environment name never takes more of the row than this.
const ENV_LABEL_MAX: f32 = 160.0;
const BREADCRUMB_MAX_BYTES: usize = 192;
const TITLE_MAX_BYTES: usize = 256;

pub(crate) fn view<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let tab = state.tabs.active_tab();
    let open_menu = state.chrome.open_menu;
    let editing = state
        .chrome
        .title_edit
        .as_ref()
        .filter(|edit| edit.tab_id == tab.id)
        .and_then(|edit| edit.editor.as_ref());
    let title: Element<'a, Message> = match editing {
        Some(editor) => title_editor(editor, t),
        None => title_display(state, tab, t),
    };

    let ws = tab.is_websocket();
    let mut controls = row![env_menu(
        state.active_env(),
        &state.environments,
        open_menu == Some(MenuId::Environment),
        t,
    )]
    .spacing(SPACE_XS)
    .align_y(Alignment::Center)
    .height(Length::Fill);
    if !ws {
        if !tab.is_loading && tab.workbench.page == crate::state::workbench::Page::Debug {
            controls = controls.push(send_save(tab, t));
        }
        controls = controls.push(actions_menu(open_menu == Some(MenuId::UrlActions), t));
    }

    // The URL row leaves SPACE_MD above its field. Mirror that above the meta
    // content so the title row sits equally spaced between the tab strip and
    // the address field instead of hugging the tab strip's hairline.
    container(
        row![title, controls]
            .spacing(SPACE_MD)
            .align_y(Alignment::Center)
            .height(Length::Fill),
    )
    .id(META_ROW_ID)
    .width(Length::Fill)
    .height(Length::Fixed(META_ROW_HEIGHT + SPACE_MD))
    .padding(Padding {
        top: SPACE_MD,
        left: SPACE_MD,
        right: SPACE_LG,
        ..Padding::ZERO
    })
    .align_y(Alignment::Center)
    .clip(true)
    .into()
}

/// The title, a pencil hint, and the saved request's collection/folder path.
/// The whole left side is one button: clicking it starts the rename.
fn title_display<'a>(
    state: &'a AppState,
    tab: &'a RequestTabState,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let trimmed = tab.display_name();
    let unnamed = !tab.has_title();
    let label = if unnamed && (tab.url.trim().is_empty() || trimmed == "New Request") {
        t.tr("Untitled", "未命名").to_owned()
    } else if trimmed.len() > TITLE_MAX_BYTES {
        format!(
            "{}…",
            rustman_core::text::head_capped(trimmed, TITLE_MAX_BYTES)
        )
    } else {
        trimmed.to_owned()
    };
    let mut content = row![
        text(label)
            .size(text_sm())
            .line_height(line(TEXT_LINE))
            .font(if unnamed { UI_FONT } else { UI_FONT_MEDIUM })
            .color(if unnamed { t.text_muted } else { t.text })
            .wrapping(iced_core::text::Wrapping::None),
        icons::edit().size(ICON_SM).color(t.text_subtle),
    ]
    .spacing(SPACE_XS)
    .align_y(Alignment::Center);
    if let Some(path) = breadcrumb(state, tab) {
        content = content.push(
            text(format!("/ {path}"))
                .size(text_sm())
                .line_height(line(TEXT_LINE))
                .color(t.text_muted)
                .wrapping(iced_core::text::Wrapping::None),
        );
    }
    let button = iced::widget::button(
        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Center)
            .clip(true),
    )
    .on_press(Message::Request(RequestMsg::TitleEditStarted))
    .width(Length::Fill)
    .height(Length::Fixed(META_ROW_HEIGHT))
    .padding(Padding {
        left: SPACE_XS,
        right: SPACE_XS,
        ..Padding::ZERO
    })
    .style(move |_, status| title_style(t, status));
    tooltip(
        t,
        container(button)
            .id(TITLE_BUTTON_ID)
            .width(Length::Fill)
            .height(Length::Fixed(META_ROW_HEIGHT))
            .clip(true),
        t.tr("Rename request", "重命名请求"),
        None,
    )
}

fn title_editor<'a>(editor: &'a text_editor::Content, t: &'a Tokens) -> Element<'a, Message> {
    let input = text_editor(editor)
        .id(TITLE_EDITOR_ID)
        .placeholder(t.tr("Request name", "请求名称"))
        .on_action(|action| Message::Request(RequestMsg::TitleEdited(action)))
        .key_binding(title_key_binding)
        .font(UI_FONT_MEDIUM)
        .size(text_sm())
        .line_height(line(TEXT_LINE))
        .height(Length::Fixed(META_ROW_HEIGHT))
        .padding([0.0, SPACE_XS])
        .wrapping(iced_core::text::Wrapping::None)
        .style(move |_, status| title_editor_style(t, status));
    typing_scope(
        container(click_outside(
            input,
            Message::Request(RequestMsg::TitleEditFinished),
        ))
        .width(Length::Fill)
        .height(Length::Fixed(META_ROW_HEIGHT))
        .clip(true),
    )
    .into()
}

fn title_key_binding(key: text_editor::KeyPress) -> Option<text_editor::Binding<Message>> {
    use text_editor::Binding;

    if !matches!(key.status, text_editor::Status::Focused { .. }) {
        return None;
    }
    let chord = command_chord(key.modifiers);
    if let Some(redo) = history_key(&key.key, key.physical_key, key.modifiers) {
        return Some(Binding::Custom(Message::Request(if redo {
            RequestMsg::TitleRedo
        } else {
            RequestMsg::TitleUndo
        })));
    }
    let binding = match Binding::from_key_press(key) {
        Some(Binding::Enter) => Some(Binding::Custom(Message::Request(
            RequestMsg::TitleEditFinished,
        ))),
        Some(Binding::Unfocus) => Some(Binding::Custom(Message::Request(
            RequestMsg::TitleEditCancelled,
        ))),
        binding => binding,
    };
    guard_editor_binding(chord, binding)
}

fn title_style(t: &Tokens, status: iced::widget::button::Status) -> iced::widget::button::Style {
    use iced::widget::button::Status;
    let hovered = matches!(status, Status::Hovered | Status::Pressed);
    iced::widget::button::Style {
        background: hovered.then_some(Background::Color(t.hover)),
        text_color: t.text,
        border: Border {
            radius: RADIUS_XS.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn title_editor_style(t: &Tokens, status: text_editor::Status) -> text_editor::Style {
    text_editor::Style {
        background: Background::Color(t.surface),
        border: Border {
            color: field::field_border(
                t,
                Surface::Canvas,
                matches!(
                    status,
                    text_editor::Status::Hovered | text_editor::Status::Focused { .. }
                ),
            ),
            width: 1.0,
            radius: RADIUS_XS.into(),
        },
        placeholder: t.text_subtle,
        value: t.text,
        selection: field::selection(t),
    }
}

/// The saved request's collection and folder path; an unsaved tab shows its
/// address without the scheme, which is the closest thing it has to one.
fn breadcrumb(state: &AppState, tab: &RequestTabState) -> Option<String> {
    if let Some((collection_id, request_id)) = &tab.saved_as
        && let Some(collection) = state
            .collections
            .iter()
            .find(|collection| &collection.id == collection_id)
    {
        let mut segments = vec![collection.name.clone()];
        if let Some(request) = state
            .requests
            .get(collection_id)
            .and_then(|requests| requests.iter().find(|request| &request.id == request_id))
            && let Some(path) = crate::domain::group::Group::ancestors(
                &state.groups,
                request.group_id.as_deref(),
                collection_id,
            )
        {
            segments.extend(path.iter().rev().map(|group| group.name.clone()));
        }
        let path = segments.join("/");
        return Some(cap(path, BREADCRUMB_MAX_BYTES));
    }
    let address = tab.url.trim().split(['?', '#']).next().unwrap_or_default();
    let clean = rustman_core::secrets::redact_url(address);
    let url = clean.as_str();
    if url.is_empty() {
        return None;
    }
    for scheme in ["https://", "http://", "wss://", "ws://"] {
        if url
            .get(..scheme.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
        {
            let rest = url.get(scheme.len()..).unwrap_or_default();
            return (!rest.is_empty()).then(|| cap(rest.to_owned(), BREADCRUMB_MAX_BYTES));
        }
    }
    Some(cap(url.to_owned(), BREADCRUMB_MAX_BYTES))
}

fn cap(text: String, max_bytes: usize) -> String {
    if text.len() > max_bytes {
        format!("{}…", rustman_core::text::head_capped(&text, max_bytes))
    } else {
        text
    }
}

fn send_save<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    tooltip(
        t,
        container(
            icon_button(t, icons::import(), IconSize::Compact).on_press_maybe(
                (!tab.url.trim().is_empty()).then_some(Message::Request(RequestMsg::SendAndSave)),
            ),
        )
        .id(SEND_SAVE_ID),
        t.tr("Send and save response", "发送并保存响应"),
        None,
    )
}

fn actions_menu<'a>(open: bool, t: &'a Tokens) -> Element<'a, Message> {
    let trigger = icon_button_toggled(t, icons::ellipsis(), IconSize::Compact, open)
        .on_press(Message::App(AppMsg::MenuToggled(MenuId::UrlActions)));
    let panel = open.then(|| {
        menu::panel(
            t,
            vec![
                Item::new(
                    t.tr("Save as…", "另存为…"),
                    Message::Workbench(crate::state::workbench::Action::SaveAs),
                )
                .icon(icons::file_plus())
                .into(),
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
        container(menu::popover(
            trigger,
            panel,
            Align::End,
            Message::App(AppMsg::MenuDismissed),
        ))
        .id(ACTIONS_TRIGGER_ID),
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
        container(
            row![
                status_dot::dot(dot),
                container(
                    text(name)
                        .size(text_sm())
                        .line_height(line(TEXT_LINE))
                        .wrapping(iced_core::text::Wrapping::None)
                )
                .max_width(ENV_LABEL_MAX)
                .clip(true),
                icons::chevron_down().size(text_sm()).color(t.text_muted),
            ]
            .spacing(SPACE_XS)
            .align_y(Alignment::Center),
        )
        .height(Length::Fill)
        .align_y(Alignment::Center)
        .padding(Padding {
            left: 6.0,
            right: SPACE_XS,
            ..Padding::ZERO
        }),
    )
    .on_press(Message::App(AppMsg::MenuToggled(MenuId::Environment)))
    .height(Length::Fixed(META_ROW_HEIGHT))
    .padding(0)
    .style(move |_, status| env_chip_style(t, status, open));
    let panel = open.then(|| menu::panel(t, env_entries(env, environments), MENU_WIDTH));
    tooltip(
        t,
        container(menu::popover(
            trigger,
            panel,
            Align::End,
            Message::App(AppMsg::MenuDismissed),
        ))
        .id(ENV_TRIGGER_ID),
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

#[cfg(test)]
mod tests {
    use iced::advanced::clipboard;
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::Operation;
    use iced::advanced::widget::operation::{self, Outcome};
    use iced::keyboard::key::Physical;
    use iced::keyboard::{Key, Location, Modifiers};
    use iced::widget::text_editor::Binding;
    use iced::{Event, Pixels, Point, Rectangle, Size, mouse};
    use iced_runtime::user_interface::{Cache, UserInterface};

    use super::*;
    use crate::domain::collection::{Collection, SavedRequest};
    use crate::domain::group::Group;
    use crate::state::title_edit::TitleEdit;
    use crate::test_support::TempDir;
    use crate::ui::layout::tab_bar::TAB_STRIP_ID;
    use crate::ui::request::url_bar::URL_EDITOR_ID;
    use crate::ui::theme::UI_FONT;

    #[derive(Default)]
    struct ById {
        wanted: Option<iced::advanced::widget::Id>,
        bounds: Option<Rectangle>,
    }

    impl ById {
        fn new(id: &str) -> Self {
            Self {
                wanted: Some(id.to_owned().into()),
                bounds: None,
            }
        }
    }

    impl Operation<Rectangle> for ById {
        fn traverse(&mut self, children: &mut dyn FnMut(&mut dyn Operation<Rectangle>)) {
            if self.bounds.is_none() {
                children(&mut iced::advanced::widget::operation::black_box(self));
            }
        }

        fn container(&mut self, id: Option<&iced::advanced::widget::Id>, bounds: Rectangle) {
            if id.is_some_and(|id| self.wanted.as_ref() == Some(id)) {
                self.bounds = Some(bounds);
            }
        }

        fn focusable(
            &mut self,
            id: Option<&iced::advanced::widget::Id>,
            bounds: Rectangle,
            _: &mut dyn iced::advanced::widget::operation::Focusable,
        ) {
            self.container(id, bounds);
        }

        fn scrollable(
            &mut self,
            id: Option<&iced::advanced::widget::Id>,
            bounds: Rectangle,
            _: Rectangle,
            _: iced::Vector,
            _: &mut dyn iced::advanced::widget::operation::scrollable::Scrollable,
        ) {
            self.container(id, bounds);
        }

        fn finish(&self) -> Outcome<Rectangle> {
            self.bounds.map_or(Outcome::None, Outcome::Some)
        }
    }

    #[derive(Default)]
    struct Texts(Vec<String>);

    impl Operation<Vec<String>> for Texts {
        fn traverse(&mut self, children: &mut dyn FnMut(&mut dyn Operation<Vec<String>>)) {
            children(&mut operation::black_box(self));
        }

        fn text(
            &mut self,
            _id: Option<&iced::advanced::widget::Id>,
            _bounds: Rectangle,
            text: &str,
        ) {
            self.0.push(text.to_owned());
        }

        fn finish(&self) -> Outcome<Vec<String>> {
            Outcome::Some(self.0.clone())
        }
    }

    fn renderer() -> iced::Renderer {
        iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            UI_FONT,
            Pixels(crate::ui::theme::text_md()),
            Some("tiny-skia"),
        ))
        .expect("software renderer")
    }

    fn app() -> (AppState, TempDir) {
        let dir = TempDir::new("meta-bar");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state
            .tabs
            .active_tab_mut()
            .set_url("https://example.com/users".to_owned());
        state.tabs.reveal_active();
        (state, dir)
    }

    #[test]
    fn a_focused_title_keeps_undo_for_itself() {
        let (mut state, _dir) = app();
        let tab = state.tabs.active_tab();
        let tab_id = tab.id.clone();
        let original = tab.title.clone();
        state.chrome.title_edit = Some(TitleEdit::new(tab_id, original, "Old"));
        let tokens = state.tokens();
        let mut renderer = renderer();
        let mut ui = UserInterface::build(
            super::view(&state, tokens),
            Size::new(760.0, META_ROW_HEIGHT),
            Cache::default(),
            &mut renderer,
        );
        let at = find(&mut ui, &renderer, TITLE_EDITOR_ID)
            .expect("the title editor")
            .center();
        let _ = click(&mut ui, &mut renderer, at);

        let cmd = if cfg!(target_os = "macos") {
            Modifiers::LOGO
        } else {
            Modifiers::CTRL
        };
        let key = |letter: &str, code: iced::keyboard::key::Code, modifiers, text: Option<&str>| {
            Event::Keyboard(iced::keyboard::Event::KeyPressed {
                key: Key::Character(letter.into()),
                modified_key: Key::Character(letter.into()),
                physical_key: Physical::Code(code),
                location: Location::Standard,
                modifiers,
                text: text.map(Into::into),
                repeat: false,
            })
        };
        let mut messages = Vec::new();
        ui.update(
            &[key("z", iced::keyboard::key::Code::KeyZ, cmd, Some("z"))],
            mouse::Cursor::Unavailable,
            &mut renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::Request(RequestMsg::TitleUndo))),
            "{messages:?}"
        );
        assert!(
            !messages
                .iter()
                .any(|m| matches!(m, Message::Request(RequestMsg::Undo))),
            "the title field must not undo the request: {messages:?}"
        );
        assert!(
            !messages.iter().any(|m| matches!(
                m,
                Message::Request(RequestMsg::TitleEdited(
                    iced::widget::text_editor::Action::Edit(
                        iced::widget::text_editor::Edit::Insert('z')
                    )
                ))
            )),
            "the chord typed a z: {messages:?}"
        );
    }

    #[test]
    fn the_meta_row_fits_compact_controls() {
        assert_eq!(META_ROW_HEIGHT, crate::ui::theme::CONTROL_SM);
        assert_eq!(IconSize::Compact.side(), META_ROW_HEIGHT);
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

    #[test]
    fn the_row_sits_between_the_tab_strip_and_the_url_row() {
        let (state, _dir) = app();
        let mut renderer = renderer();
        let mut ui = UserInterface::build(
            crate::ui::layout::view(&state),
            Size::new(1280.0, 800.0),
            Cache::default(),
            &mut renderer,
        );
        let strip = find(&mut ui, &renderer, TAB_STRIP_ID).expect("the tab strip");
        let meta = find(&mut ui, &renderer, META_ROW_ID).expect("the meta row");
        let url = find(&mut ui, &renderer, URL_EDITOR_ID).expect("the URL editor");

        assert!(
            (meta.height - (META_ROW_HEIGHT + SPACE_MD)).abs() < 0.5,
            "the meta row is {} tall",
            meta.height
        );
        assert!(strip.y + strip.height <= meta.y + 0.5, "{strip:?} {meta:?}");
        assert!(meta.y + meta.height <= url.y + 0.5, "{meta:?} {url:?}");
    }

    #[test]
    fn the_title_row_has_equal_air_above_and_below() {
        let (mut state, _dir) = app();
        let tab = state.tabs.active_tab();
        let tab_id = tab.id.clone();
        let title = tab.title.clone();
        state.chrome.title_edit = Some(TitleEdit::new(tab_id, title, "Old"));
        let mut renderer = renderer();
        let mut ui = UserInterface::build(
            crate::ui::layout::view(&state),
            Size::new(1280.0, 800.0),
            Cache::default(),
            &mut renderer,
        );
        let strip = find(&mut ui, &renderer, TAB_STRIP_ID).expect("the tab strip");
        let field = find(
            &mut ui,
            &renderer,
            crate::ui::request::url_bar::URL_FIELD_ID,
        )
        .expect("the URL field");
        let editor = find(&mut ui, &renderer, TITLE_EDITOR_ID).expect("the title editor");
        let workflow =
            find(&mut ui, &renderer, crate::ui::workbench::BAR_ID).expect("the workflow bar");
        assert!((workflow.y - (strip.y + strip.height)).abs() < 0.5);
        let above = editor.y - (workflow.y + workflow.height);
        let below = field.y - (editor.y + editor.height);
        assert!(
            (above - below).abs() < 0.5,
            "title editor air: above {above}, below {below}"
        );
        assert!(
            (above - SPACE_MD).abs() < 0.5,
            "expected {SPACE_MD} px above the title editor, got {above}"
        );
    }

    fn find(
        ui: &mut UserInterface<'_, Message, iced::Theme, iced::Renderer>,
        renderer: &iced::Renderer,
        id: &str,
    ) -> Option<Rectangle> {
        let mut op = ById::new(id);
        ui.operate(renderer, &mut operation::black_box(&mut op));
        match op.finish() {
            Outcome::Some(bounds) => Some(bounds),
            _ => None,
        }
    }

    fn click(
        ui: &mut UserInterface<'_, Message, iced::Theme, iced::Renderer>,
        renderer: &mut iced::Renderer,
        at: Point,
    ) -> Vec<Message> {
        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let release = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
        let mut messages = Vec::new();
        ui.update(
            &[press, release],
            mouse::Cursor::Available(at),
            renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        messages
    }

    #[test]
    fn the_row_controls_emit_their_messages() {
        let (state, _dir) = app();
        let tokens = state.tokens();
        let mut renderer = renderer();
        let mut ui = UserInterface::build(
            super::view(&state, tokens),
            Size::new(760.0, META_ROW_HEIGHT),
            Cache::default(),
            &mut renderer,
        );
        let at = find(&mut ui, &renderer, TITLE_BUTTON_ID)
            .expect("title")
            .center();
        let messages = click(&mut ui, &mut renderer, at);
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::Request(RequestMsg::TitleEditStarted))),
            "{messages:?}"
        );

        let at = find(&mut ui, &renderer, ENV_TRIGGER_ID)
            .expect("env")
            .center();
        let messages = click(&mut ui, &mut renderer, at);
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::App(AppMsg::MenuToggled(MenuId::Environment)))),
            "{messages:?}"
        );
        let at = find(&mut ui, &renderer, ACTIONS_TRIGGER_ID)
            .expect("actions")
            .center();
        let messages = click(&mut ui, &mut renderer, at);
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::App(AppMsg::MenuToggled(MenuId::UrlActions)))),
            "{messages:?}"
        );
        let at = find(&mut ui, &renderer, SEND_SAVE_ID)
            .expect("send and save")
            .center();
        let messages = click(&mut ui, &mut renderer, at);
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::Request(RequestMsg::SendAndSave))),
            "{messages:?}"
        );
    }

    #[test]
    fn an_empty_url_disables_send_and_save() {
        let (mut state, _dir) = app();
        state.tabs.active_tab_mut().url.clear();
        let tokens = state.tokens();
        let mut renderer = renderer();
        let mut ui = UserInterface::build(
            super::view(&state, tokens),
            Size::new(760.0, META_ROW_HEIGHT),
            Cache::default(),
            &mut renderer,
        );
        let at = find(&mut ui, &renderer, SEND_SAVE_ID)
            .expect("the disabled control stays visible")
            .center();
        let messages = click(&mut ui, &mut renderer, at);
        assert!(
            !messages
                .iter()
                .any(|m| matches!(m, Message::Request(RequestMsg::SendAndSave))),
            "{messages:?}"
        );
    }

    #[test]
    fn the_title_shows_the_endpoint_then_the_path() {
        let (state, _dir) = app();
        let tokens = Tokens::for_theme(0);
        let mut renderer = renderer();
        let mut ui = UserInterface::build(
            super::view(&state, tokens),
            Size::new(760.0, META_ROW_HEIGHT),
            Cache::default(),
            &mut renderer,
        );
        let mut op = Texts::default();
        ui.operate(&renderer, &mut operation::black_box(&mut op));
        let Outcome::Some(texts) = op.finish() else {
            panic!("texts")
        };
        assert!(texts.iter().any(|text| text == "users"), "{texts:?}");
        assert!(
            texts.iter().any(|text| text == "/ example.com/users"),
            "{texts:?}"
        );
    }

    #[test]
    fn a_saved_request_shows_its_collection_and_folders() {
        let (mut state, _dir) = app();
        let collection = Collection {
            id: "api".into(),
            name: "api".into(),
            created_at: 0,
            source: None,
            postman: None,
        };
        state.collections.push(collection);
        let users = Group::new("api".into(), true, "Users".into(), 0);
        let admin = Group::new(users.id.clone(), false, "Admin".into(), 0);
        state.groups.push(users);
        state.groups.push(admin.clone());
        let mut request =
            SavedRequest::new_in_group("api".into(), Some(admin.id), "List users".into(), 0);
        request.id = "list-users".into();
        state
            .requests
            .entry("api".into())
            .or_default()
            .push(request.clone());
        state.tabs.open_request(&request);

        let tokens = Tokens::for_theme(0);
        let mut renderer = renderer();
        let mut ui = UserInterface::build(
            super::view(&state, tokens),
            Size::new(960.0, META_ROW_HEIGHT),
            Cache::default(),
            &mut renderer,
        );
        let mut op = Texts::default();
        ui.operate(&renderer, &mut operation::black_box(&mut op));
        let Outcome::Some(texts) = op.finish() else {
            panic!("texts")
        };
        assert!(texts.iter().any(|text| text == "List users"), "{texts:?}");
        assert!(
            texts.iter().any(|text| text == "/ api/Users/Admin"),
            "{texts:?}"
        );
    }

    #[test]
    fn the_title_binding_keeps_history_and_commits_with_enter() {
        let cmd = if cfg!(target_os = "macos") {
            Modifiers::LOGO
        } else {
            Modifiers::CTRL
        };
        let press = |key: Key, modifiers: Modifiers, text: Option<&str>| {
            iced::widget::text_editor::KeyPress {
                key: key.clone(),
                modified_key: key,
                physical_key: Physical::Code(iced::keyboard::key::Code::KeyZ),
                modifiers,
                text: text.map(Into::into),
                status: text_editor::Status::Focused { is_hovered: false },
            }
        };
        assert!(matches!(
            title_key_binding(press(Key::Character("z".into()), cmd, Some("z"))),
            Some(Binding::Custom(Message::Request(RequestMsg::TitleUndo)))
        ));
        assert!(matches!(
            title_key_binding(press(
                Key::Character("z".into()),
                cmd | Modifiers::SHIFT,
                Some("Z")
            )),
            Some(Binding::Custom(Message::Request(RequestMsg::TitleRedo)))
        ));
        assert!(matches!(
            title_key_binding(press(
                Key::Character("z".into()),
                Modifiers::empty(),
                Some("z")
            )),
            Some(Binding::Insert('z'))
        ));
        assert!(title_key_binding(press(Key::Character("b".into()), cmd, Some("b"))).is_none());
        assert!(matches!(
            title_key_binding(press(Key::Character("v".into()), cmd, Some("v"))),
            Some(Binding::Paste)
        ));
        let enter = iced::widget::text_editor::KeyPress {
            key: Key::Named(iced::keyboard::key::Named::Enter),
            modified_key: Key::Named(iced::keyboard::key::Named::Enter),
            physical_key: Physical::Code(iced::keyboard::key::Code::Enter),
            modifiers: Modifiers::empty(),
            text: None,
            status: text_editor::Status::Focused { is_hovered: false },
        };
        assert!(matches!(
            title_key_binding(enter),
            Some(Binding::Custom(Message::Request(
                RequestMsg::TitleEditFinished
            )))
        ));
    }
}

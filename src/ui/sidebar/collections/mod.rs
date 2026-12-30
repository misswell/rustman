//! The collections tree: header with the "New" menu, then one row per
//! visible collection, folder and request.

mod cache;
mod drag_row;
mod menu;
pub mod model;
mod row;

pub use cache::TreeCache;
pub use row::{METHOD_GAP, method_column, method_label};

/// The method as the narrow column shows it: methods longer than four
/// characters keep only their first three (`OPTIONS` → `OPT`), so the column
/// fits `POST` instead of the widest method and leaves more room for names.
pub fn short_method(method: &str) -> String {
    if method.chars().count() > 4 {
        method.chars().take(3).collect()
    } else {
        method.to_owned()
    }
}

use std::ops::Range;

use iced::widget::{Space, column, container, responsive, row as hrow, text};
use iced::{Alignment, Element, Length, Padding};

use crate::app::AppState;
use crate::message::{AppMsg, ImportMsg, MenuId, Message, SidebarMsg};
use crate::ui::components::button::{self, Size, Variant, button_with_icon};
use crate::ui::components::{
    hairline,
    menu::{self as menus, Align},
    scroll,
};
use crate::ui::icons;
use crate::ui::theme::{
    HAIRLINE, ICON_SM, SPACE_LG, SPACE_MD, SPACE_XL, SPACE_XS, TAB_STRIP_HEIGHT, Tokens,
    UI_FONT_MEDIUM, line, line_md, line_sm, row_height, scaled_px, text_md, text_sm,
};

use row::{Context, Drag};

pub fn view(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let body: Element<'_, Message> = if state.collections.is_empty() {
        empty_state(t)
    } else {
        column![search(state, t), tree(state, t)]
            .height(Length::Fill)
            .into()
    };
    super::undo::layer(
        state,
        column![header(state, t), hairline(t), body]
            .height(Length::Fill)
            .into(),
    )
}

fn search<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    use crate::ui::components::{
        icon_button::{IconSize, icon_button},
        tooltip::tooltip,
    };
    let expand = if state.sidebar.tree_search.trim().is_empty() {
        state.sidebar.expanded.is_empty()
    } else {
        !state.sidebar.search_collapsed.is_empty()
    };
    let toggle = tooltip(
        t,
        icon_button(
            t,
            if expand {
                icons::chevron_down()
            } else {
                icons::chevron_up()
            },
            IconSize::Compact,
        )
        .on_press(Message::Sidebar(SidebarMsg::TreeExpandAll(expand))),
        if expand {
            t.tr("Expand all", "全部展开")
        } else {
            t.tr("Collapse all", "全部收起")
        },
        None,
    );
    let locate = tooltip(
        t,
        icon_button(t, icons::arrow_right(), IconSize::Compact).on_press_maybe(
            state
                .tabs
                .active_tab()
                .saved_as
                .as_ref()
                .map(|_| Message::Sidebar(SidebarMsg::LocateRequest)),
        ),
        t.tr("Locate current request", "定位当前接口"),
        None,
    );
    let toolbar = hrow![
        text(t.tr("APIs", "全部接口"))
            .size(text_sm())
            .color(t.text_muted),
        iced::widget::Space::new().width(Length::Fill),
        locate,
        toggle
    ]
    .align_y(Alignment::Center)
    .padding([0.0, SPACE_LG]);
    column![
        super::search(
            t,
            t.tr("Name, method or URL", "搜索名称、方法或 URL"),
            &state.sidebar.tree_search,
            SidebarMsg::TreeSearchChanged
        ),
        toolbar
    ]
    .into()
}

fn header<'a>(state: &AppState, t: &'static Tokens) -> Element<'a, Message> {
    let open = state.chrome.open_menu == Some(MenuId::SidebarNew);
    let label = hrow![
        text(t.tr("New", "新建"))
            .size(text_sm())
            .font(UI_FONT_MEDIUM),
        icons::chevron_down().size(ICON_SM).color(t.text_muted),
    ]
    .spacing(SPACE_XS)
    .align_y(Alignment::Center);
    let trigger = iced::widget::button(container(label).center_y(Length::Fill))
        .on_press(Message::App(AppMsg::MenuToggled(MenuId::SidebarNew)))
        .height(Size::Regular.height())
        .padding(Padding {
            left: SPACE_LG + HAIRLINE,
            right: SPACE_MD + HAIRLINE,
            ..Padding::ZERO
        })
        .style(move |_, status| {
            let status = if open {
                iced::widget::button::Status::Pressed
            } else {
                status
            };
            button::style(t, Variant::Ghost, status)
        });
    let panel = open.then(|| menu::new_menu(t));
    let new = menus::popover(
        trigger,
        panel,
        Align::Start,
        Message::App(AppMsg::MenuDismissed),
    );
    container(
        hrow![
            text(t.tr("Collections", "集合"))
                .size(scaled_px(15.0))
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

/// Rows per block. The tree is a column of blocks: those near the viewport
/// hold their rows, the rest are spacers just as tall, so the scroll extent
/// stays exact and every row keeps its child slot while its block is built.
const BLOCK: usize = 16;
/// Rows built past either edge of the viewport.
const OVERSCAN: f32 = 8.0;

fn tree<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    responsive(move |size| blocks(state, t, size)).into()
}

fn blocks<'a>(
    state: &'a AppState,
    t: &'static Tokens,
    viewport: iced::Size,
) -> Element<'a, Message> {
    let mut cache = state.sidebar.tree_cache.borrow_mut();
    let lines = cache.sync(state);
    if lines.is_empty() {
        return container(
            text(t.tr("No matches", "没有匹配的结果"))
                .size(text_sm())
                .color(t.text_muted),
        )
        .padding([SPACE_MD, SPACE_LG])
        .into();
    }
    let renaming = state
        .sidebar
        .renaming
        .as_ref()
        .filter(|rename| rename.editor.is_some());
    let rename_index = renaming.and_then(|rename| {
        lines
            .iter()
            .position(|line| line.row.id == rename.target.id())
    });
    let rename_height = rename_index.map_or(row_height(), |i| {
        row::rename_height(&lines[i], viewport.width)
    });
    let cx = Context {
        t,
        selected: selected_request(state),
        renaming,
        rename_height,
        menu: state.sidebar.context_menu.as_deref(),
        drag: state
            .sidebar
            .drag
            .as_ref()
            .and_then(|d| Drag::find(d, lines)),
    };
    // A row being renamed, showing its menu or pressed keeps its widgets
    // even scrolled away: they hold the focused field and the gesture.
    let keep =
        |id: &str| cx.menu == Some(id) || state.sidebar.drag.as_ref().is_some_and(|d| d.item == id);
    let kept: Vec<usize> = if cx.menu.is_none() && state.sidebar.drag.is_none() {
        Vec::new()
    } else {
        (0..lines.len())
            .filter(|&i| keep(&lines[i].row.id))
            .map(|i| i / BLOCK)
            .collect()
    };
    let rename_block = rename_index.map(|i| i / BLOCK);
    let expanded = rename_index.map(|i| (i, rename_height - row_height()));
    let near = blocks_near(
        state.sidebar.tree_scroll,
        viewport.height,
        lines.len(),
        expanded,
    );
    let built = lines
        .chunks(BLOCK)
        .enumerate()
        .map(|(b, chunk)| -> Element<'a, Message> {
            if near.contains(&b) || rename_block == Some(b) || kept.contains(&b) {
                column(
                    (b * BLOCK..)
                        .zip(chunk)
                        .map(|(i, line)| row::view(&cx, i, line)),
                )
                .into()
            } else {
                Space::new()
                    .height(chunk.len() as f32 * row_height())
                    .into()
            }
        });
    scroll::vertical(t, column(built).padding([SPACE_XS, 0.0]))
        .id("collection-tree")
        .on_scroll(|v| Message::Sidebar(SidebarMsg::TreeScrolled(v.absolute_offset().y)))
        .height(Length::Fill)
        .into()
}

/// The blocks of a `rows`-row tree scrolled to `scroll` in a `viewport`-tall
/// area that are on screen or within [`OVERSCAN`] rows of it.
fn blocks_near(
    scroll: f32,
    viewport: f32,
    rows: usize,
    expanded: Option<(usize, f32)>,
) -> Range<usize> {
    let extra = expanded.map_or(0.0, |(_, extra)| extra);
    let content = rows as f32 * row_height() + 2.0 * SPACE_XS + extra;
    let top = scroll.min(content - viewport).max(0.0) - SPACE_XS;
    // Collapse the extra editor height before mapping positions to fixed-size blocks.
    let collapse = |y: f32| match expanded {
        Some((index, extra)) => y - (y - (index + 1) as f32 * row_height()).clamp(0.0, extra),
        None => y,
    };
    let first = (collapse(top) / row_height() - OVERSCAN).max(0.0) as usize;
    let last = ((collapse(top + viewport) / row_height()).ceil() + OVERSCAN).max(0.0) as usize;
    first / BLOCK..last.min(rows).div_ceil(BLOCK)
}

/// The request open in the active tab: the tree highlights where you are.
fn selected_request(state: &AppState) -> Option<&str> {
    state
        .tabs
        .active_tab()
        .saved_as
        .as_ref()
        .map(|(_, id)| id.as_str())
}

fn empty_state(t: &'static Tokens) -> Element<'static, Message> {
    let create = button_with_icon(
        t,
        icons::folder_plus(),
        t.tr("Create a collection", "创建集合"),
        Variant::Secondary,
        Size::Regular,
    )
    .on_press(Message::Sidebar(SidebarMsg::NewCollection));
    let import = button_with_icon(
        t,
        icons::import(),
        t.tr("Import", "导入"),
        Variant::Ghost,
        Size::Regular,
    )
    .on_press(Message::Import(ImportMsg::ImportCollectionFile));
    container(
        column![
            text(t.tr("No collections yet", "还没有集合")).size(text_md()).line_height(line(line_md())).font(UI_FONT_MEDIUM).color(t.text),
            text(t.tr(
                "Collections group related requests. Save a request into one, or import from Postman, Bruno or OpenAPI.",
                "集合用于组织相关请求。将请求保存到集合，或从 Postman、Bruno 或 OpenAPI 导入。"
            ))
                .size(text_sm())
                .line_height(line(line_sm()))
                .color(t.text_muted),
            Space::new().height(SPACE_XS),
            hrow![create, import].spacing(SPACE_MD),
        ]
        .spacing(SPACE_XS),
    )
    .padding([SPACE_XL, SPACE_LG])
    .into()
}

#[cfg(test)]
mod tests {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::{Id, Operation, operation};
    use iced::{Event, Pixels, Point, Rectangle, Vector, mouse};
    use iced_runtime::user_interface::{Cache, UserInterface};

    use super::*;
    use crate::domain::collection::{Collection, SavedRequest};
    use crate::state::sidebar::{Rename, RenameTarget, rename_input_id};
    use crate::test_support::TempDir;

    const REQUESTS: usize = 2_000;

    /// What a frame of the window holds: every text, the focusable widgets' ids,
    /// and the content height of each scrollable.
    #[derive(Default)]
    struct Frame {
        texts: Vec<(String, Rectangle)>,
        focusable: Vec<(Option<Id>, Rectangle)>,
        extents: Vec<f32>,
    }

    impl Operation for Frame {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn text(&mut self, _id: Option<&Id>, bounds: Rectangle, text: &str) {
            self.texts.push((text.to_owned(), bounds));
        }

        fn focusable(
            &mut self,
            id: Option<&Id>,
            bounds: Rectangle,
            _state: &mut dyn operation::Focusable,
        ) {
            self.focusable.push((id.cloned(), bounds));
        }

        fn scrollable(
            &mut self,
            _id: Option<&Id>,
            _bounds: Rectangle,
            content: Rectangle,
            _translation: Vector,
            _state: &mut dyn operation::Scrollable,
        ) {
            self.extents.push(content.height);
        }
    }

    fn frame(state: &AppState) -> Frame {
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
        let mut frame = Frame::default();
        ui.operate(&renderer, &mut frame);
        frame
    }

    fn requests_shown(frame: &Frame) -> Vec<&str> {
        frame
            .texts
            .iter()
            .map(|(text, _)| text.as_str())
            .filter(|t| t.starts_with("Request "))
            .collect()
    }

    fn big_tree(dir: &TempDir) -> AppState {
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.collections = vec![Collection {
            id: "c".into(),
            name: "C".into(),
            created_at: 0,
            source: None,
            postman: None,
        }];
        let requests = (0..REQUESTS).map(|i| {
            SavedRequest::new_in_group("c".into(), None, format!("Request {i}"), i as i64)
        });
        state.requests.insert("c".into(), requests.collect());
        state.sidebar.expanded.insert("c".into());
        state
    }

    #[test]
    fn search_finds_nested_requests_and_restores_collapsed_folders() {
        let dir = TempDir::new("tree-search");
        let mut state = big_tree(&dir);
        let folder = crate::domain::group::Group::new("c".into(), true, "Accounts".into(), 0);
        let mut request = SavedRequest::new_in_group(
            "c".into(),
            Some(folder.id.clone()),
            "Request profile".into(),
            0,
        );
        request.url = "https://example.test/getProfile".into();
        state.requests.entry("c".into()).or_default().push(request);
        state.groups.push(folder);
        state.sidebar.expanded.clear();
        for query in ["getprofile", "PROFILE", " GET ", "accounts"] {
            state.sidebar.tree_search = query.into();
            assert!(requests_shown(&frame(&state)).contains(&"Request profile"));
        }
        state.sidebar.search_collapsed.insert("c".into());
        assert_eq!(model::rows(&state).len(), 1);
        crate::app::settle(
            &mut state,
            iced::Task::done(Message::Sidebar(SidebarMsg::TreeSearchChanged(
                "not-found".into(),
            ))),
        );
        assert!(state.sidebar.search_collapsed.is_empty());
        assert!(model::rows(&state).is_empty());
        state.sidebar.tree_search.clear();
        assert_eq!(model::rows(&state).len(), 1);
    }

    #[test]
    fn changing_density_keeps_virtual_rows_aligned() {
        use crate::ui::theme::{Density, set_density};
        let dir = TempDir::new("tree-density");
        let mut state = big_tree(&dir);
        for (density, height) in [
            (Density::Compact, 26.0),
            (Density::Spacious, 36.0),
            (Density::Standard, 30.0),
        ] {
            set_density(density);
            state.sidebar.tree_scroll = 1000.0 * height;
            let middle = frame(&state);
            let shown = requests_shown(&middle);
            assert!(shown.contains(&"Request 1000") && shown.len() < 100);
            assert!(
                middle
                    .extents
                    .contains(&((REQUESTS + 1) as f32 * height + 2.0 * SPACE_XS))
            );
        }
    }

    #[test]
    fn only_rows_near_the_viewport_are_built() {
        let dir = TempDir::new("tree-window");
        let mut state = big_tree(&dir);
        let rows = REQUESTS + 1;
        let extent = rows as f32 * row_height() + 2.0 * SPACE_XS;

        let top = frame(&state);
        let shown = requests_shown(&top);
        assert!(shown.contains(&"Request 0"));
        assert!(shown.len() < 100, "{} rows built", shown.len());
        assert!(
            top.extents.contains(&extent),
            "the tree scrolls as far as all {rows} rows"
        );

        state.sidebar.tree_scroll = 1_000.0 * row_height();
        let middle = frame(&state);
        let shown = requests_shown(&middle);
        assert!(
            shown.contains(&"Request 1000") && !shown.contains(&"Request 0"),
            "{shown:?}"
        );
        assert!(shown.len() < 100);
        assert!(middle.extents.contains(&extent));
    }

    /// The rename field stays in the tree, focused, while its row is
    /// scrolled away.
    #[test]
    fn a_row_being_renamed_is_built_wherever_the_tree_is_scrolled() {
        let dir = TempDir::new("tree-rename");
        let mut state = big_tree(&dir);
        let last = state.requests["c"][REQUESTS - 1].id.clone();
        state.sidebar.renaming = Some(Rename::new(
            RenameTarget::Request {
                id: last,
                collection_id: "c".into(),
            },
            format!("Request {}", REQUESTS - 1),
        ));
        let ids: Vec<Option<Id>> = frame(&state)
            .focusable
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert!(ids.contains(&Some(rename_input_id())));
    }

    /// The rename field's rectangle, as laid out in a frame.
    fn rename_field(frame: &Frame) -> Rectangle {
        let (_, bounds) = frame
            .focusable
            .iter()
            .find(|(id, _)| id.as_ref() == Some(&rename_input_id()))
            .expect("the rename field is on screen");
        *bounds
    }

    /// What one left press at `at` publishes.
    fn press_at(state: &AppState, at: Point) -> Vec<Message> {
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
        let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let _ = ui.update(
            &[press],
            mouse::Cursor::Available(at),
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
        messages
    }

    fn commits(messages: &[Message]) -> bool {
        messages
            .iter()
            .any(|m| matches!(m, Message::Sidebar(SidebarMsg::RenameFinished)))
    }

    /// Clicking away from an open rename keeps the name and closes the
    /// field; clicking inside it keeps editing.
    #[test]
    fn a_rename_commits_when_the_press_lands_outside_the_field() {
        let dir = TempDir::new("tree-rename-outside");
        let mut state = big_tree(&dir);
        let id = state.requests["c"][0].id.clone();
        state.sidebar.renaming = Some(Rename::new(
            RenameTarget::Request {
                id,
                collection_id: "c".into(),
            },
            "Request 0".into(),
        ));
        let field = rename_field(&frame(&state));
        let inside = Point::new(field.x + field.width / 2.0, field.y + field.height / 2.0);
        assert!(
            !commits(&press_at(&state, inside)),
            "a press in the field is editing, not committing"
        );

        for at in [
            Point::new(1_200.0, 700.0),
            Point::new(field.x + 10.0, field.y + 3.0 * row_height()),
        ] {
            assert!(
                commits(&press_at(&state, at)),
                "{at:?} is outside the field"
            );
        }
    }

    #[test]
    fn renaming_preserves_the_method_and_first_character_position() {
        use crate::ui::theme::{Density, set_density};

        let dir = TempDir::new("tree-rename-position");
        let mut state = big_tree(&dir);
        let request = &mut state.requests.get_mut("c").expect("test collection")[0];
        request.method = crate::domain::request::HttpMethod::Post;
        let target = RenameTarget::Request {
            id: request.id.clone(),
            collection_id: "c".into(),
        };
        state.tabs.active_tab_mut().saved_as = Some(("c".into(), request.id.clone()));
        let bounds = |frame: &Frame, prefix: &str| {
            frame
                .texts
                .iter()
                .find(|(text, _)| text.starts_with(prefix))
                .expect("tree label")
                .1
        };
        for density in [Density::Compact, Density::Standard, Density::Spacious] {
            set_density(density);
            for name in [
                "Request 0".to_owned(),
                format!("Request 0 {}", "long/".repeat(20)),
            ] {
                state.requests.get_mut("c").expect("test collection")[0]
                    .name
                    .clone_from(&name);
                state.sidebar.renaming = None;
                let before = frame(&state);
                state.sidebar.renaming = Some(Rename::new(target.clone(), name));
                let after = frame(&state);
                assert_eq!(bounds(&before, "POST"), bounds(&after, "POST"));
                let text = rename_field(&after).shrink(row::request_padding());
                assert_eq!(bounds(&before, "Request 0").position(), text.position());
            }
        }
    }

    #[test]
    fn renaming_a_long_name_expands_the_editor_and_scroll_extent() {
        let dir = TempDir::new("tree-long-rename");
        let mut state = big_tree(&dir);
        let request = &mut state.requests.get_mut("c").expect("test collection")[0];
        let target = RenameTarget::Request {
            id: request.id.clone(),
            collection_id: "c".into(),
        };
        state.sidebar.renaming = Some(Rename::new(target.clone(), request.name.clone()));
        let short = rename_field(&frame(&state));

        let name = format!("https://example.test/{}", "long-path/".repeat(20));
        state.requests.get_mut("c").expect("test collection")[0]
            .name
            .clone_from(&name);
        state.sidebar.renaming = Some(Rename::new(target, name));
        let long = rename_field(&frame(&state));
        assert!(long.height >= 2.0 * short.height, "{short:?} -> {long:?}");
        let expected =
            (REQUESTS + 1) as f32 * row_height() + 2.0 * SPACE_XS + long.height - short.height;
        assert!(frame(&state).extents.contains(&expected));
    }

    #[test]
    fn the_built_blocks_follow_the_scroll() {
        let viewport = 20.0 * row_height();
        assert_eq!(blocks_near(0.0, viewport, 5, None), 0..1);
        assert_eq!(blocks_near(0.0, viewport, 2_000, None), 0..2);
        assert_eq!(
            blocks_near(1_000.0 * row_height(), viewport, 2_000, None),
            61..65
        );
        assert_eq!(
            blocks_near(1.0e9, viewport, 2_000, None),
            123..125,
            "an offset past the end shows the end"
        );
        assert_eq!(blocks_near(0.0, f32::INFINITY, 2_000, None), 0..125);
        assert_eq!(
            blocks_near(
                1_000.0 * row_height() + 40.0,
                viewport,
                2_000,
                Some((5, 40.0))
            ),
            61..65
        );
    }
}

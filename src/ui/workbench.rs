use std::fmt::Write as _;

use crate::app::AppState;
use crate::message::{Message, RequestMsg, SidebarMsg};
use crate::state::tabs::RequestTabState;
use crate::state::workbench::{Action, Design, Mock, Page, Stage, get, parameter, path};
use crate::ui::components::button::{Size, Variant, button};
use crate::ui::components::tab_bar::{Tab, TabBar};
use crate::ui::components::{field, hairline, scroll};
use crate::ui::theme::{
    MONO, SPACE_LG, SPACE_MD, SPACE_XL, SPACE_XS, Tokens, UI_FONT_MEDIUM, text_md, text_sm,
};
use crate::ui::widgets::shortcut_guard::{editor_binding, guard_input};
use iced::widget::{Space, column, container, row, text, text_editor, text_input};
use iced::{Alignment, Element, Length};

pub const BAR_ID: &str = "workflow-bar";

fn stage_label(t: &Tokens, stage: Stage) -> &'static str {
    match stage {
        Stage::Developing => t.tr("Developing", "开发中"),
        Stage::Testing => t.tr("Testing", "测试中"),
        Stage::Ready => t.tr("Ready", "已完成"),
        Stage::Deprecated => t.tr("Deprecated", "已弃用"),
    }
}

pub fn bar<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let tab = state.tabs.active_tab();
    let d = get(state);
    let page = tab.workbench.page;
    let mut bar = TabBar::new(t);
    for (target, label) in [
        (Page::Debug, t.tr("Debug", "调试")),
        (Page::Design, t.tr("Design", "接口设计")),
        (Page::Cases, t.tr("Cases", "接口用例")),
        (Page::Mock, "Mock"),
        (Page::Library, t.tr("Docs", "文档中心")),
        (Page::Dictionary, t.tr("Dictionary", "数据字典")),
    ] {
        let item =
            Tab::new(label, Message::Workbench(Action::Select(target))).active(page == target);
        let item = match target {
            Page::Mock => {
                item.dot(matches!(tab.workbench.mock, Mock::Live(_)).then_some(t.status.success))
            }
            Page::Cases => item.count(
                d.case_collection
                    .as_ref()
                    .and_then(|id| state.requests.get(id))
                    .map_or(0, Vec::len),
            ),
            _ => item,
        };
        bar = bar.tab(item);
    }
    if let Some((_, id)) = &tab.saved_as {
        bar = bar.tab(Tab::new(
            t.tr("Run saved API", "单接口测试"),
            Message::Workbench(Action::Run(id.clone())),
        ));
    }
    let label = stage_label(t, d.stage);
    bar.trailing(
        button(t, label, Variant::Ghost, Size::Compact)
            .on_press(Message::Workbench(Action::Select(Page::Design))),
    )
    .into()
}

fn note<'a>(t: &Tokens, s: &'a str) -> Element<'a, Message> {
    text(s).size(text_sm()).color(t.text_muted).into()
}

fn heading<'a>(t: &Tokens, s: &'a str) -> Element<'a, Message> {
    text(s)
        .font(UI_FONT_MEDIUM)
        .size(text_md())
        .color(t.text)
        .into()
}

fn input<'a>(
    t: &'a Tokens,
    placeholder: &str,
    value: &str,
    action: impl Fn(String) -> Action + 'a,
) -> Element<'a, Message> {
    guard_input(
        text_input(placeholder, value)
            .on_input(move |v| Message::Workbench(action(v)))
            .size(text_sm())
            .padding([6, 8])
            .style(move |_, s| field::field(t, s)),
    )
}

fn editor<'a>(
    tab: &'a RequestTabState,
    t: &'a Tokens,
    placeholder: &'a str,
    height: f32,
) -> Element<'a, Message> {
    let Some(content) = &tab.workbench.editor else {
        return Space::new().into();
    };
    guard_input(
        text_editor(content)
            .placeholder(placeholder)
            .height(height)
            .font(MONO)
            .size(text_sm())
            .padding(SPACE_LG)
            .on_action(|a| Message::Workbench(Action::Notes(a)))
            .key_binding(editor_binding)
            .style(move |_, s| {
                let f = field::field(
                    t,
                    if matches!(s, text_editor::Status::Focused { .. }) {
                        text_input::Status::Focused { is_hovered: false }
                    } else {
                        text_input::Status::Active
                    },
                );
                text_editor::Style {
                    background: f.background,
                    border: f.border,
                    placeholder: f.placeholder,
                    value: f.value,
                    selection: f.selection,
                }
            }),
    )
}

fn fields(tab: &RequestTabState) -> impl Iterator<Item = (&'static str, &str)> {
    path(&tab.url)
        .split('/')
        .filter_map(parameter)
        .map(|n| ("Path", n))
        .chain(tab.params.iter().map(|p| ("Query", p.key.as_str())))
        .chain(tab.headers.iter().map(|p| ("Header", p.key.as_str())))
        .filter(|(_, s)| !s.is_empty() && s.len() <= 128)
        .take(128)
}

pub fn document(tab: &RequestTabState, d: &Design, t: &Tokens) -> String {
    // Do not resolve the URL, include authority, literal path segments,
    // request values, the response fixture or authentication in clipboard docs.
    let mut doc = format!(
        "# {} {} · {}\n\n{}\n\n",
        tab.method.as_str(),
        d.heading,
        stage_label(t, d.stage),
        d.description
    );
    for (kind, name) in fields(tab) {
        let desc = d
            .fields
            .get(&format!("{kind}.{name}"))
            .map_or("", String::as_str);
        let _ = writeln!(doc, "- {kind} · {name}  {desc}");
    }
    let _ = writeln!(
        doc,
        "\nBody · {:?}\n\nHTTP {}",
        tab.body_type,
        if d.status.is_empty() {
            "200"
        } else {
            &d.status
        }
    );
    doc
}

pub fn page<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let tab = state.tabs.active_tab();
    let d = get(state);
    let msg = Message::Workbench;
    let mut content = column![].spacing(SPACE_LG).padding(SPACE_XL);
    match tab.workbench.page {
        Page::Debug => return Space::new().into(),
        Page::Library | Page::Dictionary => return browse(state, t),
        Page::Design => {
            let mut stages = row![].spacing(SPACE_XS);
            for stage in [
                Stage::Developing,
                Stage::Testing,
                Stage::Ready,
                Stage::Deprecated,
            ] {
                stages = stages.push(
                    button(
                        t,
                        stage_label(t, stage),
                        if stage == d.stage {
                            Variant::Primary
                        } else {
                            Variant::Ghost
                        },
                        Size::Regular,
                    )
                    .on_press(msg(Action::Stage(stage))),
                );
            }
            content = content
                .push(
                    row![
                        heading(t, t.tr("API design", "接口设计")),
                        Space::new().width(Length::Fill),
                        button(
                            t,
                            t.tr("Copy Markdown", "复制 Markdown"),
                            Variant::Secondary,
                            Size::Regular
                        )
                        .on_press(msg(Action::CopyDoc))
                    ]
                    .align_y(Alignment::Center),
                )
                .push(scroll::horizontal(t, stages))
                .push(input(
                    t,
                    t.tr(
                        "Public title and route, e.g. Find order /orders/{id}",
                        "文档标题和公开路径，例如 查询订单 /orders/{id}",
                    ),
                    &d.heading,
                    Action::Heading,
                ))
                .push(editor(
                    tab,
                    t,
                    t.tr(
                        "Purpose, constraints and expected responses (local only)",
                        "填写用途、约束和预期响应，仅保存在本机",
                    ),
                    100.,
                ))
                .push(note(
                    t,
                    t.tr(
                        "Markdown includes notes and field names. Keep secrets out of notes.",
                        "文档包含说明与字段名，请勿在说明中填写密钥。",
                    ),
                ))
                .push(hairline(t))
                .push(heading(t, t.tr("Request fields", "请求字段")));
            let mut seen = std::collections::HashSet::new();
            for (kind, name) in fields(tab) {
                if !seen.insert((kind, name)) {
                    continue;
                }
                let key = format!("{kind}.{name}");
                let value = d.fields.get(&key).map_or("", String::as_str);
                let dict = state.chrome.dictionary.get(name);
                let mut field = row![
                    container(note(t, kind)).width(65),
                    text(name)
                        .size(text_sm())
                        .font(MONO)
                        .width(Length::FillPortion(1)),
                    container(input(
                        t,
                        t.tr("Type, required, description", "类型、是否必填、说明"),
                        value,
                        move |v| Action::Field(key.clone(), v)
                    ))
                    .width(Length::FillPortion(2))
                ]
                .spacing(SPACE_MD)
                .align_y(Alignment::Center);
                if dict.is_some() && value.is_empty() {
                    field = field.push(
                        button(
                            t,
                            t.tr("Use dictionary", "引用字典"),
                            Variant::Secondary,
                            Size::Compact,
                        )
                        .on_press(msg(Action::UseTerm(
                            format!("{kind}.{name}"),
                            name.to_owned(),
                        ))),
                    );
                }
                content = content.push(field);
            }
            if seen.is_empty() {
                content = content.push(note(
                    t,
                    t.tr(
                        "Add path, query or header fields in Debug.",
                        "在调试页添加路径、查询参数或请求头，字段会显示在这里。",
                    ),
                ));
            }
            content = content.push(
                button(
                    t,
                    t.tr("Edit request", "编辑请求"),
                    Variant::Secondary,
                    Size::Regular,
                )
                .on_press(msg(Action::Select(Page::Debug))),
            );
        }
        Page::Cases => {
            content=content.push(heading(t,t.tr("API cases","接口用例")))
                .push(note(t,t.tr("Save a snapshot of this request and its scripts in a separate collection. Parent settings are not copied.","将当前请求和脚本保存到独立用例集合，不复制父级配置。打开用例可单独调试、修改和保存。")));
            if tab.saved_as.is_none() {
                content = content.push(
                    button(
                        t,
                        t.tr("Save request first", "先保存接口"),
                        Variant::Primary,
                        Size::Regular,
                    )
                    .on_press(Message::Request(RequestMsg::SaveRequest)),
                );
            } else {
                content = content.push(
                    row![
                        input(
                            t,
                            t.tr("Case name", "用例名称，例如「缺少必填参数」"),
                            &tab.workbench.case_name,
                            Action::CaseName
                        ),
                        button(
                            t,
                            t.tr("Save as case", "保存为用例"),
                            Variant::Primary,
                            Size::Regular
                        )
                        .on_press_maybe(
                            (!tab.workbench.case_name.trim().is_empty()
                                && !tab.url.trim().is_empty())
                            .then_some(msg(Action::AddCase))
                        )
                    ]
                    .align_y(Alignment::Center)
                    .spacing(SPACE_MD),
                );
            }
            if let Some(id) = &d.case_collection
                && let Some(cases) = state.requests.get(id)
            {
                content = content.push(hairline(t)).push(
                    row![
                        heading(t, t.tr("Saved cases", "已保存用例")),
                        Space::new().width(Length::Fill),
                        button(
                            t,
                            t.tr("Batch test", "批量测试"),
                            Variant::Secondary,
                            Size::Regular
                        )
                        .on_press(msg(Action::Run(id.clone())))
                    ]
                    .align_y(Alignment::Center),
                );
                for case in cases.iter().take(100) {
                    content = content.push(
                        row![
                            text(case.method.as_str())
                                .font(MONO)
                                .size(text_sm())
                                .color(t.accent_text),
                            text(&case.name).size(text_sm()).width(Length::Fill),
                            button(t, t.tr("Open", "打开调试"), Variant::Ghost, Size::Compact)
                                .on_press(Message::Sidebar(SidebarMsg::RequestOpened(
                                    case.id.clone()
                                )))
                        ]
                        .spacing(SPACE_LG)
                        .align_y(Alignment::Center),
                    );
                }
                if cases.len() > 100 {
                    content = content.push(note(
                        t,
                        t.tr(
                            "Open the collection to see all cases.",
                            "此处显示前 100 个用例，可在集合中查看全部。",
                        ),
                    ));
                }
            }
        }
        Page::Mock => {
            content=content.push(heading(t,t.tr("Local Mock","本地 Mock")))
                .push(note(t,t.tr("Only the example you enter is served on this computer. Closing this tab stops the endpoint.","仅在本机返回你填写的示例。关闭标签即停止服务，请勿填写真实凭据。")));
            let live = matches!(tab.workbench.mock, Mock::Live(_));
            if let Mock::Live(url) = &tab.workbench.mock {
                content = content
                    .push(text(url).size(text_sm()).font(MONO).color(t.status.success))
                    .push(
                        row![
                            button(
                                t,
                                t.tr("Copy URL", "复制地址"),
                                Variant::Secondary,
                                Size::Regular
                            )
                            .on_press(msg(Action::CopyMock)),
                            button(
                                t,
                                t.tr("Open in Debug", "新建调试请求"),
                                Variant::Secondary,
                                Size::Regular
                            )
                            .on_press(msg(Action::TryMock)),
                            button(t, t.tr("Stop", "停止"), Variant::Ghost, Size::Regular)
                                .on_press(msg(Action::Stop))
                        ]
                        .spacing(SPACE_MD),
                    );
            }
            content = content
                .push(hairline(t))
                .push(
                    row![
                        note(t, t.tr("Status", "状态码")),
                        container(input(t, "200", &d.status, Action::Status)).width(90),
                        note(t, t.tr("Delay (ms)", "延时 (ms)")),
                        container(input(t, "0", &d.delay, Action::Delay)).width(100)
                    ]
                    .spacing(SPACE_MD)
                    .align_y(Alignment::Center),
                )
                .push(heading(t, t.tr("Example response", "响应示例")))
                .push(editor(
                    tab,
                    t,
                    t.tr(
                        "Enter JSON or text. Leave blank for an empty response.",
                        "输入 JSON 或文本，留空将返回空正文",
                    ),
                    200.,
                ))
                .push(note(
                    t,
                    t.tr(
                        "JSON or text · 32 KiB max. Restart to apply edits.",
                        "支持 JSON 或文本，最多 32 KiB。修改后重新启动生效。",
                    ),
                ))
                .push(
                    button(
                        t,
                        if live {
                            t.tr("Restart", "重新启动")
                        } else {
                            t.tr("Start Mock", "启动 Mock")
                        },
                        Variant::Primary,
                        Size::Large,
                    )
                    .on_press_maybe(
                        (!matches!(tab.workbench.mock, Mock::Starting))
                            .then_some(msg(Action::Start)),
                    ),
                );
        }
    }
    scroll::vertical(t, content.width(Length::Fill))
        .height(Length::Fill)
        .into()
}

pub fn path_view<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let mut list=column![note(t,t.tr("Use /users/:id or /users/{id}. Applying updates the URL. Environment references stay intact.","路径写法如 /users/:id 或 /users/{id}。应用后会更新 URL，保留环境变量。"))]
        .spacing(SPACE_MD).padding(SPACE_LG);
    let mut seen = std::collections::HashSet::new();
    for name in path(&tab.url)
        .split('/')
        .filter_map(parameter)
        .filter(|n| n.len() <= 128)
        .take(64)
    {
        if !seen.insert(name) {
            continue;
        }
        let value = tab
            .workbench
            .path_values
            .get(name)
            .map_or("", String::as_str);
        list = list.push(
            row![
                text(name)
                    .size(text_sm())
                    .font(MONO)
                    .width(Length::FillPortion(1)),
                container(input(t, t.tr("Value", "参数值"), value, move |v| {
                    Action::Path(name.into(), v)
                }))
                .width(Length::FillPortion(2))
            ]
            .align_y(Alignment::Center)
            .spacing(SPACE_MD),
        );
    }
    if !seen.is_empty() {
        list = list.push(
            button(
                t,
                t.tr("Apply to URL", "应用到 URL"),
                Variant::Secondary,
                Size::Regular,
            )
            .on_press(Message::Workbench(Action::ApplyPath)),
        );
    }
    scroll::vertical(t, list.width(Length::Fill))
        .height(Length::Fill)
        .into()
}

// Bound the widget count even when a workspace contains thousands of APIs.
// The directory is only evaluated while its page is visible.
fn browse<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    const PER_PAGE: usize = 25;
    let view = &state.tabs.active_tab().workbench;
    let msg = Message::Workbench;
    let mut list = column![]
        .padding(SPACE_XL)
        .spacing(SPACE_LG)
        .width(Length::Fill);
    let query = view.filter.trim().to_lowercase();
    let offset = view.list_page.saturating_mul(PER_PAGE);
    let mut shown = 0;
    if view.page == Page::Dictionary {
        let existing = state.chrome.dictionary.contains_key(view.term.trim());
        list = list
            .push(heading(t, t.tr("Field dictionary", "数据字典")))
            .push(note(
                t,
                t.tr(
                    "Reuse definitions by field name on the Design page.",
                    "在接口设计页可按同名字段引用说明。引用后可单独修改。",
                ),
            ))
            .push(
                row![
                    container(input(
                        t,
                        t.tr("Field name", "字段名"),
                        &view.term,
                        Action::Term
                    ))
                    .width(Length::FillPortion(1)),
                    container(input(
                        t,
                        t.tr("Type and description", "类型和说明"),
                        &view.definition,
                        Action::Definition
                    ))
                    .width(Length::FillPortion(2)),
                    button(
                        t,
                        if existing {
                            t.tr("Update", "更新")
                        } else {
                            t.tr("Add", "添加")
                        },
                        Variant::Primary,
                        Size::Regular
                    )
                    .on_press_maybe(
                        (!view.term.trim().is_empty() && !view.definition.trim().is_empty())
                            .then_some(msg(Action::SaveTerm))
                    )
                ]
                .spacing(SPACE_MD)
                .align_y(Alignment::Center),
            )
            .push(input(
                t,
                t.tr("Find a definition", "搜索字段或说明"),
                &view.filter,
                Action::Filter,
            ))
            .push(hairline(t));
        for (name, desc) in state
            .chrome
            .dictionary
            .iter()
            .filter(|(name, desc)| {
                query.is_empty()
                    || name.to_lowercase().contains(&query)
                    || desc.to_lowercase().contains(&query)
            })
            .skip(offset)
            .take(PER_PAGE + 1)
        {
            shown += 1;
            if shown > PER_PAGE {
                break;
            }
            list = list.push(
                row![
                    text(name)
                        .font(MONO)
                        .size(text_sm())
                        .width(Length::FillPortion(1)),
                    text(desc)
                        .size(text_sm())
                        .color(t.text_muted)
                        .width(Length::FillPortion(2)),
                    button(t, t.tr("Edit", "编辑"), Variant::Ghost, Size::Compact)
                        .on_press(msg(Action::EditTerm(name.clone()))),
                    button(t, t.tr("Remove", "移除"), Variant::Ghost, Size::Compact)
                        .on_press(msg(Action::RemoveTerm(name.clone())))
                ]
                .spacing(SPACE_MD)
                .align_y(Alignment::Center),
            );
        }
    } else {
        let mut stages = row![].spacing(SPACE_XS);
        for stage in [
            None,
            Some(Stage::Developing),
            Some(Stage::Testing),
            Some(Stage::Ready),
            Some(Stage::Deprecated),
        ] {
            stages = stages.push(
                button(
                    t,
                    stage.map_or(t.tr("All", "全部"), |s| stage_label(t, s)),
                    if view.stage == stage {
                        Variant::Secondary
                    } else {
                        Variant::Ghost
                    },
                    Size::Regular,
                )
                .on_press(msg(Action::StageFilter(stage))),
            );
        }
        list = list
            .push(heading(t, t.tr("Local API docs", "本地接口文档")))
            .push(input(
                t,
                t.tr(
                    "Collection, API name, method or notes",
                    "搜索集合、接口名称、方法或说明",
                ),
                &view.filter,
                Action::Filter,
            ))
            .push(scroll::horizontal(t, stages))
            .push(hairline(t));
        let requests = state.collections.iter().flat_map(|c| {
            state
                .requests
                .get(&c.id)
                .into_iter()
                .flatten()
                .map(move |r| (c, r))
        });
        for (c, r, stage) in requests
            .filter_map(|(c, r)| {
                let doc = state.chrome.designs.get(&r.id);
                let stage = doc.map_or(Stage::default(), |d| d.stage);
                if view.stage.is_some_and(|s| s != stage) {
                    return None;
                }
                (query.is_empty()
                    || c.name.to_lowercase().contains(&query)
                    || r.name.to_lowercase().contains(&query)
                    || r.method.as_str().to_lowercase().contains(&query)
                    || doc.is_some_and(|d| {
                        d.description.to_lowercase().contains(&query)
                            || d.heading.to_lowercase().contains(&query)
                    }))
                .then_some((c, r, stage))
            })
            .skip(offset)
            .take(PER_PAGE + 1)
        {
            shown += 1;
            if shown > PER_PAGE {
                break;
            }
            list = list.push(
                row![
                    text(r.method.as_str())
                        .font(MONO)
                        .size(text_sm())
                        .color(t.method_color(r.method.as_str()))
                        .width(65),
                    text(&r.name).size(text_md()).width(Length::FillPortion(2)),
                    container(note(t, &c.name)).width(Length::FillPortion(1)),
                    note(t, stage_label(t, stage)),
                    button(
                        t,
                        t.tr("Open", "查看设计"),
                        Variant::Secondary,
                        Size::Compact
                    )
                    .on_press(msg(Action::OpenDesign(r.id.clone())))
                ]
                .spacing(SPACE_MD)
                .align_y(Alignment::Center),
            );
        }
    }
    if shown == 0 {
        list = list.push(note(t, t.tr("No entries on this page.", "本页暂无记录。")));
    }
    if view.list_page > 0 || shown > PER_PAGE {
        list = list.push(
            row![
                button(
                    t,
                    t.tr("Previous", "上一页"),
                    Variant::Secondary,
                    Size::Compact
                )
                .on_press_maybe(
                    (view.list_page > 0)
                        .then_some(msg(Action::ListPage(view.list_page.saturating_sub(1))))
                ),
                text(view.list_page.saturating_add(1)).size(text_sm()),
                button(t, t.tr("Next", "下一页"), Variant::Secondary, Size::Compact)
                    .on_press_maybe(
                        (shown > PER_PAGE)
                            .then_some(msg(Action::ListPage(view.list_page.saturating_add(1))))
                    )
            ]
            .align_y(Alignment::Center)
            .spacing(SPACE_MD),
        );
    }
    scroll::vertical(t, list).height(Length::Fill).into()
}

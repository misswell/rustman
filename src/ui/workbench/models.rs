//! Design and Mock share the same named responses. Only the visible editor,
//! rule and current page of rows are materialized on a frame.
use super::*;
use crate::state::workbench::models::*;
use iced::widget::Column;
use iced::widget::column;
use iced::widget::{checkbox, pick_list};
use std::fmt;

fn msg(edit: Edit) -> Message {
    Message::Workbench(Action::Model(edit))
}
fn cmd<'a>(t: &'a Tokens, label: &'a str, edit: Edit) -> Element<'a, Message> {
    button(t, label, Variant::Secondary, Size::Regular)
        .on_press(msg(edit))
        .into()
}
fn space() -> Space {
    Space::new().width(Length::Fill)
}
fn switch<'a>(t: &'a Tokens, label: &'a str, selected: bool, edit: Edit) -> Element<'a, Message> {
    button(
        t,
        label,
        if selected {
            Variant::Primary
        } else {
            Variant::Ghost
        },
        Size::Regular,
    )
    .on_press(msg(edit))
    .into()
}
#[derive(Clone, PartialEq)]
struct Choice<T>(T, String);
impl<T> fmt::Display for Choice<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.1)
    }
}
impl From<Edit> for Message {
    fn from(edit: Edit) -> Self {
        msg(edit)
    }
}
pub(super) fn choose<'a, T: Clone + PartialEq + 'a, E: Into<Message>>(
    choices: impl IntoIterator<Item = (T, String)>,
    active: &T,
    change: impl Fn(T) -> E + 'a,
) -> Element<'a, Message> {
    let items: Vec<_> = choices.into_iter().map(|(v, s)| Choice(v, s)).collect();
    let selected = items.iter().find(|c| &c.0 == active).cloned();
    pick_list(items, selected, move |c| change(c.0).into())
        .text_size(text_sm())
        .padding([6, 8])
        .width(Length::Fill)
        .style(crate::ui::styles::pick_list)
        .into()
}
fn sources<'a>(
    active: &Source,
    response: bool,
    condition: bool,
    change: impl Fn(Source) -> Edit + 'a,
) -> Element<'a, Message> {
    let options = [
        (Source::Method, "Method"),
        (Source::Path, "Path"),
        (Source::Query, "Query"),
        (Source::Header, "Header"),
        (Source::Cookie, "Cookie"),
        (Source::Form, "Form"),
        (Source::Body, if condition { "JSON" } else { "Body" }),
    ];
    let options = options.into_iter().filter(|(s, _)| {
        (condition || *s != Source::Method)
            && (!response || matches!(s, Source::Header | Source::Body))
    });
    container(choose(options.map(|(s, l)| (s, l.into())), active, change))
        .width(102)
        .into()
}
fn format_picker<'a>(t: &'a Tokens, active: &Format) -> Element<'a, Message> {
    let formats = [
        (Format::Auto, t.tr("Auto", "自动")),
        (Format::Json, "JSON"),
        (Format::Xml, "XML"),
        (Format::Html, "HTML"),
        (Format::Text, "Text"),
        (Format::Binary, "Binary"),
    ];
    container(choose(
        formats.into_iter().map(|(v, s)| (v, s.into())),
        active,
        Edit::Format,
    ))
    .width(116)
    .into()
}
fn replies<'a>(t: &'a Tokens, d: &'a Design) -> impl Iterator<Item = (String, String)> + 'a {
    d.expectations().enumerate().map(move |(i, r)| {
        let name = if i == 0 {
            t.tr("Fallback", "默认响应")
        } else {
            &r.name
        };
        (
            r.id.clone(),
            format!(
                "{} · {}  {}",
                i + 1,
                r.code().unwrap_or_default(),
                rustman_core::text::head_capped(name, 60)
            ),
        )
    })
}
fn response<'a>(t: &'a Tokens, p: &'a Panel, d: &'a Design) -> Element<'a, Message> {
    let r = p.reply(d);
    let mut bar = row![
        choose(replies(t, d), &r.id, Edit::Choose),
        button(
            t,
            t.tr("+ New", "+ 新建响应"),
            Variant::Secondary,
            Size::Regular
        )
        .on_press_maybe((d.replies.len() < MAX_REPLIES).then(|| msg(Edit::AddReply(false)))),
        button(t, t.tr("Duplicate", "复制"), Variant::Ghost, Size::Regular)
            .on_press_maybe((d.replies.len() < MAX_REPLIES).then(|| msg(Edit::AddReply(true))))
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);
    if !r.id.is_empty() {
        bar = bar.push(
            button(
                t,
                if p.removing {
                    t.tr("Confirm", "确认删除")
                } else {
                    t.tr("Delete", "删除")
                },
                Variant::Ghost,
                Size::Regular,
            )
            .on_press(msg(Edit::RemoveReply)),
        );
    }
    let mut meta = row![].spacing(SPACE_MD).align_y(Alignment::Center);
    if !r.id.is_empty() {
        meta = meta.push(input(
            t,
            t.tr("Response name", "响应名称"),
            &r.name,
            |s| Action::Model(Edit::Name(s)),
        ));
    }
    meta = meta
        .push(note(t, "HTTP"))
        .push(container(input(t, "200", &r.status, Action::Status)).width(75))
        .push(note(t, t.tr("Delay (ms)", "延迟 (ms)")))
        .push(container(input(t, "0", &r.delay, Action::Delay)).width(86));
    column![bar, meta].spacing(SPACE_MD).into()
}

pub(super) fn page<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let tab = state.tabs.active_tab();
    let v = &tab.workbench;
    let p = &v.panel;
    let d = get(state);
    let mut content = column![].padding(SPACE_XL).spacing(SPACE_LG);
    if v.page == Page::Mock {
        content = mock(t, d, tab, content);
    } else {
        let m = p.model(d);
        content = content.push(
            row![
                switch(
                    t,
                    t.tr("Request model", "请求模型"),
                    !p.response,
                    Edit::Side(false)
                ),
                switch(
                    t,
                    t.tr("Response models", "响应模型"),
                    p.response,
                    Edit::Side(true)
                ),
                space(),
                checkbox(d.check_on_send)
                    .label(t.tr("Check after Send", "发送后自动校验"))
                    .size(15)
                    .text_size(text_sm())
                    .on_toggle(|v| msg(Edit::Auto(v))),
            ]
            .align_y(Alignment::Center)
            .spacing(SPACE_MD),
        );
        if p.response {
            content = content.push(response(t, p, d));
        }
        let tabs = TabBar::new(t)
            .tab(
                Tab::new(
                    t.tr("Fields", "字段定义"),
                    msg(Edit::Section(Section::Fields)),
                )
                .active(p.section == Section::Fields)
                .count(m.params.len()),
            )
            .tab(
                Tab::new(
                    t.tr("Example", "正文示例"),
                    msg(Edit::Section(Section::Example)),
                )
                .active(p.section == Section::Example),
            )
            .tab(
                Tab::new("JSON Schema", msg(Edit::Section(Section::Schema)))
                    .active(p.section == Section::Schema),
            )
            .trailing(format_picker(t, &m.format));
        content = content.push(tabs);
        let live = if p.response {
            t.tr("From response", "从最近响应提取")
        } else {
            t.tr("From draft", "从调试请求提取")
        };
        let check = if p.response {
            t.tr("Check response", "校验最近响应")
        } else {
            t.tr("Check draft", "校验调试请求")
        };
        let mut tools = row![].spacing(SPACE_MD).align_y(Alignment::Center);
        match p.section {
            Section::Fields => {
                tools = tools
                    .push(
                        button(
                            t,
                            t.tr("+ Field", "+ 添加字段"),
                            Variant::Primary,
                            Size::Regular,
                        )
                        .on_press_maybe((m.params.len() < MAX_ROWS).then(|| msg(Edit::AddField))),
                    )
                    .push(cmd(t, live, Edit::Work(Operation::FromLive)))
                    .push(cmd(
                        t,
                        t.tr("From example", "从示例提取"),
                        Edit::Work(Operation::Infer),
                    ));
                if !p.response
                    && m.params
                        .iter()
                        .any(|f| f.source != Source::Body && !f.example.is_empty())
                {
                    tools = tools.push(cmd(
                        t,
                        t.tr("Fill missing parameters", "填入缺失参数"),
                        Edit::Fill,
                    ))
                }
            }
            Section::Example => {
                tools = tools
                    .push(cmd(
                        t,
                        t.tr("Generate example", "生成示例"),
                        Edit::Work(Operation::Sample),
                    ))
                    .push(cmd(
                        t,
                        t.tr("Infer fields", "提取字段"),
                        Edit::Work(Operation::Infer),
                    ));
                if !p.response && m.format != Format::Binary {
                    tools = tools.push(cmd(
                        t,
                        t.tr("Use as request body", "填入调试请求体"),
                        Edit::Work(Operation::Apply),
                    ));
                }
            }
            Section::Schema => {
                tools = tools.push(cmd(
                    t,
                    t.tr("Generate from fields", "从字段生成 Schema"),
                    Edit::Work(Operation::Schema),
                ));
            }
        }
        tools = tools
            .push(cmd(
                t,
                t.tr("Check example", "校验示例"),
                Edit::Work(Operation::Check),
            ))
            .push(cmd(t, check, Edit::Work(Operation::CheckLive)));
        content = content.push(scroll::horizontal(t, tools));
        if p.busy {
            content = content.push(note(t, t.tr("Checking…", "处理中…")));
        }
        if let Some((ok, s)) = &p.notice {
            content = content.push(text(s).size(text_sm()).color(if *ok {
                t.status.success
            } else {
                t.status.error
            }));
        }
        match p.section {
            Section::Fields => content = fields(t, p, m, content),
            Section::Example => {
                content=content.push(note(t,if p.response{
                    t.tr("Served by Mock. Use synthetic data. Binary uses Base64.","Mock 会返回此示例。请使用虚构数据，二进制内容使用 Base64。")
                }else{t.tr("Local example · 32 KiB. Import only field names and types from Debug.","本地示例上限 32 KiB。从调试请求提取时只读取字段名和类型。")}))
                    .push(editor(tab,t,t.tr("Enter a sample body","输入示例正文"),260.));
            }
            Section::Schema => {
                content=content.push(note(t,t.tr("Inline JSON Schema · applies alongside fields. External references are disabled.","使用内联 JSON Schema，可设置枚举、范围和格式。与字段定义同时校验，不支持外部引用。")))
                    .push(editor(tab,t,r#"{"type":"object","required":["id"]}"#,280.));
            }
        }
    }
    scroll::vertical(t, content.width(Length::Fill))
        .height(Length::Fill)
        .into()
}
fn fields<'a>(
    t: &'a Tokens,
    p: &Panel,
    m: &'a Model,
    mut content: Column<'a, Message>,
) -> Column<'a, Message> {
    let hint = if p.response {
        t.tr(
            "Body paths support items[].id. Header examples become Mock headers.",
            "正文路径支持 items[].id。响应头的示例值将由 Mock 返回。",
        )
    } else {
        t.tr("Use items[].id for nested values. Extracting adds missing fields without copying live values.","嵌套字段可写 items[].id。提取仅补充缺失字段，保留手动编辑，不保存真实值。")
    };
    content = content.push(note(t, hint)).push(hairline(t));
    if m.params.is_empty() {
        return content.push(heading(
            t,
            t.tr(
                "Add a field or infer the shape from a sample.",
                "添加第一个字段，或从示例和调试数据中提取结构。",
            ),
        ));
    }
    let last = m.params.len().saturating_sub(1) / PER_PAGE;
    let page = p.page.min(last);
    if last > 0 {
        content = content.push(
            row![
                button(
                    t,
                    t.tr("Previous", "上一页"),
                    Variant::Secondary,
                    Size::Compact
                )
                .on_press_maybe(page.checked_sub(1).map(|i| msg(Edit::FieldPage(i)))),
                text(format!("{} / {}", page + 1, last + 1)).size(text_sm()),
                button(t, t.tr("Next", "下一页"), Variant::Secondary, Size::Compact)
                    .on_press_maybe((page < last).then(|| msg(Edit::FieldPage(page + 1))))
            ]
            .align_y(Alignment::Center)
            .spacing(SPACE_MD),
        );
    }
    for (i, f) in m
        .params
        .iter()
        .enumerate()
        .skip(page * PER_PAGE)
        .take(PER_PAGE)
    {
        let kinds = [
            Kind::String,
            Kind::Integer,
            Kind::Number,
            Kind::Boolean,
            Kind::Object,
            Kind::Array,
            Kind::Null,
            Kind::Any,
        ];
        let update = move |delta| Action::Model(Edit::Field(i, delta));
        let key = input(
            t,
            t.tr("Name or path", "字段名或路径"),
            &f.key,
            move |v| update(FieldEdit::Key(v)),
        );
        let selector = container(choose(
            kinds.into_iter().map(|k| (k, k.name().into())),
            &f.kind,
            move |k| Edit::Field(i, FieldEdit::Kind(k)),
        ))
        .width(114);
        let first = row![
            sources(&f.source, p.response, false, move |s| Edit::Field(
                i,
                FieldEdit::Source(s)
            )),
            key,
            selector,
            checkbox(f.required)
                .label(t.tr("Required", "必填"))
                .size(14)
                .text_size(text_sm())
                .on_toggle(move |v| Message::Workbench(update(FieldEdit::Required(v)))),
            button(t, "×", Variant::Ghost, Size::Compact)
                .on_press(Message::Workbench(update(FieldEdit::Remove)))
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center);
        let second = row![
            input(t, t.tr("Example", "示例值"), &f.example, move |v| update(
                FieldEdit::Example(v)
            )),
            input(t, t.tr("Description", "字段说明"), &f.note, move |v| {
                update(FieldEdit::Note(v))
            }),
        ]
        .spacing(SPACE_MD);
        content = content
            .push(column![first, second].spacing(SPACE_XS))
            .push(hairline(t));
    }
    content
}

fn mock<'a>(
    t: &'a Tokens,
    d: &'a Design,
    tab: &'a RequestTabState,
    mut content: Column<'a, Message>,
) -> Column<'a, Message> {
    let view = &tab.workbench;
    let p = &view.panel;
    let live = matches!(view.mock, Mock::Live(_));
    let start = if live {
        t.tr("Restart", "重新启动")
    } else {
        t.tr("Start Mock", "启动 Mock")
    };
    let top = row![
        heading(t, t.tr("Local Mock", "本地 Mock")),
        text(format!(
            "{} / {} {}",
            d.rules.iter().filter(|r| r.enabled).count(),
            d.rules.len(),
            t.tr("enabled", "条规则已启用")
        ))
        .size(text_sm())
        .color(t.text_muted),
        space(),
        button(
            t,
            t.tr("Response models", "响应模型"),
            Variant::Secondary,
            Size::Regular
        )
        .on_press(msg(Edit::OpenResponses)),
        button(t, start, Variant::Primary, Size::Large).on_press_maybe(
            (!matches!(view.mock, Mock::Starting)).then_some(Message::Workbench(Action::Start))
        )
    ]
    .spacing(SPACE_MD)
    .align_y(Alignment::Center);
    content = content.push(top);
    if let Mock::Live(url) = &view.mock {
        content = content.push(
            row![
                text(url)
                    .font(MONO)
                    .size(text_sm())
                    .color(t.status.success)
                    .width(Length::Fill),
                button(
                    t,
                    t.tr("Copy URL", "复制地址"),
                    Variant::Secondary,
                    Size::Compact
                )
                .on_press(Message::Workbench(Action::CopyMock)),
                button(
                    t,
                    t.tr("Open in Debug", "新建调试请求"),
                    Variant::Secondary,
                    Size::Compact
                )
                .on_press(Message::Workbench(Action::TryMock)),
                button(t, t.tr("Stop", "停止"), Variant::Ghost, Size::Compact)
                    .on_press(Message::Workbench(Action::Stop))
            ]
            .spacing(SPACE_MD)
            .align_y(Alignment::Center),
        );
    }
    content=content.push(note(t,t.tr("Loopback only. First matching rule wins. Unmatched requests use the default. Restart to apply changes.","仅本机可访问。按顺序使用第一条命中规则，未命中时返回默认响应。修改后重新启动生效。")))
        .push(hairline(t));
    let i = p.rule.min(d.rules.len().saturating_sub(1));
    let mut bar = row![heading(t, t.tr("Conditions", "触发条件"))]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center);
    if d.rules.is_empty() {
        bar = bar.push(space())
    } else {
        bar = bar.push(choose(
            d.rules.iter().enumerate().map(|(index, r)| {
                (
                    index,
                    format!(
                        "{} · {} {}",
                        index + 1,
                        r.name,
                        if r.enabled {
                            ""
                        } else {
                            t.tr("(off)", "(停用)")
                        }
                    ),
                )
            }),
            &i,
            Edit::ShowRule,
        ));
    }
    content = content.push(
        bar.push(
            button(
                t,
                t.tr("+ Rule", "+ 添加规则"),
                Variant::Secondary,
                Size::Regular,
            )
            .on_press_maybe((d.rules.len() < MAX_RULES).then(|| msg(Edit::AddRule))),
        ),
    );
    if let Some(rule) = d.rules.get(i) {
        let delta = move |change| Edit::Rule(i, change);
        let tools = row![
            checkbox(rule.enabled)
                .label(t.tr("Enabled", "启用"))
                .size(14)
                .text_size(text_sm())
                .on_toggle(move |v| msg(delta(RuleEdit::Enabled(v)))),
            input(t, t.tr("Rule name", "规则名称"), &rule.name, move |s| {
                Action::Model(delta(RuleEdit::Name(s)))
            }),
            container(choose(
                [
                    (false, t.tr("All", "全部满足").into()),
                    (true, t.tr("Any", "任一满足").into())
                ],
                &rule.any,
                move |v| delta(RuleEdit::Any(v))
            ))
            .width(125),
            button(t, "↑", Variant::Secondary, Size::Compact)
                .on_press_maybe((i > 0).then(|| msg(delta(RuleEdit::Move(false))))),
            button(t, "↓", Variant::Secondary, Size::Compact)
                .on_press_maybe((i + 1 < d.rules.len()).then(|| msg(delta(RuleEdit::Move(true))))),
            button(t, t.tr("Delete", "删除规则"), Variant::Ghost, Size::Compact)
                .on_press(msg(delta(RuleEdit::Remove)))
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center);
        content = content.push(tools);
        for (j, c) in rule.terms.iter().enumerate() {
            let term = move |edit| delta(RuleEdit::Term(j, edit));
            let operators = [
                (Op::Eq, "="),
                (Op::Ne, "≠"),
                (Op::Contains, t.tr("Contains", "包含")),
                (Op::Starts, t.tr("Starts with", "开头是")),
                (Op::Ends, t.tr("Ends with", "结尾是")),
                (Op::Present, t.tr("Exists", "存在")),
                (Op::Missing, t.tr("Missing", "不存在")),
                (Op::Gt, ">"),
                (Op::Ge, "≥"),
                (Op::Lt, "<"),
                (Op::Le, "≤"),
            ];
            let mut line = row![sources(&c.source, false, true, move |v| term(
                TermEdit::Source(v)
            ))]
            .align_y(Alignment::Center)
            .spacing(SPACE_MD);
            if c.source != Source::Method {
                let placeholder = match c.source {
                    Source::Body => "user.id / items[0].id",
                    Source::Path => t.tr("$ or segment 0, 1…", "$ 或路径段序号 0、1…"),
                    Source::Header => "X-Client",
                    _ => t.tr("Key", "参数名"),
                };
                line = line.push(input(t, placeholder, &c.key, move |s| {
                    Action::Model(term(TermEdit::Key(s)))
                }));
            }
            line = line.push(
                container(choose(
                    operators.into_iter().map(|(v, s)| (v, s.into())),
                    &c.op,
                    move |v| term(TermEdit::Op(v)),
                ))
                .width(120),
            );
            if c.op.unary() {
                line = line.push(space());
            } else {
                line = line.push(input(
                    t,
                    if c.source == Source::Method {
                        "GET / POST"
                    } else {
                        t.tr("Expected", "期望值")
                    },
                    &c.value,
                    move |s| Action::Model(term(TermEdit::Value(s))),
                ));
            }
            content =
                content.push(line.push(
                    button(t, "×", Variant::Ghost, Size::Compact).on_press_maybe(
                        (rule.terms.len() > 1).then(|| msg(term(TermEdit::Remove))),
                    ),
                ));
        }
        content = content.push(
            row![
                button(
                    t,
                    t.tr("+ Condition", "+ 子条件"),
                    Variant::Ghost,
                    Size::Compact
                )
                .on_press_maybe((rule.terms.len() < MAX_TERMS).then(|| msg(delta(RuleEdit::Add)))),
                note(t, t.tr("Return", "命中返回")),
                choose(replies(t, d).skip(1), &rule.target, move |v| delta(
                    RuleEdit::Target(v)
                )),
                cmd(
                    t,
                    t.tr("Edit response", "编辑该响应"),
                    Edit::Choose(rule.target.clone())
                ),
            ]
            .spacing(SPACE_MD)
            .align_y(Alignment::Center),
        );
    }
    content = content
        .push(hairline(t))
        .push(heading(t, t.tr("Response expectations", "响应期望")))
        .push(response(t, p, d));
    if let Some((_, s)) = &p.notice {
        content = content.push(text(s).size(text_sm()).color(t.status.error))
    }
    content.push(note(t,t.tr("Body up to 32 KiB. Use placeholder data. Edit headers, type and constraints in Models.","正文最多 32 KiB，请使用虚构数据。可在响应模型中配置响应头、格式与约束。")))
        .push(editor(tab,t,t.tr("Enter a response body or leave it blank.","输入响应正文，留空将返回空正文"),175.))
}

//! A bounded editor for a saved scenario and its per-step report.
use super::models::choose;
use super::*;
use crate::message::RunnerMsg;
use crate::state::automation::*;
use iced::widget::{Column, checkbox, column};
use rustman_core::text::head_capped;
use rustman_service::report::ReportFormat;

impl From<Edit> for Message {
    fn from(edit: Edit) -> Message {
        Message::Workbench(Action::Automation(edit))
    }
}
fn runner(msg: RunnerMsg) -> Message {
    Message::Sidebar(SidebarMsg::Runner(msg))
}
fn cmd<'a>(t: &'a Tokens, label: &'a str, edit: Edit) -> Element<'a, Message> {
    button(t, label, Variant::Secondary, Size::Regular)
        .on_press(edit.into())
        .into()
}
// Only translate built-in labels. Preserve user keys, script test names and variables.
fn check_caption(t: &Tokens, name: &str) -> String {
    let name = head_capped(name, 320);
    if t.language != crate::ui::i18n::Language::SimplifiedChinese {
        return name.into();
    }
    let (title, reason) = name.rsplit_once(" · ").unwrap_or((name, ""));
    let mut title = match title.split_once(' ') {
        Some(("Duration", rest)) => format!("耗时 {rest}"),
        Some(("Size", rest)) => format!("大小 {rest}"),
        Some(("Header", rest)) => format!("响应头 {rest}"),
        Some(("Body", rest)) => format!("正文 {rest}"),
        Some(("Script", rest)) => format!("脚本 {rest}"),
        _ => title.to_owned(),
    };
    if !reason.is_empty() {
        title.push_str(" · ");
        title.push_str(match reason {
            "mismatch" => "未达到预期",
            "missing" => "字段不存在",
            "unbound variable" => "变量未赋值",
            "empty or > 8 KiB" => "值为空或超过 8 KiB",
            "128 variables" => "最多提取 128 个变量",
            "invalid JSON" => "JSON 无效",
            "invalid check" => "断言配置无效",
            "incomplete or binary body / 512 KiB" => "正文不完整、为二进制或超过 512 KiB",
            _ => reason,
        });
    }
    title
}
fn gap() -> Space {
    Space::new().width(Length::Fill)
}
fn label(t: &Tokens, s: String) -> Element<'_, Message> {
    text(s).size(text_sm()).color(t.text_muted).into()
}
fn tiny<'a>(
    t: &'a Tokens,
    value: &str,
    edit: impl Fn(String) -> Edit + 'a,
) -> Element<'a, Message> {
    container(input(t, "0", value, move |s| Action::Automation(edit(s))))
        .width(62)
        .into()
}
fn paging<'a>(
    t: &'a Tokens,
    page: usize,
    more: bool,
    change: fn(usize) -> Edit,
) -> Element<'a, Message> {
    if page == 0 && !more {
        return Space::new().into();
    }
    row![
        button(t, "‹", Variant::Secondary, Size::Compact)
            .on_press_maybe((page > 0).then(|| change(page - 1).into())),
        label(t, format!("{}", page.saturating_add(1))),
        button(t, "›", Variant::Secondary, Size::Compact)
            .on_press_maybe(more.then(|| change(page.saturating_add(1)).into()))
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .into()
}

pub(super) fn page<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let p = &state.chrome.automation;
    let mut top = row![].spacing(SPACE_XS).align_y(Alignment::Center);
    for (section, title) in [
        (Section::Steps, t.tr("Scenarios", "测试场景")),
        (Section::Checks, t.tr("Current API checks", "当前接口断言")),
        (Section::Report, t.tr("Reports", "测试报告")),
    ] {
        top = top.push(
            button(
                t,
                title,
                if p.section == section {
                    Variant::Secondary
                } else {
                    Variant::Ghost
                },
                Size::Regular,
            )
            .on_press(Edit::Section(section).into()),
        );
    }
    top = top.push(gap());
    let run = &state.runner;
    if run.busy() {
        if let Some(r) = &run.run {
            top = top
                .push(label(t, format!("{} / {}", r.completed, r.total)))
                .push(
                    button(
                        t,
                        if r.paused {
                            t.tr("Resume", "继续")
                        } else {
                            t.tr("Pause", "暂停")
                        },
                        Variant::Secondary,
                        Size::Regular,
                    )
                    .on_press(runner(if r.paused {
                        RunnerMsg::Resume
                    } else {
                        RunnerMsg::Pause
                    })),
                );
        }
        top = top.push(
            button(t, t.tr("Stop", "停止"), Variant::Danger, Size::Regular)
                .on_press_maybe((!run.starting).then_some(runner(RunnerMsg::Cancel))),
        );
    } else if p.section == Section::Checks {
        top = top.push(
            button(
                t,
                t.tr("Back to debug", "返回调试"),
                Variant::Secondary,
                Size::Regular,
            )
            .on_press(Message::Workbench(Action::Select(Page::Debug))),
        );
    } else if let Some(s) = p.current() {
        top = top.push(
            button(
                t,
                if p.section == Section::Report {
                    format!("{} · {}", t.tr("Run", "运行"), head_capped(&s.name, 30))
                } else {
                    t.tr("Run scenario", "运行场景").into()
                },
                Variant::Primary,
                Size::Regular,
            )
            .on_press_maybe(
                s.steps
                    .iter()
                    .any(|s| s.enabled)
                    .then_some(Edit::Run.into()),
            ),
        );
    }
    let mut content = column![]
        .spacing(SPACE_MD)
        .padding(SPACE_LG)
        .width(Length::Fill);
    if let Some(error) = &run.error {
        content = content.push(
            text(head_capped(error, 384))
                .size(text_sm())
                .color(t.status.error),
        );
    }
    content=match p.section{
        Section::Steps=>scenario(state,p,t,content),
        Section::Checks=>content
            .push(heading(t,t.tr("Check each response","发送后自动校验")))
            .push(note(t,t.tr("Saved locally with this API. See results in Response → Tests. Use test data for expected values.","断言保存在本机，结果显示在响应区的「测试」里。期望值请使用测试数据。")))
            .push(checks(t,&get(state).checks,false)),
        Section::Report=>report(state,p,t,content),
    };
    column![
        container(top).padding([8, 16]),
        hairline(t),
        scroll::vertical(t, content).height(Length::Fill)
    ]
    .height(Length::Fill)
    .into()
}

fn scenario<'a>(
    state: &'a AppState,
    p: &'a Panel,
    t: &'a Tokens,
    mut content: Column<'a, Message>,
) -> Column<'a, Message> {
    let Some(s) = p.current() else {
        return content
            .push(heading(
                t,
                t.tr("Run saved APIs in order", "按顺序运行已保存的接口"),
            ))
            .push(note(
                t,
                t.tr(
                    "Create a scenario or right-click any API, folder or collection to add steps.",
                    "新建场景，或右击接口、文件夹、集合，选择「添加到测试场景」。",
                ),
            ))
            .push(
                row![
                    button(
                        t,
                        t.tr("+ New scenario", "＋ 新建场景"),
                        Variant::Primary,
                        Size::Regular
                    )
                    .on_press(Edit::New.into()),
                    current_api(state, t)
                ]
                .spacing(SPACE_MD),
            );
    };
    let names = p
        .scenarios
        .iter()
        .enumerate()
        .map(|(i, f)| (i, format!("{}  ·  {}", i + 1, head_capped(&f.name, 64))));
    let mut select = row![
        choose(names, &p.selected, Edit::Select),
        cmd(t, t.tr("+ New", "＋ 新建"), Edit::New),
        cmd(t, t.tr("Duplicate", "复制场景"), Edit::Copy)
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    if p.confirm_delete {
        select = select.push(cmd(t, t.tr("Cancel", "取消"), Edit::Keep));
    }
    select = select.push(
        button(
            t,
            if p.confirm_delete {
                t.tr("Confirm delete", "确认删除场景")
            } else {
                t.tr("Delete", "删除")
            },
            if p.confirm_delete {
                Variant::Danger
            } else {
                Variant::Ghost
            },
            Size::Regular,
        )
        .on_press(Edit::Delete.into()),
    );
    let mut env = vec![(None, t.tr("Current environment", "跟随当前环境").to_owned())];
    env.extend(
        state
            .environments
            .iter()
            .map(|e| (Some(e.id.clone()), e.name.clone())),
    );
    if s.environment.is_some() && !env.iter().any(|(id, _)| id == &s.environment) {
        env.push((
            s.environment.clone(),
            t.tr("Missing environment", "环境已删除").into(),
        ));
    }
    content = content.push(select).push(
        row![
            note(t, t.tr("Name", "场景名称")),
            input(t, t.tr("Name", "名称"), &s.name, |v| Action::Automation(
                Edit::Name(v)
            )),
            note(t, t.tr("Environment", "运行环境")),
            choose(env, &s.environment, Edit::Environment)
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    );
    let r = &state.runner;
    let mut options = row![
        note(t, t.tr("Rounds", "循环")),
        tiny(t, &s.iterations, Edit::Iterations),
        note(t, t.tr("Interval (ms)", "间隔 (ms)")),
        tiny(t, &s.delay, Edit::Delay),
        checkbox(s.stop)
            .label(t.tr("Stop on failure", "失败时停止"))
            .text_size(text_sm())
            .on_toggle(|v| Edit::Stop(v).into()),
        button(
            t,
            t.tr("Data · CSV / JSON", "数据 · CSV / JSON"),
            Variant::Secondary,
            Size::Regular
        )
        .on_press(runner(RunnerMsg::ChooseDataFile))
    ]
    .align_y(Alignment::Center)
    .spacing(10);
    if let Some(name) = &r.data_file_name {
        options = options
            .push(label(
                t,
                format!("{} · {}", head_capped(name, 42), r.iteration_data.len()),
            ))
            .push(
                button(
                    t,
                    t.tr("Use all rows", "按行循环"),
                    Variant::Secondary,
                    Size::Compact,
                )
                .on_press(Edit::Iterations(r.iteration_data.len().to_string()).into()),
            )
            .push(
                button(t, "×", Variant::Ghost, Size::Compact)
                    .on_press(runner(RunnerMsg::ClearDataFile)),
            );
    }
    content = content
        .push(scroll::horizontal(t, options))
        .push(hairline(t));
    let filter = p.filter.to_lowercase();
    let mut choices = state
        .collections
        .iter()
        .flat_map(|col| {
            state
                .requests
                .get(&col.id)
                .into_iter()
                .flatten()
                .map(move |r| (col, r))
        })
        .filter(|(col, r)| {
            filter.is_empty()
                || r.name.to_lowercase().contains(&filter)
                || col.name.to_lowercase().contains(&filter)
                || r.url.to_lowercase().contains(&filter)
        })
        .skip(p.request_page.saturating_mul(REQUEST_PAGE))
        .take(REQUEST_PAGE + 1)
        .map(|(col, r)| {
            (
                r.id.clone(),
                format!(
                    "{}  {}  ·  {}",
                    r.method.as_str(),
                    head_capped(&r.name, 64),
                    head_capped(&col.name, 36)
                ),
            )
        })
        .collect::<Vec<_>>();
    let more = choices.len() > REQUEST_PAGE;
    choices.truncate(REQUEST_PAGE);
    choices.insert(
        0,
        (
            String::new(),
            if choices.is_empty() {
                t.tr("No results", "没有匹配的接口")
            } else {
                t.tr("+ Add a saved API", "＋ 选择接口添加步骤")
            }
            .into(),
        ),
    );
    content = content
        .push(
            row![
                heading(t, t.tr("Steps", "执行步骤")),
                label(t, format!("{}", s.steps.len())),
                gap(),
                current_api(state, t),
                paging(
                    t,
                    p.step_page,
                    s.steps.len() > (p.step_page + 1) * STEP_PAGE,
                    Edit::Page
                )
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .push(
            row![
                container(input(
                    t,
                    t.tr("Find name / URL", "搜索接口、集合或 URL"),
                    &p.filter,
                    |v| Action::Automation(Edit::Filter(v))
                ))
                .width(Length::FillPortion(2)),
                container(choose(choices, &String::new(), Edit::Add)).width(Length::FillPortion(3)),
                paging(t, p.request_page, more, Edit::Browse)
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    if p.scenarios.len() > 1 {
        let flows = std::iter::once((
            p.selected,
            t.tr(
                "+ Copy steps from another scenario",
                "＋ 从其他场景复制步骤",
            )
            .into(),
        ))
        .chain(
            p.scenarios
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != p.selected)
                .map(|(i, f)| (i, format!("{}  ·  {}  ({})", i + 1, f.name, f.steps.len()))),
        );
        content = content.push(choose(flows, &p.selected, Edit::Append));
    }
    if s.steps.is_empty() {
        return content.push(note(
            t,
            t.tr(
                "Save the API first. Steps use the last saved request.",
                "请先保存接口。运行时使用已保存的请求，支持重复添加同一接口。",
            ),
        ));
    }
    let mut steps = column![].spacing(4);
    for (i, step) in s
        .steps
        .iter()
        .enumerate()
        .skip(p.step_page * STEP_PAGE)
        .take(STEP_PAGE)
    {
        let selected = p.step == i;
        let mut line = row![
            checkbox(step.enabled).on_toggle(move |v| Edit::Enable(i, v).into()),
            button(
                t,
                format!("{:02}   {}", i + 1, head_capped(&step.name, 64)),
                if selected {
                    Variant::Secondary
                } else {
                    Variant::Ghost
                },
                Size::Regular
            )
            .width(Length::Fill)
            .on_press(Edit::Step(i).into()),
            label(
                t,
                format!(
                    "{} {}",
                    step.checks.iter().filter(|c| c.enabled).count(),
                    t.tr("checks", "项校验")
                )
            )
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        if selected {
            for (title, edit, enabled) in [
                ("↑", Edit::Move(true), i > 0),
                ("↓", Edit::Move(false), i + 1 < s.steps.len()),
                (
                    t.tr("Copy", "复制"),
                    Edit::Duplicate,
                    s.steps.len() < MAX_STEPS,
                ),
                (t.tr("Remove", "移除"), Edit::Remove, true),
            ] {
                line = line.push(
                    button(t, title, Variant::Ghost, Size::Compact)
                        .on_press_maybe(enabled.then(|| edit.into())),
                );
            }
        }
        steps = steps.push(line);
    }
    content = content.push(steps);
    if let Some(step) = s.steps.get(p.step) {
        content = content
            .push(hairline(t))
            .push(
                row![
                    heading(t, t.tr("Step settings", "步骤设置")),
                    label(
                        t,
                        format!("{:02}  ·  {}", p.step + 1, head_capped(&step.name, 50))
                    ),
                    gap(),
                    note(t, t.tr("Repeat", "重复")),
                    tiny(t, &step.repeat, Edit::Repeat),
                    note(t, t.tr("Wait before step (ms)", "步骤前等待 (ms)")),
                    tiny(t, &step.delay_ms, Edit::Wait)
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .push(guard(t, step))
            .push(checks(t, &step.checks, true));
    }
    content
}

fn current_api<'a>(state: &AppState, t: &'a Tokens) -> Element<'a, Message> {
    let saved = state.tabs.active_tab().saved_as.as_ref();
    let Some((_, id)) = saved else {
        return Space::new().into();
    };
    cmd(
        t,
        t.tr("+ Current API", "＋ 当前接口"),
        Edit::AddFrom(id.clone()),
    )
}

fn guard<'a>(t: &'a Tokens, step: &'a Step) -> Element<'a, Message> {
    let ops = [
        (Compare::Eq, t.tr("Equals", "等于")),
        (Compare::Ne, t.tr("Not equal", "不等于")),
        (Compare::Contains, t.tr("Contains", "包含")),
        (Compare::Present, t.tr("Exists", "存在")),
        (Compare::Missing, t.tr("Missing", "不存在")),
    ];
    let mut line = row![
        note(t, t.tr("Run if", "执行条件")),
        input(
            t,
            t.tr(
                "Variable or data column · blank runs unconditionally",
                "提取的变量名或数据列名，留空始终执行"
            ),
            &step.guard,
            |v| Action::Automation(Edit::Guard(v))
        )
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    if !step.guard.is_empty() {
        line = line.push(
            container(choose(
                ops.map(|(v, k)| (v, k.into())),
                &step.predicate,
                Edit::Predicate,
            ))
            .width(110),
        );
        if !step.predicate.unary() {
            line = line.push(input(t, t.tr("Value", "比较值"), &step.operand, |v| {
                Action::Automation(Edit::Operand(v))
            }))
        }
    }
    line.into()
}
fn checks<'a>(t: &'a Tokens, checks: &'a [Check], flow: bool) -> Element<'a, Message> {
    use Compare::*;
    let mut tools = row![].spacing(6);
    for (title, target, op) in [
        (t.tr("+ Status", "＋ 状态码"), Target::Status, Eq),
        (t.tr("+ Duration", "＋ 耗时"), Target::Duration, Le),
        (t.tr("+ JSON field", "＋ JSON 字段"), Target::Json, Present),
        (
            t.tr("+ Extract variable", "＋ 提取变量"),
            Target::Json,
            Extract,
        ),
    ] {
        if flow || op != Extract {
            tools = tools.push(
                button(t, title, Variant::Secondary, Size::Regular).on_press_maybe(
                    (checks.len() < MAX_CHECKS).then(|| Edit::Rule(Rule::Add(target, op)).into()),
                ),
            )
        }
    }
    let mut list = column![scroll::horizontal(t, tools)].spacing(8);
    for (i, c) in checks.iter().take(MAX_CHECKS).enumerate() {
        let targets = [
            (Target::Status, t.tr("Status", "状态码")),
            (Target::Duration, t.tr("Time (ms)", "耗时 ms")),
            (Target::Bytes, t.tr("Size (B)", "大小 B")),
            (Target::Json, "JSON"),
            (Target::Header, t.tr("Header", "响应头")),
            (Target::Cookie, "Cookie"),
            (Target::Body, t.tr("Body", "正文")),
        ];
        let mut line = row![
            checkbox(c.enabled).on_toggle(move |v| Edit::Rule(Rule::Enabled(i, v)).into()),
            container(choose(
                targets.map(|(k, v)| (k, v.into())),
                &c.target,
                move |v| Edit::Rule(Rule::Target(i, v))
            ))
            .width(112)
        ]
        .align_y(Alignment::Center)
        .spacing(8);
        if c.target.keyed() {
            line = line.push(input(
                t,
                if c.target == Target::Json {
                    "$.data.id"
                } else {
                    "Key"
                },
                &c.key,
                move |v| Action::Automation(Edit::Rule(Rule::Key(i, v))),
            ))
        }
        let ops = [
            (Eq, t.tr("Equals", "等于")),
            (Ne, t.tr("Not equal", "不等于")),
            (Contains, t.tr("Contains", "包含")),
            (NotContains, t.tr("Excludes", "不包含")),
            (Starts, t.tr("Starts with", "开头是")),
            (Ends, t.tr("Ends with", "结尾是")),
            (Present, t.tr("Exists", "存在")),
            (Missing, t.tr("Missing", "不存在")),
            (Gt, ">"),
            (Ge, "≥"),
            (Lt, "<"),
            (Le, "≤"),
            (Type, t.tr("Type", "类型")),
            (Extract, t.tr("Extract →", "提取为 →")),
        ];
        line = line.push(
            container(choose(
                ops.into_iter()
                    .filter(|(v, _)| flow || *v != Extract)
                    .map(|(k, v)| (k, v.into())),
                &c.op,
                move |v| Edit::Rule(Rule::Compare(i, v)),
            ))
            .width(120),
        );
        if c.op == Type {
            line = line.push(choose(
                [
                    "string", "number", "integer", "boolean", "array", "object", "null",
                ]
                .map(|s| (s.to_owned(), s.to_owned())),
                &c.expected,
                move |v| Edit::Rule(Rule::Expected(i, v)),
            ));
        } else if !c.op.unary() {
            line = line.push(input(
                t,
                if c.op == Extract {
                    t.tr("Variable name", "变量名")
                } else {
                    t.tr("Expected", "期望值")
                },
                &c.expected,
                move |v| Action::Automation(Edit::Rule(Rule::Expected(i, v))),
            ));
        } else if !c.target.keyed() {
            line = line.push(gap())
        }
        list = list.push(
            line.push(
                button(t, "×", Variant::Ghost, Size::Compact)
                    .on_press(Edit::Rule(Rule::Remove(i)).into()),
            ),
        );
    }
    if flow {
        list=list.push(note(t,t.tr("Extract id from $.data.id, then use {{id}} in a later API or assertion. Resets every round.","从 $.data.id 提取为 id，在后续接口或断言期望值中使用 {{id}}。每轮重新提取。")));
    }
    list.into()
}

fn report<'a>(
    state: &'a AppState,
    p: &'a Panel,
    t: &'a Tokens,
    mut content: Column<'a, Message>,
) -> Column<'a, Message> {
    let r = &state.runner;
    let mut history = vec![(String::new(), t.tr("Latest run", "本次运行").to_owned())];
    for run in &r.history {
        history.push((
            run.id.clone(),
            format!(
                "{}  ·  {}  ·  {}/{}",
                crate::ui::sidebar::runner::format_time(run.started_at_ms),
                run.kind.trim_start_matches("flow:"),
                run.passed,
                run.total
            ),
        ));
    }
    let selected = r.selected_history.clone().unwrap_or_default();
    let mut tools = row![
        choose(history, &selected, |id| if id.is_empty() {
            Edit::Latest
        } else {
            Edit::History(id)
        }),
        button(
            t,
            t.tr("Refresh", "刷新列表"),
            Variant::Secondary,
            Size::Regular
        )
        .on_press(runner(RunnerMsg::LoadHistory))
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let current = r.history_detail.as_ref().or(r.run.as_ref());
    let Some(run) = current.filter(|r| selected.is_empty() || r.id == selected) else {
        return content.push(tools).push(note(
            t,
            if r.starting {
                t.tr("Starting…", "正在启动…")
            } else {
                t.tr(
                    "Run a scenario or open a local report.",
                    "运行场景，或从下拉框打开历史报告。",
                )
            },
        ));
    };
    for (name, format) in [
        ("HTML", ReportFormat::Html),
        ("JSON", ReportFormat::Json),
        ("JUnit", ReportFormat::Junit),
    ] {
        tools = tools.push(
            button(t, name, Variant::Secondary, Size::Regular)
                .on_press(runner(RunnerMsg::ExportReport(format))),
        );
    }
    let mut passed = 0;
    let mut tests = 0;
    let mut failed = 0;
    let mut sum = 0u64;
    let mut max = 0;
    let mut rounds = 0;
    for item in &run.results {
        passed += usize::from(item.passed());
        tests += item.tests.len();
        failed += item.tests_failed;
        sum = sum.saturating_add(item.duration_ms);
        max = max.max(item.duration_ms);
        rounds = rounds.max(item.iteration);
    }
    let count = run.results.len();
    let rate = if count == 0 {
        "—".to_owned()
    } else {
        format!("{:.1}%", passed as f64 * 100. / count as f64)
    };
    let check_rate = if tests == 0 {
        "—".to_owned()
    } else {
        format!(
            "{:.1}%",
            tests.saturating_sub(failed) as f64 * 100. / tests as f64
        )
    };
    let skipped = run.completed.saturating_sub(count);
    let average = sum.checked_div(count as u64).unwrap_or_default();
    let status = match run.status.as_str() {
        "completed" => t.tr("Completed", "已完成"),
        "cancelled" => t.tr("Cancelled", "已取消"),
        "running" if run.paused => t.tr("Paused", "已暂停"),
        "running" => t.tr("Running", "进行中"),
        "failed" => t.tr("Failed", "失败"),
        "stopped_on_error" => t.tr("Stopped on failure", "遇错停止"),
        other => other,
    };
    content = content
        .push(tools)
        .push(hairline(t))
        .push(
            row![
                heading(t, run.kind.trim_start_matches("flow:")),
                gap(),
                label(
                    t,
                    format!(
                        "{status}  ·  {} / {}  ·  {} ms",
                        run.completed,
                        run.total,
                        run.finished_at_ms
                            .unwrap_or(run.started_at_ms)
                            .saturating_sub(run.started_at_ms)
                    )
                )
            ]
            .align_y(Alignment::Center),
        )
        .push(
            row![
                text(format!("{}   {rate}", t.tr("API pass rate", "接口通过率")))
                    .font(UI_FONT_MEDIUM)
                    .size(text_md())
                    .color(if count == passed {
                        t.status.success
                    } else {
                        t.status.error
                    }),
                label(
                    t,
                    format!(
                        "{} {passed}   ·   {} {}   ·   {} {skipped}",
                        t.tr("Passed", "通过"),
                        t.tr("Failed", "失败"),
                        count - passed,
                        t.tr("Skipped", "跳过")
                    )
                ),
                label(
                    t,
                    format!(
                        "{}   {check_rate}  ({} / {tests})",
                        t.tr("Check pass rate", "断言通过率"),
                        tests.saturating_sub(failed)
                    )
                ),
                gap(),
                label(
                    t,
                    format!(
                        "{} {average} ms    {} {max} ms",
                        t.tr("Mean", "平均"),
                        t.tr("Max", "最慢")
                    )
                )
            ]
            .spacing(16)
            .align_y(Alignment::Center),
        );
    let offset = p.report_page.saturating_mul(REPORT_PAGE);
    let items = run
        .results
        .iter()
        .filter(|item| {
            p.outcome.is_none_or(|v| v == item.passed())
                && (p.round == 0 || item.iteration == p.round)
        })
        .skip(offset)
        .take(REPORT_PAGE + 1)
        .collect::<Vec<_>>();
    let rounds = (0..=rounds.min(1000)).map(|i| {
        (
            i,
            if i == 0 {
                t.tr("All rounds", "全部轮次").to_owned()
            } else {
                format!("{} {i}", t.tr("Round", "轮次"))
            },
        )
    });
    content = content.push(
        row![
            container(choose(rounds, &p.round, Edit::Round)).width(140),
            container(choose(
                [
                    (None, t.tr("All results", "全部结果").into()),
                    (Some(true), t.tr("Passed", "仅看通过").into()),
                    (Some(false), t.tr("Failed", "仅看失败").into())
                ],
                &p.outcome,
                Edit::Outcome
            ))
            .width(136),
            gap(),
            paging(t, p.report_page, items.len() > REPORT_PAGE, Edit::Results)
        ]
        .align_y(Alignment::Center)
        .spacing(SPACE_MD),
    );
    if items.is_empty() {
        return content.push(note(t, t.tr("No matching results", "当前筛选下暂无结果")));
    }
    for result in items.into_iter().take(REPORT_PAGE) {
        let n = result.sequence;
        let open = p.expanded == Some(n);
        let passed = result.passed();
        let color = if passed {
            t.status.success
        } else {
            t.status.error
        };
        let status = result
            .status
            .map_or_else(|| "—".to_owned(), |s| s.to_string());
        let title = format!(
            "{}  #{:02}   {} {}   {}   {}",
            if open { "▾" } else { "▸" },
            n.saturating_add(1),
            t.tr("Round", "轮次"),
            result.iteration,
            result.method,
            head_capped(&result.name, 70)
        );
        content = content.push(hairline(t)).push(
            row![
                text(if passed {
                    t.tr("PASS", "通过")
                } else {
                    t.tr("FAIL", "失败")
                })
                .color(color)
                .font(UI_FONT_MEDIUM)
                .size(text_sm()),
                button(t, title, Variant::Ghost, Size::Regular)
                    .width(Length::Fill)
                    .on_press(Edit::Expand(n).into()),
                label(
                    t,
                    format!(
                        "HTTP {status}    ·    {} ms    ·    {} B    ·    {} {}/{}",
                        result.duration_ms,
                        result.body_size,
                        t.tr("Checks", "断言"),
                        result.tests_passed,
                        result.tests.len()
                    )
                )
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        );
        for err in result.error.iter().chain(result.script_error.iter()) {
            content = content.push(
                text(match err.as_str() {
                    "Skipped · missing upstream binding" => {
                        t.tr(err, "上游变量提取失败，未发送请求")
                    }
                    "Request failed" | "Scenario request failed" => t.tr(err, "请求失败"),
                    "Script error" => t.tr(err, "脚本执行失败"),
                    _ => head_capped(err, 352),
                })
                .size(text_sm())
                .color(t.status.error),
            );
        }
        for check in result
            .tests
            .iter()
            .filter(|c| open || !c.passed)
            .take(MAX_CHECKS + 8)
        {
            content = content.push(
                text(format!(
                    "         {}   {}",
                    if check.passed { "✓" } else { "×" },
                    if run.kind.starts_with("flow:") {
                        check_caption(t, &check.name)
                    } else {
                        head_capped(&check.name, 320).to_owned()
                    }
                ))
                .size(text_sm())
                .color(if check.passed {
                    t.status.success
                } else {
                    t.status.error
                }),
            );
        }
        if open && result.tests.is_empty() {
            content = content.push(note(
                t,
                t.tr("No assertions configured.", "此步骤未配置断言。"),
            ))
        }
    }
    content
}

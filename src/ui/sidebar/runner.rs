use std::fmt;

use iced::{
    Element, Length,
    widget::{button, checkbox, column, container, pick_list, row, scrollable, text, text_input},
};

use crate::ui::widgets::shortcut_guard::guard_input;
use crate::{
    app::AppState,
    message::{Message, RunnerMsg, SidebarMsg},
    ui::{styles, theme::Palette},
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Choice {
    id: String,
    name: String,
}

impl fmt::Display for Choice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.name)
    }
}

pub fn view(state: &AppState) -> Element<'_, Message> {
    let t = state.tokens();
    let collections: Vec<_> = state
        .collections
        .iter()
        .map(|collection| Choice {
            id: collection.id.clone(),
            name: collection.name.clone(),
        })
        .collect();
    let selected_collection = state
        .runner
        .collection_id
        .as_ref()
        .and_then(|id| collections.iter().find(|choice| &choice.id == id))
        .cloned();
    let folders = state.runner.collection_id.as_deref().map_or_else(
        || {
            vec![Choice {
                id: String::new(),
                name: t.tr("Entire collection", "整个集合").to_owned(),
            }]
        },
        |collection_id| folder_choices(state, collection_id),
    );
    let selected_folder = folders
        .iter()
        .find(|choice| {
            state
                .runner
                .folder_id
                .as_deref()
                .is_none_or(|id| choice.id == id)
        })
        .cloned()
        .or_else(|| folders.first().cloned());
    let mut environments = vec![Choice {
        id: String::new(),
        name: t.tr("Active environment", "当前环境").to_owned(),
    }];
    environments.extend(state.environments.iter().map(|environment| Choice {
        id: environment.id.clone(),
        name: environment.name.clone(),
    }));
    let selected_environment = state
        .runner
        .environment_id
        .as_ref()
        .and_then(|id| environments.iter().find(|choice| &choice.id == id))
        .cloned()
        .unwrap_or_else(|| environments[0].clone());

    let running = state
        .runner
        .run
        .as_ref()
        .is_some_and(|run| run.status == "running");
    let paused = state
        .runner
        .run
        .as_ref()
        .is_some_and(|run| run.status == "running" && run.paused);
    let start = button(
        text(if state.runner.busy() {
            t.tr("Running…", "运行中…")
        } else {
            t.tr("Start run", "开始运行")
        })
        .size(crate::ui::theme::scaled_px(12.0)),
    )
    .padding([6, 10])
    .style(button::primary);
    let start = if state.runner.busy() || collections.is_empty() {
        start
    } else {
        start.on_press(Message::Sidebar(SidebarMsg::Runner(RunnerMsg::Start)))
    };
    let pause = button(
        text(if paused {
            t.tr("Resume", "继续")
        } else {
            t.tr("Pause", "暂停")
        })
        .size(crate::ui::theme::scaled_px(12.0)),
    )
    .padding([6, 10])
    .style(button::secondary);
    let pause = if running {
        pause.on_press(Message::Sidebar(SidebarMsg::Runner(if paused {
            RunnerMsg::Resume
        } else {
            RunnerMsg::Pause
        })))
    } else {
        pause
    };
    let cancel = button(text(t.tr("Cancel", "取消")).size(crate::ui::theme::scaled_px(12.0)))
        .padding([6, 10])
        .style(button::secondary);
    let cancel = if running {
        cancel.on_press(Message::Sidebar(SidebarMsg::Runner(RunnerMsg::Cancel)))
    } else {
        cancel
    };
    let choose_data =
        button(text(t.tr("Choose data", "导入测试数据")).size(crate::ui::theme::scaled_px(12.0)))
            .padding([5, 8])
            .style(button::secondary)
            .on_press(Message::Sidebar(SidebarMsg::Runner(
                RunnerMsg::ChooseDataFile,
            )));
    let clear_data = button(text(t.tr("Clear", "清除")).size(crate::ui::theme::scaled_px(12.0)))
        .padding([5, 8])
        .style(button::secondary)
        .on_press(Message::Sidebar(SidebarMsg::Runner(
            RunnerMsg::ClearDataFile,
        )));
    let clear_history =
        button(text(t.tr("Clear run history", "清除记录")).size(crate::ui::theme::scaled_px(12.0)))
            .padding([5, 8])
            .style(button::secondary)
            .on_press(Message::Sidebar(SidebarMsg::Runner(
                RunnerMsg::ClearHistory,
            )));
    let data_controls: Element<'_, Message> = if let Some(name) = &state.runner.data_file_name {
        column![
            text(name)
                .size(crate::ui::theme::scaled_px(10.0))
                .color(Palette::text_muted()),
            text(format!(
                "{} iteration row{}",
                state.runner.iteration_data.len(),
                if state.runner.iteration_data.len() == 1 {
                    ""
                } else {
                    "s"
                }
            ))
            .size(crate::ui::theme::scaled_px(10.0))
            .color(Palette::text_subtle()),
            row![choose_data, clear_data].spacing(6),
        ]
        .spacing(4)
        .into()
    } else {
        choose_data.into()
    };

    let mut results = column![].spacing(5);
    if let Some(run) = &state.runner.run {
        let label = if run.paused && run.status == "running" {
            "paused"
        } else {
            &run.status
        };
        results = results.push(
            text(format!(
                "{} · {}/{} · {}",
                label, run.completed, run.total, run.id
            ))
            .size(crate::ui::theme::scaled_px(11.0))
            .color(Palette::text_muted()),
        );
        results = results.push(result_page(run, state.runner.result_page, false, t));
        if run.status != "running" {
            let summary = run.summary();
            results = results.push(
                container(
                    text(format!(
                        "{} · {}/{} {} · {} {} · {} {} · {} {} · {} ms",
                        t.tr("Final summary", "最终结果"),
                        summary.passed,
                        summary.requests,
                        t.tr("passed", "通过"),
                        summary.failed,
                        t.tr("failed", "失败"),
                        summary.tests,
                        t.tr("tests", "断言"),
                        summary.tests_failed,
                        t.tr("failed", "失败"),
                        summary.duration_ms
                    ))
                    .size(crate::ui::theme::scaled_px(11.0))
                    .color(if summary.failed == 0 {
                        Palette::success()
                    } else {
                        Palette::error()
                    }),
                )
                .padding([7, 6]),
            );
        }
    }

    let error: Element<'_, Message> = if let Some(error) = &state.runner.error {
        text(error)
            .size(crate::ui::theme::scaled_px(11.0))
            .color(Palette::error())
            .into()
    } else {
        iced::widget::Space::new().height(0).into()
    };

    let mut history = column![
        row![
            text(t.tr("Past runs", "历史运行"))
                .size(crate::ui::theme::scaled_px(13.0))
                .color(Palette::text()),
            iced::widget::Space::new().width(Length::Fill),
            clear_history,
        ]
        .align_y(iced::Alignment::Center),
    ]
    .spacing(5);
    if state.runner.history.is_empty() {
        history = history.push(
            text(t.tr("No completed runs saved yet.", "暂无已完成的运行。"))
                .size(crate::ui::theme::scaled_px(10.0))
                .color(Palette::text_subtle()),
        );
    }
    for run in &state.runner.history {
        let result = if run.failed == 0 {
            "PASS".to_owned()
        } else {
            format!("FAIL · {}", run.failed)
        };
        let open = button(
            text(format!(
                "{} · {} · {}/{} · {}",
                format_time(run.started_at_ms),
                result,
                run.completed,
                run.total,
                run.id
            ))
            .size(crate::ui::theme::scaled_px(10.0)),
        )
        .padding([4, 6])
        .width(Length::Fill)
        .style(button::secondary)
        .on_press(Message::Sidebar(SidebarMsg::Runner(
            RunnerMsg::HistoryOpened(run.id.clone()),
        )));
        history = history.push(open);
    }
    if let Some(run) = &state.runner.history_detail {
        let summary = run.summary();
        history = history.push(
            container(
                column![
                    text(format!(
                        "{} · {} · {} ms",
                        run.id, run.status, summary.duration_ms
                    ))
                    .size(crate::ui::theme::scaled_px(11.0))
                    .color(Palette::text_muted()),
                    crate::ui::components::scroll::horizontal(
                        t,
                        row![
                            button(text("JSON").size(crate::ui::theme::scaled_px(10.0)))
                                .padding([4, 7])
                                .style(button::secondary)
                                .on_press(Message::Sidebar(SidebarMsg::Runner(
                                    RunnerMsg::ExportReport(
                                        rustman_service::report::ReportFormat::Json
                                    )
                                ))),
                            button(text("HTML").size(crate::ui::theme::scaled_px(10.0)))
                                .padding([4, 7])
                                .style(button::secondary)
                                .on_press(Message::Sidebar(SidebarMsg::Runner(
                                    RunnerMsg::ExportReport(
                                        rustman_service::report::ReportFormat::Html
                                    )
                                ))),
                            button(text("JUnit").size(crate::ui::theme::scaled_px(10.0)))
                                .padding([4, 7])
                                .style(button::secondary)
                                .on_press(Message::Sidebar(SidebarMsg::Runner(
                                    RunnerMsg::ExportReport(
                                        rustman_service::report::ReportFormat::Junit
                                    )
                                ))),
                            button(
                                text(t.tr("Rerun failed", "重跑失败项"))
                                    .size(crate::ui::theme::scaled_px(10.0))
                            )
                            .padding([4, 7])
                            .style(button::secondary)
                            .on_press_maybe(
                                (summary.failed > 0
                                    && !state.runner.busy()
                                    && !run.kind.starts_with("flow:"))
                                .then_some(Message::Sidebar(SidebarMsg::Runner(
                                    RunnerMsg::RerunFailed(run.id.clone())
                                )))
                            ),
                        ]
                        .spacing(5)
                    ),
                ]
                .spacing(5),
            )
            .padding([6, 5]),
        );
        history = history.push(result_page(run, state.runner.history_page, true, t));
    }
    if let Some(entry) = &state.runner.response_detail
        && let Some(response) = &entry.response
    {
        let body = rustman_core::text::head_capped(&response.body, 16 * 1024);
        history = history.push(
            container(
                column![
                    text(format!(
                        "Response for {} · {} {}",
                        entry.id, entry.status, response.body_size
                    ))
                    .size(crate::ui::theme::scaled_px(11.0))
                    .color(Palette::text_muted()),
                    text(body)
                        .size(crate::ui::theme::scaled_px(10.0))
                        .color(Palette::text()),
                ]
                .spacing(4),
            )
            .padding([6, 5]),
        );
    }

    let scope: Element<'_, Message> = if let Some(id) = &state.runner.request_id {
        let name = state
            .runner
            .collection_id
            .as_ref()
            .and_then(|cid| state.requests.get(cid))
            .and_then(|items| items.iter().find(|r| &r.id == id))
            .map_or(t.tr("Unavailable", "接口不可用"), |r| r.name.as_str());
        column![
            text(t.tr("Single API · saved version", "单接口 · 已保存的版本"))
                .size(crate::ui::theme::text_sm())
                .color(t.text_muted),
            text(name)
                .size(crate::ui::theme::text_md())
                .color(t.accent_text),
            crate::ui::components::button::button(
                t,
                t.tr("Switch to collection", "切换到集合运行"),
                crate::ui::components::button::Variant::Secondary,
                crate::ui::components::button::Size::Compact
            )
            .on_press_maybe((!state.runner.busy()).then_some(Message::Sidebar(
                SidebarMsg::Runner(RunnerMsg::ClearRequest)
            )))
        ]
        .spacing(6)
        .into()
    } else {
        column![
            pick_list(collections, selected_collection, |choice| {
                Message::Sidebar(SidebarMsg::Runner(RunnerMsg::CollectionSelected(choice.id)))
            })
            .placeholder(t.tr("Choose a collection", "选择集合"))
            .style(styles::pick_list)
            .width(Length::Fill),
            pick_list(folders, selected_folder, |choice| {
                Message::Sidebar(SidebarMsg::Runner(RunnerMsg::FolderSelected(choice.id)))
            })
            .placeholder(t.tr("Entire collection", "整个集合"))
            .style(styles::pick_list)
            .width(Length::Fill),
        ]
        .spacing(8)
        .into()
    };
    let field_title = |label: &'static str| {
        text(label)
            .size(crate::ui::theme::text_caption())
            .width(Length::Fill)
            .color(t.text_muted)
    };
    container(scrollable(
        column![
            text(t.tr("Collection Runner", "自动化测试"))
                .size(crate::ui::theme::scaled_px(16.0))
                .color(Palette::text()),
            scope,
            pick_list(environments, Some(selected_environment), |choice| {
                Message::Sidebar(SidebarMsg::Runner(RunnerMsg::EnvironmentSelected(
                    choice.id,
                )))
            })
            .style(styles::pick_list)
            .width(Length::Fill),
            row![
                field_title(t.tr("Loops", "轮次")),
                field_title(t.tr("Delay ms", "间隔 ms")),
                field_title(t.tr("Parallel", "并发"))
            ]
            .spacing(6),
            row![
                guard_input(
                    text_input("1", &state.runner.iterations)
                        .on_input(|value| Message::Sidebar(SidebarMsg::Runner(
                            RunnerMsg::IterationsChanged(value)
                        )))
                        .style(styles::field_input)
                ),
                guard_input(
                    text_input("0 ms", &state.runner.delay_ms)
                        .on_input(|value| Message::Sidebar(SidebarMsg::Runner(
                            RunnerMsg::DelayChanged(value)
                        )))
                        .style(styles::field_input)
                ),
                guard_input(
                    text_input("1", &state.runner.concurrency)
                        .on_input(|value| Message::Sidebar(SidebarMsg::Runner(
                            RunnerMsg::ConcurrencyChanged(value)
                        )))
                        .style(styles::field_input)
                ),
            ]
            .spacing(6),
            checkbox(state.runner.stop_on_error)
                .label(t.tr("Stop on first failure", "遇到失败立即停止"))
                .on_toggle(|value| Message::Sidebar(SidebarMsg::Runner(
                    RunnerMsg::StopOnErrorToggled(value)
                ))),
            data_controls,
            crate::ui::components::scroll::horizontal(t, row![start, pause, cancel].spacing(8)),
            error,
            results,
            history,
        ]
        .spacing(10),
    ))
    .padding(12)
    .height(Length::Fill)
    .into()
}

pub(crate) fn format_time(timestamp_ms: u64) -> String {
    i64::try_from(timestamp_ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| timestamp_ms.to_string())
}

fn folder_choices(state: &AppState, collection_id: &str) -> Vec<Choice> {
    use std::collections::HashSet;

    fn walk(
        groups: &[crate::domain::group::Group],
        parent_id: &str,
        parent_is_collection: bool,
        depth: usize,
        visited: &mut HashSet<String>,
        out: &mut Vec<Choice>,
    ) {
        let mut children: Vec<_> = groups
            .iter()
            .filter(|group| {
                group.parent_id == parent_id && group.parent_is_collection == parent_is_collection
            })
            .collect();
        children.sort_by_key(|group| group.sort_order);
        for group in children {
            if !visited.insert(group.id.clone()) {
                continue;
            }
            out.push(Choice {
                id: group.id.clone(),
                name: format!("{}{}", "  ".repeat(depth), group.name),
            });
            walk(groups, &group.id, false, depth + 1, visited, out);
        }
    }

    let t = state.tokens();
    let mut choices = vec![Choice {
        id: String::new(),
        name: t.tr("Entire collection", "整个集合").to_owned(),
    }];
    walk(
        &state.groups,
        collection_id,
        true,
        0,
        &mut HashSet::new(),
        &mut choices,
    );
    choices
}

// Polls replace the live run as a whole. Keep the rendered widgets bounded
// even for long data-driven runs, while reports still cover every iteration.
fn result_page<'a>(
    run: &'a rustman_service::RunState,
    page: usize,
    history: bool,
    t: &'static crate::ui::theme::Tokens,
) -> Element<'a, Message> {
    const PAGE: usize = 25;
    let last = run.results.len().saturating_sub(1) / PAGE;
    let page = page.min(last);
    let mut content = column![].spacing(4);
    if last > 0 {
        let go =
            |page| Message::Sidebar(SidebarMsg::Runner(RunnerMsg::ResultPage { history, page }));
        content = content.push(
            row![
                button(text(t.tr("Prev", "上一页")).size(crate::ui::theme::text_sm()))
                    .style(button::secondary)
                    .on_press_maybe(page.checked_sub(1).map(go)),
                text(format!("{} / {}", page + 1, last + 1)).size(crate::ui::theme::text_sm()),
                button(text(t.tr("Next", "下一页")).size(crate::ui::theme::text_sm()))
                    .style(button::secondary)
                    .on_press_maybe((page < last).then(|| go(page + 1)))
            ]
            .align_y(iced::Alignment::Center)
            .spacing(8),
        );
    }
    content
        .extend(
            run.results
                .iter()
                .skip(page * PAGE)
                .take(PAGE)
                .map(|r| result_view(r, t)),
        )
        .into()
}

fn result_view<'a>(
    result: &'a rustman_service::RunResult,
    t: &'static crate::ui::theme::Tokens,
) -> Element<'a, Message> {
    let passed = result.error.is_none()
        && result.script_error.is_none()
        && result.tests_failed == 0
        && result.status.is_some_and(|status| status < 400);
    let status = result.status.map_or_else(
        || {
            if result.error.is_some() {
                "ERROR".to_owned()
            } else {
                "NO STATUS".to_owned()
            }
        },
        |status| status.to_string(),
    );
    let mut details = column![
        row![
            text(if passed { "PASS" } else { "FAIL" })
                .size(crate::ui::theme::scaled_px(10.0))
                .color(if passed {
                    Palette::success()
                } else {
                    Palette::error()
                }),
            text(format!(
                "{status} · {} {} · {} ms",
                t.tr("iteration", "轮次"),
                result.iteration,
                result.duration_ms
            ))
            .size(crate::ui::theme::scaled_px(10.0))
            .color(Palette::text_subtle()),
        ]
        .spacing(6),
        text(format!("{} {}", result.method, result.name))
            .size(crate::ui::theme::scaled_px(12.0))
            .color(Palette::text()),
        text(format!(
            "{} {} · {} {}",
            result.tests_passed,
            t.tr("tests passed", "断言通过"),
            result.tests_failed,
            t.tr("failed", "失败")
        ))
        .size(crate::ui::theme::scaled_px(10.0))
        .color(Palette::text_muted()),
    ]
    .spacing(3);
    for test in &result.tests {
        details = details.push(
            text(format!(
                "{} {}",
                if test.passed { "✓" } else { "✗" },
                test.name
            ))
            .size(crate::ui::theme::scaled_px(10.0))
            .color(if test.passed {
                Palette::success()
            } else {
                Palette::error()
            }),
        );
    }
    if let Some(error) = &result.script_error {
        details = details.push(
            text(error)
                .size(crate::ui::theme::scaled_px(10.0))
                .color(Palette::error()),
        );
    }
    if let Some(error) = &result.error {
        details = details.push(
            text(error)
                .size(crate::ui::theme::scaled_px(10.0))
                .color(Palette::error()),
        );
    }
    for issue in &result.variable_issues {
        details = details.push(
            text(format!("Variable: {issue}"))
                .size(crate::ui::theme::scaled_px(10.0))
                .color(Palette::warning()),
        );
    }
    for log in &result.logs {
        details = details.push(
            text(format!("{}: {}", log.source.label(), log.text))
                .size(crate::ui::theme::scaled_px(10.0))
                .color(Palette::text_muted()),
        );
    }
    if let Some(history_id) = &result.history_id {
        details = details.push(
            button(text(t.tr("View response", "查看响应")).size(crate::ui::theme::scaled_px(10.0)))
                .padding([3, 6])
                .style(button::secondary)
                .on_press(Message::Sidebar(SidebarMsg::Runner(
                    RunnerMsg::ResponseOpened(history_id.clone()),
                ))),
        );
    }
    container(details).padding([5, 6]).into()
}

#[cfg(test)]
mod tests {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::{Id, Operation, operation};
    use iced::{Pixels, Rectangle, Vector};
    use iced_runtime::user_interface::{Cache, UserInterface};

    use super::*;
    use crate::message::SidebarPanel;
    use crate::test_support::TempDir;

    #[derive(Default)]
    struct Frame {
        texts: Vec<String>,
    }

    impl Operation for Frame {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
            operate(self);
        }

        fn text(&mut self, _id: Option<&Id>, _bounds: Rectangle, text: &str) {
            self.texts.push(text.to_owned());
        }

        fn scrollable(
            &mut self,
            _id: Option<&Id>,
            _bounds: Rectangle,
            _content: Rectangle,
            _translation: Vector,
            _state: &mut dyn operation::Scrollable,
        ) {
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

    #[test]
    fn a_paused_runner_shows_resume_progress_tests_and_logs() {
        let dir = TempDir::new("runner-ui-paused");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.sidebar.panel = SidebarPanel::Runner;
        state.sidebar.collapsed = false;
        state.runner.data_file_name = Some("rows.csv".to_owned());
        state.runner.iteration_data = vec![std::collections::HashMap::new()];
        state.runner.run = Some(rustman_service::RunState {
            id: "run-1".to_owned(),
            kind: "collection".to_owned(),
            status: "running".to_owned(),
            paused: true,
            started_at_ms: 1,
            finished_at_ms: None,
            total: 2,
            completed: 1,
            concurrency: 1,
            results: vec![rustman_service::RunResult {
                sequence: 0,
                iteration: 1,
                request_id: "request-1".to_owned(),
                name: "Gated request".to_owned(),
                method: "GET".to_owned(),
                url: "https://example.test".to_owned(),
                status: Some(200),
                body_size: 11,
                duration_ms: 12,
                tests_passed: 1,
                tests_failed: 0,
                tests: vec![rustman_core::script::TestResult {
                    name: "status is 200".to_owned(),
                    passed: true,
                }],
                script_error: None,
                error: None,
                variable_issues: Vec::new(),
                logs: vec![rustman_core::script::ScriptLog {
                    source: rustman_core::script::ScriptSource::Test,
                    text: "started".to_owned(),
                }],
                history_id: None,
            }],
        });

        let rendered = frame(&state);
        assert!(rendered.texts.iter().any(|text| text == "Resume"));
        assert!(
            rendered
                .texts
                .iter()
                .any(|text| text.contains("paused · 1/2"))
        );
        assert!(
            rendered
                .texts
                .iter()
                .any(|text| text.contains("✓ status is 200"))
        );
        assert!(
            rendered
                .texts
                .iter()
                .any(|text| text.contains("Test script: started"))
        );
        assert!(rendered.texts.iter().any(|text| text == "rows.csv"));

        let run = state.runner.run.as_mut().expect("run state");
        run.status = "completed".to_owned();
        run.paused = false;
        run.finished_at_ms = Some(120);
        let rendered = frame(&state);
        assert!(
            rendered
                .texts
                .iter()
                .any(|text| text.contains("Final summary · 1/1 passed · 0 failed"))
        );
    }

    #[test]
    fn folder_choices_include_nested_folders_for_the_selected_collection() {
        let dir = TempDir::new("runner-folder-choices");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.runner.collection_id = Some("collection-1".to_owned());
        state.groups = vec![
            crate::domain::group::Group {
                id: "folder-1".to_owned(),
                parent_id: "collection-1".to_owned(),
                parent_is_collection: true,
                name: "Backend".to_owned(),
                sort_order: 0,
                postman: None,
            },
            crate::domain::group::Group {
                id: "folder-2".to_owned(),
                parent_id: "folder-1".to_owned(),
                parent_is_collection: false,
                name: "Users".to_owned(),
                sort_order: 0,
                postman: None,
            },
            crate::domain::group::Group {
                id: "other".to_owned(),
                parent_id: "collection-2".to_owned(),
                parent_is_collection: true,
                name: "Other collection".to_owned(),
                sort_order: 0,
                postman: None,
            },
        ];

        let choices = folder_choices(&state, "collection-1");
        assert_eq!(
            choices
                .iter()
                .map(|choice| (choice.id.as_str(), choice.name.as_str()))
                .collect::<Vec<_>>(),
            [
                ("", "Entire collection"),
                ("folder-1", "Backend"),
                ("folder-2", "  Users"),
            ]
        );
    }
}

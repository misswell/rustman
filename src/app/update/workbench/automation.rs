use super::*;
use crate::state::automation::*;
use std::sync::Arc;

fn create(p: &mut Panel, name: &str, copy: bool) {
    if p.scenarios.len() >= 64 {
        return;
    }
    let n = p.scenarios.len();
    let mut scenario = if copy {
        p.current().cloned().unwrap_or_default()
    } else {
        Scenario::default()
    };
    scenario.name = if copy {
        format!("{} · {}", head_capped(&scenario.name, 82), n + 1)
    } else {
        format!("{name} {}", n + 1)
    };
    Arc::make_mut(&mut p.scenarios).push(Arc::new(scenario));
    p.select(n);
}

fn gather(state: &AppState, id: &str, group: bool) -> Vec<Step> {
    let root = group
        .then(|| crate::app::tree::root_collection_of(&state.groups, id))
        .flatten();
    let collection = group && state.collections.iter().any(|c| c.id == id);
    let mut requests = state
        .collections
        .iter()
        .filter(|c| root.as_ref().is_none_or(|r| &c.id == r))
        .filter_map(|c| state.requests.get(&c.id))
        .flatten()
        .filter(|r| {
            if collection {
                r.collection_id == id
            } else if root.is_some() {
                r.group_id
                    .as_ref()
                    .is_some_and(|g| crate::app::tree::group_is_within(&state.groups, g, id))
            } else {
                r.id == id
            }
        })
        .take(MAX_STEPS + 1)
        .collect::<Vec<_>>();
    requests.sort_by_key(|r| r.sort_order);
    requests
        .into_iter()
        .map(|r| Step {
            name: format!("{}  {}", r.method.as_str(), head_capped(&r.name, 96)),
            request_id: r.id.clone(),
            checks: state
                .chrome
                .designs
                .get(&r.id)
                .map_or_else(Vec::new, |d| d.checks.clone()),
            ..Step::default()
        })
        .collect()
}

fn change(checks: &mut Vec<Check>, rule: Rule) {
    let at = match &rule {
        Rule::Add(target, op) => {
            if checks.len() < MAX_CHECKS {
                let (key, expected) = match target {
                    Target::Duration => ("", "500"),
                    Target::Json => ("$.data.id", if *op == Compare::Extract { "id" } else { "" }),
                    _ => ("", "200"),
                };
                checks.push(Check {
                    target: *target,
                    op: *op,
                    key: key.into(),
                    expected: expected.into(),
                    ..Default::default()
                })
            }
            return;
        }
        Rule::Remove(i) => {
            if *i < checks.len() {
                checks.remove(*i);
            }
            return;
        }
        Rule::Enabled(i, _)
        | Rule::Target(i, _)
        | Rule::Key(i, _)
        | Rule::Compare(i, _)
        | Rule::Expected(i, _) => *i,
    };
    let Some(c) = checks.get_mut(at) else { return };
    match rule {
        Rule::Enabled(_, v) => c.enabled = v,
        Rule::Target(_, target) => {
            c.target = target;
            c.key = match target {
                Target::Json => "$.data.id",
                Target::Header => "Content-Type",
                _ => "",
            }
            .into();
            if c.op != Compare::Extract {
                c.expected = match target {
                    Target::Status => "200",
                    Target::Duration => "500",
                    _ => "",
                }
                .into();
                c.op = if target == Target::Duration {
                    Compare::Le
                } else {
                    Compare::Eq
                };
            }
        }
        Rule::Key(_, v) => c.key = head_capped(&v, 256).into(),
        Rule::Compare(_, v) if v != c.op => {
            match v {
                Compare::Type => {
                    c.expected = match c.target {
                        Target::Status | Target::Duration | Target::Bytes => "integer",
                        _ => "string",
                    }
                    .into()
                }
                Compare::Extract => c.expected = "id".into(),
                _ if v.unary() || matches!(c.op, Compare::Extract | Compare::Type) => {
                    c.expected.clear()
                }
                _ => {}
            }
            c.op = v;
        }
        Rule::Expected(_, v) => c.expected = head_capped(&v, 1024).into(),
        _ => {}
    }
}

pub(super) fn handle(state: &mut AppState, msg: Edit) -> Task<Message> {
    let t = state.tokens();
    let label = t.tr("Scenario", "测试场景");
    if !matches!(msg, Edit::Delete) {
        state.chrome.automation.confirm_delete = false;
    }
    match msg {
        Edit::AddFrom(ref id) | Edit::Add(ref id) => {
            state.sidebar.context_menu = None;
            let steps = gather(state, id, matches!(msg, Edit::AddFrom(_)));
            let p = &mut state.chrome.automation;
            if steps.is_empty()
                || p.current().map_or(0, |s| s.steps.len()) + steps.len() > MAX_STEPS
            {
                state.status_message = Some(
                    t.tr(
                        "Select 1–128 saved requests",
                        "请选择已保存的接口，每个场景最多 128 步",
                    )
                    .into(),
                );
                return Task::none();
            }
            if p.current().is_none() {
                create(p, label, false)
            }
            if let Some(s) = p.edit() {
                let i = s.steps.len();
                s.steps.extend(steps);
                p.step = i;
                p.step_page = i / STEP_PAGE;
            }
            p.section = Section::Steps;
            return super::handle(state, Action::Select(Page::Automation));
        }
        Edit::Append(index) => {
            let p = &mut state.chrome.automation;
            if index == p.selected {
                return Task::none();
            }
            if let Some(source) = p.scenarios.get(index).cloned()
                && let Some(s) = p.edit()
            {
                if source.steps.len() + s.steps.len() > MAX_STEPS || source.steps.is_empty() {
                    state.status_message = Some(
                        t.tr("Append 1–128 steps", "场景为空或总数超过 128 步")
                            .into(),
                    );
                    return Task::none();
                }
                let at = s.steps.len();
                s.steps.extend(source.steps.iter().cloned());
                p.step = at;
                p.step_page = at / STEP_PAGE;
            }
        }
        Edit::Run => return run(state),
        Edit::Rule(rule) if state.chrome.automation.section == Section::Checks => {
            change(&mut edit(state).checks, rule);
            return Task::none();
        }
        Edit::Section(section) => {
            let _ = super::handle(state, Action::Select(Page::Automation));
            state.chrome.automation.section = section;
            if section == Section::Report {
                return super::super::sidebar::handle(
                    state,
                    SidebarMsg::Runner(RunnerMsg::LoadHistory),
                );
            }
        }
        Edit::Latest | Edit::History(_) => {
            state.chrome.automation.show_report();
            state.runner.history_detail = None;
            state.runner.response_detail = None;
            state.runner.selected_history = None;
            if let Edit::History(id) = msg {
                return super::super::sidebar::handle(
                    state,
                    SidebarMsg::Runner(RunnerMsg::HistoryOpened(id)),
                );
            }
        }
        other => {
            let p = &mut state.chrome.automation;
            let i = p.step;
            match other {
                Edit::New | Edit::Copy => {
                    if p.scenarios.len() >= 64 {
                        state.status_message =
                            Some(t.tr("Limit of 64 scenarios", "最多创建 64 个场景").into());
                    } else {
                        create(p, label, matches!(other, Edit::Copy));
                    }
                }
                Edit::Delete if p.current().is_some() => {
                    if p.confirm_delete {
                        Arc::make_mut(&mut p.scenarios).remove(p.selected);
                        p.select(p.selected.min(p.scenarios.len().saturating_sub(1)));
                    } else {
                        p.confirm_delete = true
                    }
                }
                Edit::Select(index) if p.scenarios.get(index).is_some() => p.select(index),
                Edit::Filter(v) => {
                    p.filter = head_capped(&v, 128).into();
                    p.request_page = 0;
                }
                Edit::Browse(page) => p.request_page = page,
                Edit::Step(index) if p.current().and_then(|s| s.steps.get(index)).is_some() => {
                    p.step = index;
                    p.step_page = index / STEP_PAGE;
                }
                Edit::Page(page) => {
                    let index = page.saturating_mul(STEP_PAGE);
                    if p.current().is_some_and(|s| index < s.steps.len()) {
                        p.step_page = page;
                        p.step = index;
                    }
                }
                Edit::Results(page) => p.report_page = page,
                Edit::Outcome(v) => {
                    p.outcome = v;
                    p.report_page = 0;
                }
                Edit::Round(v) => {
                    p.round = v;
                    p.report_page = 0;
                }
                Edit::Expand(n) => p.expanded = (p.expanded != Some(n)).then_some(n),
                Edit::Keep => {}
                edit => {
                    let Some(s) = p.edit() else {
                        return Task::none();
                    };
                    match edit {
                        Edit::Name(v) => s.name = head_capped(&v, 96).into(),
                        Edit::Environment(v) => s.environment = v,
                        Edit::Iterations(v) => s.iterations = head_capped(&v, 6).into(),
                        Edit::Delay(v) => s.delay = head_capped(&v, 8).into(),
                        Edit::Stop(v) => s.stop = v,
                        Edit::Enable(index, v) => {
                            if let Some(step) = s.steps.get_mut(index) {
                                step.enabled = v
                            }
                        }
                        _ if i >= s.steps.len() => {}
                        Edit::Duplicate if s.steps.len() < MAX_STEPS => {
                            s.steps.insert(i + 1, s.steps[i].clone());
                            p.step = i + 1;
                            p.step_page = p.step / STEP_PAGE;
                        }
                        Edit::Remove => {
                            s.steps.remove(i);
                            p.step = i.min(s.steps.len().saturating_sub(1));
                            p.step_page = p.step / STEP_PAGE;
                        }
                        Edit::Move(up) => {
                            let to = if up {
                                i.saturating_sub(1)
                            } else {
                                (i + 1).min(s.steps.len() - 1)
                            };
                            s.steps.swap(i, to);
                            p.step = to;
                            p.step_page = to / STEP_PAGE;
                        }
                        Edit::Repeat(v) => s.steps[i].repeat = head_capped(&v, 6).into(),
                        Edit::Guard(v) => s.steps[i].guard = head_capped(&v, 96).into(),
                        Edit::Predicate(v) => s.steps[i].predicate = v,
                        Edit::Operand(v) => s.steps[i].operand = head_capped(&v, 256).into(),
                        Edit::Wait(v) => s.steps[i].delay_ms = head_capped(&v, 8).into(),
                        Edit::Rule(rule) => change(&mut s.steps[i].checks, rule),
                        _ => {}
                    }
                }
            }
        }
    }
    Task::none()
}

fn run(state: &mut AppState) -> Task<Message> {
    if state.runner.busy() {
        return Task::none();
    }
    let t = state.tokens();
    let Some(service) = state.service.clone() else {
        state.runner.error = Some(
            t.tr("Local workspace unavailable", "本地工作区不可用")
                .into(),
        );
        return Task::none();
    };
    let p = &mut state.chrome.automation;
    let Some(s) = p.scenarios.get(p.selected).cloned() else {
        return Task::none();
    };
    let Some(iterations) = s
        .iterations
        .parse::<usize>()
        .ok()
        .filter(|n| (1..=1000).contains(n))
    else {
        state.runner.error = Some(
            t.tr("Iterations must be 1–1000", "循环次数应为 1–1000")
                .into(),
        );
        return Task::none();
    };
    let Some(ms) = s.delay.parse::<u64>().ok().filter(|n| *n <= 60000) else {
        state.runner.error = Some(
            t.tr("Interval must be 0–60000 ms", "间隔应为 0–60000 ms")
                .into(),
        );
        return Task::none();
    };
    let options = rustman_service::RunOptions {
        origin: rustman_service::Origin::Gui,
        environment_id: s
            .environment
            .clone()
            .or_else(|| state.active_env().map(|e| e.id.clone())),
        iterations,
        stop_on_error: s.stop,
        delay: std::time::Duration::from_millis(ms),
        iteration_data: state.runner.iteration_data.clone(),
        ..Default::default()
    };
    state.runner.starting = true;
    state.runner.run_id = None;
    state.runner.run = None;
    state.runner.history_detail = None;
    state.runner.selected_history = None;
    state.runner.response_detail = None;
    state.runner.error = None;
    state.chrome.automation.show_report();
    Task::perform(
        async move {
            service.refresh().await.map_err(|e| e.to_string())?;
            service
                .start_scenario(&s.name, s.steps.clone(), options)
                .map_err(|e| e.to_string())
        },
        |result| Message::Sidebar(SidebarMsg::Runner(RunnerMsg::Started(result))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{
        scratch_state,
        session::{restore_settings, session_from_state},
        update::update,
    };
    use crate::state::workbench::models::{Condition, Op, Reply, Rule as Branch, Source};
    use crate::test_support::TempDir;
    use futures_util::StreamExt as _;
    use iced_runtime::Action::Output;

    fn apply(state: &mut AppState, msg: Edit) {
        let _ = update(state, Message::Workbench(Action::Automation(msg)));
    }

    #[test]
    fn edits_and_rule_order_survive_restore_without_data_rows() {
        let dir = TempDir::new("scenario-session");
        let mut state = scratch_state(dir.path().into());
        apply(&mut state, Edit::New);
        apply(&mut state, Edit::Name("Order".into()));
        apply(&mut state, Edit::Iterations("3".into()));
        state
            .chrome
            .automation
            .edit()
            .unwrap()
            .steps
            .push(Step::default());
        apply(
            &mut state,
            Edit::Rule(Rule::Add(Target::Json, Compare::Extract)),
        );
        apply(&mut state, Edit::Duplicate);
        apply(
            &mut state,
            Edit::Rule(Rule::Add(Target::Duration, Compare::Le)),
        );
        apply(&mut state, Edit::Move(true));
        apply(&mut state, Edit::Enable(1, false));
        apply(&mut state, Edit::Copy);
        apply(&mut state, Edit::Delete);
        assert_eq!(state.chrome.automation.scenarios.len(), 2);
        apply(&mut state, Edit::Delete);
        state
            .runner
            .iteration_data
            .push([("id".into(), "never-persist-a-dataset".into())].into());
        let json = serde_json::to_string(&session_from_state(&state)).unwrap();
        assert!(!json.contains("never-persist-a-dataset"));
        state.chrome.automation = Panel::default();
        restore_settings(&mut state, &serde_json::from_str(&json).unwrap());
        let f = state.chrome.automation.current().unwrap();
        assert_eq!(f.name, "Order");
        assert_eq!(f.iterations, "3");
        assert_eq!(f.steps[0].checks.len(), 2);
        assert!(!f.steps[1].enabled);
        assert_eq!(f.steps[1].checks[0].op, Compare::Extract);
    }

    async fn drain(s: &mut AppState, mut task: Task<Message>) {
        while let Some(mut messages) = iced_runtime::task::into_stream(task) {
            task = Task::none();
            while let Some(event) = messages.next().await {
                if let Output(msg) = event {
                    task = update(s, msg);
                }
            }
        }
    }
    #[test]
    fn scenario_passes_real_mock_value_to_next_request_and_redacts_reports() {
        use crate::app::request_ops::{Placement, save_request};
        let dir = TempDir::new("scenario-loopback");
        let mut s = scratch_state(dir.path().to_owned());
        let d = edit(&mut s);
        d.fallback.example = r#"{"data":{"id":"flow-private-394"}}"#.into();
        d.replies.push(Reply {
            id: "matched".into(),
            status: "201".into(),
            example: r#"{"created":true}"#.into(),
            ..Default::default()
        });
        d.rules.push(Branch {
            enabled: true,
            target: "matched".into(),
            terms: vec![Condition {
                source: Source::Query,
                key: "order".into(),
                op: Op::Eq,
                value: "flow-private-394".into(),
            }],
            ..Default::default()
        });
        let mut listener =
            iced_runtime::task::into_stream(super::super::handle(&mut s, Action::Start)).unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(12), async {
                    let Some(Output(ready)) = listener.next().await else {
                        panic!("missing mock")
                    };
                    let _ = update(&mut s, ready);
                    let Mock::Live(url) = &s.tabs.active_tab().workbench.mock else {
                        panic!("missing server")
                    };
                    let url = url.clone();
                    let exercise = async {
                        let cid = super::super::super::sidebar::new_collection(&mut s, "Checkout");
                        for (key, path) in [
                            ("first", url.clone()),
                            ("second", format!("{url}?order={{{{order_id}}}}")),
                        ] {
                            s.tabs.new_tab();
                            s.tabs.active_tab_mut().set_url(path);
                            let id = s.tabs.active_tab().id.clone();
                            let placement = Placement::last_in(&s, cid.clone(), None);
                            let _ = save_request(&mut s, &id, key.into(), placement);
                        }
                        apply(&mut s, Edit::AddFrom(cid));
                        assert_eq!(s.chrome.automation.current().unwrap().steps.len(), 2);
                        apply(
                            &mut s,
                            Edit::Rule(Rule::Add(Target::Json, Compare::Extract)),
                        );
                        apply(&mut s, Edit::Rule(Rule::Expected(0, "order_id".into())));
                        apply(&mut s, Edit::Step(1));
                        apply(&mut s, Edit::Rule(Rule::Add(Target::Status, Compare::Eq)));
                        apply(&mut s, Edit::Rule(Rule::Expected(0, "201".into())));
                        apply(
                            &mut s,
                            Edit::Rule(Rule::Add(Target::Json, Compare::Present)),
                        );
                        apply(&mut s, Edit::Rule(Rule::Key(1, "$.created".into())));
                        apply(&mut s, Edit::Iterations("2".into()));
                        let task = handle(&mut s, Edit::Run);
                        drain(&mut s, task).await;
                        assert!(s.runner.error.is_none(), "{:?}", s.runner.error);
                        let run = s.runner.run.as_ref().unwrap();
                        assert_eq!(run.summary().passed, 4, "{run:?}");
                        assert_eq!(run.summary().tests, 6);
                        assert!(
                            run.results
                                .iter()
                                .all(|r| r.url.is_empty() && r.history_id.is_none())
                        );
                        assert_eq!(run.results[3].iteration, 2);
                        for f in [
                            rustman_service::report::ReportFormat::Html,
                            rustman_service::report::ReportFormat::Junit,
                            rustman_service::report::ReportFormat::Json,
                        ] {
                            let data = rustman_service::report::render(run, f).unwrap();
                            assert!(!String::from_utf8_lossy(&data).contains("flow-private-394"));
                        }
                        assert!(
                            s.service
                                .as_ref()
                                .unwrap()
                                .rerun_failed(&run.id, Default::default())
                                .await
                                .is_err()
                        );
                        // One row enables the repeated second request. The other skips both copies.
                        apply(&mut s, Edit::Guard("send".into()));
                        apply(&mut s, Edit::Operand("yes".into()));
                        apply(&mut s, Edit::Repeat("2".into()));
                        s.runner.iteration_data = vec![
                            [("send".into(), "yes".into())].into(),
                            [("send".into(), "no".into())].into(),
                        ];
                        let task = handle(&mut s, Edit::Run);
                        drain(&mut s, task).await;
                        let run = s.runner.run.as_ref().unwrap();
                        assert_eq!((run.total, run.completed, run.summary().passed), (6, 6, 4));
                        let junit = rustman_service::report::render(
                            run,
                            rustman_service::report::ReportFormat::Junit,
                        )
                        .unwrap();
                        let xml = String::from_utf8(junit).unwrap();
                        assert!(xml.contains(r#"tests="6" failures="0" skipped="2""#));
                        assert_eq!(xml.matches("<skipped").count(), 2);
                        assert_eq!(run.results[2].iteration, 1);
                        assert_eq!(run.results[3].iteration, 2);
                        apply(&mut s, Edit::Repeat("1".into()));
                        apply(&mut s, Edit::Guard(String::new()));
                        apply(&mut s, Edit::Step(0));
                        apply(&mut s, Edit::Rule(Rule::Key(0, "$.missing".into())));
                        apply(&mut s, Edit::Stop(false));
                        let task = handle(&mut s, Edit::Run);
                        drain(&mut s, task).await;
                        let run = s.runner.run.as_ref().unwrap();
                        assert_eq!(run.summary().failed, 4);
                        assert_eq!(run.results[1].status, None);
                        assert!(run.results[1].error.as_ref().unwrap().contains("Skipped"));
                    };
                    tokio::select! {()=exercise=>(),_=listener.next()=>panic!("mock ended early")}
                })
                .await
                .unwrap()
            });
    }
}

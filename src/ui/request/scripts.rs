use crate::{
    message::{Message, RequestMsg},
    state::{tabs::RequestTabState, workbench::Action},
    ui::{
        components::{
            button::{Size, Variant, button},
            scroll,
        },
        theme::{SPACE_XS, Tokens},
        widgets::shortcut_guard::guard_code_editor,
    },
};
use iced::{
    Alignment, Element, Length,
    widget::{Space, column, row},
};

pub fn view<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let post = tab.workbench.post_script;
    let mut tools = row![].spacing(SPACE_XS).align_y(Alignment::Center);
    for (target, label) in [
        (false, t.tr("Before", "前置操作")),
        (true, t.tr("After", "后置操作")),
    ] {
        tools = tools.push(
            button(
                t,
                label,
                if post == target {
                    Variant::Secondary
                } else {
                    Variant::Ghost
                },
                Size::Compact,
            )
            .on_press(Message::Workbench(Action::Script(target))),
        );
    }
    if post {
        tools = tools.push(
            button(
                t,
                t.tr("Visual checks", "可视化断言"),
                Variant::Secondary,
                Size::Compact,
            )
            .on_press(Message::Workbench(Action::Automation(
                crate::state::automation::Edit::Section(crate::state::automation::Section::Checks),
            ))),
        );
    }
    tools = tools.push(Space::new().width(12));
    let snippets: &[(&str, &str)] = if post {
        &[
            ("+ 200", r#"test("Status 200", response.status == 200)"#),
            ("+ JSON", r#"test("JSON", response.json() != null)"#),
            (
                t.tr("+ Body", "+ 正文"),
                r#"test("Has body", response.text() != "")"#,
            ),
            (t.tr("+ Log", "+ 日志"), "print(response.status)"),
        ]
    } else {
        &[
            ("+ Accept", r#"set_header("Accept", "application/json")"#),
            (t.tr("+ Variable", "+ 变量"), r#"let value = env("key")"#),
            (t.tr("+ Log", "+ 日志"), r#"print("Sending request")"#),
        ]
    };
    for &(label, snippet) in snippets {
        tools = tools.push(
            button(t, label, Variant::Ghost, Size::Compact)
                .on_press(Message::Workbench(Action::Snippet(snippet))),
        );
    }
    let editor = if post {
        guard_code_editor(
            tab.test_editor
                .view()
                .map(|m| Message::Request(RequestMsg::TestScriptEdited(m))),
        )
    } else {
        guard_code_editor(
            tab.pre_request_editor
                .view()
                .map(|m| Message::Request(RequestMsg::PreRequestScriptEdited(m))),
        )
    };
    column![scroll::horizontal(t, tools.padding([4, 8])), editor]
        .height(Length::Fill)
        .into()
}

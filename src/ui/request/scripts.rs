use iced::{
    Element, Length,
    widget::{Space, column, container, row, text},
};

use crate::{
    message::{Message, RequestMsg},
    state::tabs::RequestTabState,
    ui::{styles, theme::Palette, widgets::shortcut_guard::guard_code_editor},
};

pub fn view(tab: &RequestTabState) -> Element<'_, Message> {
    let t = Palette::tokens();
    let pre_request: Element<Message> = guard_code_editor(
        tab.pre_request_editor
            .view()
            .map(|m| Message::Request(RequestMsg::PreRequestScriptEdited(m))),
    );
    let test: Element<Message> = guard_code_editor(
        tab.test_editor
            .view()
            .map(|m| Message::Request(RequestMsg::TestScriptEdited(m))),
    );

    column![
        script_section_header(
            t.tr("Pre-request Script", "请求前脚本"),
            t.tr(
                "Runs before each request · env(), set_header()",
                "每次请求前运行 · env(), set_header()"
            )
        ),
        container(pre_request).height(Length::FillPortion(1)),
        script_section_header(
            t.tr("Test Script", "测试脚本"),
            t.tr(
                "Runs after response · use test(name, condition)",
                "收到响应后运行 · 使用 test(name, condition)"
            )
        ),
        container(test).height(Length::FillPortion(1)),
    ]
    .spacing(0)
    .height(Length::Fill)
    .into()
}

fn script_section_header<'a>(title: &'a str, hint: &'a str) -> Element<'a, Message> {
    container(
        row![
            text(title)
                .size(crate::ui::theme::scaled_px(11.0))
                .color(Palette::text_muted()),
            Space::new().width(Length::Fill),
            text(hint)
                .size(crate::ui::theme::scaled_px(10.0))
                .color(Palette::text_subtle()),
        ]
        .align_y(iced::Alignment::Center)
        .padding([4, 10]),
    )
    .style(styles::section_header)
    .width(Length::Fill)
    .into()
}

use iced::widget::column;
use iced::{Element, Length};

use crate::message::{Message, ResponseMsg, ResponsePage};
use crate::state::tabs::RequestTabState;
use crate::ui::components::selectable_text;
use crate::ui::theme::Tokens;
use crate::ui::widgets::kv_table;

/// Tallest the console grows in this tab.
const CONSOLE_MAX_HEIGHT: f32 = 400.0;

pub fn view<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let action = crate::ui::components::button::button(
        t,
        t.tr("Visual checks", "可视化断言"),
        crate::ui::components::button::Variant::Secondary,
        crate::ui::components::button::Size::Compact,
    )
    .on_press(
        crate::state::automation::Edit::Section(crate::state::automation::Section::Checks).into(),
    );
    if tab.script_error.is_none() && tab.test_results.is_empty() && tab.script_logs.is_empty() {
        return column![action,kv_table::empty_state(
            t.tr("No tests or output yet. In the Scripts tab, test(\"name\", condition) adds a test and print(value) writes here.", "暂无测试或输出。在脚本标签页中，使用 test(\"name\", condition) 添加测试，使用 print(value) 在此输出。"),
        )].spacing(8).height(Length::Fill).into();
    }

    let has_tests = tab.script_error.is_some() || !tab.test_results.is_empty();
    let mut col = column![action].spacing(4);
    if has_tests {
        col = col.push(
            iced::widget::container(selectable_text::view(
                &tab.response_texts.tests,
                selectable_text::ReportKind::Tests,
                |action| Message::Response(ResponseMsg::PageEdited(ResponsePage::Tests, action)),
                t,
            ))
            .width(Length::Fill)
            .height(Length::Fill),
        );
    }
    if !tab.script_logs.is_empty() {
        col = col.push(super::console::view(tab, t, CONSOLE_MAX_HEIGHT));
    }
    col.width(Length::Fill).height(Length::Fill).into()
}

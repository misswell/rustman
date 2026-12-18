//! The response Performance tab, backed by a read-only selectable report.

use iced::Element;

use crate::message::{Message, ResponseMsg, ResponsePage};
use crate::state::tabs::RequestTabState;
use crate::ui::components::selectable_text;
use crate::ui::theme::Tokens;

pub fn view<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    selectable_text::view(
        &tab.response_texts.performance,
        selectable_text::ReportKind::Performance,
        |action| Message::Response(ResponseMsg::PageEdited(ResponsePage::Performance, action)),
        t,
    )
}

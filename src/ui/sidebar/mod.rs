pub mod collections;
pub mod environments;
pub mod git;
pub mod history;
pub mod runner;
pub mod undo;

use crate::message::{Message, SidebarMsg};
use crate::ui::{
    icons,
    theme::{ICON_SM, SPACE_LG, SPACE_MD, SPACE_XS, Tokens, text_sm},
};
use iced::{
    Alignment, Element, Length,
    widget::{container, row, text},
};

fn no_matches(t: &Tokens) -> Element<'static, Message> {
    container(
        text(t.tr("No matches", "没有匹配的结果"))
            .size(text_sm())
            .color(t.text_muted),
    )
    .padding(SPACE_LG)
    .into()
}

fn search<'a>(
    t: &'static Tokens,
    label: &'static str,
    query: &str,
    change: fn(String) -> SidebarMsg,
) -> Element<'a, Message> {
    use crate::ui::components::icon_button::{IconSize, icon_button};
    use crate::ui::widgets::shortcut_guard::guard_input;

    let input = guard_input(
        iced::widget::text_input(label, query)
            .on_input(move |q| Message::Sidebar(change(q)))
            .size(text_sm())
            .padding([SPACE_XS, SPACE_MD])
            .style(move |_, s| crate::ui::components::field::field(t, s)),
    );
    let mut bar = row![icons::search().size(ICON_SM).color(t.text_muted), input]
        .spacing(SPACE_XS)
        .align_y(Alignment::Center)
        .padding([SPACE_MD, SPACE_LG]);
    if !query.is_empty() {
        bar = bar.push(
            icon_button(t, icons::close(), IconSize::Compact)
                .on_press(Message::Sidebar(change(String::new()))),
        );
    }
    bar.width(Length::Fill).into()
}

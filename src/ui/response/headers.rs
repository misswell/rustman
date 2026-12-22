use iced::{
    Background, Border, Element, Length,
    widget::{column, container, row, text},
};

use crate::{
    message::Message,
    state::tabs::RequestTabState,
    ui::{theme::Palette, widgets::kv_table},
};

pub fn view(tab: &RequestTabState) -> Element<'_, Message> {
    let t = Palette::tokens();
    let Some(resp) = &tab.response else {
        return kv_table::empty_state(t.tr("No response yet.", "暂无响应。"));
    };

    if resp.headers.is_empty() {
        return kv_table::empty_state(t.tr("No response headers.", "没有响应头。"));
    }

    crate::ui::components::selectable_text::view(
        &tab.response_texts.headers,
        crate::ui::components::selectable_text::ReportKind::Headers,
        |action| {
            Message::Response(crate::message::ResponseMsg::PageEdited(
                crate::message::ResponsePage::Headers,
                action,
            ))
        },
        t,
    )
}

/// Renders response header rows with index, name and value columns.
pub fn table(entries: &[(String, String)]) -> Element<'static, Message> {
    if entries.is_empty() {
        return kv_table::empty_state(Palette::tokens().tr("No response headers.", "没有响应头。"));
    }

    let mut col = column![].spacing(0);
    for (i, (k, v)) in entries.iter().enumerate() {
        let bg = if i % 2 == 0 {
            Some(Background::Color(Palette::row_odd()))
        } else {
            None
        };
        let key = k.clone();
        let val = v.clone();
        col = col
            .push(
                container(
                    row![
                        container(
                            text(format!("{}", i + 1))
                                .size(crate::ui::theme::scaled_px(10.0))
                                .color(Palette::text_subtle())
                                .font(crate::ui::theme::MONO),
                        )
                        .width(32)
                        .padding([2, 4]),
                        container(
                            text(key)
                                .size(crate::ui::theme::scaled_px(11.0))
                                .color(Palette::accent())
                                .font(crate::ui::theme::MONO),
                        )
                        .width(200)
                        .padding([2, 4]),
                        container(
                            text(val)
                                .size(crate::ui::theme::scaled_px(11.0))
                                .color(Palette::text())
                                .font(crate::ui::theme::MONO)
                                .width(Length::Fill)
                                .wrapping(iced_core::text::Wrapping::WordOrGlyph),
                        )
                        .width(Length::Fill)
                        .padding([2, 4]),
                    ]
                    .align_y(iced::Alignment::Center)
                    .width(Length::Fill),
                )
                .style(move |_| iced::widget::container::Style {
                    background: bg,
                    border: Border {
                        color: Palette::border_subtle(),
                        width: 0.0,
                        radius: 0.0.into(),
                    },
                    ..Default::default()
                })
                .padding([1, 4])
                .width(Length::Fill),
            )
            .padding(iced::padding::right(12).left(2).top(4).bottom(4));
    }

    crate::ui::components::scroll::vertical(crate::ui::theme::Palette::tokens(), col)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

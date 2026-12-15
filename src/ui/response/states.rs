//! The response pane before there is a body to show: waiting, nothing sent
//! yet, and a request that failed without a response.

use iced::widget::{Space, column, container, row, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::message::{Message, RequestMsg, ResponseMsg};
use crate::state::response_view::{Failure, FailureKind};
use crate::state::tabs::RequestTabState;
use crate::ui::components::Surface;
use crate::ui::components::button::{Size, Variant, button_with_icon, button_with_trailing_icon};
use crate::ui::components::kbd::{KeyCap, kbd};
use crate::ui::components::tab_bar::{Tab, TabBar};
use crate::ui::components::{card, hairline, status_dot};
use crate::ui::theme::{
    CONTROL_LG, LINE_MD, LINE_SM, MONO, RADIUS_SM, SPACE_2XL, SPACE_LG, SPACE_MD, SPACE_XL,
    SPACE_XS, TEXT_LG, TEXT_MD, TEXT_SM, Tokens, UI_FONT_MEDIUM, line,
};
use crate::ui::{format, icons};

/// The failure card's width.
const CARD_WIDTH: f32 = 440.0;
/// Tallest the script console grows on the failure card.
const CARD_CONSOLE_HEIGHT: f32 = 200.0;
/// Width of the label column in the failure details.
const DETAIL_LABEL_WIDTH: f32 = 96.0;
/// Extra space under centered content so it sits a little above center.
const OPTICAL_LIFT: f32 = 64.0;

/// The caption-only bar shown while there are no response tabs.
const CAPTION: &str = "Response";

pub fn loading<'a>(
    tab: &'a RequestTabState,
    spinner_frame: u32,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let started = tab
        .sent
        .as_ref()
        .map_or_else(std::time::Instant::now, |s| s.started);
    let bar = TabBar::new(t)
        .tab(Tab::caption(t.tr(CAPTION, "响应")))
        .trailing(
            text(format::seconds(started.elapsed().as_millis()))
                .size(TEXT_SM)
                .color(t.text_muted),
        )
        .progress(Some(started));
    let waiting = tab
        .sent
        .as_ref()
        .map(|sent| format!("{} {}", t.tr("Waiting for", "等待"), sent.host));
    if let Some((received, total)) = tab.download_progress {
        let shown = rustman_core::text::human_size(usize::try_from(received).unwrap_or(usize::MAX));
        let detail = match total {
            Some(total) => format!(
                "{} / {}",
                shown,
                rustman_core::text::human_size(usize::try_from(total).unwrap_or(usize::MAX))
            ),
            None => shown,
        };
        let mut progress = column![
            text(format!(
                "{} {}",
                t.tr("Saving response:", "正在保存响应："),
                detail
            ))
            .size(TEXT_MD)
            .color(t.text)
        ]
        .spacing(SPACE_XS)
        .align_x(Alignment::Center);
        if let Some(total) = total.filter(|total| *total > 0) {
            let fraction = (received as f64 / total as f64).clamp(0.0, 1.0) as f32;
            progress = progress.push(
                container(iced::widget::progress_bar(0.0..=1.0, fraction).girth(6.0))
                    .width(Length::Fixed(200.0)),
            );
        }
        return column![
            bar,
            centered(column![loading_indicator(spinner_frame, t), progress].spacing(SPACE_MD))
        ]
        .into();
    }
    let mut message = column![
        loading_indicator(spinner_frame, t),
        text(t.tr("Requesting…", "正在请求…"))
            .size(TEXT_MD)
            .line_height(line(LINE_MD))
            .font(UI_FONT_MEDIUM)
            .color(t.text),
    ]
    .spacing(SPACE_MD)
    .align_x(Alignment::Center);
    if let Some(waiting) = waiting {
        message = message.push(text(waiting).size(TEXT_SM).color(t.text_muted));
    }
    message = message.push(
        row![
            text(t.tr("Press", "按")).size(TEXT_SM).color(t.text_muted),
            kbd(t, KeyCap::Text("Esc"), Surface::Canvas),
            text(t.tr("to cancel", "取消"))
                .size(TEXT_SM)
                .color(t.text_muted),
        ]
        .spacing(SPACE_XS + 2.0)
        .align_y(Alignment::Center),
    );
    column![bar, centered(message)].into()
}

fn loading_indicator<'a>(frame: u32, t: &'a Tokens) -> Element<'a, Message> {
    let dot = |index: usize| -> Element<'a, Message> {
        text("●")
            .size(9)
            .color(loading_dot_color(frame, index, t))
            .into()
    };
    row![dot(0), dot(1), dot(2)]
        .spacing(5)
        .align_y(Alignment::Center)
        .into()
}

fn loading_dot_color(frame: u32, index: usize, t: &Tokens) -> Color {
    if usize::try_from(frame % 4).ok() == Some(index) {
        t.accent
    } else {
        Color {
            a: 0.32,
            ..t.text_subtle
        }
    }
}

pub fn empty(t: &Tokens) -> Element<'_, Message> {
    column![
        TabBar::new(t).tab(Tab::caption(t.tr(CAPTION, "响应"))),
        centered(prompt(
            t,
            t.tr("No response yet", "暂无响应"),
            t.tr("Press", "按"),
            SEND_KEYS,
            t.tr("to send it", "发送请求")
        )),
    ]
    .into()
}

#[cfg(target_os = "macos")]
const SEND_KEYS: &str = "Cmd Enter";
#[cfg(not(target_os = "macos"))]
const SEND_KEYS: &str = "Ctrl Enter";

pub fn failed<'a>(
    tab: &'a RequestTabState,
    failure: &'a Failure,
    status: &'a str,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let bar = TabBar::new(t)
        .tab(Tab::caption(t.tr(CAPTION, "响应")))
        .trailing(
            row![
                status_dot::status_text(status, t.status.error),
                text(failure.elapsed.as_str())
                    .size(TEXT_SM)
                    .color(t.text_muted),
            ]
            .spacing(SPACE_MD)
            .align_y(Alignment::Center),
        );
    column![bar, centered(failure_card(tab, failure, t))].into()
}

fn prompt<'a>(
    t: &'a Tokens,
    title: &'a str,
    before: &'a str,
    keys: &'a str,
    after: &'a str,
) -> Element<'a, Message> {
    column![
        text(title)
            .size(TEXT_MD)
            .line_height(line(LINE_MD))
            .font(UI_FONT_MEDIUM)
            .color(t.text),
        row![
            text(before).size(TEXT_SM).color(t.text_muted),
            kbd(t, KeyCap::Text(keys), Surface::Canvas),
            text(after).size(TEXT_SM).color(t.text_muted),
        ]
        .spacing(SPACE_XS + 2.0)
        .align_y(Alignment::Center),
    ]
    .spacing(SPACE_XS)
    .align_x(Alignment::Center)
    .into()
}

fn centered<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .padding(Padding {
            top: SPACE_2XL,
            right: SPACE_2XL,
            bottom: OPTICAL_LIFT,
            left: SPACE_2XL,
        })
        .center(Length::Fill)
        .into()
}

fn failure_card<'a>(
    tab: &'a RequestTabState,
    failure: &'a Failure,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let details_open = tab.failure_details_open;
    let mut content = column![
        failure_icon(failure.kind, t),
        Space::new().height(SPACE_XL),
        text(failure.title.as_str())
            .size(TEXT_LG)
            .line_height(line(LINE_MD))
            .font(UI_FONT_MEDIUM)
            .color(t.text),
        Space::new().height(SPACE_XS),
        text(failure.hint.as_str())
            .size(TEXT_MD)
            .line_height(line(LINE_MD))
            .color(t.text_muted),
        Space::new().height(SPACE_XL),
        failure_actions(details_open, t),
    ];
    if details_open {
        content = content
            .push(Space::new().height(SPACE_XL))
            .push(failure_details(failure, t));
    }
    if !tab.script_logs.is_empty() {
        content = content
            .push(Space::new().height(SPACE_XL))
            .push(super::console::view(tab, t, CARD_CONSOLE_HEIGHT));
    }
    card::card(t, content).width(CARD_WIDTH).into()
}

fn failure_icon(kind: FailureKind, t: &Tokens) -> Element<'_, Message> {
    let glyph = match kind {
        FailureKind::Refused | FailureKind::Connect => icons::unplug(),
        FailureKind::Dns => icons::wifi_off(),
        FailureKind::Tls => icons::shield_alert(),
        FailureKind::Timeout => icons::hourglass(),
        FailureKind::Script | FailureKind::Other => icons::alert_triangle(),
    };
    container(glyph.color(t.status.error))
        .center(Length::Fixed(CONTROL_LG))
        .style(move |_| container::Style {
            background: Some(Background::Color(t.error_soft)),
            border: Border {
                radius: RADIUS_SM.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

fn failure_actions(details_open: bool, t: &Tokens) -> Element<'_, Message> {
    let chevron = if details_open {
        icons::chevron_up()
    } else {
        icons::chevron_down()
    };
    row![
        button_with_icon(
            t,
            icons::refresh(),
            t.tr("Retry", "重试"),
            Variant::Secondary,
            Size::Large
        )
        .on_press(Message::Request(RequestMsg::Send)),
        button_with_trailing_icon(
            t,
            t.tr("Details", "详情"),
            chevron,
            Variant::Ghost,
            Size::Large
        )
        .on_press(Message::Response(ResponseMsg::FailureDetailsToggled)),
    ]
    .spacing(SPACE_MD)
    .into()
}

fn failure_details<'a>(failure: &'a Failure, t: &'a Tokens) -> Element<'a, Message> {
    let line = |label: &'a str, value: &'a str| {
        row![
            text(label)
                .size(TEXT_SM)
                .line_height(line(LINE_SM))
                .color(t.text_muted)
                .width(DETAIL_LABEL_WIDTH),
            text(value)
                .size(TEXT_SM)
                .line_height(line(LINE_SM))
                .font(MONO)
                .color(t.text)
                .width(Length::Fill),
        ]
        .spacing(SPACE_LG)
    };
    let mut rows = column![line(t.tr("Error", "错误"), failure.detail.as_str())].spacing(SPACE_XS);
    if let Some(request) = &failure.request {
        rows = rows.push(line(t.tr("Request", "请求"), request.as_str()));
    }
    rows = rows.push(line(
        t.tr("Failed after", "失败耗时"),
        failure.elapsed.as_str(),
    ));
    column![hairline(t), rows].spacing(SPACE_LG).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_dots_cycle_and_rest_once_per_round() {
        let t = Tokens::for_theme(0);
        for frame in 0..3 {
            let active = (0..3)
                .filter(|index| loading_dot_color(frame, *index, t) == t.accent)
                .collect::<Vec<_>>();
            assert_eq!(active, [frame as usize]);
        }
        assert!(
            (0..3).all(|index| loading_dot_color(3, index, t) != t.accent),
            "the fourth phase rests before the next sweep"
        );
    }
}

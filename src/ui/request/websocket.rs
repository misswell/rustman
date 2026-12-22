use iced::{
    Alignment, Background, Border, Color, Element, Length,
    widget::{Space, button, column, container, row, text, text_input},
};

use crate::ui::widgets::shortcut_guard::guard_input;
use crate::{
    message::{Message, RequestMsg},
    state::tabs::{RequestTabState, WsDraftKind, WsFilter, WsFrame, WsMessage},
    ui::{
        icons,
        theme::{MONO, Palette, text_caption, text_sm},
        widgets::keyed_list::keyed_list,
    },
};

/// Messages the feed draws, newest last: a widget each, every frame, so
/// the rest of the kept history waits off screen.
const FEED_SHOWN: usize = 200;

/// Widget id of the message draft field.
pub const DRAFT_INPUT_ID: &str = "ws-draft";

pub fn view(tab: &RequestTabState) -> Element<'_, Message> {
    let ws = &tab.ws;

    let status_color = if ws.connected {
        Palette::success()
    } else if ws.connecting || ws.reconnecting {
        Palette::accent()
    } else {
        Palette::text_muted()
    };
    let auto_label = if ws.auto_reconnect {
        Palette::tokens().tr("Auto reconnect on", "自动重连：开")
    } else {
        Palette::tokens().tr("Auto reconnect off", "自动重连：关")
    };
    let status_bar = container(
        row![
            icons::dot(if ws.reconnecting {
                Palette::accent()
            } else {
                status_color
            }),
            text(if ws.reconnecting {
                Palette::tokens().tr("Waiting to reconnect…", "等待重连…")
            } else if ws.connected {
                Palette::tokens().tr("Connected", "已连接")
            } else if ws.connecting {
                Palette::tokens().tr("Connecting…", "正在连接…")
            } else {
                Palette::tokens().tr("Disconnected", "未连接")
            })
            .size(text_caption())
            .color(status_color),
            Space::new().width(Length::Fill),
            caption_button(
                auto_label,
                ws.auto_reconnect,
                Message::Request(RequestMsg::WsAutoReconnectToggled(!ws.auto_reconnect)),
                true,
            ),
            caption_button(
                Palette::tokens().tr("Ping", "Ping"),
                false,
                Message::Request(RequestMsg::WsPing),
                ws.connected,
            ),
            caption_button(
                Palette::tokens().tr("Export", "导出"),
                false,
                Message::Request(RequestMsg::WsExport),
                !ws.messages.is_empty(),
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .padding([4, 12]);

    let filter_bar = row![
        caption_button(
            Palette::tokens().tr("All", "全部"),
            ws.filter == WsFilter::All,
            Message::Request(RequestMsg::WsFilterChanged("all".to_owned())),
            true,
        ),
        caption_button(
            Palette::tokens().tr("Text", "文本"),
            ws.filter == WsFilter::Text,
            Message::Request(RequestMsg::WsFilterChanged("text".to_owned())),
            true,
        ),
        caption_button(
            Palette::tokens().tr("Binary", "二进制"),
            ws.filter == WsFilter::Binary,
            Message::Request(RequestMsg::WsFilterChanged("binary".to_owned())),
            true,
        ),
        caption_button(
            Palette::tokens().tr("Control", "控制"),
            ws.filter == WsFilter::Control,
            Message::Request(RequestMsg::WsFilterChanged("control".to_owned())),
            true,
        ),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .padding([5, 12]);

    let mut feed = column![].spacing(4).padding([8, 10]);
    let filtered_len = ws
        .messages
        .newest_matching(usize::MAX, |message| ws.filter.matches(message))
        .count();
    let hidden = filtered_len.saturating_sub(FEED_SHOWN);
    if hidden > 0 {
        feed = feed.push(
            text(format!(
                "{}{}",
                hidden,
                Palette::tokens().tr(" earlier messages not shown", " 条更早的消息未显示")
            ))
            .size(text_caption())
            .color(Palette::text_subtle()),
        );
    }
    if filtered_len > 0 {
        feed = feed.push(
            keyed_list(
                ws.messages
                    .newest_matching(FEED_SHOWN, |message| ws.filter.matches(message))
                    .map(|(seq, msg)| (seq, message_bubble(msg))),
            )
            .spacing(4),
        );
    } else {
        feed = feed.push(
            container(
                text(if ws.connected {
                    Palette::tokens().tr(
                        "Connected — send a message to start the feed",
                        "已连接，发送消息以开始",
                    )
                } else if ws.connecting {
                    Palette::tokens().tr("Opening the socket…", "正在打开 WebSocket 连接…")
                } else {
                    Palette::tokens().tr(
                        "Not connected. Hit Connect to open the socket.",
                        "尚未连接。点击“连接”以打开连接。",
                    )
                })
                .size(text_sm())
                .color(Palette::text_subtle()),
            )
            .padding([24, 0])
            .center_x(Length::Fill)
            .width(Length::Fill),
        );
    }

    let binary = ws.draft_kind == WsDraftKind::Binary;
    let send_row = row![
        caption_button(
            Palette::tokens().tr("Text", "文本"),
            !binary,
            Message::Request(RequestMsg::WsDraftKindChanged("text".to_owned())),
            true,
        ),
        caption_button(
            Palette::tokens().tr("Binary", "二进制"),
            binary,
            Message::Request(RequestMsg::WsDraftKindChanged("binary".to_owned())),
            true,
        ),
        guard_input(
            text_input(
                if binary {
                    Palette::tokens().tr("Hex bytes, e.g. 00 ff 7f", "十六进制字节，例如 00 ff 7f")
                } else {
                    Palette::tokens().tr("Message to send…", "输入要发送的消息…")
                },
                &ws.draft
            )
            .id(DRAFT_INPUT_ID)
            .on_input(|s| Message::Request(RequestMsg::WsMessageChanged(s)))
            .on_submit(Message::Request(RequestMsg::WsSend))
            .size(crate::ui::theme::scaled_px(12.0))
            .padding([8, 10])
            .width(Length::Fill)
            .style(crate::ui::styles::field_input),
        ),
        button(
            row![
                icons::send()
                    .size(crate::ui::theme::scaled_px(12.0))
                    .color(Color::WHITE),
                text(Palette::tokens().tr("Send", "发送"))
                    .size(text_sm())
                    .color(Color::WHITE),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .on_press_maybe(ws.connected.then_some(Message::Request(RequestMsg::WsSend)))
        .style(send_style)
        .padding([8, 14]),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .padding([8, 10]);

    column![
        status_bar,
        filter_bar,
        crate::ui::components::scroll::vertical(crate::ui::theme::Palette::tokens(), feed)
            .height(Length::Fill),
        container(send_row).style(|_| container::Style {
            background: Some(Background::Color(Palette::background())),
            border: Border {
                color: Palette::border_subtle(),
                width: 1.0,
                radius: 0.0.into()
            },
            ..Default::default()
        }),
    ]
    .spacing(0)
    .into()
}

fn caption_button<'a>(
    label: &'a str,
    selected: bool,
    message: Message,
    enabled: bool,
) -> Element<'a, Message> {
    button(text(label).size(text_caption()))
        .on_press_maybe(enabled.then_some(message))
        .padding([4, 8])
        .style(move |theme, status| {
            if selected {
                selected_caption_style(theme, status)
            } else {
                caption_style(theme, status)
            }
        })
        .into()
}

fn caption_style(_theme: &iced::Theme, status: button::Status) -> button::Style {
    button::Style {
        background: Some(Background::Color(if status == button::Status::Hovered {
            Palette::surface_high()
        } else {
            Palette::surface()
        })),
        text_color: Palette::text_muted(),
        border: Border {
            color: Palette::border_subtle(),
            width: 1.0,
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}

fn selected_caption_style(_theme: &iced::Theme, _status: button::Status) -> button::Style {
    button::Style {
        background: Some(Background::Color(Palette::accent_soft())),
        text_color: Palette::accent(),
        border: Border {
            color: Color {
                a: 0.5,
                ..Palette::accent()
            },
            width: 1.0,
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}

/// Chat-style bubble: outgoing on the right in accent, incoming on the left.
fn message_bubble(msg: &WsMessage) -> Element<'_, Message> {
    let (bg, border_color, label, label_color) = match msg.frame {
        WsFrame::Sent | WsFrame::BinarySent => (
            Palette::accent_soft(),
            Color {
                a: 0.3,
                ..Palette::accent()
            },
            if msg.frame == WsFrame::BinarySent {
                Palette::tokens().tr("→ binary", "→ 二进制")
            } else {
                Palette::tokens().tr("→ sent", "→ 已发送")
            },
            Palette::accent(),
        ),
        WsFrame::Received => (
            Palette::surface_high(),
            Palette::border_subtle(),
            Palette::tokens().tr("← recv", "← 已接收"),
            Palette::success(),
        ),
        WsFrame::Binary => (
            Palette::surface_high(),
            Palette::border_subtle(),
            Palette::tokens().tr("← binary", "← 二进制"),
            Palette::text_muted(),
        ),
        WsFrame::Ping => (
            Palette::surface_high(),
            Palette::border_subtle(),
            Palette::tokens().tr("← ping", "← Ping"),
            Palette::text_muted(),
        ),
        WsFrame::PingSent => (
            Palette::accent_soft(),
            Color {
                a: 0.3,
                ..Palette::accent()
            },
            Palette::tokens().tr("→ ping", "→ Ping"),
            Palette::accent(),
        ),
        WsFrame::Pong => (
            Palette::surface_high(),
            Palette::border_subtle(),
            Palette::tokens().tr("← pong", "← Pong"),
            Palette::text_muted(),
        ),
        WsFrame::System => (
            Palette::background(),
            Palette::border_subtle(),
            Palette::tokens().tr("status", "状态"),
            Palette::text_muted(),
        ),
    };

    let bubble = container(
        column![
            text(label)
                .size(crate::ui::theme::text_caption())
                .color(label_color),
            text(msg.text.as_str())
                .size(crate::ui::theme::scaled_px(12.0))
                .color(
                    if matches!(
                        msg.frame,
                        WsFrame::Binary
                            | WsFrame::BinarySent
                            | WsFrame::Ping
                            | WsFrame::PingSent
                            | WsFrame::Pong
                            | WsFrame::System
                    ) {
                        Palette::text_muted()
                    } else {
                        Palette::text()
                    }
                )
                .font(MONO),
        ]
        .spacing(2),
    )
    .padding([6, 10])
    .style(move |_| container::Style {
        background: Some(Background::Color(bg)),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    })
    .max_width(560);

    let aligned: Element<Message> = if matches!(
        msg.frame,
        WsFrame::Sent | WsFrame::BinarySent | WsFrame::PingSent
    ) {
        row![Space::new().width(Length::Fill), bubble].into()
    } else {
        row![bubble, Space::new().width(Length::Fill)].into()
    };
    container(aligned).width(Length::Fill).into()
}

fn send_style(_t: &iced::Theme, s: iced::widget::button::Status) -> iced::widget::button::Style {
    let accent = Palette::accent();
    iced::widget::button::Style {
        background: Some(Background::Color(match s {
            iced::widget::button::Status::Hovered => Palette::accent_hover(),
            _ => accent,
        })),
        text_color: Color::WHITE,
        border: Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        shadow: iced::Shadow {
            color: Color { a: 0.3, ..accent },
            offset: iced::Vector::new(0.0, 2.0),
            blur_radius: 8.0,
        },
        ..Default::default()
    }
}

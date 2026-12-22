use iced::widget::{Space, button, column, container, row, text};
use iced::{Alignment, Element, Length};

use crate::message::{Message, RequestMsg, ResponseMsg};
use crate::state::sse::{MAX_RAW_BYTES, Status, View};
use crate::state::tabs::RequestTabState;
use crate::ui::theme::{MONO, SPACE_MD, SPACE_XS, Tokens, text_caption, text_sm};

const DISPLAY_EVENTS: usize = 200;
const DISPLAY_RAW_BYTES: usize = 256 * 1024;
const DISPLAY_DATA_BYTES: usize = 64 * 1024;

/// Scrollable id of the live event list, so new events can follow the tail.
pub const SSE_SCROLL_ID: &str = "sse-events";

pub fn view<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let status = match &tab.sse.status {
        Status::Connecting => t.tr("Connecting", "正在连接"),
        Status::Connected { .. } => t.tr("Connected", "已连接"),
        Status::Receiving { .. } => t.tr("Receiving", "接收中"),
        Status::Truncated { .. } => t.tr("Connected · cache truncated", "已连接 · 缓存已截断"),
        Status::Completed {
            truncated: true, ..
        } => t.tr("Completed · truncated", "已完成 · 已截断"),
        Status::Completed { .. } => t.tr("Completed", "已完成"),
        Status::Cancelled => t.tr("Cancelled", "已取消"),
        Status::Failed(_) => t.tr("Failed", "失败"),
        Status::Unsupported { .. } | Status::Inactive => t.tr("Not an event stream", "不是事件流"),
    };
    let detail = match &tab.sse.status {
        Status::Connected {
            status,
            content_type,
        } => format!("HTTP {status} · {content_type}"),
        Status::Receiving {
            status,
            content_type,
            events,
        }
        | Status::Truncated {
            status,
            content_type,
            events,
        } => format!("HTTP {status} · {content_type} · {events} cached events"),
        Status::Completed { events, truncated } => format!(
            "{} events{}",
            events,
            if *truncated {
                " · older events evicted"
            } else {
                ""
            }
        ),
        Status::Failed(error) => error.clone(),
        _ => format!("{} events", tab.sse.events().count()),
    };
    let headers_label = match tab.sse.headers().len() {
        0 => t.tr("Headers", "响应头").to_owned(),
        count => format!("{} ({count})", t.tr("Headers", "响应头")),
    };
    let copy_label = match tab.sse_view {
        View::Events => t.tr("Copy events", "复制事件"),
        View::Raw => t.tr("Copy raw", "复制原文"),
        View::Headers => t.tr("Copy headers", "复制响应头"),
    };
    let copy_enabled = match tab.sse_view {
        View::Headers => !tab.sse.headers().is_empty(),
        View::Events | View::Raw => tab.sse.has_events(),
    };
    let mut controls = row![
        button(text(t.tr("Events", "事件")).size(text_caption()))
            .style(crate::ui::styles::ghost_button)
            .on_press(Message::Response(ResponseMsg::SseView(View::Events))),
        button(text(t.tr("Raw", "原文")).size(text_caption()))
            .style(crate::ui::styles::ghost_button)
            .on_press(Message::Response(ResponseMsg::SseView(View::Raw))),
        button(text(headers_label).size(text_caption()))
            .style(crate::ui::styles::ghost_button)
            .on_press(Message::Response(ResponseMsg::SseView(View::Headers))),
        button(text(copy_label).size(text_caption()))
            .style(crate::ui::styles::ghost_button)
            .on_press_maybe(copy_enabled.then_some(Message::Response(ResponseMsg::CopySse)),),
    ]
    .spacing(SPACE_XS)
    .align_y(Alignment::Center);
    if tab.is_loading {
        controls = controls.push(
            button(text(t.tr("Disconnect", "断开")).size(text_caption()))
                .on_press(Message::Request(RequestMsg::Abort)),
        );
    }
    let content = match tab.sse_view {
        View::Events => event_view(tab, t),
        View::Raw => raw_view(tab, t),
        View::Headers => crate::ui::response::headers::table(tab.sse.headers()),
    };
    column![
        container(
            row![
                text(status).size(text_sm()),
                text(detail).size(text_caption()).color(t.text_muted),
                Space::new().width(Length::Fill),
                controls,
            ]
            .spacing(SPACE_MD)
            .align_y(Alignment::Center),
        )
        .padding([6, 12])
        .width(Length::Fill),
        crate::ui::components::scroll::vertical(t, content).id(SSE_SCROLL_ID),
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn event_view<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let total = tab.sse.events().count();
    let shown = total.min(DISPLAY_EVENTS);
    let mut events = column![].spacing(SPACE_MD);
    if total > shown {
        events = events.push(text(format!(
            "Showing the latest {shown} of {total} cached events. Use Raw or copy the raw stream.",
        )).size(text_caption()).color(t.text_muted));
    }
    let events_to_show: Vec<_> = tab.sse.events().rev().take(shown).collect();
    for (offset, event) in events_to_show.into_iter().rev().enumerate() {
        let index = total
            .saturating_sub(shown)
            .saturating_add(offset)
            .saturating_add(1);
        let received = chrono::DateTime::from_timestamp_millis(
            i64::try_from(event.received_at_ms).unwrap_or(i64::MAX),
        )
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%H:%M:%S.%3f")
                .to_string()
        })
        .unwrap_or_default();
        let id_element: Element<'_, Message> = match &event.id {
            Some(id) => text(format!("id {id}"))
                .size(text_caption())
                .color(t.text_muted)
                .into(),
            None => Space::new().width(0).into(),
        };
        let mut fields = column![
            row![
                text(format!("#{index}")).size(text_caption()),
                text(received).size(text_caption()).color(t.text_muted),
                text(event.event.as_deref().unwrap_or("message").to_owned()).size(text_sm()),
                Space::new().width(Length::Fill),
                id_element,
            ]
            .spacing(SPACE_XS)
            .align_y(Alignment::Center),
        ]
        .spacing(4);
        for comment in event.comments.iter().take(16) {
            fields = fields.push(
                text(format!(": {comment}"))
                    .size(text_caption())
                    .color(t.text_subtle),
            );
        }
        let data = rustman_core::text::head_capped(&event.data, DISPLAY_DATA_BYTES);
        fields = fields.push(
            text(if data.is_empty() {
                "(empty data)".to_owned()
            } else {
                data.to_owned()
            })
            .font(MONO)
            .size(text_caption()),
        );
        if event.truncated || data.len() != event.data.len() {
            fields = fields.push(
                text(t.tr(
                    "Event data is truncated by the display limit.",
                    "事件数据已按显示上限截断。",
                ))
                .size(text_caption())
                .color(t.text_muted),
            );
        }
        if let Some(retry) = event.retry {
            fields = fields.push(
                text(format!("retry {retry} ms"))
                    .size(text_caption())
                    .color(t.text_muted),
            );
        }
        events = events.push(container(fields).padding([5, 8]).width(Length::Fill));
    }
    container(events)
        .padding([SPACE_XS, 12.0])
        .width(Length::Fill)
        .into()
}

fn raw_view<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let raw = tab.sse.raw();
    let shown = rustman_core::text::head_capped(&raw, DISPLAY_RAW_BYTES).to_owned();
    let note = if raw.len() > shown.len() {
        format!(
            "Raw stream is {:.1} MB in the {} MB bounded cache; showing the first {} KB.",
            raw.len() as f64 / 1_000_000.0,
            MAX_RAW_BYTES / (1024 * 1024),
            DISPLAY_RAW_BYTES / 1024
        )
    } else {
        "Complete raw stream from the bounded cache.".to_owned()
    };
    container(
        column![
            text(note).size(text_caption()).color(t.text_muted),
            text(shown).font(MONO).size(text_caption()),
        ]
        .spacing(SPACE_XS),
    )
    .padding([SPACE_XS, 12.0])
    .width(Length::Fill)
    .into()
}

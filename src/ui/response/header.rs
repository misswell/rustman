//! The response header at the end of the response tab bar: colored status,
//! muted timing and size, then the body actions.

use iced::widget::{Text, row, text};
use iced::{Alignment, Element};

use crate::domain::response::HttpResponse;
use crate::message::{Message, ResponseMsg, ResponseTab};
use crate::state::response_view::ResponseView;
use crate::state::tabs::RequestTabState;
use crate::ui::components::icon_button::IconSize;
use crate::ui::components::tooltip::shortcut;
use crate::ui::components::{icon_button, status_dot, tooltip, vsep};
use crate::ui::icons;
use crate::ui::theme::{INLINE_SEPARATOR, SPACE_MD, Tokens, text_sm};
use crate::ui::tree_label::Face;

/// The gap between the header's muted items: one space of its text, so
/// "2 ms · 1.4 KB" reads as the one line it was before it was split up for
/// the tooltips.
fn gap() -> f32 {
    Face::Regular.advance(' ', text_sm())
}
const DOT: &str = "·";

/// `None` until there is a response to describe.
pub fn trailing<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Option<Element<'a, Message>> {
    let resp = tab.response.as_ref().filter(|r| r.error.is_none())?;
    let view = tab.response_view.as_ref()?;
    let color = t.status_color(resp.status);
    let fill = crate::ui::theme::mix(t.canvas, color, 0.10);
    let label = crate::ui::theme::readable(color, fill, 4.5);
    let badge = iced::widget::container(status_dot::status_text(view.status.as_str(), label))
        .padding([2.0, 6.0])
        .style(move |_| iced::widget::container::Style {
            background: Some(iced::Background::Color(fill)),
            border: iced::Border {
                radius: crate::ui::theme::RADIUS_XS.into(),
                ..Default::default()
            },
            ..Default::default()
        });
    Some(
        row![
            badge,
            meta(view, t),
            vsep(t, INLINE_SEPARATOR),
            actions(tab, resp, t),
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center)
        .into(),
    )
}

/// "2 ms · 1.4 KB · ↪ 2 redirects", muted. Only the size and the redirects
/// have more to say on hover.
fn meta<'a>(view: &'a ResponseView, t: &'a Tokens) -> Element<'a, Message> {
    fn muted<'a>(s: &'a str, t: &Tokens) -> Text<'a> {
        text(s).size(text_sm()).color(t.text_muted)
    }
    let with_tip = |item: Text<'a>, tip: Option<&'a str>| -> Element<'a, Message> {
        match tip {
            Some(tip) => tooltip(t, item, tip, None),
            None => item.into(),
        }
    };
    let mut line = row![muted(&view.elapsed, t)]
        .spacing(gap())
        .align_y(Alignment::Center);
    if let Some(size) = &view.size {
        line = line
            .push(muted(DOT, t))
            .push(with_tip(muted(size, t), view.size_tip.as_deref()));
    }
    if let Some(redirects) = &view.redirects {
        line = line
            .push(muted(DOT, t))
            .push(with_tip(muted(&redirects.label, t), Some(&redirects.hops)));
    }
    line.into()
}

fn actions<'a>(
    tab: &'a RequestTabState,
    resp: &'a HttpResponse,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let action = |icon, msg: Option<ResponseMsg>, label: &'a str, keys: Option<String>| {
        tooltip(
            t,
            icon_button(t, icon, IconSize::Small).on_press_maybe(msg.map(Message::Response)),
            label,
            keys,
        )
    };
    let savable = !resp.body_stored || resp.binary_data.is_some();
    let on_body = tab.active_response_tab == ResponseTab::Body;
    // Copy follows the visible tab: Body copies the response body, the
    // read-only pages copy their whole report.
    let (copy_msg, copy_label) = if on_body {
        (
            (!resp.is_binary).then_some(ResponseMsg::CopyBody),
            if tab.inspector.json.has_secrets || tab.inspector.json.has_long_text {
                t.tr(
                    "Copy original body, including sensitive values",
                    "复制原始正文，包含敏感值",
                )
            } else {
                t.tr("Copy body", "复制响应正文")
            },
        )
    } else {
        (Some(ResponseMsg::CopyPage), t.tr("Copy page", "复制当前页"))
    };
    row![
        action(
            icons::search(),
            Some(ResponseMsg::SearchOpen),
            t.tr("Search", "搜索"),
            Some(shortcut("F"))
        ),
        action(
            icons::import(),
            savable.then_some(ResponseMsg::SaveBody),
            if tab.inspector.json.has_secrets {
                t.tr(
                    "Save original, including sensitive values",
                    "保存原文，包含敏感值",
                )
            } else {
                t.tr("Save to file", "保存到文件")
            },
            None
        ),
        action(icons::copy(), copy_msg, copy_label, None),
        action(
            if tab.inspector.maximized {
                icons::restore()
            } else {
                icons::maximize()
            },
            Some(ResponseMsg::Inspect(
                crate::state::response_view::inspect::Action::ToggleMaximize
            )),
            if tab.inspector.maximized {
                t.tr("Restore split view", "恢复分栏")
            } else {
                t.tr("Maximize response", "最大化响应")
            },
            None
        ),
    ]
    .spacing(SPACE_MD)
    .into()
}

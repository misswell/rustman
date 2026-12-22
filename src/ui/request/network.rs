use iced::widget::{checkbox, column, container, text, text_input};
use iced::{Element, Length, Padding};

use crate::message::{Message, RequestMsg};
use crate::state::tabs::RequestTabState;
use crate::ui::theme::{SPACE_2XL, SPACE_MD, SPACE_XS, Tokens, text_caption, text_sm};
use crate::ui::widgets::shortcut_guard::guard_input;

pub fn view<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> Element<'a, Message> {
    let timeout = guard_input(
        text_input(t.tr("Default timeout", "默认超时"), &tab.timeout_input)
            .padding([7, 9])
            .width(Length::Fixed(180.0))
            .style(crate::ui::styles::field_input)
            .on_input(|value| Message::Request(RequestMsg::TimeoutEdited(value))),
    );
    let timeout_note = if tab.timeout_valid {
        t.tr(
            "Milliseconds for this request only. Empty uses the app setting.",
            "仅用于此请求的毫秒数。留空时使用应用设置。",
        )
    } else {
        t.tr(
            "Enter a whole number of milliseconds.",
            "请输入整数毫秒数。",
        )
    };
    let follow = checkbox(tab.follow_redirects)
        .label(t.tr("Follow redirects", "跟随重定向"))
        .on_toggle(|value| Message::Request(RequestMsg::FollowRedirectsToggled(value)));
    column![
        text(t.tr("Request network", "请求网络")).size(crate::ui::theme::scaled_px(16.0)),
        container(
            column![
                text(t.tr("Timeout", "超时")).size(text_sm()),
                timeout,
                text(timeout_note)
                    .size(text_caption())
                    .color(if tab.timeout_valid {
                        t.text_muted
                    } else {
                        t.on_raised.status.error
                    }),
            ]
            .spacing(SPACE_XS),
        ),
        container(
            column![
                follow,
                text(t.tr(
                    "When off, a 3xx response is shown without replaying the request.",
                    "关闭后，3xx 响应会直接显示，不会重放请求。",
                ))
                .size(text_caption())
                .color(t.text_muted),
            ]
            .spacing(SPACE_XS),
        ),
        container(
            text(t.tr(
                "Proxy, TLS trust and client certificates come from app settings. Cookies are shared across requests in this workspace.",
                "代理、TLS 信任和客户端证书来自应用设置。Cookie 在当前工作区内跨请求共享。",
            ))
            .size(text_caption())
            .color(t.text_subtle),
        ),
    ]
    .spacing(SPACE_2XL)
    .padding(Padding::from([SPACE_MD, SPACE_MD]))
    .width(Length::Fill)
    .into()
}

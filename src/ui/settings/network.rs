use iced::widget::{button, column, container, row, text};
use iced::{Alignment, Background, Border, Element, Padding};

use crate::app::AppState;
use crate::message::{Message, SettingsMsg, TlsOption};
use crate::services::http::TlsPin;
use crate::ui::components::tooltip::tooltip;
use crate::ui::icons;
use crate::ui::theme::{CONTROL_SM, RADIUS_XS, SPACE_MD, SPACE_XL, SPACE_XS, TEXT_CAPTION, TEXT_SM, Tokens};

use super::{Page, rows, setting_row, switch};

pub fn view<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let tls = state.tls_options;
    let toggle = |label, hint, on, option| {
        setting_row(t, label, hint, switch(t, on, Message::Settings(SettingsMsg::TlsOptionToggled(option))))
    };
    column![
        rows(
            t,
            vec![
                toggle(
                    t.tr("Send HTTP/1.1 only", "仅使用 HTTP/1.1"),
                    t.tr("Try this first. Some servers close the connection when offered HTTP/2 instead of declining it.", "可先尝试此选项。有些服务器收到 HTTP/2 请求时会直接关闭连接。"),
                    tls.http1_only,
                    TlsOption::Http1Only,
                ),
                toggle(
                    t.tr("Ignore certificate errors", "忽略证书错误"),
                    t.tr("Accept self-signed, internal-CA and mismatched certificates on every request, like curl -k, until you turn this off. The status bar warns while it's on.", "在关闭此选项前，所有请求都会接受自签名、内部 CA 和不匹配的证书，类似 curl -k。启用时状态栏会显示警告。"),
                    tls.accept_invalid_certs,
                    TlsOption::AcceptInvalidCerts,
                ),
                toggle(t.tr("Force TLS 1.2", "强制使用 TLS 1.2"), t.tr("Pin the handshake to TLS 1.2, for servers that fail on 1.3.", "将握手固定为 TLS 1.2，适用于不支持 1.3 的服务器。"), tls.pin == TlsPin::Tls12, TlsOption::ForceTls12),
                toggle(t.tr("Force TLS 1.3", "强制使用 TLS 1.3"), t.tr("Pin the handshake to TLS 1.3.", "将握手固定为 TLS 1.3。"), tls.pin == TlsPin::Tls13, TlsOption::ForceTls13),
            ],
        ),
        text(t.tr("Changes apply to the next request; open connections are dropped.", "更改从下次请求开始生效；已有连接会断开。")).size(TEXT_SM).color(t.on_raised.text_muted),
    ]
    .spacing(SPACE_XL)
    .into()
}

/// The status-bar warning while certificate checks are off. It holds for
/// every request and survives restarts, so it stays in sight until turned
/// off; a click opens this page.
pub fn tls_chip<'a>(state: &AppState, t: &'a Tokens) -> Option<Element<'a, Message>> {
    if !state.tls_options.accept_invalid_certs {
        return None;
    }
    let content = row![
        icons::shield_alert().size(TEXT_SM).color(t.status.error),
        text(t.tr("TLS checks off", "TLS 检查已关闭")).size(TEXT_CAPTION).color(t.text),
    ]
    .spacing(SPACE_XS + 2.0)
    .align_y(Alignment::Center);
    let pill = button(content)
        .height(CONTROL_SM - SPACE_XS)
        .padding(Padding::from([0.0, SPACE_MD]))
        .on_press(Message::Settings(SettingsMsg::PageSelected(Page::Network)))
        .style(move |_, _| button::Style {
            background: Some(Background::Color(t.error_soft)),
            text_color: t.text,
            border: Border {
                radius: RADIUS_XS.into(),
                ..Border::default()
            },
            ..Default::default()
        });
    let tip = t.tr("Certificates aren't checked on any request. Click to change it in Network & TLS.", "所有请求均不检查证书。点击前往网络与 TLS 设置。");
    Some(container(tooltip(t, pill, tip, None)).padding(Padding { left: SPACE_XS, ..Padding::ZERO }).into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_tls_chip_shows_only_while_certificate_checks_are_off() {
        let dir = crate::test_support::TempDir::new("tls-chip");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let t = state.tokens();
        assert!(super::tls_chip(&state, t).is_none());
        state.tls_options.accept_invalid_certs = true;
        assert!(super::tls_chip(&state, t).is_some());
    }
}

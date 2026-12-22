use iced::widget::{button, column, container, row, text, text_input};
use iced::{Alignment, Background, Border, Element, Length, Padding};

use crate::app::AppState;
use crate::message::{ClientCertificateField, LocalSettingInput, Message, SettingsMsg, TlsOption};
use crate::services::http::TlsPin;
use crate::ui::components::tooltip::tooltip;
use crate::ui::components::{Surface, field};
use crate::ui::icons;
use crate::ui::theme::{
    CONTROL_SM, RADIUS_XS, SPACE_MD, SPACE_XL, SPACE_XS, Tokens, text_caption, text_sm,
};
use crate::ui::widgets::shortcut_guard::guard_input;

use super::{Page, rows, section, setting_row, switch};

pub fn view<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let tls = state.tls_options;
    let toggle = |label, hint, on, option| {
        setting_row(
            t,
            label,
            hint,
            switch(
                t,
                on,
                Message::Settings(SettingsMsg::TlsOptionToggled(option)),
            ),
        )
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
                    t.tr("Accept self-signed, internal-CA and mismatched certificates on ordinary requests, like curl -k. Client certificate connections always verify the server.", "普通请求会接受自签名、内部 CA 和不匹配的证书，类似 curl -k。使用客户端证书的连接始终验证服务器。"),
                    tls.accept_invalid_certs,
                    TlsOption::AcceptInvalidCerts,
                ),
                toggle(t.tr("Force TLS 1.2", "强制使用 TLS 1.2"), t.tr("Pin the handshake to TLS 1.2, for servers that fail on 1.3.", "将握手固定为 TLS 1.2，适用于不支持 1.3 的服务器。"), tls.pin == TlsPin::Tls12, TlsOption::ForceTls12),
                toggle(t.tr("Force TLS 1.3", "强制使用 TLS 1.3"), t.tr("Pin the handshake to TLS 1.3.", "将握手固定为 TLS 1.3。"), tls.pin == TlsPin::Tls13, TlsOption::ForceTls13),
            ],
        ),
        text(t.tr("TLS options apply to the next request.", "TLS 选项从下次请求开始生效。")).size(text_sm()).color(t.on_raised.text_muted),
        client_certificates(state, t),
    ]
    .spacing(SPACE_XL)
    .into()
}

fn client_certificates<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    use ClientCertificateField::{Certificate, Origin, PrivateKey, RootCa};

    let draft = &state.client_certificate_draft;
    let input = |placeholder: &'static str, value: &str, kind, editable: bool| {
        let input = text_input(placeholder, value)
            .size(text_sm())
            .padding([SPACE_XS + 1.0, SPACE_MD])
            .style(move |_, status| field::field_on(t, status, Surface::Raised));
        guard_input(if editable {
            input.on_input(move |value| {
                Message::Settings(SettingsMsg::ClientCertificateInput(
                    kind,
                    LocalSettingInput(value),
                ))
            })
        } else {
            input
        })
    };
    let mut content = column![].spacing(SPACE_MD);
    for (index, item) in state.client_certificates.iter().enumerate() {
        content = content.push(
            row![
                text(item.origin()).size(text_sm()).width(Length::Fill),
                button(text(t.tr("Edit", "编辑")).size(text_sm()))
                    .on_press(Message::Settings(SettingsMsg::ClientCertificateEdit(index)))
                    .style(button::secondary),
                button(text(t.tr("Remove", "移除")).size(text_sm()))
                    .on_press(Message::Settings(SettingsMsg::ClientCertificateRemove(
                        index
                    )))
                    .style(button::secondary),
            ]
            .spacing(SPACE_XS)
            .align_y(Alignment::Center),
        );
    }
    let mut controls = row![
        button(text(t.tr("Save certificate", "保存证书")).size(text_sm()))
            .on_press(Message::Settings(SettingsMsg::ClientCertificateSave)),
    ]
    .spacing(SPACE_XS);
    if draft.editing {
        controls = controls.push(
            button(text(t.tr("Cancel", "取消")).size(text_sm()))
                .on_press(Message::Settings(SettingsMsg::ClientCertificateCancel))
                .style(button::secondary),
        );
    }
    content = content
        .push(input(
            "https://api.example.com:8443",
            &draft.origin,
            Origin,
            !draft.editing,
        ))
        .push(input(
            t.tr("Client certificate PEM path", "客户端证书 PEM 路径"),
            &draft.certificate,
            Certificate,
            true,
        ))
        .push(input(
            t.tr("Private key PEM path", "私钥 PEM 路径"),
            &draft.private_key,
            PrivateKey,
            true,
        ))
        .push(input(
            t.tr(
                "Custom root CA PEM path (optional)",
                "自定义根 CA PEM 路径（可选）",
            ),
            &draft.root_ca,
            RootCa,
            true,
        ))
        .push(controls);
    if let Some(error) = draft.error {
        content = content.push(text(error).size(text_sm()).color(t.status.error));
    }
    section(
        t,
        t.tr("Client certificates (mTLS)", "客户端证书（mTLS）"),
        t.tr(
            "Use absolute PEM file paths. Each certificate applies to one HTTPS host and port.",
            "请使用 PEM 文件的绝对路径。每份证书仅用于一个 HTTPS 主机和端口。",
        ),
        content,
    )
}

/// The status-bar warning while certificate checks are off. It holds for
/// ordinary requests and survives restarts, so it stays in sight until turned
/// off; a click opens this page.
pub fn tls_chip<'a>(state: &AppState, t: &'a Tokens) -> Option<Element<'a, Message>> {
    if !state.tls_options.accept_invalid_certs {
        return None;
    }
    let content = row![
        icons::shield_alert().size(text_sm()).color(t.status.error),
        text(t.tr("TLS checks off", "TLS 检查已关闭"))
            .size(text_caption())
            .color(t.text),
    ]
    .spacing(SPACE_XS + 2.0)
    .align_y(Alignment::Center);
    let pill = button(container(content).center_y(Length::Fill))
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
    let tip = t.tr(
        "Ordinary requests skip certificate checks. Click to open Network & TLS.",
        "普通请求跳过证书检查。点击前往网络与 TLS 设置。",
    );
    Some(
        container(tooltip(t, pill, tip, None))
            .padding(Padding {
                left: SPACE_XS,
                ..Padding::ZERO
            })
            .into(),
    )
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

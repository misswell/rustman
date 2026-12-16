use iced::{
    Element, Length,
    widget::{Space, button, column, container, row, text, text_input},
};

use crate::ui::widgets::shortcut_guard::guard_input;
use crate::{
    message::{Message, ResponseMsg},
    state::{
        cookies::{CookieEditor, CookieMsg},
        tabs::RequestTabState,
    },
    ui::theme::{MONO, SPACE_MD, SPACE_XS, TEXT_CAPTION, TEXT_SM, Tokens},
};

pub fn view<'a>(
    tab: &'a RequestTabState,
    cookies: &'a [rustman_http::CookieRecord],
    editor: Option<&'a CookieEditor>,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let mut content = column![].spacing(SPACE_MD);
    content = content.push(
        row![
            text(t.tr("Cookie Jar", "Cookie 管理")).size(TEXT_SM),
            Space::new().width(Length::Fill),
            button(text(t.tr("Add", "添加")).size(TEXT_CAPTION))
                .style(crate::ui::styles::ghost_button)
                .on_press(Message::Response(ResponseMsg::Cookies(CookieMsg::Open(
                    None
                ),))),
            button(text(t.tr("Clear", "清空")).size(TEXT_CAPTION))
                .style(crate::ui::styles::ghost_button)
                .on_press(Message::Response(ResponseMsg::Cookies(CookieMsg::Clear))),
        ]
        .spacing(SPACE_XS)
        .align_y(iced::Alignment::Center),
    );

    if let Some(editor) = editor {
        content = content.push(editor_panel(editor, t));
    }

    if cookies.is_empty() {
        content = content.push(
            text(t.tr(
                "No cookies are stored. Cookies set by responses appear here.",
                "暂无 Cookie。响应设置的 Cookie 会显示在这里。",
            ))
            .size(TEXT_CAPTION)
            .color(t.text_muted),
        );
    }
    for cookie in cookies {
        let edit = CookieMsg::Open(Some(cookie.clone()));
        let delete = CookieMsg::Delete {
            domain: cookie.domain.clone(),
            path: cookie.path.clone(),
            name: cookie.name.clone(),
        };
        content = content.push(
            container(
                column![
                    row![
                        text(&cookie.name)
                            .size(TEXT_SM)
                            .font(MONO)
                            .color(t.accent_text),
                        Space::new().width(Length::Fill),
                        button(text(t.tr("Edit", "编辑")).size(TEXT_CAPTION))
                            .style(crate::ui::styles::ghost_button)
                            .on_press(Message::Response(ResponseMsg::Cookies(edit))),
                        button(text(t.tr("Delete", "删除")).size(TEXT_CAPTION))
                            .style(crate::ui::styles::ghost_button)
                            .on_press(Message::Response(ResponseMsg::Cookies(delete))),
                    ]
                    .spacing(SPACE_XS)
                    .align_y(iced::Alignment::Center),
                    text(&cookie.value)
                        .size(TEXT_CAPTION)
                        .font(MONO)
                        .color(t.text),
                    text(format!(
                        "{}{}  ·  {}{}{}",
                        cookie.domain,
                        cookie.path,
                        if cookie.secure { " Secure" } else { "" },
                        if cookie.http_only { " HttpOnly" } else { "" },
                        match &cookie.expires {
                            Some(expires) if cookie.session => format!("  ·  expires {expires}"),
                            Some(expires) => format!("  ·  expires {expires}"),
                            None => "  ·  session".to_owned(),
                        },
                    ))
                    .size(TEXT_CAPTION)
                    .color(t.text_muted),
                ]
                .spacing(4),
            )
            .padding([8, 12])
            .width(Length::Fill),
        );
    }

    if let Some(response) = &tab.response {
        let set_cookies = set_cookies(&response.headers);
        if !set_cookies.is_empty() {
            content = content.push(
                column![
                    text(t.tr("Set by this response", "本响应设置")).size(TEXT_SM),
                    text(
                        set_cookies
                            .iter()
                            .map(|(name, value)| format!("{name}={value}"))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    )
                    .size(TEXT_CAPTION)
                    .font(MONO)
                    .color(t.text_muted),
                ]
                .spacing(SPACE_XS),
            );
        }
    }

    crate::ui::components::scroll::vertical(t, content)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn editor_panel<'a>(editor: &'a CookieEditor, t: &'a Tokens) -> Element<'a, Message> {
    let mut panel = column![
        text(t.tr("Set-Cookie value", "Set-Cookie 内容")).size(TEXT_CAPTION),
        guard_input(
            text_input("session=abc; Path=/; Secure; HttpOnly", &editor.set_cookie,)
                .font(MONO)
                .size(TEXT_CAPTION)
                .on_input(|value| Message::Response(ResponseMsg::Cookies(
                    CookieMsg::SetCookieChanged(value),
                ))),
        ),
        text(t.tr("Cookie origin URL", "Cookie 来源 URL")).size(TEXT_CAPTION),
        guard_input(
            text_input("https://api.example.test/", &editor.origin)
                .font(MONO)
                .size(TEXT_CAPTION)
                .on_input(|value| Message::Response(ResponseMsg::Cookies(
                    CookieMsg::OriginChanged(value),
                ))),
        ),
    ]
    .spacing(SPACE_XS);
    if let Some(error) = &editor.error {
        panel = panel.push(text(error).size(TEXT_CAPTION).color(t.status.error));
    }
    panel = panel.push(
        row![
            Space::new().width(Length::Fill),
            button(text(t.tr("Cancel", "取消")).size(TEXT_CAPTION))
                .style(crate::ui::styles::ghost_button)
                .on_press(Message::Response(ResponseMsg::Cookies(CookieMsg::Close))),
            button(text(t.tr("Save cookie", "保存 Cookie")).size(TEXT_CAPTION))
                .style(crate::ui::styles::ghost_button)
                .on_press(Message::Response(ResponseMsg::Cookies(CookieMsg::Save))),
        ]
        .spacing(SPACE_XS)
        .align_y(iced::Alignment::Center),
    );
    container(panel).padding([8, 12]).width(Length::Fill).into()
}

/// Name and value of every cookie a response sets. Repeated `Set-Cookie`
/// headers arrive joined by newlines in one header entry.
fn set_cookies(headers: &std::collections::HashMap<String, String>) -> Vec<(&str, &str)> {
    headers
        .iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case("set-cookie"))
        .flat_map(|(_, value)| value.lines())
        .filter_map(|line| {
            let pair = line.split(';').next()?.trim();
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (!name.trim().is_empty()).then(|| (name.trim(), value.trim()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_set_cookie_header_is_listed() {
        let headers = std::collections::HashMap::from([(
            "set-cookie".to_owned(),
            "sid=abc; Path=/; HttpOnly\ntheme=dark\nempty=".to_owned(),
        )]);
        assert_eq!(
            set_cookies(&headers),
            [("sid", "abc"), ("theme", "dark"), ("empty", "")]
        );
    }
}

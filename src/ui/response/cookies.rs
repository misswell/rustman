use iced::{
    Element, Length,
    widget::{Space, button, column, container, row, text, text_input},
};

use crate::ui::widgets::shortcut_guard::guard_input;
use crate::{
    message::{AppMsg, Message, ResponseMsg},
    state::{
        cookies::{CookieEditor, CookieMsg},
        tabs::RequestTabState,
    },
    ui::components::selectable_text,
    ui::theme::{MONO, SPACE_MD, SPACE_XS, Tokens, text_caption, text_sm},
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
            text(t.tr("Cookie Jar", "Cookie 管理")).size(text_sm()),
            Space::new().width(Length::Fill),
            button(text(t.tr("Add", "添加")).size(text_caption()))
                .style(crate::ui::styles::ghost_button)
                .on_press(Message::Response(ResponseMsg::Cookies(CookieMsg::Open(
                    None
                ),))),
            button(text(t.tr("Clear", "清空")).size(text_caption()))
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
            .size(text_caption())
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
                        selectable_text::line(
                            &cookie.name,
                            MONO,
                            text_sm(),
                            t.accent_text,
                            t,
                            Message::App(AppMsg::Noop),
                        ),
                        button(text(t.tr("Edit", "编辑")).size(text_caption()))
                            .style(crate::ui::styles::ghost_button)
                            .on_press(Message::Response(ResponseMsg::Cookies(edit))),
                        button(text(t.tr("Delete", "删除")).size(text_caption()))
                            .style(crate::ui::styles::ghost_button)
                            .on_press(Message::Response(ResponseMsg::Cookies(delete))),
                    ]
                    .spacing(SPACE_XS)
                    .align_y(iced::Alignment::Center),
                    selectable_text::line(
                        &cookie.value,
                        MONO,
                        text_caption(),
                        t.text,
                        t,
                        Message::App(AppMsg::Noop),
                    ),
                    selectable_text::line(
                        &crate::ui::response::report::cookie_meta(cookie),
                        crate::ui::theme::UI_FONT,
                        text_caption(),
                        t.text_muted,
                        t,
                        Message::App(AppMsg::Noop),
                    ),
                ]
                .spacing(4),
            )
            .padding([8, 12])
            .width(Length::Fill),
        );
    }

    if let Some(response) = &tab.response {
        let mut lines = column![text(t.tr("Set by this response", "本响应设置")).size(text_sm())]
            .spacing(SPACE_XS);
        let mut has_set_cookies = false;
        for (key, value) in &response.headers {
            if !key.eq_ignore_ascii_case("set-cookie") {
                continue;
            }
            for line in value.lines() {
                has_set_cookies = true;
                lines = lines.push(selectable_text::line(
                    line,
                    MONO,
                    text_caption(),
                    t.text_muted,
                    t,
                    Message::App(AppMsg::Noop),
                ));
            }
        }
        if has_set_cookies {
            content = content.push(lines);
        }
    }

    crate::ui::components::scroll::vertical(t, content)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn editor_panel<'a>(editor: &'a CookieEditor, t: &'a Tokens) -> Element<'a, Message> {
    let mut panel = column![
        text(t.tr("Set-Cookie value", "Set-Cookie 内容")).size(text_caption()),
        guard_input(
            text_input("session=abc; Path=/; Secure; HttpOnly", &editor.set_cookie,)
                .font(MONO)
                .size(text_caption())
                .on_input(|value| Message::Response(ResponseMsg::Cookies(
                    CookieMsg::SetCookieChanged(value),
                ))),
        ),
        text(t.tr("Cookie origin URL", "Cookie 来源 URL")).size(text_caption()),
        guard_input(
            text_input("https://api.example.test/", &editor.origin)
                .font(MONO)
                .size(text_caption())
                .on_input(|value| Message::Response(ResponseMsg::Cookies(
                    CookieMsg::OriginChanged(value),
                ))),
        ),
    ]
    .spacing(SPACE_XS);
    if let Some(error) = &editor.error {
        panel = panel.push(text(error).size(text_caption()).color(t.status.error));
    }
    panel = panel.push(
        row![
            Space::new().width(Length::Fill),
            button(text(t.tr("Cancel", "取消")).size(text_caption()))
                .style(crate::ui::styles::ghost_button)
                .on_press(Message::Response(ResponseMsg::Cookies(CookieMsg::Close))),
            button(text(t.tr("Save cookie", "保存 Cookie")).size(text_caption()))
                .style(crate::ui::styles::ghost_button)
                .on_press(Message::Response(ResponseMsg::Cookies(CookieMsg::Save))),
        ]
        .spacing(SPACE_XS)
        .align_y(iced::Alignment::Center),
    );
    container(panel).padding([8, 12]).width(Length::Fill).into()
}

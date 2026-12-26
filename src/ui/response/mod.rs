//! The response pane.

use iced::Element;
use iced::widget::{column, container, text};

use crate::message::{Message, ResponseTab};
use crate::state::tabs::RequestTabState;
use crate::ui::theme::Tokens;

pub mod body;
pub mod console;
pub mod cookies;
pub mod header;
pub mod headers;
pub mod performance;
pub mod report;
pub mod sse;
pub mod states;
pub mod tabs;
pub mod tests;

/// The whole pane: response tabs only once there is a response to show.
pub fn pane<'a>(
    tab: &'a RequestTabState,
    cookies: &'a [rustman_http::CookieRecord],
    cookie_editor: Option<&'a crate::state::cookies::CookieEditor>,
    spinner_frame: u32,
    width: f32,
    display_menu: bool,
    t: &'a Tokens,
) -> Element<'a, Message> {
    if tab.sse.shows_panel() {
        return sse::view(tab, t);
    }
    if tab.is_loading {
        return states::loading(tab, spinner_frame, t);
    }
    if tab.response.is_none() {
        return states::empty(t);
    }
    if let Some(view) = &tab.response_view
        && let Some(failure) = &view.failure
    {
        return states::failed(tab, failure, &view.status, t);
    }
    // In side-by-side layouts keep the restore control reachable even
    // when the actions and all five tabs won't fit on the same line.
    let bar = tabs::bar(tab, t);
    let single_row_width = crate::ui::theme::scaled_px(if t.language.is_english() {
        740.0
    } else {
        610.0
    });
    let bar: Element<'_, Message> = match header::trailing(tab, t) {
        Some(header) if width < single_row_width => column![
            bar,
            container(crate::ui::components::scroll::horizontal(t, header)).padding([2, 6])
        ]
        .into(),
        Some(header) => bar
            .trailing(
                container(
                    crate::ui::components::scroll::horizontal(t, header)
                        .width(iced::Length::Shrink),
                )
                .max_width(width * 0.55),
            )
            .into(),
        None => bar.into(),
    };
    let content = match tab.active_response_tab {
        ResponseTab::Body => body::view(tab, t, display_menu),
        ResponseTab::Headers => headers::view(tab),
        ResponseTab::Performance => performance::view(tab, t),
        ResponseTab::Cookies => cookies::view(tab, cookies, cookie_editor, t),
        ResponseTab::Tests => tests::view(tab, t),
    };
    let mut pane = column![bar];
    if let Some(path) = &tab.download_saved {
        pane = pane.push(
            container(
                text(format!(
                    "{}: {}",
                    t.tr("Saved response", "响应已保存"),
                    path.display()
                ))
                .size(crate::ui::theme::scaled_px(12.0)),
            )
            .padding([4, 12]),
        );
    }
    if tab
        .response
        .as_ref()
        .is_some_and(|response| response.body_stored)
    {
        let note = if tab.download_saved.is_some() {
            t.tr(
                "Preview is limited; the full response was saved.",
                "预览内容受限；完整响应已保存。",
            )
        } else {
            t.tr("Response exceeds the preview limit; the full response was not retained. Use Send and save to download it.", "响应超出预览限制，完整响应未保留。使用“发送并保存”下载。")
        };
        pane = pane
            .push(container(text(note).size(crate::ui::theme::scaled_px(12.0))).padding([4, 12]));
    }
    pane.push(content).into()
}

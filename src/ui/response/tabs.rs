//! The response pane's tab bar.

use crate::message::{Message, ResponseMsg, ResponseTab};
use crate::state::tabs::RequestTabState;
use crate::ui::components::tab_bar::{Tab, TabBar};
use crate::ui::theme::Tokens;

const TABS: [(ResponseTab, &str); 7] = [
    (ResponseTab::Body, "Body"),
    (ResponseTab::Headers, "Headers"),
    (ResponseTab::Performance, "Performance"),
    (ResponseTab::Cookies, "Cookies"),
    (ResponseTab::Tests, "Tests"),
    (ResponseTab::Request, "Request"),
    (ResponseTab::Console, "Console"),
];

/// The bar with the pane's tabs; `trailing` goes at its end.
pub fn bar<'a>(tab: &'a RequestTabState, t: &'a Tokens) -> TabBar<'a, Message> {
    TABS.iter().fold(TabBar::new(t), |bar, (kind, label)| {
        bar.tab(
            Tab::new(
                match kind {
                    ResponseTab::Body => t.tr(label, "正文"),
                    ResponseTab::Headers => t.tr(label, "响应头"),
                    ResponseTab::Performance => t.tr(label, "性能"),
                    ResponseTab::Cookies => t.tr(label, "Cookie"),
                    ResponseTab::Tests => t.tr(label, "测试"),
                    ResponseTab::Request => t.tr(label, "请求概览"),
                    ResponseTab::Console => t.tr(label, "控制台"),
                },
                Message::Response(ResponseMsg::TabSelected(kind.clone())),
            )
            .active(&tab.active_response_tab == kind)
            .count(count(tab, kind))
            .dot(tests_dot(tab, kind, t)),
        )
    })
}

fn count(tab: &RequestTabState, kind: &ResponseTab) -> usize {
    let headers = || {
        tab.response
            .as_ref()
            .filter(|r| r.status != 0)
            .map(|r| &r.headers)
    };
    match kind {
        ResponseTab::Headers => headers().map_or(0, std::collections::HashMap::len),
        ResponseTab::Cookies => headers().map_or(0, |h| {
            h.keys()
                .filter(|k| k.eq_ignore_ascii_case("set-cookie"))
                .count()
        }),
        ResponseTab::Tests => tab.test_results.len(),
        ResponseTab::Console => tab.script_logs.len(),
        ResponseTab::Body | ResponseTab::Request | ResponseTab::Performance => 0,
    }
}

/// Green when every test passed, red when any failed or a script errored.
fn tests_dot(tab: &RequestTabState, kind: &ResponseTab, t: &Tokens) -> Option<iced::Color> {
    if *kind != ResponseTab::Tests || (tab.test_results.is_empty() && tab.script_error.is_none()) {
        return None;
    }
    Some(
        if tab.script_error.is_some() || tab.test_results.iter().any(|r| !r.passed) {
            t.status.error
        } else {
            t.status.success
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_error_marks_the_tests_tab_even_with_no_tests() {
        let t = crate::ui::theme::Palette::tokens();
        let mut tab = RequestTabState::new();
        assert_eq!(tests_dot(&tab, &ResponseTab::Tests, t), None);
        tab.script_error = Some("Test script error: boom".into());
        assert_eq!(
            tests_dot(&tab, &ResponseTab::Tests, t),
            Some(t.status.error)
        );
        assert_eq!(tests_dot(&tab, &ResponseTab::Body, t), None);
    }
}

//! Plain-text reports for the selectable response pages, plus the
//! copyable/read-only buffers kept in sync for them.

use std::fmt::Write as _;

use crate::message::ResponseTab;
use crate::state::tabs::{RequestTabState, TestResult};
use crate::ui::theme::Tokens;

/// How wide the bars on the performance page are, in monospace cells.
const BAR_WIDTH: usize = 22;

/// Refresh the active tab's read-only pages. Called once per update after the
/// message has been handled; `set` is a no-op when the text did not change, so
/// a selection survives redraws.
pub fn sync_active(state: &mut crate::app::AppState) {
    let t = state.tokens();
    let cookies = &state.cookies;
    if let Some(tab) = state.tabs.tabs.get_mut(state.tabs.active) {
        sync_tab(tab, cookies, t);
    }
}

pub fn sync_tab(tab: &mut RequestTabState, cookies: &[rustman_http::CookieRecord], t: &Tokens) {
    let headers = headers_text(tab, t);
    let cookies_text = cookies_text(tab, cookies, t);
    let tests = tests_text(tab, t);
    let performance = performance_text(tab, t);
    let failure = failure_details_text(tab, t);
    let texts = &mut tab.response_texts;
    texts.headers.set(headers);
    texts.cookies.set(cookies_text);
    texts.tests.set(tests);
    texts.performance.set(performance);
    texts.failure.set(failure);
}

/// What the tab bar's copy action takes for the page currently showing.
pub fn copy_text(tab: &RequestTabState) -> String {
    match tab.active_response_tab {
        ResponseTab::Request => tab.response_texts.request.source().to_owned(),
        ResponseTab::Console => crate::state::console::full_text(&tab.script_logs),
        ResponseTab::Headers => tab.response_texts.headers.source().to_owned(),
        ResponseTab::Performance => tab.response_texts.performance.source().to_owned(),
        ResponseTab::Cookies => tab.response_texts.cookies.source().to_owned(),
        ResponseTab::Tests => tab.response_texts.tests.source().to_owned(),
        ResponseTab::Body => tab.response_body_for_copy(),
    }
}

// Keep the service's resolved route but never retain userinfo, fragments,
// header values, raw payloads or query values in a second display buffer.
pub fn request_summary(req: &crate::domain::collection::SavedRequest, url: &str) -> String {
    use rustman_core::text::head_capped;
    if url.is_empty() {
        return String::new();
    }
    let address = url.split(['?', '#']).next().unwrap_or_default();
    let address = address
        .split_once("://")
        .map(|(scheme, rest)| {
            let (host, tail) = rest.split_once('/').unwrap_or((rest, ""));
            let host = host.rsplit('@').next().unwrap_or_default();
            format!("{scheme}://{host}/{tail}")
        })
        .unwrap_or_default();
    let mut report = format!(
        "{} {}\n\nBody · {:?}\n",
        req.method.as_str(),
        head_capped(&address, 2048),
        req.body_type
    );
    for (label, rows) in [("Query", &req.params), ("Headers", &req.headers)] {
        let _ = writeln!(report, "\n{label}");
        for row in rows
            .iter()
            .filter(|p| p.enabled && !p.key.is_empty())
            .take(100)
        {
            let _ = writeln!(report, "  {}  ·  •••", head_capped(&row.key, 128));
        }
    }
    report
}

pub fn headers_text(tab: &RequestTabState, t: &Tokens) -> String {
    let Some(resp) = tab.response.as_ref() else {
        return t.tr("No response yet.", "暂无响应。").to_owned();
    };
    if resp.headers.is_empty() {
        return t.tr("No response headers.", "没有响应头。").to_owned();
    }
    let mut entries: Vec<(&String, &String)> = resp.headers.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let mut out = String::new();
    for (key, value) in entries {
        if value.contains('\n') {
            for line in value.lines() {
                let _ = writeln!(out, "{key}: {line}");
            }
        } else {
            let _ = writeln!(out, "{key}: {value}");
        }
    }
    out
}

pub fn cookies_text(
    tab: &RequestTabState,
    cookies: &[rustman_http::CookieRecord],
    t: &Tokens,
) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} ({})",
        t.tr("Cookie Jar", "Cookie 管理"),
        cookies.len()
    );
    if cookies.is_empty() {
        out.push_str(t.tr(
            "No cookies are stored. Cookies set by responses appear here.",
            "暂无 Cookie。响应设置的 Cookie 会显示在这里。",
        ));
        out.push('\n');
    }
    for cookie in cookies {
        let _ = writeln!(out, "{}={}", cookie.name, cookie.value);
        let _ = writeln!(out, "  {}", cookie_meta(cookie));
    }
    if let Some(response) = &tab.response {
        let set: Vec<(&str, &str)> = set_cookies(&response.headers);
        if !set.is_empty() {
            let _ = write!(
                out,
                "\n{} ({})\n",
                t.tr("Set by this response", "本响应设置"),
                set.len()
            );
            for (name, value) in set {
                let _ = writeln!(out, "{name}={value}");
            }
        }
    }
    out.trim_end().to_owned()
}

pub fn cookie_meta(cookie: &rustman_http::CookieRecord) -> String {
    format!(
        "{}{}  ·  {}{}{}",
        cookie.domain,
        cookie.path,
        if cookie.secure { " Secure" } else { "" },
        if cookie.http_only { " HttpOnly" } else { "" },
        match &cookie.expires {
            Some(expires) => format!("  ·  expires {expires}"),
            None => "  ·  session".to_owned(),
        },
    )
}

/// Name and value of every cookie a response sets. Repeated `Set-Cookie`
/// headers arrive joined by newlines in one header entry.
pub fn set_cookies(headers: &std::collections::HashMap<String, String>) -> Vec<(&str, &str)> {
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

pub fn tests_text(tab: &RequestTabState, t: &Tokens) -> String {
    let mut out = String::new();
    if let Some(err) = &tab.script_error {
        let _ = writeln!(out, "✗ {}", t.tr("Script error", "脚本错误"));
        let _ = writeln!(out, "{err}");
        out.push('\n');
    }
    if tab.test_results.is_empty() {
        if out.is_empty() {
            return t.tr(
                "No tests or output yet. In the Scripts tab, test(\"name\", condition) adds a test and print(value) writes here.",
                "暂无测试或输出。在脚本标签页中，使用 test(\"name\", condition) 添加测试，使用 print(value) 在此输出。",
            )
            .to_owned();
        }
        return out.trim_end().to_owned();
    }
    let passed = tab.test_results.iter().filter(|r| r.passed).count();
    let total = tab.test_results.len();
    let _ = writeln!(out, "{passed} / {total}{}\n", t.tr(" passed", " 通过"));
    for result in &tab.test_results {
        write_test_line(&mut out, result);
    }
    out.trim_end().to_owned()
}

fn write_test_line(out: &mut String, result: &TestResult) {
    let _ = writeln!(
        out,
        "{} {}",
        if result.passed { "✓" } else { "✗" },
        result.name
    );
}

pub fn performance_text(tab: &RequestTabState, t: &Tokens) -> String {
    let Some(resp) = tab.response.as_ref() else {
        return t.tr("No response yet.", "暂无响应。").to_owned();
    };
    let perf = resp.performance.clone().unwrap_or_default();
    let total_us = if perf.total_us > 0 {
        perf.total_us
    } else {
        resp.duration_ms.saturating_mul(1000)
    };
    let measured = perf
        .prepare_us
        .saturating_add(perf.response_us)
        .saturating_add(perf.download_us);
    let other_us = total_us.saturating_sub(measured);
    let mut out = String::new();
    let _ = writeln!(out, "{}", t.tr("Request ID", "请求 ID"));
    let _ = writeln!(
        out,
        "{}",
        if perf.request_id.is_empty() {
            "—"
        } else {
            perf.request_id.as_str()
        }
    );
    let _ = writeln!(out, "{}", t.tr("Request time", "请求时间"));
    let _ = writeln!(out, "{}", request_time_label(perf.started_unix_ms));
    let _ = writeln!(
        out,
        "{}  {}",
        t.tr("Duration", "用时"),
        time_label(total_us)
    );
    out.push('\n');

    let phases = [
        (t.tr("Prepare", "请求准备"), perf.prepare_us),
        (t.tr("Wait for response", "等待响应"), perf.response_us),
        (t.tr("Download", "数据下载"), perf.download_us),
        (t.tr("Other", "其他"), other_us),
    ];
    let max_phase = phases.iter().map(|(_, us)| *us).max().unwrap_or(0);
    let label_width = phases
        .iter()
        .map(|(label, _)| display_width(label))
        .max()
        .unwrap_or(0);
    for (label, us) in phases {
        let bar = bar(us, max_phase);
        let _ = writeln!(
            out,
            "  {}  {:>11}  {bar}",
            pad_to(label, label_width),
            time_label(us),
        );
    }
    out.push('\n');

    let _ = writeln!(
        out,
        "{} {}",
        pad_to(t.tr("Protocol", "协议"), 14),
        if perf.protocol.is_empty() {
            "—"
        } else {
            perf.protocol.as_str()
        }
    );
    if resp.status != 0 || !resp.status_text.is_empty() {
        let status = if resp.status_text.is_empty() {
            resp.status.to_string()
        } else {
            format!("{} {}", resp.status, resp.status_text)
        };
        let _ = writeln!(out, "{} {}", pad_to(t.tr("Status", "状态"), 14), status);
    }
    out.push('\n');

    let request_body = perf.request_body_bytes;
    let upload_total = request_body.map(|body| perf.request_headers_bytes.saturating_add(body));
    let decoded = u64::try_from(resp.body_size).unwrap_or(u64::MAX);
    let wire = resp.wire_size.unwrap_or(decoded);
    let download_total = perf.response_headers_bytes.saturating_add(wire);
    let traffic = upload_total.map_or(download_total, |u| u.saturating_add(download_total));
    let _ = writeln!(
        out,
        "{} {}",
        pad_to(t.tr("Traffic", "流量"), 14),
        size_label(traffic)
    );
    let _ = writeln!(
        out,
        "  {} {}",
        pad_to(t.tr("Upload", "上传"), 18),
        upload_total.map_or_else(|| "—".to_owned(), size_label)
    );
    let _ = writeln!(
        out,
        "    {} {}",
        pad_to(t.tr("Headers", "头部"), 16),
        size_label(perf.request_headers_bytes)
    );
    let _ = writeln!(
        out,
        "    {} {}",
        pad_to(t.tr("Body", "请求体"), 16),
        request_body.map_or_else(|| "—".to_owned(), size_label)
    );
    let _ = writeln!(
        out,
        "  {} {}",
        pad_to(t.tr("Download", "下载"), 18),
        size_label(download_total)
    );
    let _ = writeln!(
        out,
        "    {} {}",
        pad_to(t.tr("Headers", "头部"), 16),
        size_label(perf.response_headers_bytes)
    );
    let _ = writeln!(
        out,
        "    {} {}",
        pad_to(t.tr("Body (wire)", "响应体(压缩)"), 16),
        size_label(wire)
    );
    let _ = writeln!(
        out,
        "    {} {}",
        pad_to(t.tr("Body (decoded)", "响应体(解压)"), 16),
        size_label(decoded)
    );
    if !resp.redirects.is_empty() {
        let _ = writeln!(
            out,
            "  {} {}",
            pad_to(t.tr("Redirects", "重定向"), 18),
            resp.redirects.len()
        );
    }
    out.trim_end().to_owned()
}

pub fn failure_details_text(tab: &RequestTabState, t: &Tokens) -> String {
    let Some(failure) = tab
        .response_view
        .as_ref()
        .and_then(|view| view.failure.as_ref())
    else {
        return String::new();
    };
    let mut out = String::new();
    let _ = writeln!(out, "{}", t.tr("Error", "错误"));
    let _ = writeln!(out, "{}", failure.detail);
    if let Some(request) = &failure.request {
        out.push('\n');
        let _ = writeln!(out, "{}", t.tr("Request", "请求"));
        let _ = writeln!(out, "{request}");
    }
    out.push('\n');
    let _ = writeln!(out, "{}", t.tr("Failed after", "失败耗时"));
    let _ = writeln!(out, "{}", failure.elapsed);
    out.trim_end().to_owned()
}

fn request_time_label(unix_ms: u64) -> String {
    if unix_ms == 0 {
        return "—".to_owned();
    }
    let millis = i64::try_from(unix_ms).unwrap_or(i64::MAX);
    chrono::DateTime::from_timestamp_millis(millis)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "—".to_owned())
}

/// "229.65 ms", or "1.24 s" from a second up.
pub fn time_label(us: u64) -> String {
    if us >= 1_000_000 {
        format!("{:.2} s", us as f64 / 1_000_000.0)
    } else {
        format!("{:.2} ms", us as f64 / 1000.0)
    }
}

/// Exact bytes under 1 KB, then one decimal of KB/MB.
fn size_label(bytes: u64) -> String {
    let bytes = usize::try_from(bytes).unwrap_or(usize::MAX);
    rustman_core::text::human_size(bytes)
}

/// Approximate terminal columns of `text`; CJK glyphs count two cells so
/// aligned columns stay aligned in the Chinese UI too.
fn display_width(text: &str) -> usize {
    text.chars()
        .map(|ch| {
            if matches!(
                ch as u32,
                0x1100..=0x115F
                    | 0x2E80..=0xA4CF
                    | 0xAC00..=0xD7A3
                    | 0xF900..=0xFAFF
                    | 0xFE30..=0xFE4F
                    | 0xFF00..=0xFF60
                    | 0xFFE0..=0xFFE6
                    | 0x20000..=0x3FFFD
            ) {
                2
            } else {
                1
            }
        })
        .sum()
}

fn pad_to(text: &str, width: usize) -> String {
    let padding = width.saturating_sub(display_width(text));
    format!("{text}{}", " ".repeat(padding))
}

fn bar(value: u64, max: u64) -> String {
    let filled = if max == 0 {
        0
    } else {
        ((value as f64 / max as f64) * BAR_WIDTH as f64).round() as usize
    }
    .min(BAR_WIDTH);
    let mut out = String::with_capacity(BAR_WIDTH * 3);
    for _ in 0..filled {
        out.push('█');
    }
    for _ in filled..BAR_WIDTH {
        out.push('░');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::response::{HttpResponse, Performance};
    use crate::ui::theme::Tokens;

    #[test]
    fn repeated_headers_keep_one_line_per_value() {
        let mut tab = RequestTabState::new();
        tab.set_response(
            HttpResponse {
                status: 200,
                headers: [
                    ("Set-Cookie".to_owned(), "a=1\nb=2".to_owned()),
                    ("Content-Type".to_owned(), "text/plain".to_owned()),
                ]
                .into_iter()
                .collect(),
                ..Default::default()
            },
            1000,
        );
        let text = headers_text(
            &tab,
            Tokens::for_language(0, crate::ui::i18n::Language::English),
        );
        assert_eq!(
            text,
            "Content-Type: text/plain\nSet-Cookie: a=1\nSet-Cookie: b=2\n"
        );
    }

    #[test]
    fn performance_report_shows_phases_protocol_and_traffic() {
        let mut tab = RequestTabState::new();
        tab.set_response(
            HttpResponse {
                status: 200,
                status_text: "OK".into(),
                body_size: 285,
                wire_size: Some(534),
                duration_ms: 230,
                performance: Some(Performance {
                    request_id: "rustman-id-test".into(),
                    started_unix_ms: 1_700_000_000_000,
                    protocol: "HTTP/1.1".into(),
                    prepare_us: 150,
                    response_us: 204_880,
                    download_us: 24_620,
                    total_us: 229_650,
                    request_headers_bytes: 845,
                    request_body_bytes: Some(25),
                    response_headers_bytes: 600,
                }),
                ..Default::default()
            },
            1000,
        );
        let text = performance_text(
            &tab,
            Tokens::for_language(0, crate::ui::i18n::Language::English),
        );
        assert!(text.contains("rustman-id-test"));
        assert!(text.contains("HTTP/1.1"));
        assert!(text.contains("229.65 ms"));
        assert!(text.contains("204.88 ms"));
        assert!(text.contains("870 B"), "{text}");
        assert!(text.contains("1.1 KB"), "{text}");
        assert!(text.contains("285 B"));
    }

    #[test]
    fn tests_report_marks_passes_and_failures() {
        let mut tab = RequestTabState::new();
        tab.test_results = vec![
            TestResult {
                name: "status is 200".into(),
                passed: true,
            },
            TestResult {
                name: "body has id".into(),
                passed: false,
            },
        ];
        let text = tests_text(
            &tab,
            Tokens::for_language(0, crate::ui::i18n::Language::English),
        );
        assert_eq!(text, "1 / 2 passed\n\n✓ status is 200\n✗ body has id");
    }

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

    #[test]
    fn copy_text_follows_the_active_response_tab() {
        let mut tab = RequestTabState::new();
        tab.set_response(
            HttpResponse {
                status: 200,
                headers: [("X-Test".to_owned(), "1".to_owned())]
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
            1000,
        );
        tab.response_texts.headers.set("X-Test: 1");
        tab.active_response_tab = ResponseTab::Headers;
        assert_eq!(copy_text(&tab), "X-Test: 1");
    }
}

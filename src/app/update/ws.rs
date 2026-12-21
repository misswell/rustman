use iced::Task;

use crate::app::AppState;
use crate::message::{Message, WsMsg};
use crate::state::tabs::{RequestTabState, WsFrame, WsMessage};
use rustman_core::domain::model::{Auth, BodyKind};
use rustman_core::domain::request::ApiKeyLocation;
use rustman_core::variables::{VariableContext, VariableIssue};
use rustman_http::CookieRecord;

pub(super) fn connect_active(state: &mut AppState) -> Task<Message> {
    let tab_id = state.tabs.active_tab().id.clone();
    connect_tab(state, &tab_id, true)
}

fn connect_tab(state: &mut AppState, tab_id: &str, manual: bool) -> Task<Message> {
    let Some(tab) = state.tabs.get(tab_id) else {
        return Task::none();
    };
    let tab_id = tab.id.clone();
    let collection = tab
        .saved_as
        .as_ref()
        .and_then(|(collection_id, _)| {
            state
                .collections
                .iter()
                .find(|collection| &collection.id == collection_id)
        })
        .cloned();
    let environment = state.active_env().cloned();
    let (globals, _) =
        rustman_core::variables::Variables::parse_lines(&state.global_variables_editor.text());
    let cookies = state.cookies.clone();
    let mut request = tab.to_request();
    // A WebSocket has no HTTP body, so variables referenced only by body text
    // must not block a handshake where that body is never sent.
    request.body.kind = BodyKind::None;
    let mut variables = VariableContext::new(environment.as_ref(), collection.as_ref(), &globals);
    let (resolved, issues) = request.resolve_with(&mut variables);

    let prepared = prepare(&resolved, issues, &cookies).and_then(|(url, headers)| {
        let parsed = reqwest::Url::parse(&url)
            .map_err(|error| format!("WebSocket URL is invalid: {error}"))?;
        if !matches!(parsed.scheme(), "ws" | "wss") {
            return Err("WebSocket URLs must start with ws:// or wss://".to_owned());
        }
        Ok((url, headers))
    });

    let Some(tab) = state.tabs.get_mut(&tab_id) else {
        return Task::none();
    };
    tab.ws.generation = tab.ws.generation.wrapping_add(1);
    if manual {
        tab.ws.reconnect_attempt = 0;
    }
    tab.ws.reconnecting = false;
    tab.ws.outgoing_tx = None;
    tab.ws.connected = false;
    if manual {
        tab.ws.messages.clear();
    }
    match prepared {
        Ok((url, headers)) => {
            tab.ws.url = url;
            tab.ws.headers = headers;
            tab.ws.connecting = true;
        }
        Err(error) => {
            tab.ws.url.clear();
            tab.ws.headers.clear();
            tab.ws.connecting = false;
            tab.ws
                .messages
                .push(WsMessage::control(&error, WsFrame::System));
        }
    }
    Task::none()
}

pub(super) fn disconnect(state: &mut AppState) {
    let tab = state.tabs.active_tab_mut();
    tab.ws.generation = tab.ws.generation.wrapping_add(1);
    tab.ws.outgoing_tx = None;
    tab.ws.connected = false;
    tab.ws.connecting = false;
    tab.ws.reconnecting = false;
}

pub(super) fn export_active(state: &mut AppState) -> Task<Message> {
    let tab = state.tabs.active_tab();
    let filter = tab.ws.filter;
    let content = tab
        .ws
        .messages
        .newest(usize::MAX)
        .filter(|(_, message)| filter.matches(message))
        .map(|(sequence, message)| format!("{sequence}\t{}\n", exported_frame(message)))
        .collect::<String>();
    if content.is_empty() {
        state.status_message = Some("There are no WebSocket messages to export.".to_owned());
        return Task::none();
    }
    Task::perform(
        async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Export WebSocket messages")
                .set_file_name("websocket-messages.txt")
                .save_file()
                .await
            else {
                return Ok(None);
            };
            tokio::fs::write(file.path(), content)
                .await
                .map_err(|error| format!("WebSocket messages couldn't be exported: {error}"))?;
            Ok(Some(file.path().to_path_buf()))
        },
        |result| Message::Request(crate::message::RequestMsg::WsExportFinished(result)),
    )
}

pub(super) fn finish_export(
    state: &mut AppState,
    result: Result<Option<std::path::PathBuf>, String>,
) {
    state.status_message = Some(match result {
        Ok(Some(path)) => format!(
            "WebSocket messages exported to {}",
            path.file_name()
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or("the selected file")
        ),
        Ok(None) => "WebSocket export cancelled.".to_owned(),
        Err(error) => error,
    });
}

fn exported_frame(message: &WsMessage) -> String {
    let direction = match message.frame {
        WsFrame::Sent => "sent",
        WsFrame::Received => "received",
        WsFrame::Binary => "binary",
        WsFrame::BinarySent => "binary-sent",
        WsFrame::Ping => "ping",
        WsFrame::PingSent => "ping-sent",
        WsFrame::Pong => "pong",
        WsFrame::System => "system",
    };
    format!("{direction}\t{}", message.text.replace('\n', "\\n"))
}

fn prepare(
    resolved: &rustman_core::domain::resolved::ResolvedRequest<'_>,
    issues: Vec<VariableIssue>,
    cookies: &[CookieRecord],
) -> Result<(String, Vec<(String, String)>), String> {
    if let Some(issue) = issues.first() {
        return Err(format!("WebSocket variables couldn't be resolved: {issue}"));
    }
    match &resolved.auth {
        Auth::Digest { .. }
        | Auth::Ntlm { .. }
        | Auth::OAuth1(_)
        | Auth::OAuth2 { .. }
        | Auth::AwsSigV4(_) => {
            return Err(
                "This authentication scheme needs a challenge or signed HTTP request and is \
                 not available for WebSockets yet"
                    .to_owned(),
            );
        }
        Auth::None
        | Auth::Basic { .. }
        | Auth::Bearer { .. }
        | Auth::ApiKey { .. }
        | Auth::Cookie { .. }
        | Auth::Jwt { .. } => {}
    }

    let mut headers: Vec<(String, String)> = resolved
        .headers
        .iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    if let Auth::ApiKey {
        name,
        value,
        location: ApiKeyLocation::Header,
    } = &resolved.auth
        && !name.is_empty()
        && !value.is_empty()
    {
        replace_header(&mut headers, name, value.clone());
    }
    if let Some((name, value)) = resolved.auth.header() {
        if name.eq_ignore_ascii_case("cookie") {
            replace_header(&mut headers, "Cookie", value);
        } else {
            replace_header(&mut headers, name, value);
        }
    }

    let cookie = cookie_header_for_url(cookies, &resolved.full_url())?;
    if let Some(jar_cookie) = cookie {
        let existing = take_headers(&mut headers, "Cookie");
        let mut values = existing;
        values.insert(0, jar_cookie);
        headers.push(("Cookie".to_owned(), values.join("; ")));
    }
    Ok((resolved.full_url(), headers))
}

fn replace_header(headers: &mut Vec<(String, String)>, name: &str, value: String) {
    headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
    headers.push((name.to_owned(), value));
}

fn take_headers(headers: &mut Vec<(String, String)>, name: &str) -> Vec<String> {
    let mut values = Vec::new();
    headers.retain(|(existing, value)| {
        if existing.eq_ignore_ascii_case(name) {
            values.push(value.clone());
            false
        } else {
            true
        }
    });
    values
}

fn cookie_header_for_url(cookies: &[CookieRecord], url: &str) -> Result<Option<String>, String> {
    let mut parsed =
        reqwest::Url::parse(url).map_err(|error| format!("WebSocket URL is invalid: {error}"))?;
    let secure_context = parsed.scheme() == "wss";
    let scheme = if secure_context { "https" } else { "http" };
    parsed
        .set_scheme(scheme)
        .map_err(|()| "WebSocket URL couldn't be matched against the Cookie Jar".to_owned())?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "WebSocket URL has no host".to_owned())?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let request_path = if parsed.path().is_empty() {
        "/"
    } else {
        parsed.path()
    };
    let values: Vec<String> = cookies
        .iter()
        .filter(|cookie| !cookie.secure || secure_context)
        .filter(|cookie| cookie_domain_matches(cookie, &host))
        .filter(|cookie| cookie_path_matches(&cookie.path, request_path))
        .map(|cookie| format!("{}={}", cookie.name, cookie.value))
        .collect();
    Ok((!values.is_empty()).then(|| values.join("; ")))
}

fn cookie_domain_matches(cookie: &CookieRecord, host: &str) -> bool {
    let domain = cookie
        .domain
        .trim_start_matches('.')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if cookie.host_only {
        host == domain
    } else {
        host == domain || host.ends_with(&format!(".{domain}"))
    }
}

fn cookie_path_matches(cookie_path: &str, request_path: &str) -> bool {
    let cookie_path = if cookie_path.is_empty() {
        "/"
    } else {
        cookie_path
    };
    request_path == cookie_path
        || request_path
            .strip_prefix(cookie_path)
            .is_some_and(|rest| cookie_path.ends_with('/') || rest.starts_with('/'))
}

pub(super) fn handle(state: &mut AppState, msg: WsMsg) -> Task<Message> {
    match msg {
        WsMsg::Handshake {
            tab_id,
            generation,
            sender,
        } => {
            // A handshake landing after Disconnect must not reconnect.
            if let Some(tab) = state
                .tabs
                .get_mut(&tab_id)
                .filter(|t| t.ws.generation == generation && t.ws.connecting)
            {
                tab.ws.connecting = false;
                tab.ws.connected = true;
                tab.ws.reconnecting = false;
                tab.ws.reconnect_attempt = 0;
                tab.ws.outgoing_tx = Some(sender);
            }
        }
        WsMsg::TextFrame {
            tab_id,
            generation,
            text,
            truncated,
        } => {
            if let Some(tab) = current_tab(state, &tab_id, generation) {
                let mut message = WsMessage::text(&text, WsFrame::Received);
                if truncated {
                    message.text.push('…');
                }
                tab.ws.messages.push(message);
            }
        }
        WsMsg::BinaryFrame {
            tab_id,
            generation,
            len,
            head,
        } => {
            if let Some(tab) = current_tab(state, &tab_id, generation) {
                tab.ws.messages.push(WsMessage::binary_preview(len, &head));
            }
        }
        WsMsg::PingFrame {
            tab_id,
            generation,
            payload,
        } => {
            if let Some(tab) = current_tab(state, &tab_id, generation) {
                tab.ws.messages.push(WsMessage::control(
                    &format_control_frame("ping", &payload),
                    WsFrame::Ping,
                ));
            }
        }
        WsMsg::PongFrame {
            tab_id,
            generation,
            payload,
        } => {
            if let Some(tab) = current_tab(state, &tab_id, generation) {
                tab.ws.messages.push(WsMessage::control(
                    &format_control_frame("pong", &payload),
                    WsFrame::Pong,
                ));
            }
        }
        WsMsg::Closed {
            tab_id,
            generation,
            code,
            reason,
        } => {
            if let Some(tab) = current_tab(state, &tab_id, generation) {
                clear_connection(tab);
                tab.ws.messages.push(WsMessage::control(
                    &closed_text(code, &reason),
                    WsFrame::System,
                ));
                return schedule_reconnect(tab);
            }
        }
        WsMsg::Error {
            tab_id,
            generation,
            error,
        } => {
            if let Some(tab) = current_tab(state, &tab_id, generation) {
                clear_connection(tab);
                tab.ws.messages.push(WsMessage::control(
                    &format!("Error: {error}"),
                    WsFrame::System,
                ));
                return schedule_reconnect(tab);
            }
        }
        WsMsg::ReconnectDue { tab_id, generation } => {
            let should_connect = state.tabs.get(&tab_id).is_some_and(|tab| {
                tab.ws.generation == generation
                    && tab.ws.auto_reconnect
                    && tab.ws.reconnecting
                    && !tab.ws.connected
            });
            if should_connect {
                if let Some(tab) = state.tabs.get_mut(&tab_id) {
                    tab.ws.reconnecting = false;
                }
                return connect_tab(state, &tab_id, false);
            }
        }
    }
    Task::none()
}

fn schedule_reconnect(tab: &mut RequestTabState) -> Task<Message> {
    if tab.ws.reconnecting {
        return Task::none();
    }
    if !tab.ws.auto_reconnect || tab.ws.connected {
        tab.ws.reconnecting = false;
        return Task::none();
    }
    const RETRY_LIMIT: u32 = 5;
    if tab.ws.reconnect_attempt >= RETRY_LIMIT {
        tab.ws.reconnecting = false;
        tab.ws.messages.push(WsMessage::control(
            "Automatic reconnect stopped after 5 attempts",
            WsFrame::System,
        ));
        return Task::none();
    }
    tab.ws.reconnect_attempt += 1;
    tab.ws.reconnecting = true;
    let delay = std::time::Duration::from_secs(1 << (tab.ws.reconnect_attempt - 1));
    let tab_id = tab.id.clone();
    let generation = tab.ws.generation;
    Task::perform(
        async move {
            tokio::time::sleep(delay).await;
        },
        move |()| Message::WebSocket(WsMsg::ReconnectDue { tab_id, generation }),
    )
}

fn current_tab<'a>(
    state: &'a mut AppState,
    tab_id: &str,
    generation: u64,
) -> Option<&'a mut RequestTabState> {
    state
        .tabs
        .get_mut(tab_id)
        .filter(|tab| tab.ws.generation == generation)
}

fn format_control_frame(kind: &str, payload: &[u8]) -> String {
    if payload.is_empty() {
        kind.to_owned()
    } else {
        format!("{kind} · {} bytes", payload.len())
    }
}

fn closed_text(code: Option<u16>, reason: &str) -> String {
    match (code, reason.trim()) {
        (Some(code), "") => format!("Closed by peer · code {code}"),
        (Some(code), reason) => format!("Closed by peer · code {code} · {reason}"),
        (None, "") => "Connection closed".to_owned(),
        (None, reason) => format!("Connection closed · {reason}"),
    }
}

/// The tab a socket event belongs to; `None` once that tab is closed.
fn clear_connection(tab: &mut RequestTabState) {
    tab.ws.connected = false;
    tab.ws.connecting = false;
    tab.ws.outgoing_tx = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::environment::AppEnvironment;
    use crate::domain::request::AuthType;
    use crate::test_support::TempDir;

    #[test]
    fn frames_land_in_their_own_tab_not_the_active_one() {
        let dir = TempDir::new("ws");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let background = state.tabs.active_tab().id.clone();
        state.tabs.tabs.push(RequestTabState::new());
        state.tabs.active = state.tabs.tabs.len() - 1;
        let foreground = state.tabs.active_tab().id.clone();
        assert_ne!(background, foreground);
        let background_generation = state
            .tabs
            .get(&background)
            .expect("background tab")
            .ws
            .generation;

        let _ = handle(
            &mut state,
            WsMsg::TextFrame {
                tab_id: background.clone(),
                generation: background_generation,
                text: "hi".into(),
                truncated: false,
            },
        );
        let _ = handle(
            &mut state,
            WsMsg::Error {
                tab_id: "closed-tab".into(),
                generation: 1,
                error: "x".into(),
            },
        );

        let tab = |id: &str| state.tabs.tabs.iter().find(|t| t.id == id).unwrap();
        assert_eq!(tab(&background).ws.messages.len(), 1);
        assert!(tab(&foreground).ws.messages.is_empty());
    }

    #[test]
    fn the_feed_keeps_only_the_newest_messages() {
        let mut feed = crate::state::tabs::WsFeed::default();
        for i in 0..crate::state::tabs::FEED_MESSAGES + 5 {
            feed.push(WsMessage::text(&i.to_string(), WsFrame::Received));
        }
        assert_eq!(feed.len(), crate::state::tabs::FEED_MESSAGES);
        assert_eq!(
            feed.newest(usize::MAX).next().map(|(_, m)| m.text.as_str()),
            Some("5")
        );
        assert_eq!(
            feed.newest(1).next().map(|(_, m)| m.text.as_str()),
            Some("1004")
        );
    }

    /// A message keeps its number as older ones are dropped and newer ones
    /// arrive, which is what keys its bubble in the feed.
    #[test]
    fn each_message_keeps_its_sequence_number() {
        let mut feed = crate::state::tabs::WsFeed::default();
        for i in 0..crate::state::tabs::FEED_MESSAGES + 5 {
            feed.push(WsMessage::text(&i.to_string(), WsFrame::Received));
        }
        for (seq, message) in feed.newest(usize::MAX) {
            assert_eq!(seq.to_string(), message.text);
        }
        feed.clear();
        feed.push(WsMessage::text("after", WsFrame::Received));
        let numbers: Vec<u64> = feed.newest(10).map(|(seq, _)| seq).collect();
        assert_eq!(
            numbers,
            [crate::state::tabs::FEED_MESSAGES as u64 + 5],
            "numbers are never reused"
        );
    }

    #[test]
    fn a_truncated_text_frame_is_marked_and_binary_previews_match() {
        let dir = TempDir::new("ws-truncated");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let tab_id = state.tabs.active_tab().id.clone();
        let generation = state.tabs.active_tab().ws.generation;
        let _ = handle(
            &mut state,
            WsMsg::TextFrame {
                tab_id: tab_id.clone(),
                generation,
                text: "x".repeat(4 * 1024),
                truncated: true,
            },
        );
        let _ = handle(
            &mut state,
            WsMsg::BinaryFrame {
                tab_id: tab_id.clone(),
                generation,
                len: 100,
                head: vec![0xab; 16],
            },
        );
        let messages = &state.tabs.active_tab().ws.messages;
        let text = messages.newest(2).next().unwrap().1;
        assert!(text.text.ends_with('…'));
        assert_eq!(text.text.len(), 4 * 1024 + '…'.len_utf8());
        let binary = messages.newest(1).next().unwrap().1;
        assert!(
            binary.text.starts_with("binary · 100 B · ab ab"),
            "{}",
            binary.text
        );
        assert!(binary.text.ends_with(" …"), "{}", binary.text);
    }

    #[test]
    fn long_frames_are_cut_and_binary_frames_summarised() {
        let long = WsMessage::text(&"x".repeat(1 << 20), WsFrame::Received);
        assert!(long.text.len() < 8 * 1024 && long.text.ends_with('…'));
        let png = [0x89, 0x50, 0x4e, 0x47].repeat(5);
        let binary = WsMessage::binary(&png);
        assert_eq!(binary.frame, WsFrame::Binary);
        assert!(
            binary.text.starts_with("binary · 20 B · 89 50 4e 47"),
            "{}",
            binary.text
        );
        assert!(binary.text.ends_with(" …"), "past 16 bytes the hex is cut");
    }

    #[test]
    fn a_handshake_after_disconnect_does_not_reconnect() {
        let dir = TempDir::new("ws");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let tab_id = state.tabs.active_tab().id.clone();
        let generation = state.tabs.active_tab().ws.generation;
        state.tabs.active_tab_mut().ws.connecting = true;
        let (sender, _receiver) = tokio::sync::mpsc::channel(1);
        let _ = handle(
            &mut state,
            WsMsg::Handshake {
                tab_id,
                generation: generation.wrapping_sub(1),
                sender,
            },
        );
        let ws = &state.tabs.active_tab().ws;
        assert!(!ws.connected && ws.outgoing_tx.is_none());
    }

    #[test]
    fn events_from_a_replaced_connection_are_ignored() {
        let dir = TempDir::new("ws-generation");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let tab_id = state.tabs.active_tab().id.clone();
        state.tabs.active_tab_mut().ws.generation = 2;
        let _ = handle(
            &mut state,
            WsMsg::TextFrame {
                tab_id: tab_id.clone(),
                generation: 1,
                text: "stale".into(),
                truncated: false,
            },
        );
        assert!(state.tabs.active_tab().ws.messages.is_empty());
        let _ = handle(
            &mut state,
            WsMsg::TextFrame {
                tab_id,
                generation: 2,
                text: "current".into(),
                truncated: false,
            },
        );
        assert_eq!(state.tabs.active_tab().ws.messages.len(), 1);
    }

    #[test]
    fn binary_drafts_accept_hex_and_reject_ambiguous_input() {
        assert_eq!(
            crate::app::update::request::parse_binary_draft("00 7f, ff").unwrap(),
            vec![0, 0x7f, 0xff]
        );
        assert!(
            crate::app::update::request::parse_binary_draft("0")
                .unwrap_err()
                .contains("two digits")
        );
        assert!(
            crate::app::update::request::parse_binary_draft("0x00")
                .unwrap_err()
                .contains("hexadecimal bytes only")
        );
    }

    #[test]
    fn connecting_resolves_the_url_against_the_active_environment() {
        let dir = TempDir::new("ws");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        state.environments = vec![crate::domain::environment::AppEnvironment {
            id: "e".into(),
            name: "e".into(),
            variables: [("host".to_owned(), "echo.example".to_owned())].into(),
            secret_keys: Default::default(),
            is_active: true,
        }];
        state
            .tabs
            .active_tab_mut()
            .set_url("wss://{{host}}/socket".to_owned());
        let _ = crate::app::update::update(
            &mut state,
            Message::Request(crate::message::RequestMsg::WsConnect),
        );
        assert_eq!(state.tabs.active_tab().ws.url, "wss://echo.example/socket");
    }

    #[test]
    fn websocket_auth_and_headers_use_the_shared_variable_context() {
        let environment = AppEnvironment {
            id: "e".into(),
            name: "e".into(),
            variables: [
                ("base".to_owned(), "wss://socket.example".to_owned()),
                ("token".to_owned(), "abc".to_owned()),
                ("tenant".to_owned(), "acme".to_owned()),
            ]
            .into(),
            secret_keys: Default::default(),
            is_active: true,
        };
        let mut request =
            rustman_core::domain::collection::SavedRequest::new_in("c".into(), "r".into());
        request.url = "{{base}}/events".into();
        request
            .headers
            .push(rustman_core::domain::request::KeyValue {
                id: "h".into(),
                key: "X-Tenant".into(),
                value: "{{tenant}}".into(),
                enabled: true,
            });
        request.auth_type = AuthType::Bearer;
        request.bearer_token = "{{token}}".into();
        let request: rustman_core::domain::model::Request = request.into();
        let globals = rustman_core::variables::Variables::default();
        let mut context = VariableContext::new(Some(&environment), None, &globals);
        let (resolved, issues) = request.resolve_with(&mut context);
        let (url, headers) = prepare(&resolved, issues, &[]).unwrap();
        assert_eq!(url, "wss://socket.example/events");
        assert!(headers.contains(&("X-Tenant".into(), "acme".into())));
        assert!(headers.contains(&("Authorization".into(), "Bearer abc".into())));
    }

    #[test]
    fn unsupported_websocket_auth_is_an_explicit_error() {
        let environment = AppEnvironment {
            id: "e".into(),
            name: "e".into(),
            variables: Default::default(),
            secret_keys: Default::default(),
            is_active: true,
        };
        let mut request =
            rustman_core::domain::collection::SavedRequest::new_in("c".into(), "r".into());
        request.url = "wss://socket.example/events".into();
        request.auth_type = AuthType::Digest;
        let request: rustman_core::domain::model::Request = request.into();
        let globals = rustman_core::variables::Variables::default();
        let mut context = VariableContext::new(Some(&environment), None, &globals);
        let (resolved, issues) = request.resolve_with(&mut context);
        let error = prepare(&resolved, issues, &[]).unwrap_err();
        assert!(error.contains("not available for WebSockets"), "{error}");
    }

    #[test]
    fn undefined_websocket_variables_block_the_handshake() {
        let environment = AppEnvironment {
            id: "e".into(),
            name: "e".into(),
            variables: Default::default(),
            secret_keys: Default::default(),
            is_active: true,
        };
        let mut request =
            rustman_core::domain::collection::SavedRequest::new_in("c".into(), "r".into());
        request.url = "wss://socket.example/{{missing}}".into();
        let request: rustman_core::domain::model::Request = request.into();
        let globals = rustman_core::variables::Variables::default();
        let mut context = VariableContext::new(Some(&environment), None, &globals);
        let (resolved, issues) = request.resolve_with(&mut context);
        let error = prepare(&resolved, issues, &[]).unwrap_err();
        assert!(error.contains("undefined variable"), "{error}");
    }

    #[test]
    fn websocket_cookie_matching_respects_scheme_domain_path_and_host_only() {
        let cookies = vec![
            cookie("sid", "secure", "socket.example", "/events", true, true),
            cookie("sid", "plain", "socket.example", "/events", false, true),
            cookie(
                "sid",
                "wrong-path",
                "socket.example",
                "/private",
                false,
                true,
            ),
            cookie("sid", "parent-host-only", "example", "/events", false, true),
            cookie("sid", "domain", "example", "/events", false, false),
        ];
        assert_eq!(
            cookie_header_for_url(&cookies, "wss://socket.example/events").unwrap(),
            Some("sid=secure; sid=plain; sid=domain".to_owned())
        );
        assert_eq!(
            cookie_header_for_url(&cookies, "ws://socket.example/events").unwrap(),
            Some("sid=plain; sid=domain".to_owned())
        );
    }

    fn cookie(
        name: &str,
        value: &str,
        domain: &str,
        path: &str,
        secure: bool,
        host_only: bool,
    ) -> CookieRecord {
        CookieRecord {
            domain: domain.into(),
            path: path.into(),
            name: name.into(),
            value: value.into(),
            secure,
            http_only: false,
            host_only,
            expires: None,
            session: true,
            same_site: None,
            raw: String::new(),
        }
    }
}

use iced::widget::{button, column, container, row, text, text_input};
use iced::{Element, Length};

use crate::app::AppState;
use crate::message::{Message, SettingsMsg};
use crate::ui::components::{Surface, field};
use crate::ui::theme::{
    CONTROL_MD, MONO, RADIUS_SM, SPACE_MD, SPACE_XL, SPACE_XS, TEXT_SM, Tokens,
};

use super::{rows, section, setting_row, switch};

const PORT_FIELD: f32 = 90.0;

pub fn view<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let port = text_input("7799", &state.mcp_http_port_text)
        .on_input(|value| Message::Settings(SettingsMsg::McpHttpPortChanged(value)))
        .size(TEXT_SM)
        .padding([SPACE_XS + 1.0, SPACE_MD])
        .width(PORT_FIELD)
        .style(move |_, status| field::field_on(t, status, Surface::Raised));
    let denied = text_input("internal.corp, 10.0.0.8", &state.mcp_denied_hosts_text)
        .on_input(|value| Message::Settings(SettingsMsg::McpDeniedHostsChanged(value)))
        .size(TEXT_SM)
        .padding([SPACE_XS + 1.0, SPACE_MD])
        .width(Length::Fill)
        .style(move |_, status| field::field_on(t, status, Surface::Raised));
    let permission = row![
        permission_button(state, "Read only", "read_only"),
        permission_button(state, "Read write", "read_write"),
        permission_button(state, "Full access", "full_access"),
    ]
    .spacing(SPACE_XS);
    let status = if let Some(error) = &state.mcp_status {
        format!("Not running: {error}")
    } else if state.mcp_ipc.is_some() {
        let calls = state.mcp_ipc.as_ref().map_or(0, |feed| feed.calls());
        format!("Local socket running · {calls} calls served this session")
    } else {
        "Local socket stopped".to_owned()
    };
    let log = state
        .mcp_ipc
        .as_ref()
        .map(crate::app::ipc::IpcFeed::recent)
        .unwrap_or_default();
    let log_text = if log.is_empty() {
        "No MCP calls yet.".to_owned()
    } else {
        log.join("\n")
    };
    let clients = state
        .mcp_ipc
        .as_ref()
        .map(crate::app::ipc::IpcFeed::clients)
        .unwrap_or_default();
    let clients_text = if clients.is_empty() {
        "No clients connected.".to_owned()
    } else {
        clients
            .into_iter()
            .map(|(name, count)| {
                if count == 1 {
                    name
                } else {
                    format!("{name} ({count} connections)")
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    column![
        rows(
            t,
            vec![
                setting_row(
                    t,
                    "Enable MCP",
                    "Let Codex, Claude Code, Cursor and other MCP hosts drive this workspace over the local socket. Off stops the bridge: a STDIO server can't reach a running window, so it only works headless while the GUI is closed.",
                    switch(t, state.mcp_enabled, Message::Settings(SettingsMsg::McpEnabledToggled(!state.mcp_enabled))),
                ),
                setting_row(
                    t,
                    "Tool permission",
                    "Read only inspects; Read write also edits and sends; Full access may reveal secrets and delete confirmed data.",
                    permission,
                ),
                setting_row(
                    t,
                    "Streamable HTTP",
                    "Also serve MCP over localhost, for clients that connect by URL. The port is used by rustman-mcp --http.",
                    row![
                        switch(t, state.mcp_http_enabled, Message::Settings(SettingsMsg::McpHttpToggled(!state.mcp_http_enabled))),
                        container(port).height(CONTROL_MD).center_y(CONTROL_MD),
                    ]
                    .spacing(SPACE_MD)
                    .align_y(iced::Alignment::Center),
                ),
                setting_row(
                    t,
                    "Network access",
                    "Private covers loopback and LAN addresses; public covers everything else. Hosts listed here are always refused, and redirects are checked too.",
                    column![
                        row![
                            switch(t, state.mcp_allow_private, Message::Settings(SettingsMsg::McpAllowPrivateToggled(!state.mcp_allow_private))),
                            text("Allow private").size(TEXT_SM),
                            switch(t, state.mcp_allow_public, Message::Settings(SettingsMsg::McpAllowPublicToggled(!state.mcp_allow_public))),
                            text("Allow public").size(TEXT_SM),
                        ]
                        .spacing(SPACE_MD)
                        .align_y(iced::Alignment::Center),
                        denied,
                    ]
                    .spacing(SPACE_XS),
                ),
            ],
        ),
        section(
            t,
            "Client configuration",
            "Paste this into the MCP host's configuration. The host launches rustman-mcp, which connects to this window; it never opens a second writer.",
            button(text("Copy MCP configuration").size(TEXT_SM))
                .on_press(Message::Settings(SettingsMsg::McpCopyConfig))
                .padding([SPACE_XS + 2.0, SPACE_MD])
                .style(move |_, _| button::Style {
                    background: Some(iced::Background::Color(t.accent_fill)),
                    text_color: t.accent_text,
                    border: iced::Border { radius: RADIUS_SM.into(), ..Default::default() },
                    ..Default::default()
                }),
        ),
        section(
            t,
            "Status and calls",
            "The last requests this window served to MCP clients.",
            column![
                text(status).size(TEXT_SM).color(t.on_raised.text_muted),
                text(clients_text)
                    .size(TEXT_SM)
                    .font(MONO)
                    .color(t.on_raised.text_muted),
                container(
                    text(log_text)
                        .size(TEXT_SM)
                        .font(MONO)
                        .color(t.text)
                )
                .width(Length::Fill)
                .padding(SPACE_MD)
                .style(move |_| container::Style {
                    background: Some(iced::Background::Color(t.surface)),
                    border: iced::Border {
                        color: t.on_raised.border,
                        width: 1.0,
                        radius: RADIUS_SM.into(),
                    },
                    ..Default::default()
                }),
            ]
            .spacing(SPACE_MD),
        ),
    ]
    .spacing(SPACE_XL)
    .into()
}

fn permission_button<'a>(
    state: &AppState,
    label: &'static str,
    mode: &'static str,
) -> Element<'a, Message> {
    let selected = state.mcp_permission_mode == mode;
    let t = state.tokens();
    button(text(label).size(TEXT_SM))
        .on_press(Message::Settings(SettingsMsg::McpPermissionChanged(
            mode.to_owned(),
        )))
        .padding([SPACE_XS + 2.0, SPACE_MD])
        .style(move |_, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: Some(iced::Background::Color(if selected {
                    t.accent_fill
                } else if hovered {
                    t.on_raised.hover
                } else {
                    t.surface
                })),
                text_color: if selected { t.accent_text } else { t.text },
                border: iced::Border {
                    color: t.on_raised.border,
                    width: 1.0,
                    radius: RADIUS_SM.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

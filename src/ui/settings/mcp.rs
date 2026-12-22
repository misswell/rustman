use iced::widget::{button, column, container, row, text, text_input};
use iced::{Element, Length};

use crate::app::AppState;
use crate::message::{Message, SettingsMsg};
use crate::ui::components::{Surface, field};
use crate::ui::theme::{
    CONTROL_MD, MONO, RADIUS_SM, SPACE_MD, SPACE_XL, SPACE_XS, Tokens, text_sm,
};
use crate::ui::widgets::shortcut_guard::guard_input;

use super::{rows, section, setting_row, switch};

const PORT_FIELD: f32 = 90.0;

pub fn view<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let port = guard_input(
        text_input("7799", &state.mcp_http_port_text)
            .on_input(|value| Message::Settings(SettingsMsg::McpHttpPortChanged(value)))
            .on_submit(Message::Settings(SettingsMsg::McpHttpPortApplied))
            .size(text_sm())
            .padding([SPACE_XS + 1.0, SPACE_MD])
            .width(PORT_FIELD)
            .style(move |_, status| field::field_on(t, status, Surface::Raised)),
    );
    let denied = guard_input(
        text_input("internal.corp, 10.0.0.8", &state.mcp_denied_hosts_text)
            .on_input(|value| Message::Settings(SettingsMsg::McpDeniedHostsChanged(value)))
            .size(text_sm())
            .padding([SPACE_XS + 1.0, SPACE_MD])
            .width(Length::Fill)
            .style(move |_, status| field::field_on(t, status, Surface::Raised)),
    );
    let permission = row![
        permission_button(state, t.tr("Read only", "只读"), "read_only"),
        permission_button(state, t.tr("Read write", "读写"), "read_write"),
        permission_button(state, t.tr("Full access", "完全访问"), "full_access"),
    ]
    .spacing(SPACE_XS);
    let socket_status = if !state.mcp_enabled {
        t.tr("Local socket disabled", "本地套接字已禁用").to_owned()
    } else if let Some(error) = &state.mcp_status {
        format!(
            "{} {error}",
            t.tr("Local socket failed.", "本地套接字启动失败。")
        )
    } else if let Some(feed) = &state.mcp_ipc {
        let calls = feed.calls();
        if state.language.is_english() {
            format!("Local socket running · {calls} calls served this session")
        } else {
            format!("本地套接字正在运行 · 本次会话已处理 {calls} 次调用")
        }
    } else {
        t.tr("Local socket stopped", "本地套接字已停止").to_owned()
    };
    let http_status = if let Some(error) = &state.mcp_http_error {
        format!("{} {error}", t.tr("HTTP error.", "HTTP 错误。"))
    } else if let Some(port) = state.mcp_http_port_active {
        format!(
            "{} http://127.0.0.1:{port}/mcp",
            t.tr("Listening at", "监听地址")
        )
    } else if state.mcp_http_startup.is_some() {
        t.tr("Starting Streamable HTTP…", "正在启动 Streamable HTTP…")
            .to_owned()
    } else {
        t.tr("Streamable HTTP stopped", "Streamable HTTP 已停止")
            .to_owned()
    };
    let log = state
        .mcp_ipc
        .as_ref()
        .map(crate::app::ipc::IpcFeed::recent)
        .unwrap_or_default();
    let log_text = if log.is_empty() {
        t.tr("No MCP calls yet.", "尚无 MCP 调用。").to_owned()
    } else {
        log.join("\n")
    };
    let clients = state
        .mcp_ipc
        .as_ref()
        .map(crate::app::ipc::IpcFeed::clients)
        .unwrap_or_default();
    let clients_text = if clients.is_empty() {
        t.tr("No clients connected.", "当前没有客户端连接。")
            .to_owned()
    } else {
        clients
            .into_iter()
            .map(|(name, count)| {
                if count == 1 {
                    name
                } else {
                    format!("{name} ({count} {})", t.tr("connections", "个连接"))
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
                    t.tr("Enable MCP", "启用 MCP"),
                    t.tr("Let MCP clients connect to this workspace over a local socket while RustmanX is open.", "RustmanX 打开时，允许 MCP 客户端通过本地套接字连接此工作区。"),
                    switch(t, state.mcp_enabled, Message::Settings(SettingsMsg::McpEnabledToggled(!state.mcp_enabled))),
                ),
                setting_row(
                    t,
                    t.tr("Tool permission", "工具权限"),
                    t.tr("Read only allows inspection. Read write also allows edits and sends. Full access can reveal credentials and delete confirmed data.", "只读允许查看。读写也允许编辑和发送请求。完全访问可以读取凭据，并删除已确认的数据。"),
                    permission,
                ),
                setting_row(
                    t,
                    "Streamable HTTP",
                    t.tr("Serve MCP at a local URL. Press Enter in the port field to apply changes. HTTP clients use the bearer token in the workspace's ipc.token file.", "通过本机 URL 提供 MCP 服务。在端口输入框按回车应用修改。HTTP 客户端使用工作区 ipc.token 文件中的令牌。"),
                    row![
                        switch(t, state.mcp_http_enabled, Message::Settings(SettingsMsg::McpHttpToggled(!state.mcp_http_enabled))),
                        container(port).height(CONTROL_MD).center_y(CONTROL_MD),
                    ]
                    .spacing(SPACE_MD)
                    .align_y(iced::Alignment::Center),
                ),
                setting_row(
                    t,
                    t.tr("Network access", "网络访问"),
                    t.tr("Private covers loopback and LAN addresses. The deny list applies to all requests, including redirects.", "私有网络包括本机回环及局域网地址。拒绝列表适用于所有请求，包括重定向。"),
                    column![
                        row![
                            switch(t, state.mcp_allow_private, Message::Settings(SettingsMsg::McpAllowPrivateToggled(!state.mcp_allow_private))),
                            text(t.tr("Allow private", "允许私有网络")).size(text_sm()),
                            switch(t, state.mcp_allow_public, Message::Settings(SettingsMsg::McpAllowPublicToggled(!state.mcp_allow_public))),
                            text(t.tr("Allow public", "允许公共网络")).size(text_sm()),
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
            t.tr("Client configuration", "客户端配置"),
            t.tr("For clients that accept mcpServers JSON. This command starts rustman-mcp and connects to the open RustmanX window.", "适用于接受 mcpServers JSON 的客户端。该命令会启动 rustman-mcp 并连接到已打开的 RustmanX 窗口。"),
            button(text(t.tr("Copy JSON configuration", "复制 JSON 配置")).size(text_sm()))
                .on_press(Message::Settings(SettingsMsg::McpCopyConfig))
                .padding([SPACE_XS + 2.0, SPACE_MD])
                .style(move |_, _| button::Style {
                    background: Some(iced::Background::Color(t.accent_fill)),
                    text_color: t.on_accent,
                    border: iced::Border { radius: RADIUS_SM.into(), ..Default::default() },
                    ..Default::default()
                }),
        ),
        section(
            t,
            t.tr("Status and calls", "状态与调用"),
            t.tr("Recent calls served by this window.", "此窗口最近处理的 MCP 调用。"),
            column![
                text(socket_status).size(text_sm()).color(t.on_raised.text_muted),
                text(http_status).size(text_sm()).color(t.on_raised.text_muted),
                text(clients_text)
                    .size(text_sm())
                    .font(MONO)
                    .color(t.on_raised.text_muted),
                container(
                    text(log_text)
                        .size(text_sm())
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
    button(text(label).size(text_sm()))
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
                text_color: if selected { t.on_accent } else { t.text },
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

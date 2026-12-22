use std::fmt;
use std::time::SystemTime;

use iced::widget::{Column, TextInput, column, pick_list, row, text, text_input};
use iced::{Alignment, Element, Length};
use rustman_service::oauth::{ClientAuth, OAuthGrant, Pkce};
use rustman_service::{OAuthProfile, OAuthStatus};

use crate::app::AppState;
use crate::message::{Message, SettingsMsg};
use crate::state::oauth::{
    ClientSecret, CodeEdit, Feedback, OAuthMsg, OAuthSettings, Operation, ProfileEdit,
};
use crate::ui::components::button::{Size, Variant, button_on};
use crate::ui::components::{Surface, field};
use crate::ui::styles;
use crate::ui::theme::{SPACE_LG, SPACE_MD, SPACE_XL, SPACE_XS, Tokens, text_sm};
use crate::ui::widgets::shortcut_guard::guard_input;

#[derive(Clone)]
pub(crate) struct ProfileChoice {
    pub id: String,
    label: String,
}

impl ProfileChoice {
    pub fn options(profiles: &[OAuthProfile], t: &Tokens) -> Vec<Self> {
        profiles
            .iter()
            .map(|profile| Self {
                id: profile.id.clone(),
                label: if profile.name.trim().is_empty() {
                    t.tr("Untitled profile", "未命名配置").to_owned()
                } else {
                    profile.name.clone()
                },
            })
            .collect()
    }

    pub fn none(t: &Tokens) -> Self {
        Self {
            id: String::new(),
            label: t.tr("No profile selected", "未选择配置").to_owned(),
        }
    }
}

impl PartialEq for ProfileChoice {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl fmt::Display for ProfileChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

#[derive(Clone, PartialEq)]
struct Choice<T>(T, &'static str);

impl<T> fmt::Display for Choice<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.1)
    }
}

pub(super) fn view<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let oauth = &state.oauth;
    let writable = state.oauth_profiles_writable();
    let busy = oauth.pending.is_some();
    let dirty = oauth.has_edits();
    let can_switch = !busy && !dirty;
    let choices = ProfileChoice::options(&oauth.profiles, t);
    let selected = oauth
        .draft
        .as_ref()
        .and_then(|draft| choices.iter().find(|choice| choice.id == draft.id))
        .cloned();

    let picker: Element<Message> = if can_switch {
        pick_list(choices, selected, |choice| {
            message(OAuthMsg::Select(choice.id))
        })
        .placeholder(t.tr("Local OAuth profiles", "本地 OAuth 配置"))
        .text_size(text_sm())
        .padding([5, 10])
        .style(styles::pick_list)
        .width(Length::Fill)
        .into()
    } else {
        text(selected.map_or_else(
            || t.tr("New profile", "新配置").to_owned(),
            |choice| choice.label,
        ))
        .size(text_sm())
        .color(t.text)
        .width(Length::Fill)
        .into()
    };
    let mut content = column![
        row![
            picker,
            action(
                t,
                t.tr("Add profile", "添加配置"),
                Variant::Secondary,
                (can_switch && writable).then_some(OAuthMsg::Add)
            ),
        ]
        .spacing(SPACE_MD)
        .align_y(Alignment::Center)
    ]
    .spacing(SPACE_XL)
    .width(Length::Fill);
    if !writable {
        content = content.push(
            text(t.tr(
                "OAuth profiles are read-only in this window.",
                "此窗口中的 OAuth 配置为只读。",
            ))
            .size(text_sm())
            .color(t.on_raised.text_muted),
        );
    }
    let Some(draft) = &oauth.draft else {
        return content.into();
    };

    let can_edit = writable && !busy;
    let can_operate = can_switch && state.service.is_some();
    content = content.push(profile_fields(t, draft, can_edit));
    if dirty {
        content = content.push(
            row![
                action(
                    t,
                    t.tr("Save profile", "保存配置"),
                    Variant::Primary,
                    (can_edit && !draft.name.trim().is_empty()).then_some(OAuthMsg::Save),
                ),
                action(
                    t,
                    t.tr("Discard changes", "放弃更改"),
                    Variant::Secondary,
                    (!busy).then_some(OAuthMsg::Discard)
                ),
            ]
            .spacing(SPACE_MD),
        );
    }
    if oauth.saved_profile().is_some() {
        if draft.config.client_auth != ClientAuth::None {
            let enabled = can_operate && writable;
            let secret =
                input(t, t.tr("Client secret", "客户端密钥"), &oauth.secret.0).secure(true);
            let secret = guard_input(if enabled {
                secret.on_input(|s| message(OAuthMsg::SecretChanged(ClientSecret(s))))
            } else {
                secret
            });
            content = content.push(
                row![
                    secret,
                    action(
                        t,
                        t.tr("Save secret", "保存密钥"),
                        Variant::Secondary,
                        (enabled && !oauth.secret.0.is_empty())
                            .then_some(OAuthMsg::Start(Operation::SaveSecret)),
                    ),
                ]
                .spacing(SPACE_MD)
                .align_y(Alignment::Center),
            );
        }
        content = content.push(account(t, oauth, can_operate, writable));
    }
    content.into()
}

fn profile_fields<'a>(
    t: &'static Tokens,
    profile: &'a OAuthProfile,
    enabled: bool,
) -> Column<'a, Message> {
    let config = &profile.config;
    let credentials = config.grant == OAuthGrant::ClientCredentials;
    let grant = [
        Choice(false, t.tr("Authorization code", "授权码")),
        Choice(true, t.tr("Client credentials", "客户端凭据")),
    ];
    let method = [
        Choice(
            ClientAuth::None,
            t.tr("None (public client)", "无（公开客户端）"),
        ),
        Choice(ClientAuth::Basic, t.tr("HTTP Basic", "HTTP Basic")),
        Choice(ClientAuth::Form, t.tr("Form body", "表单请求体")),
    ];
    let name = edit_input(
        t,
        t.tr("Profile name", "配置名称"),
        &profile.name,
        enabled,
        ProfileEdit::Name,
    );
    let origin = edit_input(
        t,
        "https://api.example.com",
        &profile.resource_origin,
        enabled,
        ProfileEdit::ResourceOrigin,
    );
    let token = edit_input(
        t,
        "https://provider.example.com/token",
        &config.token_url,
        enabled,
        ProfileEdit::TokenUrl,
    );
    let client = edit_input(
        t,
        t.tr("Client ID", "客户端 ID"),
        &config.client_id,
        enabled,
        ProfileEdit::ClientId,
    );
    let scope = edit_input(
        t,
        t.tr("Space-separated scopes", "用空格分隔权限范围"),
        &config.scope,
        enabled,
        ProfileEdit::Scope,
    );
    let audience = edit_input(
        t,
        t.tr("Optional", "可选"),
        &config.audience,
        enabled,
        ProfileEdit::Audience,
    );
    let mut fields = column![
        labeled(t, t.tr("Name", "名称"), name),
        labeled(
            t,
            t.tr("Grant type", "授权类型"),
            select(&grant, credentials, enabled, ProfileEdit::ClientCredentials)
        ),
        labeled(t, t.tr("Resource origin", "资源源站"), origin),
        labeled(t, t.tr("Token endpoint", "令牌端点"), token),
        labeled(t, t.tr("Client ID", "客户端 ID"), client),
        labeled(
            t,
            t.tr("Client authentication", "客户端认证"),
            select(
                if credentials { &method[1..] } else { &method },
                config.client_auth,
                enabled,
                ProfileEdit::ClientAuth
            ),
        ),
        row![
            labeled(t, t.tr("Scope", "权限范围"), scope),
            labeled(t, t.tr("Audience", "受众"), audience)
        ]
        .spacing(SPACE_LG),
    ]
    .spacing(SPACE_LG);
    if let OAuthGrant::AuthorizationCode {
        authorization_url,
        redirect_uri,
        pkce,
        authorization_params,
    } = &config.grant
    {
        let url = edit_input(
            t,
            "https://provider.example.com/authorize",
            authorization_url,
            enabled,
            |s| ProfileEdit::Code(CodeEdit::AuthorizationUrl(s)),
        );
        let redirect = edit_input(
            t,
            "http://127.0.0.1:53682/callback",
            redirect_uri,
            enabled,
            |s| ProfileEdit::Code(CodeEdit::RedirectUri(s)),
        );
        let methods = [
            Choice(Pkce::S256, "S256"),
            Choice(Pkce::Disabled, t.tr("Disabled", "关闭")),
        ];
        fields = fields
            .push(labeled(t, t.tr("Authorization endpoint", "授权端点"), url))
            .push(labeled(
                t,
                t.tr("Numeric loopback redirect URI", "数字回环地址重定向 URI"),
                redirect,
            ))
            .push(labeled(
                t,
                "PKCE",
                select(&methods, *pkce, enabled, |value| {
                    ProfileEdit::Code(CodeEdit::Pkce(value))
                }),
            ))
            .push(parameters(t, authorization_params, enabled));
    }
    fields
}

fn parameters<'a>(
    t: &'static Tokens,
    params: &'a [(String, String)],
    enabled: bool,
) -> Element<'a, Message> {
    let title = text(t.tr("Custom authorization parameters", "自定义授权参数"))
        .size(text_sm())
        .color(t.on_raised.text_muted);
    let add = action(
        t,
        t.tr("Add parameter", "添加参数"),
        Variant::Secondary,
        enabled.then_some(OAuthMsg::Edit(ProfileEdit::Code(CodeEdit::AddParam))),
    );
    let mut rows = column![
        row![title.width(Length::Fill), add]
            .spacing(SPACE_MD)
            .align_y(Alignment::Center)
    ]
    .spacing(SPACE_XS);
    for (index, (key, value)) in params.iter().enumerate() {
        let key = edit_input(t, t.tr("Name", "名称"), key, enabled, move |s| {
            ProfileEdit::Code(CodeEdit::ParamName(index, s))
        });
        let value = edit_input(t, t.tr("Value", "值"), value, enabled, move |s| {
            ProfileEdit::Code(CodeEdit::ParamValue(index, s))
        });
        let remove = action(
            t,
            t.tr("Remove", "移除"),
            Variant::Ghost,
            enabled.then_some(OAuthMsg::Edit(ProfileEdit::Code(CodeEdit::RemoveParam(
                index,
            )))),
        );
        rows = rows.push(
            row![key, value, remove]
                .spacing(SPACE_MD)
                .align_y(Alignment::Center),
        );
    }
    rows.into()
}

fn account<'a>(
    t: &'static Tokens,
    oauth: &'a OAuthSettings,
    enabled: bool,
    writable: bool,
) -> Element<'a, Message> {
    let mut content = column![].spacing(SPACE_MD);
    let button = |en, zh, variant, operation| {
        let allowed = enabled && (writable || operation == Operation::CheckStatus);
        action(
            t,
            t.tr(en, zh),
            variant,
            allowed.then_some(OAuthMsg::Start(operation)),
        )
    };
    if let Some(job) = &oauth.pending {
        let label = match job.operation {
            Operation::Authorize => t.tr("Authorizing…", "正在授权…"),
            Operation::Refresh => t.tr("Refreshing…", "正在刷新…"),
            Operation::Forget => t.tr("Clearing credentials…", "正在清除凭据…"),
            Operation::CheckStatus => t.tr("Checking status…", "正在检查状态…"),
            Operation::SaveSecret => t.tr("Saving secret…", "正在保存密钥…"),
        };
        let mut progress = row![text(label).size(text_sm()).color(t.on_raised.text_muted)]
            .spacing(SPACE_MD)
            .align_y(Alignment::Center);
        if let Some(cancel) = &job.cancel {
            let cancelling = cancel.is_cancelled();
            let label = if cancelling {
                t.tr("Cancelling…", "正在取消…")
            } else {
                t.tr("Cancel", "取消")
            };
            progress = progress.push(action(
                t,
                label,
                Variant::Secondary,
                (!cancelling).then_some(OAuthMsg::Cancel),
            ));
        }
        content = content.push(progress);
    } else {
        content = content.push(
            row![
                button("Authorize", "授权", Variant::Primary, Operation::Authorize),
                button("Refresh", "刷新", Variant::Secondary, Operation::Refresh),
                button("Forget", "清除凭据", Variant::Secondary, Operation::Forget),
                button(
                    "Check status",
                    "检查状态",
                    Variant::Ghost,
                    Operation::CheckStatus
                ),
            ]
            .spacing(SPACE_MD),
        );
    }
    if let Some(status) = oauth.status {
        content = content.push(status_line(t, status));
    }
    let muted = t.on_raised.text_muted;
    if let Some(feedback) = &oauth.feedback {
        let (label, color) = match feedback {
            Feedback::SecretSaved => (t.tr("Client secret saved", "客户端密钥已保存"), muted),
            Feedback::Forgotten => (t.tr("OAuth credentials cleared", "OAuth 凭据已清除"), muted),
            Feedback::Cancelled => (t.tr("Authorization cancelled", "授权已取消"), muted),
            Feedback::Error(_) => (
                t.tr("OAuth operation failed", "OAuth 操作失败"),
                t.on_raised.status.error,
            ),
        };
        content = content.push(text(label).size(text_sm()).color(color));
        if let Feedback::Error(error) = feedback {
            // OAuth service errors describe the failure without endpoint or token data.
            content = content.push(text(error.to_string()).size(text_sm()).color(muted));
        }
    }
    content.into()
}

fn status_line(t: &Tokens, status: OAuthStatus) -> Element<'static, Message> {
    let expired = status
        .expires_at
        .is_some_and(|expiry| expiry <= SystemTime::now())
        || (status.expires_at.is_some() && !status.has_access_token);
    let access = if expired {
        t.tr("Access token expired", "访问令牌已过期")
    } else if status.has_access_token {
        t.tr("Access token usable", "访问令牌可用")
    } else {
        t.tr("No access token", "无访问令牌")
    };
    let refresh = if status.has_saved_refresh {
        t.tr("Refresh token saved", "刷新令牌已保存")
    } else {
        t.tr("No saved refresh token", "无已保存的刷新令牌")
    };
    row![
        text(access).size(text_sm()).color(t.on_raised.text_muted),
        text(refresh).size(text_sm()).color(t.on_raised.text_muted),
    ]
    .spacing(SPACE_XL)
    .into()
}

fn message(msg: OAuthMsg) -> Message {
    Message::Settings(SettingsMsg::OAuth(msg))
}

fn action(
    t: &'static Tokens,
    label: &'static str,
    variant: Variant,
    msg: Option<OAuthMsg>,
) -> Element<'static, Message> {
    button_on(t, Surface::Raised, label, variant, Size::Compact)
        .on_press_maybe(msg.map(message))
        .into()
}

fn input<'a>(t: &'static Tokens, placeholder: &str, value: &str) -> TextInput<'a, Message> {
    text_input(placeholder, value)
        .size(text_sm())
        .padding([SPACE_XS + 1.0, SPACE_MD])
        .width(Length::Fill)
        .style(move |_, status| field::field_on(t, status, Surface::Raised))
}

fn edit_input<'a>(
    t: &'static Tokens,
    placeholder: &str,
    value: &str,
    enabled: bool,
    edit: impl Fn(String) -> ProfileEdit + 'a,
) -> Element<'a, Message> {
    let field = input(t, placeholder, value);
    guard_input(if enabled {
        field.on_input(move |value| message(OAuthMsg::Edit(edit(value))))
    } else {
        field
    })
}

fn labeled<'a>(
    t: &Tokens,
    label: &'static str,
    field: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    column![
        text(label).size(text_sm()).color(t.on_raised.text_muted),
        field.into()
    ]
    .width(Length::Fill)
    .spacing(SPACE_XS)
    .into()
}

fn select<T: Clone + PartialEq + 'static>(
    options: &[Choice<T>],
    selected: T,
    enabled: bool,
    edit: impl Fn(T) -> ProfileEdit + 'static,
) -> Element<'static, Message> {
    let selected = options.iter().find(|choice| choice.0 == selected).cloned();
    if enabled {
        pick_list(options.to_vec(), selected, move |choice| {
            message(OAuthMsg::Edit(edit(choice.0)))
        })
        .text_size(text_sm())
        .padding([5, 10])
        .style(styles::pick_list)
        .width(Length::Fill)
        .into()
    } else {
        text(selected.map_or("", |choice| choice.1))
            .size(text_sm())
            .color(crate::ui::theme::Palette::text_muted())
            .into()
    }
}

use iced::{
    Alignment, Element, Length,
    widget::{Space, button, column, container, pick_list, row, text, text_input},
};

use crate::ui::widgets::shortcut_guard::guard_input;
use crate::{
    domain::request::AuthType,
    message::{AwsSigV4Field, Message, RequestMsg, SettingsMsg},
    state::oauth::OAuthMsg,
    state::tabs::RequestTabState,
    ui::{
        icons::{self, eye, eye_closed},
        settings::oauth::ProfileChoice,
        styles::{self, tip},
        theme::{ICON_SM, Palette, text_caption, text_md, text_sm},
    },
};

use rustman_service::OAuthProfile;

/// Width of the label column, so every field lines up.
const LABEL_WIDTH: f32 = 96.0;

/// A pick-list entry: the stored id (`AuthType::as_str`, what
/// `AuthTypeChanged` parses) plus the label people read. The list used to
/// show the raw ids — "apikey", "jwt-user" — straight from the enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Choice {
    id: &'static str,
    label: &'static str,
}

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label)
    }
}

const AUTH_TYPES: &[Choice] = &[
    Choice {
        id: "none",
        label: "No Auth",
    },
    Choice {
        id: "bearer",
        label: "Bearer Token",
    },
    Choice {
        id: "basic",
        label: "Basic Auth",
    },
    Choice {
        id: "digest",
        label: "Digest Auth",
    },
    Choice {
        id: "ntlm",
        label: "NTLM",
    },
    Choice {
        id: "apikey",
        label: "API Key",
    },
    Choice {
        id: "oauth1",
        label: "OAuth 1.0",
    },
    Choice {
        id: "oauth2",
        label: "OAuth 2.0",
    },
    Choice {
        id: "aws-sigv4",
        label: "AWS Signature V4",
    },
    Choice {
        id: "jwt-user",
        label: "JWT (HS256)",
    },
    Choice {
        id: "cookie",
        label: "Cookie",
    },
];

const KEY_LOCATIONS: &[Choice] = &[
    Choice {
        id: "header",
        label: "Header",
    },
    Choice {
        id: "query",
        label: "Query Params",
    },
];

fn choice(list: &[Choice], id: &str) -> Option<Choice> {
    list.iter().copied().find(|c| c.id == id)
}

fn localized_choices(list: &[Choice]) -> Vec<Choice> {
    let t = Palette::tokens();
    list.iter()
        .map(|c| Choice {
            id: c.id,
            label: match c.label {
                "No Auth" => t.tr("No Auth", "无认证"),
                "Bearer Token" => t.tr("Bearer Token", "Bearer 令牌"),
                "Basic Auth" => t.tr("Basic Auth", "Basic 认证"),
                "Digest Auth" => t.tr("Digest Auth", "Digest 认证"),
                "Header" => t.tr("Header", "请求头"),
                "Query Params" => t.tr("Query Params", "查询参数"),
                _ => c.label,
            },
        })
        .collect()
}

pub fn view<'a>(tab: &'a RequestTabState, profiles: &[OAuthProfile]) -> Element<'a, Message> {
    let t = Palette::tokens();
    let auth_types = localized_choices(AUTH_TYPES);
    let key_locations = localized_choices(KEY_LOCATIONS);
    let type_picker = row![
        field_label(t.tr("Type", "类型")),
        pick_list(
            auth_types.clone(),
            choice(&auth_types, tab.auth_type.as_str()),
            |c: Choice| Message::Request(RequestMsg::AuthTypeChanged(c.id.to_owned()))
        )
        .text_size(text_sm())
        .padding([5, 10])
        .style(styles::pick_list)
        .width(180),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let fields: Element<Message> =
        match &tab.auth_type {
            AuthType::Bearer => column![
                labeled_input(
                    "Token",
                    t.tr("Paste a token", "粘贴令牌"),
                    &tab.bearer_token,
                    |s| { Message::Request(RequestMsg::BearerTokenChanged(s)) }
                ),
                hint(t.tr(
                    "Sent as  Authorization: Bearer <token>",
                    "作为 Authorization: Bearer <token> 发送"
                )),
            ]
            .spacing(6)
            .into(),

            AuthType::Basic => {
                let (eye_icon, eye_tip) = if tab.show_basic_pass {
                    (eye_closed(), t.tr("Hide password", "隐藏密码"))
                } else {
                    (eye(), t.tr("Show password", "显示密码"))
                };

                column![
                    labeled_input(
                        t.tr("Username", "用户名"),
                        t.tr("Username", "用户名"),
                        &tab.basic_user,
                        |s| { Message::Request(RequestMsg::BasicUserChanged(s)) }
                    ),
                    row![
                        labeled_input_secure(
                            t.tr("Password", "密码"),
                            t.tr("Password", "密码"),
                            &tab.basic_pass,
                            !tab.show_basic_pass,
                            |s| { Message::Request(RequestMsg::BasicPassChanged(s)) }
                        ),
                        tip(
                            button(eye_icon.size(ICON_SM).color(Palette::text_muted()))
                                .on_press_maybe((!tab.basic_pass.is_empty()).then_some(
                                    Message::Request(RequestMsg::ToggleBasicPassVisibility)
                                ))
                                .style(styles::ghost_button)
                                .padding(6),
                            eye_tip,
                        ),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                    hint(t.tr(
                        "Sent as  Authorization: Basic base64(username:password)",
                        "作为 Authorization: Basic base64(username:password) 发送"
                    )),
                ]
                .spacing(6)
                .into()
            }

            AuthType::Digest => {
                let (eye_icon, eye_tip) = if tab.show_digest_pass {
                    (eye_closed(), t.tr("Hide password", "隐藏密码"))
                } else {
                    (eye(), t.tr("Show password", "显示密码"))
                };

                column![
                    labeled_input(
                        t.tr("Username", "用户名"),
                        t.tr("Username", "用户名"),
                        &tab.digest_user,
                        |s| { Message::Request(RequestMsg::DigestUserChanged(s)) }
                    ),
                    row![
                        labeled_input_secure(
                            t.tr("Password", "密码"),
                            t.tr("Password", "密码"),
                            &tab.digest_pass,
                            !tab.show_digest_pass,
                            |s| { Message::Request(RequestMsg::DigestPassChanged(s)) }
                        ),
                        tip(
                            button(eye_icon.size(ICON_SM).color(Palette::text_muted()))
                                .on_press_maybe((!tab.digest_pass.is_empty()).then_some(
                                    Message::Request(RequestMsg::ToggleDigestPassVisibility)
                                ))
                                .style(styles::ghost_button)
                                .padding(6),
                            eye_tip,
                        ),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                    hint(t.tr(
                        "Responds to a server Digest challenge",
                        "响应服务器的 Digest 认证质询"
                    )),
                ]
                .spacing(6)
                .into()
            }

            AuthType::Ntlm => {
                let (eye_icon, eye_tip) = if tab.show_ntlm_pass {
                    (eye_closed(), t.tr("Hide password", "隐藏密码"))
                } else {
                    (eye(), t.tr("Show password", "显示密码"))
                };

                column![
                    labeled_input(
                        t.tr("Username", "用户名"),
                        t.tr("Username", "用户名"),
                        &tab.ntlm_user,
                        |s| Message::Request(RequestMsg::NtlmUserChanged(s)),
                    ),
                    row![
                        labeled_input_secure(
                            t.tr("Password", "密码"),
                            t.tr("Password", "密码"),
                            &tab.ntlm_pass,
                            !tab.show_ntlm_pass,
                            |s| Message::Request(RequestMsg::NtlmPassChanged(s)),
                        ),
                        tip(
                            button(eye_icon.size(ICON_SM).color(Palette::text_muted()))
                                .on_press_maybe((!tab.ntlm_pass.is_empty()).then_some(
                                    Message::Request(RequestMsg::ToggleNtlmPassVisibility),
                                ))
                                .style(styles::ghost_button)
                                .padding(6),
                            eye_tip,
                        ),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                    labeled_input(
                        t.tr("Domain", "域"),
                        t.tr("Optional AD domain", "可选 AD 域"),
                        &tab.ntlm_domain,
                        |s| Message::Request(RequestMsg::NtlmDomainChanged(s)),
                    ),
                    hint(t.tr(
                        "Negotiates NTLM over one HTTP/1.1 connection",
                        "通过单个 HTTP/1.1 连接协商 NTLM",
                    )),
                ]
                .spacing(6)
                .into()
            }

            AuthType::ApiKey => column![
                labeled_input(
                    t.tr("Key", "键"),
                    "e.g. X-API-Key",
                    &tab.api_key_name,
                    |s| { Message::Request(RequestMsg::ApiKeyNameChanged(s)) }
                ),
                labeled_input(
                    t.tr("Value", "值"),
                    t.tr("Paste the key", "粘贴密钥"),
                    &tab.api_key_value,
                    |s| { Message::Request(RequestMsg::ApiKeyValueChanged(s)) }
                ),
                row![
                    field_label(t.tr("Add to", "添加到")),
                    pick_list(
                        key_locations.clone(),
                        choice(&key_locations, tab.api_key_location.as_str()),
                        |c: Choice| Message::Request(RequestMsg::ApiKeyLocationChanged(
                            c.id.to_owned()
                        ))
                    )
                    .text_size(text_sm())
                    .padding([5, 10])
                    .style(styles::pick_list)
                    .width(180),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ]
            .spacing(6)
            .into(),

            AuthType::Cookie => column![
                labeled_input(
                    "Cookie",
                    "name=value; other=value",
                    &tab.cookie_string,
                    |s| { Message::Request(RequestMsg::CookieStringChanged(s)) }
                ),
                hint(t.tr(
                    "Sent as the Cookie header on every request from this tab",
                    "此标签页的每次请求均作为 Cookie 头发送"
                )),
            ]
            .spacing(6)
            .into(),

            AuthType::JwtUser => column![
                labeled_input(
                    t.tr("Subject", "主题"),
                    t.tr("sub claim, e.g. user-42", "sub 声明，例如 user-42"),
                    &tab.jwt_subject,
                    |s| { Message::Request(RequestMsg::JwtSubjectChanged(s)) }
                ),
                labeled_input(
                    t.tr("Secret", "密钥"),
                    t.tr("HMAC signing secret", "HMAC 签名密钥"),
                    &tab.jwt_secret,
                    |s| { Message::Request(RequestMsg::JwtSecretChanged(s)) }
                ),
                row![
                    field_label(t.tr("Algorithm", "算法")),
                    pick_list(&["HS256"][..], Some(tab.jwt_algo.as_str()), |s| {
                        Message::Request(RequestMsg::JwtAlgoChanged(s.to_owned()))
                    })
                    .text_size(text_sm())
                    .padding([5, 10])
                    .style(styles::pick_list)
                    .width(120),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                hint(t.tr(
                    "A fresh token is signed for every request (exp = now + 1h)",
                    "每次请求都会签发新令牌（exp = now + 1h）"
                )),
            ]
            .spacing(6)
            .into(),

            AuthType::OAuth1 => oauth1_fields(tab),
            AuthType::OAuth2 => oauth_fields(tab, profiles),
            AuthType::AwsSigV4 => aws_sigv4_fields(tab),
            AuthType::None => no_auth(),
        };

    let col = column![type_picker, fields].spacing(10);

    container(col).padding([12, 14]).width(Length::Fill).into()
}

fn oauth1_fields(tab: &RequestTabState) -> Element<'_, Message> {
    let t = Palette::tokens();
    let consumer_key = t.tr("Consumer key", "消费者密钥");
    let consumer_secret = t.tr("Consumer secret", "消费者机密");
    let token = t.tr("Token", "令牌");
    let token_secret = t.tr("Token secret", "令牌机密");
    column![
        labeled_input_secure(
            consumer_key,
            consumer_key,
            &tab.oauth1.consumer_key,
            true,
            |s| { Message::Request(RequestMsg::OAuth1ConsumerKeyChanged(s)) }
        ),
        labeled_input_secure(
            consumer_secret,
            consumer_secret,
            &tab.oauth1.consumer_secret,
            true,
            |s| { Message::Request(RequestMsg::OAuth1ConsumerSecretChanged(s)) }
        ),
        labeled_input_secure(
            token,
            t.tr("Optional", "可选"),
            &tab.oauth1.token,
            true,
            |s| { Message::Request(RequestMsg::OAuth1TokenChanged(s)) }
        ),
        labeled_input_secure(
            token_secret,
            t.tr("Optional", "可选"),
            &tab.oauth1.token_secret,
            true,
            |s| { Message::Request(RequestMsg::OAuth1TokenSecretChanged(s)) }
        ),
        hint(t.tr(
            "Signs the initial request with HMAC-SHA1 using your existing credentials.",
            "使用已有凭据和 HMAC-SHA1 为初始请求签名。",
        )),
    ]
    .spacing(8)
    .into()
}

fn aws_sigv4_fields(tab: &RequestTabState) -> Element<'_, Message> {
    use AwsSigV4Field::{AccessKey, Region, SecretKey, Service, SessionToken};

    let t = Palette::tokens();
    let config = &tab.aws_sigv4;
    let labels = [
        (
            AccessKey,
            t.tr("Access key", "访问密钥 ID"),
            "AKIA…",
            &config.access_key,
            true,
        ),
        (
            SecretKey,
            t.tr("Secret key", "访问密钥"),
            "",
            &config.secret_key,
            true,
        ),
        (
            SessionToken,
            t.tr("Session token", "会话令牌"),
            t.tr("Optional", "可选"),
            &config.session_token,
            true,
        ),
        (
            Region,
            t.tr("Region", "区域"),
            "us-east-1",
            &config.region,
            false,
        ),
        (
            Service,
            t.tr("Service", "服务"),
            "execute-api",
            &config.service,
            false,
        ),
    ];
    let inputs = labels
        .into_iter()
        .map(|(field, label, placeholder, value, secure)| {
            labeled_input_secure(label, placeholder, value, secure, move |value| {
                let mut changed = config.clone();
                *match field {
                    AccessKey => &mut changed.access_key,
                    SecretKey => &mut changed.secret_key,
                    SessionToken => &mut changed.session_token,
                    Region => &mut changed.region,
                    Service => &mut changed.service,
                } = value;
                Message::Request(RequestMsg::AwsSigV4Changed(field, changed))
            })
        });
    iced::widget::Column::with_children(inputs)
        .spacing(6)
        .into()
}

fn oauth_fields(tab: &RequestTabState, profiles: &[OAuthProfile]) -> Element<'static, Message> {
    use crate::ui::components::button::{Size, Variant, button};

    let t = Palette::tokens();
    let mut choices = ProfileChoice::options(profiles, t);
    choices.insert(0, ProfileChoice::none(t));
    let selected = choices
        .iter()
        .find(|choice| choice.id == tab.oauth_profile_id)
        .cloned();
    let needs_profile = selected.is_none() || tab.oauth_profile_id.is_empty();
    let picker = pick_list(choices, selected, |choice| {
        Message::Request(RequestMsg::OAuthProfileChanged(choice.id))
    })
    .placeholder(t.tr("Profile unavailable", "配置不可用"))
    .text_size(text_sm())
    .padding([5, 10])
    .style(styles::pick_list)
    .width(Length::Fill);
    let settings = button(
        t,
        t.tr("OAuth Settings", "OAuth 设置"),
        Variant::Secondary,
        Size::Regular,
    )
    .on_press(Message::Settings(SettingsMsg::OAuth(OAuthMsg::Open(
        tab.oauth_profile_id.clone(),
    ))));
    let mut fields = column![
        row![field_label(t.tr("Profile", "配置")), picker, settings]
            .spacing(8)
            .align_y(Alignment::Center)
    ]
    .spacing(6);
    if profiles.is_empty() {
        fields = fields.push(hint(t.tr(
            "Add a profile in OAuth Settings.",
            "请在 OAuth 设置中添加配置。",
        )));
    } else if needs_profile {
        fields = fields.push(hint(t.tr(
            "Choose a local profile for this request.",
            "请为此请求选择本地 OAuth 配置。",
        )));
    }
    fields.into()
}

/// The "No Auth" state: a short explanation instead of a blank panel.
fn no_auth() -> Element<'static, Message> {
    container(
        column![
            icons::lock()
                .size(crate::ui::theme::scaled_px(20.0))
                .color(Palette::text_subtle()),
            Space::new().height(crate::ui::theme::SPACE_XS),
            text(Palette::tokens().tr(
                "This request does not use authorization",
                "此请求不使用认证"
            ))
            .size(text_md())
            .color(Palette::text_muted()),
            text(Palette::tokens().tr(
                "Pick an authentication type above to configure this request.",
                "在上方选择认证类型来配置此请求。"
            ))
            .size(text_caption())
            .color(Palette::text_subtle())
            .align_x(Alignment::Center),
        ]
        .spacing(4)
        .max_width(420)
        .align_x(Alignment::Center),
    )
    .padding([24, 8])
    .center_x(Length::Fill)
    .into()
}

fn field_label(label: &'static str) -> Element<'static, Message> {
    text(label)
        .size(text_sm())
        .color(Palette::text_muted())
        .width(LABEL_WIDTH)
        .into()
}

fn hint(message: &'static str) -> Element<'static, Message> {
    row![
        Space::new().width(LABEL_WIDTH),
        text(message)
            .size(text_caption())
            .color(Palette::text_subtle()),
    ]
    .spacing(8)
    .into()
}

fn labeled_input<'a>(
    label: &'static str,
    placeholder: &'static str,
    value: &'a str,
    on_input: impl Fn(String) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    labeled_input_secure(label, placeholder, value, false, on_input)
}

fn labeled_input_secure<'a>(
    label: &'static str,
    placeholder: &'static str,
    value: &'a str,
    secure: bool,
    on_input: impl Fn(String) -> Message + Copy + 'a,
) -> Element<'a, Message> {
    row![
        field_label(label),
        guard_input(
            text_input(placeholder, value)
                .on_input(on_input)
                .on_paste(move |s| on_input(s).pasted())
                .secure(secure)
                .size(text_sm())
                .padding([6, 10])
                .width(Length::Fill)
                .style(styles::field_input),
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

#[cfg(test)]
mod tests {
    use super::{AUTH_TYPES, KEY_LOCATIONS};

    /// The pick list hands `Choice::id` to the parsers; every id must round-
    /// trip, or picking an entry would silently select something else.
    #[test]
    fn every_choice_id_round_trips_through_the_parsers() {
        for c in AUTH_TYPES {
            let parsed: crate::domain::request::AuthType = c.id.parse().unwrap();
            assert_eq!(parsed.as_str(), c.id, "{}", c.label);
        }
        for c in KEY_LOCATIONS {
            let parsed: crate::domain::request::ApiKeyLocation = c.id.parse().unwrap();
            assert_eq!(parsed.as_str(), c.id, "{}", c.label);
        }
    }
}

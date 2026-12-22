use iced::widget::{column, container, pick_list, row, text, text_editor, text_input};
use iced::{Background, Border, Element, Length};

use crate::app::AppState;
use crate::message::{Message, SettingsMsg, WindowMsg};
use crate::ui::components::button::{Size, Variant, button_on};
use crate::ui::components::{Surface, field};
use crate::ui::i18n::Language;
use crate::ui::theme::{
    CONTROL_MD, HAIRLINE, MONO, RADIUS_SM, SPACE_2XL, SPACE_MD, SPACE_XL, SPACE_XS, Tokens,
    UI_FONT_MEDIUM, line, line_sm, text_sm,
};
use crate::ui::widgets::shortcut_guard::editor_binding;
use crate::ui::widgets::shortcut_guard::guard_input;

use super::{rows, section, setting_row, switch};

const TIMEOUT_FIELD: f32 = 120.0;
const SCRIPT_HEIGHT: f32 = 120.0;

pub fn view<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let timeout = guard_input(
        text_input("30000", &state.default_timeout_text)
            .on_input(|v| Message::Settings(SettingsMsg::DefaultTimeoutChanged(v)))
            .size(text_sm())
            .padding([SPACE_XS + 1.0, SPACE_MD])
            .width(TIMEOUT_FIELD)
            .style(move |_, s| field::field_on(t, s, Surface::Raised)),
    );
    let scripts = column![
        script(
            t,
            t.tr("Pre-request", "请求前"),
            text_editor(&state.global_pre_request_editor)
                .key_binding(editor_binding)
                .on_action(|a| { Message::Settings(SettingsMsg::GlobalPreRequestScriptEdited(a)) })
        ),
        script(
            t,
            t.tr("Test", "测试"),
            text_editor(&state.global_test_editor)
                .key_binding(editor_binding)
                .on_action(|a| { Message::Settings(SettingsMsg::GlobalTestScriptEdited(a)) })
        ),
    ]
    .spacing(SPACE_XL);
    let globals = script(
        t,
        t.tr("Variables", "变量"),
        text_editor(&state.global_variables_editor)
            .key_binding(editor_binding)
            .on_action(|action| Message::Settings(SettingsMsg::GlobalVariablesEdited(action))),
    );
    column![
        rows(
            t,
            vec![
                setting_row(
                    t,
                    t.tr("Language", "语言"),
                    t.tr("Choose the interface language.", "选择界面语言。"),
                    row![
                        button_on(t, Surface::Raised, "English", if state.language == Language::English { Variant::Primary } else { Variant::Secondary }, Size::Regular)
                            .on_press(Message::Settings(SettingsMsg::LanguageChanged(Language::English))),
                        button_on(t, Surface::Raised, "简体中文", if state.language == Language::SimplifiedChinese { Variant::Primary } else { Variant::Secondary }, Size::Regular)
                            .on_press(Message::Settings(SettingsMsg::LanguageChanged(Language::SimplifiedChinese))),
                    ].spacing(SPACE_XS),
                ),
                setting_row(
                    t,
                    t.tr("Use system title bar", "使用系统标题栏"),
                    t.tr("Use your desktop's window frame instead of RustmanX's title bar.", "使用系统窗口边框替代 RustmanX 标题栏。"),
                    switch(t, state.window_prefs.system_title_bar, Message::Window(WindowMsg::SystemTitleBarToggled)),
                ),
                setting_row(
                    t,
                    t.tr("Response preview limit (MB)", "响应预览上限（MB）"),
                    t.tr("Maximum response body kept for preview. Send and save downloads the full response.", "预览保留的响应正文大小上限；发送并保存可下载完整响应。"),
                    pick_list((1u8..=10).collect::<Vec<_>>(), Some(state.preview_limit_mb), |value| Message::Settings(SettingsMsg::PreviewLimitChanged(value)))
                        .style(crate::ui::styles::pick_list),
                ),
                setting_row(
                    t,
                    t.tr("Request timeout (ms)", "请求超时（毫秒）"),
                    if state.timeout_overridden() {
                        t.tr("Under 1000 or not a number, so requests use 30000.", "小于 1000 或不是数字，请求将使用 30000。")
                    } else {
                        t.tr("Applied to every request. Under 1000 falls back to 30000.", "应用于所有请求；小于 1000 时使用 30000。")
                    },
                    container(timeout).height(CONTROL_MD).center_y(CONTROL_MD),
                ),
            ],
        ),
        section(
            t,
            t.tr("Global scripts", "全局脚本"),
            t.tr("Run before every request's own pre-request and test scripts, for setup you'd otherwise repeat.", "在每个请求自身的请求前脚本和测试脚本之前运行，避免重复设置。"),
            scripts,
        ),
        section(
            t,
            t.tr("Global variables", "全局变量"),
            t.tr(
                "One key=value per line. Prefix a line with secret: to mask its value.",
                "每行一个 key=value；在行首加 secret: 可将值标记为敏感信息。",
            ),
            globals,
        ),
    ]
    .spacing(SPACE_2XL)
    .into()
}

fn script<'a>(
    t: &'static Tokens,
    label: &'static str,
    editor: text_editor::TextEditor<'a, iced::advanced::text::highlighter::PlainText, Message>,
) -> Element<'a, Message> {
    let editor = editor
        .font(MONO)
        .size(text_sm())
        .height(Length::Fill)
        .padding(SPACE_MD)
        .style(move |_, status| text_editor::Style {
            background: Background::Color(t.surface),
            border: Border {
                color: field::field_border(
                    t,
                    Surface::Raised,
                    !matches!(
                        status,
                        text_editor::Status::Active | text_editor::Status::Disabled
                    ),
                ),
                width: HAIRLINE,
                radius: RADIUS_SM.into(),
            },
            placeholder: t.text_subtle,
            value: t.text,
            selection: field::selection(t),
        });
    column![
        text(label)
            .size(text_sm())
            .line_height(line(line_sm()))
            .font(UI_FONT_MEDIUM)
            .color(t.on_raised.text_muted),
        container(editor).height(SCRIPT_HEIGHT),
    ]
    .spacing(SPACE_XS + 2.0)
    .into()
}

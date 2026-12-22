use iced::Element;
use iced::widget::text_input;

use crate::app::AppState;
use crate::message::{Message, SettingsMsg};
use crate::ui::components::{Surface, field};
use crate::ui::theme::{SPACE_MD, SPACE_XS, Tokens, text_sm};
use crate::ui::widgets::shortcut_guard::guard_input;

use super::{rows, setting_row};

const FIELD_WIDTH: f32 = 260.0;

/// The fields show what git itself would use as their placeholders, so
/// leaving them empty reads as "this".
pub fn view<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let fallback = state.git.default_identity.as_ref();
    let input = |placeholder: &'a str, value: &'a str, on_input: fn(String) -> SettingsMsg| {
        guard_input(
            text_input(placeholder, value)
                .on_input(move |v| Message::Settings(on_input(v)))
                .size(text_sm())
                .padding([SPACE_XS + 1.0, SPACE_MD])
                .width(FIELD_WIDTH)
                .style(move |_, s| field::field_on(t, s, Surface::Raised)),
        )
    };
    rows(
        t,
        vec![
            setting_row(
                t,
                t.tr("Name", "姓名"),
                t.tr("Leave empty to use your git config. If set, every commit RustmanX makes uses it.", "留空时使用 Git 配置；填写后，RustmanX 的每次提交都会使用此姓名。"),
                input(fallback.map_or(t.tr("Your Name", "你的姓名"), |id| id.name.as_str()), &state.git_user_name, SettingsMsg::GitNameChanged),
            ),
            setting_row(
                t,
                t.tr("Email", "邮箱"),
                t.tr("Goes with the name. RustmanX never changes your git config.", "与姓名配合使用。RustmanX 不会修改你的 Git 配置。"),
                input(fallback.map_or("you@example.com", |id| id.email.as_str()), &state.git_user_email, SettingsMsg::GitEmailChanged),
            ),
        ],
    )
}

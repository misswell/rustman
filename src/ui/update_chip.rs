//! The status-bar update chip: the always-visible entry point for checking
//! and installing updates. Each state names the next step (check, install,
//! restart, retry). A failed background check stays quiet in Settings; only
//! a check the user asked for turns the chip into a retry.

use iced::widget::tooltip::Position;
use iced::widget::{button, container, row, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::app::UpdateState;
use crate::message::{Message, UpdateMsg};
use crate::ui::components::tooltip::tooltip_at;
use crate::ui::icons;
use crate::ui::theme::{CONTROL_SM, RADIUS_XS, SPACE_MD, SPACE_XS, Tokens, text_caption, text_sm};

/// Chip height: a step below the compact control height.
const HEIGHT: f32 = CONTROL_SM - SPACE_XS;
/// Id of the full-height row inside the pill, for layout tests.
const CONTENT_ID: &str = "update-chip-content";

/// Keep both install entry points tied to the updater's actual repository.
pub(crate) fn source_hint(t: &Tokens) -> String {
    format!(
        "GitHub · {} · {}",
        crate::services::update::UPDATE_REPO,
        t.tr("SHA-256 checked before install", "安装前校验 SHA-256"),
    )
}

/// What the chip says and does in each update state.
#[derive(Debug, Clone)]
pub struct Chip<'a> {
    pub label: &'a str,
    pub detail: Option<&'a str>,
    pub hint: Option<&'a str>,
    pub action: Option<UpdateMsg>,
    pub failed: bool,
}

/// The chip is always present with the action that moves the update forward.
pub fn describe<'a>(
    update: &'a UpdateState,
    check_error: Option<&'a str>,
    t: &'a Tokens,
) -> Chip<'a> {
    let chip = |label, detail, hint, action, failed| Chip {
        label,
        detail,
        hint,
        action,
        failed,
    };
    match update {
        UpdateState::Idle => match check_error {
            Some(error) => chip(
                t.tr("Update check failed", "检查更新失败"),
                None,
                Some(error),
                Some(UpdateMsg::Check),
                true,
            ),
            None => chip(
                t.tr("Check for updates", "检查更新"),
                None,
                None,
                Some(UpdateMsg::Check),
                false,
            ),
        },
        UpdateState::Checking => chip(
            t.tr("Checking for updates…", "正在检查更新…"),
            None,
            None,
            None,
            false,
        ),
        UpdateState::Available(info) => chip(
            t.tr("Install update", "执行更新"),
            Some(info.version.as_str()),
            None,
            Some(UpdateMsg::Install),
            false,
        ),
        UpdateState::Installing => chip(
            t.tr("Downloading update…", "正在下载更新…"),
            None,
            None,
            None,
            false,
        ),
        UpdateState::Ready(version) => chip(
            t.tr("Restart to update", "重启以更新"),
            Some(version.as_str()),
            None,
            Some(UpdateMsg::Restart),
            false,
        ),
        UpdateState::UpToDate => chip(
            t.tr("Up to date", "已是最新版本"),
            None,
            None,
            Some(UpdateMsg::Check),
            false,
        ),
        UpdateState::Failed(error) => chip(
            t.tr("Update failed", "更新失败"),
            None,
            Some(error.as_str()),
            Some(UpdateMsg::Check),
            true,
        ),
    }
}

pub fn chip<'a>(
    update: &'a UpdateState,
    check_error: Option<&'a str>,
    progress: &crate::services::update::Progress,
    t: &'a Tokens,
) -> Element<'a, Message> {
    let c = describe(update, check_error, t);
    let accent = if c.failed {
        t.status.error
    } else {
        t.accent_text
    };
    let glyph = if c.failed {
        icons::alert()
    } else if matches!(update, UpdateState::Checking | UpdateState::Installing) {
        icons::timer()
    } else if matches!(update, UpdateState::Idle | UpdateState::UpToDate) {
        icons::refresh()
    } else {
        icons::update()
    };
    let mut content = row![
        glyph.size(text_sm()).color(accent),
        text(c.label)
            .size(text_caption())
            .color(if c.failed { t.text } else { t.text_muted }),
    ]
    .spacing(SPACE_XS + 2.0)
    .align_y(Alignment::Center);
    if let Some(detail) = c.detail {
        content = content.push(text(detail).size(text_caption()).color(t.text_muted));
    }
    // A download without its percentage is the one state where the chip
    // cannot say how far it has got; the size arrives with the first chunk.
    if matches!(update, UpdateState::Installing)
        && let Some(fraction) = crate::app::download_fraction(progress)
    {
        content = content.push(
            text(format!("{}%", (fraction * 100.0).round() as u8))
                .size(text_caption())
                .color(t.text_muted),
        );
    }
    let failed = c.failed;
    // A button places its content at the padding's top edge; without a
    // full-height centering container the label rides high inside the pill.
    let pill = button(container(content).id(CONTENT_ID).center_y(Length::Fill))
        .height(HEIGHT)
        .padding(Padding::from([0.0, SPACE_MD]))
        .on_press_maybe(c.action.map(Message::Update))
        .style(move |_, status| iced::widget::button::Style {
            background: if failed {
                Some(Background::Color(t.error_soft))
            } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                Some(Background::Color(t.hover))
            } else {
                None
            },
            text_color: t.text,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: RADIUS_XS.into(),
            },
            ..Default::default()
        });
    let retry = t.tr("Click to try again", "点击重试");
    let tip = match (update, c.hint) {
        (UpdateState::Available(_), _) => Some(format!(
            "{}\n{}",
            t.tr("Download and install", "下载并安装"),
            source_hint(t)
        )),
        (UpdateState::Idle, Some(error)) => Some(format!("{error}\n{retry}")),
        (UpdateState::Failed(error), _) => Some(format!("{error}\n{retry}")),
        (UpdateState::Idle, None) => Some(format!(
            "{}\n{}",
            t.tr("Check GitHub for a newer release", "从 GitHub 检查新版本"),
            source_hint(t)
        )),
        (UpdateState::UpToDate, _) => Some(t.tr("Check again", "重新检查更新").to_owned()),
        _ => None,
    };
    match tip {
        Some(label) => tooltip_at(t, pill, label, None, Position::Top),
        None => pill.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::i18n::Language;

    fn english() -> &'static Tokens {
        Tokens::for_language(0, Language::English)
    }

    fn chinese() -> &'static Tokens {
        Tokens::for_language(0, Language::SimplifiedChinese)
    }

    #[test]
    fn quiet_states_offer_a_check() {
        let t = english();
        for state in [UpdateState::Idle, UpdateState::UpToDate] {
            let c = describe(&state, None, t);
            assert!(matches!(c.action, Some(UpdateMsg::Check)), "{state:?}");
            assert!(!c.failed, "{state:?}");
        }
        assert_eq!(
            describe(&UpdateState::Idle, None, t).label,
            "Check for updates"
        );
        assert_eq!(
            describe(&UpdateState::UpToDate, None, t).label,
            "Up to date"
        );
    }

    #[test]
    fn a_failed_check_or_install_is_retryable() {
        let t = english();
        let failed = UpdateState::Failed("disk full".to_owned());
        let c = describe(&failed, None, t);
        assert!(c.failed);
        assert!(matches!(c.action, Some(UpdateMsg::Check)));
        assert_eq!(c.hint, Some("disk full"));

        let check_failed = describe(&UpdateState::Idle, Some("offline"), t);
        assert!(check_failed.failed);
        assert!(matches!(check_failed.action, Some(UpdateMsg::Check)));
        assert_eq!(check_failed.hint, Some("offline"));
    }

    #[test]
    fn a_ready_update_restarts_on_click() {
        let ready = UpdateState::Ready("0.3.16".to_owned());
        let c = describe(&ready, None, english());
        assert!(matches!(c.action, Some(UpdateMsg::Restart)));
        assert_eq!(c.detail, Some("0.3.16"));
    }

    #[test]
    fn downloading_is_progress_only() {
        let c = describe(&UpdateState::Installing, None, english());
        assert!(c.action.is_none());
        let c = describe(&UpdateState::Checking, None, english());
        assert!(c.action.is_none());
    }

    #[test]
    fn the_chip_is_localized() {
        let t = chinese();
        assert_eq!(describe(&UpdateState::Idle, None, t).label, "检查更新");
        assert_eq!(
            describe(&UpdateState::UpToDate, None, t).label,
            "已是最新版本"
        );
        let failed = UpdateState::Failed("disk full".to_owned());
        assert_eq!(describe(&failed, None, t).label, "更新失败");
    }

    /// The label sits on the pill's vertical center: a button puts its
    /// content at the padding's top edge unless a full-height container
    /// centers it.
    #[test]
    fn the_chip_label_is_vertically_centered_in_its_pill() {
        use iced::advanced::renderer::Headless;
        use iced::advanced::widget::{Id, Operation};
        use iced::{Pixels, Rectangle};
        use iced_runtime::user_interface::{Cache, UserInterface};

        let t = chinese();
        let label = t.tr("Up to date", "已是最新版本").to_owned();
        let progress = crate::services::update::Progress {
            received: 0,
            total: None,
        };
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::UI_FONT,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(
            chip(&UpdateState::UpToDate, None, &progress, t),
            iced::Size::new(400.0, 60.0),
            Cache::default(),
            &mut renderer,
        );

        struct Probe {
            label: String,
            content: Option<Rectangle>,
            label_bounds: Option<Rectangle>,
        }
        impl Operation for Probe {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
                operate(self);
            }
            fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
                if id == Some(&Id::from(CONTENT_ID)) {
                    self.content = Some(bounds);
                }
            }
            fn text(&mut self, _id: Option<&Id>, bounds: Rectangle, text: &str) {
                if text == self.label {
                    self.label_bounds = Some(bounds);
                }
            }
        }
        let mut probe = Probe {
            label,
            content: None,
            label_bounds: None,
        };
        ui.operate(&renderer, &mut probe);
        let (content, label_bounds) = (
            probe.content.expect("chip content container"),
            probe.label_bounds.expect("chip label"),
        );
        assert!(
            (content.height - HEIGHT).abs() < 0.5,
            "the content fills the pill's height: content={content:?}"
        );
        assert!(
            (label_bounds.center().y - content.center().y).abs() < 0.5,
            "label and pill share a vertical center: label={label_bounds:?}, content={content:?}"
        );
    }
}

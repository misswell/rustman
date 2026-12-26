use std::time::Duration;

use iced::widget::{container, row, text};
use iced::{Alignment, Background, Element, Length, Padding};

use crate::app::AppState;
use crate::message::{AppMsg, Message};
use crate::ui::components::tooltip::tooltip_at;
use crate::ui::icons;
use crate::ui::theme::{
    HAIRLINE, SPACE_LG, SPACE_MD, SPACE_XL, SPACE_XS, STATUS_BAR_HEIGHT, Tokens, text_caption,
    text_sm,
};
use crate::ui::widgets::toast_timer::toast_timer;

/// Messages longer than this also get the full text on hover.
const LONG_MESSAGE: usize = 80;

/// How a status message should read. `status_message` is a plain string set
/// from many handlers, so the tone is inferred from its wording — every
/// message used to render in success green, including "Git error: …".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    /// Still working ("Parsing 2 MB command…"): muted, never auto-dismissed.
    Progress,
    Success,
    /// Nothing went wrong, but nothing happened either ("Clipboard is empty.").
    Warning,
    Error,
}

pub(crate) fn tone_of(msg: &str) -> Tone {
    let lower = msg.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
    if has(&[
        "error",
        "could not",
        "couldn't",
        "can't",
        "cannot",
        "failed",
        "invalid",
        "not valid",
        "isn't",
        "too large",
        "past the",
        "dropped",
    ]) {
        Tone::Error
    } else if msg.trim_end().ends_with('…') || msg.trim_end().ends_with("...") {
        Tone::Progress
    } else if has(&["nothing", "empty", " first", "only ", "no rustman"]) {
        Tone::Warning
    } else {
        Tone::Success
    }
}

/// How long a toast stays up. Errors linger so they can actually be read;
/// progress lines stay until the work that set them replaces them.
fn ttl(tone: Tone) -> Option<Duration> {
    match tone {
        Tone::Progress => None,
        Tone::Success => Some(Duration::from_secs(4)),
        Tone::Warning => Some(Duration::from_secs(6)),
        Tone::Error => Some(Duration::from_secs(10)),
    }
}

/// A status toast: it dismisses itself after a while, by tone.
fn status_message<'a>(msg: &'a str, t: &'a Tokens) -> Element<'a, Message> {
    let tone = tone_of(msg);
    let content = status_line(msg, tone, t);
    match ttl(tone) {
        Some(ttl) => toast_timer(
            content,
            msg,
            ttl,
            Message::App(AppMsg::DismissStatus(msg.to_owned())),
        ),
        None => content,
    }
}

fn status_line<'a>(msg: &'a str, tone: Tone, t: &'a Tokens) -> Element<'a, Message> {
    let (color, glyph) = match tone {
        Tone::Progress => (t.text_muted, icons::timer()),
        Tone::Success => (t.status.success, icons::check()),
        Tone::Warning => (t.status.warning, icons::alert()),
        Tone::Error => (t.status.error, icons::alert()),
    };
    // One line only; a multi-line message shows its first line and the
    // whole text on hover.
    let first_line = msg.lines().next().unwrap_or("").trim_end();
    let multi_line = msg.lines().nth(1).is_some();
    let mut line = row![
        glyph.size(text_sm()).color(color),
        text(first_line)
            .size(text_sm())
            .color(color)
            .wrapping(iced_core::text::Wrapping::None),
    ]
    .spacing(SPACE_XS + 2.0)
    .align_y(Alignment::Center);
    if multi_line {
        line = line.push(text("…").size(text_sm()).color(color));
    }
    if multi_line || msg.len() > LONG_MESSAGE {
        tooltip_at(
            t,
            line,
            crate::services::format::head_capped(msg, crate::consts::HOVER_TIP_BYTES),
            None,
            iced::widget::tooltip::Position::Top,
        )
    } else {
        line.into()
    }
}

/// The bottom bar: the current branch and any status line on the left,
/// the update chip on the right.
pub(super) fn status_bar<'a>(state: &'a AppState, t: &'a Tokens) -> Element<'a, Message> {
    let mut left = row![].spacing(SPACE_XL).align_y(Alignment::Center);
    if let Some(branch) = &state.git_branch {
        left = left.push(
            row![
                icons::git_branch().size(text_sm()),
                text(branch.as_str()).size(text_caption()),
            ]
            .spacing(SPACE_XS + 2.0)
            .align_y(Alignment::Center),
        );
    }
    if let Some(error) = &state.storage_error {
        left = left.push(status_line(error, Tone::Error, t));
    }
    if let Some(msg) = state
        .status_message
        .as_deref()
        .filter(|m| !m.trim().is_empty())
    {
        left = left.push(status_message(msg, t));
    }
    let bar = row![container(left).width(Length::Fill).clip(true)]
        .align_y(Alignment::Center)
        .height(STATUS_BAR_HEIGHT - HAIRLINE)
        .padding(Padding {
            left: SPACE_LG,
            right: SPACE_MD,
            ..Padding::ZERO
        });
    #[cfg(feature = "self-update")]
    let bar = bar.push(crate::ui::update_chip::chip(
        &state.update,
        state
            .chrome
            .update_check_error
            .as_deref()
            .filter(|_| state.chrome.update_check_manual),
        &state.update_progress,
        t,
    ));
    let bar = bar.push(crate::ui::settings::network::tls_chip(state, t));
    container(bar)
        .style(move |_| container::Style {
            background: Some(Background::Color(t.sidebar)),
            text_color: Some(t.text_muted),
            ..Default::default()
        })
        .width(Length::Fill)
        .into()
}

#[cfg(test)]
mod tests {
    use super::{Tone, tone_of};

    /// Real messages from the update handlers, so wording changes that would
    /// flip a color show up here.
    #[test]
    fn status_messages_get_the_right_tone() {
        for (msg, tone) in [
            ("Saved!", Tone::Success),
            ("Copied!", Tone::Success),
            ("cURL command copied!", Tone::Success),
            ("Imported 12 requests", Tone::Success),
            ("Response saved to /tmp/x.bin", Tone::Success),
            ("Parsing 2.0 MB command…", Tone::Progress),
            ("Reading clipboard…", Tone::Progress),
            ("Clipboard is empty.", Tone::Warning),
            ("Nothing to export — no collections yet", Tone::Warning),
            ("Enter a commit message first", Tone::Warning),
            ("Git error: authentication required", Tone::Error),
            ("Import error: bad json", Tone::Error),
            ("Could not save response: permission denied", Tone::Error),
            (
                "That isn't a curl or HTTPie command — nothing imported.",
                Tone::Error,
            ),
            (
                "big.txt is 40 MB — past the 32 MB import limit.",
                Tone::Error,
            ),
        ] {
            assert_eq!(tone_of(msg), tone, "{msg:?}");
        }
    }

    #[cfg(feature = "self-update")]
    mod update_chip_tests {
        use iced::advanced::renderer::Headless;
        use iced::advanced::widget::{Id, Operation};
        use iced::{Pixels, Rectangle};
        use iced_runtime::user_interface::{Cache, UserInterface};

        use super::super::status_bar;
        use crate::app::{AppState, UpdateState};
        use crate::test_support::TempDir;

        #[derive(Default)]
        struct Texts(Vec<String>);

        impl Operation for Texts {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
                operate(self);
            }

            fn text(&mut self, _id: Option<&Id>, _bounds: Rectangle, text: &str) {
                self.0.push(text.to_owned());
            }
        }

        fn rendered(state: &AppState) -> Vec<String> {
            let mut renderer =
                iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
                    crate::ui::theme::UI_FONT,
                    Pixels(16.0),
                    Some("tiny-skia"),
                ))
                .expect("software renderer");
            let mut ui = UserInterface::build(
                status_bar(state, state.tokens()),
                iced::Size::new(600.0, 30.0),
                Cache::default(),
                &mut renderer,
            );
            let mut texts = Texts::default();
            ui.operate(&renderer, &mut texts);
            texts.0
        }

        /// The bottom-right chip is present in every state and names the next
        /// update action; only a user-started check shows its failure there.
        #[test]
        fn the_status_bar_always_offers_the_update_action() {
            let dir = TempDir::new("status-update-chip");
            let mut state = crate::app::scratch_state(dir.path().to_path_buf());
            let t = state.tokens();
            let check = t.tr("Check for updates", "检查更新").to_owned();
            let check_failed = t.tr("Update check failed", "检查更新失败").to_owned();
            let downloading = t.tr("Downloading update…", "正在下载更新…").to_owned();
            let up_to_date = t.tr("Up to date", "已是最新版本").to_owned();

            state.update = UpdateState::Idle;
            assert!(rendered(&state).contains(&check));

            state.chrome.update_check_error = Some("offline".to_owned());
            assert!(
                rendered(&state).contains(&check),
                "a background failure stays quiet"
            );
            state.chrome.update_check_manual = true;
            assert!(rendered(&state).contains(&check_failed));

            state.update = UpdateState::UpToDate;
            assert!(rendered(&state).contains(&up_to_date));

            state.update = UpdateState::Installing;
            state.update_progress = crate::services::update::Progress {
                received: 8,
                total: Some(32),
            };
            let texts = rendered(&state);
            assert!(texts.contains(&downloading), "{texts:?}");
            assert!(texts.iter().any(|text| text == "25%"), "{texts:?}");
        }
    }
}

use iced::widget::{Space, column, container, row, svg, text};
use iced::{Alignment, Background, Border, Element, Length};

use crate::app::AppState;
use crate::brand;
use crate::message::{AppMsg, Message, SettingsMsg};
use crate::ui::components::Surface;
use crate::ui::components::button::{Size, Variant, button_on};
use crate::ui::theme::{
    CONTROL_LG, HAIRLINE, RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_XL, SPACE_XS, TEXT_LG, TEXT_SM,
    Tokens, UI_FONT_MEDIUM,
};

const LOGO: &[u8] = include_bytes!("../../../public/rustman-logo.svg");

pub fn view<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let link = |label: &'static str, url: String| {
        button_on(t, Surface::Raised, label, Variant::Secondary, Size::Regular).on_press(Message::App(AppMsg::OpenUrl(url)))
    };
    let mut page = column![
        row![
            svg(svg::Handle::from_memory(LOGO)).width(CONTROL_LG).height(CONTROL_LG),
            column![
                text(format!("{} {}", brand::NAME, env!("CARGO_PKG_VERSION")))
                    .size(TEXT_LG)
                    .font(UI_FONT_MEDIUM)
                    .color(t.text),
                text("A native API client. Everything stays on this machine: no account, no telemetry.")
                    .size(TEXT_SM)
                    .color(t.on_raised.text_muted),
            ]
            .spacing(SPACE_XS / 2.0),
        ]
        .spacing(SPACE_LG)
        .align_y(Alignment::Center),
        row![
            link("Source on GitHub", brand::REPOSITORY_URL.to_owned()),
            link("Report a bug", brand::ISSUES_URL.to_owned()),
            link("Open log folder", state.data_dir.to_string_lossy().into_owned()),
        ]
        .spacing(SPACE_MD),
        iced::widget::button(text("Built in Rust with iced").size(TEXT_SM).color(t.text_subtle))
            .on_press(Message::Settings(SettingsMsg::CreatorTapped))
            .padding(0)
            .style(|_, _| iced::widget::button::Style::default()),
    ]
    .spacing(SPACE_XL);
    #[cfg(feature = "self-update")]
    {
        page = page.push(updates(state, t));
    }
    if state.creator_unlocked {
        page = page.push(creator(t));
    }
    page.into()
}

#[cfg(feature = "self-update")]
fn updates<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    use crate::app::UpdateState;
    use crate::message::UpdateMsg;
    let busy = matches!(state.update, UpdateState::Checking | UpdateState::Installing);
    let status = match &state.update {
        UpdateState::Idle => "Not checked yet",
        UpdateState::Checking => "Checking…",
        UpdateState::Available(_) => "An update is available",
        UpdateState::Installing => "Downloading the update…",
        UpdateState::Ready(_) => "Installed. Restart to use it.",
        UpdateState::UpToDate => "You're on the latest version",
        UpdateState::Failed(_) => "The last check failed",
    };
    let check = button_on(t, Surface::Raised, "Check for updates", Variant::Secondary, Size::Regular)
        .on_press_maybe((!busy).then_some(Message::Update(UpdateMsg::Check)));
    super::rows(
        t,
        vec![
            super::setting_row(t, "Updates", status, check),
            super::setting_row(
                t,
                "Check on launch",
                "Off means no network at all when RustmanX starts.",
                super::switch(t, state.auto_check_updates, Message::Settings(SettingsMsg::AutoCheckUpdatesToggled)),
            ),
        ],
    )
}

/// The card three taps on the footer reveal.
fn creator<'a>(t: &'static Tokens) -> Element<'a, Message> {
    let link = |label: &'static str, url: &'static str| {
        iced::widget::button(text(label).size(TEXT_SM).color(t.accent_text))
            .on_press(Message::App(AppMsg::OpenUrl(url.to_owned())))
            .padding(0)
            .style(|_, _| iced::widget::button::Style::default())
    };
    container(
        column![
            text("Built by Animesh, open to work and freelance gigs.").size(TEXT_SM).color(t.text),
            row![
                link("github.com/animeshchaudhri", "https://github.com/animeshchaudhri"),
                link("ac04@duck.com", "mailto:ac04@duck.com"),
                link("animesh.us", "https://animesh.us"),
                Space::new().width(Length::Fill),
            ]
            .spacing(SPACE_LG),
        ]
        .spacing(SPACE_MD),
    )
    .padding(SPACE_LG)
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(t.surface)),
        border: Border {
            color: t.on_raised.border,
            width: HAIRLINE,
            radius: RADIUS_SM.into(),
        },
        ..Default::default()
    })
    .into()
}

#[cfg(test)]
mod tests {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::{Id, Operation};
    use iced::{Pixels, Rectangle};
    use iced_runtime::user_interface::{Cache, UserInterface};

    use super::*;
    use crate::test_support::TempDir;

    /// Every text drawn in one frame of the About page.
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

    /// The About card names this build, not the one it forked.
    #[test]
    fn the_about_card_names_this_build_and_links_this_fork() {
        let dir = TempDir::new("about-name");
        let state = crate::app::scratch_state(dir.path().to_path_buf());
        let mut renderer =
            iced::futures::executor::block_on(<iced::Renderer as Headless>::new(crate::ui::theme::UI_FONT, Pixels(16.0), Some("tiny-skia")))
                .expect("software renderer");
        let mut ui = UserInterface::build(
            view(&state, state.tokens()),
            iced::Size::new(900.0, 700.0),
            Cache::default(),
            &mut renderer,
        );
        let mut texts = Texts::default();
        ui.operate(&renderer, &mut texts);

        let expected = format!("{} {}", brand::NAME, env!("CARGO_PKG_VERSION"));
        assert!(texts.0.iter().any(|text| text == &expected), "{:?}", texts.0);
        assert!(
            !texts.0.iter().any(|text| text.starts_with("Rustman ")),
            "the bare fork name never renders: {:?}",
            texts.0
        );
    }
}

use iced::widget::{Space, column, container, row, svg, text};
use iced::{Alignment, Background, Border, Element, Length};

use crate::app::AppState;
use crate::brand;
use crate::message::{AppMsg, Message, SettingsMsg};
use crate::ui::components::Surface;
use crate::ui::components::button::{Size, Variant, button_on};
use crate::ui::theme::{
    CONTROL_LG, HAIRLINE, RADIUS_SM, SPACE_LG, SPACE_MD, SPACE_XL, SPACE_XS, Tokens,
    UI_FONT_MEDIUM, text_lg, text_sm,
};

const LOGO: &[u8] = include_bytes!("../../../public/rustman-logo.svg");

pub fn view<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    let link = |label: &'static str, url: String| {
        button_on(t, Surface::Raised, label, Variant::Secondary, Size::Regular)
            .on_press(Message::App(AppMsg::OpenUrl(url)))
    };
    let mut page = column![
        row![
            svg(svg::Handle::from_memory(LOGO)).width(CONTROL_LG).height(CONTROL_LG),
            column![
                text(format!("{} {}", brand::NAME, env!("CARGO_PKG_VERSION")))
                    .size(text_lg())
                    .font(UI_FONT_MEDIUM)
                    .color(t.text),
                text(t.tr("A native API client. Everything stays on this machine: no account, no telemetry.", "原生 API 客户端。所有数据保存在本机：无需账号，不收集遥测数据。"))
                    .size(text_sm())
                    .color(t.on_raised.text_muted),
            ]
            .spacing(SPACE_XS / 2.0),
        ]
        .spacing(SPACE_LG)
        .align_y(Alignment::Center),
        row![
            link(t.tr("Source on GitHub", "GitHub 源码"), brand::REPOSITORY_URL.to_owned()),
            link(t.tr("Report a bug", "报告问题"), brand::ISSUES_URL.to_owned()),
            link(t.tr("Open log folder", "打开日志文件夹"), state.data_dir.to_string_lossy().into_owned()),
        ]
        .spacing(SPACE_MD),
        iced::widget::button(text(t.tr("Built in Rust with iced", "使用 Rust 和 iced 构建")).size(text_sm()).color(t.text_subtle))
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

/// The download bar and how far it has got. With no announced size (a
/// chunked response) the bar draws from zero and only the received bytes are
/// shown, because a percentage would be invented.
#[cfg(feature = "self-update")]
fn download_progress<'a>(
    progress: &crate::services::update::Progress,
    t: &'static Tokens,
) -> Element<'a, Message> {
    use crate::ui::theme::text_caption;
    use rustman_core::text::human_size;

    let fraction = crate::app::download_fraction(progress);
    let detail = match (progress.total, fraction) {
        (Some(total), Some(fraction)) => format!(
            "{} / {} · {}%",
            human_size(progress.received as usize),
            human_size(total as usize),
            (fraction * 100.0).round() as u8
        ),
        _ => human_size(progress.received as usize),
    };
    let bar = iced::widget::progress_bar(0.0..=1.0, fraction.unwrap_or(0.0))
        .girth(6.0)
        .style(move |_| iced::widget::progress_bar::Style {
            background: Background::Color(t.raised),
            bar: Background::Color(t.accent_fill),
            border: Border::default(),
        });
    column![
        bar,
        text(detail)
            .size(text_caption())
            .color(t.on_raised.text_muted),
    ]
    .spacing(SPACE_XS / 2.0)
    .width(Length::Fixed(180.0))
    .align_x(Alignment::End)
    .into()
}

#[cfg(feature = "self-update")]
fn updates<'a>(state: &'a AppState, t: &'static Tokens) -> Element<'a, Message> {
    use crate::app::UpdateState;
    use crate::message::UpdateMsg;

    let action = |label: String, variant: Variant, message: Option<UpdateMsg>| {
        button_on(t, Surface::Raised, label, variant, Size::Regular)
            .on_press_maybe(message.map(Message::Update))
    };
    // Each state offers the action that moves it forward, so an update found
    // here is installed from here too: leaving only "Check for updates" hides
    // the install behind the small status-bar chip and makes the feature look
    // like it does nothing.
    let (description, control): (String, Element<'a, Message>) = match &state.update {
        UpdateState::Idle => (
            state.chrome.update_check_error.as_deref().map_or_else(
                || t.tr("Not checked yet", "尚未检查").to_owned(),
                |error| format!("{} · {error}", t.tr("Update check failed", "检查更新失败")),
            ),
            action(
                t.tr("Check for updates", "检查更新").to_owned(),
                Variant::Secondary,
                Some(UpdateMsg::Check),
            )
            .into(),
        ),
        UpdateState::Checking => (
            t.tr("Checking…", "正在检查…").to_owned(),
            action(
                t.tr("Check for updates", "检查更新").to_owned(),
                Variant::Secondary,
                None,
            )
            .into(),
        ),
        UpdateState::Available(info) => (
            format!(
                "{}: {}",
                t.tr("An update is available", "有可用更新"),
                info.version
            ),
            action(
                format!(
                    "{} {}",
                    t.tr("Download and install", "下载并安装"),
                    info.version
                ),
                Variant::Primary,
                Some(UpdateMsg::Install),
            )
            .into(),
        ),
        UpdateState::Installing => (
            t.tr("Downloading the update…", "正在下载更新…").to_owned(),
            download_progress(&state.update_progress, t),
        ),
        UpdateState::Ready(version) => (
            format!(
                "{} {}",
                t.tr("Installed, restart to use it:", "已安装，重启后生效："),
                version
            ),
            action(
                t.tr("Restart to update", "重启以更新").to_owned(),
                Variant::Primary,
                Some(UpdateMsg::Restart),
            )
            .into(),
        ),
        UpdateState::UpToDate => (
            t.tr("You're on the latest version", "已是最新版本")
                .to_owned(),
            action(
                t.tr("Check for updates", "检查更新").to_owned(),
                Variant::Secondary,
                Some(UpdateMsg::Check),
            )
            .into(),
        ),
        UpdateState::Failed(error) => (
            format!(
                "{}: {error}",
                t.tr("The last update failed", "上次更新失败")
            ),
            action(
                t.tr("Try again", "重试").to_owned(),
                Variant::Secondary,
                Some(UpdateMsg::Check),
            )
            .into(),
        ),
    };
    super::rows(
        t,
        vec![
            super::setting_row_text(
                t,
                t.tr("Updates", "更新"),
                super::hint(
                    t,
                    format!("{description}\n{}", crate::ui::update_chip::source_hint(t)),
                ),
                control,
            ),
            super::setting_row(
                t,
                t.tr("Check on launch", "启动时检查"),
                t.tr(
                    "Off means no network at all when RustmanX starts.",
                    "关闭后，RustmanX 启动时不会联网。",
                ),
                super::switch(
                    t,
                    state.auto_check_updates,
                    Message::Settings(SettingsMsg::AutoCheckUpdatesToggled),
                ),
            ),
        ],
    )
}

/// The card three taps on the footer reveal.
fn creator<'a>(t: &'static Tokens) -> Element<'a, Message> {
    let link = |label: &'static str, url: &'static str| {
        iced::widget::button(text(label).size(text_sm()).color(t.accent_text))
            .on_press(Message::App(AppMsg::OpenUrl(url.to_owned())))
            .padding(0)
            .style(|_, _| iced::widget::button::Style::default())
    };
    container(
        column![
            text(t.tr(
                "Built by Animesh, open to work and freelance gigs.",
                "由 Animesh 开发，可承接工作和自由职业项目。"
            ))
            .size(text_sm())
            .color(t.text),
            row![
                link(
                    "github.com/animeshchaudhri",
                    "https://github.com/animeshchaudhri"
                ),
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

    fn rendered(state: &AppState) -> Vec<String> {
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::ui::theme::UI_FONT,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(
            view(state, state.tokens()),
            iced::Size::new(900.0, 700.0),
            Cache::default(),
            &mut renderer,
        );
        let mut texts = Texts::default();
        ui.operate(&renderer, &mut texts);
        texts.0
    }

    /// The About card names this build, not the one it forked.
    #[test]
    fn the_about_card_names_this_build_and_links_this_fork() {
        let dir = TempDir::new("about-name");
        let state = crate::app::scratch_state(dir.path().to_path_buf());
        let texts = rendered(&state);

        let expected = format!("{} {}", brand::NAME, env!("CARGO_PKG_VERSION"));
        assert!(texts.iter().any(|text| text == &expected), "{:?}", texts);
        assert!(
            !texts.iter().any(|text| text.starts_with("Rustman ")),
            "the bare fork name never renders: {:?}",
            texts
        );
    }

    /// The update section carries the install and restart actions itself,
    /// rather than offering only "Check for updates" and leaving the rest to
    /// the status-bar chip.
    #[cfg(feature = "self-update")]
    #[test]
    fn the_update_row_offers_the_next_step_for_the_state() {
        use crate::app::UpdateState;

        let dir = TempDir::new("about-updates");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let t = state.tokens();
        let check = t.tr("Check for updates", "检查更新").to_owned();
        let restart = t.tr("Restart to update", "重启以更新").to_owned();

        state.update = UpdateState::Idle;
        let texts = rendered(&state);
        assert!(texts.contains(&check), "idle offers a check: {:?}", texts);
        assert!(texts.iter().any(|s| {
            s.contains("GitHub") && s.contains("misswell/rustman") && s.contains("SHA-256")
        }));
        state.chrome.update_check_error = Some("missing SHA256SUMS".to_owned());
        assert!(
            rendered(&state)
                .iter()
                .any(|s| s.contains("missing SHA256SUMS"))
        );
        state.chrome.update_check_error = None;

        state.update = UpdateState::Ready("0.5.2-beta.5".to_owned());
        let texts = rendered(&state);
        assert!(
            texts.contains(&restart),
            "ready offers the restart: {:?}",
            texts
        );
        assert!(
            texts.iter().any(|s| s.contains("0.5.2-beta.5")),
            "ready names the version: {:?}",
            texts
        );
        assert!(!texts.contains(&check), "ready no longer offers a check");

        state.update = UpdateState::Failed("disk full".to_owned());
        let texts = rendered(&state);
        assert!(
            texts.iter().any(|s| s.contains("disk full")),
            "the failure reason is shown: {:?}",
            texts
        );
    }
}

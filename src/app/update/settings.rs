use iced::Task;

use crate::app::AppState;
use crate::message::{ClientCertificateField, Message, SettingsMsg, TlsOption};
use crate::services::http::{ClientCertificate, ClientCertificateConfigError, TlsPin};
use crate::state::session::ClientCertificateDraft;

const MIN_ZOOM: f64 = 0.5;
const MAX_ZOOM: f64 = 2.0;

fn apply_theme(state: &mut AppState, index: usize) {
    use crate::ui::theme::{ORIGINAL_THEME_COUNT, Palette, THEMES};
    if index >= THEMES.len() || index == state.theme_idx {
        return;
    }
    if state.theme_idx < ORIGINAL_THEME_COUNT - 1 {
        state.last_dark_theme = state.theme_idx;
    }
    state.theme_idx = index;
    Palette::set_theme_idx(index);
    for tab in &mut state.tabs.tabs {
        tab.sync_editor_themes();
    }
}

pub(super) fn apply_mode(state: &mut AppState, mode: iced::theme::Mode) {
    use iced::theme::Mode;
    // Unknown system appearance leaves the last usable palette in place.
    if mode != Mode::None {
        let index = crate::ui::theme::theme_variant(
            state.theme_idx,
            state.last_dark_theme,
            mode == Mode::Dark,
        );
        apply_theme(state, index);
    }
}

pub(super) fn handle(state: &mut AppState, msg: SettingsMsg) -> Task<Message> {
    match msg {
        SettingsMsg::PageSelected(page) => {
            state.settings_page = Some(page);
            if page == crate::ui::settings::Page::OAuth {
                super::oauth::enter(state);
            } else {
                state.oauth.secret = Default::default();
            }
        }
        SettingsMsg::Closed => {
            state.settings_page = None;
            state.oauth.secret = Default::default();
        }
        SettingsMsg::OAuth(msg) => return super::oauth::handle(state, msg),
        SettingsMsg::ThemeChanged(idx) => {
            // Picking another family preserves automatic switching. An explicit
            // choice of its opposite variant takes precedence over the OS.
            if let Some(theme) = crate::ui::theme::THEMES.get(idx) {
                if state.tokens().dark != theme.dark {
                    state.follow_system = false;
                }
                apply_theme(state, idx);
            }
        }
        SettingsMsg::ThemeModeChanged(mode) => {
            state.follow_system = mode == iced::theme::Mode::None;
            if state.follow_system {
                return iced::system::theme().map(Message::SystemThemeChanged);
            }
            apply_mode(state, mode);
        }
        SettingsMsg::DensityChanged(density) => {
            state.density = density;
            crate::ui::theme::set_density(density);
        }
        SettingsMsg::LanguageChanged(language) => state.language = language,
        SettingsMsg::LayoutDirectionToggled => state.horizontal_layout = !state.horizontal_layout,
        SettingsMsg::ZoomSelected(scale) => state.ui_scale = scale.clamp(MIN_ZOOM, MAX_ZOOM),
        SettingsMsg::FontFamilyChanged(font) => {
            if state.ui_font != font {
                state.ui_font = font;
                crate::ui::theme::set_ui_font(font);
            }
        }
        SettingsMsg::FontSizeChanged(scale) => {
            let scale = crate::ui::theme::clamp_font_scale(scale);
            if (state.font_scale - scale).abs() > f32::EPSILON {
                state.font_scale = scale;
                crate::ui::theme::set_font_scale(scale);
                for tab in &mut state.tabs.tabs {
                    tab.sync_editor_fonts();
                }
            }
        }
        SettingsMsg::DefaultTimeoutChanged(v) => {
            state.default_timeout_ms = v.trim().parse().unwrap_or(0);
            state.default_timeout_text = v;
            crate::app::ipc::sync_service_settings(state);
        }
        SettingsMsg::PreviewLimitChanged(value) => {
            state.preview_limit_mb = value.clamp(1, 10);
            crate::app::ipc::sync_service_settings(state);
        }
        SettingsMsg::GitNameChanged(name) => state.git_user_name = name,
        SettingsMsg::GitEmailChanged(email) => state.git_user_email = email,
        SettingsMsg::GlobalPreRequestScriptEdited(action) => {
            state.global_pre_request_editor.perform(action);
            crate::app::ipc::sync_service_settings(state);
        }
        SettingsMsg::GlobalTestScriptEdited(action) => {
            state.global_test_editor.perform(action);
            crate::app::ipc::sync_service_settings(state);
        }
        SettingsMsg::GlobalVariablesEdited(action) => {
            state.global_variables_editor.perform(action);
            let (_, errors) = rustman_core::variables::Variables::parse_lines(
                &state.global_variables_editor.text(),
            );
            state.status_message = errors.first().cloned();
            crate::app::ipc::sync_service_settings(state);
        }
        SettingsMsg::TlsOptionToggled(option) => {
            toggle_tls(state, option);
            crate::app::ipc::sync_service_settings(state);
        }
        SettingsMsg::ClientCertificateInput(field, input) => {
            let draft = &mut state.client_certificate_draft;
            let value = match field {
                ClientCertificateField::Origin => &mut draft.origin,
                ClientCertificateField::Certificate => &mut draft.certificate,
                ClientCertificateField::PrivateKey => &mut draft.private_key,
                ClientCertificateField::RootCa => &mut draft.root_ca,
            };
            *value = input.0;
            draft.error = None;
        }
        SettingsMsg::ClientCertificateEdit(index) => {
            if let Some(item) = state.client_certificates.get(index) {
                state.client_certificate_draft = ClientCertificateDraft {
                    origin: item.origin().to_owned(),
                    certificate: item.certificate().to_string_lossy().into_owned(),
                    private_key: item.private_key().to_string_lossy().into_owned(),
                    root_ca: item
                        .root_ca()
                        .map_or_else(String::new, |path| path.to_string_lossy().into_owned()),
                    editing: true,
                    error: None,
                };
            }
        }
        SettingsMsg::ClientCertificateSave => save_client_certificate(state),
        SettingsMsg::ClientCertificateRemove(index) => {
            if index < state.client_certificates.len() {
                let removed = state.client_certificates.remove(index);
                if removed.origin() == state.client_certificate_draft.origin {
                    state.client_certificate_draft = ClientCertificateDraft::default();
                }
                crate::app::ipc::sync_service_settings(state);
            }
        }
        SettingsMsg::ClientCertificateCancel => {
            state.client_certificate_draft = ClientCertificateDraft::default();
        }
        SettingsMsg::McpEnabledToggled(enabled) => {
            state.mcp_enabled = enabled;
            if enabled {
                crate::app::ipc::restart(state);
            } else {
                crate::app::ipc::stop(state);
            }
        }
        SettingsMsg::McpPermissionChanged(mode) => {
            if matches!(mode.as_str(), "read_only" | "read_write" | "full_access") {
                state.mcp_permission_mode.clone_from(&mode);
                crate::app::ipc::sync_service_settings(state);
            }
        }
        SettingsMsg::McpHttpToggled(enabled) => {
            state.mcp_http_enabled = enabled;
            crate::app::ipc::sync_http(state);
        }
        SettingsMsg::McpHttpPortChanged(port) => {
            state.mcp_http_port_text = port;
        }
        SettingsMsg::McpHttpPortApplied => crate::app::ipc::apply_http_port(state),
        SettingsMsg::McpAllowPrivateToggled(allowed) => {
            state.mcp_allow_private = allowed;
            crate::app::ipc::sync_service_settings(state);
        }
        SettingsMsg::McpAllowPublicToggled(allowed) => {
            state.mcp_allow_public = allowed;
            crate::app::ipc::sync_service_settings(state);
        }
        SettingsMsg::McpDeniedHostsChanged(hosts) => {
            state.mcp_denied_hosts_text = hosts;
            crate::app::ipc::sync_service_settings(state);
        }
        SettingsMsg::McpCopyConfig => {
            return iced::clipboard::write::<Message>(crate::app::ipc::client_config(state));
        }
        SettingsMsg::CreatorTapped => {
            state.creator_taps += 1;
            if state.creator_taps >= 3 {
                state.creator_taps = 0;
                state.creator_unlocked = !state.creator_unlocked;
            }
        }
        #[cfg(feature = "self-update")]
        SettingsMsg::AutoCheckUpdatesToggled => {
            state.auto_check_updates = !state.auto_check_updates
        }
    }
    Task::none()
}

fn save_client_certificate(state: &mut AppState) {
    let draft = &state.client_certificate_draft;
    let root_ca = draft.root_ca.trim();
    let certificate = ClientCertificate::new(
        &draft.origin,
        draft.certificate.trim().into(),
        draft.private_key.trim().into(),
        (!root_ca.is_empty()).then(|| root_ca.into()),
    );
    let certificate = match certificate {
        Ok(certificate) => certificate,
        Err(error) => {
            let t = state.tokens();
            state.client_certificate_draft.error = Some(match error {
                ClientCertificateConfigError::Origin => t.tr(
                    "Enter an HTTPS origin with a host and optional port.",
                    "请输入包含主机名和可选端口的 HTTPS 源地址。",
                ),
                ClientCertificateConfigError::Paths => t.tr(
                    "Enter absolute local paths for the PEM files.",
                    "请输入 PEM 文件的本机绝对路径。",
                ),
            });
            return;
        }
    };
    if let Some(existing) = state
        .client_certificates
        .iter_mut()
        .find(|item| item.origin() == certificate.origin())
    {
        *existing = certificate;
    } else {
        state.client_certificates.push(certificate);
    }
    state.client_certificate_draft = ClientCertificateDraft::default();
    crate::app::ipc::sync_service_settings(state);
}

fn toggle_tls(state: &mut AppState, option: TlsOption) {
    let tls = &mut state.tls_options;
    match option {
        TlsOption::AcceptInvalidCerts => tls.accept_invalid_certs = !tls.accept_invalid_certs,
        TlsOption::Http1Only => tls.http1_only = !tls.http1_only,
        TlsOption::ForceTls12 => tls.pin = toggled_pin(tls.pin, TlsPin::Tls12),
        TlsOption::ForceTls13 => tls.pin = toggled_pin(tls.pin, TlsPin::Tls13),
    }
    // The send service rebuilds its transport from the current settings on the
    // next request, and imports build a fresh one too; nothing is cached here.
}

/// Selecting the active pin clears it; selecting another replaces it.
fn toggled_pin(current: TlsPin, selected: TlsPin) -> TlsPin {
    if current == selected {
        TlsPin::Any
    } else {
        selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::settings::Page;

    fn app() -> (AppState, crate::test_support::TempDir) {
        let dir = crate::test_support::TempDir::new("settings");
        (crate::app::boot::load(dir.path().to_path_buf()), dir)
    }

    fn send(state: &mut AppState, msg: SettingsMsg) -> Task<Message> {
        crate::app::update::update(state, Message::Settings(msg))
    }

    #[test]
    fn system_theme_tracks_the_selected_family_and_stale_events_are_ignored() {
        use iced::theme::Mode;
        let (mut state, _dir) = app();
        let os = |s: &mut AppState, mode| {
            let _ = crate::app::update::update(s, Message::SystemThemeChanged(mode));
        };
        let _ = send(&mut state, SettingsMsg::ThemeChanged(3));
        let _ = send(&mut state, SettingsMsg::ThemeModeChanged(Mode::None));
        os(&mut state, Mode::Light);
        assert_eq!(state.theme_idx, 7);
        os(&mut state, Mode::None);
        assert_eq!(state.theme_idx, 7);
        os(&mut state, Mode::Dark);
        assert_eq!(state.theme_idx, 3);
        for light in 8..11 {
            let _ = send(&mut state, SettingsMsg::ThemeChanged(light + 3));
            os(&mut state, Mode::Light);
            assert_eq!(state.theme_idx, light);
            os(&mut state, Mode::Dark);
            assert_eq!(state.theme_idx, light + 3);
        }
        let _ = send(&mut state, SettingsMsg::ThemeChanged(10));
        assert!(!state.follow_system);
        os(&mut state, Mode::Dark);
        assert_eq!(state.theme_idx, 10);
        let _ = send(&mut state, SettingsMsg::ThemeModeChanged(Mode::Dark));
        assert_eq!(state.theme_idx, 13);
    }

    #[test]
    fn settings_open_on_a_page_and_close() {
        let (mut state, _dir) = app();
        let _ = send(&mut state, SettingsMsg::PageSelected(Page::General));
        assert_eq!(state.settings_page, Some(Page::General));
        assert!(
            state.any_visible_code_editor_focused(),
            "app undo stands down for the script editors"
        );
        let _ = send(&mut state, SettingsMsg::PageSelected(Page::Appearance));
        assert!(!state.any_visible_code_editor_focused());
        let _ = send(&mut state, SettingsMsg::Closed);
        assert_eq!(state.settings_page, None);
    }

    #[test]
    fn zoom_choices_are_clamped_like_the_shortcuts() {
        let (mut state, _dir) = app();
        let _ = send(&mut state, SettingsMsg::ZoomSelected(1.25));
        assert!((state.ui_scale - 1.25).abs() < f64::EPSILON);
        let _ = send(&mut state, SettingsMsg::ZoomSelected(9.0));
        assert!((state.ui_scale - MAX_ZOOM).abs() < f64::EPSILON);
    }

    #[test]
    fn font_choices_apply_and_clamp() {
        let (mut state, _dir) = app();
        let _ = send(
            &mut state,
            SettingsMsg::FontFamilyChanged(crate::ui::theme::UiFont::Mono),
        );
        assert_eq!(state.ui_font, crate::ui::theme::UiFont::Mono);
        let _ = send(&mut state, SettingsMsg::FontSizeChanged(9.0));
        assert_eq!(state.font_scale, crate::ui::theme::MAX_FONT_SCALE);
        assert_eq!(
            crate::ui::theme::font_scale(),
            crate::ui::theme::MAX_FONT_SCALE
        );
        let _ = send(&mut state, SettingsMsg::FontSizeChanged(0.1));
        assert_eq!(state.font_scale, crate::ui::theme::MIN_FONT_SCALE);
        crate::ui::theme::set_ui_font(crate::ui::theme::UiFont::Inter);
        crate::ui::theme::set_font_scale(1.0);
    }

    #[test]
    fn the_identity_is_kept_in_settings_and_never_written_to_git_config() {
        let (mut state, _dir) = app();
        assert_eq!(
            send(&mut state, SettingsMsg::GitNameChanged("Ada".into())).units(),
            0
        );
        assert_eq!(
            send(
                &mut state,
                SettingsMsg::GitEmailChanged("ada@example.invalid".into())
            )
            .units(),
            0
        );
        assert_eq!(
            (state.git_user_name.as_str(), state.git_user_email.as_str()),
            ("Ada", "ada@example.invalid")
        );
    }

    #[test]
    fn the_tls_version_pins_exclude_each_other() {
        let (mut state, _dir) = app();
        let _ = send(
            &mut state,
            SettingsMsg::TlsOptionToggled(TlsOption::ForceTls12),
        );
        let _ = send(
            &mut state,
            SettingsMsg::TlsOptionToggled(TlsOption::ForceTls13),
        );
        assert_eq!(state.tls_options.pin, TlsPin::Tls13);
    }
}

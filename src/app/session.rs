use std::time::Duration;

use rustman_core::store::SessionStore;

use crate::message::{AppMsg, Message};
use crate::services::http::TlsPin;
use crate::state::session::AppSession;

use super::AppState;

/// Autosave waits this long after the last change, so a burst of edits is
/// saved once, as it ends.
pub(crate) const AUTOSAVE_PAUSE: Duration = Duration::from_millis(1500);

/// Hands the session to the storage thread, which serializes and writes it
/// off the UI thread. The dirty flag, which keeps the autosave subscription
/// running (see `subscription`), clears now and is set again if the write
/// fails (`AppMsg::StoreFailed`), so a failed save is retried. Without a
/// writable database there is nothing to retry, and the status line already
/// says why.
pub(crate) fn persist_session(state: &mut AppState) {
    state.session_dirty = false;
    let Some(store) = state.store.as_ref().filter(|store| store.writable()) else {
        return;
    };
    let session = session_from_state(state);
    store.write_with(
        move |store| store.save_session(&session),
        |e| Message::App(AppMsg::StoreFailed(e)),
    );
}

/// Saves the session if it changed, and waits until every queued write has
/// landed: for when the process is about to end, by closing the window or
/// restarting into an update. A rename still being typed is stored too: it
/// is on screen, and only Enter would otherwise store it.
pub(crate) fn save_before_exit(state: &mut AppState) {
    super::update::finish_rename(state);
    super::update::finish_title_edit(state);
    // A resize is only recorded once the async maximized check answers; if the
    // window closes before that, record the last known normal size now.
    if !state.chrome.maximized
        && let Some(size) = state.chrome.window
    {
        crate::app::update::record_window_size(state, size);
    }
    if state.session_dirty {
        persist_session(state);
    }
    if let Some(store) = &state.store
        && let Err(e) = store.flush()
    {
        log::error!("the last save didn't land: {e}");
    }
}

/// Snapshot of everything that survives a restart: open tabs plus every user
/// setting. The settings half must mirror `restore_settings` field for field.
pub(crate) fn session_from_state(state: &AppState) -> AppSession {
    AppSession {
        tabs: state.tabs.tabs.iter().map(|t| t.into()).collect(),
        active_tab: state.tabs.active,
        active_env_id: state.active_env().map(|e| e.id.clone()),
        expanded_env_ids: state.sidebar.env_edit_rows.keys().cloned().collect(),
        expanded_tree_ids: state.sidebar.expanded.clone(),
        designs: crate::state::workbench::snapshot(state),
        dictionary: state.chrome.dictionary.clone(),
        scenarios: state.chrome.automation.scenarios.clone(),
        sidebar_panel: format!("{:?}", state.sidebar.panel),
        sidebar_width: state.sidebar_width,
        sidebar_collapsed: state.sidebar.collapsed,
        theme_idx: state.theme_idx,
        follow_system: state.follow_system,
        last_dark_theme: state.last_dark_theme,
        density: state.density,
        language: state.language,
        horizontal_layout: state.horizontal_layout,
        panel_split: state.panel_split,
        system_title_bar: state.window_prefs.system_title_bar,
        adaptive_panes: true,
        request_width: state.window_prefs.request_width,
        request_height: state.window_prefs.request_height,
        window_width: state.window_prefs.window_size.map(|s| s.width),
        window_height: state.window_prefs.window_size.map(|s| s.height),
        ui_scale: state.ui_scale,
        font_scale: state.font_scale,
        ui_font: state.ui_font,
        default_timeout_ms: state.default_timeout_ms,
        preview_limit_mb: state.preview_limit_mb,
        global_pre_request_script: state.global_pre_request_editor.text(),
        global_test_script: state.global_test_editor.text(),
        global_variables_text: state.global_variables_editor.text(),
        git_user_name: Some(state.git_user_name.clone()),
        git_user_email: Some(state.git_user_email.clone()),
        tls_accept_invalid_certs: state.tls_options.accept_invalid_certs,
        tls_http1_only: state.tls_options.http1_only,
        tls_force_tls12: state.tls_options.pin == TlsPin::Tls12,
        tls_force_tls13: state.tls_options.pin == TlsPin::Tls13,
        client_certificates: state.client_certificates.clone(),
        mcp_enabled: state.mcp_enabled,
        mcp_permission_mode: state.mcp_permission_mode.clone(),
        mcp_http_enabled: state.mcp_http_enabled,
        mcp_http_port: state.mcp_http_port,
        mcp_allow_private: state.mcp_allow_private,
        mcp_allow_public: state.mcp_allow_public,
        mcp_denied_hosts: denied_hosts(&state.mcp_denied_hosts_text),
        oauth_profiles: state.oauth.profiles.clone(),
        // Cookie persistence goes through the service's encrypted secure
        // blob. This field remains only to read legacy workspaces.
        http_cookies_json: None,
        // Package-manager builds have no update check, so the persisted
        // preference is always false there.
        #[cfg(feature = "self-update")]
        auto_check_updates: state.auto_check_updates,
        #[cfg(not(feature = "self-update"))]
        auto_check_updates: false,
    }
}

/// Apply the saved user settings to a freshly booted state (tabs and the
/// active environment are restored by `boot`). Values are clamped to the
/// ranges their controls allow, so a hand-edited or corrupt session can't
/// boot into an unusable layout.
pub(crate) fn restore_settings(state: &mut AppState, sess: &AppSession) {
    state.chrome.designs.clone_from(&sess.designs);
    state.chrome.dictionary.clone_from(&sess.dictionary);
    state
        .chrome
        .automation
        .scenarios
        .clone_from(&sess.scenarios);
    state.theme_idx = sess.theme_idx.min(crate::ui::theme::THEMES.len() - 1);
    state.follow_system = sess.follow_system;
    state.last_dark_theme = sess.last_dark_theme;
    state.density = sess.density;
    crate::ui::theme::set_density(state.density);
    state.language = sess.language;
    crate::ui::theme::Palette::set_theme_idx(sess.theme_idx);
    state.sidebar.panel = parse_sidebar_panel(&sess.sidebar_panel);
    // The workspace may have changed since the last session. Restore only
    // surviving nodes, including descendants that aren't currently visible.
    state.sidebar.expanded = state
        .collections
        .iter()
        .map(|collection| &collection.id)
        .chain(state.groups.iter().map(|folder| &folder.id))
        .filter(|id| sess.expanded_tree_ids.contains(*id))
        .cloned()
        .collect();
    state.sidebar.env_edit_rows.clear();
    for env in &state.environments {
        if sess.expanded_env_ids.contains(&env.id) {
            state.sidebar.open_environment(env);
        }
    }
    state.sidebar.collapsed = sess.sidebar_collapsed;
    state.sidebar_width = if sess.sidebar_width.is_finite() {
        sess.sidebar_width.clamp(160.0, 600.0)
    } else {
        crate::state::session::default_sidebar_width()
    };
    state.horizontal_layout = sess.horizontal_layout;
    state.window_prefs = window_prefs(sess);
    state.panel_split = if (1..=99).contains(&sess.panel_split) {
        sess.panel_split
    } else {
        crate::state::session::default_panel_split()
    };
    state.ui_scale = if sess.ui_scale.is_finite() {
        sess.ui_scale.clamp(0.5, 2.0)
    } else {
        crate::state::session::default_ui_scale()
    };
    state.font_scale = crate::ui::theme::clamp_font_scale(sess.font_scale);
    state.ui_font = sess.ui_font;
    crate::ui::theme::set_font_scale(state.font_scale);
    crate::ui::theme::set_ui_font(state.ui_font);
    state.preview_limit_mb = sess.preview_limit_mb.clamp(1, 10);
    state.default_timeout_ms = sess.default_timeout_ms;
    state.default_timeout_text = sess.default_timeout_ms.to_string();
    state.global_pre_request_editor =
        iced::widget::text_editor::Content::with_text(&sess.global_pre_request_script);
    state.global_test_editor =
        iced::widget::text_editor::Content::with_text(&sess.global_test_script);
    state.global_variables_editor =
        iced::widget::text_editor::Content::with_text(&sess.global_variables_text);
    // `None` = a session from before the identity was saved here: keep what
    // boot read from the repository's git config.
    if let Some(name) = &sess.git_user_name {
        state.git_user_name = name.clone();
    }
    if let Some(email) = &sess.git_user_email {
        state.git_user_email = email.clone();
    }
    state.tls_options = crate::services::http::TlsOptions {
        accept_invalid_certs: sess.tls_accept_invalid_certs,
        http1_only: sess.tls_http1_only,
        // Both pins could never complete a handshake, so they pin none.
        pin: match (sess.tls_force_tls12, sess.tls_force_tls13) {
            (true, false) => TlsPin::Tls12,
            (false, true) => TlsPin::Tls13,
            _ => TlsPin::Any,
        },
    };
    state
        .client_certificates
        .clone_from(&sess.client_certificates);
    state.oauth.profiles.clone_from(&sess.oauth_profiles);
    state.mcp_enabled = sess.mcp_enabled;
    state.mcp_permission_mode = if matches!(
        sess.mcp_permission_mode.as_str(),
        "read_only" | "read_write" | "full_access"
    ) {
        sess.mcp_permission_mode.clone()
    } else {
        "read_write".to_owned()
    };
    state.mcp_http_enabled = sess.mcp_http_enabled;
    state.mcp_http_port = if sess.mcp_http_port == 0 {
        7799
    } else {
        sess.mcp_http_port
    };
    state.mcp_http_port_text = state.mcp_http_port.to_string();
    state.mcp_allow_private = sess.mcp_allow_private;
    state.mcp_allow_public = sess.mcp_allow_public;
    state.mcp_denied_hosts_text = sess.mcp_denied_hosts.join(", ");
    #[cfg(feature = "self-update")]
    {
        state.auto_check_updates = sess.auto_check_updates;
    }
}

fn denied_hosts(text: &str) -> Vec<String> {
    text.split([',', '\n'])
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn parse_sidebar_panel(s: &str) -> crate::message::SidebarPanel {
    use crate::message::SidebarPanel;
    match s {
        "History" => SidebarPanel::History,
        "Environments" => SidebarPanel::Environments,
        "Git" => SidebarPanel::Git,
        "Runner" => SidebarPanel::Runner,
        _ => SidebarPanel::Collections,
    }
}

/// Pre-adaptive releases always saved both default dimensions, even if
/// untouched. Only interpret those numbers during migration so a new drag
/// to exactly 520 or 320 px will still stick.
fn window_prefs(sess: &AppSession) -> crate::app::WindowPrefs {
    use crate::ui::theme::{REFERENCE_PANES, REQUEST_PANE};
    let restore = |saved: Option<f32>, old_default: f32, reference: f32| {
        let saved = saved.filter(|px| px.is_finite());
        if sess.adaptive_panes {
            saved
        } else if let Some(px) = saved {
            (px != old_default).then_some(px)
        } else {
            Some((reference * f32::from(sess.panel_split) / 100.0).round())
        }
    };
    crate::app::WindowPrefs {
        system_title_bar: sess.system_title_bar,
        request_width: restore(
            sess.request_width,
            REQUEST_PANE.width,
            REFERENCE_PANES.width,
        ),
        request_height: restore(
            sess.request_height,
            REQUEST_PANE.height,
            REFERENCE_PANES.height,
        ),
        window_size: sess
            .window_width
            .zip(sess.window_height)
            .and_then(|(w, h)| crate::app::valid_window_size(w, h)),
    }
}

#[cfg(test)]
mod round_trip_tests {
    use super::*;
    use crate::message::{
        ClientCertificateField, LayoutMsg, LocalSettingInput, Message, SettingsMsg, SidebarMsg,
        SidebarPanel, TlsOption,
    };
    use crate::test_support::TempDir;

    /// Every setting a user can change, changed through the same messages
    /// the UI sends, must come back after a restart (issue #68: the layout
    /// option, zoom and split used to reset; the git identity only survived
    /// when both halves were set).
    #[test]
    fn every_user_setting_survives_a_restart() {
        let dir = TempDir::new("settings");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let send = |state: &mut AppState, msg: Message| {
            let _ = crate::app::update::update(state, msg);
        };

        send(&mut state, Message::Settings(SettingsMsg::ThemeChanged(2)));
        send(
            &mut state,
            Message::Settings(SettingsMsg::ThemeModeChanged(iced::theme::Mode::None)),
        );
        send(
            &mut state,
            Message::Settings(SettingsMsg::DensityChanged(
                crate::ui::theme::Density::Spacious,
            )),
        );
        let language_change = Message::Settings(SettingsMsg::LanguageChanged(
            crate::ui::i18n::Language::SimplifiedChinese,
        ));
        assert!(crate::app::update::marks_session_dirty(&language_change));
        send(&mut state, language_change);
        send(
            &mut state,
            Message::Settings(SettingsMsg::FontFamilyChanged(
                crate::ui::theme::UiFont::Serif,
            )),
        );
        send(
            &mut state,
            Message::Settings(SettingsMsg::FontSizeChanged(1.2)),
        );
        send(
            &mut state,
            Message::Settings(SettingsMsg::LayoutDirectionToggled),
        );
        send(
            &mut state,
            Message::Settings(SettingsMsg::DefaultTimeoutChanged("4500".into())),
        );
        send(
            &mut state,
            Message::Settings(SettingsMsg::GitNameChanged("Ada Lovelace".into())),
        );
        send(
            &mut state,
            Message::Settings(SettingsMsg::TlsOptionToggled(TlsOption::AcceptInvalidCerts)),
        );
        send(
            &mut state,
            Message::Settings(SettingsMsg::TlsOptionToggled(TlsOption::Http1Only)),
        );
        send(
            &mut state,
            Message::Settings(SettingsMsg::TlsOptionToggled(TlsOption::ForceTls13)),
        );
        let certificate_path = dir.path().join("client.pem");
        let private_key_path = dir.path().join("client-key.pem");
        for (field, value) in [
            (
                ClientCertificateField::Origin,
                "HTTPS://API.Example.test:8443/".to_owned(),
            ),
            (
                ClientCertificateField::Certificate,
                certificate_path.display().to_string(),
            ),
            (
                ClientCertificateField::PrivateKey,
                private_key_path.display().to_string(),
            ),
        ] {
            send(
                &mut state,
                Message::Settings(SettingsMsg::ClientCertificateInput(
                    field,
                    LocalSettingInput(value),
                )),
            );
        }
        send(
            &mut state,
            Message::Settings(SettingsMsg::ClientCertificateSave),
        );
        #[cfg(feature = "self-update")]
        send(
            &mut state,
            Message::Settings(SettingsMsg::AutoCheckUpdatesToggled),
        );
        state.global_pre_request_editor =
            iced::widget::text_editor::Content::with_text("set(\"a\", 1)");
        state.global_test_editor = iced::widget::text_editor::Content::with_text("assert(true)");
        state.global_variables_editor =
            iced::widget::text_editor::Content::with_text("host=example.test\nsecret:token=abc");
        send(&mut state, Message::Layout(LayoutMsg::ZoomIn));
        send(
            &mut state,
            Message::Layout(LayoutMsg::RequestHeightChanged(600.0)),
        );
        send(
            &mut state,
            Message::Layout(LayoutMsg::SidebarWidthChanged(321.0)),
        );
        let resized_window = iced::Size::new(1440.0, 900.0);
        send(
            &mut state,
            Message::Window(crate::message::WindowMsg::Resized(resized_window)),
        );
        send(
            &mut state,
            Message::Window(crate::message::WindowMsg::MaximizedChanged {
                maximized: false,
                size: resized_window,
            }),
        );
        send(
            &mut state,
            Message::Sidebar(SidebarMsg::PanelSelected(SidebarPanel::History)),
        );
        send(&mut state, Message::Sidebar(SidebarMsg::ToggleCollapsed));
        assert!(state.session_dirty, "settings changes must schedule a save");

        send(
            &mut state,
            Message::Settings(SettingsMsg::PreviewLimitChanged(4)),
        );
        assert_eq!(
            state.service.as_ref().unwrap().settings().body_limit,
            4 * 1_000_000
        );
        state
            .service
            .as_ref()
            .unwrap()
            .upsert_cookie(
                "sid=persisted-cookie; Path=/; Secure; HttpOnly; Max-Age=3600",
                "https://api.example.test/",
            )
            .unwrap();
        state.cookies = state.service.as_ref().unwrap().cookie_records();

        // What autosave / window close do.
        persist_session(&mut state);
        let expected = session_from_state(&state);
        assert!(
            expected.http_cookies_json.is_none(),
            "session autosave must not contain plaintext cookies"
        );
        drop(state);

        let restored = crate::app::boot::load(dir.path().to_path_buf());
        crate::ui::theme::Palette::set_theme_idx(0);

        assert_eq!(restored.theme_idx, 2);
        assert!(restored.follow_system);
        assert_eq!(restored.density, crate::ui::theme::Density::Spacious);
        assert_eq!(crate::ui::theme::row_height(), 36.0);
        crate::ui::theme::set_density(Default::default());
        assert_eq!(
            restored.language,
            crate::ui::i18n::Language::SimplifiedChinese
        );
        assert_eq!(restored.tokens().tr("Settings", "设置"), "设置");
        assert_eq!(restored.ui_font, crate::ui::theme::UiFont::Serif);
        assert!((restored.font_scale - 1.2).abs() < 1e-6);
        let fresh_layout =
            crate::app::WINDOW_SIZE.width >= crate::ui::theme::SIDE_BY_SIDE_MIN_WIDTH;
        assert_eq!(
            restored.horizontal_layout, !fresh_layout,
            "layout direction, toggled once"
        );
        assert_eq!(restored.preview_limit_mb, 4);
        assert_eq!(
            restored.service.as_ref().unwrap().settings().body_limit,
            4 * 1_000_000
        );
        assert_eq!(restored.default_timeout_ms, 4500);
        assert_eq!(restored.default_timeout_text, "4500");
        assert!(
            restored.cookies.is_empty(),
            "an unpersisted in-memory cookie jar must not be smuggled through session JSON"
        );
        assert_eq!(restored.git_user_name, "Ada Lovelace");
        assert!(restored.tls_options.accept_invalid_certs);
        assert!(restored.tls_options.http1_only);
        assert_eq!(restored.tls_options.pin, TlsPin::Tls13);
        let [certificate] = restored.client_certificates.as_slice() else {
            panic!("expected one saved client certificate");
        };
        assert_eq!(certificate.origin(), "https://api.example.test:8443");
        assert_eq!(certificate.certificate(), certificate_path);
        assert_eq!(certificate.private_key(), private_key_path);
        assert_eq!(
            restored
                .service
                .as_ref()
                .unwrap()
                .settings()
                .client_certificates,
            restored.client_certificates,
        );
        #[cfg(feature = "self-update")]
        assert!(restored.auto_check_updates);
        assert_eq!(
            restored.global_pre_request_editor.text().trim_end(),
            "set(\"a\", 1)"
        );
        assert_eq!(
            restored.global_test_editor.text().trim_end(),
            "assert(true)"
        );
        assert_eq!(
            restored.global_variables_editor.text(),
            "host=example.test\nsecret:token=abc"
        );
        assert!(
            (restored.ui_scale - 1.1).abs() < 1e-9,
            "zoom {}",
            restored.ui_scale
        );
        let prefs = restored.window_prefs;
        let resized = if restored.horizontal_layout {
            prefs.request_width
        } else {
            prefs.request_height
        };
        assert_eq!(
            resized,
            Some(600.0),
            "the drag lands on the current orientation"
        );
        assert_eq!(prefs.window_size, Some(resized_window));
        assert_eq!(restored.sidebar_width, 321.0);
        assert_eq!(restored.sidebar.panel, SidebarPanel::History);
        assert!(restored.sidebar.collapsed);

        // And nothing else drifts: a restored state saves the same settings.
        let again = session_from_state(&restored);
        let settings = |s: &AppSession| {
            let mut v = serde_json::to_value(s).unwrap();
            v.as_object_mut().unwrap().remove("tabs");
            v
        };
        assert_eq!(settings(&again), settings(&expected));
        crate::ui::theme::set_ui_font(crate::ui::theme::UiFont::Inter);
        crate::ui::theme::set_font_scale(1.0);
    }

    fn restored(sess: &AppSession) -> crate::app::WindowPrefs {
        window_prefs(sess)
    }

    #[test]
    fn window_prefs_round_trip() {
        let saved = crate::app::WindowPrefs {
            system_title_bar: true,
            request_width: Some(640.0),
            request_height: Some(280.0),
            window_size: Some(iced::Size::new(1440.0, 900.0)),
        };
        let sess = AppSession {
            system_title_bar: saved.system_title_bar,
            request_width: saved.request_width,
            request_height: saved.request_height,
            window_width: Some(1440.0),
            window_height: Some(900.0),
            ..AppSession::default()
        };
        let json = serde_json::to_string(&sess).unwrap();
        assert_eq!(restored(&serde_json::from_str(&json).unwrap()), saved);
    }

    #[test]
    fn only_legacy_default_sizes_are_migrated() {
        let mut sess = AppSession {
            request_width: Some(520.0),
            request_height: Some(320.0),
            ..AppSession::default()
        };
        assert_eq!(window_prefs(&sess), crate::app::WindowPrefs::fresh());
        sess.adaptive_panes = true;
        let restored = window_prefs(&sess);
        assert_eq!(restored.request_width, Some(520.0));
        assert_eq!(restored.request_height, Some(320.0));
    }

    #[test]
    fn default_window_prefs_add_nothing_to_the_saved_session() {
        let json = serde_json::to_value(AppSession::default()).unwrap();
        for key in [
            "system_title_bar",
            "request_width",
            "request_height",
            "window_width",
            "window_height",
        ] {
            assert!(
                json.get(key).is_none(),
                "{key} must be skipped at its default"
            );
        }
    }

    #[test]
    fn window_size_survives_restart_and_sets_initial_window_settings() {
        use crate::message::WindowMsg;

        let dir = TempDir::new("window-size-restart");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(
            crate::app::window_settings(&state).size,
            crate::app::WINDOW_SIZE
        );

        let size = iced::Size::new(1440.0, 900.0);
        let _ = crate::app::update::update(&mut state, Message::Window(WindowMsg::Resized(size)));
        let _ = crate::app::update::update(
            &mut state,
            Message::Window(WindowMsg::MaximizedChanged {
                maximized: false,
                size,
            }),
        );
        assert!(state.session_dirty, "resizing the window schedules a save");

        save_before_exit(&mut state);
        drop(state);

        let restored = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(restored.window_prefs.window_size, Some(size));
        assert_eq!(crate::app::window_settings(&restored).size, size);
    }

    #[test]
    fn maximized_window_size_does_not_overwrite_normal_size() {
        use crate::message::WindowMsg;

        let dir = TempDir::new("window-size-maximized");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());

        let normal = iced::Size::new(1360.0, 840.0);
        let _ = crate::app::update::update(&mut state, Message::Window(WindowMsg::Resized(normal)));
        let _ = crate::app::update::update(
            &mut state,
            Message::Window(WindowMsg::MaximizedChanged {
                maximized: false,
                size: normal,
            }),
        );
        persist_session(&mut state);
        assert!(!state.session_dirty);

        let maximized = iced::Size::new(1920.0, 1080.0);
        let _ =
            crate::app::update::update(&mut state, Message::Window(WindowMsg::Resized(maximized)));
        let _ = crate::app::update::update(
            &mut state,
            Message::Window(WindowMsg::MaximizedChanged {
                maximized: true,
                size: maximized,
            }),
        );
        assert!(state.chrome.maximized);
        assert_eq!(state.chrome.window, Some(maximized));
        assert_eq!(state.window_prefs.window_size, Some(normal));
        assert!(!state.session_dirty);

        save_before_exit(&mut state);
        drop(state);

        let restored = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(crate::app::window_settings(&restored).size, normal);
    }

    #[test]
    fn invalid_saved_window_sizes_fall_back_to_default() {
        use crate::message::WindowMsg;

        let dir = TempDir::new("window-size-invalid");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let cases = [
            (None, None),
            (Some(1440.0), None),
            (None, Some(900.0)),
            (Some(0.0), Some(0.0)),
            (Some(-100.0), Some(800.0)),
            (Some(f32::NAN), Some(800.0)),
            (Some(1280.0), Some(f32::INFINITY)),
            (Some(100.0), Some(80.0)),
            (Some(399.0), Some(300.0)),
            (Some(400.0), Some(299.0)),
        ];
        for (window_width, window_height) in cases {
            let sess = AppSession {
                window_width,
                window_height,
                ..AppSession::default()
            };
            restore_settings(&mut state, &sess);
            assert_eq!(
                state.window_prefs.window_size, None,
                "({window_width:?}, {window_height:?})"
            );
            assert_eq!(
                crate::app::window_settings(&state).size,
                crate::app::WINDOW_SIZE
            );
        }

        // A bogus runtime resize (e.g. Windows minimize reporting 0x0) must not
        // clobber a previously recorded normal size.
        let normal = iced::Size::new(1400.0, 860.0);
        let _ = crate::app::update::update(&mut state, Message::Window(WindowMsg::Resized(normal)));
        let _ = crate::app::update::update(
            &mut state,
            Message::Window(WindowMsg::MaximizedChanged {
                maximized: false,
                size: normal,
            }),
        );
        let tiny = iced::Size::new(0.0, 0.0);
        let _ = crate::app::update::update(&mut state, Message::Window(WindowMsg::Resized(tiny)));
        let _ = crate::app::update::update(
            &mut state,
            Message::Window(WindowMsg::MaximizedChanged {
                maximized: false,
                size: tiny,
            }),
        );
        assert_eq!(state.window_prefs.window_size, Some(normal));
    }

    #[test]
    fn unchanged_window_size_events_do_not_dirty_session() {
        use crate::message::WindowMsg;

        let dir = TempDir::new("window-size-idle");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let default = crate::app::WINDOW_SIZE;
        let _ =
            crate::app::update::update(&mut state, Message::Window(WindowMsg::Resized(default)));
        let _ = crate::app::update::update(
            &mut state,
            Message::Window(WindowMsg::MaximizedChanged {
                maximized: false,
                size: default,
            }),
        );
        assert!(
            !state.session_dirty,
            "initial default size must not trigger autosave"
        );

        let resized = iced::Size::new(1500.0, 920.0);
        let _ =
            crate::app::update::update(&mut state, Message::Window(WindowMsg::Resized(resized)));
        let _ = crate::app::update::update(
            &mut state,
            Message::Window(WindowMsg::MaximizedChanged {
                maximized: false,
                size: resized,
            }),
        );
        assert!(state.session_dirty);
        save_before_exit(&mut state);
        drop(state);

        let mut restored = crate::app::boot::load(dir.path().to_path_buf());
        let _ =
            crate::app::update::update(&mut restored, Message::Window(WindowMsg::Resized(resized)));
        let _ = crate::app::update::update(
            &mut restored,
            Message::Window(WindowMsg::MaximizedChanged {
                maximized: false,
                size: resized,
            }),
        );
        assert!(
            !restored.session_dirty,
            "matching restored size must not trigger autosave"
        );
    }

    #[test]
    fn a_saved_ratio_becomes_pixels_so_existing_users_keep_their_split() {
        let custom = restored(&AppSession {
            panel_split: 30,
            ..AppSession::default()
        });
        let reference = crate::ui::theme::REFERENCE_PANES;
        assert_eq!(custom.request_width, Some((reference.width * 0.3).round()));
        assert_eq!(
            custom.request_height,
            Some((reference.height * 0.3).round())
        );
        let both = restored(&AppSession {
            panel_split: 30,
            request_width: Some(700.0),
            ..AppSession::default()
        });
        assert_eq!(
            both.request_width,
            Some(700.0),
            "a saved size wins over the ratio"
        );
    }

    /// A fresh install starts at the mockup geometry.
    #[test]
    fn a_fresh_install_uses_the_new_defaults() {
        let dir = TempDir::new("fresh");
        let state = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(
            state.sidebar_width,
            crate::state::session::default_sidebar_width()
        );
        assert!(
            state.horizontal_layout,
            "side by side in the default 1280 px window"
        );
        assert_eq!(state.window_prefs, crate::app::WindowPrefs::fresh());
        let saved = session_from_state(&state);
        assert_eq!(
            window_prefs(&saved),
            crate::app::WindowPrefs::fresh(),
            "and keeps it on the next launch"
        );
    }

    /// A saved session missing the fields keeps what that user saw.
    #[test]
    fn a_saved_session_without_the_new_fields_keeps_the_old_geometry() {
        let sess: AppSession = serde_json::from_str(r#"{"panel_split": 50}"#).unwrap();
        assert_eq!(sess.sidebar_width, 200.0);
        assert!(!sess.horizontal_layout, "stacked, as before");
        let prefs = window_prefs(&sess);
        assert_eq!(
            prefs.request_width,
            Some((crate::ui::theme::REFERENCE_PANES.width * 0.5).round())
        );
        assert!(!prefs.system_title_bar);
    }

    #[test]
    fn out_of_range_values_are_clamped_on_restore() {
        let dir = TempDir::new("clamp");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let sess = AppSession {
            sidebar_width: 5000.0,
            panel_split: 0,
            ui_scale: f64::NAN,
            font_scale: f32::NAN,
            ..session_from_state(&state)
        };
        restore_settings(&mut state, &sess);
        assert_eq!(state.sidebar_width, 600.0);
        assert_eq!(state.panel_split, 50);
        assert_eq!(state.ui_scale, 1.0);
        assert_eq!(state.font_scale, 1.0);
        let sess = AppSession {
            font_scale: 9.0,
            ..session_from_state(&state)
        };
        restore_settings(&mut state, &sess);
        assert_eq!(state.font_scale, crate::ui::theme::MAX_FONT_SCALE);
        crate::ui::theme::set_font_scale(1.0);
    }

    #[test]
    fn a_session_on_the_old_settings_panel_restores_to_collections() {
        assert_eq!(
            super::parse_sidebar_panel("Settings"),
            SidebarPanel::Collections
        );
        assert_eq!(super::parse_sidebar_panel("Git"), SidebarPanel::Git);
        assert_eq!(super::parse_sidebar_panel("Runner"), SidebarPanel::Runner);
    }
}

#[cfg(test)]
mod autosave_tests {
    use std::time::Instant;

    use super::*;
    use crate::message::SettingsMsg;
    use crate::services::storage;
    use crate::test_support::TempDir;

    fn set_timeout(state: &mut AppState, ms: &str) {
        let _ = crate::app::update::update(
            state,
            Message::Settings(SettingsMsg::DefaultTimeoutChanged(ms.to_owned())),
        );
    }

    fn saved_timeout(state: &AppState) -> Option<u64> {
        storage::load_session(&state.db())
            .unwrap()
            .map(|s| s.default_timeout_ms)
    }

    fn autosave_tick(state: &mut AppState) {
        let task = crate::app::update::update(state, Message::App(AppMsg::AutoSaveSession));
        crate::app::settle(state, task);
    }

    #[test]
    fn a_burst_of_changes_is_saved_once_it_pauses_with_the_last_of_them() {
        let dir = TempDir::new("autosave-debounce");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());

        set_timeout(&mut state, "1500");
        set_timeout(&mut state, "2500");
        // Still mid-burst however slowly the test runs: `elapsed()` of a
        // future instant is zero.
        state.session_changed_at = Instant::now() + std::time::Duration::from_secs(3600);
        autosave_tick(&mut state);
        assert_eq!(saved_timeout(&state), None, "nothing is saved mid-burst");
        assert!(state.session_dirty);

        set_timeout(&mut state, "3500");
        state.session_changed_at = Instant::now().checked_sub(AUTOSAVE_PAUSE).unwrap();
        autosave_tick(&mut state);

        assert_eq!(saved_timeout(&state), Some(3500), "the burst's last state");
        assert!(!state.session_dirty);
    }

    #[test]
    fn closing_the_window_writes_a_pending_save_before_it_returns() {
        let dir = TempDir::new("autosave-quit");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        set_timeout(&mut state, "4321");

        save_before_exit(&mut state);

        // A connection of its own, without waiting on the store thread.
        let conn = storage::open(dir.path()).unwrap();
        let saved = storage::load_session(&conn)
            .unwrap()
            .map(|s| s.default_timeout_ms);
        assert_eq!(saved, Some(4321));
    }
}

#[cfg(test)]
mod autosave_bench {
    use std::time::Instant;

    use super::*;
    use crate::test_support::TempDir;

    /// What an autosave costs the UI thread with one 5 MB tab open, and how
    /// long until it is written.
    #[test]
    #[ignore = "bench: autosave cost with a 5 MB tab"]
    fn bench_autosave_with_a_5_mb_tab() {
        let dir = TempDir::new("autosave-bench");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        state
            .tabs
            .active_tab_mut()
            .reset_body_editor(&"x".repeat(5_000_000));
        state.tabs.new_tab();

        let (mut ui, mut written) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
        for _ in 0..5 {
            state.session_dirty = true;
            let start = Instant::now();
            persist_session(&mut state);
            ui = ui.max(start.elapsed());
            state.store.as_ref().unwrap().flush().unwrap();
            written = written.max(start.elapsed());
        }
        eprintln!("autosave, worst of 5: UI thread {ui:?}, until written {written:?}");

        let start = Instant::now();
        let _ = crate::app::update::update(
            &mut state,
            Message::Request(crate::message::RequestMsg::SwitchTab(0)),
        );
        eprintln!("tab switch, UI thread: {:?}", start.elapsed());
        state.store.as_ref().unwrap().flush().unwrap();

        state.session_dirty = false;
        let start = Instant::now();
        save_before_exit(&mut state);
        eprintln!("close with nothing to save: {:?}", start.elapsed());

        state.session_dirty = true;
        let start = Instant::now();
        save_before_exit(&mut state);
        eprintln!("close with a change to save: {:?}", start.elapsed());
    }
}

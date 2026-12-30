use serde::{Deserialize, Deserializer, Serialize};

use super::tabs::TabSnapshot;

/// Persisted session — survives app restarts.
///
/// Every user setting lives here too (the Settings panel, the layout, zoom),
/// written by `app::session::session_from_state` and read back by
/// `app::session::restore_settings` — keep those two in step when adding a
/// field (the round-trip test in `app::session` fails otherwise).
///
/// Every field is defaulted, and `tabs` skips entries it can't read, so a
/// session written by an older or newer version still restores the settings
/// it does have instead of failing as a whole and resetting all of them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSession {
    #[serde(default, deserialize_with = "lenient_tabs")]
    pub tabs: Vec<TabSnapshot>,
    #[serde(default)]
    pub active_tab: usize,
    #[serde(default)]
    pub active_env_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub expanded_env_ids: std::collections::BTreeSet<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub designs: super::workbench::Designs,
    #[serde(default, skip_serializing_if = "super::workbench::dictionary_empty")]
    pub dictionary: super::workbench::Dictionary,
    #[serde(default, skip_serializing_if = "super::automation::empty")]
    pub scenarios: super::automation::Scenarios,
    /// Includes open folders hidden under a collapsed parent.
    #[serde(default, skip_serializing_if = "std::collections::HashSet::is_empty")]
    pub expanded_tree_ids: std::collections::HashSet<String>,
    #[serde(default)]
    pub sidebar_panel: String,
    /// Sidebar content width in px (issue #53).
    #[serde(default = "legacy_sidebar_width")]
    pub sidebar_width: f32,
    /// Sidebar collapsed to its icon rail.
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(default)]
    pub theme_idx: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub follow_system: bool,
    #[serde(default, skip_serializing_if = "is_zero_index")]
    pub last_dark_theme: usize,
    #[serde(
        default,
        skip_serializing_if = "crate::ui::theme::Density::is_standard"
    )]
    pub density: crate::ui::theme::Density,
    #[serde(default, skip_serializing_if = "crate::ui::i18n::Language::is_english")]
    pub language: crate::ui::i18n::Language,
    /// Request/response arrangement: false = stacked, true = side by side
    /// (Settings → Layout). Not persisted before issue #68.
    #[serde(default)]
    pub horizontal_layout: bool,
    /// Request panel share of the request/response split (1–99).
    #[serde(default = "default_panel_split")]
    pub panel_split: u16,
    /// Native decorations instead of the custom title row.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub system_title_bar: bool,
    /// Missing dimensions now use available space. Older sessions stored a ratio instead.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub adaptive_panes: bool,
    /// Request pane width side by side, in px; absent means the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_width: Option<f32>,
    /// Request pane height when stacked, in px; absent means the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_height: Option<f32>,
    /// Main window width in logical px; absent means the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_width: Option<f32>,
    /// Main window height in logical px; absent means the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_height: Option<f32>,
    /// UI zoom (Ctrl +/-/0).
    #[serde(default = "default_ui_scale")]
    pub ui_scale: f64,
    /// Text-size multiplier for interface and editor text (1.0 = default).
    #[serde(
        default = "default_font_scale",
        deserialize_with = "lenient_font_scale",
        skip_serializing_if = "is_default_font_scale"
    )]
    pub font_scale: f32,
    /// Interface font family.
    #[serde(default, skip_serializing_if = "crate::ui::theme::UiFont::is_default")]
    pub ui_font: crate::ui::theme::UiFont,
    #[serde(default = "default_timeout_ms")]
    pub default_timeout_ms: u64,
    #[serde(
        default = "default_preview_limit_mb",
        skip_serializing_if = "is_default_preview_limit_mb"
    )]
    pub preview_limit_mb: u8,
    #[serde(default)]
    pub global_pre_request_script: String,
    #[serde(default)]
    pub global_test_script: String,
    /// One `key=value` per line; `secret:` marks a value for masking.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub global_variables_text: String,
    /// Git identity from Settings. `None` in sessions that predate it — boot
    /// then falls back to the repository's git config. Stored here as well
    /// because the git config only reports it when *both* parts are set, and
    /// only for whichever repository was active when it was typed.
    #[serde(default)]
    pub git_user_name: Option<String>,
    #[serde(default)]
    pub git_user_email: Option<String>,
    /// Accept invalid/self-signed TLS certificates (issue #40).
    #[serde(default)]
    pub tls_accept_invalid_certs: bool,
    /// Offer only HTTP/1.1, avoiding servers that break on an h2 ALPN offer.
    #[serde(default)]
    pub tls_http1_only: bool,
    /// Pin the handshake to TLS 1.2.
    #[serde(default)]
    pub tls_force_tls12: bool,
    /// Pin the handshake to TLS 1.3.
    #[serde(default)]
    pub tls_force_tls13: bool,
    /// Local certificate references are separate from collections and exports.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub client_certificates: Vec<rustman_http::ClientCertificate>,
    /// Check GitHub releases on launch (issue #57). Off by default: old
    /// sessions that predate the setting get the new quiet behavior too.
    #[serde(default)]
    pub auto_check_updates: bool,
    /// The local MCP endpoint is offered to AI clients.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub mcp_enabled: bool,
    /// "read_only", "read_write" or "full_access".
    #[serde(
        default = "default_mcp_permission",
        skip_serializing_if = "is_default_mcp_permission"
    )]
    pub mcp_permission_mode: String,
    /// Serve Streamable HTTP from the GUI in addition to the local socket.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mcp_http_enabled: bool,
    #[serde(
        default = "default_mcp_port",
        skip_serializing_if = "is_default_mcp_port"
    )]
    pub mcp_http_port: u16,
    /// Let MCP requests reach loopback, RFC 1918 and IPv6 unique-local
    /// addresses. On by default: a local API client must reach localhost.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub mcp_allow_private: bool,
    /// Let MCP requests reach public addresses.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub mcp_allow_public: bool,
    /// Host names or IPs MCP may never contact, one per entry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_denied_hosts: Vec<String>,
    /// Local OAuth configuration. Credentials are managed separately by the service.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub oauth_profiles: Vec<rustman_service::OAuthProfile>,
    /// Serialized persistent cookies from the shared HTTP jar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_cookies_json: Option<String>,
}

#[derive(Default)]
pub struct ClientCertificateDraft {
    pub origin: String,
    pub certificate: String,
    pub private_key: String,
    pub root_ca: String,
    pub editing: bool,
    pub error: Option<&'static str>,
}

impl Default for AppSession {
    /// The serde defaults, so a fresh session agrees with a saved one that
    /// omits every field (MCP on, read-write permission, port 7799).
    fn default() -> Self {
        serde_json::from_str("{}").expect("an empty session object is a valid session")
    }
}

fn default_preview_limit_mb() -> u8 {
    10
}

fn is_default_preview_limit_mb(value: &u8) -> bool {
    *value == 10
}

fn default_timeout_ms() -> u64 {
    30_000
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

fn default_mcp_permission() -> String {
    "read_write".to_owned()
}

fn is_default_mcp_permission(value: &str) -> bool {
    value == "read_write"
}

fn default_mcp_port() -> u16 {
    7799
}

fn is_default_mcp_port(value: &u16) -> bool {
    *value == 7799
}

/// Sidebar width on a fresh install.
pub(crate) fn default_sidebar_width() -> f32 {
    232.0
}

/// Sidebar width a saved session without the field was shown at.
fn legacy_sidebar_width() -> f32 {
    200.0
}

pub(crate) fn default_panel_split() -> u16 {
    50
}

fn is_zero_index(value: &usize) -> bool {
    *value == 0
}

pub(crate) fn default_ui_scale() -> f64 {
    1.0
}

pub(crate) fn default_font_scale() -> f32 {
    1.0
}

fn is_default_font_scale(value: &f32) -> bool {
    (*value - 1.0).abs() < f32::EPSILON
}

fn lenient_font_scale<'de, D>(deserializer: D) -> Result<f32, D::Error>
where
    D: Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_f64()
        .filter(|value| value.is_finite())
        .map_or(1.0, |value| value as f32))
}

/// Read the saved tabs one by one, dropping any that no longer parse (say,
/// a body type or auth kind a later version removed). A strict `Vec` would
/// fail the whole session on one bad tab, and with it every setting.
fn lenient_tabs<'de, D>(deserializer: D) -> Result<Vec<TabSnapshot>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Vec::<serde_json::Value>::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .filter_map(|tab| serde_json::from_value(tab).ok())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_unreadable_tab_does_not_reset_the_settings() {
        let json = r#"{
            "tabs": [{"id": "broken", "method": "NOT_A_METHOD"}],
            "active_tab": 0,
            "active_env_id": null,
            "sidebar_panel": "History",
            "theme_idx": 3,
            "horizontal_layout": true,
            "default_timeout_ms": 1234
        }"#;
        let session: AppSession = serde_json::from_str(json).expect("session still loads");
        assert!(session.tabs.is_empty(), "the bad tab is dropped");
        assert_eq!(session.theme_idx, 3);
        assert!(session.horizontal_layout);
        assert_eq!(session.default_timeout_ms, 1234);
        assert_eq!(session.sidebar_panel, "History");
    }

    #[test]
    fn language_is_backward_and_forward_compatible() {
        use crate::ui::i18n::Language;
        let missing: AppSession = serde_json::from_str("{}").unwrap();
        assert_eq!(missing.language, Language::English);
        assert!(
            serde_json::to_value(&missing)
                .unwrap()
                .get("language")
                .is_none()
        );
        for value in [
            serde_json::json!("future-language"),
            serde_json::json!(null),
            serde_json::json!(42),
        ] {
            let session: AppSession =
                serde_json::from_value(serde_json::json!({"language": value})).unwrap();
            assert_eq!(session.language, Language::English);
        }
        let session: AppSession = serde_json::from_str(r#"{"language":"zh-CN"}"#).unwrap();
        assert_eq!(session.language, Language::SimplifiedChinese);
        assert_eq!(serde_json::to_value(&session).unwrap()["language"], "zh-CN");
        assert_eq!(
            serde_json::to_string(&Language::English).unwrap(),
            r#""en""#
        );
    }

    #[test]
    fn font_settings_are_backward_and_forward_compatible() {
        let missing: AppSession = serde_json::from_str("{}").unwrap();
        assert_eq!(missing.font_scale, 1.0);
        assert_eq!(missing.ui_font, crate::ui::theme::UiFont::Inter);
        let json = serde_json::to_value(&missing).unwrap();
        assert!(json.get("font_scale").is_none());
        assert!(json.get("ui_font").is_none());

        let saved: AppSession =
            serde_json::from_str(r#"{"font_scale":1.25,"ui_font":"serif"}"#).unwrap();
        assert!((saved.font_scale - 1.25).abs() < 1e-6);
        assert_eq!(saved.ui_font, crate::ui::theme::UiFont::Serif);
        let written = serde_json::to_value(&saved).unwrap();
        assert_eq!(written["font_scale"], 1.25);
        assert_eq!(written["ui_font"], "serif");

        let odd: AppSession =
            serde_json::from_str(r#"{"font_scale":"huge","ui_font":"future"}"#).unwrap();
        assert_eq!(odd.font_scale, 1.0);
        assert_eq!(odd.ui_font, crate::ui::theme::UiFont::Inter);
    }

    #[test]
    fn sessions_from_before_the_layout_settings_get_defaults() {
        let session: AppSession = serde_json::from_str(r#"{"tabs": []}"#).unwrap();
        assert!(!session.horizontal_layout);
        assert_eq!(session.panel_split, 50);
        assert_eq!(session.ui_scale, 1.0);
        assert_eq!(session.font_scale, 1.0);
        assert_eq!(session.ui_font, crate::ui::theme::UiFont::Inter);
        assert_eq!(session.sidebar_width, 200.0);
        assert_eq!(session.default_timeout_ms, 30_000);
        assert_eq!(session.git_user_name, None);
        assert_eq!(session.window_width, None);
        assert_eq!(session.window_height, None);
    }

    #[test]
    fn window_size_fields_are_omitted_when_unset_and_round_trip_when_set() {
        let default_json = serde_json::to_value(AppSession::default()).unwrap();
        assert!(default_json.get("window_width").is_none());
        assert!(default_json.get("window_height").is_none());

        let sized = AppSession {
            window_width: Some(1440.0),
            window_height: Some(900.0),
            ..AppSession::default()
        };
        let raw = serde_json::to_string(&sized).unwrap();
        let back: AppSession = serde_json::from_str(&raw).unwrap();
        assert_eq!(back.window_width, Some(1440.0));
        assert_eq!(back.window_height, Some(900.0));
    }
}

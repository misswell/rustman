//! The language selected for the interface.

use serde::{Deserialize, Deserializer, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum Language {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "zh-CN")]
    SimplifiedChinese,
}

impl Language {
    pub fn is_english(&self) -> bool {
        *self == Self::English
    }
}

impl<'de> Deserialize<'de> for Language {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Ok(if value.as_str() == Some("zh-CN") {
            Self::SimplifiedChinese
        } else {
            Self::English
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Language;
    use crate::ui::theme::Tokens;

    #[test]
    fn language_is_selected_per_theme_without_global_state() {
        let english = Tokens::for_language(0, Language::English);
        let chinese = Tokens::for_language(0, Language::SimplifiedChinese);
        assert_eq!(english.tr("Settings", "设置"), "Settings");
        assert_eq!(chinese.tr("Settings", "设置"), "设置");
        assert_eq!(english.tr("Settings", "设置"), "Settings");
    }
}

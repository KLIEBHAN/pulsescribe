//! Resolved interface language of the desktop app and preference normalization helpers.

use serde_json::Value;

use crate::PreferencesStore;

/// Resolved desktop interface language (`en` or `de`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UiLanguage {
    #[default]
    En,
    De,
}

impl UiLanguage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::De => "de",
        }
    }
}

/// Normalize a persisted or user-selected UI language preference (`"system"`, `"en"`, or `"de"`).
pub fn normalize_ui_language_pref(raw: &str) -> &'static str {
    let lower = raw.trim().to_ascii_lowercase();
    if lower == "de"
        || lower.starts_with("de-")
        || lower.starts_with("de_")
        || lower == "german"
        || lower == "deutsch"
    {
        "de"
    } else if lower == "en"
        || lower.starts_with("en-")
        || lower.starts_with("en_")
        || lower == "english"
    {
        "en"
    } else {
        "system"
    }
}

fn detect_locale_ui_language<'a>(locales: impl IntoIterator<Item = Option<&'a str>>) -> UiLanguage {
    for val in locales.into_iter().flatten() {
        let trimmed = val.trim().to_ascii_lowercase();
        if trimmed.is_empty() || trimmed == "c" || trimmed == "posix" {
            continue;
        }
        if trimmed.starts_with("de") {
            return UiLanguage::De;
        }
        return UiLanguage::En;
    }
    UiLanguage::En
}

fn detect_env_ui_language() -> UiLanguage {
    let values = ["LC_ALL", "LC_MESSAGES", "LANG"].map(|key| std::env::var(key).ok());
    detect_locale_ui_language(values.iter().map(Option::as_deref))
}

/// Resolve `"system" | "en" | "de"` into a concrete [`UiLanguage`], honoring an optional
/// WebView-detected system language hint (`"de"` or `"en"`) when set to `"system"`.
pub fn resolve_ui_language(pref: &str, resolved_hint: Option<&str>) -> UiLanguage {
    match normalize_ui_language_pref(pref) {
        "de" => UiLanguage::De,
        "en" => UiLanguage::En,
        _ => match resolved_hint.map(normalize_ui_language_pref) {
            Some("de") => UiLanguage::De,
            Some("en") => UiLanguage::En,
            _ => detect_env_ui_language(),
        },
    }
}

/// Read persisted `"ui_language"` (plus cached `"ui_language_resolved"` for `"system"`) from
/// `~/.pulsescribe/preferences.json`.
pub fn load_ui_language_pref(store: &PreferencesStore) -> (&'static str, UiLanguage) {
    let prefs = store.load_preferences();
    let pref = prefs
        .get("ui_language")
        .and_then(Value::as_str)
        .map(normalize_ui_language_pref)
        .unwrap_or("system");
    let hint = prefs.get("ui_language_resolved").and_then(Value::as_str);
    (pref, resolve_ui_language(pref, hint))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn unique_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "pulsescribe-core-ui-lang-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn normalize_ui_language_pref_handles_locales_names_and_fallbacks() {
        assert_eq!(normalize_ui_language_pref("de"), "de");
        assert_eq!(normalize_ui_language_pref("de-DE"), "de");
        assert_eq!(normalize_ui_language_pref("de_AT"), "de");
        assert_eq!(normalize_ui_language_pref("German"), "de");
        assert_eq!(normalize_ui_language_pref("  Deutsch "), "de");

        assert_eq!(normalize_ui_language_pref("en"), "en");
        assert_eq!(normalize_ui_language_pref("en-US"), "en");
        assert_eq!(normalize_ui_language_pref("en_GB"), "en");
        assert_eq!(normalize_ui_language_pref("English"), "en");

        assert_eq!(normalize_ui_language_pref("system"), "system");
        assert_eq!(normalize_ui_language_pref("fr"), "system");
        assert_eq!(normalize_ui_language_pref(""), "system");
    }

    #[test]
    fn resolve_ui_language_respects_explicit_pref_and_system_hint() {
        assert_eq!(resolve_ui_language("de", Some("en")), UiLanguage::De);
        assert_eq!(resolve_ui_language("en", Some("de")), UiLanguage::En);
        assert_eq!(resolve_ui_language("system", Some("de")), UiLanguage::De);
        assert_eq!(resolve_ui_language("system", Some("de-DE")), UiLanguage::De);
        assert_eq!(resolve_ui_language("system", Some("en")), UiLanguage::En);
        assert_eq!(resolve_ui_language("system", Some("en-US")), UiLanguage::En);
    }

    #[test]
    fn detect_locale_ui_language_skips_c_posix_and_empty_values() {
        assert_eq!(
            detect_locale_ui_language([Some("C"), Some("POSIX"), Some("de_DE.UTF-8")]),
            UiLanguage::De
        );
        assert_eq!(
            detect_locale_ui_language([Some(""), Some("en_US.UTF-8"), Some("de_DE.UTF-8")]),
            UiLanguage::En
        );
        assert_eq!(
            detect_locale_ui_language([None, Some("C"), Some("POSIX")]),
            UiLanguage::En
        );
    }

    #[test]
    fn load_ui_language_pref_reads_persisted_preference_and_cached_hint() {
        let dir = unique_dir("load");
        let store = PreferencesStore::new(&dir);

        // Missing file defaults to "system".
        let (pref, _) = load_ui_language_pref(&store);
        assert_eq!(pref, "system");

        // System preference with cached German hint resolves to German.
        store
            .mutate_preferences(|prefs| {
                prefs.insert(
                    "ui_language".to_string(),
                    Value::String("system".to_string()),
                );
                prefs.insert(
                    "ui_language_resolved".to_string(),
                    Value::String("de-DE".to_string()),
                );
            })
            .unwrap();
        assert_eq!(load_ui_language_pref(&store), ("system", UiLanguage::De));

        // Explicit preference overrides cached hint.
        store
            .mutate_preferences(|prefs| {
                prefs.insert(
                    "ui_language".to_string(),
                    Value::String("en-US".to_string()),
                );
            })
            .unwrap();
        assert_eq!(load_ui_language_pref(&store), ("en", UiLanguage::En));

        // Explicit German preference resolves to German regardless of hint.
        store
            .mutate_preferences(|prefs| {
                prefs.insert(
                    "ui_language".to_string(),
                    Value::String("Deutsch".to_string()),
                );
                prefs.insert(
                    "ui_language_resolved".to_string(),
                    Value::String("en".to_string()),
                );
            })
            .unwrap();
        assert_eq!(load_ui_language_pref(&store), ("de", UiLanguage::De));

        let _ = fs::remove_dir_all(&dir);
    }
}

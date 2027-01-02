use std::collections::BTreeMap;

use pulsescribe_core::env::keys as env_keys;
use pulsescribe_core::{
    AppState, DaemonErrorCode, DaemonStatusError, HotkeyKind, HotkeyValidationLevel,
    PreferencesStore, UiLanguage,
};
use pulsescribe_daemon::DaemonConfig;
use pulsescribe_platform::PlatformKind;

use super::*;

#[test]
fn settings_payload_masks_api_keys_and_ignores_unset_templates() {
    let dir = tempfile::tempdir().unwrap();
    let store = PreferencesStore::new(dir.path());
    store
        .update_env_settings(&[
            (
                env_keys::DEEPGRAM_API_KEY.to_owned(),
                Some("dg_live_secret_12345678".to_owned()),
            ),
            (
                env_keys::OPENAI_API_KEY.to_owned(),
                Some("${UNSET_VAR_PLACEHOLDER}".to_owned()),
            ),
            (
                env_keys::PULSESCRIBE_MODE.to_owned(),
                Some("local".to_owned()),
            ),
        ])
        .unwrap();

    let cfg = DaemonConfig::from_env_map(&BTreeMap::from([
        (env_keys::PULSESCRIBE_MODE.to_owned(), "local".to_owned()),
        (
            env_keys::DEEPGRAM_API_KEY.to_owned(),
            "dg_live_secret_12345678".to_owned(),
        ),
    ]));
    let payload = build_settings_payload(&store, &cfg);
    assert_eq!(payload.mode, "local");
    assert_eq!(
        payload.api_keys_configured.get(env_keys::DEEPGRAM_API_KEY),
        Some(&true)
    );
    assert_eq!(
        payload.api_keys_configured.get(env_keys::OPENAI_API_KEY),
        Some(&false)
    );
    assert_eq!(
        payload
            .api_keys_masked
            .get(env_keys::DEEPGRAM_API_KEY)
            .map(String::as_str),
        Some("dg_…5678")
    );
    assert!(!payload
        .api_keys_masked
        .values()
        .any(|v| v.contains("secret")));

    let mut bad_patch = SaveSettingsInput::default();
    bad_patch
        .api_keys
        .insert("PATH".to_owned(), Some("/evil".to_owned()));
    assert!(build_env_updates(&bad_patch).is_err());
}

#[test]
fn diagnostics_redaction_strips_url_credentials_and_log_tokens() {
    assert_eq!(
        redact_url_for_diagnostics("https://user:pass@proxy.example.com/v1?api_key=secret#frag"),
        "https://REDACTED@proxy.example.com/v1?[REDACTED]"
    );
    assert_eq!(redact_url_for_diagnostics(""), "");
    assert_eq!(
        redact_log_text(
            "INFO ok\nWARN Authorization: Bearer sk-123456\nDEBUG key=AIzaSyTestGeminiKey123\nDEBUG X-Goog-Api-Key: secret-val\nINFO done"
        ),
        "INFO ok\n[REDACTED_LOG_LINE]\n[REDACTED_LOG_LINE]\n[REDACTED_LOG_LINE]\nINFO done"
    );
}

#[test]
fn hotkey_validation_detects_windows_conflicts_and_uses_macos_probe() {
    let conflict = validate_hotkey_for_platform(
        PlatformKind::Windows,
        HotkeyKind::Toggle,
        "ctrl+win+r",
        "ctrl+alt+r",
        "ctrl+win",
        false,
        true,
        |_| true,
    );
    assert_eq!(conflict.level, HotkeyValidationLevel::Error);

    let ok = validate_hotkey_for_platform(
        PlatformKind::Windows,
        HotkeyKind::Toggle,
        "ctrl+shift+space",
        "ctrl+alt+r",
        "ctrl+win",
        false,
        true,
        |_| true,
    );
    assert_eq!(ok.level, HotkeyValidationLevel::Ok);
    assert_eq!(ok.normalized, "ctrl+shift+space");

    let mac_reserved = validate_hotkey_for_platform(
        PlatformKind::MacOs,
        HotkeyKind::Toggle,
        "cmd+space",
        "f19",
        "fn",
        false,
        false,
        |_| false,
    );
    assert_eq!(mac_reserved.level, HotkeyValidationLevel::Error);

    // Multi-slot peer validation catches conflicts against primary or secondary shortcuts.
    let peers = vec!["f19".to_owned(), "fn".to_owned(), "f18".to_owned()];
    let sec_dup = validate_hotkey_for_platform_with_peers(
        PlatformKind::MacOs,
        HotkeyKind::Toggle,
        "f19",
        "",
        "",
        true,
        Some(&peers),
        true,
        |_| true,
    );
    assert_eq!(sec_dup.level, HotkeyValidationLevel::Error);

    let sec_ok = validate_hotkey_for_platform_with_peers(
        PlatformKind::MacOs,
        HotkeyKind::Toggle,
        "f17",
        "",
        "",
        true,
        Some(&peers),
        true,
        |_| true,
    );
    assert_eq!(sec_ok.level, HotkeyValidationLevel::Ok);

    let win_sec_overlap = validate_hotkey_for_platform_with_peers(
        PlatformKind::Windows,
        HotkeyKind::Hold,
        "ctrl+win+a",
        "",
        "",
        true,
        Some(&["ctrl+win".to_owned()]),
        true,
        |_| true,
    );
    assert_eq!(win_sec_overlap.level, HotkeyValidationLevel::Error);
}

#[test]
fn release_url_validation_allows_only_official_github_repo_https_urls() {
    assert!(
        validate_release_url("https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.0.0").is_ok()
    );
    assert!(validate_release_url("https://github.com/kliebhan/pulsescribe/releases").is_ok());
    assert!(validate_release_url("http://github.com/KLIEBHAN/pulsescribe/releases").is_err());
    assert!(validate_release_url("https://github.com/KLIEBHAN/pulsescribe-evil/releases").is_err());
    assert!(validate_release_url("https://evil.example/KLIEBHAN/pulsescribe").is_err());
    assert!(validate_release_url("https://user@github.com/KLIEBHAN/pulsescribe/releases").is_err());
    assert!(validate_release_url("file:///Applications/Calculator.app").is_err());
}

#[test]
fn resolve_openai_compatible_api_key_honors_override_clear_and_saved_env() {
    let cfg = DaemonConfig::default()
        .with_provider_env(env_keys::OPENAI_COMPATIBLE_API_KEY, "saved-secret")
        .with_provider_env(env_keys::PULSESCRIBE_REFINE_API_KEY, "refine-secret");
    assert_eq!(
        resolve_openai_compatible_api_key(&cfg, env_keys::PULSESCRIBE_REFINE_API_KEY, None, false)
            .as_deref(),
        Some("refine-secret")
    );
    let resolve_openai_compatible_api_key = |cfg: &DaemonConfig, key, clear| {
        resolve_openai_compatible_api_key(cfg, env_keys::OPENAI_COMPATIBLE_API_KEY, key, clear)
    };

    assert_eq!(
        resolve_openai_compatible_api_key(&cfg, None, false).as_deref(),
        Some("saved-secret")
    );
    assert_eq!(
        resolve_openai_compatible_api_key(&cfg, Some("  draft-key "), false).as_deref(),
        Some("draft-key")
    );
    assert_eq!(
        resolve_openai_compatible_api_key(&cfg, Some("  draft-key "), true).as_deref(),
        Some("draft-key")
    );
    assert_eq!(resolve_openai_compatible_api_key(&cfg, None, true), None);
    assert_eq!(
        resolve_openai_compatible_api_key(&cfg, Some("   "), false).as_deref(),
        Some("saved-secret")
    );
}

#[test]
fn build_env_updates_validates_and_normalizes_local_preview_mode() {
    let ok_patch = SaveSettingsInput {
        local_preview: Some("streaming".to_owned()),
        ..SaveSettingsInput::default()
    };
    let updates = build_env_updates(&ok_patch).unwrap();
    assert_eq!(
        updates,
        vec![(
            env_keys::PULSESCRIBE_LOCAL_PREVIEW.to_owned(),
            Some("streaming".to_owned())
        )]
    );

    let active_patch = SaveSettingsInput {
        local_preview: Some("on".to_owned()),
        ..SaveSettingsInput::default()
    };
    assert_eq!(
        build_env_updates(&active_patch).unwrap(),
        vec![(
            env_keys::PULSESCRIBE_LOCAL_PREVIEW.to_owned(),
            Some("true".to_owned())
        )]
    );

    let bad_patch = SaveSettingsInput {
        local_preview: Some("invalid-mode".to_owned()),
        ..SaveSettingsInput::default()
    };
    assert!(build_env_updates(&bad_patch).is_err());

    let audio_clip_patch = SaveSettingsInput {
        recording_mode: Some("audio_clipboard".to_owned()),
        audio_auto_paste: Some(true),
        audio_refine: Some(true),
        refine_base_url: Some(" http://localhost:8317/v1 ".to_owned()),
        refine_reasoning_effort: Some("low".to_owned()),
        secondary_toggle_hotkey: Some(" F18 ".to_owned()),
        secondary_hold_hotkey: Some("".to_owned()),
        ..SaveSettingsInput::default()
    };
    assert_eq!(
        build_env_updates(&audio_clip_patch).unwrap(),
        vec![
            (
                env_keys::PULSESCRIBE_RECORDING_MODE.to_owned(),
                Some("audio_clipboard".to_owned())
            ),
            (
                env_keys::PULSESCRIBE_REFINE_BASE_URL.to_owned(),
                Some("http://localhost:8317/v1".to_owned())
            ),
            (
                env_keys::PULSESCRIBE_REFINE_REASONING_EFFORT.to_owned(),
                Some("low".to_owned())
            ),
            (
                env_keys::PULSESCRIBE_AUDIO_REFINE.to_owned(),
                Some("true".to_owned())
            ),
            (
                env_keys::PULSESCRIBE_AUDIO_AUTO_PASTE.to_owned(),
                Some("true".to_owned())
            ),
            (
                env_keys::PULSESCRIBE_SECONDARY_TOGGLE_HOTKEY.to_owned(),
                Some("f18".to_owned())
            ),
            (env_keys::PULSESCRIBE_SECONDARY_HOLD_HOTKEY.to_owned(), None),
        ]
    );

    let bad_recording_mode = SaveSettingsInput {
        recording_mode: Some("bogus".to_owned()),
        ..SaveSettingsInput::default()
    };
    assert!(build_env_updates(&bad_recording_mode).is_err());
}

#[test]
fn clearing_both_primary_hotkeys_persists_empty_instead_of_restoring_platform_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let store = PreferencesStore::new(dir.path());

    // Fresh empty `.env` gets platform defaults.
    let fresh_env = store.read_env_file();
    let fresh_mac = DaemonConfig::from_env_map_for_platform(&fresh_env, PlatformKind::MacOs);
    assert_eq!(fresh_mac.hotkeys.hold.as_deref(), Some("fn"));

    // Clearing both primary hotkeys writes explicit empty values and clears legacy keys.
    let clear_patch = SaveSettingsInput {
        toggle_hotkey: Some(String::new()),
        hold_hotkey: Some("  ".to_owned()),
        ..SaveSettingsInput::default()
    };
    let updates = build_env_updates(&clear_patch).unwrap();
    store.update_env_settings(&updates).unwrap();

    let saved_env = store.read_env_file();
    assert_eq!(
        saved_env
            .get(env_keys::PULSESCRIBE_TOGGLE_HOTKEY)
            .map(String::as_str),
        Some("")
    );
    assert_eq!(
        saved_env
            .get(env_keys::PULSESCRIBE_HOLD_HOTKEY)
            .map(String::as_str),
        Some("")
    );

    for platform in [PlatformKind::MacOs, PlatformKind::Windows] {
        let cfg = DaemonConfig::from_env_map_for_platform(&saved_env, platform);
        assert_eq!(cfg.hotkeys.toggle, None, "platform={platform:?}");
        assert_eq!(cfg.hotkeys.hold, None, "platform={platform:?}");
        let payload = build_settings_payload(&store, &cfg);
        assert_eq!(payload.toggle_hotkey, "");
        assert_eq!(payload.hold_hotkey, "");
    }
}

#[test]
fn settings_payload_does_not_leak_cloud_model_into_local_or_openai_compatible() {
    let dir = tempfile::tempdir().unwrap();
    let store = PreferencesStore::new(dir.path());
    store
        .update_env_settings(&[
            (
                env_keys::PULSESCRIBE_MODE.to_owned(),
                Some("local".to_owned()),
            ),
            (
                env_keys::PULSESCRIBE_MODEL.to_owned(),
                Some("nova-3".to_owned()),
            ),
        ])
        .unwrap();

    let cfg = DaemonConfig::from_env_map(&store.read_env_file());
    assert_eq!(cfg.model, None);
    let payload = build_settings_payload(&store, &cfg);
    assert_eq!(payload.mode, "local");
    assert_eq!(payload.model, "nova-3");
    assert_eq!(
        payload.local_model,
        pulsescribe_local_asr::DEFAULT_LOCAL_MODEL_ID
    );
}

#[test]
fn format_file_transcription_error_prefers_detail_and_localizes_fallbacks() {
    let with_detail = DaemonStatusError::new(
        DaemonErrorCode::Connection,
        Some("openai API returned HTTP 413".to_owned()),
    );
    assert_eq!(
        format_file_transcription_error(&with_detail, UiLanguage::De),
        "openai API returned HTTP 413"
    );

    let pro_license = DaemonStatusError::new(
        DaemonErrorCode::Unknown,
        Some(pulsescribe_core::daemon_status_feedback::PRO_LICENSE_INVALID.to_owned()),
    );
    assert_eq!(
        format_file_transcription_error(&pro_license, UiLanguage::De),
        "PulseScribe-Pro-Lizenz ungültig oder Abo beendet"
    );
    assert_eq!(
        format_file_transcription_error(&pro_license, UiLanguage::En),
        "PulseScribe Pro license key invalid or subscription ended"
    );
}

#[test]
fn localized_app_status_uses_rust_german_and_english_copy() {
    let (en_label, en_hint) = localized_app_status(
        AppState::Loading,
        Some("Warming up local model"),
        None,
        UiLanguage::En,
    );
    assert_eq!(en_label, "Warming up local model");
    assert!(en_hint.contains("warming up"));

    let (de_label, de_hint) = localized_app_status(
        AppState::Loading,
        Some("Warming up local model"),
        None,
        UiLanguage::De,
    );
    assert_eq!(de_label, "Lokales Modell wird vorbereitet");
    assert_eq!(
        de_hint,
        "Lokales Diktat wird nach Modell- oder Einstellungswechsel vorbereitet."
    );

    let (err_label, err_hint) = localized_app_status(
        AppState::Error,
        Some("DEEPGRAM_API_KEY not configured"),
        None,
        UiLanguage::De,
    );
    assert_eq!(err_label, "API-Schlüssel fehlt");
    assert_eq!(
        err_hint,
        "API-Schlüssel in den Einstellungen hinterlegen und erneut versuchen."
    );
}

#[test]
fn settings_payload_resolves_local_model_aliases_and_keeps_custom_paths() {
    let dir = tempfile::tempdir().unwrap();
    let store = PreferencesStore::new(dir.path());
    for (saved, shown) in [
        ("turbo-de", "large-v3-turbo-german"),
        ("Large-V3", "large-v3"),
        ("/models/custom.bin", "/models/custom.bin"),
    ] {
        store
            .update_env_settings(&[
                (
                    env_keys::PULSESCRIBE_MODE.to_owned(),
                    Some("local".to_owned()),
                ),
                (
                    env_keys::PULSESCRIBE_LOCAL_MODEL.to_owned(),
                    Some(saved.to_owned()),
                ),
            ])
            .unwrap();
        let cfg = DaemonConfig::from_env_map(&store.read_env_file());
        assert_eq!(build_settings_payload(&store, &cfg).local_model, shown);
    }
}

#[test]
fn cancelled_model_downloads_carry_no_error_message() {
    use pulsescribe_local_asr::LocalAsrError;

    assert_eq!(download_error(&LocalAsrError::Cancelled), "");
    let failed = LocalAsrError::Io(std::io::Error::other("disk full"));
    assert!(download_error(&failed).contains("disk full"));
}

#[test]
fn unknown_app_mapping_contexts_are_rejected_before_saving() {
    let check = |text: &str| {
        content::check_app_mappings(&BTreeMap::from([(
            "app_mappings".to_owned(),
            text.to_owned(),
        )]))
    };
    assert_eq!(check("# note\nMail = email # work\nSlack =\n"), Ok(()));
    assert_eq!(content::check_app_mappings(&BTreeMap::new()), Ok(()));
    // `localizeFileError` in `ui/i18n.js` mirrors this text.
    assert_eq!(
        check("Slack = chat\nMail = emial\n"),
        Err("Unknown context \"emial\" for Mail. Use default, email, chat, or code.".to_owned())
    );
}

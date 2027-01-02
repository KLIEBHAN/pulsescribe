//! Saving must not silently replace `prompts.toml`, `vocabulary.json`, or `preferences.json` when
//! PulseScribe could not read all of the user's entries.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use pulsescribe_core::prompts::PromptOverrides;
use pulsescribe_core::{PreferencesStore, PromptsStore, VocabularyStore};

const DAMAGED_PROMPTS: [&[u8]; 7] = [
    b"[prompts.email]\nprompt = \"Mine\n",
    b"[prompts.email]\nprompt = \"M\xfcller\"\n",
    b"prompts = \"Mine\"\n",
    b"[prompts]\nemail = \"Mine\"\n",
    b"voice_commands = \"Mine\"\n",
    b"[app_contexts]\nMy.App = \"code\"\n",
    b"[app_contexts]\nMail = \"emial\"\n",
];

const DAMAGED_VOCABULARIES: [&[u8]; 5] = [
    b"{\"keywords\": [\"Kliebhan\" \"Deepgram\"]}",
    b"{\"keywords\": [\"M\xfcller\"]}",
    b"[\"Kliebhan\"]",
    b"{\"keywords\": \"Kliebhan\"}",
    b"{\"keywords\": [{\"word\": \"Kliebhan\"}]}",
];

fn backups(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains(".backup-"))
        .collect()
}

fn assert_single_backup(dir: &Path, content: &[u8]) {
    let found = backups(dir);
    let case = String::from_utf8_lossy(content);
    assert_eq!(found.len(), 1, "{case}");
    assert_eq!(fs::read(&found[0]).unwrap(), content, "{case}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&found[0]).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{case}");
    }
}

fn chat_override() -> PromptOverrides {
    PromptOverrides {
        prompts: BTreeMap::from([("chat".to_string(), "Short".to_string())]),
        ..PromptOverrides::default()
    }
}

#[test]
fn damaged_prompts_are_backed_up_before_saving_and_resetting() {
    for content in DAMAGED_PROMPTS {
        let dir = tempfile::tempdir().unwrap();
        let store = PromptsStore::new(dir.path());

        fs::write(dir.path().join("prompts.toml"), content).unwrap();
        store.save_overrides(&chat_override()).unwrap();
        assert_single_backup(dir.path(), content);
        assert_eq!(store.load().prompt_for_context("chat"), "Short");

        // The repaired file needs no further backup.
        store.save_overrides(&PromptOverrides::default()).unwrap();
        assert_eq!(backups(dir.path()).len(), 1);
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prompts.toml");
    fs::write(&path, DAMAGED_PROMPTS[0]).unwrap();
    PromptsStore::new(dir.path()).reset_to_defaults().unwrap();
    assert!(!path.exists());
    assert_single_backup(dir.path(), DAMAGED_PROMPTS[0]);
}

#[test]
fn damaged_vocabulary_is_backed_up_before_saving() {
    for content in DAMAGED_VOCABULARIES {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("vocabulary.json"), content).unwrap();
        let store = VocabularyStore::new(dir.path());

        store.save_state(&["New"]).unwrap();
        assert_single_backup(dir.path(), content);
        assert_eq!(store.load_keywords(), ["New"]);

        store.save_state(&["New", "Newer"]).unwrap();
        assert_eq!(backups(dir.path()).len(), 1);
    }
}

#[test]
fn damaged_preferences_are_backed_up_before_saving() {
    let set_theme = |store: &PreferencesStore, theme: &str| {
        store
            .mutate_preferences(|prefs| {
                prefs.insert("ui_theme".to_string(), theme.into());
            })
            .unwrap();
    };
    for content in [&b"{\"ui_theme\": \"dark\",}"[..], b"[]", b"\"M\xfcller\""] {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("preferences.json"), content).unwrap();
        let store = PreferencesStore::new(dir.path());

        set_theme(&store, "light");
        assert_single_backup(dir.path(), content);
        set_theme(&store, "dark");
        assert_eq!(backups(dir.path()).len(), 1);
        assert_eq!(
            store.load_preferences().get("ui_theme"),
            Some(&"dark".into())
        );
    }
}

#[test]
fn healthy_and_missing_files_are_saved_without_a_backup() {
    let dir = tempfile::tempdir().unwrap();
    let prompts = PromptsStore::new(dir.path());
    let vocabulary = VocabularyStore::new(dir.path());

    prompts.reset_to_defaults().unwrap();
    prompts.save_overrides(&chat_override()).unwrap();
    vocabulary.save_state(&["New"]).unwrap();

    fs::write(
        dir.path().join("prompts.toml"),
        "future = 1\n[prompts.email]\nprompt = \"Mine\"\n[app_contexts]\nMail = \"chat\"\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("vocabulary.json"),
        "{\"keywords\": null, \"future\": 1}",
    )
    .unwrap();
    prompts.save_overrides(&chat_override()).unwrap();
    prompts.reset_to_defaults().unwrap();
    vocabulary.save_state(&["New"]).unwrap();

    assert!(backups(dir.path()).is_empty());
}

#[cfg(unix)]
#[test]
fn nothing_is_saved_when_the_backup_fails_or_the_file_is_unreadable() {
    use std::os::unix::fs::PermissionsExt;
    let set_mode =
        |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let prompts_path = dir.path().join("prompts.toml");
    let vocabulary_path = dir.path().join("vocabulary.json");
    let prompts = PromptsStore::new(dir.path());
    let vocabulary = VocabularyStore::new(dir.path());
    fs::write(&prompts_path, DAMAGED_PROMPTS[0]).unwrap();
    fs::write(&vocabulary_path, DAMAGED_VOCABULARIES[0]).unwrap();
    let assert_rejected = |reason: &str| {
        for message in [
            prompts
                .save_overrides(&chat_override())
                .unwrap_err()
                .to_string(),
            prompts.reset_to_defaults().unwrap_err().to_string(),
            vocabulary.save_state(&["New"]).unwrap_err().to_string(),
        ] {
            // `localizeFileError` in `ui/i18n.js` mirrors these texts.
            assert!(
                message.starts_with(&format!("I/O error: {reason}")),
                "{message}"
            );
            assert!(message.contains(", so nothing was changed: "), "{message}");
        }
    };

    set_mode(dir.path(), 0o500);
    if fs::write(dir.path().join("probe"), "").is_ok() {
        return; // Running as root, permissions do not apply.
    }
    assert_rejected("Could not back up");
    set_mode(dir.path(), 0o700);

    set_mode(&prompts_path, 0o000);
    set_mode(&vocabulary_path, 0o000);
    assert_rejected("Could not read");
    set_mode(&prompts_path, 0o600);
    set_mode(&vocabulary_path, 0o600);

    assert_eq!(fs::read(&prompts_path).unwrap(), DAMAGED_PROMPTS[0]);
    assert_eq!(fs::read(&vocabulary_path).unwrap(), DAMAGED_VOCABULARIES[0]);
    assert!(backups(dir.path()).is_empty());
}

//! Persistent `~/.pulsescribe/preferences.json` and `~/.pulsescribe/.env` store.
//!
//! Keeps all state scoped to an instance (no global mutable caches) and preserves
//! unknown JSON keys across upgrades.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::{Map, Value};
use thiserror::Error;

use crate::atomic_io::write_text_atomic_restricted;
use crate::env::{
    apply_env_updates_to_lines, parse_bool, parse_env_str, read_env_file_values, render_env_lines,
    EnvError,
};
use crate::onboarding::{OnboardingChoice, OnboardingStep};
use crate::paths::{build_file_signature, is_owner_only_file_mode, AppPaths, FileSignature};

/// Hotkey slot (toggle vs. hold-to-record).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyKind {
    Toggle,
    Hold,
}

impl HotkeyKind {
    pub fn from_str_or_toggle(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "hold" => Self::Hold,
            _ => Self::Toggle,
        }
    }
}

/// Errors produced by `PreferencesStore`.
#[derive(Debug, Error)]
pub enum PreferencesError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Env(#[from] EnvError),
}

type CachedMap<T> = Option<(FileSignature, T)>;

/// Reads and writes `~/.pulsescribe/preferences.json` and `~/.pulsescribe/.env`
/// with file-signature caching, serialized read-modify-write transactions, and
/// crash-safe atomic updates.
#[derive(Debug)]
pub struct PreferencesStore {
    paths: AppPaths,
    env_state: Mutex<CachedMap<BTreeMap<String, String>>>,
    prefs_state: Mutex<CachedMap<Map<String, Value>>>,
}

impl PreferencesStore {
    /// Create a store rooted at an explicit configuration directory.
    pub fn new(config_dir: impl Into<PathBuf>) -> Self {
        Self {
            paths: AppPaths::new(config_dir),
            env_state: Mutex::new(None),
            prefs_state: Mutex::new(None),
        }
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    /// Read `~/.pulsescribe/preferences.json`, falling back to an empty object on
    /// missing, malformed, or non-object files.
    pub fn load_preferences(&self) -> Map<String, Value> {
        let mut cache = self.prefs_state.lock().unwrap_or_else(|e| e.into_inner());
        self.load_preferences_locked(&mut cache)
    }

    fn load_preferences_locked(
        &self,
        cache: &mut CachedMap<Map<String, Value>>,
    ) -> Map<String, Value> {
        let prefs_path = self.paths.preferences_file();
        let Ok(sig) = build_file_signature(&prefs_path) else {
            *cache = None;
            return Map::new();
        };

        if let Some((cached_sig, cached)) = cache.as_ref() {
            if *cached_sig == sig {
                return cached.clone();
            }
        }

        let loaded = fs::read_to_string(&prefs_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|val| val.as_object().cloned())
            .unwrap_or_default();

        *cache = Some((sig, loaded.clone()));
        loaded
    }

    /// Persist `preferences.json` atomically as pretty-printed JSON with owner-only
    /// (`0600` on Unix) permissions.
    pub fn save_preferences(&self, prefs: &Map<String, Value>) -> Result<(), PreferencesError> {
        let mut cache = self.prefs_state.lock().unwrap_or_else(|e| e.into_inner());
        self.save_preferences_locked(&mut cache, prefs)
    }

    fn save_preferences_locked(
        &self,
        cache: &mut CachedMap<Map<String, Value>>,
        prefs: &Map<String, Value>,
    ) -> Result<(), PreferencesError> {
        self.paths.ensure_config_dir()?;
        let serialized = serde_json::to_string_pretty(prefs)?;
        let prefs_path = self.paths.preferences_file();
        write_text_atomic_restricted(&prefs_path, &serialized)?;
        *cache = build_file_signature(&prefs_path)
            .ok()
            .map(|sig| (sig, prefs.clone()));
        Ok(())
    }

    /// Atomically load, mutate, and persist `preferences.json` under the store's lock.
    pub fn mutate_preferences<F>(&self, mutate: F) -> Result<(), PreferencesError>
    where
        F: FnOnce(&mut Map<String, Value>),
    {
        let mut cache = self.prefs_state.lock().unwrap_or_else(|e| e.into_inner());
        let mut prefs = self.load_preferences_locked(&mut cache);
        mutate(&mut prefs);
        self.save_preferences_locked(&mut cache, &prefs)
    }

    #[cfg(test)]
    fn invalidate_preferences_cache(&self) {
        let mut guard = self.prefs_state.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }

    /// Persisted onboarding step with legacy fallback when `onboarding_step`
    /// is absent but `has_seen_onboarding` is true (kept until pre-Rust configs retire).
    pub fn get_onboarding_step(&self) -> OnboardingStep {
        let prefs = self.load_preferences();
        if let Some(step) = prefs
            .get("onboarding_step")
            .and_then(value_as_string)
            .and_then(|s| OnboardingStep::parse(&s))
        {
            return step;
        }
        if coerce_bool_preference(prefs.get("has_seen_onboarding"), false) {
            OnboardingStep::Done
        } else {
            OnboardingStep::ChooseGoal
        }
    }

    /// Persist the onboarding step.
    pub fn set_onboarding_step(&self, step: OnboardingStep) -> Result<(), PreferencesError> {
        self.mutate_preferences(|prefs| {
            prefs.insert(
                "onboarding_step".to_string(),
                Value::String(step.as_str().to_string()),
            );
        })
    }

    pub fn get_onboarding_choice(&self) -> Option<OnboardingChoice> {
        self.load_preferences()
            .get("onboarding_choice")
            .and_then(value_as_string)
            .and_then(|s| OnboardingChoice::parse(&s))
    }

    pub fn set_onboarding_choice(
        &self,
        choice: Option<OnboardingChoice>,
    ) -> Result<(), PreferencesError> {
        self.mutate_preferences(|prefs| match choice {
            Some(choice) => {
                prefs.insert(
                    "onboarding_choice".to_string(),
                    Value::String(choice.as_str().to_string()),
                );
            }
            None => {
                prefs.remove("onboarding_choice");
            }
        })
    }

    /// True only when `.env` exists AND onboarding reached `Done`.
    pub fn is_onboarding_complete(&self) -> bool {
        self.paths.env_file().exists() && self.get_onboarding_step() == OnboardingStep::Done
    }

    pub fn get_show_welcome_on_startup(&self) -> bool {
        coerce_bool_preference(self.load_preferences().get("show_welcome_on_startup"), true)
    }

    pub fn set_show_welcome_on_startup(&self, show: bool) -> Result<(), PreferencesError> {
        self.mutate_preferences(|prefs| {
            prefs.insert("show_welcome_on_startup".to_string(), Value::Bool(show));
        })
    }

    /// Read `~/.pulsescribe/.env` keeping the first assignment for duplicate keys.
    pub fn read_env_file(&self) -> BTreeMap<String, String> {
        let mut cache = self.env_state.lock().unwrap_or_else(|e| e.into_inner());
        let env_path = self.paths.env_file();
        let Ok(sig) = build_file_signature(&env_path) else {
            *cache = None;
            return BTreeMap::new();
        };

        if let Some((cached_sig, cached)) = cache.as_ref() {
            if *cached_sig == sig {
                return cached.clone();
            }
        }

        let loaded = read_env_file_values(&env_path, true);
        *cache = Some((sig, loaded.clone()));
        loaded
    }

    pub fn get_env_setting(&self, key_name: &str) -> Option<String> {
        self.read_env_file().get(key_name).cloned()
    }

    /// Apply multiple `.env` updates in a single atomic read/write pass, collapsing
    /// duplicates of updated keys to canonical `KEY=value` lines.
    pub fn update_env_settings(
        &self,
        updates: &[(String, Option<String>)],
    ) -> Result<bool, PreferencesError> {
        if updates.is_empty() {
            return Ok(false);
        }
        let mut cache = self.env_state.lock().unwrap_or_else(|e| e.into_inner());

        let env_path = self.paths.env_file();
        let (existing_exists, existing_owner_only, existing_lines): (bool, bool, Vec<String>) =
            match File::open(&env_path) {
                Ok(mut file) => {
                    let meta = file.metadata()?;
                    let owner_only = is_owner_only_file_mode(&meta);
                    let mut bytes = Vec::new();
                    file.read_to_end(&mut bytes)?;
                    let lines = String::from_utf8_lossy(&bytes)
                        .lines()
                        .map(ToOwned::to_owned)
                        .collect();
                    (true, owner_only, lines)
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => (false, true, Vec::new()),
                Err(err) => return Err(PreferencesError::Io(err)),
            };

        let (new_lines, changed) = apply_env_updates_to_lines(&existing_lines, updates, false)?;
        if !changed {
            if existing_exists {
                self.paths.ensure_config_dir()?;
                let rendered = render_env_lines(&new_lines);
                if !existing_owner_only {
                    write_text_atomic_restricted(&env_path, &rendered)?;
                }
                *cache = build_file_signature(&env_path)
                    .ok()
                    .map(|sig| (sig, parse_env_str(&rendered, true)));
            } else {
                *cache = None;
            }
            return Ok(false);
        }

        self.paths.ensure_config_dir()?;
        let rendered = render_env_lines(&new_lines);
        write_text_atomic_restricted(&env_path, &rendered)?;
        *cache = build_file_signature(&env_path)
            .ok()
            .map(|sig| (sig, parse_env_str(&rendered, true)));
        Ok(true)
    }
}

fn value_as_string(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn coerce_bool_preference(raw: Option<&Value>, default: bool) -> bool {
    match raw {
        None | Some(Value::Null) => default,
        Some(Value::Bool(b)) => *b,
        Some(other) => value_as_string(other)
            .as_deref()
            .and_then(|s| parse_bool(Some(s)))
            .unwrap_or(default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_store(tag: &str) -> (PreferencesStore, PathBuf) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "pulsescribe-core-prefs-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        (PreferencesStore::new(&dir), dir)
    }

    #[test]
    fn onboarding_completion_requires_both_done_step_and_env_file() {
        let (store, dir) = unique_store("onboarding");

        assert_eq!(store.get_onboarding_step(), OnboardingStep::ChooseGoal);
        assert!(!store.is_onboarding_complete());
        assert!(store.get_show_welcome_on_startup());

        // Legacy compatibility: has_seen_onboarding without onboarding_step -> Done
        store
            .mutate_preferences(|prefs| {
                prefs.insert("has_seen_onboarding".to_string(), Value::Bool(true));
            })
            .unwrap();
        assert_eq!(store.get_onboarding_step(), OnboardingStep::Done);
        assert!(!store.is_onboarding_complete()); // .env still missing

        store
            .update_env_settings(&[("PULSESCRIBE_MODE".to_string(), Some("local".to_string()))])
            .unwrap();
        assert!(store.is_onboarding_complete());

        store
            .set_onboarding_choice(Some(OnboardingChoice::Private))
            .unwrap();
        assert_eq!(
            store.get_onboarding_choice(),
            Some(OnboardingChoice::Private)
        );
        store.set_onboarding_choice(None).unwrap();
        assert_eq!(store.get_onboarding_choice(), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preferences_preserve_unknown_keys_and_recover_from_corrupt_json() {
        let (store, dir) = unique_store("preserve");
        fs::write(
            store.paths().preferences_file(),
            r#"{"future_key": 123, "show_welcome_on_startup": "false"}"#,
        )
        .unwrap();

        assert!(!store.get_show_welcome_on_startup());
        store.set_onboarding_step(OnboardingStep::Done).unwrap();

        let reloaded = store.load_preferences();
        assert_eq!(reloaded.get("future_key"), Some(&Value::from(123)));
        assert_eq!(
            reloaded.get("onboarding_step"),
            Some(&Value::String("done".to_string()))
        );
        assert_eq!(reloaded.get("has_seen_onboarding"), None);

        fs::write(store.paths().preferences_file(), "{not valid json").unwrap();
        store.invalidate_preferences_cache();
        assert!(store.load_preferences().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_mutations_do_not_lose_preference_or_env_updates() {
        use std::sync::Arc;
        use std::thread;

        let (store, dir) = unique_store("concurrent");
        let store = Arc::new(store);
        store
            .update_env_settings(&[("REMOVED_KEY".to_string(), Some("secret".to_string()))])
            .unwrap();

        let s1 = Arc::clone(&store);
        let s2 = Arc::clone(&store);
        let t1 = thread::spawn(move || {
            for _ in 0..20 {
                s1.set_onboarding_step(OnboardingStep::Done).unwrap();
                s1.mutate_preferences(|prefs| {
                    prefs.insert("ui_theme".to_string(), Value::String("dark".to_string()));
                })
                .unwrap();
                s1.update_env_settings(&[(
                    "PULSESCRIBE_MODE".to_string(),
                    Some("local".to_string()),
                )])
                .unwrap();
            }
        });
        let t2 = thread::spawn(move || {
            for _ in 0..20 {
                s2.set_show_welcome_on_startup(false).unwrap();
                s2.mutate_preferences(|prefs| {
                    prefs.insert("ui_language".to_string(), Value::String("de".to_string()));
                })
                .unwrap();
                s2.update_env_settings(&[("REMOVED_KEY".to_string(), None)])
                    .unwrap();
            }
        });
        t1.join().unwrap();
        t2.join().unwrap();

        assert_eq!(store.get_onboarding_step(), OnboardingStep::Done);
        assert!(!store.get_show_welcome_on_startup());
        let loaded = store.load_preferences();
        assert_eq!(loaded.get("ui_theme").and_then(Value::as_str), Some("dark"));
        assert_eq!(
            loaded.get("ui_language").and_then(Value::as_str),
            Some("de")
        );
        assert_eq!(
            store.get_env_setting("PULSESCRIBE_MODE").as_deref(),
            Some("local")
        );
        assert_eq!(store.get_env_setting("REMOVED_KEY"), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn save_preferences_and_env_enforce_0700_config_dir_and_0600_files() {
        use std::os::unix::fs::PermissionsExt;

        let mode_of =
            |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "pulsescribe-core-prefs-perms-{}-{nanos}",
            std::process::id()
        ));
        let store = PreferencesStore::new(&dir);
        let prefs_path = store.paths().preferences_file();
        let env_path = store.paths().env_file();

        // 1. Fresh creation via preferences write secures config dir (0700) and preferences.json (0600).
        store.set_onboarding_step(OnboardingStep::Done).unwrap();
        assert_eq!(mode_of(&dir), 0o700);
        assert_eq!(mode_of(&prefs_path), 0o600);

        // 2. Pre-existing loose permissions (0755 dir / 0644 preferences.json) are tightened on next save.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&prefs_path, fs::Permissions::from_mode(0o644)).unwrap();
        store.set_show_welcome_on_startup(false).unwrap();
        assert_eq!(mode_of(&dir), 0o700);
        assert_eq!(mode_of(&prefs_path), 0o600);

        // 3. Writing .env also tightens config dir (0700) and writes .env with 0600.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let local_mode = [("PULSESCRIBE_MODE".to_string(), Some("local".to_string()))];
        store.update_env_settings(&local_mode).unwrap();
        assert_eq!(mode_of(&dir), 0o700);
        assert_eq!(mode_of(&env_path), 0o600);

        // 4. A no-op .env save still tightens loose pre-existing permissions (0755 dir / 0644 .env),
        //    and skips rewriting once already 0600.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&env_path, fs::Permissions::from_mode(0o644)).unwrap();
        let changed = store.update_env_settings(&local_mode).unwrap();
        assert!(!changed);
        assert_eq!(mode_of(&dir), 0o700);
        assert_eq!(mode_of(&env_path), 0o600);

        let sig_before = build_file_signature(&env_path).unwrap();
        let changed_again = store.update_env_settings(&local_mode).unwrap();
        assert!(!changed_again);
        assert_eq!(build_file_signature(&env_path).unwrap(), sig_before);

        // 5. Unreadable existing .env fails closed without overwriting.
        fs::set_permissions(&env_path, fs::Permissions::from_mode(0o000)).unwrap();
        let can_read_000 = File::open(&env_path).is_ok();
        if !can_read_000 {
            assert!(store
                .update_env_settings(&[(
                    "PULSESCRIBE_MODE".to_string(),
                    Some("openai".to_string()),
                )])
                .is_err());
            fs::set_permissions(&env_path, fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(
                store.get_env_setting("PULSESCRIBE_MODE").as_deref(),
                Some("local")
            );
        } else {
            fs::set_permissions(&env_path, fs::Permissions::from_mode(0o600)).unwrap();
        }

        let _ = fs::remove_dir_all(&dir);
    }
}

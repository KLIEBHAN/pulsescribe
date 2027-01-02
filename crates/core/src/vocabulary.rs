//! Shared custom vocabulary loader and validator (`~/.pulsescribe/vocabulary.json`).
//!
//! Instance-scoped file-signature caching, serialized read-modify-write persistence,
//! `0600` atomic writes on Unix, and preservation of unknown top-level JSON keys.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::{Map, Value};
use thiserror::Error;

use crate::atomic_io::write_text_atomic_restricted;
use crate::paths::{
    build_file_signature, file_signature_from_metadata, is_owner_only_file_mode, AppPaths,
    FileSignature,
};
use crate::sync::lock_unpoisoned;
use crate::user_file::{back_up, check_file, read_error, FileProblem};

/// Maximum recommended keywords for local Whisper/Parakeet biasing.
pub const LOCAL_KEYWORD_LIMIT: usize = 50;
/// Maximum recommended keywords for Deepgram keyterm/keyword biasing.
pub const DEEPGRAM_KEYWORD_LIMIT: usize = 100;

/// Errors produced by `VocabularyStore` write operations.
#[derive(Debug, Error)]
pub enum VocabularyError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Normalized analysis of vocabulary editor text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VocabularyInputAnalysis {
    pub keywords: Vec<String>,
    pub issues: Vec<String>,
    pub input_count: usize,
    pub duplicate_count: usize,
    pub exceeds_local_limit: bool,
    pub exceeds_deepgram_limit: bool,
}

/// Loaded or persisted vocabulary JSON state together with validation issues
/// and the file metadata signature observed on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VocabularyState {
    pub data: Map<String, Value>,
    pub issues: Vec<String>,
    pub signature: Option<FileSignature>,
}

impl VocabularyState {
    /// Extract the normalized keyword strings from `data["keywords"]`.
    pub fn keywords(&self) -> Vec<String> {
        self.data
            .get("keywords")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
struct KeywordAnalysis {
    normalized: Vec<String>,
    issues: Vec<String>,
    input_count: usize,
    duplicate_count: usize,
    exceeds_local_limit: bool,
    exceeds_deepgram_limit: bool,
}

#[derive(Debug, Clone)]
struct CachedVocabulary {
    signature: FileSignature,
    data: Map<String, Value>,
    issues: Vec<String>,
}

/// Case-folding key for keyword deduplication and fuzzy matching.
pub(crate) fn casefold_key(keyword: &str) -> String {
    if keyword.is_ascii() {
        return keyword.to_ascii_lowercase();
    }
    let mut out = String::with_capacity(keyword.len());
    for ch in keyword.chars() {
        match ch {
            'µ' => out.push('μ'),
            'ß' | 'ẞ' => out.push_str("ss"),
            'ſ' => out.push('s'),
            'ς' => out.push('σ'),
            'ﬀ' => out.push_str("ff"),
            'ﬁ' => out.push_str("fi"),
            'ﬂ' => out.push_str("fl"),
            'ﬃ' => out.push_str("ffi"),
            'ﬄ' => out.push_str("ffl"),
            'ﬅ' | 'ﬆ' => out.push_str("st"),
            _ => out.extend(ch.to_lowercase()),
        }
    }
    out
}

fn dedupe_keywords(keywords: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::with_capacity(keywords.len());
    let mut result = Vec::with_capacity(keywords.len());
    for keyword in keywords {
        let key = casefold_key(&keyword);
        if seen.insert(key) {
            result.push(keyword);
        }
    }
    result
}

fn build_keyword_issues(
    non_string_count: usize,
    duplicate_count: usize,
    keyword_count: usize,
) -> Vec<String> {
    let mut issues = Vec::new();
    if non_string_count > 0 {
        issues.push(format!(
            "{non_string_count} keywords are not text and are ignored."
        ));
    }
    if duplicate_count > 0 {
        issues.push(format!("{duplicate_count} duplicate keywords found."));
    }
    if keyword_count > DEEPGRAM_KEYWORD_LIMIT {
        issues.push(format!(
            "{keyword_count} keywords: Deepgram uses at most {DEEPGRAM_KEYWORD_LIMIT}, Local at most {LOCAL_KEYWORD_LIMIT}."
        ));
    } else if keyword_count > LOCAL_KEYWORD_LIMIT {
        issues.push(format!(
            "{keyword_count} keywords: Local uses at most {LOCAL_KEYWORD_LIMIT}."
        ));
    }
    issues
}

fn analyze_cleaned_keywords(cleaned: Vec<String>, non_string_count: usize) -> KeywordAnalysis {
    let input_count = cleaned.len();
    let normalized = dedupe_keywords(cleaned);
    let duplicate_count = input_count - normalized.len();
    let keyword_count = normalized.len();
    let issues = build_keyword_issues(non_string_count, duplicate_count, keyword_count);

    KeywordAnalysis {
        normalized,
        issues,
        input_count,
        duplicate_count,
        exceeds_local_limit: keyword_count > LOCAL_KEYWORD_LIMIT,
        exceeds_deepgram_limit: keyword_count > DEEPGRAM_KEYWORD_LIMIT,
    }
}

fn analyze_keywords_value(raw_keywords: Option<&Value>) -> KeywordAnalysis {
    let Some(raw) = raw_keywords else {
        return KeywordAnalysis {
            normalized: Vec::new(),
            issues: Vec::new(),
            input_count: 0,
            duplicate_count: 0,
            exceeds_local_limit: false,
            exceeds_deepgram_limit: false,
        };
    };
    if raw.is_null() {
        return KeywordAnalysis {
            normalized: Vec::new(),
            issues: Vec::new(),
            input_count: 0,
            duplicate_count: 0,
            exceeds_local_limit: false,
            exceeds_deepgram_limit: false,
        };
    }

    let Some(items) = raw.as_array() else {
        return KeywordAnalysis {
            normalized: Vec::new(),
            issues: vec!["'keywords' must be a list.".to_string()],
            input_count: 0,
            duplicate_count: 0,
            exceeds_local_limit: false,
            exceeds_deepgram_limit: false,
        };
    };

    let mut cleaned = Vec::with_capacity(items.len());
    let mut non_string_count = 0usize;
    for item in items {
        match item.as_str() {
            Some(s) => {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    cleaned.push(trimmed.to_string());
                }
            }
            None => non_string_count += 1,
        }
    }

    analyze_cleaned_keywords(cleaned, non_string_count)
}

fn empty_vocabulary_object() -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("keywords".to_string(), Value::Array(Vec::new()));
    map
}

fn keywords_to_json_array(keywords: &[String]) -> Value {
    Value::Array(keywords.iter().cloned().map(Value::String).collect())
}

/// Split editor text into keyword candidates using lines and commas.
pub fn split_vocabulary_text(raw_text: Option<&str>) -> Vec<String> {
    let Some(raw) = raw_text else {
        return Vec::new();
    };
    raw.split(['\n', '\r', ','])
        .map(str::trim)
        .filter(|keyword| !keyword.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// Analyze vocabulary editor text using the same normalization and warnings as persistence.
pub fn analyze_vocabulary_text(raw_text: Option<&str>) -> VocabularyInputAnalysis {
    let analysis = analyze_cleaned_keywords(split_vocabulary_text(raw_text), 0);
    VocabularyInputAnalysis {
        keywords: analysis.normalized,
        issues: analysis.issues,
        input_count: analysis.input_count,
        duplicate_count: analysis.duplicate_count,
        exceeds_local_limit: analysis.exceeds_local_limit,
        exceeds_deepgram_limit: analysis.exceeds_deepgram_limit,
    }
}

/// Parse vocabulary JSON text and return normalized object data plus validation issues.
pub fn parse_vocabulary_text(raw_text: &str) -> (Map<String, Value>, Vec<String>) {
    let Ok(parsed_value) = serde_json::from_str::<Value>(raw_text) else {
        return (
            empty_vocabulary_object(),
            vec!["The vocabulary file is not valid JSON.".to_string()],
        );
    };

    let Some(mut obj) = parsed_value.as_object().cloned() else {
        return (
            empty_vocabulary_object(),
            vec!["The vocabulary file must be a JSON object.".to_string()],
        );
    };

    let analysis = analyze_keywords_value(obj.get("keywords"));
    obj.insert(
        "keywords".to_string(),
        keywords_to_json_array(&analysis.normalized),
    );
    (obj, analysis.issues)
}

/// Find what makes `load_state` ignore the file or some of its keywords.
fn find_problem(raw: &[u8]) -> Option<FileProblem> {
    let value: Value = match serde_json::from_slice(raw) {
        Ok(value) => value,
        Err(err) => return Some(FileProblem::Syntax { line: err.line() }),
    };
    let readable = value
        .as_object()
        .is_some_and(|object| match object.get("keywords") {
            None | Some(Value::Null) => true,
            Some(Value::Array(items)) => items.iter().all(Value::is_string),
            Some(_) => false,
        });
    (!readable).then(|| FileProblem::Structure {
        entry: "keywords".to_string(),
    })
}

/// Reads and writes `~/.pulsescribe/vocabulary.json` with signature-based caching
/// and serialized atomic updates.
#[derive(Debug)]
pub struct VocabularyStore {
    paths: AppPaths,
    cache: Mutex<Option<CachedVocabulary>>,
    write_lock: Mutex<()>,
}

impl VocabularyStore {
    /// Create a store rooted at an explicit configuration directory.
    pub fn new(config_dir: impl Into<PathBuf>) -> Self {
        Self {
            paths: AppPaths::new(config_dir),
            cache: Mutex::new(None),
            write_lock: Mutex::new(()),
        }
    }

    /// Create a store pointing at the current user's `~/.pulsescribe/`.
    pub fn default_user() -> Option<Self> {
        AppPaths::default_user().map(|paths| Self {
            paths,
            cache: Mutex::new(None),
            write_lock: Mutex::new(()),
        })
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    /// Load normalized vocabulary data, validation issues, and file signature in one pass.
    pub fn load_state(&self) -> VocabularyState {
        let vocab_file = self.paths.vocabulary_file();
        let stat_signature = match build_file_signature(&vocab_file) {
            Ok(sig) => sig,
            Err(err) => return self.read_error_state(err),
        };

        {
            let guard = lock_unpoisoned(&self.cache);
            if let Some(cached) = guard.as_ref() {
                if cached.signature == stat_signature {
                    return VocabularyState {
                        data: cached.data.clone(),
                        issues: cached.issues.clone(),
                        signature: Some(stat_signature),
                    };
                }
            }
        }

        // Open once and derive signature + contents from the same handle so transient
        // read errors are never cached and concurrent replacements stay consistent.
        let mut file = match File::open(&vocab_file) {
            Ok(file) => file,
            Err(err) => return self.read_error_state(err),
        };

        let signature = match file.metadata() {
            Ok(meta) => file_signature_from_metadata(&meta),
            Err(err) => return self.read_error_state(err),
        };

        let mut raw_bytes = Vec::new();
        if let Err(err) = file.read_to_end(&mut raw_bytes) {
            return self.read_error_state(err);
        }

        let (data, issues) = match String::from_utf8(raw_bytes) {
            Ok(raw_text) => parse_vocabulary_text(&raw_text),
            Err(err) => (
                empty_vocabulary_object(),
                vec![format!("The vocabulary file could not be read: {err}")],
            ),
        };

        self.update_cache(signature, &data, &issues);
        VocabularyState {
            data,
            issues,
            signature: Some(signature),
        }
    }

    fn read_error_state(&self, err: io::Error) -> VocabularyState {
        self.invalidate_cache();
        let issues = if err.kind() == io::ErrorKind::NotFound {
            Vec::new()
        } else {
            vec![format!("The vocabulary file could not be read: {err}")]
        };
        VocabularyState {
            data: empty_vocabulary_object(),
            issues,
            signature: None,
        }
    }

    /// Why `load_state` returns fewer keywords than the file may contain, if so.
    pub fn file_problem(&self) -> Option<FileProblem> {
        check_file(&self.paths.vocabulary_file(), find_problem)
    }

    /// Load only the normalized keyword strings.
    pub fn load_keywords(&self) -> Vec<String> {
        self.load_state().keywords()
    }

    /// Normalize and persist keywords atomically (`0600` on Unix), preserving unknown
    /// top-level JSON keys and skipping disk writes when on-disk data and permissions
    /// already match. A damaged file is backed up first; if that fails, nothing is saved.
    pub fn save_state<S: AsRef<str>>(
        &self,
        keywords: &[S],
    ) -> Result<VocabularyState, VocabularyError> {
        let _write_guard = lock_unpoisoned(&self.write_lock);
        let vocab_file = self.paths.vocabulary_file();

        let cleaned: Vec<String> = keywords
            .iter()
            .filter_map(|item| {
                let trimmed = item.as_ref().trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            })
            .collect();
        let analysis = analyze_cleaned_keywords(cleaned, 0);

        let (existing_sig, existing_owner_only, existing_object, damaged) =
            match File::open(&vocab_file) {
                Ok(mut file) => {
                    let meta = file.metadata()?;
                    let sig = file_signature_from_metadata(&meta);
                    let owner_only = is_owner_only_file_mode(&meta);
                    let mut raw_bytes = Vec::new();
                    file.read_to_end(&mut raw_bytes)?;
                    let parsed = serde_json::from_slice::<Value>(&raw_bytes)
                        .ok()
                        .and_then(|val| val.as_object().cloned());
                    let damaged = find_problem(&raw_bytes).map(|_| raw_bytes);
                    (Some(sig), owner_only, parsed, damaged)
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => (None, false, None, None),
                Err(err) => return Err(read_error(&vocab_file, &err).into()),
            };

        let mut data = existing_object.clone().unwrap_or_default();
        data.insert(
            "keywords".to_string(),
            keywords_to_json_array(&analysis.normalized),
        );

        let on_disk_issues = build_keyword_issues(0, 0, analysis.normalized.len());

        self.paths.ensure_config_dir()?;

        if existing_owner_only {
            if let (Some(sig), Some(existing)) = (existing_sig, existing_object.as_ref()) {
                if existing == &data {
                    self.update_cache(sig, &data, &on_disk_issues);
                    return Ok(VocabularyState {
                        data,
                        issues: analysis.issues,
                        signature: Some(sig),
                    });
                }
            }
        }

        let serialized = serde_json::to_string_pretty(&data)?;
        if let Some(raw) = damaged {
            back_up(&vocab_file, &raw)?;
        }
        write_text_atomic_restricted(&vocab_file, &serialized)?;
        self.invalidate_cache();

        Ok(VocabularyState {
            data,
            issues: analysis.issues,
            signature: None,
        })
    }

    fn update_cache(&self, signature: FileSignature, data: &Map<String, Value>, issues: &[String]) {
        let mut guard = lock_unpoisoned(&self.cache);
        *guard = Some(CachedVocabulary {
            signature,
            data: data.clone(),
            issues: issues.to_vec(),
        });
    }

    fn invalidate_cache(&self) {
        let mut guard = lock_unpoisoned(&self.cache);
        *guard = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_store() -> (VocabularyStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = VocabularyStore::new(dir.path());
        (store, dir)
    }

    #[test]
    fn parse_vocabulary_text_handles_normalization_unknown_keys_and_invalid_inputs() {
        let cases: &[(&str, &str, Value, &[&str])] = &[
            (
                "valid-with-extra-nonstrings-and-dups",
                r#"{"keywords": ["  PulseScribe  ", "pulsescribe", "", "   ", 42, true, null, "Deepgram"], "custom_meta": {"version": 1}}"#,
                serde_json::json!({
                    "keywords": ["PulseScribe", "Deepgram"],
                    "custom_meta": {"version": 1}
                }),
                &[
                    "3 keywords are not text and are ignored.",
                    "1 duplicate keywords found.",
                ],
            ),
            (
                "missing-keywords-key",
                r#"{"custom_meta": "kept"}"#,
                serde_json::json!({"custom_meta": "kept", "keywords": []}),
                &[],
            ),
            (
                "null-keywords",
                r#"{"keywords": null}"#,
                serde_json::json!({"keywords": []}),
                &[],
            ),
            (
                "non-list-keywords",
                r#"{"keywords": "not-a-list"}"#,
                serde_json::json!({"keywords": []}),
                &["'keywords' must be a list."],
            ),
            (
                "non-object-json",
                r#"["PulseScribe"]"#,
                serde_json::json!({"keywords": []}),
                &["The vocabulary file must be a JSON object."],
            ),
            (
                "invalid-json",
                "{broken json",
                serde_json::json!({"keywords": []}),
                &["The vocabulary file is not valid JSON."],
            ),
            (
                "bom-prefixed-json-falls-back",
                "\u{feff}{\"keywords\": [\"PulseScribe\"]}",
                serde_json::json!({"keywords": []}),
                &["The vocabulary file is not valid JSON."],
            ),
            (
                "json-with-comment-falls-back",
                "{\"keywords\": [] /* comment */}",
                serde_json::json!({"keywords": []}),
                &["The vocabulary file is not valid JSON."],
            ),
        ];

        for &(name, input, ref expected_value, expected_issues) in cases {
            let (actual_data, actual_issues) = parse_vocabulary_text(input);
            let expected_data = expected_value
                .as_object()
                .expect("expected_value must be a JSON object")
                .clone();
            let expected_issues: Vec<String> =
                expected_issues.iter().map(|s| (*s).to_string()).collect();
            assert_eq!(actual_data, expected_data, "case '{name}'");
            assert_eq!(actual_issues, expected_issues, "case '{name}'");
        }
    }

    #[test]
    fn find_problem_locates_syntax_errors_and_wrong_keywords() {
        let wrong_keywords = Some(FileProblem::Structure {
            entry: "keywords".to_string(),
        });
        for (raw, expected) in [
            (r#"{"keywords": ["A"], "extra": 1}"#, None),
            (r#"{"extra": 1}"#, None),
            (
                "{\n  \"keywords\": [\n    \"A\"\n    \"B\"\n  ]\n}",
                Some(FileProblem::Syntax { line: 4 }),
            ),
            (r#"["A"]"#, wrong_keywords.clone()),
            (r#"{"keywords": "A"}"#, wrong_keywords.clone()),
            (r#"{"keywords": ["A", 42]}"#, wrong_keywords),
        ] {
            assert_eq!(find_problem(raw.as_bytes()), expected, "{raw}");
        }
    }

    #[test]
    fn split_and_analyze_handles_lines_commas_duplicates_and_limits() {
        let parts = split_vocabulary_text(Some("PulseScribe, Whisper\r\n  Deepgram , , \rGroq"));
        assert_eq!(parts, vec!["PulseScribe", "Whisper", "Deepgram", "Groq"]);

        let analysis = analyze_vocabulary_text(Some(
            "Whisper, whisper, Straße, STRASSE, ſage, sage, ﬁle, FILE, Groq",
        ));
        assert_eq!(
            analysis.keywords,
            vec!["Whisper", "Straße", "ſage", "ﬁle", "Groq"]
        );
        assert_eq!(analysis.input_count, 9);
        assert_eq!(analysis.duplicate_count, 4);
        assert_eq!(analysis.keywords.len(), 5);
        assert_eq!(analysis.issues, vec!["4 duplicate keywords found."]);
        assert!(!analysis.exceeds_local_limit);
        assert!(!analysis.exceeds_deepgram_limit);

        let over_local_terms: Vec<String> = (0..51).map(|i| format!("term{i}")).collect();
        let over_local = analyze_vocabulary_text(Some(&over_local_terms.join(",")));
        assert!(over_local.exceeds_local_limit);
        assert!(!over_local.exceeds_deepgram_limit);
        assert_eq!(
            over_local.issues,
            vec!["51 keywords: Local uses at most 50."]
        );

        let many: Vec<String> = (0..101).map(|i| format!("term{i}")).collect();
        let over_deepgram = analyze_vocabulary_text(Some(&many.join(",")));
        assert!(over_deepgram.exceeds_local_limit);
        assert!(over_deepgram.exceeds_deepgram_limit);
        assert_eq!(
            over_deepgram.issues,
            vec!["101 keywords: Deepgram uses at most 100, Local at most 50."]
        );
    }

    #[test]
    fn casefold_key_folds_micro_sign_and_greek_final_sigma() {
        assert_eq!(
            casefold_key("\u{00B5}Service"),
            casefold_key("\u{03BC}Service")
        );
        assert_eq!(casefold_key("\u{00B5}s"), "\u{03BC}s");
        assert_eq!(casefold_key("λόγο\u{03C2}"), casefold_key("ΛΌΓΟ\u{03A3}"));
        assert_eq!(casefold_key("\u{03C2}"), "\u{03C3}");

        let analysis = analyze_vocabulary_text(Some(
            "\u{00B5}Service, \u{03BC}Service, λόγο\u{03C2}, ΛΌΓΟ\u{03A3}",
        ));
        assert_eq!(analysis.keywords, vec!["\u{00B5}Service", "λόγο\u{03C2}"]);
        assert_eq!(analysis.duplicate_count, 2);
    }

    #[test]
    fn store_preserves_extra_fields_skips_noop_and_handles_corrupt_files() {
        let (store, _dir) = temp_store();
        assert!(store.load_keywords().is_empty());
        assert!(store.load_state().issues.is_empty());

        fs::write(
            store.paths().vocabulary_file(),
            r#"{"keywords": ["PulseScribe", "pulsescribe", 42], "extra": {"keep": true}}"#,
        )
        .unwrap();

        let state = store.load_state();
        assert_eq!(state.keywords(), vec!["PulseScribe"]);
        assert_eq!(
            state.issues,
            vec![
                "1 keywords are not text and are ignored.",
                "1 duplicate keywords found.",
            ]
        );
        assert_eq!(
            state.data.get("extra"),
            Some(&serde_json::json!({"keep": true}))
        );

        // Save cleans duplicates on disk while preserving extra fields.
        let saved = store.save_state(&["PulseScribe", "Deepgram"]).unwrap();
        assert_eq!(saved.keywords(), vec!["PulseScribe", "Deepgram"]);
        assert_eq!(
            saved.data.get("extra"),
            Some(&serde_json::json!({"keep": true}))
        );

        // Second identical save (even with duplicate input) skips rewriting disk while
        // reporting input warnings and keeping cached on-disk validation clean.
        let sig_before = build_file_signature(&store.paths().vocabulary_file()).unwrap();
        let noop = store
            .save_state(&["PulseScribe", "pulsescribe", "Deepgram"])
            .unwrap();
        assert_eq!(noop.signature, Some(sig_before));
        assert_eq!(noop.issues, vec!["1 duplicate keywords found."]);
        assert!(store.load_state().issues.is_empty());

        // Corrupt UTF-8 and corrupt JSON recover safely.
        fs::write(store.paths().vocabulary_file(), [0xff, 0xfe, 0x00]).unwrap();
        store.invalidate_cache();
        let bad_utf8 = store.load_state();
        assert!(bad_utf8.keywords().is_empty());
        assert_eq!(bad_utf8.issues.len(), 1);
        assert!(bad_utf8.issues[0].starts_with("The vocabulary file could not be read:"));

        // Saving [] over a corrupt file rewrites valid JSON instead of treating it as a no-op.
        let repaired = store.save_state::<&str>(&[]).unwrap();
        assert!(repaired.keywords().is_empty());
        assert!(repaired.issues.is_empty());
        assert!(store.load_state().issues.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn save_sets_0600_and_enforces_mode_before_noop_and_preserves_unreadable_files() {
        use std::os::unix::fs::PermissionsExt;

        let (store, dir) = temp_store();
        let path = store.paths().vocabulary_file();

        // Matching content with loose 0644 mode must NOT take the no-op shortcut.
        fs::write(&path, "{\n  \"keywords\": [\n    \"PulseScribe\"\n  ]\n}").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        let saved = store.save_state(&["PulseScribe"]).unwrap();
        assert_eq!(saved.signature, None);
        let dir_mode = fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        // Once 0600 and matching, a subsequent save skips rewriting disk.
        let sig_before = build_file_signature(&path).unwrap();
        let noop = store.save_state(&["PulseScribe"]).unwrap();
        assert_eq!(noop.signature, Some(sig_before));

        // Unreadable existing file must NOT be overwritten (nor cached on load).
        fs::write(
            &path,
            r#"{"keywords": ["PulseScribe"], "extra_field": "preserve-me"}"#,
        )
        .unwrap();
        store.invalidate_cache();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        let can_read_000 = File::open(&path).is_ok();
        if !can_read_000 {
            let load_err = store.load_state();
            assert!(load_err.keywords().is_empty());
            assert_eq!(load_err.signature, None);
            assert!(store.save_state(&["NewWord"]).is_err());

            // After restoring read permissions, load retries cleanly and extra_field is intact.
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            let recovered = store.load_state();
            assert_eq!(recovered.keywords(), vec!["PulseScribe"]);
            assert_eq!(
                recovered.data.get("extra_field"),
                Some(&Value::String("preserve-me".to_string()))
            );
        } else {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
}

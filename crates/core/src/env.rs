//! `.env` parsing, formatting, precedence resolution, and line-preserving updates.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::Path;

use thiserror::Error;

/// Canonical environment-variable key names shared across PulseScribe crates.
pub mod keys {
    // Provider & API keys
    pub const DEEPGRAM_API_KEY: &str = "DEEPGRAM_API_KEY";
    pub const GEMINI_API_KEY: &str = "GEMINI_API_KEY";
    pub const GROQ_API_KEY: &str = "GROQ_API_KEY";
    pub const OPENAI_API_KEY: &str = "OPENAI_API_KEY";
    pub const OPENAI_COMPATIBLE_API_KEY: &str = "OPENAI_COMPATIBLE_API_KEY";
    pub const OPENAI_COMPATIBLE_BASE_URL: &str = "OPENAI_COMPATIBLE_BASE_URL";
    pub const OPENAI_COMPATIBLE_MODEL: &str = "OPENAI_COMPATIBLE_MODEL";
    pub const OPENROUTER_API_KEY: &str = "OPENROUTER_API_KEY";
    pub const OPENROUTER_PROVIDER_ORDER: &str = "OPENROUTER_PROVIDER_ORDER";
    pub const OPENROUTER_ALLOW_FALLBACKS: &str = "OPENROUTER_ALLOW_FALLBACKS";

    // Core, daemon, CLI, and desktop settings
    pub const PULSESCRIBE_MODE: &str = "PULSESCRIBE_MODE";
    pub const PULSESCRIBE_MODEL: &str = "PULSESCRIBE_MODEL";
    pub const PULSESCRIBE_LOCAL_MODEL: &str = "PULSESCRIBE_LOCAL_MODEL";
    pub const PULSESCRIBE_LANGUAGE: &str = "PULSESCRIBE_LANGUAGE";
    pub const PULSESCRIBE_INPUT_DEVICE: &str = "PULSESCRIBE_INPUT_DEVICE";
    pub const PULSESCRIBE_RECORDING_MODE: &str = "PULSESCRIBE_RECORDING_MODE";
    pub const PULSESCRIBE_STREAMING: &str = "PULSESCRIBE_STREAMING";
    pub const PULSESCRIBE_LOCAL_PREVIEW: &str = "PULSESCRIBE_LOCAL_PREVIEW";
    pub const PULSESCRIBE_OVERLAY: &str = "PULSESCRIBE_OVERLAY";
    pub const PULSESCRIBE_SOUND: &str = "PULSESCRIBE_SOUND";
    pub const PULSESCRIBE_AUTO_PASTE: &str = "PULSESCRIBE_AUTO_PASTE";
    pub const PULSESCRIBE_AUDIO_AUTO_PASTE: &str = "PULSESCRIBE_AUDIO_AUTO_PASTE";
    pub const PULSESCRIBE_SHOW_RTF: &str = "PULSESCRIBE_SHOW_RTF";
    pub const PULSESCRIBE_CONTEXT: &str = "PULSESCRIBE_CONTEXT";
    pub const PULSESCRIBE_APP_CONTEXTS: &str = "PULSESCRIBE_APP_CONTEXTS";
    pub const PULSESCRIBE_VOICE_COMMANDS: &str = "PULSESCRIBE_VOICE_COMMANDS";
    pub const PULSESCRIBE_TRANSCRIBING_TIMEOUT: &str = "PULSESCRIBE_TRANSCRIBING_TIMEOUT";

    // Hotkey settings
    pub const PULSESCRIBE_HOTKEY: &str = "PULSESCRIBE_HOTKEY";
    pub const PULSESCRIBE_HOTKEY_MODE: &str = "PULSESCRIBE_HOTKEY_MODE";
    pub const PULSESCRIBE_TOGGLE_HOTKEY: &str = "PULSESCRIBE_TOGGLE_HOTKEY";
    pub const PULSESCRIBE_HOLD_HOTKEY: &str = "PULSESCRIBE_HOLD_HOTKEY";
    pub const PULSESCRIBE_SECONDARY_TOGGLE_HOTKEY: &str = "PULSESCRIBE_SECONDARY_TOGGLE_HOTKEY";
    pub const PULSESCRIBE_SECONDARY_HOLD_HOTKEY: &str = "PULSESCRIBE_SECONDARY_HOLD_HOTKEY";

    // LLM refinement settings
    pub const PULSESCRIBE_REFINE: &str = "PULSESCRIBE_REFINE";
    pub const PULSESCRIBE_AUDIO_REFINE: &str = "PULSESCRIBE_AUDIO_REFINE";
    pub const PULSESCRIBE_REFINE_PROVIDER: &str = "PULSESCRIBE_REFINE_PROVIDER";
    pub const PULSESCRIBE_REFINE_MODEL: &str = "PULSESCRIBE_REFINE_MODEL";
    pub const PULSESCRIBE_REFINE_BASE_URL: &str = "PULSESCRIBE_REFINE_BASE_URL";
    pub const PULSESCRIBE_REFINE_API_KEY: &str = "PULSESCRIBE_REFINE_API_KEY";
    pub const PULSESCRIBE_REFINE_REASONING_EFFORT: &str = "PULSESCRIBE_REFINE_REASONING_EFFORT";

    // Deepgram streaming tuning
    pub const PULSESCRIBE_DEEPGRAM_WARM_WEBSOCKET: &str = "PULSESCRIBE_DEEPGRAM_WARM_WEBSOCKET";
    pub const PULSESCRIBE_DEEPGRAM_KEEPALIVE_INTERVAL_SECONDS: &str =
        "PULSESCRIBE_DEEPGRAM_KEEPALIVE_INTERVAL_SECONDS";
    pub const PULSESCRIBE_DEEPGRAM_KEEPALIVE_SEND_TIMEOUT: &str =
        "PULSESCRIBE_DEEPGRAM_KEEPALIVE_SEND_TIMEOUT";
    pub const PULSESCRIBE_DEEPGRAM_FINALIZE_SEND_TIMEOUT: &str =
        "PULSESCRIBE_DEEPGRAM_FINALIZE_SEND_TIMEOUT";
    pub const PULSESCRIBE_DEEPGRAM_CLOSE_STREAM_SEND_TIMEOUT: &str =
        "PULSESCRIBE_DEEPGRAM_CLOSE_STREAM_SEND_TIMEOUT";
    pub const PULSESCRIBE_DEEPGRAM_CLOSE_TIMEOUT: &str = "PULSESCRIBE_DEEPGRAM_CLOSE_TIMEOUT";
    pub const PULSESCRIBE_DEEPGRAM_TAIL_PADDING_SECONDS: &str =
        "PULSESCRIBE_DEEPGRAM_TAIL_PADDING_SECONDS";
    pub const PULSESCRIBE_DEEPGRAM_EMPTY_FINALIZE_GRACE_SECONDS: &str =
        "PULSESCRIBE_DEEPGRAM_EMPTY_FINALIZE_GRACE_SECONDS";

    /// Secret API-key setting names exposed in desktop settings payloads.
    pub const API_KEY_NAMES: &[&str] = &[
        DEEPGRAM_API_KEY,
        OPENAI_API_KEY,
        GROQ_API_KEY,
        OPENROUTER_API_KEY,
        GEMINI_API_KEY,
        OPENAI_COMPATIBLE_API_KEY,
        PULSESCRIBE_REFINE_API_KEY,
    ];
}

/// Errors returned when validating or formatting `.env` assignments.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum EnvError {
    #[error("Settings values must not contain line breaks")]
    ValueContainsLineBreak,
    #[error("Environment variable key must not be empty or contain '=' or line breaks")]
    InvalidKey,
}

/// Parse common boolean string representations (`1/true/yes/on`, `0/false/no/off`).
pub fn parse_bool(value: Option<&str>) -> Option<bool> {
    let normalized = value?.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Parse one `.env` line with `python-dotenv`-compatible `export`, quote, and inline comment handling.
///
/// Delegates to [`parse_dotenv_line`] so read and write paths parse assignments identically.
pub fn parse_env_line(raw_line: &str) -> Option<(String, String)> {
    parse_dotenv_line(raw_line)
}

/// Parse one `.env` line with `python-dotenv`-compatible key and quote handling:
/// - accepts `export` followed by spaces or tabs,
/// - strips single quotes around assignment keys (`'OPENAI_API_KEY'=secret`),
/// - unescapes double-quoted (`\"`, `\\`, `\n`, `\r`, `\t`) and single-quoted values.
pub fn parse_dotenv_line(raw_line: &str) -> Option<(String, String)> {
    let trimmed = raw_line.trim();
    let line = strip_export_prefix(trimmed);
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (raw_key, raw_value) = line.split_once('=')?;
    let key = strip_single_quoted_key(raw_key.trim());
    if key.is_empty() {
        return None;
    }
    Some((key.to_string(), parse_dotenv_value(raw_value.trim())))
}

fn strip_export_prefix(line: &str) -> &str {
    if let Some(rest) = line.strip_prefix("export") {
        if rest.starts_with([' ', '\t']) {
            return rest.trim_start();
        }
    }
    line
}

fn strip_single_quoted_key(raw_key: &str) -> &str {
    if let Some(inner) = raw_key
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
    {
        inner.trim()
    } else {
        raw_key
    }
}

fn parse_dotenv_value(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    if let Some(parsed) = parse_single_quoted_value(value) {
        return parsed;
    }
    if let Some(parsed) = parse_double_quoted_value(value) {
        return parsed;
    }
    parse_unquoted_dotenv_value(value)
}

/// Unquoted `python-dotenv` values keep interior quotes verbatim (e.g. JSON in
/// `PULSESCRIBE_APP_CONTEXTS={"Slack": "chat"}`) and only stop at `#` preceded
/// by start-of-value or whitespace.
fn parse_unquoted_dotenv_value(value: &str) -> String {
    let mut prev: Option<char> = None;
    for (idx, ch) in value.char_indices() {
        if ch == '#' && prev.is_none_or(char::is_whitespace) {
            return value[..idx].trim().to_string();
        }
        prev = Some(ch);
    }
    value.trim().to_string()
}

fn parse_double_quoted_value(value: &str) -> Option<String> {
    let rest = value.strip_prefix('"')?;
    let mut chars = rest.chars();
    let mut out = String::with_capacity(rest.len());

    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                let escaped = chars.next()?;
                match escaped {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => {
                        out.push('\\');
                        out.push(other);
                    }
                }
            }
            '"' => {
                let trailing = chars.as_str().trim_start();
                if trailing.is_empty() || trailing.starts_with('#') {
                    return Some(out);
                }
                return None;
            }
            other => out.push(other),
        }
    }
    None
}

/// Matches Python's `re.fullmatch(r"'((?:\\.|[^'\\])*)'(?:\s*#.*)?", value)`
/// and unescapes `\\` and `\'`.
fn parse_single_quoted_value(value: &str) -> Option<String> {
    let rest = value.strip_prefix('\'')?;
    let mut chars = rest.chars();
    let mut unescaped = String::with_capacity(rest.len());

    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                let escaped = chars.next()?;
                if escaped == '\\' || escaped == '\'' {
                    unescaped.push(escaped);
                } else {
                    unescaped.push('\\');
                    unescaped.push(escaped);
                }
            }
            '\'' => {
                let trailing = chars.as_str().trim_start();
                if trailing.is_empty() || trailing.starts_with('#') {
                    return Some(unescaped.trim().to_string());
                }
                return None;
            }
            other => unescaped.push(other),
        }
    }
    None
}

/// Expand `python-dotenv` POSIX variable templates (`${VAR}` and `${VAR:-default}`).
///
/// Earlier keys from the same `.env` file (`file_values`) override `process_env`,
/// matching `dotenv.main.resolve_variables(..., override=True)`.
fn expand_dotenv_variables(
    input: &str,
    file_values: &BTreeMap<String, String>,
    process_env: &BTreeMap<String, String>,
) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 2..];
        let Some(close) = after_open.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let expr = &after_open[..close];

        let parsed = if let Some((name, default)) = expr.split_once(":-") {
            if name.contains(':') {
                None
            } else {
                Some((name, Some(default)))
            }
        } else if expr.contains(':') {
            None
        } else {
            Some((expr, None))
        };

        if let Some((name, default)) = parsed {
            let resolved = file_values
                .get(name)
                .or_else(|| process_env.get(name))
                .map(String::as_str)
                .or(default)
                .unwrap_or("");
            out.push_str(resolved);
            rest = &after_open[close + 1..];
        } else {
            out.push_str(&rest[start..start + 2]);
            rest = after_open;
        }
    }

    out.push_str(rest);
    out
}

/// Format one canonical `KEY=value` line, single-quoting values with dotenv syntax.
pub fn format_env_assignment(key: &str, value: &str) -> Result<String, EnvError> {
    if key.trim().is_empty() || key.contains('=') || key.contains('\n') || key.contains('\r') {
        return Err(EnvError::InvalidKey);
    }
    if value.contains('\n') || value.contains('\r') {
        return Err(EnvError::ValueContainsLineBreak);
    }
    let needs_quotes = value.chars().any(|c| matches!(c, '\'' | '"' | '#' | '\\'));
    if needs_quotes {
        let escaped = value.replace('\\', "\\\\").replace('\'', "\\'");
        Ok(format!("{key}='{escaped}'"))
    } else {
        Ok(format!("{key}={value}"))
    }
}

/// Read one `.env` file via the lightweight line parser (lossy UTF-8 tolerant).
///
/// When `first_wins` is `true`, duplicate keys keep their first definition.
pub fn read_env_file_values(path: &Path, first_wins: bool) -> BTreeMap<String, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(_) => return BTreeMap::new(),
    };
    let text = String::from_utf8_lossy(&bytes);
    parse_env_str(&text, first_wins)
}

/// Parse `.env` text into a sorted map using the lightweight literal parser.
pub fn parse_env_str(content: &str, first_wins: bool) -> BTreeMap<String, String> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut values = BTreeMap::new();
    for line in content.lines() {
        let Some((key, value)) = parse_env_line(line) else {
            continue;
        };
        if first_wins && values.contains_key(&key) {
            continue;
        }
        values.insert(key, value);
    }
    values
}

/// Parse `.env` text with `python-dotenv` variable expansion (`${VAR}`, `${VAR:-default}`),
/// keeping `PULSESCRIBE_INPUT_DEVICE` strictly literal.
pub fn parse_dotenv_str(
    content: &str,
    process_env: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut values = BTreeMap::new();
    for line in content.lines() {
        let Some((key, raw_value)) = parse_dotenv_line(line) else {
            continue;
        };
        // Device names are literal identifiers, never dotenv interpolation templates.
        let value = if key == keys::PULSESCRIBE_INPUT_DEVICE {
            raw_value
        } else {
            expand_dotenv_variables(&raw_value, &values, process_env)
        };
        values.insert(key, value);
    }

    values
}

/// Read one `.env` file using dotenv expansion plus the literal input-device exception.
pub fn read_dotenv_values(
    path: &Path,
    process_env: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(_) => return BTreeMap::new(),
    };
    let text = String::from_utf8_lossy(&bytes);
    parse_dotenv_str(&text, process_env)
}

/// Collect `.env` values with precedence `local < user` and dotenv variable expansion.
pub fn collect_env_values(
    user_config_dir: &Path,
    local_env_path: Option<&Path>,
    process_env: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut merged = BTreeMap::new();
    if let Some(local_path) = local_env_path {
        if local_path.exists() {
            merged.extend(read_dotenv_values(local_path, process_env));
        }
    }
    let user_env = user_config_dir.join(".env");
    if user_env.exists() {
        merged.extend(read_dotenv_values(&user_env, process_env));
    }
    merged
}

/// Resolve effective environment values without mutating global process state.
///
/// Precedence:
/// - `override_existing == false` (startup): `process_env > user .env > local .env`
/// - `override_existing == true` (reload): `user .env > local .env > process_env`
///   for keys present in `.env` files, while unrelated process variables stay intact.
pub fn resolve_environment(
    process_env: &BTreeMap<String, String>,
    user_config_dir: &Path,
    local_env_path: Option<&Path>,
    override_existing: bool,
) -> BTreeMap<String, String> {
    let file_values = collect_env_values(user_config_dir, local_env_path, process_env);
    let mut resolved = process_env.clone();
    for (key, value) in file_values {
        if !override_existing && resolved.contains_key(&key) {
            continue;
        }
        resolved.insert(key, value);
    }
    resolved
}

/// Snapshot the current OS process environment, skipping entries whose key or value
/// is not valid UTF-8 instead of panicking.
pub fn current_process_env() -> BTreeMap<String, String> {
    snapshot_os_env(std::env::vars_os())
}

fn snapshot_os_env<I>(entries: I) -> BTreeMap<String, String>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    entries
        .into_iter()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect()
}

/// Apply `.env` updates in file order, then append new keys in update order:
/// - Uses `parse_dotenv_line` for assignment-key matching (including single-quoted keys
///   and `export` with tabs/spaces).
/// - Batch updates (`preserve_following_duplicates == false`) canonicalize assignments
///   and collapse matching duplicates.
/// - Single-setting saves (`preserve_following_duplicates == true`) preserve later
///   duplicates and leave unchanged formatting intact.
/// - Deletions (`None`) always remove every matching assignment.
pub fn apply_env_updates_to_lines(
    lines: &[String],
    updates: &[(String, Option<String>)],
    preserve_following_duplicates: bool,
) -> Result<(Vec<String>, bool), EnvError> {
    let update_map: HashMap<&str, Option<&str>> = updates
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_deref()))
        .collect();

    let mut handled_keys: HashSet<String> = HashSet::new();
    let mut new_lines: Vec<String> = Vec::with_capacity(lines.len() + updates.len());
    let mut changed = false;

    for (idx, line) in lines.iter().enumerate() {
        let candidate = if idx == 0 {
            line.strip_prefix('\u{feff}').unwrap_or(line.as_str())
        } else {
            line.as_str()
        };
        let Some((key, existing_value)) = parse_dotenv_line(candidate) else {
            new_lines.push(line.clone());
            continue;
        };
        let Some(&target_value) = update_map.get(key.as_str()) else {
            new_lines.push(line.clone());
            continue;
        };

        let is_duplicate = !handled_keys.insert(key.clone());
        let Some(value) = target_value else {
            changed = true;
            continue;
        };
        if is_duplicate && !preserve_following_duplicates {
            changed = true;
            continue;
        }

        if preserve_following_duplicates && (is_duplicate || existing_value == value) {
            new_lines.push(line.clone());
        } else {
            let canonical_line = format_env_assignment(&key, value)?;
            if line != &canonical_line {
                changed = true;
            }
            new_lines.push(canonical_line);
        }
    }

    let mut appended_keys: HashSet<&str> = HashSet::new();
    for (key, _) in updates {
        let Some(&Some(value)) = update_map.get(key.as_str()) else {
            continue;
        };
        if !handled_keys.contains(key.as_str()) && appended_keys.insert(key.as_str()) {
            new_lines.push(format_env_assignment(key, value)?);
            changed = true;
        }
    }

    Ok((new_lines, changed))
}

/// Serialize `.env` lines with trailing newline when non-empty.
pub fn render_env_lines(lines: &[String]) -> String {
    if lines.is_empty() {
        String::new()
    } else {
        let mut out = lines.join("\n");
        out.push('\n');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_bool_handles_truthy_falsy_and_invalid_values() {
        let cases = [
            (None, None),
            (Some(""), None),
            (Some("   "), None),
            (Some("1"), Some(true)),
            (Some("true"), Some(true)),
            (Some("TRUE"), Some(true)),
            (Some(" yes "), Some(true)),
            (Some("On"), Some(true)),
            (Some("0"), Some(false)),
            (Some("false"), Some(false)),
            (Some("FALSE"), Some(false)),
            (Some(" no "), Some(false)),
            (Some("Off"), Some(false)),
            (Some("maybe"), None),
            (Some("2"), None),
        ];

        for (input, expected) in cases {
            assert_eq!(parse_bool(input), expected, "input={input:?}");
        }
    }

    #[test]
    fn parse_env_line_handles_export_quotes_escapes_and_comments() {
        let cases: &[(&str, Option<(&str, &str)>)] = &[
            ("", None),
            ("   # comment", None),
            ("NO_EQUALS", None),
            ("=missing_key", None),
            ("KEY=value", Some(("KEY", "value"))),
            ("KEY=", Some(("KEY", ""))),
            ("  export MODE = local  ", Some(("MODE", "local"))),
            ("export MODE = \"local\" # keep", Some(("MODE", "local"))),
            ("export MODE = \"\" # keep", Some(("MODE", ""))),
            (
                "MIC='Bob\\'s #1 \"USB\" \\\\Mic' # inline",
                Some(("MIC", "Bob's #1 \"USB\" \\Mic")),
            ),
            ("HASH_NO_SPACE=abc#def", Some(("HASH_NO_SPACE", "abc#def"))),
            (
                "HASH_WITH_SPACE=abc # trailing comment",
                Some(("HASH_WITH_SPACE", "abc")),
            ),
            (
                "QUOTED_HASH=\"abc # kept\" # trailing",
                Some(("QUOTED_HASH", "abc # kept")),
            ),
        ];

        for &(input, expected) in cases {
            let expected = expected.map(|(k, v)| (k.to_string(), v.to_string()));
            assert_eq!(parse_env_line(input), expected, "input={input:?}");
        }
    }

    #[test]
    fn apply_env_updates_preserves_formatting_duplicates_and_order() {
        struct Case<'a> {
            name: &'a str,
            lines: &'a [&'a str],
            updates: &'a [(&'a str, Option<&'a str>)],
            preserve_following_duplicates: bool,
            expected_lines: &'a [&'a str],
            expected_changed: bool,
        }

        let cases = [
            Case {
                name: "single-unchanged-preserves-format-and-dup",
                lines: &["export MODE = \"local\" # keep", "MODE=legacy"],
                updates: &[("MODE", Some("local"))],
                preserve_following_duplicates: true,
                expected_lines: &["export MODE = \"local\" # keep", "MODE=legacy"],
                expected_changed: false,
            },
            Case {
                name: "batch-unchanged-canonicalizes-and-dedupes",
                lines: &["export MODE = \"local\" # keep", "MODE=legacy"],
                updates: &[("MODE", Some("local"))],
                preserve_following_duplicates: false,
                expected_lines: &["MODE=local"],
                expected_changed: true,
            },
            Case {
                name: "single-changed-updates-first-keeps-dup",
                lines: &["export MODE = \"old\"", "# keep", "MODE=legacy"],
                updates: &[("MODE", Some("local"))],
                preserve_following_duplicates: true,
                expected_lines: &["MODE=local", "# keep", "MODE=legacy"],
                expected_changed: true,
            },
            Case {
                name: "batch-changed-collapses-dup",
                lines: &["export MODE = \"old\"", "# keep", "MODE=legacy"],
                updates: &[("MODE", Some("local"))],
                preserve_following_duplicates: false,
                expected_lines: &["MODE=local", "# keep"],
                expected_changed: true,
            },
            Case {
                name: "single-empty-value-not-deletion",
                lines: &["MODE=old", "MODE=legacy"],
                updates: &[("MODE", Some(""))],
                preserve_following_duplicates: true,
                expected_lines: &["MODE=", "MODE=legacy"],
                expected_changed: true,
            },
            Case {
                name: "batch-deletion-removes-all-matching",
                lines: &[
                    "# keep",
                    "MODE=old",
                    "MODE=legacy",
                    "OTHER=first",
                    "OTHER=second",
                ],
                updates: &[("MODE", None)],
                preserve_following_duplicates: false,
                expected_lines: &["# keep", "OTHER=first", "OTHER=second"],
                expected_changed: true,
            },
            Case {
                name: "batch-absent-deletion-is-noop",
                lines: &["# keep", "OTHER=first"],
                updates: &[("MODE", None)],
                preserve_following_duplicates: false,
                expected_lines: &["# keep", "OTHER=first"],
                expected_changed: false,
            },
            Case {
                name: "batch-append-empty-value",
                lines: &["# keep", "OTHER=value"],
                updates: &[("MODE", Some(""))],
                preserve_following_duplicates: false,
                expected_lines: &["# keep", "OTHER=value", "MODE="],
                expected_changed: true,
            },
            Case {
                name: "batch-multi-key-order",
                lines: &["PULSESCRIBE_HOTKEY=f18", "PULSESCRIBE_HOLD_HOTKEY=fn"],
                updates: &[
                    ("PULSESCRIBE_TOGGLE_HOTKEY", Some("f19")),
                    ("PULSESCRIBE_HOTKEY", None),
                    ("PULSESCRIBE_HOTKEY_MODE", None),
                ],
                preserve_following_duplicates: false,
                expected_lines: &[
                    "PULSESCRIBE_HOLD_HOTKEY=fn",
                    "PULSESCRIBE_TOGGLE_HOTKEY=f19",
                ],
                expected_changed: true,
            },
            Case {
                name: "quoted-key-deletion",
                lines: &["'OPENAI_API_KEY'=secret", "OTHER=1"],
                updates: &[("OPENAI_API_KEY", None)],
                preserve_following_duplicates: false,
                expected_lines: &["OTHER=1"],
                expected_changed: true,
            },
            Case {
                name: "quoted-key-replacement",
                lines: &["'OPENAI_API_KEY'=old"],
                updates: &[("OPENAI_API_KEY", Some("new"))],
                preserve_following_duplicates: false,
                expected_lines: &["OPENAI_API_KEY=new"],
                expected_changed: true,
            },
            Case {
                name: "quoted-key-single-unchanged",
                lines: &["'OPENAI_API_KEY'=same"],
                updates: &[("OPENAI_API_KEY", Some("same"))],
                preserve_following_duplicates: true,
                expected_lines: &["'OPENAI_API_KEY'=same"],
                expected_changed: false,
            },
            Case {
                name: "export-tab-key-replacement",
                lines: &["export\tMODE=old"],
                updates: &[("MODE", Some("local"))],
                preserve_following_duplicates: false,
                expected_lines: &["MODE=local"],
                expected_changed: true,
            },
        ];

        for case in cases {
            let lines: Vec<String> = case.lines.iter().map(|s| (*s).to_string()).collect();
            let updates: Vec<(String, Option<String>)> = case
                .updates
                .iter()
                .map(|(k, v)| ((*k).to_string(), v.map(ToOwned::to_owned)))
                .collect();
            let (actual_lines, actual_changed) =
                apply_env_updates_to_lines(&lines, &updates, case.preserve_following_duplicates)
                    .unwrap_or_else(|err| panic!("case '{}' failed: {err}", case.name));
            let expected_lines: Vec<String> = case
                .expected_lines
                .iter()
                .map(|s| (*s).to_string())
                .collect();
            assert_eq!(actual_lines, expected_lines, "case '{}'", case.name);
            assert_eq!(
                actual_changed, case.expected_changed,
                "changed flag mismatch for case '{}'",
                case.name
            );
        }
    }

    #[test]
    fn parse_dotenv_str_resolves_variables_precedence_and_literal_input_device() {
        let process_env = BTreeMap::from([
            ("BASE".to_string(), "from-proc-base".to_string()),
            (
                "PULSESCRIBE_TEST_PROC_VAR".to_string(),
                "from-proc".to_string(),
            ),
        ]);
        let content = concat!(
            "BASE=actual-key\n",
            "GROQ_API_KEY=${BASE}\n",
            "CHAINED=${GROQ_API_KEY}-suffix\n",
            "FROM_PROC=${PULSESCRIBE_TEST_PROC_VAR}\n",
            "WITH_DEFAULT=${PULSESCRIBE_TEST_UNSET:-fallback}\n",
            "UNSET_PLAIN=${PULSESCRIBE_TEST_UNSET}\n",
            "SINGLE_EXP='${BASE}'\n",
            "DOUBLE_EXP=\"${BASE}\"\n",
            "BARE_DOLLAR=$BASE\n",
            "'QUOTED_KEY'=quoted-val\n",
            "PULSESCRIBE_APP_CONTEXTS={\"Slack\": \"chat\"}\n",
            "JSON_WITH_COMMENT={\"a\": \"b\"} # comment\n",
            "UNQUOTED_APOSTROPHE=Bob's Mic # comment\n",
            "PULSESCRIBE_INPUT_DEVICE=USB ${PULSESCRIBE_TEST_PROC_VAR}\n",
        );

        let expected = BTreeMap::from([
            ("BARE_DOLLAR".to_string(), "$BASE".to_string()),
            ("BASE".to_string(), "actual-key".to_string()),
            ("CHAINED".to_string(), "actual-key-suffix".to_string()),
            ("DOUBLE_EXP".to_string(), "actual-key".to_string()),
            ("FROM_PROC".to_string(), "from-proc".to_string()),
            ("GROQ_API_KEY".to_string(), "actual-key".to_string()),
            (
                "JSON_WITH_COMMENT".to_string(),
                "{\"a\": \"b\"}".to_string(),
            ),
            (
                "PULSESCRIBE_APP_CONTEXTS".to_string(),
                "{\"Slack\": \"chat\"}".to_string(),
            ),
            (
                "PULSESCRIBE_INPUT_DEVICE".to_string(),
                "USB ${PULSESCRIBE_TEST_PROC_VAR}".to_string(),
            ),
            ("QUOTED_KEY".to_string(), "quoted-val".to_string()),
            ("SINGLE_EXP".to_string(), "actual-key".to_string()),
            ("UNQUOTED_APOSTROPHE".to_string(), "Bob's Mic".to_string()),
            ("UNSET_PLAIN".to_string(), String::new()),
            ("WITH_DEFAULT".to_string(), "fallback".to_string()),
        ]);

        assert_eq!(parse_dotenv_str(content, &process_env), expected);
    }

    #[test]
    fn precedence_is_process_gt_user_gt_local_on_startup_and_files_win_on_reload() {
        let root = tempfile::tempdir().unwrap();
        let user_dir = root.path().join("user");
        fs::create_dir_all(&user_dir).unwrap();
        let local_env = root.path().join("local.env");

        fs::write(&local_env, "A=local\nB=local\nC=local\n").unwrap();
        fs::write(user_dir.join(".env"), "B=user\nC=user\n").unwrap();

        let mut process = BTreeMap::new();
        process.insert("C".to_string(), "process".to_string());
        process.insert("UNRELATED".to_string(), "keep".to_string());

        let startup = resolve_environment(&process, &user_dir, Some(&local_env), false);
        assert_eq!(startup.get("A").map(String::as_str), Some("local"));
        assert_eq!(startup.get("B").map(String::as_str), Some("user"));
        assert_eq!(startup.get("C").map(String::as_str), Some("process"));
        assert_eq!(startup.get("UNRELATED").map(String::as_str), Some("keep"));

        let reload = resolve_environment(&process, &user_dir, Some(&local_env), true);
        assert_eq!(reload.get("A").map(String::as_str), Some("local"));
        assert_eq!(reload.get("B").map(String::as_str), Some("user"));
        assert_eq!(reload.get("C").map(String::as_str), Some("user"));
        assert_eq!(reload.get("UNRELATED").map(String::as_str), Some("keep"));
    }

    #[test]
    fn format_env_assignment_rejects_line_breaks_and_quotes_specials() {
        assert_eq!(
            format_env_assignment(keys::PULSESCRIBE_MODE, "local").unwrap(),
            "PULSESCRIBE_MODE=local"
        );
        assert_eq!(
            format_env_assignment("MIC", "Bob's #1 \"USB\" \\Mic").unwrap(),
            "MIC='Bob\\'s #1 \"USB\" \\\\Mic'"
        );
        assert_eq!(
            format_env_assignment("MIC", "line1\nline2"),
            Err(EnvError::ValueContainsLineBreak)
        );
        assert_eq!(
            format_env_assignment("MIC", "line1\rline2"),
            Err(EnvError::ValueContainsLineBreak)
        );
        assert_eq!(
            format_env_assignment("BAD=KEY", "val"),
            Err(EnvError::InvalidKey)
        );
        assert_eq!(
            format_env_assignment("   ", "val"),
            Err(EnvError::InvalidKey)
        );
    }

    #[test]
    fn duplicate_keys_in_updates_use_last_effective_value() {
        let lines = vec!["EXISTING=old".to_string()];
        let updates = vec![
            ("NEW_A".to_string(), Some("first".to_string())),
            ("NEW_A".to_string(), Some("second".to_string())),
            ("NEW_B".to_string(), Some("temp".to_string())),
            ("NEW_B".to_string(), None),
        ];
        let (out, changed) = apply_env_updates_to_lines(&lines, &updates, false).unwrap();
        assert!(changed);
        assert_eq!(out, vec!["EXISTING=old", "NEW_A=second"]);
    }

    #[test]
    fn literal_input_device_survives_export_tab_and_quoted_key_without_expansion() {
        let process_env = BTreeMap::from([("HOME".to_string(), "/Users/tester".to_string())]);

        let export_tab = parse_dotenv_str(
            "export\tPULSESCRIBE_INPUT_DEVICE=Mic ($HOME)\nOTHER=${HOME}\n",
            &process_env,
        );
        assert_eq!(
            export_tab
                .get(keys::PULSESCRIBE_INPUT_DEVICE)
                .map(String::as_str),
            Some("Mic ($HOME)")
        );
        assert_eq!(
            export_tab.get("OTHER").map(String::as_str),
            Some("/Users/tester")
        );

        let quoted_key = parse_dotenv_str("'PULSESCRIBE_INPUT_DEVICE'=Mic ($HOME)\n", &process_env);
        assert_eq!(
            quoted_key
                .get(keys::PULSESCRIBE_INPUT_DEVICE)
                .map(String::as_str),
            Some("Mic ($HOME)")
        );

        let braced_export_tab = parse_dotenv_str(
            "export\tPULSESCRIBE_INPUT_DEVICE=Mic (${HOME})\n",
            &process_env,
        );
        assert_eq!(
            braced_export_tab
                .get(keys::PULSESCRIBE_INPUT_DEVICE)
                .map(String::as_str),
            Some("Mic (${HOME})")
        );

        let braced_quoted_key =
            parse_dotenv_str("'PULSESCRIBE_INPUT_DEVICE'=Mic (${HOME})\n", &process_env);
        assert_eq!(
            braced_quoted_key
                .get(keys::PULSESCRIBE_INPUT_DEVICE)
                .map(String::as_str),
            Some("Mic (${HOME})")
        );
    }

    #[test]
    fn utf8_bom_on_first_line_is_stripped_when_parsing_and_updating() {
        let process_env = BTreeMap::new();
        let bom_content = "\u{feff}PULSESCRIBE_MODE=local\nPULSESCRIBE_REFINE=true\n";

        let dotenv_parsed = parse_dotenv_str(bom_content, &process_env);
        assert_eq!(
            dotenv_parsed
                .get(keys::PULSESCRIBE_MODE)
                .map(String::as_str),
            Some("local")
        );
        assert_eq!(
            dotenv_parsed
                .get(keys::PULSESCRIBE_REFINE)
                .map(String::as_str),
            Some("true")
        );

        let literal_parsed = parse_env_str(bom_content, true);
        assert_eq!(
            literal_parsed
                .get(keys::PULSESCRIBE_MODE)
                .map(String::as_str),
            Some("local")
        );

        let lines = vec![
            "\u{feff}PULSESCRIBE_MODE=deepgram".to_string(),
            "PULSESCRIBE_REFINE=false".to_string(),
        ];
        let (updated, changed) = apply_env_updates_to_lines(
            &lines,
            &[(
                keys::PULSESCRIBE_MODE.to_string(),
                Some("local".to_string()),
            )],
            false,
        )
        .unwrap();
        assert!(changed);
        assert_eq!(
            updated,
            vec!["PULSESCRIBE_MODE=local", "PULSESCRIBE_REFINE=false"]
        );

        let (deleted, del_changed) = apply_env_updates_to_lines(
            &lines,
            &[(keys::PULSESCRIBE_MODE.to_string(), None)],
            false,
        )
        .unwrap();
        assert!(del_changed);
        assert_eq!(deleted, vec!["PULSESCRIBE_REFINE=false"]);
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_os_env_skips_non_utf8_entries_without_panicking() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let bad_bytes = OsStr::from_bytes(b"bad\xffvalue").to_os_string();
        let bad_key = OsStr::from_bytes(b"BAD_\xff_KEY").to_os_string();
        let entries = vec![
            (OsString::from("VALID"), OsString::from("ok")),
            (OsString::from("BAD_VAL"), bad_bytes),
            (bad_key, OsString::from("ignored")),
        ];

        let snapshot = snapshot_os_env(entries);
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot.get("VALID").map(String::as_str), Some("ok"));
    }
}

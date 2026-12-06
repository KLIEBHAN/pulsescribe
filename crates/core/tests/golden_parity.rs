use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use pulsescribe_core::daemon_status_feedback::infer_daemon_status_error;
use pulsescribe_core::env::{
    apply_env_updates_to_lines, parse_bool, parse_dotenv_str, parse_env_line,
};
use pulsescribe_core::vocabulary::parse_vocabulary_text;
use serde::Deserialize;
use serde_json::{Map, Value};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CoreContracts {
    parse_bool: Vec<ParseBoolCase>,
    parse_env_line: Vec<ParseEnvLineCase>,
    env_updates: Vec<EnvUpdateCase>,
    dotenv_resolve: DotenvResolveCase,
    vocabulary_parse_text: Vec<VocabParseCase>,
    daemon_status_infer_error: Vec<InferErrorCase>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InferErrorCase {
    input: Option<String>,
    expected_code: Option<String>,
    expected_detail: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct VocabParseCase {
    name: String,
    input: String,
    expected_data: Map<String, Value>,
    expected_issues: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DotenvResolveCase {
    process_env: BTreeMap<String, String>,
    content: String,
    expected: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ParseBoolCase {
    input: Option<String>,
    expected: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ParseEnvLineCase {
    input: String,
    key: Option<String>,
    value: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvUpdateCase {
    name: String,
    lines: Vec<String>,
    updates: Vec<(String, Option<String>)>,
    preserve_following_duplicates: bool,
    expected_lines: Vec<String>,
    expected_changed: bool,
}

fn load_contracts() -> CoreContracts {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/core_contracts.json");
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    serde_json::from_str(&raw).expect("valid core_contracts.json")
}

#[test]
fn env_contracts_match_python_golden_fixture() {
    let contracts = load_contracts();

    for case in &contracts.parse_bool {
        assert_eq!(
            parse_bool(case.input.as_deref()),
            case.expected,
            "parse_bool mismatch for {:?}",
            case.input
        );
    }

    for case in &contracts.parse_env_line {
        let expected = match (&case.key, &case.value) {
            (Some(k), Some(v)) => Some((k.clone(), v.clone())),
            (None, None) => None,
            other => panic!("unexpected half-null fixture entry: {other:?}"),
        };
        assert_eq!(
            parse_env_line(&case.input),
            expected,
            "parse_env_line mismatch for {:?}",
            case.input
        );
    }

    for case in &contracts.env_updates {
        let (actual_lines, actual_changed) = apply_env_updates_to_lines(
            &case.lines,
            &case.updates,
            case.preserve_following_duplicates,
        )
        .unwrap_or_else(|err| panic!("case '{}' failed: {err}", case.name));
        assert_eq!(actual_lines, case.expected_lines, "case '{}'", case.name);
        assert_eq!(
            actual_changed, case.expected_changed,
            "changed flag mismatch for case '{}'",
            case.name
        );
    }

    let resolved = parse_dotenv_str(
        &contracts.dotenv_resolve.content,
        &contracts.dotenv_resolve.process_env,
    );
    assert_eq!(resolved, contracts.dotenv_resolve.expected);
}

#[test]
fn vocabulary_parse_matches_python_golden_fixture() {
    let contracts = load_contracts();

    for case in &contracts.vocabulary_parse_text {
        let (actual_data, actual_issues) = parse_vocabulary_text(&case.input);
        assert_eq!(actual_data, case.expected_data, "case '{}'", case.name);
        assert_eq!(actual_issues, case.expected_issues, "case '{}'", case.name);
    }
}

#[test]
fn daemon_error_inference_matches_python_golden_fixture() {
    let contracts = load_contracts();

    for case in &contracts.daemon_status_infer_error {
        let inferred = infer_daemon_status_error(case.input.as_deref());
        assert_eq!(
            inferred.as_ref().map(|e| e.code.as_str()),
            case.expected_code.as_deref(),
            "infer_error code mismatch for {:?}",
            case.input
        );
        assert_eq!(
            inferred.and_then(|e| e.detail),
            case.expected_detail,
            "infer_error detail mismatch for {:?}",
            case.input
        );
    }
}

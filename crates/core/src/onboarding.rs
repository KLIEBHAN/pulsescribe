//! Onboarding state machine types and navigation helpers.
//!
//! Mirrors `utils/onboarding.py`.

use serde::{Deserialize, Serialize};

/// Setup path chosen in the first-run onboarding wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnboardingChoice {
    Fast,
    Private,
    Advanced,
}

impl OnboardingChoice {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Private => "private",
            Self::Advanced => "advanced",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "fast" => Some(Self::Fast),
            "private" => Some(Self::Private),
            "advanced" => Some(Self::Advanced),
            _ => None,
        }
    }
}

/// Persisted wizard step matching `utils.onboarding.OnboardingStep`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnboardingStep {
    ChooseGoal,
    Permissions,
    Hotkey,
    TestDictation,
    CheatSheet,
    Done,
}

impl OnboardingStep {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ChooseGoal => "choose_goal",
            Self::Permissions => "permissions",
            Self::Hotkey => "hotkey",
            Self::TestDictation => "test_dictation",
            Self::CheatSheet => "cheat_sheet",
            Self::Done => "done",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "choose_goal" => Some(Self::ChooseGoal),
            "permissions" => Some(Self::Permissions),
            "hotkey" => Some(Self::Hotkey),
            "test_dictation" => Some(Self::TestDictation),
            "cheat_sheet" => Some(Self::CheatSheet),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

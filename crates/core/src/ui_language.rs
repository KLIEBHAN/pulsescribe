//! Resolved interface language of the desktop app.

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

//! German labels and hints for daemon states, shared by the menu bar and the overlay.
//!
//! The settings window has its own copy in `apps/desktop/ui/i18n.js`.

use crate::daemon_status_feedback::{PRO_LICENSE_INVALID, PRO_QUOTA_EXHAUSTED};
use crate::overlay_feedback::SAVING_AUDIO;
use crate::state::{AppState, DaemonErrorCode, DaemonStatusError};
use crate::transcript_delivery::{
    RefineFailure, AUDIO_COPIED, AUDIO_COPY_FAILED, AUDIO_INTERRUPTED, AUDIO_PASTED,
    AUDIO_PASTE_FAILED_MACOS, AUDIO_PASTE_FAILED_OTHER, COPIED, COPY_FAILED, PASTE_FAILED_MACOS,
    PASTE_FAILED_OTHER, TEST_COMPLETE,
};

/// Status label for a daemon state and its English status detail.
pub fn label(state: AppState, detail: Option<&str>, error: Option<&DaemonStatusError>) -> String {
    let effective_detail = detail
        .or_else(|| error.and_then(|err| err.detail.as_deref()))
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(text) = delivery_label(state, effective_detail) {
        return text.to_owned();
    }
    if let Some((label, _)) = refine_failure(state, effective_detail) {
        return label;
    }
    if let Some((pro_label, _)) = pro_error(effective_detail) {
        return pro_label.to_owned();
    }

    if let Some(err) = error {
        if let Some(text) = error_code_label(err.code) {
            return text.to_owned();
        }
    }

    if let Some(raw) = effective_detail {
        if let Some(text) = download_label(raw) {
            return text;
        }
    }

    match state {
        AppState::Idle => "Bereit zum Diktieren",
        AppState::Loading => "Transkription wird vorbereitet",
        AppState::Listening => "Höre zu",
        AppState::Recording => "Aufnahme läuft — jetzt sprechen",
        AppState::Transcribing => "Transkribiere",
        AppState::Refining => "Bearbeite Text",
        AppState::Done => "Transkript eingefügt",
        AppState::NoSpeech => "Keine Sprache erkannt",
        AppState::Error => "Etwas ist schiefgelaufen",
    }
    .to_owned()
}

/// Guidance shown below [`label`].
pub fn hint(state: AppState, detail: Option<&str>, error: Option<&DaemonStatusError>) -> String {
    let effective_detail = detail
        .or_else(|| error.and_then(|err| err.detail.as_deref()))
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(text) = delivery_hint(state, effective_detail) {
        return text.to_owned();
    }
    if let Some((_, hint)) = refine_failure(state, effective_detail) {
        return hint.to_owned();
    }
    if let Some((_, pro_hint)) = pro_error(effective_detail) {
        return pro_hint.to_owned();
    }

    if let Some(err) = error {
        let mapped = match err.code {
            DaemonErrorCode::MissingApiKey => {
                Some("API-Schlüssel in den Einstellungen hinterlegen und erneut versuchen.")
            }
            DaemonErrorCode::Busy => {
                Some("Kurz warten, bis der laufende Vorgang abgeschlossen ist.")
            }
            DaemonErrorCode::Timeout => {
                Some("PulseScribe ist gleich wieder bereit. Bei Wiederholung Diagnose prüfen.")
            }
            DaemonErrorCode::InvalidProvider => {
                Some("Unterstützten Anbieter in den Einstellungen auswählen.")
            }
            DaemonErrorCode::InputMonitoring | DaemonErrorCode::AccessibilityPermission => {
                Some("Fehlende Berechtigung im Einrichtungsassistenten erteilen.")
            }
            DaemonErrorCode::MicrophonePermission => {
                Some("Mikrofonzugriff in den Systemeinstellungen erlauben.")
            }
            DaemonErrorCode::MicrophoneUnavailable => {
                Some("Mikrofonzugriff und gewähltes Eingabegerät prüfen.")
            }
            DaemonErrorCode::Connection => {
                Some("Internetverbindung oder Anbieterstatus prüfen und erneut versuchen.")
            }
            DaemonErrorCode::MissingDependency => Some(
                "Fehlende Komponente installieren oder Anbieter in den Einstellungen wechseln.",
            ),
            DaemonErrorCode::Unknown => None,
        };
        if let Some(text) = mapped {
            return text.to_owned();
        }
    }

    match state {
        AppState::Idle => "Tastenkürzel nutzen, um ein Diktat zu starten.",
        AppState::Loading => "Erster Start oder Anbieterwechsel kann einen Moment dauern.",
        AppState::Listening => "Jetzt sprechen oder Halten-Taste zum Abbrechen loslassen.",
        AppState::Recording => "Taste loslassen oder Umschalten-Kürzel zum Beenden drücken.",
        AppState::Transcribing => "PulseScribe wandelt deine Sprache in Text um.",
        AppState::Refining => "PulseScribe optimiert Zeichensetzung und Formatierung.",
        AppState::Done => "Bereit für das nächste Diktat.",
        AppState::NoSpeech => "Erneut versuchen und nach dem Signal kurz sprechen.",
        AppState::Error => "Erneut versuchen oder Diagnose in den Einstellungen öffnen.",
    }
    .to_owned()
}

/// German counterpart of `daemon_status_feedback::error_code_label`.
pub const fn error_code_label(code: DaemonErrorCode) -> Option<&'static str> {
    match code {
        DaemonErrorCode::MissingApiKey => Some("API-Schlüssel fehlt"),
        DaemonErrorCode::Busy => Some("PulseScribe ist beschäftigt"),
        DaemonErrorCode::Timeout => Some("Zeitüberschreitung bei Transkription"),
        DaemonErrorCode::InvalidProvider => Some("Ungültige Anbieter-Einstellung"),
        DaemonErrorCode::InputMonitoring => Some("Eingabeüberwachung erforderlich"),
        DaemonErrorCode::AccessibilityPermission => Some("Bedienungshilfen erforderlich"),
        DaemonErrorCode::MicrophonePermission => Some("Mikrofonzugriff erforderlich"),
        DaemonErrorCode::MicrophoneUnavailable => Some("Mikrofon nicht verfügbar"),
        DaemonErrorCode::Connection => Some("Transkriptionsdienst nicht erreichbar"),
        DaemonErrorCode::MissingDependency => Some("Fehlende Abhängigkeit"),
        DaemonErrorCode::Unknown => None,
    }
}

/// `"Downloading x"` / `"Loading x"` progress details.
pub(crate) fn download_label(detail: &str) -> Option<String> {
    let model = detail
        .strip_prefix("Downloading ")
        .or_else(|| detail.strip_prefix("Loading "))?;
    Some(format!("Lade {model}"))
}

pub(crate) fn delivery_label(state: AppState, detail: Option<&str>) -> Option<&'static str> {
    let raw = detail?;
    match state {
        AppState::Transcribing if raw == SAVING_AUDIO => Some("Speichere Audiodatei"),
        AppState::Done => {
            if raw.starts_with(AUDIO_PASTED) {
                Some("Audiodatei eingefügt")
            } else if raw.starts_with(AUDIO_COPIED) {
                Some("Audiodatei in Zwischenablage kopiert")
            } else if raw.starts_with(COPIED) {
                Some("In Zwischenablage kopiert")
            } else if raw.starts_with(TEST_COMPLETE) {
                Some("Test abgeschlossen")
            } else {
                None
            }
        }
        AppState::Error => {
            if raw == PASTE_FAILED_MACOS {
                Some("Kopiert — ⌘V drücken")
            } else if raw == PASTE_FAILED_OTHER {
                Some("Kopiert — Strg+V drücken")
            } else if raw == AUDIO_PASTE_FAILED_MACOS {
                Some("Audio kopiert — ⌘V drücken")
            } else if raw == AUDIO_PASTE_FAILED_OTHER {
                Some("Audio kopiert — Strg+V drücken")
            } else if raw == COPY_FAILED {
                Some("Kopieren fehlgeschlagen — Letztes Transkript kopieren")
            } else if raw == AUDIO_COPY_FAILED {
                Some("Audiodatei konnte nicht kopiert werden")
            } else if raw == AUDIO_INTERRUPTED {
                Some("Aufnahme unterbrochen — Audio kopiert")
            } else {
                None
            }
        }
        _ => None,
    }
}

/// German counterpart of the English loading label from `build_daemon_status_label`.
pub(crate) fn loading_label(label: &str) -> String {
    let known = match label {
        "Preparing transcription" => "Transkription wird vorbereitet",
        "Starting up PulseScribe" => "PulseScribe startet",
        "Warming up local model" => "Lokales Modell wird vorbereitet",
        "Preparing microphone" => "Mikrofon wird vorbereitet",
        "Connecting to transcription service" => "Verbinde mit Transkriptionsdienst",
        other => return download_label(other).unwrap_or_else(|| other.to_owned()),
    };
    known.to_owned()
}

fn delivery_hint(state: AppState, detail: Option<&str>) -> Option<&'static str> {
    if state != AppState::Error {
        return None;
    }
    let raw = detail?;
    if raw == PASTE_FAILED_MACOS || raw == PASTE_FAILED_OTHER {
        Some("Manuell einfügen oder „Letztes Transkript kopieren“ wählen.")
    } else if raw == AUDIO_PASTE_FAILED_MACOS || raw == AUDIO_PASTE_FAILED_OTHER {
        Some("Manuell einfügen; die Audiodatei bleibt in der Zwischenablage.")
    } else if raw == COPY_FAILED {
        Some("Im Menü „Letztes Transkript kopieren“ wählen, um es erneut zu versuchen.")
    } else if raw == AUDIO_COPY_FAILED {
        Some("Erneut aufnehmen, um die Audiodatei in die Zwischenablage zu kopieren.")
    } else if raw == AUDIO_INTERRUPTED {
        Some("Alles bis zur Unterbrechung liegt in der Zwischenablage; manuell einfügen.")
    } else {
        None
    }
}

/// German label and hint when the refine model failed for a recording.
fn refine_failure(state: AppState, detail: Option<&str>) -> Option<(String, &'static str)> {
    let (outcome, failure) = match state {
        AppState::Done => (
            "Ohne KI transkribiert",
            RefineFailure::from_transcribed_status(detail?)?,
        ),
        AppState::Error => (
            "Audio kopiert",
            RefineFailure::from_audio_copied_status(detail?)?,
        ),
        _ => return None,
    };
    let (reason, hint) = refine_failure_text(failure);
    Some((format!("{outcome}: {reason}"), hint))
}

/// Reason and hint for a [`RefineFailure`].
pub(crate) const fn refine_failure_text(failure: RefineFailure) -> (&'static str, &'static str) {
    match failure {
        RefineFailure::Unreachable => (
            "Server nicht erreichbar",
            "Netzwerkverbindung zum Nachbearbeitungs-Server prüfen.",
        ),
        RefineFailure::TimedOut => (
            "Server zu langsam",
            "Der Nachbearbeitungs-Server hat zu lange gebraucht. Später erneut versuchen.",
        ),
        RefineFailure::KeyRejected => (
            "API-Schlüssel abgelehnt",
            "Schlüssel des Nachbearbeitungs-Servers in den Einstellungen prüfen.",
        ),
        RefineFailure::LimitReached => (
            "Nutzungslimit erreicht",
            "Das Limit des KI-Modells ist erreicht. Später erneut versuchen.",
        ),
        RefineFailure::RecordingRejected => (
            "Modell lehnt Aufnahme ab",
            "Das Modell muss Audio und den Reasoning Effort unterstützen. Server-URL prüfen.",
        ),
        RefineFailure::NoAnswer => (
            "keine brauchbare Antwort",
            "Das Modell hat abgelehnt oder abgebrochen. Erneut aufnehmen.",
        ),
        RefineFailure::NotConfigured => (
            "Einrichtung unvollständig",
            "Anbieter, Server-URL und Modell in den Einstellungen festlegen.",
        ),
        RefineFailure::Unexpected => (
            "unerwarteter Fehler",
            "Erneut versuchen. Details stehen im Log.",
        ),
    }
}

/// German label and hint for a PulseScribe Pro error detail.
pub fn pro_error(detail: Option<&str>) -> Option<(&'static str, &'static str)> {
    match detail? {
        PRO_LICENSE_INVALID => Some((
            "PulseScribe-Pro-Lizenz ungültig oder Abo beendet",
            "Lizenzschlüssel in den Einstellungen prüfen oder PulseScribe Pro verlängern.",
        )),
        PRO_QUOTA_EXHAUSTED => Some((
            "Monatskontingent von PulseScribe Pro aufgebraucht",
            "Kontingent wird nächsten Monat zurückgesetzt. Bis dahin Anbieter wechseln.",
        )),
        _ => None,
    }
}

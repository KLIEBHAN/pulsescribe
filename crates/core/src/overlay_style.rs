//! Shared visual constants, colors, shimmer track geometry, and layout for the macOS and Windows
//! recording overlays.
//!
//! The overlay is a card of fixed width. Its status row sits at the bottom edge in every state and
//! never moves; live text or an error message is placed above it and lets the card grow upwards.

use serde::{Deserialize, Serialize};

use crate::animation::{BAR_COUNT, BAR_GAP, BAR_WIDTH};

pub const OVERLAY_WIDTH: f64 = 440.0;
pub const OVERLAY_CORNER_RADIUS: f64 = 12.0;
pub const OVERLAY_PADDING_H: f64 = 16.0;
pub const OVERLAY_GAP: f64 = 10.0;

pub const STATUS_ROW_HEIGHT: f64 = 44.0;
pub const STATUS_ICON_SIZE: f64 = 16.0;

/// Text above the status row.
pub const BODY_WIDTH: f64 = OVERLAY_WIDTH - 2.0 * OVERLAY_PADDING_H;
pub const BODY_PADDING_TOP: f64 = 13.0;
pub const BODY_PADDING_BOTTOM: f64 = 12.0;
pub const BODY_FONT_SIZE: f64 = 15.0;
pub const LIVE_TEXT_LINES: usize = 3;
pub const LIVE_TEXT_LINE_HEIGHT: f64 = 22.0;

pub const BACKGROUND_COLOR: &str = "#161616";
pub const BORDER_COLOR: &str = "#373737";
pub const DIVIDER_COLOR: &str = "#2b2b2b";
pub const TEXT_COLOR: &str = "#ececec";
pub const MUTED_TEXT_COLOR: &str = "#a3a3a3";

pub const TEXT_FONT_SIZE: f64 = 13.0;
pub const META_FONT_SIZE: f64 = 12.5;

pub const BUTTON_HEIGHT: f64 = 28.0;
pub const BUTTON_PADDING_H: f64 = 11.0;
pub const BUTTON_CORNER_RADIUS: f64 = 8.0;
pub const BUTTON_COLOR: &str = "#343434";
pub const BUTTON_TEXT_COLOR: &str = "#ffffff";
/// Clickable square around the `×`; reaches into the padding so that the glyph aligns with it.
pub const DISMISS_SIZE: f64 = 28.0;
const DISMISS_OUTSET: f64 = 6.0;

pub const BAR_AREA_WIDTH: f64 = (BAR_COUNT as f64) * BAR_WIDTH + ((BAR_COUNT - 1) as f64) * BAR_GAP;
pub const LINE_HEIGHT: f64 = 3.0;

pub const PHASE_STEP_GAP: f64 = 3.0;
pub const PHASE_STEP_WIDTH: f64 = (BAR_AREA_WIDTH - PHASE_STEP_GAP) / 2.0;

pub const SHIMMER_BAND_WIDTH: f64 = 22.0;
pub const SHIMMER_PERIOD_SECONDS: f64 = 1.4;
pub const SHIMMER_HIGHLIGHT_COLOR: &str = "#f4f4f4";
pub const SHIMMER_ACTIVE_STEP_COLOR: &str = "#8a8a8a";
pub const SHIMMER_MAX_FPS: u32 = 30;

/// What the meter on the right of the status row shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayBarMode {
    #[default]
    None,
    /// Audio-driven traveling wave during `RECORDING`.
    Level,
    /// Low static/level-metered row during `LISTENING`.
    Low,
    /// Single flat processing line during `LOADING` or single-step `TRANSCRIBING`.
    Line,
    /// Two-step processing line with step 1 active (`TRANSCRIBING` before `REFINING`).
    Phase1,
    /// Two-step processing line with step 2 active (`REFINING`).
    Phase2,
}

impl OverlayBarMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Level => "level",
            Self::Low => "low",
            Self::Line => "line",
            Self::Phase1 => "phase1",
            Self::Phase2 => "phase2",
        }
    }

    pub const fn bar_color(self) -> Option<&'static str> {
        match self {
            Self::Level => Some("#ececec"),
            Self::Low | Self::Line => Some("#6f6f6f"),
            Self::None | Self::Phase1 | Self::Phase2 => None,
        }
    }

    pub const fn phase_step_colors(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Phase1 => Some(("#ececec", "#3a3a3a")),
            Self::Phase2 => Some(("#6f6f6f", "#ececec")),
            _ => None,
        }
    }
}

/// Tone of an outcome, which determines its icon and color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayTone {
    Success,
    Warn,
    Error,
}

impl OverlayTone {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    pub const fn color(self) -> &'static str {
        match self {
            Self::Success => "#6fd39b",
            Self::Warn => "#f0b955",
            Self::Error => "#f08a8a",
        }
    }
}

/// Icon at the start of the status row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OverlayIcon {
    Microphone,
    Waveform,
    Success,
    Warning,
    Error,
}

/// Optional clickable action shown as a button in the status row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayAction {
    /// PulseScribe's own settings window.
    Settings,
    /// Microphone access in the privacy settings of the operating system.
    MicrophoneSettings,
}

impl OverlayAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::MicrophoneSettings => "microphone_settings",
        }
    }
}

/// Decoded 8-bit RGB color tuple.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// Convert `#rrggbb` (or `rrggbb`) into RGB channels; returns `None` for invalid input.
pub fn hex_to_rgb(color: &str) -> Option<Rgb> {
    let hex = color.strip_prefix('#').unwrap_or(color);
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Rgb { r, g, b })
}

/// Shimmer track offset and width relative to the meter origin.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ShimmerTrack {
    pub x: f64,
    pub width: f64,
}

/// Return `(x, width)` of the shimmering portion of the meter, or `None` when static.
pub const fn shimmer_track(mode: OverlayBarMode) -> Option<ShimmerTrack> {
    match mode {
        OverlayBarMode::Line => Some(ShimmerTrack {
            x: 0.0,
            width: BAR_AREA_WIDTH,
        }),
        OverlayBarMode::Phase1 => Some(ShimmerTrack {
            x: 0.0,
            width: PHASE_STEP_WIDTH,
        }),
        OverlayBarMode::Phase2 => Some(ShimmerTrack {
            x: PHASE_STEP_WIDTH + PHASE_STEP_GAP,
            width: PHASE_STEP_WIDTH,
        }),
        OverlayBarMode::None | OverlayBarMode::Level | OverlayBarMode::Low => None,
    }
}

/// Input measurements for [`compute_overlay_layout`]; `0.0` leaves a part out.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct OverlayLayoutParams {
    pub body_height: f64,
    pub meter_width: f64,
    pub meta_width: f64,
    pub button_width: f64,
    pub dismissible: bool,
}

/// Position of every part, measured from the top left corner of the card. Absent parts are `None`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlayLayout {
    pub height: f64,
    /// Top edge of the status row. With a body, the divider is drawn right above it.
    pub row_top: f64,
    pub label_x: f64,
    pub label_width: f64,
    pub meter_x: Option<f64>,
    pub meta_x: Option<f64>,
    pub button_x: Option<f64>,
    pub dismiss_x: Option<f64>,
}

/// Lay out the status row `[icon] [label …] [meter] [meta] [button] [×]` below the optional body.
pub fn compute_overlay_layout(params: &OverlayLayoutParams) -> OverlayLayout {
    let row_top = if params.body_height > 0.0 {
        BODY_PADDING_TOP + params.body_height + BODY_PADDING_BOTTOM
    } else {
        0.0
    };

    let mut right = OVERLAY_WIDTH - OVERLAY_PADDING_H;
    let dismiss_x = params.dismissible.then(|| {
        let x = right + DISMISS_OUTSET - DISMISS_SIZE;
        right = x - (OVERLAY_GAP - DISMISS_OUTSET);
        x
    });
    let mut place = |width: f64| {
        (width > 0.0).then(|| {
            let x = right - width;
            right = x - OVERLAY_GAP;
            x
        })
    };
    let button_x = place(params.button_width);
    let meta_x = place(params.meta_width);
    let meter_x = place(params.meter_width);

    let label_x = OVERLAY_PADDING_H + STATUS_ICON_SIZE + OVERLAY_GAP;
    OverlayLayout {
        height: row_top + STATUS_ROW_HEIGHT,
        row_top,
        label_x,
        label_width: (right - label_x).max(0.0),
        meter_x,
        meta_x,
        button_x,
        dismiss_x,
    }
}

/// Width reserved for the recording clock. It depends only on the number of characters, so the
/// meter next to it stays in place while the clock runs.
pub fn clock_width(text: &str) -> f64 {
    8.0 * text.len() as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_row_keeps_its_height_and_right_aligns_optional_parts() {
        let recording = compute_overlay_layout(&OverlayLayoutParams {
            meter_width: BAR_AREA_WIDTH,
            meta_width: 32.0,
            ..Default::default()
        });
        assert_eq!((recording.height, recording.row_top), (44.0, 0.0));
        assert_eq!(recording.meta_x, Some(440.0 - 16.0 - 32.0));
        assert_eq!(recording.meter_x, Some(392.0 - 10.0 - 57.0));
        assert_eq!(recording.label_x, 42.0);
        assert_eq!(recording.label_width, 325.0 - 10.0 - 42.0);
        assert_eq!((recording.button_x, recording.dismiss_x), (None, None));

        let error = compute_overlay_layout(&OverlayLayoutParams {
            body_height: 41.0,
            button_width: 100.0,
            dismissible: true,
            ..Default::default()
        });
        assert_eq!(error.row_top, 13.0 + 41.0 + 12.0);
        assert_eq!(error.height, error.row_top + 44.0);
        assert_eq!(error.dismiss_x, Some(402.0));
        assert_eq!(error.button_x, Some(298.0));
        assert_eq!((error.meter_x, error.meta_x), (None, None));
    }
}

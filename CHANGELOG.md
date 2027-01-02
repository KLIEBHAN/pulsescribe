# Changelog

All notable changes to PulseScribe are documented here.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [2.16.6] - 2027-01-02

### Fixed

- **CLI recordings** – If the transcription of a `--record` recording fails, the recording is kept in
  `~/.pulsescribe/kept-recordings/` and its path is printed. After 7 days, the next `--record` or start of
  the app deletes it. If the microphone fails, the audio recorded until then is transcribed (#369).
- **Canary and Cohere with the language set to `auto`** – Both local models use the language from the macOS
  or Windows settings if no `LANG` variable is set. Before, apps started from Finder, the Dock, or Explorer
  fell back to English (#370).
- **Setup Wizard** – A test dictation without recognized speech now says so (#370).
- **Damaged `preferences.json`** – The file is copied to a timestamped backup in the same folder before it
  is replaced (#370).
- **Source builds on macOS** – CLI and daemon builds with CoreML start again (#370).

## [2.16.5] - 2027-01-02

### Changed

- **New OpenAI default models** – OpenAI shuts down `gpt-4o-mini` on 2027-01-14 and `gpt-4o-transcribe`,
  `gpt-4o-mini-transcribe`, and `whisper-1` on 2027-02-26. Refinement now defaults to `gpt-6-luna`
  (without reasoning, to keep dictation fast) and transcription to `gpt-transcribe`. Models set by the
  user stay unchanged and have to be switched by hand (#365).
- **Recordings that could not be copied** – Audio-to-Clipboard recordings that cannot be copied move to
  `~/.pulsescribe/kept-recordings/` and are deleted on the first start after 7 days. Before, the next
  start of the desktop app deleted them (#366).

### Fixed

- **Microphone failures** – If the microphone fails during a dictation, the speech recorded so far is
  transcribed and copied to the clipboard, but not pasted (#366).
- **Damaged `prompts.toml` and `vocabulary.json`** – The settings show where the problem is, and the file
  is copied to a timestamped backup in the same folder before saving or resetting. If that fails, nothing
  is changed. Saving an unknown app mapping context such as `Mail = emial` now shows an error instead of
  deleting the built-in mapping (#367).
- **Lost dictations** – The 45 s watchdog no longer discards long recordings, speech spoken while Deepgram
  connects slowly is kept, unloading a local model while it loads no longer ends in "no speech", and
  history marks a transcript as refined only if refinement succeeded (#361).
- **Cloud providers** – A Deepgram connection lost before all audio is sent reports an error, and an unconfirmed
  last sentence is kept. Refinement keeps the original text if OpenRouter or Gemini stop mid-answer.
  `gpt-transcribe` is supported, and surrounding whitespace in Whisper transcripts is trimmed (#364).
- **CLI** – `pulsescribe` uses `OPENAI_COMPATIBLE_MODEL`, checks the setup before `--record` starts, and on
  Ctrl+C deletes its temporary audio and exits with code 130 (#364).
- **Vocabulary, settings, and Setup Wizard** – Vocabulary correction keeps word endings and capitals at the
  start of a sentence. Saving settings no longer reverts changes made in the wizard or in `.env`, fields
  keep their focus, and leaving the wizard while it saves no longer leaves test mode on. Model aliases,
  model paths, and other languages from `.env` are shown, and the last of duplicate `.env` keys wins.
  History refreshes after a file transcription, and a cancelled model download is no longer shown as an
  error (#362).
- **macOS hotkeys and overlay** – Pressing another modifier such as Cmd+Tab no longer ends a hold
  recording, `cmd+fn` can be recorded with Cmd pressed first, and toggle hotkeys recover after a busy start.
  Fn and Caps Lock toggles with modifiers ask for Input Monitoring. Settings hidden with Cmd+H stay hidden,
  and opening the settings from an error no longer hides the overlay of a new recording (#363).

## [2.16.4] - 2026-12-26

### Fixed

- **Updater and Launch-at-Login reliability** – Fixed macOS in-app updates under Launch at Login by
  detaching the updater with `process_group(0)` and migrating existing LaunchAgent plists to
  `AbandonProcessGroup`, fixed a Windows `Wait-Process` TOCTOU race and surfaced `error.txt` on update
  failure, waited cooperatively for active manual update checks and downloads on exit, guarded orphan
  staging sweeps by PID, verified the pinned macOS signing certificate before installing updates, and
  blocked `/Volumes/` and `/AppTranslocation/` paths in macOS autostart (#355).
- **Audio privacy, capture safety, and cloud providers** – Disarmed the microphone immediately on Stop
  even under Deepgram backpressure, made text delivery cancellable to prevent post-cancel pastes,
  stopped capture cleanly at the 10-minute batch buffer limit instead of silently truncating, refreshed
  the watchdog when entering text refinement, preserved recorded WAV files when clipboard copy or paste
  fails, rejected malformed audio-refinement JSON objects instead of treating them as silence, added
  Deepgram warm-socket sleep/wake recovery with a fresh-socket retry, rejected HTML/JSON error pages
  from OpenAI-compatible servers, reported transport errors on cut-off PCM streams, and made Opus
  encoding tracked and cancellable (#356).
- **Global hotkeys, paste, and macOS overlay** – Dispatched macOS Carbon hotkey FFI calls on the main
  queue (deferred to `RunEvent::Ready` with synchronous main-thread unregister on shutdown), kept
  working Carbon toggles active when macOS Input Monitoring is missing with automatic retry once
  permission is granted, reconciled stuck keys in macOS `CGEventTap` (`TapDisabled*` handling and an
  active-only 250 ms timer), enforced exact modifier matching on macOS and Windows (without swallowing
  modified single-key hotkeys on Windows), waited for held hotkey modifiers before Windows `SendInput`,
  preserved the original clipboard across back-to-back dictations, and aligned the macOS overlay to the
  cursor monitor's `visibleFrame()` (#358).
- **Local offline ASR stability** – Zero-padded short clips under 300 ms for CoreML Parakeet
  (`parakeet-ultra` and `parakeet-v3`), cached `sherpa-onnx` and `onnxruntime` for the process lifetime
  across model and language switches, and safely cleaned up orphaned `.part` download files (#357).
- **Settings, Setup Wizard, and event bridge** – Protected already configured providers in the Setup
  Wizard, isolated `PULSESCRIBE_MODEL` from `local` and `openai_compatible` modes, awaited daemon
  reloads in `save_settings` and handled `config_reloaded` in the UI without overwriting unsaved edits,
  made the desktop event bridge non-blocking while preserving `Lagged` status updates, kept the local
  fallback model preloaded in `AudioClipboard` plus Audio Refinement mode, flushed deferred config
  reloads on `Done`, `NoSpeech`, and `Error`, persisted deleted default prompt app mappings, allowed
  both primary hotkeys to remain cleared, stripped UTF-8 BOMs from `.env`, and fixed History "Clear all"
  confirmation copy above 200 entries (#359).

## [2.16.3] - 2026-12-26

### Changed

- **Less background activity and smaller memory footprint** – Removed unused File-IPC and `.reload` disk
  polling in the desktop daemon, halved audio ring buffer memory, and stripped unused preview mock code
  from the UI bundle (#329, #330, #339).
- **Consistent German status messages** – The settings window and tray now use the same German status
  labels and hints from Rust, including all local model loading phases (#334).

### Fixed

- **Settings and `.env` edge cases** – Saving settings no longer overwrites manual `.env` overrides
  (such as custom context, timeout, or OpenRouter routing) or drops `PULSESCRIBE_INPUT_DEVICE` when
  using `export` tabs or quoted keys. Concurrent `preferences.json` writes are now serialized, and
  `.env` edits right after startup trigger hot-reload reliably (#334, #353).
- **Cloud error handling and truncation checks** – Deepgram `INVALID_AUTH` responses now report a
  missing or invalid API key instead of a generic connection error, OpenAI Responses and Gemini
  refinement check for truncated or blocked answers, Deepgram ping-flush errors close the warm socket
  cleanly, and `.aac` files upload with the right MIME type (#333).
- **Overlay, file window, and platform stability** – Fixed the floating toast offset and system language
  detection in the file transcription window, guarded macOS/Windows overlay and local ASR FFI callbacks
  against panics, respected Reduce Motion on macOS overlay animations, added Windows cursor-monitor
  fallback, prevented Windows log-rotation thrashing when the backup log is locked, kept macOS hotkey
  registration retryable after transient errors, and moved local model unloads off async workers (#329,
  #335, #336, #342, #344, #345).
- **Credential redaction and checksums** – Replaced the custom SHA-256 implementation in the updater with
  `sha2`, redacted URL credentials in provider debug output, and redacted Gemini keys from exported
  diagnostic logs (#331, #333, #334).

## [2.16.2] - 2026-12-24

### Fixed

- **More errors lead to the settings** – The overlay now shows the Settings button for every error that
  settings can fix, for example an invalid provider, a used-up Pro quota, or a rejected key for the
  refinement server. If macOS blocks the microphone, the button opens the right page of System Settings
  (#325).

## [2.16.1] - 2026-12-24

### Added

- **Update button in the sidebar** – A button at the bottom of the settings window searches for updates, shows
  the download progress, and installs a ready update. The details are now under General → App instead of
  Diagnostics, with the time of the last check (#322).

### Changed

- **More reliable update checks** – PulseScribe also checks after the computer wakes up and repeats a failed
  check once. If a newer version appears while an update is waiting for the restart, it is loaded instead (#322).

### Fixed

- **In-app updates on Windows** – "Restart & Install" closed PulseScribe, but did not install the update and
  did not start the app again. This affects versions 2.2.0 to 2.16.0, so they need the next installer by hand
  once. Your settings stay (#323).
- **Own servers that load a model first** – If an OpenAI-compatible server answers that it is busy (HTTP 503),
  PulseScribe now retries for almost 10 seconds instead of 4. That is enough for most models that have to be
  loaded first (#318).

## [2.16.0] - 2026-12-23

### Changed

- **Clearer overlay** – The overlay has one width, and its status line stays in the same place in every
  state: an icon and the status on the left, level and time on the right. Live text appears above it, larger
  and with three lines instead of two. Words that may still change are gray (#319).
- **Errors say what to do** – Errors in the overlay show the cause and the next step, with a button for the
  settings where it helps (#319).

## [2.15.0] - 2026-12-23

### Added

- **Open audio files from Finder** – On macOS, right-click an audio or MP4 file and choose Open With →
  PulseScribe. The transcription starts right away in the file window. Your default apps stay the same;
  to transcribe with a double-click, set PulseScribe under Get Info → Open with (#316).

### Fixed

- **Recording Fn without Input Monitoring** – On macOS, pressing Fn did nothing if Input Monitoring was
  not allowed. The settings and the setup wizard now say so next to the field while you record (#313).

## [2.14.0] - 2026-12-23

### Changed

- **Single-key hotkeys no longer type on Windows** – If a hotkey is just one key, such as `²` or `f5`, the
  key only controls PulseScribe. Holding it no longer fills the active window with characters.
  Combinations still reach other programs (#303, #311).

## [2.13.0] - 2026-12-23

### Added

- **Record hotkeys** – Every hotkey field in the settings and the setup wizard has a Record button. Click
  it and press the keys instead of typing their names. This also works for Fn on macOS and for `ctrl+win`
  on Windows. Esc cancels. PulseScribe's own hotkeys are off while you record (#308, #309).

## [2.12.1] - 2026-12-22

### Fixed

- **Hotkeys from AutoHotkey and similar tools on Windows** – Keys simulated by other programs trigger
  hotkeys again, as they did before the native app. PulseScribe only ignores the keystrokes it sends
  itself (#303, #306).

## [2.12.0] - 2026-12-22

### Added

- **Reminder about unsaved changes** – Prompts and Vocabulary use the same save bar as the settings, and
  the sidebar marks pages with unsaved changes. Closing the window or installing an update asks
  whether to save them. Quitting from the menu bar does not ask (#304).

### Changed

- **Shorter history entries** – Long dictations show three lines with "Show more". Copy and delete sit
  at the top of each entry (#304).

### Fixed

- **Hotkey errors in German** – Messages about invalid hotkeys are translated and appear once, next to
  the field (#304).
- **Prompt status while typing** – The "Default" and "Custom" labels update immediately (#304).

## [2.11.0] - 2026-12-22

### Changed

- **Settings → General in tabs** – The long page is split into Dictation, Refinement, Hotkeys, App, and
  API Keys. The microphone and auto-paste options moved to Dictation, and fields share one width (#301).
- **Only the API keys you need** – Keys in use and saved keys come first; other providers are one click
  away. The API Keys tab shows "Missing" when your current settings need a key you have not saved (#301).
- **Invalid hotkeys are easier to find** – Saving opens the Hotkeys tab and focuses the affected field (#301).
- **Calmer pages** – Download buttons under Local Models and the "Refined" badge in the history are
  neutral now, and the prompt editor uses the full height of the window (#300).
- **Plainer descriptions** – Settings explain what an option does instead of naming the technology
  behind it (#300).

### Fixed

- **Diagnostics** – The recording mode was cut off and used an outdated name (#300).
- **History** – The list is as wide as the search bar again, and AI recordings show "Audio" instead of
  an internal name (#300).
- **Overlay on macOS** – Badge texts and times are vertically centered (#300).

## [2.10.0] - 2026-12-22

### Added

- **Reasoning effort for your own refinement server (`PULSESCRIBE_REFINE_REASONING_EFFORT`)** –
  Settings → General lets you choose how long the model thinks, from "Low" to "Maximum". The default
  leaves it to the model (#298).

## [2.9.0] - 2026-12-22

### Added

- **German overlay** – The floating overlay now follows the interface language, like the menu bar and
  settings. Changing the language applies from the next status on (#296).

### Fixed

- **Readable reasons in the overlay** – When a recording was transcribed without the AI model, long
  reasons were cut off. The overlay now shows "Without AI" followed by just the reason (#296).

## [2.8.0] - 2026-12-22

### Added

- **Connection test for your own refinement server** – Settings → General now lists the server's
  models and shows whether the connection and API key work (#294).

### Changed

- **Audio settings in one place** – The AI switch sits directly below the recording mode, followed by
  the refinement section with server URL, API key, and model. The recording mode now describes what
  actually happens, and "Auto-Paste Audio File" is hidden while it has no effect (#294).
- **Text even when the AI model fails** – If the server for audio refinement does not respond within
  3 seconds or the request fails, the configured transcription provider transcribes the recording
  and its text is pasted. With a cloud provider, the recording is then sent there. The audio file is
  only copied when that fails too (#293).
- **Failures name their reason** – The overlay and menu bar now say why audio refinement failed, for
  example "server unreachable" or "API key rejected" (#293).
- **Refinement results in the log** – Outcome, recording length, and duration are logged, never the
  dictated text (#293).

### Fixed

- **Disconnected microphones are shown** – A saved input device that is not connected now appears as
  "not connected" instead of "System Default" (#294).
- **Saved server keys stay with their server** – Editing a server address no longer sends the saved
  API key to the new address before you save it or test the connection (#294).

## [2.7.0] - 2026-12-21

### Added

- **AI refinement for audio recordings (`PULSESCRIBE_AUDIO_REFINE`)** – In audio-to-clipboard mode,
  the recording can go straight to an audio-capable model together with the refinement prompt for
  the active app, without prior transcription. The resulting text is pasted and saved to the
  history. If the request fails, the audio file is copied instead. Off by default (#291).
- **Own server for refinement** – The new refinement provider `openai_compatible`
  (`PULSESCRIBE_REFINE_BASE_URL`, `PULSESCRIBE_REFINE_API_KEY`) works with any OpenAI-compatible
  chat API, for transcripts as well as recordings (#291).

### Changed

- **Incomplete refinements are discarded** – If a Groq, OpenRouter, or own-server model stops at its
  output limit, is blocked by a content filter, or refuses, the original transcript is pasted
  instead of the incomplete answer (#291).

## [2.6.3] - 2026-12-21

### Fixed

- **Pasted audio files stay readable** – Temporary WAV files are now deleted about 5 minutes after
  they leave the clipboard (or when PulseScribe quits) instead of within a second, so uploads in
  browsers and Electron apps no longer fail when you copy something else or record again (#289).
- **Interrupted audio recordings are kept** – If the microphone disconnects or the 2-hour limit is
  reached in audio-to-clipboard mode, the audio recorded so far is copied (never auto-pasted) with
  a "Recording interrupted" notice instead of being discarded (#289).
- **Warm Deepgram connection for secondary hotkeys** – The connection is now also prepared when the
  primary mode is `audio_clipboard` and only a secondary hotkey transcribes (#289).

## [2.6.2] - 2026-12-21

### Added

- **Secondary recording-mode hotkeys (`PULSESCRIBE_SECONDARY_TOGGLE_HOTKEY`, `PULSESCRIBE_SECONDARY_HOLD_HOTKEY`)** – Optional global toggle and hold shortcuts under Settings → General that trigger the currently unselected recording mode (`audio_clipboard` when primary is `transcribe`, or `transcribe` when primary is `audio_clipboard`) without switching the primary mode (#287).

## [2.6.1] - 2026-12-20

### Added

- **Optional auto-paste for audio-to-clipboard mode (`PULSESCRIBE_AUDIO_AUTO_PASTE`)** – Adds an
  opt-in **Auto-Paste Audio File** toggle under Settings → General (default: off) that emits
  `⌘V` / `Ctrl+V` automatically after copying the recorded WAV file to the clipboard, without
  restoring previous clipboard contents so target apps can finish reading the file (#285).

## [2.6.0] - 2026-12-20

### Added

- **Audio-to-clipboard recording mode (`PULSESCRIBE_RECORDING_MODE=audio_clipboard`)** – Configurable
  recording mode under Settings → General that skips speech-to-text transcription and LLM refinement
  completely and streams the recorded 16 kHz mono WAV audio directly to a private file copied onto
  the clipboard as a native file object (`NSURL` via `NSPasteboard` on macOS, `CF_HDROP` on Windows)
  so it can be pasted directly into AI chats with `Cmd+V` / `Ctrl+V`. Temporary WAV files remain
  available while referenced by the clipboard (including across restarts) and are deleted
  automatically once the system clipboard changes (#283).

### Changed

- **Ogg Opus dictation uploads** – Desktop/daemon dictations for OpenAI, Groq, and PulseScribe Pro
  (`openai_compatible` at `pulsescribe.me`) now upload as 24 kbit/s Ogg Opus (pure-Rust `opus-rs`
  encoder, new `pulsescribe_audio::encode_ogg_opus_16k_mono`) instead of 16 kHz WAV, about 11x
  smaller, which cuts end-to-end latency on slow uplinks. Deepgram and other OpenAI-compatible
  servers keep WAV, and a failed encode falls back to WAV (#277).

### Fixed

- **Clear PulseScribe Pro error messages** – For PulseScribe Pro (`openai_compatible` at
  `pulsescribe.me`), HTTP 401 now reads "PulseScribe Pro license key invalid or subscription ended"
  instead of "Missing API key", and HTTP 429 reads "PulseScribe Pro monthly quota used up" instead
  of a connection error. Tray, settings, and the audio-file popup show both in English or German,
  and tray and settings add a recovery hint; the English-only overlay offers a Settings link for the
  license error. Other providers keep their messages (#278).

## [2.5.4] - 2026-11-30

### Security

- **Fail-closed desktop log open, `.env` no-op tightening, and symlink-safe `$TMPDIR` single-instance socket** –
  Upgraded `open_log_file` in `apps/desktop/src/logging.rs` to check and tighten `0600` permissions
  on the open file descriptor (deferring truncation until after tightening), refactored
  `PreferencesStore::update_env_file_impl` to single-handle `File::open` so no-op saves still
  tighten loose `0644` `.env` files and `0755` config directories while preserving unreadable files,
  moved the long-path Unix `SingleInstanceGuard` fallback into a UID-scoped `0700` directory
  validated via `lstat` against symlinks and foreign owners (with fail-closed socket `0600`
  enforcement), and removed the unused unrestricted `write_text_atomic` helper (#272).

### Changed

- **Centralized UI fallback version & release metadata parity test** – Exported a single
  `FALLBACK_APP_VERSION` constant from `apps/desktop/ui/api.js` (reused across preview mocks and
  `apps/desktop/ui/app.js`) and added `release_version_is_consistent_across_manifests_ui_and_changelog`
  to verify parity across `Cargo.toml`, `tauri.conf.json`, `api.js`/`app.js`, `docs/releases/v*.md`,
  and `CHANGELOG.md` (#273).
- **Resilient macOS DMG packaging in CI** – Added Bash 3.2-safe exponential-backoff retries
  (`2s`, `4s`, `8s`) in `.github/workflows/rust-installers.yml` for transient macOS
  `diskimages-helper` busy errors on `hdiutil create`, `verify`, and `attach` (#274).

## [2.5.3] - 2026-11-30

### Security

- **Owner-only Unix permissions for `~/.pulsescribe/`, `history.jsonl`, `prompts.toml`, and `preferences.json`** –
  Added shared `ensure_private_dir` / `AppPaths::ensure_config_dir` / `ensure_logs_dir` helpers
  creating private directories directly with mode `0700` (avoiding `0755 → 0700` race windows),
  tightening pre-existing group/other/special bits while preserving narrower owner modes (`0500`),
  and failing closed on permission errors across all core stores, `SingleInstanceGuard`,
  `pulsescribe-daemon`, IPC, model downloads, desktop logging, diagnostics export, and folder
  launch (#270). Enforced owner-only `0600` permissions across all write paths for `history.jsonl`
  (creation, append with fail-closed descriptor tightening, rotation, and deletion) (#269) as well
  as `prompts.toml` and `preferences.json` (#270).

### Changed

- **Shared cloud audio format policy & CLI WAV transcoding** – Extracted
  `cloud_mode_accepts_extension_directly` in `pulsescribe-providers` and wired it into
  `pulsescribe-cli` so CLI file transcription transparently decodes unsupported containers
  (`.opus`, `.caf`, `.aiff`, `.mkv`, and `.m4a`/`.mp4`/`.webm`/`.ogg` for `openai_compatible`)
  locally to 16 kHz mono WAV before upload without `ffmpeg` (#259).
- **Documentation & CI alignment** – Updated `README.md`, `README.de.md`, `CONFIGURATION.md`,
  `KONFIGURATION.md`, `.env.example`, `CLI_REFERENCE.md`, `LOCAL_BACKENDS.md`,
  `LOKALE_BACKENDS.md`, `BUILDING_WINDOWS.md`, `NETWORK.md`, `SECURITY.md`, `SICHERHEIT.md`,
  `CONTRIBUTING.md`, and `VISION.md` to match the Rust/Tauri workspace and Swift FluidAudio bridge
  (#260–#268), upgraded GitHub Actions workflows to Node 24 majors (#260), and drained mock HTTP
  requests in tests to prevent Windows RST flakes (#258).

## [2.5.2] - 2026-11-29

### Fixed

- **OpenAI-compatible `.m4a`/`.mp4`/`.webm` file transcription** – Narrow direct-upload passthrough
  for `openai_compatible` servers to `.mp3`, `.wav`, and `.flac` so container formats (`.m4a`,
  `.mp4`, `.webm`, `.ogg`) are decoded locally via `pulsescribe-audio` into 16 kHz mono WAV before
  upload, ensuring compatibility with `libsndfile`/WAV-only self-hosted servers and stripping video
  tracks (#256).
- **Automatic HTTP 503 retry for OpenAI-compatible servers** – Retry HTTP 503 responses in
  `OpenAiCompatibleProvider::transcribe` with bounded exponential backoff (`250 ms`, `500 ms`,
  `1000 ms`, `2000 ms`; up to 4 retries) so overlapping dictations against single-GPU/MLX servers
  recover seamlessly while leaving non-503 errors untouched and preserving cooperative cancellation
  (#256).

## [2.5.1] - 2026-11-29

### Fixed

- **WhatsApp & non-EOS Ogg Opus audio decoding** – Treat `UnexpectedEof` from the Ogg demuxer
  after the last packet as a clean end-of-stream so Ogg Opus files that omit the final EOS page
  flag (such as WhatsApp voice notes) decode and transcribe completely instead of failing with
  `unexpected end of file` (#254). Empty or zero-sample files continue to return an empty-audio
  error.

## [2.5.0] - 2026-11-29

### Added

- **Audio-file transcription from the tray menu** – Added **Transcribe Audio File…** /
  **Audiodatei transkribieren…** to the system tray / menu bar context menu, opening a dedicated,
  lazy-loaded popup window with Drag & Drop and native file picker (`tauri-plugin-dialog`). Runs on
  the currently configured local or cloud model (including custom vocabulary and optional LLM
  refinement), saves completed transcripts to History and the *Copy Last Transcript* store, and
  displays the result with a one-click **Copy** button (#251).
- **Pure-Rust Opus & extended multi-format audio decoding** – Added `symphonia-opus` and enabled
  Symphonia's MKV/WebM, ALAC, AIFF, CAF, ADPCM, and MP1/MP2 features alongside WAV, MP3, M4A/AAC,
  OGG/Vorbis, and FLAC, with streaming bounded 16 kHz mono decoding, chained Ogg link support,
  cooperative cancellation, and automatic WAV transcoding when cloud providers do not accept the
  original container directly (#250).

## [2.4.3] - 2026-11-29

### Added

- **Offline release changelog in Settings** – Desktop Settings now includes a **Changelog**
  section displaying the 15 most recent releases (version, release date, installed badge, and
  structured changes with inline formatting) bundled directly from `docs/releases/v*.md` at
  compile time with zero network calls (#248).
- **Custom vocabulary prompt biasing for OpenAI and Groq** – OpenAI (all models except
  `gpt-4o-transcribe-diarize`) and Groq transcription requests now forward configured
  `~/.pulsescribe/vocabulary.json` keywords via the `prompt` field, respecting Whisper's 224-byte
  prompt budget (#247).

## [2.4.2] - 2026-11-29

### Added

- **Custom vocabulary prompt forwarding for OpenAI-compatible servers** – `openai_compatible`
  transcription requests now forward configured `~/.pulsescribe/vocabulary.json` keywords as the
  OpenAI `prompt` field (comma-separated, bounded to 50 terms / 2,000 characters) so self-hosted
  Whisper/OpenAI-compatible backends apply model-level biasing (#244).

### Changed

- **Faster ANE active-model live preview & zero-decode stop after pauses** – CoreML/ANE Parakeet
  models (`parakeet-ultra`, `parakeet-v3`) now use a tighter active-model preview cadence
  (`0.6 s` initial draft wait, `0.35 s` minimum draft interval vs. `1.0 s` / `0.7 s` standard).
  When you stop dictating during a pause after a settled preview pass and no new speech arrived,
  PulseScribe reuses the settled transcript directly without a second decode (restricted to
  silence-trimming engines so Whisper continues decoding the full untrimmed audio) (#245).

### Fixed

- **Settings row layout for long model dropdowns** – Long `<select>` labels (such as
  **Local Model** next to **Manage**) now truncate with an ellipsis and hover tooltip instead of
  crushing or overlapping row descriptions, while keeping multi-button rows wrapping cleanly and
  aligning control heights (#243).

## [2.4.1] - 2026-11-29

### Added

- **Active-model local live preview & Nemotron toggle (`PULSESCRIBE_LOCAL_PREVIEW`)** –
  Settings → General now offers a 3-way **Live Preview** selector (`Active model` [default],
  `Streaming model (Nemotron)`, `Off`) for local offline dictation. The active local model
  (CoreML/ANE Parakeet, Whisper, or fast sherpa Parakeet) periodically previews while you speak
  without loading Nemotron (~1.9 GB RAM); switching off `streaming` unloads cached Nemotron
  weights immediately, and slow non-cancellable Sherpa encoder-decoder models (Canary, Cohere,
  Qwen3-ASR) are gated off to avoid blocking final delivery (#241).
- **OpenAI-compatible server model picker (`GET /models`)** – Settings now automatically fetches
  available models from the configured OpenAI-compatible endpoint (on open, mode switch, URL
  edit, discard, or via **Refresh**) and offers a model dropdown with a custom-name fallback and
  inline error display (#240).

### Fixed

- **Mid-decode cancellation for FluidAudio CoreML/ANE** – Cooperative `cancel_flag` updates now
  propagate into in-flight FluidAudio Swift `Task` decoding via a C callback and cancel active
  `ChunkProcessor`/`TdtDecoderV3` work within ~60 ms instead of running long clips to completion
  (#239).

## [2.4.0] - 2026-11-28

### Added

- **Native Apple Neural Engine (CoreML / FluidAudio) backend for Parakeet on Apple Silicon** –
  Full macOS builds (`local-coreml` / `all-local`) now execute `parakeet-ultra` (632 MB) and
  `parakeet-v3` (`Encoder_v2`, 633 MB) directly on the Apple Neural Engine via a statically
  linked Swift `@_cdecl` bridge around `FluidAudio 0.18.4`, cutting Apple M6 inference latency
  by 2.7–3.8× (28–81 ms, up to 282× RTF) while lowering process memory footprint (~78 MB app
  footprint / 682 MB peak vs. 1.51 GB CPU ONNX) with only ~1.6 MB DMG overhead (#237).

### Changed

- **Automatic ONNX → CoreML cache migration & macOS 14.0+ minimum** – existing managed
  `parakeet-ultra` / `parakeet-v3` ONNX installs on Apple Silicon automatically migrate to
  CoreML `.mlmodelc` weights and delete obsolete ONNX files on upgrade. macOS minimum version
  is now `14.0` (Sonoma); Windows and non-CoreML builds remain unchanged on `sherpa-onnx` CPU
  (#237).

## [2.3.2] - 2026-11-28

### Added

- **Deterministic local post-transcription vocabulary correction** – automatically
  applies canonical terms from `~/.pulsescribe/vocabulary.json` (`keywords`) to
  plain-text daemon and CLI transcripts across all local and cloud models
  (including `parakeet-ultra` and other models without decoder-level hotword
  biasing) before optional LLM refinement. Runs in two precision-first tiers
  (collapsed exact/boundary-symbol matching for casing, splits, `C++`/`.NET`,
  and conservative DE/EN phonetic + Damerau-Levenshtein matching with numeric
  identifier and capitalization guards) in ~50 µs per dictation (#235).

## [2.3.1] - 2026-11-28

### Changed

- **Parakeet Ultra PR #4179 mixed-int8 weights & automatic cache refresh** –
  switched `parakeet-ultra` to the `k2-fsa/sherpa-onnx` PR #4179 mixed-int8
  export (24 depthwise and 5 subsampling convolutions kept in FP32, hosted via
  `model-parakeet-ultra-pr4179`), cutting Apple Silicon CPU latency by ~27–35 %
  while improving German and noisy-speech recognition. Added
  `.pulsescribe-revision` tracking so pre-`v2.3.1` `parakeet-ultra` caches
  refresh automatically without touching other installed models (#233).
- **Offline `sherpa-onnx` CPU performance & 25 s transducer segments** –
  sized offline CPU threads to fast (non-`Efficiency`) physical cores (capped
  at 8, e.g. 6 on Apple M6 instead of 4), added conservative leading/trailing
  dead-silence trimming (adaptive `<= 0.0008` RMS floor with 250 ms padding),
  and raised the NeMo transducer segment limit from 15 s to 25 s to eliminate
  mid-word boundary splits on 15–25 s dictations (#232).

## [2.3.0] - 2026-11-28

### Added

- **Parakeet Ultra 0.6B (`parakeet-ultra`)** – added Moondream's post-trained
  `parakeet-tdt-0.6b-v3` (`int8`, 671 MB, 25 European languages) via
  `sherpa-onnx` CPU for improved German accuracy and noise robustness at the
  same latency as `parakeet-v3` (#227).
- **Cohere Transcribe 2B (`cohere-transcribe`)** – added Cohere's 14-language
  Conformer-Transformer (`int8`, 2.89 GB) via `sherpa-onnx` with punctuation,
  inverse text normalization, and per-stream language switching without
  reloading model weights (#228).
- **Qwen3-ASR 0.6B (`qwen3-asr-0.6b`) & Whisper Large v3 Turbo German
  (`large-v3-turbo-german`)** – added Alibaba's 30-language Qwen3-ASR (`int8`,
  987 MB) with per-stream `vocabulary.json` hotword biasing and safe nested
  subdirectory downloads (`tokenizer/*`), plus `primeline`'s German Whisper
  Turbo fine-tune (`Q5_0`, 574 MB) on `whisper-rs` (#229).

### Changed

- **Short alias `parakeet` resolves to `parakeet-ultra`** – CLI and `.env`
  users selecting `parakeet` now get `parakeet-ultra`, while explicit
  `parakeet-v3` selections remain unchanged (#230).

## [2.2.0] - 2026-11-23

### Added

- **Automatic in-app updates (macOS arm64 & Windows x64, Slim & Full)** –
  PulseScribe now checks GitHub Releases automatically in the background (15 s
  after startup and hourly thereafter) when running from an installed app,
  selects the matching platform and variant (`Slim` or `Full`), verifies
  installer size and SHA-256 checksums (`digest` with `SHA256SUMS.txt`
  fallback) over HTTPS-only redirects, and stages the update cleanly (#223,
  #224, #225).
- **Verified one-click installation & restart** – on macOS, PulseScribe mounts
  the DMG read-only, verifies bundle ID, version, and `codesign --verify
  --deep --strict`, stages `PulseScribe.app` on the same volume, and swaps it
  atomically with rollback and relaunch (falling back to `~/Downloads` when
  the install directory is not writable). On Windows, PulseScribe runs the
  per-user NSIS updater silently (`/S /UPDATE /D=<dir>`) and relaunches
  automatically (#224).
- **Live tray & Settings → Diagnostics update controls** – tray menu and
  Diagnostics now show live check/download/ready states in English and German,
  stream release notes, guard active dictation during installation, and offer
  **Restart & Install** / **Open Installer** controls (#225).

## [2.1.0] - 2026-11-23

### Added

- **Interface language selection (`System`, `English`, `Deutsch`)** – new
  **Settings → General → Interface → Interface Language** setting with instant
  switching across all 7 desktop views, dialogs, badges, daemon delivery status
  messages, and native macOS/Windows tray menus without restarting (#219).

### Changed

- **Native macOS monochrome menu bar icon** – replaced the colored rounded-square
  status bar icon on macOS with a crisp 36×36 Retina monochrome template icon
  (`icon_as_template(true)`) that adapts automatically to light, dark, and
  translucent menu bars while keeping the full-color tray icon on Windows (#220).

### Removed

- **Legacy Python 1.x codebase** – removed the legacy Python daemons, CLI,
  PyInstaller/Inno Setup scripts, Python tests, and Python CI workflows; the
  repository is now Rust-only with golden contract fixtures housed under
  `crates/core/tests/fixtures/` (#221).

## [2.0.0] - 2026-11-23

### Changed

- **Native Rust + Tauri v2 desktop app (macOS arm64 & Windows x64)** – complete
  rewrite of the desktop daemon, audio pipeline, local ASR engine, overlay, and
  settings UI in Rust with 1:1 compatibility for `~/.pulsescribe/` (`.env`,
  `preferences.json`, `vocabulary.json`, `prompts.toml`, and `history.jsonl`).
- **Native 60 FPS overlays & zero-idle WebView** – `NSPanel`/`CALayer` overlay on
  macOS and Direct2D/DirectWrite layered overlay on Windows with zero focus steal
  and zero idle GPU animation; the Settings/Onboarding/Models/History WebView is
  destroyed when closed (0 MB idle WebView RAM).
- **Compact installers (Slim & Full)** – ships as `Slim` (cloud-only) and `Full`
  (bundled `whisper-rs` Metal/CPU + `sherpa-onnx` C-API) packages for macOS arm64
  and Windows x64, shrinking the macOS Full DMG from ~362 MB to ~20 MB.
- **Release cutover (`v2.0.0`)** – `v*` release tags now build and publish the
  signed Rust macOS DMG and Windows NSIS installers via `rust-installers.yml`.
  Existing Python `1.x` installations migrate once manually while keeping
  `~/.pulsescribe/` and macOS permissions intact.

### Added

- **Automatic local model downloads & background preloading** – when configured
  for local mode, PulseScribe automatically downloads missing curated offline
  models (`whisper-*`, `parakeet-v3`, `canary-1b-v2`) and preloads them in the
  background with live overlay progress (`Downloading …` → `Loading …`) and
  in-app progress/cancel controls in Settings → Local Models.
- **On-demand local model download during dictation** – dictating before a
  configured local model finishes downloading joins the transfer seamlessly,
  keeps the stall watchdog alive, surfaces download progress in the overlay, and
  transcribes automatically once ready.
- **Live local streaming preview (`nemotron-streaming`)** – optional word-by-word
  offline preview alongside `parakeet-v3`, `canary-1b-v2`, or Whisper offline
  models when installed.
- **Operational polish** – rotating file logs (`~/.pulsescribe/logs/pulsescribe.log`),
  single-instance guard with existing-window activation, Launch at Login toggle
  (macOS LaunchAgent & Windows Run key with NSIS autostart migration), and
  SemVer update checks against GitHub Releases.

## [1.22.2] - 2026-11-17

### Fixed

- **First dictation with Parakeet or Canary on the GPU** – the first dictation
  after loading could take up to 0.9 s instead of about 0.05 s. Loading now
  runs one pass over a second of silence in the background, as Whisper on MLX
  does; loading takes about 0.6 s instead of 0.2 s.

## [1.22.1] - 2026-11-17

### Fixed

- **Unload when idle with future MLX versions** – PulseScribe freed MLX
  memory through a call MLX has deprecated; once removed, an unloaded model
  would have kept its memory (1.4 GB with Canary). It now uses the current
  call and falls back to the old one on older MLX. Memory after unloading
  Parakeet or Canary: about 90 MB for the whole process.

## [1.22.0] - 2026-11-17

### Added

- **Live preview with Parakeet and Canary (macOS)** – the preview `on` now
  works with `parakeet-v3`, and with `canary-1b-v2` on Apple Silicon: the
  model transcribes the running recording again and again, as Whisper does
  on MLX. On an M5 a Parakeet pass takes 0.07 s, new text appears about every
  0.7 s, and stopping after a pause has the transcript ready at once
  (0.03 s). The streaming model is no longer needed for live text with them.

### Changed

- **Parakeet and Canary on the GPU (Apple Silicon)** – both now run through
  MLX instead of on the CPU: 11 s of German speech take 0.08 s instead of
  0.22 s with Parakeet and 0.22 s instead of 0.65 s with Canary, with about
  half the memory (1.1 GB and 1.5 GB). The first use downloads the MLX
  weights once (0.7 GB and 1.1 GB). Intel Macs keep the CPU engine.

## [1.21.1] - 2026-11-17

### Fixed

- **Long recordings with Parakeet and Canary** – Canary returned no text for
  recordings longer than about 37 s, and Parakeet dropped words on long ones
  (29 % of the words wrong on 5 minutes of German speech). Both now
  transcribe recordings longer than 15 s in pieces cut at pauses: 0.1 %
  (Parakeet) and 2.0 % (Canary) on the same recording. Shorter recordings
  are unchanged.

## [1.21.0] - 2026-11-17

### Added

- **NVIDIA Parakeet v3 and Canary-1B-v2 as local models** – choose
  `parakeet-v3` or `canary-1b-v2` under Settings → Transcription → Local
  Model (`PULSESCRIBE_LOCAL_MODEL`). Both run on the CPU through sherpa-onnx
  and know 25 European languages. Parakeet transcribes 11 s of German speech
  in 0.22 s on an M5 (Whisper turbo with MLX: 0.34 s); Canary takes 0.65 s
  and uses the set language, with `auto` your system language. The first use
  downloads 0.7 GB or 1.0 GB.

## [1.20.4] - 2026-11-11

### Changed

- **Paste confirmation shorter again (macOS)** – the "Pasted" overlay now
  stays 0.3 s instead of 0.5 s before it fades.

## [1.20.3] - 2026-11-11

### Fixed

- **Local Whisper about twice as fast on macOS 26.2 and newer (MLX)** – the
  app shipped MLX's build for macOS 15, which runs Whisper about 2.3 times
  slower on current macOS than the build made for it. The app now carries
  both and loads the one for your system. Measured with turbo on an M5: a
  pass over 2 s of audio takes 0.34 s instead of 0.77 s. Transcripts are
  unchanged; on macOS 15 to 26.1 nothing changes. The DMG grows from 273 MB
  to 362 MB.

## [1.20.2] - 2026-11-11

### Changed

- **Shorter paste confirmation (macOS)** – the "Pasted" overlay now stays
  0.5 s instead of 0.8 s before it fades, so it clears the freshly pasted text
  sooner. "Copied" and "No speech" stay as long as before.

## [1.20.1] - 2026-11-11

### Changed

- **Transcript ready after a pause, also with the streaming preview** – while
  the streaming model shows the text, Whisper now transcribes at speech
  pauses in the background (MLX with a fast model such as turbo). When you
  stop about a second after your last word, the transcript is there almost at
  once instead of after a full Whisper pass.

### Fixed

- **Quiet dictation no longer discarded (macOS, streaming preview)** – a
  recording below the speech level used to end as "No speech". With the
  streaming model selected, PulseScribe now transcribes it if that model
  recognized words. Noise, clicks and silence are discarded as before, and so
  is speech too short for the model to recognize (about two seconds or less).

## [1.20.0] - 2026-11-10

### Added

- **Word-by-word live text with a streaming model (macOS)** – Settings →
  Providers → Advanced backend options → Live preview has a new choice,
  "streaming model". A second model (NVIDIA Nemotron 3.5 ASR streaming, on
  the CPU) then shows each word about 0.6 s after you say it, with every
  local model and backend, including large-v3. Whisper still writes the
  transcript. It costs a one-time 0.7 GB download and about 1.9 GB of memory
  while loaded; `PULSESCRIBE_LOCAL_PREVIEW=streaming` selects it too.

### Changed

- **Live preview option for every local backend** – the option no longer
  hides for large models or other backends; a hint says when "on" cannot
  show text and what the streaming model costs.

## [1.19.0] - 2026-11-10

### Changed

- **Live text you can read (macOS)** – recordings with live text (local
  preview, Deepgram streaming) use a larger overlay with two lines of text
  instead of one short line that jumped with every update. Words keep their
  place while the text grows and a line scrolls out as a whole. Words that
  were already shown are bright; new words are dimmed until the next update
  confirms them.

## [1.18.1] - 2026-11-10

### Fixed

- **Live text with quiet microphones** – the live preview showed no text when
  speech stayed close to the detection level, for example with a MacBook
  microphone at low input volume. It now follows the level of each recording.
  The log has one `Live-Vorschau:` line per recording that says what the
  preview did.
- **No stale live text** – when preview passes get too slow (two in a row
  over 1 s), the preview ends for that recording and its text disappears
  instead of standing still.

### Changed

- **Live preview only with fast models** – `large`, `large-v2` and `large-v3`
  are too slow for text while you speak, so PulseScribe no longer tries: with
  these models there is no preview pass that could delay the transcript.
  Settings hide the Live preview option for them and say why; turbo shows
  live text.

## [1.18.0] - 2026-11-10

### Added

- **Live text for local dictation on Apple Silicon** – with the MLX backend the
  overlay shows the recognized text while you speak, updated about every
  0.7 s. The final transcript is unchanged. After a pause of about one second
  before stopping, the transcript of a recording up to 20 s is ready at once
  instead of after 0.4 s (M6, turbo). Turn the preview off in Settings →
  Providers → Advanced backend options → Live preview or with
  `PULSESCRIBE_LOCAL_PREVIEW=false`.

## [1.17.1] - 2026-11-04

### Changed

- **More sensitive voice detection** – speech about a third quieter than before
  is recognized instead of treated as silence on macOS and Windows.
- **Livelier overlay wave** – the overlay reacts more strongly to quiet speech.
  The maximum wave height is unchanged.

## [1.17.0] - 2026-11-04

### Added

- **Release history in Settings → About** – What's new shows the five newest
  releases bundled with the app on macOS and Windows. Read and copy the notes
  offline; installation instructions are omitted.

## [1.16.1] - 2026-11-04

### Changed

- **Taller recording wave** – while you speak, the overlay wave now reaches up
  to 30 px instead of 24 px on macOS and Windows. The listening row before a
  recording is unchanged.

### Fixed

- **macOS sounds no longer play twice** – the first start, stop, done or error
  sound after launch played once through CoreAudio and once more through
  `afplay`, and later ones only through the slower `afplay`. PulseScribe read a
  status from `AudioServicesPlaySystemSound`, which returns nothing.

## [1.16.0] - 2026-11-04

### Changed

- **Advanced backend options show only what works** – on macOS and Windows,
  each option appears only for the backends that use it (for example no Beam
  size or Device for MLX, no FP16 for faster-whisper), without gaps between
  rows. Every option has a tooltip with what it does and its default. Windows
  gains the Fast option; the macOS Device list drops CUDA.
- **Advanced values are checked on save** – out-of-range or malformed numbers
  (for example Beam size 50, or Temperature `0,5` with a German decimal comma,
  which was read as the list 0 and 5) block saving with a message instead of
  being dropped or misread. Windows now accepts Temperature fallback lists.

### Added

- **Reset to defaults** for the advanced backend options on macOS and Windows.
- **Unload when idle** (macOS) – optionally frees the local model after 5, 15,
  30 or 60 minutes without dictation (`PULSESCRIBE_LOCAL_IDLE_UNLOAD_MINUTES`).
  The next recording starts loading the model right away, so it loads while you
  speak (turbo 8-bit on an M-series Mac: about 0.1 s from cache). Default: never.

## [1.15.0] - 2026-11-04

### Added

- **Download progress for local models** – the first load of an MLX or
  faster-whisper model shows its download progress in the menu bar (macOS) or
  tray (Windows), e.g. "43 % · downloading turbo (1.6 GB)". Before, PulseScribe
  only showed "Loading…" for the minute a 1.5 GB download can take.

### Changed

- **Smaller macOS app** – the app no longer bundles PyTorch and openai-whisper,
  which no included backend needs. MLX and Lightning also skip the torch device
  probe at startup and report their device as Metal.
- **MLX models use 8-bit weights by default** – in our German test as
  accurate as full precision, about 10 % faster and roughly half the memory
  (turbo 0.8 GB instead of 1.5 GB). `large` downloads a pre-quantized 1.6 GB
  model instead of 2.9 GB. Choose 4bit or none under Settings → Providers →
  Quantization (`PULSESCRIBE_MLX_QUANT`).

### Fixed

- **Releasing local memory on macOS** – freeing the local model now also
  releases the MLX model, which stayed loaded before.
- **Local backend "auto" on Apple Silicon** – now uses MLX. Before, it picked
  Lightning, which has no turbo model and silently loaded the larger, slower
  large-v3 instead.
- **Backends missing from the app** – Settings only offer local backends the
  app contains, and a configured backend that is not bundled falls back to the
  default backend instead of failing. The two "macOS: MPS" presets, which
  needed openai-whisper, are removed; MLX is the better choice on a Mac.

## [1.14.1] - 2026-11-04

### Fixed

- **macOS Dock icon** – removed the white corners around the blue icon by
  preserving the SVG artwork's transparency in every packaged icon size.

## [1.14.0] - 2026-11-03

### Added

- **Server model picker** – in the own server mode, the Server Model field on
  macOS and Windows lists the models your server reports (`GET /models`), with
  a Refresh button. Typing a name still works, also when the server offers no
  list.

## [1.13.0] - 2026-11-03

### Added

- **Server model in Settings** – in the own server mode, Settings → Providers
  on macOS and Windows has a Server Model field (saved as
  `OPENAI_COMPATIBLE_MODEL`), for example `large-v3` for the slower, more
  accurate model. Empty sends `whisper-1` as before.

### Fixed

- **Microphone changes on macOS** – plugging in or removing a microphone, for
  example when docking, no longer needs a restart. PulseScribe re-reads the
  audio devices before the next recording and when Settings lists the
  microphones. Before, recordings failed with "Internal PortAudio error" and
  new microphones did not appear until PulseScribe restarted.
- **Microphone selection on macOS** – the microphone chosen in Settings is now
  used in all modes; before, it applied only to Deepgram streaming, and Local,
  OpenAI, Groq and own server recordings used the system default.

## [1.12.0] - 2026-11-03

### Added

- **Own transcription server** – the new mode `openai_compatible` sends
  recordings to your own server with OpenAI's transcription API, for example a
  Whisper server on another computer in your network. Set
  `OPENAI_COMPATIBLE_BASE_URL` (and `OPENAI_COMPATIBLE_API_KEY` if the server
  checks one); your OpenAI key is never sent there.
- **Own server in Settings** – on macOS and Windows, Settings → Providers
  offers the mode `openai_compatible` with a Server URL field, and the Windows
  setup status asks for the URL instead of an API key.

## [1.11.1] - 2026-11-03

### Changed

- **Windows CI** – the Windows test job installs PySide6 and runs the Qt tests
  for Settings, the setup wizard, the overlay, the microphone picker and the
  update window offscreen. Before, they always skipped.

### Fixed

- **Live text in the Windows overlay** – the overlay missed an interim text
  update (or the clear at the end) when the text file was rewritten within one
  Windows timestamp tick. It now also compares the file size.
- **Custom hotkey row in the Windows wizard** – the recording field no longer
  cuts off "Press keys" with wider system fonts, and the description wraps
  instead of being squeezed by the field.
- **Hotkey validation messages in English** – the "Invalid hotkey" alert on
  macOS and the messages for Toggle/Hold conflicts, blocked combinations, Input
  Monitoring and unknown keys were still German. Windows hotkey format errors
  are English too.
- **Startup alerts and vocabulary messages in English** – the macOS alerts for
  a missing or invalid hotkey and for vocabulary problems, the hotkey overlap
  message and the vocabulary file messages were still German.

## [1.11.0] - 2026-11-03

### Changed

- **Setup wizard in the Settings style (macOS)** – the wizard uses the flat
  dark look of Settings: a solid 640 × 520 window, a sidebar that lists the
  five steps with a check for finished steps (click one to go back), a page
  title with one short subtitle, and a footer with "Open Settings…", Back
  and a light Next/Finish button. Setup shows Fast, Private and Advanced as
  selectable rows; Next applies the choice, and Fast asks for a Deepgram key
  right away when none is stored. The "Step n/5" label is gone.
- **Setup wizard Permissions and Review (macOS)** – Permissions lists
  Microphone, Accessibility and Input Monitoring as rows with their purpose,
  a Granted / Missing / Not set badge and "Allow…" only where access is
  missing. Review shows Provider, Hotkey, Permissions and the practice test
  with tinted badges instead of colored text and ends with how to dictate
  with your hotkey, for example "Hold Fn in any app to dictate."
- **Setup wizard Hotkey: one choice (macOS)** – the Hotkey step offers Hold
  Fn, Toggle Option+Space, Toggle F19 and Custom (Record) as rows. Picking a
  row saves that hotkey and clears the other slot, so the wizard sets up one
  hotkey. If you already use a Toggle and a Hold hotkey, nothing is
  preselected and both stay until you pick a row; Settings → General keeps
  managing two hotkeys. Permission and Record buttons use the quiet outline
  style.
- **Setup wizard Practice (macOS)** – "Try it" shows one prompt with your
  hotkey as a keycap ("Hold Fn and say a short sentence."), a Start practice
  / Stop / Try again button and a transcript box with a Listening,
  Processing, Worked, No speech or Error badge. The repeated hint lines and
  the in-step skip link are gone; Skip sits in the footer. The test stays
  safe: nothing is pasted, and leaving the step cancels a running test.
- **Setup wizard in the Settings style (Windows)** – the Windows wizard gets
  the same layout as on macOS: a 640 × 520 window with the step sidebar, page
  title and footer, Setup rows, a Microphone row, one-choice Hotkey rows
  (Hold Ctrl+Win, Toggle Ctrl+Alt+R, Toggle F19, Custom), a Practice step
  with a transcript badge and Review rows with badges. The wizard is now in
  English like Settings. A first run preselects Hold Ctrl+Win instead of
  setting two hotkeys.

### Fixed

- **"Open Settings…" in the Windows wizard** – the button finished the
  wizard but never opened Settings; the wizard now asks the running app to
  open them.
- **Back on the first wizard step (Windows)** – Back no longer shows on the
  first step when the wizard opens there.
- **Setup wizard review after Private (macOS)** – Review showed the previous
  provider after choosing Private; it now shows Local.

## [1.10.2] - 2026-11-02

### Changed

- **Microphone level while listening** – before you start speaking, the
  grey listening bars follow the microphone level with a small amplitude,
  so you can see that PulseScribe hears you. Steady room noise keeps them
  still, and they grow smoothly into the white recording bars once speech
  is detected. As an informational level meter it stays on with "Reduce
  motion". The Windows Tkinter fallback keeps the static bars.
- **Readable app names (Windows)** – the result line names the target app
  as "into Microsoft Word" or "into Google Chrome" instead of the process
  name (`WINWORD`, `chrome`).

### Fixed

- **Settings polish** – the Lightning preset and the Deepgram mode help no
  longer show an emoji. On macOS, the Refine model help no longer touches
  the model field, and the Permissions section has no empty space at its
  bottom.

## [1.10.1] - 2026-11-02

### Changed

- **Processing feedback** – a soft light sweeps across the line while
  preparing, transcribing and refining; with Refine on it runs over the
  active step. It stops as soon as the result appears. With "Reduce motion"
  (macOS) or animation effects turned off (Windows) the line stays static.
  The Windows Tkinter fallback keeps the static line.

## [1.10.0] - 2026-11-02

### Changed

- **Steadier overlay** – the recording overlay keeps one width (400 px)
  from listening to the result, so its text no longer jumps between states.
  Status (bars or badge), text and a right-aligned detail each have a fixed
  place; only error messages that stay on screen grow wider.
- **Live text fades out** – while you speak, the newest words stay visible
  and older words fade out on the left instead of widening the overlay
  (Windows Tkinter fallback: shortened from the left, without fade).
- **Recording time** – the overlay shows how long you have been recording
  (`m:ss`), updated once per second.
- **Two steps when Refine is on** – while Refine follows transcription, the
  overlay shows a two-part line with "1 of 2" (transcribing) and "2 of 2"
  (refining). Without Refine it keeps the single line.
- **Clearer result** – after a paste the overlay names the target app
  ("into Mail"; on Windows the program name). With "Show transcription time"
  turned on (formerly transcription speed), it shows how long transcription
  took, e.g. "1.2 s", instead of the real-time factor. Windows now shows it too.
- **Helpful errors** – when a paste fails, the overlay says "Copied — press ⌘V"
  (Windows: "Copied — press Ctrl+V"). "Missing API key" and "Microphone
  unavailable" show a "Settings" link that opens Settings on Transcription
  (Windows: if the settings window is already open, it stays on its section).

### Fixed

- **macOS result badge** – the overlay said "Pasted" even when the transcript
  was only copied to the clipboard; it now says "Copied" in that case.

## [1.9.0] - 2026-11-02

### Changed

- **Settings redesign** – the settings window is easier to scan on macOS and
  Windows. Nine tabs become six sections in a left sidebar (General,
  Transcription, Refine, Vocabulary, History, About) in a wider, shorter window.
  Behavior options (overlay, clipboard restore, Dock icon, speed display, show at
  startup) live under General, local presets next to the local model, prompts
  next to Refine. History opens on Transcripts.
- **Only relevant settings** – Transcription shows the API key of the selected
  provider, streaming only for Deepgram, and local model options only for Local,
  with advanced backend options collapsed. Refine shows the key of its own
  provider and greys out its options while Refine is off.
- **Flat dark style** – sections sit directly on a dark background with thin
  dividers; permissions and API keys show small status badges. The save bar
  appears only with unsaved changes, and a short toast confirms saving. Windows
  can discard unsaved changes and stays dark regardless of the system theme.
- **Recording overlay redesign** – a compact, solid 44 px overlay in monochrome
  on macOS and Windows. Only recording animates (bars follow the microphone);
  listening shows static low bars and preparing/transcribing/refining a flat
  line, so idle states no longer redraw. Outcomes use small colored badges:
  "Pasted" (with the speed value when enabled), "No speech", "Not pasted" for
  paste/copy failures and "Error". The overlay grows with long live text.
- **Errors stay readable** – errors and paste/copy failures remain on screen
  with a "×" until you click the overlay or start the next recording, instead
  of disappearing after 4 seconds. Hotkeys work immediately as before. The
  overlay only accepts clicks while such a message is shown (Windows: the
  overlay is now click-through otherwise; the Tkinter fallback stays clickable).

## [1.8.0] - 2026-10-30

### Added

- **Microphone selection** – choose an input device in Settings → Providers on
  macOS and Windows. Save & Apply uses it from the next recording, preserves
  device names across restarts, and falls back automatically if it is unavailable.
  Refresh detects newly connected devices without opening an audio stream.

### Changed

- **macOS CI** – build and test on the supported, pinned macOS 15 runner instead
  of the retiring macOS 14 image or the moving latest image. Local-provider
  cleanup tests use fake GPU allocators rather than touching hosted hardware.

## [1.7.2] - 2026-10-28

### Fixed

- **Manual macOS update retry** – if opening the downloaded installer fails, the
  verified package is restored for another attempt instead of leaving a missing
  staging file. Existing downloads are preserved.
- **Windows editor drafts** – returning to Vocabulary preserves unsaved edits even
  if its file changed. Explicit reload asks before discarding drafts. Restoring a
  saved custom prompt to its default keeps the Save button enabled until saved.
- **macOS success feedback** – returning to ready no longer hides the brief
  success confirmation immediately. New dictation replaces it without waiting;
  feedback animations stop when the overlay hides.
- **macOS package validation** – transient busy-volume errors use a bounded
  graceful detach retry instead of immediately failing an otherwise valid build.

### Changed

- **Quieter macOS overlay** – pause the recording-level animation timer once
  silent levels and bars have settled; new audio resumes rendering as before.

## [1.7.1] - 2026-10-27

### Fixed

- **Save & Apply feedback** – macOS and Windows report prompt and vocabulary
  write failures as partial saves, retain unsaved drafts, and avoid a misleading
  success confirmation. A failed save also prevents a macOS relaunch.
- **Unsaved Windows settings** – closing the window, pressing Escape, or using
  Close asks to save, discard, or cancel only when drafts have changed. A failed
  or incomplete save keeps the window and its drafts open.
- **Error feedback and retry** – errors stay readable for four seconds. Completed
  Windows error paths allow a new dictation before the message disappears; warm
  capture waits for cleanup. Old reset timers cannot interrupt a new recording.

### Changed

- **macOS history saves** – write accepted transcripts and their timing diagnostics
  on an ordered background worker instead of the UI thread. Clear History respects
  pending saves, and normal quit/update paths drain accepted entries before exit.

## [1.7.0] - 2026-10-27

### Added

- **Copy Last Transcript** in the macOS menu bar and Windows tray menu recovers
  the last normal dictation of the current session, even if saving history fails.

### Fixed

- **Paste feedback** appears after the paste attempt, reports clipboard fallback
  or copy failures, and no longer plays a success sound on failure.
- Explicitly copying a transcript is no longer undone by a pending automatic
  clipboard restore, even when the text is identical.

### Changed

- **Leaner Windows installers** – exclude unused Qt modules while retaining the
  API-only and Local Whisper packages.
- **Shared settings and history handling** – remove duplicated normalization and
  unnecessary formatting layers without changing saved settings or transcript output.

## [1.6.1] - 2026-10-13

### Fixed

- **macOS permissions after updates** – releases are signed with a stable
  certificate, so Microphone, Accessibility and Input Monitoring stay granted
  after an update. The first update from 1.6.0 or earlier asks for them once more.

## [1.6.0] - 2026-10-13

### Added

- **Update window on macOS and Windows** – shows checking, download progress,
  scrollable release notes and the install button. Automatic updates open it
  once per version without taking focus; the menu entry reopens it at any time.

### Fixed

- **Local Whisper updates on Windows** – every release includes the
  `-Local.zip` package again, which Local Whisper installations require.
- **Switching to the API-only installer** – after a successful installation
  it removes Local Whisper leftovers, so future updates use the API-only package.
- **Unreachable install button on macOS** – long release notes no longer push
  the confirmation buttons off screen.

## [1.5.0] - 2026-10-13

### Added

- **Windows tray menu like the macOS menu bar** – shows the version, live status
  and hint, and adds Open Log File and Export Redacted Diagnostics.

### Changed

- **Windows settings match macOS** – a centered tab bar shows all tabs, dropdown
  arrows and checkmarks are drawn, and window height, type scale, footer and
  every tab follow the macOS layout, including the Setup “Try it” card.
- **Windows overlay matches macOS** – same height, corner radius, 15 px
  semibold label and teal success color.

### Fixed

- **Vocabulary edits on Windows** – Save & Apply also saves pending vocabulary
  edits, as on macOS, and warns if they cannot be written.
- **Long overlay text on Windows** – labels end in an ellipsis instead of being
  clipped on both sides; live transcripts keep their newest words.
- **macOS “Try it” card** – no longer shows “(nicht konfiguriert)” as a hotkey.

## [1.4.2] - 2026-10-13

### Fixed

- **Local MLX transcription on macOS** – include the missing `mlx-whisper`
  package so the local model can preload in the released app.
- **Incomplete macOS packages** – full builds reject missing local backend
  dependencies and validate MLX operations and mel-filter assets in the app
  inside the DMG before publication.

## [1.4.1] - 2026-10-13

### Fixed

- **Packaged macOS update checks** – the updater loads the app's existing CA
  bundle in addition to host trust, allowing verified HTTPS requests without
  a separate Python certificate installation.

## [1.4.0] - 2026-10-13

### Added

- **In-app updates for macOS and Windows** – packaged apps check GitHub releases
  in the background, download the matching installer, verify its SHA-256, and
  show release notes before a confirmed restart. Updates wait for dictation to
  finish. Mac updates restore the previous bundle if the replacement move fails;
  Windows Local Whisper installations keep their installer variant.
- **Tag-triggered releases** – annotated version tags build both standard
  installers and publish the release only after its assets are uploaded.

### Changed

- **Less repeated UI work** – settings, prompt editing, history, and status
  displays reuse feedback and avoid redundant refresh work.
- **Refreshed app icons** – packaged apps use icons generated from the new
  PulseScribe SVG artwork.


## [1.3.0] - 2026-08-04

### Added

- **Windows: adaptive stop tail** – when the audio tail was already silent for
  ~200 ms at hotkey release (the speaker finished talking – the common case),
  the stop grace shrinks to ~50 ms instead of the configured 0.20–0.30 s, so
  text appears noticeably faster. Releasing mid-word keeps the full
  conservative tail, so final words are never clipped. Applies to streaming
  and REST capture; disable via `PULSESCRIBE_WINDOWS_ADAPTIVE_STOP_TAIL=false`.

### Fixed

- **Audio and streaming lifecycle leaks** – Deepgram stop watchers, warm-stream
  forwarders, sender/listener tasks, and native microphone streams are now
  terminated or closed on initialization, connection, listener, stop, and
  cancellation failures. PortAudio close deadlocks remain tracked and block
  unsafe retry accumulation until the app is restarted.
- **Abandoned worker accumulation on macOS** – watchdog-abandoned recording
  workers can no longer be replaced while still alive, preventing retained
  audio buffers, provider calls, and native resources from growing per retry.
- **CUDA and local preload worker accumulation** – timed-out CUDA loads are
  deduplicated in process-exit-safe daemon workers, while Windows startup and
  settings reloads share one coalescing local-model preload owner.
- **Deepgram SDK pinned to 5.x** – `deepgram-sdk` 7.x removed the 5.x module
  paths the streaming provider relies on (`deepgram.extensions.types.sockets`
  for `ListenV1ControlMessage`), silently breaking KeepAlive/Finalize/
  CloseStream control messages. Requirements now pin `deepgram-sdk>=5,<6`.

### Changed

- **Windows: `snappy` latency preset is now the default** – the adaptive stop
  tail protects final words independently of the preset (releasing mid-word
  keeps the full conservative tail), so the shorter capture/finalize buffers
  no longer carry a clipping risk. `safe` remains available as an explicit
  opt-out via `PULSESCRIBE_WINDOWS_LATENCY_PRESET=safe`; invalid values still
  fall back to `safe`. The onboarding toggle now reflects the new default
  (checked = snappy/default, unchecked = safe).
- **Windows: hotkeys retrigger instantly after release** – the global 300 ms
  hotkey debounce was replaced with per-combo press-cycle tracking: key
  auto-repeat still cannot double-trigger, but after actually releasing the
  key the combo fires again immediately (important for back-to-back
  dictation).
- **Windows: hard paste sync cap** – the clipboard verify loop now uses a
  single-attempt native read (no built-in open-retry sleeps), so
  `PULSESCRIBE_WINDOWS_PASTE_SYNC_MS` is a hard upper bound even when another
  process holds the clipboard lock.
- **Windows: monotonic overlay updates** – overlay state publications carry
  the state generation; a slow old worker can no longer overwrite a newer
  overlay state (e.g. stale DONE after a new recording's LISTENING).
- **Windows: IPC test state under lock** – wizard command id and server are
  snapshotted and cleared under a dedicated lock, hardening overlapping
  IPC test runs.
- **Windows: hotkey works during DONE feedback** – a new recording can start
  immediately after a dictation finishes; the hotkey is no longer swallowed
  during the short green success feedback (~0.6s).
- **Windows: faster paste** – the fixed 50ms clipboard→Ctrl+V delay is now a
  verify loop: paste happens as soon as the clipboard read-back confirms the
  new content (typically <5ms). `PULSESCRIBE_WINDOWS_PASTE_SYNC_MS` remains
  the upper bound for slow clipboard environments (managers/RDP).
- **Deepgram: earlier finalize exit** – the empty-finalize grace window
  (`PULSESCRIBE_DEEPGRAM_EMPTY_FINALIZE_GRACE_SECONDS`) now ends as soon as a
  late final transcript arrives instead of always sleeping the full duration
  (all platforms using Deepgram streaming).
- **Windows: responsiveness boost** – the daemon now requests 1ms system timer
  resolution (`timeBeginPeriod`) and `ABOVE_NORMAL` process priority at
  startup (best-effort, disable via
  `PULSESCRIBE_WINDOWS_RESPONSIVENESS_BOOST=false`). Tightens internal 10-20ms
  polls and keeps hotkey/audio handling snappy under system load.

- **Windows: snappier transitions** – hotkey press/release actions no longer run
  inside the pynput low-level keyboard hook callback. Heavy work (recording
  start/stop, REST capture join, sounds) is dispatched to a dedicated FIFO
  worker, eliminating sporadic system-wide input lag and delayed hold-release
  handling.
- **Windows: decoupled tray updates** – `Shell_NotifyIcon` icon/title updates
  now run coalesced (latest-wins) in a background worker so state transitions
  never wait on a slow Explorer. The tray icon now also reflects the
  LISTENING → RECORDING transition.
- **Windows: paste before history I/O** – transcripts are pasted before the
  history file is written (incl. potential rotation), so the visible
  "text appears" moment no longer waits on disk I/O.

## [1.2.0] - 2025-12-27

### Added

- **Windows support** with dedicated daemon (`pulsescribe_windows.py`)
- **Settings GUI** for Windows with PySide6 (`ui/settings_windows.py`)
- **Onboarding wizard** for first-time Windows setup (`ui/onboarding_wizard_windows.py`)
- **Mica backdrop effect** for Windows 11 22H2+ (modern acrylic look)
- **GPU-accelerated overlay** with PySide6 (`ui/overlay_pyside6.py`)
- Centralized animation logic (`ui/animation.py`) for cross-platform consistency
- PyInstaller spec for Windows EXE builds
- **Inno Setup installer** for Windows (`installer_windows.iss`)
  - Start Menu entries, optional Desktop shortcut
  - Autostart option (adds to Windows startup)
  - Clean uninstall with optional settings removal
  - Per-user install (no admin rights required)
- PowerShell build script (`build_windows.ps1`) for automated builds
- Default hotkeys for Windows (Toggle: Ctrl+Alt+R, Hold: Ctrl+Win)
- RTF (Real-Time Factor) display after transcription
- Auto-reload settings without restart (Windows)
- `--settings` CLI flag for bundled EXE
- Local mode: detailed logging + CUDA timeout (120s)
- Slim build variant (`--slim`) for smaller app size
- **`-Local` build flag** for Windows: includes CUDA Whisper (~4GB) for offline use

### Changed

- Synchronized animations between Windows and macOS
- Tuned animation constants to match macOS feel
- Improved CUDA to CPU fallback with compute_type reset
- Intelligent auto-scroll for logs viewer in Settings

### Fixed

- Hold flag reset in `_stop_recording()` on Windows
- Multiple settings/onboarding windows opening simultaneously
- NVIDIA DLL directories dynamically discovered for cuDNN/cuBLAS
- UTF-8 encoding for prompts.toml on Windows
- Clipboard restore after paste
- Subprocess stdout deadlock prevention (DEVNULL)
- Last word cutoff in Deepgram streaming (drain audio queue before shutdown)
- PySide6 not loading in bundled EXE (missing shiboken6 bindings)

## [1.1.1] - 2025-12-24

### Fixed

- **Critical:** Crash on macOS 26 (Tahoe) due to UI updates from background threads
  - All UI updates now dispatched to main thread via `NSOperationQueue.mainQueue()`
- Missing loading feedback when model loads on-demand (without preload)
- Model name not updating after settings change

### Changed

- Phase-based loading status ("Loading turbo...", "Warming up...")
- Blue loading animation in overlay (distinct from orange transcribing animation)
- Thread-safe `_update_state()` with automatic main-thread dispatching

## [1.1.0] - 2025-12-20

### Added

- **Lightning Mode:** `lightning-whisper-mlx` backend for ~4x faster local transcription on Apple Silicon
- Loading indicator in menu bar during model download/init
- Automatic Lightning → MLX fallback on errors
- 33 new unit tests for Lightning backend

### Fixed

- `[Errno 30] Read-only file system: 'mlx_models'` when running from DMG
  - Lightning models now stored in `~/.pulsescribe/lightning_models/`
- `beam_size` ENV variable incorrectly applied to Lightning/MLX backends
- `language="auto"` now correctly triggers auto-detection

### Changed

- Removed legacy Raycast daemon/IPC code
- Added `mlx_models/` to `.gitignore`

## [1.0.0] - 2025-12-15

### Added

- **System-wide dictation workflow**
  - Global hotkeys (Toggle + Hold-to-record / Push-to-talk)
  - Voice activity detection for fast start/stop
  - Instant feedback via menu bar + animated overlay (~170ms ready time)
  - Auto-paste: copies to clipboard + sends Cmd+V

- **Multiple transcription providers**
  - Deepgram (WebSocket streaming, ~300ms latency)
  - Groq (REST, very fast Whisper on LPU)
  - OpenAI (REST, GPT-4o Transcribe, highest quality)
  - Local (offline, no API costs)
    - `whisper`: openai-whisper (PyTorch), MPS on Apple Silicon
    - `faster`: faster-whisper (CTranslate2), CPU-optimized
    - `mlx`: mlx-whisper (MLX/Metal), Apple Silicon GPU

- **LLM post-processing ("Refine")**
  - Removes filler words, fixes grammar, formats paragraphs
  - Context-aware style based on active app (email/chat/code/default)
  - Spoken punctuation/formatting commands
  - Providers: Groq, OpenAI, OpenRouter

- **Advanced local performance tuning**
  - Settings UI with local knobs (device, warmup, fast decoding, etc.)
  - Built-in presets for common macOS setups (including MLX presets)

- **Custom vocabulary**
  - `~/.pulsescribe/vocabulary.json` for domain-specific terms

- **Native UI**
  - Menu bar status (🎤 🔴 ⏳ ✅ ❌)
  - Always-on-top overlay with animated waveform
  - Settings/Welcome window with Advanced tab

### Configuration

- User data in `~/.pulsescribe/`
  - `.env`: persistent settings
  - `logs/pulsescribe.log`: main log file
  - `startup.log`: emergency startup log
  - `vocabulary.json`: custom vocabulary

---

For detailed release notes, see `docs/releases/`.

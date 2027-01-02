# Security & Privacy

[🇩🇪 Deutsche Version](SICHERHEIT.md)

This document describes how PulseScribe handles your audio, transcripts, credentials, permissions, updates, and diagnostics.

## Data Handling

### Audio Data

| Aspect | Behavior |
|--------|----------|
| **Permanent storage** | Audio is **never permanently stored** by PulseScribe |
| **Recordings that could not be copied** | If copying a recording to the clipboard fails in `audio_clipboard` mode, the desktop app and daemon move the WAV file to `~/.pulsescribe/kept-recordings/` (Unix modes: folder `0700`, file `0600`) and delete it on the first start after 7 days. The log names the file path. The CLI keeps a `--record` recording there in the same way if its transcription fails, and deletes expired ones before the next `--record`. If the move fails in the app or daemon, the file stays in a `kept` folder inside PulseScribe's temporary audio folder under the same rules |
| **In-memory vs. temp files** | Deepgram streaming and local ASR keep captured audio in memory; cloud REST uploads (`openai`, `groq`, `deepgram` REST, `openai_compatible`) and CLI `--record` / transcoding write a short-lived temporary WAV (desktop/daemon dictations for `openai`, `groq`, and PulseScribe Pro: Ogg Opus, or WAV if encoding fails) with owner-only Unix permissions (`0600` file in desktop/daemon; `0700` temp directory in CLI) and delete it immediately after use |
| **Transmission** | Sent directly to your configured provider (`deepgram`, `openai`, `groq`, or `openai_compatible`) |
| **Offline mode** | With `PULSESCRIBE_MODE=local`, `PULSESCRIBE_REFINE=false`, and `PULSESCRIBE_AUDIO_REFINE=false`, both audio and transcripts stay strictly on your device |
| **Retention** | Check your chosen cloud provider's API data retention policy |

### Transcripts

| Aspect | Behavior |
|--------|----------|
| **Local history (Desktop & Daemon)** | Saved locally in `~/.pulsescribe/history.jsonl` (Unix mode `0600`; timestamp, transcript text, mode, language, optional app context, and `refined` flag; size-rotated at 10 MiB). View, delete single entries, or clear all under **Settings → History** |
| **CLI (`pulsescribe`)** | Writes to `stdout` (and optionally clipboard via `--copy`); does **not** write to `history.jsonl` |
| **Clipboard** | In the desktop app, `PULSESCRIBE_AUTO_PASTE=true` pastes via `⌘V`/`Ctrl+V` and restores **previously readable plain text** from the clipboard afterward; if the clipboard was empty or held only non-text data (such as an image), the transcript remains on the clipboard. Set `PULSESCRIBE_AUTO_PASTE=false` to copy without pasting (headless `pulsescribe-daemon` accepts `--no-clipboard-restore`) |
| **Logs** | Normal logs record metadata (character counts, durations, status) rather than full transcripts; provider errors redact credentials and response bodies |

### Log Files

Logs are written to `~/.pulsescribe/logs/`:

```text
~/.pulsescribe/logs/
├── pulsescribe.log     # Active log (Unix mode 0600, logs/ dir 0700)
└── pulsescribe.log.1   # Single backup rotated at 5 MiB
```

- **Log contents:** Timestamps, status transitions, timing metadata, and sanitized error summaries.
- **Not logged:** Raw audio data and API keys (`RedactedEnv` and provider error summaries strip credentials).

## API Key Storage

API keys are stored in **plaintext** in `~/.pulsescribe/.env` (the CLI `pulsescribe` also loads `./.env` from the current working directory at lower priority if present):

```bash
# ~/.pulsescribe/.env (only keys for providers you use)
DEEPGRAM_API_KEY=...
OPENAI_API_KEY=...
GROQ_API_KEY=...
OPENROUTER_API_KEY=...
GEMINI_API_KEY=...
OPENAI_COMPATIBLE_API_KEY=...   # optional; OPENAI_API_KEY is never sent to own servers
PULSESCRIBE_REFINE_API_KEY=...  # optional; server for `openai_compatible` refinement
```

### Unix File Permissions & Recommendations

When created or updated by PulseScribe, `~/.pulsescribe/` (and its `logs/` and `kept-recordings/` folders) is enforced as owner-only (`0700` on Unix) and all managed user files (`.env`, `preferences.json`, `prompts.toml`, `history.jsonl`, `vocabulary.json`, `logs/pulsescribe.log`, and `diagnostics-*.json`) are created atomically or opened with owner-only permissions (`0600` on Unix; pre-existing directories and files with looser permissions are tightened on the next write).

1. **Restrict manually created `.env` files:** If you create `~/.pulsescribe/.env` manually, set owner-only permissions:
   ```bash
   chmod 600 ~/.pulsescribe/.env
   ```
2. **Never commit secrets:** Keep `.env` out of version control (`.gitignore` already excludes it in this repository).
3. **Least privilege & rotation:** Scope API keys narrowly and rotate them periodically.

> **Note:** OS keychain integration is not yet implemented.

## Required Permissions

### macOS

| Permission | Reason | How to Enable |
|------------|--------|---------------|
| **Microphone** | Audio recording (`NSMicrophoneUsageDescription`) | System Settings → Privacy & Security → Microphone → Enable PulseScribe |
| **Accessibility** | Keyboard simulation for auto-paste (`⌘V`) | System Settings → Privacy & Security → Accessibility → Add PulseScribe |
| **Input Monitoring** | `CGEventTap` for hold-to-record hotkeys and modifier-only shortcuts (`fn`, `capslock`) | System Settings → Privacy & Security → Input Monitoring → Enable PulseScribe |

**Notes:**
- Standard **toggle shortcuts** (such as `f19` or `cmd+shift+r`) use Carbon `RegisterEventHotKey` and require neither Accessibility nor Input Monitoring.
- **Hold hotkeys** and modifier shortcuts (`fn`, `capslock`) use Quartz `CGEventTap`.
- Official macOS releases are signed with a pinned certificate so permissions survive updates; local ad-hoc builds require re-authorizing Accessibility after each rebuild.

### Windows

| Permission | Reason | How to Enable |
|------------|--------|---------------|
| **Microphone** | Audio recording | Granted via Windows privacy prompt on first use |

**Notes:**
- Global hotkeys require no elevated permissions, but Windows UIPI prevents non-elevated hooks from firing inside elevated (Administrator) windows.

## Application & Update Security

- **Verified In-App Updates:** Installed desktop builds fetch GitHub Release metadata and packages over HTTPS-only redirects, enforce strict size caps, and verify every download against its SHA-256 checksum before staging (macOS DMGs also pass `codesign --verify --deep --strict`; Windows NSIS `.exe` installers are unsigned and verified by SHA-256). See [UPDATES.md](UPDATES.md).
- **WebView Hardening:** The Tauri v2 settings UI runs lazily (0 WebViews when closed) under a local-only CSP (`default-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self'`).

## Network Security

See [NETWORK.md](NETWORK.md) for required endpoints, firewall rules, proxy behavior, and complete offline setup.

## Provider Security

| Provider | Role | Data Handling | Privacy Policy |
|----------|------|---------------|----------------|
| **Deepgram** | Transcription | Audio streamed/uploaded to `api.deepgram.com` | [deepgram.com/privacy](https://deepgram.com/privacy) |
| **OpenAI** | Transcription / Refine | Check OpenAI API data usage policy | [openai.com/policies/privacy-policy](https://openai.com/policies/privacy-policy) |
| **Groq** | Transcription / Refine | Check Groq API data retention settings | [groq.com/privacy-policy](https://groq.com/privacy-policy) |
| **OpenRouter** | Refine | Routes transcript to selected upstream LLM providers | [openrouter.ai/privacy](https://openrouter.ai/privacy) |
| **Google Gemini** | Refine | Check Gemini API data usage terms | [ai.google.dev/gemini-api/terms](https://ai.google.dev/gemini-api/terms) |
| **Own server** (`openai_compatible`) | Transcription / Refine | Audio or transcript goes only to the URL you configured (a gateway may forward it to its upstream provider); use HTTPS outside a trusted LAN. With `PULSESCRIBE_AUDIO_REFINE=true`, audio-mode recordings go to `PULSESCRIBE_REFINE_BASE_URL` and, if that fails, to the provider set in `PULSESCRIBE_MODE` | Self-hosted |
| **Local** (`PULSESCRIBE_MODE=local`, `PULSESCRIBE_REFINE=false`, `PULSESCRIBE_AUDIO_REFINE=false`) | Transcription | All processing stays on-device | No external transmission |

## Diagnostics Export

**Settings → Diagnostics → Export Diagnostics** writes a restricted (`0600` on Unix) JSON bundle to `~/.pulsescribe/diagnostics-YYYYMMDD-HHMMSS.json` containing:

- App version, OS, architecture, compiled local ASR capabilities, and OS permission status
- Redacted settings snapshot
- Audio input device list and local model installation statuses
- The last **120 lines** of `~/.pulsescribe/logs/pulsescribe.log`

**Automatic redaction:**
- API keys are never exported raw — only a short masked hint (`mask_secret`, e.g. `abc…wxyz` or `••••`) and configured booleans are included.
- `OPENAI_COMPATIBLE_BASE_URL` and `PULSESCRIBE_REFINE_BASE_URL` strip embedded credentials, query parameters, and fragments.
- Log lines matching `api_key=`, `bearer `, `authorization:`, `token=`, `sk-`, or `gsk_` are replaced with `[REDACTED_LOG_LINE]`.

> **Review before sharing:** Local directory paths (such as installed model paths) and microphone names remain in the JSON export — review the file before posting it publicly.

## Security Best Practices

1. **Use fully offline mode for sensitive content:**
   ```bash
   # In ~/.pulsescribe/.env
   PULSESCRIBE_MODE=local
   PULSESCRIBE_REFINE=false
   PULSESCRIBE_AUDIO_REFINE=false
   ```
2. **Disable auto-paste in sensitive workflows:** Turn off **Auto-Paste Transcript** in **Settings → General** (or set `PULSESCRIBE_AUTO_PASTE=false`) so text is only copied to the clipboard.
3. **Manage local transcript history:** Delete sensitive entries or clear `~/.pulsescribe/history.jsonl` under **Settings → History → Clear All**.
4. **Use HTTPS for own servers:** Only use plain `http://` for `OPENAI_COMPATIBLE_BASE_URL` and `PULSESCRIBE_REFINE_BASE_URL` inside a trusted private LAN.
5. **Review diagnostics & logs before sharing** and keep PulseScribe updated.

## Reporting Security Issues

For security vulnerabilities, please **do not** open a public GitHub issue.

Instead, report them privately via GitHub's private vulnerability reporting feature or contact the maintainer directly.

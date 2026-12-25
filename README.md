# PulseScribe

[![Rust CI](https://github.com/KLIEBHAN/pulsescribe/actions/workflows/rust.yml/badge.svg)](https://github.com/KLIEBHAN/pulsescribe/actions/workflows/rust.yml)

[🇩🇪 Deutsche Version](README.de.md)

**Voice input for macOS and Windows** – inspired by [Wispr Flow](https://wisprflow.ai).

Press a hotkey, speak, release – your text appears. That's it.

<p align="center">
  <img src="docs/assets/demo.gif" alt="PulseScribe Demo" width="700">
</p>

## Features

- **Real-time Streaming** – ~300 ms latency with Deepgram live WebSockets
- **Live Text Offline** – native Rust local ASR on macOS and Windows (Apple Neural Engine CoreML for Parakeet, Metal/CPU `whisper-rs`, and `sherpa-onnx`) shows live text in the overlay using the active model with zero extra RAM, or with an optional Nemotron streaming model for any local model
- **Multiple Providers** – Deepgram, OpenAI, Groq, self-hosted OpenAI-compatible servers (`openai_compatible`), or fully offline local models
- **LLM Post-processing** – Clean up transcriptions with Groq, OpenAI, OpenRouter, Gemini, or self-hosted OpenAI-compatible servers (`openai_compatible`)
- **Context Awareness** – Adjusts writing style based on the active app (email, chat, code)
- **Visual Feedback** – Native GPU-rendered floating overlay shows status, audio levels, live text, and paste or clipboard errors
- **Audio File Transcription & History** – Transcribe existing audio files from the tray menu (**Transcribe Audio File…**), in Finder (**Open With → PulseScribe**), or via CLI, copy the last session dictation via **Copy Last Transcript**, and search earlier transcripts under **Settings → History**

## Table of Contents

- [Installation](#installation)
- [Quick Start](#quick-start)
- [Hotkey Configuration](#hotkey-configuration)
- [Provider Selection](#provider-selection)
- [LLM Post-Processing](#llm-post-processing)
- [Known Limitations](#known-limitations)
- [Troubleshooting](#troubleshooting)
- [Documentation](#documentation)

---

## Installation

### Pre-built Installers (Recommended)

Download from [Releases](https://github.com/KLIEBHAN/pulsescribe/releases):
- **macOS (Apple Silicon):** `PulseScribe-{version}-macOS-arm64-Full.dmg` (local + cloud) or `PulseScribe-{version}-macOS-arm64-Slim.dmg` (cloud-only)
- **Windows (x64):** `PulseScribe-{version}-Windows-x64-Full-Setup.exe` (local + cloud) or `PulseScribe-{version}-Windows-x64-Slim-Setup.exe` (cloud-only)

Installed builds check GitHub Releases automatically in the background and support SHA-256-verified in-app updates via **Check for Updates…** in the menu bar/tray or the button at the bottom of the settings window. See [Updates and Releases](docs/UPDATES.md).

**macOS permissions required:**
- **Microphone** – System Settings → Privacy & Security → Microphone
- **Accessibility** – For auto-paste (`⌘V` simulation)
- **Input Monitoring** – For hold-to-record hotkeys

### Build from Source (Rust)

Requires Rust ≥ 1.88 (`cmake` for `--features all-local`, plus Xcode / Swift 6 on macOS 14+ for `local-coreml`):

```bash
git clone https://github.com/KLIEBHAN/pulsescribe.git && cd pulsescribe

# Cloud-only desktop app (Slim)
cargo run --release -p pulsescribe-desktop

# Full desktop app with local offline ASR (FluidAudio CoreML/ANE on macOS arm64 + whisper-rs + sherpa-onnx)
cargo run --release -p pulsescribe-desktop --features all-local
```

**Autostart:** Enable **Launch at Login** directly in **Settings → General**. See [Building macOS](docs/BUILDING_MACOS.md) and [Building Windows](docs/BUILDING_WINDOWS.md) for installer packaging.

---

## Quick Start

### 1. Get an API Key *(skip for offline local mode)*

| Provider | Free Tier | Get Key |
|----------|-----------|---------|
| **Deepgram** (recommended) | $200 credit | [console.deepgram.com](https://console.deepgram.com) |
| **Groq** | Free tier | [console.groq.com](https://console.groq.com) |
| **OpenAI** | Pay-as-you-go | [platform.openai.com](https://platform.openai.com/api-keys) |

### 2. Configure

Configure directly in the desktop app under **Settings → General**, or copy `.env.example`:

```bash
mkdir -p ~/.pulsescribe
cp .env.example ~/.pulsescribe/.env
nano ~/.pulsescribe/.env
```

Minimal `~/.pulsescribe/.env`:

```bash
DEEPGRAM_API_KEY=your_key_here
PULSESCRIBE_MODE=deepgram
```

Choose a microphone in **Settings → General → Microphone**, then click **Save changes** to apply it from the next recording. **System default** follows your OS input device, and **Refresh** reloads the device list. If a saved microphone is unavailable, PulseScribe falls back to an available input device automatically.

### 3. Start & Use

Launch **PulseScribe** from `/Applications` (macOS), the Start Menu (Windows), or from source via `cargo run --release -p pulsescribe-desktop`.

**Default hotkeys:**
- **macOS:** Hold `Fn` (Globe key) → speak → release
- **Windows:** Hold `Ctrl+Win` → speak → release, or press `Ctrl+Alt+R` → speak → press `Ctrl+Alt+R` again

All settings and Deepgram streaming timeouts hot-reload automatically when saved and are documented in [docs/CONFIGURATION.md](docs/CONFIGURATION.md).

---

## Hotkey Configuration

### Modes

| Mode | Behavior | Best For |
|------|----------|----------|
| **Hold** (default) | Hold key → speak → release | Quick dictation |
| **Toggle** | Press → speak → press again | Longer recordings |

Both modes can be active simultaneously.

### Configuration

Under **Settings → General → Hotkeys**, click **Record** and press the keys, or edit `~/.pulsescribe/.env`:

```bash
# Hold-to-record (push-to-talk)
PULSESCRIBE_HOLD_HOTKEY=fn          # macOS default (Fn/Globe key)
PULSESCRIBE_HOLD_HOTKEY=ctrl+win    # Windows default

# Toggle (press-start, press-stop)
PULSESCRIBE_TOGGLE_HOTKEY=f19       # Recommended for macOS
PULSESCRIBE_TOGGLE_HOTKEY=ctrl+alt+r # Windows default
```

### Supported Formats

| Format | Examples |
|--------|----------|
| Function keys | `f1`, `f12`, `f19` |
| Single keys | `fn`, `capslock`, `space`, `tab`, `esc` |
| Combinations | `cmd+shift+r`, `ctrl+alt+space`, `ctrl+win` |

### Visual Feedback

The overlay is monochrome; color only marks outcomes. The status line always stays in the same place; live text and errors appear above it.

| Status | Overlay | Meaning |
|--------|---------|---------|
| Listening | Dimmed microphone, low bars, "Listening…" | Hotkey pressed, waiting for speech |
| Recording | Bars follow your voice, live text above the status line | Speech detected, recording |
| Preparing / Transcribing / Refining | Line with a soft light sweeping across, status text | Model loading, processing, LLM post-processing |
| Done | Green check mark, "Pasted" | Text pasted |
| No speech | Amber warning icon, "No speech" | Nothing was pasted |
| Paste/copy failed | Amber "Not pasted" with the next step, × | Transcript copied or available via Copy Last Transcript |
| Error | Red "Error" with cause and next step, × | Error occurred |

Errors and paste/copy failures stay visible until you click × or start the next recording; otherwise clicks pass through the overlay.

---

## Provider Selection

| Provider | Latency | Method | Best For |
|----------|---------|--------|----------|
| **Deepgram** | ~300 ms | WebSocket | Daily cloud use (default) |
| **Groq** | ~1 s | REST | Free tier, fast |
| **OpenAI** | ~2–3 s | REST | High accuracy, SRT/VTT (`whisper-1`) |
| **Local** | ~28–81 ms (ANE) / varies | CoreML/ANE, `whisper-rs`, `sherpa-onnx` | Offline, privacy |
| **Own server** (`openai_compatible`) | LAN-dependent | REST | Self-hosted Whisper/Parakeet server |

```bash
# In ~/.pulsescribe/.env
PULSESCRIBE_MODE=deepgram  # or: openai, groq, local, openai_compatible (own server, see docs/CONFIGURATION.md)
```

### Local Mode (Offline)

Install the **Full** installer (includes FluidAudio CoreML/ANE on macOS Apple Silicon, `whisper-rs` Metal/CPU, and `sherpa-onnx` CPU) or build with `--features all-local`, then choose **Local Offline ASR** in **Settings → General** (or manage downloads under **Settings → Local Models**). Missing curated offline models are downloaded automatically on startup or first dictation.

```bash
# In ~/.pulsescribe/.env
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=parakeet-ultra   # default: large-v3-turbo
```

See [Local Backends](docs/LOCAL_BACKENDS.md) for all models, engines, and live-preview options.

---

## LLM Post-Processing

Enable refine to clean up transcriptions:

- Removes filler words (um, uh, like)
- Corrects grammar and punctuation
- Interprets voice commands ("new paragraph" → ¶)

```bash
# In ~/.pulsescribe/.env
PULSESCRIBE_REFINE=true
PULSESCRIBE_REFINE_PROVIDER=groq  # Default (free tier)
```

### Context Awareness

PulseScribe detects the active app and adjusts writing style:

| Context | Apps | Style |
|---------|------|-------|
| `email` | Mail, Outlook, Spark, Thunderbird | Formal, complete sentences |
| `chat` | Slack, Discord, Messages, Telegram, WhatsApp, Signal | Casual, concise |
| `code` | VS Code, Cursor, Zed, Xcode, Terminal, Ghostty | Technical, preserve terms |

### Voice Commands

With refine enabled, spoken English and German commands work automatically:

| Speak | Result |
|-------|--------|
| "new paragraph" / "neuer Absatz" | ¶ |
| "comma" / "Komma" | `,` |
| "question mark" / "Fragezeichen" | `?` |

See [Configuration Reference](docs/CONFIGURATION.md) for all refine options.

---

## Known Limitations

| Area | Limitation |
|------|------------|
| **Platforms** | Desktop installers target macOS (Apple Silicon) and Windows (x64); Linux desktop is not yet supported |
| **LLM Refine** | Requires an LLM provider (Groq, OpenAI, OpenRouter, Gemini, or your own OpenAI-compatible server) |
| **Windows Local ASR** | Runs on CPU only (no CUDA/GPU acceleration compiled into Windows builds) |
| **Unsigned Source Builds** | macOS: Re-authorize Accessibility after each local ad-hoc rebuild |

---

## Troubleshooting

| Problem | Solution |
|---------|----------|
| API key missing | Set `DEEPGRAM_API_KEY` (or your chosen provider key) in Settings → General or `~/.pulsescribe/.env` |
| Microphone not working | Check OS microphone permissions and selected input device in Settings → General |
| No permission | Grant Microphone + Accessibility + Input Monitoring in System Settings (macOS) |
| Auto-paste fails | Re-add PulseScribe in Accessibility settings (macOS) or use **Copy Last Transcript** |

**Logs:** `~/.pulsescribe/logs/pulsescribe.log`

**Diagnostics:** Settings → Diagnostics → Export Diagnostics

For more solutions, see the [full troubleshooting section](#detailed-troubleshooting) below.

---

## Documentation

| Document | Description |
|----------|-------------|
| [Configuration Reference](docs/CONFIGURATION.md) | All settings and environment variables |
| [CLI Reference](docs/CLI_REFERENCE.md) | Command-line options for `pulsescribe` (`pulsescribe-cli`) |
| [Local Backends](docs/LOCAL_BACKENDS.md) | Offline transcription setup |
| [Security & Privacy](docs/SECURITY.md) | Data handling and permissions |
| [Network Requirements](docs/NETWORK.md) | Endpoints and firewall rules |
| [Building macOS](docs/BUILDING_MACOS.md) | App bundle and DMG creation |
| [Building Windows](docs/BUILDING_WINDOWS.md) | EXE and NSIS installer creation |
| [Updates & Releases](docs/UPDATES.md) | Release process and update checks |
| [Contributing](CONTRIBUTING.md) | Development setup and guidelines |

---

## CLI Usage

For scripting and automation, use the standalone `pulsescribe` CLI (`crates/cli`):

```bash
# Transcribe file
pulsescribe audio.mp3

# Record from microphone
pulsescribe --record --copy

# With LLM post-processing
pulsescribe --record --refine --context email
```

From a source checkout, run `cargo run --release -p pulsescribe-cli -- <args>`. See [CLI Reference](docs/CLI_REFERENCE.md) for all options.

---

## Detailed Troubleshooting

### Auto-Paste Not Working (macOS App Bundle)

**Symptom:** Accessibility shows as missing even though PulseScribe is listed.

**Cause:** Locally built ad-hoc signed bundles change code signature hash on rebuild. Official releases use a pinned signing certificate so permissions persist across updates.

**Solution:**
1. System Settings → Privacy & Security → Accessibility
2. Remove PulseScribe (minus button)
3. Re-add PulseScribe (plus button or drag & drop)

### Clipboard Behavior

- By default, the desktop app pastes the transcript automatically (`PULSESCRIBE_AUTO_PASTE=true`) and **restores your previous clipboard contents** afterward.
- To copy transcripts to the clipboard without auto-pasting, disable **Auto-Paste Transcript** in **Settings → General** (or set `PULSESCRIBE_AUTO_PASTE=false`).
- When running the headless daemon (`pulsescribe-daemon`), pass `--no-clipboard-restore` to keep the transcript in the clipboard after pasting.

### Log Files

```bash
# Rotating desktop/daemon log (max 5 MiB -> pulsescribe.log.1)
~/.pulsescribe/logs/pulsescribe.log
```

### Common Issues

| Problem | Solution |
|---------|----------|
| Local model missing | Download it in Settings → Local Models (or trigger one dictation for auto-download) |
| Slim build cannot run local mode | Install the **Full** release or rebuild with `--features all-local` |
| Transcription slow | Use `deepgram`, `groq`, `parakeet-ultra`, or a smaller local model (`large-v3-turbo-q5_0`) |
| Deepgram cuts last word | Increase `PULSESCRIBE_DEEPGRAM_TAIL_PADDING_SECONDS` or `PULSESCRIBE_DEEPGRAM_EMPTY_FINALIZE_GRACE_SECONDS` |

---

## License

MIT License – see [LICENSE](LICENSE) for details.

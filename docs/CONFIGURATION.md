# Configuration Reference

[🇩🇪 Deutsche Version](KONFIGURATION.md)

Complete reference for all PulseScribe runtime configuration options. Configure settings directly in the desktop app (**Settings → General**) or via environment variables and `~/.pulsescribe/.env`.

## Quick Setup

- **Desktop App:** Open **Settings → General**. Saving writes to `~/.pulsescribe/.env` and hot-reloads the running daemon automatically.
- **Manual / CLI:** Create or edit `~/.pulsescribe/.env`:

```bash
mkdir -p ~/.pulsescribe
nano ~/.pulsescribe/.env
```

### Priority Order

- **CLI (`pulsescribe`):** CLI arguments > Process environment > `~/.pulsescribe/.env` > `./.env` > Defaults
- **Desktop App & Daemon:**
  - On startup: Process environment > `~/.pulsescribe/.env` > Defaults
  - On hot-reload (when `~/.pulsescribe/.env` changes): `~/.pulsescribe/.env` > Process environment > Defaults (process-only variables absent from `.env` are preserved)

`.env` files support `${VAR}` and `${VAR:-default}` expansion, except `PULSESCRIBE_INPUT_DEVICE`, which is always parsed literally.

---

## API Keys

At least one API key is required for cloud transcription (none are needed for `PULSESCRIBE_MODE=local`):

| Variable             | Provider                   | Get Key                                                                 |
| -------------------- | -------------------------- | ----------------------------------------------------------------------- |
| `DEEPGRAM_API_KEY`   | Deepgram (default)         | [console.deepgram.com](https://console.deepgram.com) – $200 free credit |
| `OPENAI_API_KEY`     | OpenAI                     | [platform.openai.com](https://platform.openai.com/api-keys)             |
| `GROQ_API_KEY`       | Groq                       | [console.groq.com](https://console.groq.com) – free tier                |
| `OPENROUTER_API_KEY` | OpenRouter (for Refine)    | [openrouter.ai](https://openrouter.ai/keys)                             |
| `GEMINI_API_KEY`     | Google Gemini (for Refine) | [aistudio.google.com](https://aistudio.google.com/apikey)               |

---

## Transcription

### Provider Selection

| Variable                | Values                                                     | Default    | Description                                                     |
| ----------------------- | ---------------------------------------------------------- | ---------- | --------------------------------------------------------------- |
| `PULSESCRIBE_MODE`      | `deepgram`, `openai`, `groq`, `local`, `openai_compatible` | `deepgram` | Transcription provider (daemon also accepts legacy alias `api` for `openai`) |
| `PULSESCRIBE_MODEL`     | Provider-specific                                          | Auto       | Override provider default in `deepgram`, `openai`, and `groq`. `local` uses `PULSESCRIBE_LOCAL_MODEL` and `openai_compatible` uses `OPENAI_COMPATIBLE_MODEL`; only the CLI falls back to this value there |
| `PULSESCRIBE_LANGUAGE`  | ISO-639-1 code (`de`, `en`, …) or `auto`                   | `auto`     | Language hint (explicit codes improve accuracy)                 |
| `PULSESCRIBE_STREAMING` | `true`, `false`                                            | `true`     | Live WebSocket streaming for Deepgram                           |

With `PULSESCRIBE_LANGUAGE=auto` or unset, Deepgram REST requests enable [language detection](https://developers.deepgram.com/docs/language-detection) (`detect_language=true`). Deepgram WebSocket streaming uses [multilingual recognition](https://developers.deepgram.com/docs/multilingual-code-switching) (`language=multi`, Nova-2/Nova-3) because streaming does not support `detect_language`. An explicit code such as `de` is passed unchanged.

### Provider-Specific Models

| Provider       | Default Model       | Common Models                                                                                          |
| -------------- | ------------------- | ------------------------------------------------------------------------------------------------------ |
| **Deepgram**   | `nova-3`            | `nova-3`, `nova-2`                                                                                     |
| **OpenAI**     | `gpt-transcribe`    | `gpt-transcribe`, `whisper-1` (required for SRT/VTT; OpenAI retires it, `gpt-4o-transcribe`, and `gpt-4o-mini-transcribe` on Feb 26, 2027) |
| **Groq**       | `whisper-large-v3`  | `whisper-large-v3`, `whisper-large-v3-turbo`                                                       |
| **Local**      | `large-v3-turbo`    | `parakeet-ultra`, `parakeet-v3`, `large-v3-turbo`, `large-v3-turbo-q5_0`, `large-v3-turbo-german`, `canary-1b-v2`, `cohere-transcribe`, `qwen3-asr-0.6b`, `large-v3`, `medium`, `small`, `base`, `tiny` ([Local Backends](LOCAL_BACKENDS.md)) |
| **Own server** | `whisper-1`         | Server-specific, e.g. `whisper-1`, `large-v3-turbo`, `parakeet-ultra`                                  |

### Own Server (OpenAI-Compatible)

`PULSESCRIBE_MODE=openai_compatible` uploads each recording to a server implementing OpenAI's transcription endpoint (`POST /audio/transcriptions`), such as a local or LAN Whisper/Parakeet server. Configure it in **Settings → General** (choose **OpenAI-Compatible Endpoint**) or via `.env`:

| Variable                     | Example                   | Description                                                                                                                            |
| ---------------------------- | ------------------------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| `OPENAI_COMPATIBLE_BASE_URL` | `http://mac-mini:7860/v1` | Required. API base URL including `/v1`. Plain `http://` sends audio and key unencrypted — use only in a trusted LAN, otherwise HTTPS   |
| `OPENAI_COMPATIBLE_API_KEY`  | –                         | Optional. Only if your server requires a key; `OPENAI_API_KEY` is never sent here                                                      |
| `OPENAI_COMPATIBLE_MODEL`    | `large-v3-turbo`          | Optional. Model name expected by your server (defaults to `whisper-1` if unset)                                                        |

- In **Settings → General**, **Server Model** lists models discovered from `GET /models` (loaded on open, URL edit, or **Refresh**), or accepts any custom model name. In the CLI, `--model` overrides `OPENAI_COMPATIBLE_MODEL`.
- Requests `response_format=json`, passes custom vocabulary as OpenAI `prompt` (comma-separated, up to 50 terms / 2,000 characters), retries transient HTTP 503 busy responses with bounded backoff (`250 / 500 / 1000 / 2000 ms`, capped at `2000 ms` across 7 retries / `9.75 s` total), and reads only `text` (no SRT/VTT).

---

## Deepgram Streaming

Applies to Deepgram live WebSocket streaming on **macOS and Windows**. Changes take effect on settings hot-reload without restarting.

| Variable                                            | Range              | Default | Description                                                                                                       |
| --------------------------------------------------- | ------------------ | ------- | ----------------------------------------------------------------------------------------------------------------- |
| `PULSESCRIBE_DEEPGRAM_WARM_WEBSOCKET`               | `true`, `false`    | `true`  | Preconnect the next Deepgram WebSocket session for minimal start latency; each socket is used once and replaced   |
| `PULSESCRIBE_DEEPGRAM_TAIL_PADDING_SECONDS`         | `0`–`5` s          | `0.25`  | Trailing silence appended before `Finalize` to protect final syllables                                            |
| `PULSESCRIBE_DEEPGRAM_EMPTY_FINALIZE_GRACE_SECONDS` | `0`–`5` s          | `0.25`  | Extra wait if Deepgram acknowledges `Finalize` with no transcript yet (exits early as soon as a late final arrives) |
| `PULSESCRIBE_DEEPGRAM_KEEPALIVE_INTERVAL_SECONDS`   | `1`–`8` s          | `3`     | KeepAlive interval for an idle preconnected WebSocket                                                             |
| `PULSESCRIBE_DEEPGRAM_FINALIZE_SEND_TIMEOUT`        | `0.05`–`10` s      | `1.0`   | Hard deadline for sending `Finalize`                                                                              |
| `PULSESCRIBE_DEEPGRAM_CLOSE_STREAM_SEND_TIMEOUT`    | `0.05`–`10` s      | `0.5`   | Hard deadline for sending `CloseStream`                                                                           |
| `PULSESCRIBE_DEEPGRAM_CLOSE_TIMEOUT`                | `0`–`10` s         | `0.5`   | Hard deadline for the WebSocket close handshake                                                                   |
| `PULSESCRIBE_DEEPGRAM_KEEPALIVE_SEND_TIMEOUT`       | `0.05`–`10` s      | `1.0`   | Hard deadline for sending a warm-socket KeepAlive (timed-out sockets are discarded and replaced)                  |

---

## LLM Post-Processing (Refine)

Removes filler words, fixes grammar and punctuation, and formats paragraphs (30 s per-request timeout; falls back to the original transcript on error):

| Variable                      | Values                                   | Default           | Description                                                                   |
| ----------------------------- | ---------------------------------------- | ----------------- | ----------------------------------------------------------------------------- |
| `PULSESCRIBE_REFINE`          | `true`, `false`                          | `false`           | Enable LLM post-processing                                                    |
| `PULSESCRIBE_REFINE_PROVIDER` | `groq`, `openai`, `openrouter`, `gemini`, `openai_compatible` | `groq`            | LLM provider                                                                  |
| `PULSESCRIBE_REFINE_MODEL`    | Provider-specific                        | Provider default  | Override provider's default refine model                                      |
| `PULSESCRIBE_REFINE_BASE_URL` | URL including `/v1` | unset | Server for `openai_compatible`: any OpenAI-compatible chat API, e.g. `http://localhost:8317/v1`. This provider requires `PULSESCRIBE_REFINE_MODEL` |
| `PULSESCRIBE_REFINE_API_KEY` | – | unset | Optional key for that server. Kept separate from `OPENAI_COMPATIBLE_API_KEY`, which belongs to the transcription server |
| `PULSESCRIBE_REFINE_REASONING_EFFORT` | e.g. `low`, `medium`, `high`, `xhigh`, `max` | unset (model default) | Reasoning effort for `openai_compatible`, sent as `reasoning_effort`. Higher levels take longer. A level the model does not support makes the request fail |
| `PULSESCRIBE_AUDIO_REFINE` | `true`, `false` | `false` | In `audio_clipboard` mode: send the recording straight to the refine model, see [below](#refining-recordings-without-transcription) |
| `PULSESCRIBE_VOICE_COMMANDS`  | `true`, `false`                          | `true`            | Desktop/daemon: prepend spoken punctuation and paragraph command instructions |

### Refining Recordings Without Transcription

With `PULSESCRIBE_RECORDING_MODE=audio_clipboard` (or its secondary hotkey) and `PULSESCRIBE_AUDIO_REFINE=true`, the model receives the recording together with the prompt for the active app. Its text is pasted and saved to the history like a transcript. A transcription provider is only used as a fallback.

```bash
PULSESCRIBE_RECORDING_MODE=audio_clipboard
PULSESCRIBE_AUDIO_REFINE=true
PULSESCRIBE_REFINE_PROVIDER=openai_compatible
PULSESCRIBE_REFINE_BASE_URL=http://localhost:8317/v1
PULSESCRIBE_REFINE_MODEL=gpt-6.3-astra
```

- Requires `openai_compatible` and a model that accepts audio input. The recording is sent as Ogg Opus in an `input_audio` part of `/chat/completions`.
- The request timeout is 30 s plus half the recording length, at most 5 minutes.
- If the server cannot be reached within 3 s or the request fails, the provider set in `PULSESCRIBE_MODE` transcribes the recording and its text is pasted without refinement. With a cloud provider, the recording is then sent there. The overlay and menu bar name the reason.
- If that provider is not set up either (for example a missing key or a local model that is not downloaded), the WAV file is copied to the clipboard but not pasted automatically.
- With `PULSESCRIBE_AUDIO_REFINE=false`, the audio mode only copies the file and contacts no server.

### Refine Models by Provider

| Provider       | Default Model            | Other Common Models                                    |
| -------------- | ------------------------ | ------------------------------------------------------ |
| **Groq**       | `openai/gpt-oss-120b`    | `openai/gpt-oss-20b`                                   |
| **OpenAI**     | `gpt-6-luna`             | `gpt-6.1-terra` (uses OpenAI Responses API; OpenAI retires `gpt-4o` and `gpt-4o-mini` on Jan 14, 2027) |
| **OpenRouter** | `openai/gpt-oss-120b`    | `openai/gpt-6-luna`, `anthropic/claude-haiku-5.5`         |
| **Gemini**     | `gemini-3-flash-preview` | `gemini-3.1-pro-preview`                               |
| **OpenAI-compatible** | none, must be set | Any chat model of your server, e.g. `gpt-6.3-astra` |

### Gemini Thinking Optimization

Configured automatically based on the Gemini model ID:

| Model Family              | Flash                                 | Pro / Others                       |
| ------------------------- | ------------------------------------- | ---------------------------------- |
| **Gemini 3** (`gemini-3*`) | `thinkingLevel: MINIMAL`              | `thinkingLevel: LOW`               |
| **Gemini 2.5** (`gemini-2.5*`) | `thinkingBudget: 0`               | `thinkingBudget: 128`              |

### Context Awareness

| Variable                   | Values                             | Description                                        |
| -------------------------- | ---------------------------------- | -------------------------------------------------- |
| `PULSESCRIBE_CONTEXT`      | `default`, `email`, `chat`, `code` | Force writing context (overrides app detection)    |
| `PULSESCRIBE_APP_CONTEXTS` | JSON object                        | Custom app-to-context mappings (case-insensitive)  |

**Auto-detection:** Matches the frontmost app against built-in defaults (e.g. Mail/Outlook/Spark/Thunderbird → `email`; Slack/Discord/Telegram/WhatsApp/Messages/Signal → `chat`; VS Code/Cursor/Zed/PyCharm/IntelliJ IDEA/Xcode/Terminal/iTerm2/Ghostty → `code`).

**Resolution priority:** CLI `--context` > `PULSESCRIBE_CONTEXT` > Frontmost app (`PULSESCRIBE_APP_CONTEXTS` > `prompts.toml` > built-in defaults) > `default`

```bash
PULSESCRIBE_APP_CONTEXTS='{"MyApp": "chat", "CustomIDE": "code"}'
```

### OpenRouter Routing Options

| Variable                     | Values          | Default | Description                                                                                 |
| ---------------------------- | --------------- | ------- | ------------------------------------------------------------------------------------------- |
| `OPENROUTER_PROVIDER_ORDER`  | Comma-separated | unset   | Preferred upstream providers, e.g. `Together,DeepInfra`                                     |
| `OPENROUTER_ALLOW_FALLBACKS` | `true`, `false` | `true`  | Allow fallback providers when `OPENROUTER_PROVIDER_ORDER` is set                            |

---

## Hotkeys

### Dual-Hotkey Mode (Recommended)

| Variable                              | Description                                                                   | Example              |
| ------------------------------------- | ----------------------------------------------------------------------------- | -------------------- |
| `PULSESCRIBE_TOGGLE_HOTKEY`           | Press-to-start, press-to-stop (primary recording mode)                        | `f19`, `ctrl+alt+r`  |
| `PULSESCRIBE_HOLD_HOTKEY`             | Hold-to-record / push-to-talk (primary recording mode)                        | `fn`, `ctrl+win`     |
| `PULSESCRIBE_SECONDARY_TOGGLE_HOTKEY` | Optional toggle shortcut for the alternate recording mode (default: disabled) | `f18`, `ctrl+alt+a`  |
| `PULSESCRIBE_SECONDARY_HOLD_HOTKEY`   | Optional hold shortcut for the alternate recording mode (default: disabled)   | `alt+space`, `alt+win` |

All configured hotkeys can be active simultaneously as long as they do not overlap. Secondary hotkeys trigger `audio_clipboard` when `PULSESCRIBE_RECORDING_MODE=transcribe`, and `transcribe` when `PULSESCRIBE_RECORDING_MODE=audio_clipboard`.

### Legacy Single-Hotkey Mode

Only evaluated when neither `PULSESCRIBE_TOGGLE_HOTKEY` nor `PULSESCRIBE_HOLD_HOTKEY` is set:

| Variable                  | Description                                 |
| ------------------------- | ------------------------------------------- |
| `PULSESCRIBE_HOTKEY`      | Single hotkey                               |
| `PULSESCRIBE_HOTKEY_MODE` | `toggle` (default) or `hold`                |

### Supported Formats & Platform Defaults

- **Formats:** Function keys (`f1`, `f12`, `f19`), single keys (`fn`, `capslock`, `space`, `tab`, `esc`), combinations (`cmd+shift+r`, `ctrl+alt+space`, `ctrl+win`).
- **Recording:** **Record** under **Settings → General → Hotkeys** and in the setup wizard enters the pressed keys. Esc cancels.
- **Key names on macOS:** Letters and symbols stand for key positions on a US keyboard. On a German keyboard, the key labeled Z is therefore `y`, and Ö is `;`. Recording enters the right name.
- **Defaults** (when no hotkey is configured):
  - **macOS:** Toggle: *(none)* · Hold: `fn` (Globe key)
  - **Windows / Linux:** Toggle: `ctrl+alt+r` · Hold: `ctrl+win`
- **Single keys (Windows):** A hotkey made of one key, such as `²`, `f5`, or `capslock`, only controls PulseScribe while it runs. The key no longer types or reaches other programs, and Caps Lock does not switch. Combinations and modifier keys still reach other programs.
- **Remapping tools (Windows):** Keys simulated by other programs such as AutoHotkey or Stream Deck trigger hotkeys like physical keys.

---

## Audio, UI & Behavior

| Variable                           | Values             | Default           | Description                                                                                           |
| ---------------------------------- | ------------------ | ----------------- | ----------------------------------------------------------------------------------------------------- |
| `PULSESCRIBE_RECORDING_MODE`       | `transcribe`, `audio_clipboard` | `transcribe` | `transcribe` transcribes speech (default); `audio_clipboard` skips transcription and copies the recorded WAV file as a real file to the clipboard, automatically deleting the temporary file about 5 minutes after it is replaced in the clipboard; if the microphone disconnects or the 2-hour limit is reached, the audio recorded so far is copied |
| `PULSESCRIBE_AUDIO_AUTO_PASTE`     | `true`, `false`    | `false`           | Optional in `audio_clipboard` mode: automatically emit `⌘V` / `Ctrl+V` after copying the WAV file (keeps the file on the clipboard until replaced) |
| `PULSESCRIBE_INPUT_DEVICE`         | Microphone name    | OS default        | Preferred input device (parsed literally, no `${VAR}` expansion)                                      |
| `PULSESCRIBE_OVERLAY`              | `true`, `false`    | `true`            | Show floating status, waveform, and live-preview overlay                                              |
| `PULSESCRIBE_SOUND`                | `true`, `false`    | `true`            | Play audio feedback cues on start/stop                                                                |
| `PULSESCRIBE_AUTO_PASTE`           | `true`, `false`    | `true`            | Paste transcript into focused app (`⌘V` / `Ctrl+V`); when `false`, copies to clipboard only           |
| `PULSESCRIBE_SHOW_RTF`             | `true`, `false`    | `false`           | Show elapsed transcription duration in seconds in completion feedback (e.g. `Transcript pasted · 1.2 s`) |
| `PULSESCRIBE_TRANSCRIBING_TIMEOUT` | `5`–`300` seconds  | `45`              | Watchdog timeout for stuck transcribing/refining states; non-streaming transcription also gets the recording length on top |
| `PULSESCRIBE_DEBUG`                | `true`, `false`    | `false`           | CLI (`pulsescribe`): enable verbose debug logging                                                     |
| `PULSESCRIBE_CONFIG_DIR`           | Directory path     | `~/.pulsescribe`  | Desktop app only: override config base directory (headless `pulsescribe-daemon` accepts `--config-dir`) |

> For transcript auto-paste (`PULSESCRIBE_AUTO_PASTE`), the desktop app automatically restores the previous clipboard contents (pass `--no-clipboard-restore` to `pulsescribe-daemon` to disable). If the microphone fails during a dictation, the speech recorded so far is transcribed and only copied: it is not pasted, and the previous clipboard contents are not restored. Audio auto-paste (`PULSESCRIBE_AUDIO_AUTO_PASTE`) does not restore the clipboard so target apps can read the WAV file; the temporary file is deleted automatically about 5 minutes after the clipboard changes (or when PulseScribe quits), so uploads of an already pasted file can finish.

---

## Local Mode

See [LOCAL_BACKENDS.md](LOCAL_BACKENDS.md) for engines, model sizes, live preview details, and source builds.

### Quick Reference

| Variable                    | Values                                                                                                                                                                   | Default          | Description                                                                                                                   |
| --------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ---------------- | ----------------------------------------------------------------------------------------------------------------------------- |
| `PULSESCRIBE_LOCAL_MODEL`   | `large-v3-turbo` (`turbo`), `large-v3-turbo-q5_0`, `large-v3-turbo-german`, `large-v3`, `medium`, `small`, `base`, `tiny`, `parakeet-ultra`, `parakeet-v3`, `canary-1b-v2`, `cohere-transcribe`, `qwen3-asr-0.6b`, or custom GGML `.bin` path | `large-v3-turbo` | Local model (only the CLI falls back to `PULSESCRIBE_MODEL`; [Local Models](LOCAL_BACKENDS.md#sherpa-onnx-and-specialized-local-models))   |
| `PULSESCRIBE_LOCAL_PREVIEW` | `true` (`on`), `streaming` (`nemotron`), `false` (`off`)                                                                                                                 | `true`           | Live text in the overlay on macOS & Windows: `true` uses the active model (Parakeet/Whisper, no extra RAM); `streaming` uses `nemotron-streaming` (682 MB manual download under Local Models, ~1.9 GB RAM while loaded) ([details](LOCAL_BACKENDS.md#live-preview)) |
| `PULSESCRIBE_SHERPA_LIB_DIR` | Directory path                                                                                                                                                          | unset            | Optional override directory for the `sherpa-onnx` `2.0.x` C-API library in source builds                                      |

Existing Hugging Face Hub snapshots (`~/.cache/huggingface/hub/`, honoring `HF_HUB_CACHE`, `HUGGINGFACE_HUB_CACHE`, `HF_HOME`, `XDG_CACHE_HOME`) are reused read-only without duplicating model weights.

---

## File Paths

| Path                                  | Description                                                       |
| ------------------------------------- | ----------------------------------------------------------------- |
| `~/.pulsescribe/`                     | User configuration directory                                      |
| `~/.pulsescribe/.env`                 | User settings and API keys                                        |
| `~/.pulsescribe/preferences.json`     | UI preferences and onboarding state                               |
| `~/.pulsescribe/history.jsonl`        | Local dictation history                                           |
| `~/.pulsescribe/vocabulary.json`      | Custom vocabulary keywords                                        |
| `~/.pulsescribe/prompts.toml`         | Custom LLM prompts and app-to-context mappings                    |
| `~/.pulsescribe/kept-recordings/`     | Recordings that could not be copied, and CLI recordings that could not be transcribed; deleted after 7 days, at the next start or `--record` |
| `~/.pulsescribe/models/`              | Managed local ASR model weights                                   |
| `~/.pulsescribe/libs/`                | Optional `sherpa-onnx` `2.0.x` shared libraries (source builds)   |
| `~/.pulsescribe/logs/pulsescribe.log` | Main rotating log file (max 5 MiB → `pulsescribe.log.1`)          |

**Damaged files:** If `prompts.toml` or `vocabulary.json` has a syntax error or an invalid entry, dictation continues with the built-in prompts or without the unreadable terms, and the settings show what is wrong. Before PulseScribe saves or resets such a file, it copies it to `prompts.backup-YYYYMMDD-HHMMSS.toml` or `vocabulary.backup-YYYYMMDD-HHMMSS.json` in the same folder. If the copy fails or the file cannot be read at all, the file stays unchanged and an error is shown. The backups are readable only by you (`0600` on Unix), and PulseScribe never deletes them. A damaged `preferences.json` is backed up in the same way, without a message.

---

## Custom Vocabulary

Improve recognition of domain-specific terms in `~/.pulsescribe/vocabulary.json` (or under **Settings → Vocabulary**):

```json
{
  "keywords": ["Anthropic", "Claude", "Kubernetes", "OAuth", "GraphQL"]
}
```

- **Model-level biasing:** Deepgram (`keyterm` on `nova-3*` / `keywords` otherwise, up to 100 terms), OpenAI (`prompt`, except `gpt-4o-transcribe-diarize`, up to 50 terms / 2,000 chars or 224 UTF-8 bytes for `whisper-1`), Groq (`prompt`, up to 50 terms / 224 UTF-8 bytes), Local Whisper (`initial_prompt`, up to 50 terms), `qwen3-asr-0.6b` (hotwords, up to 20 terms / 200 chars), Own Server (`openai_compatible`, `prompt`, up to 50 terms / 2,000 chars).
- **Deterministic post-correction:** Applied automatically to plain-text transcripts across all local and cloud models (including `parakeet-ultra`, `parakeet-v3`, `canary-1b-v2`, `cohere-transcribe`, Groq, and OpenAI) before optional LLM refinement.

---

## Custom Prompts

Customize LLM prompts and app mappings in `~/.pulsescribe/prompts.toml` (or under **Settings → Prompts**):

```toml
[voice_commands]
instruction = """
Custom voice command instructions...
"""

[prompts.email]
prompt = """
Custom email context prompt...
"""

[prompts.chat]
prompt = """
Custom chat context prompt...
"""

[app_contexts]
"MyApp" = "email"
CustomIDE = "code"
```

Missing or invalid TOML entries fall back automatically to the built-in defaults (see [damaged files](#file-paths)). App mappings accept the contexts `default`, `email`, `chat`, and `code`; the settings reject any other context when saving.

---

## Example Configurations

### Fastest Cloud Setup (Deepgram + Groq Refine)

```bash
DEEPGRAM_API_KEY=your_key
GROQ_API_KEY=your_groq_key

PULSESCRIBE_MODE=deepgram
PULSESCRIBE_LANGUAGE=en
PULSESCRIBE_REFINE=true
PULSESCRIBE_REFINE_PROVIDER=groq
```

### Privacy-Focused (Fully Offline Local)

```bash
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=parakeet-ultra   # or large-v3-turbo / large-v3-turbo-german
PULSESCRIBE_LANGUAGE=de
PULSESCRIBE_LOCAL_PREVIEW=true
# No API keys needed
```

### High Quality (OpenAI)

```bash
OPENAI_API_KEY=your_key

PULSESCRIBE_MODE=openai
PULSESCRIBE_MODEL=gpt-transcribe
PULSESCRIBE_REFINE=true
PULSESCRIBE_REFINE_PROVIDER=openai
```

### Own Whisper / Parakeet Server in the LAN

```bash
PULSESCRIBE_MODE=openai_compatible
OPENAI_COMPATIBLE_BASE_URL=http://mac-mini:7860/v1
PULSESCRIBE_LANGUAGE=de
# Optional: OPENAI_COMPATIBLE_MODEL=parakeet-ultra
```

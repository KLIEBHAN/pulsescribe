# Configuration Reference

[🇩🇪 Deutsche Version](KONFIGURATION.md)

Complete reference for all PulseScribe configuration options. Settings can be configured via environment variables or `~/.pulsescribe/.env`.

## Quick Setup

```bash
# Copy example configuration
cp .env.example ~/.pulsescribe/.env

# Edit with your API keys
nano ~/.pulsescribe/.env
```

**Priority order:** CLI arguments > Environment variables > `.env` file > Defaults

---

## API Keys

At least one API key is required for cloud transcription:

| Variable             | Provider                   | Get Key                                                                 |
| -------------------- | -------------------------- | ----------------------------------------------------------------------- |
| `DEEPGRAM_API_KEY`   | Deepgram (recommended)     | [console.deepgram.com](https://console.deepgram.com) – $200 free credit |
| `OPENAI_API_KEY`     | OpenAI                     | [platform.openai.com](https://platform.openai.com/api-keys)             |
| `GROQ_API_KEY`       | Groq                       | [console.groq.com](https://console.groq.com) – free tier                |
| `OPENROUTER_API_KEY` | OpenRouter (for Refine)    | [openrouter.ai](https://openrouter.ai/keys)                             |
| `GEMINI_API_KEY`     | Google Gemini (for Refine) | [aistudio.google.com](https://aistudio.google.com/apikey)               |

---

## Transcription

### Provider Selection

| Variable                | Values                                | Default  | Description                                |
| ----------------------- | ------------------------------------- | -------- | ------------------------------------------ |
| `PULSESCRIBE_MODE`      | `deepgram`, `openai`, `groq`, `local`, `openai_compatible` | `openai` | Transcription provider       |
| `PULSESCRIBE_MODEL`     | Provider-specific                     | Auto     | Override provider's default model          |
| `PULSESCRIBE_LANGUAGE`  | `de`, `en`, `auto`, etc.              | `auto`   | Language code (explicit improves accuracy) |
| `PULSESCRIBE_STREAMING` | `true`, `false`                       | `true`   | WebSocket streaming for Deepgram           |

With `PULSESCRIBE_LANGUAGE=auto` or an unset language, Deepgram REST requests enable [language detection](https://developers.deepgram.com/docs/language-detection) (`detect_language=true`). Deepgram streaming uses [multilingual recognition](https://developers.deepgram.com/docs/multilingual-code-switching) (`language=multi`, Nova-2/Nova-3), because language detection is not supported for streaming. An explicit language such as `de` is sent unchanged. Omitting both options would make Deepgram [default to English](https://developers.deepgram.com/docs/language).

### Provider-Specific Models

| Provider     | Models                                                     | Recommended         |
| ------------ | ---------------------------------------------------------- | ------------------- |
| **Deepgram** | `nova-3`, `nova-2`                                         | `nova-3`            |
| **OpenAI**   | `gpt-4o-transcribe`, `gpt-4o-mini-transcribe`, `whisper-1` | `gpt-4o-transcribe` |
| **Groq**     | `whisper-large-v3`, `distil-whisper-large-v3-en`           | `whisper-large-v3`  |
| **Local**    | `tiny`, `base`, `small`, `medium`, `large`, `turbo`        | `turbo`             |
| **Own server** | Server-specific, for example `whisper-1`, `large-v3-turbo` | `whisper-1`       |

### Own Server (OpenAI-compatible)

`PULSESCRIBE_MODE=openai_compatible` uploads each recording to your own server that implements OpenAI's transcription API (`POST /audio/transcriptions`), for example a Whisper server on another computer in your network. Transcription starts after you stop recording; there is no live text. In Settings → Providers, choose the mode `openai_compatible` and enter the Server URL and optionally the Server Model, or set the variables below in `.env`.

| Variable                     | Example                    | Description                                                        |
| ---------------------------- | -------------------------- | ------------------------------------------------------------------ |
| `OPENAI_COMPATIBLE_BASE_URL` | `http://mac-mini:7860/v1`  | Required. API base URL including `/v1`. Plain `http://` sends audio and key unencrypted: use it only in a trusted LAN, otherwise HTTPS |
| `OPENAI_COMPATIBLE_API_KEY`  | –                          | Optional. Only if your server checks a key; `OPENAI_API_KEY` is never sent there |
| `OPENAI_COMPATIBLE_MODEL`    | `large-v3`                 | Optional. Model name your server expects. Without it PulseScribe sends `whisper-1`; servers map that name differently or reject it, so check your server's model names |

In Settings, the Server Model field lists the models your server reports at `GET /models` (loaded when the page opens, after editing the Server URL, or with Refresh); you can always type a name instead. On the command line, `--model` overrides `OPENAI_COMPATIBLE_MODEL`. PulseScribe requests JSON (`response_format=json`), sends configured custom vocabulary keywords as OpenAI `prompt` (comma-separated, up to 50 terms / 2,000 characters), and uses only the `text` field of the answer, so subtitle formats such as SRT are not available in this mode.

---

## LLM Post-Processing (Refine)

Removes filler words, fixes grammar, formats paragraphs:

| Variable                      | Values                                   | Default               | Description                |
| ----------------------------- | ---------------------------------------- | --------------------- | -------------------------- |
| `PULSESCRIBE_REFINE`          | `true`, `false`                          | `false`               | Enable LLM post-processing |
| `PULSESCRIBE_REFINE_PROVIDER` | `groq`, `openai`, `openrouter`, `gemini` | `openai`              | LLM provider               |
| `PULSESCRIBE_REFINE_MODEL`    | Provider-specific                        | `openai/gpt-oss-120b` | Model for refine           |

### Refine Models by Provider

| Provider       | Recommended Models                                         |
| -------------- | ---------------------------------------------------------- |
| **Groq**       | `llama-3.3-70b-versatile`, `mixtral-8x7b-32768`            |
| **OpenAI**     | `gpt-4o`, `gpt-4o-mini`                                    |
| **OpenRouter** | `openai/gpt-4o`, `anthropic/claude-3.5-sonnet`             |
| **Gemini**     | `gemini-3-flash-preview` (default), `gemini-3-pro-preview` |

### Gemini Thinking Level

Gemini 3 models use automatic `thinking_level` optimization for transcript refinement:

| Model                                | Thinking Level | Notes                                        |
| ------------------------------------ | -------------- | -------------------------------------------- |
| **Flash** (`gemini-3-flash-preview`) | `minimal`      | Fastest latency, ideal for quick corrections |
| **Pro** (`gemini-3-pro-preview`)     | `low`          | `minimal` not supported on Pro               |

This is configured automatically based on the model name – no manual configuration needed.

### Context Awareness

| Variable                   | Values                             | Description                              |
| -------------------------- | ---------------------------------- | ---------------------------------------- |
| `PULSESCRIBE_CONTEXT`      | `email`, `chat`, `code`, `default` | Force context (overrides auto-detection) |
| `PULSESCRIBE_APP_CONTEXTS` | JSON                               | Custom app-to-context mappings           |

**Auto-detection:** PulseScribe detects the active app and adjusts writing style:

- **email:** Mail, Outlook, Spark → Formal, complete sentences
- **chat:** Slack, Discord, Messages → Casual, concise
- **code:** VS Code, Cursor, Terminal → Technical, preserve terms

Example custom mapping:

```bash
PULSESCRIBE_APP_CONTEXTS='{"MyApp": "chat", "CustomIDE": "code"}'
```

### OpenRouter Options

| Variable                     | Description                                |
| ---------------------------- | ------------------------------------------ |
| `OPENROUTER_PROVIDER_ORDER`  | Provider order, e.g., `Together,DeepInfra` |
| `OPENROUTER_ALLOW_FALLBACKS` | Allow fallback providers: `true`/`false`   |

---

## Hotkeys

### Dual-Hotkey Mode (Recommended)

| Variable                    | Description                   | Example             |
| --------------------------- | ----------------------------- | ------------------- |
| `PULSESCRIBE_TOGGLE_HOTKEY` | Press-to-start, press-to-stop | `f19`, `ctrl+alt+r` |
| `PULSESCRIBE_HOLD_HOTKEY`   | Hold-to-record (push-to-talk) | `fn`, `ctrl+win`    |

Both hotkeys can be active simultaneously.

### Legacy Single-Hotkey Mode

| Variable                  | Description                               |
| ------------------------- | ----------------------------------------- |
| `PULSESCRIBE_HOTKEY`      | Single hotkey (overridden by TOGGLE/HOLD) |
| `PULSESCRIBE_HOTKEY_MODE` | `toggle` or `hold`                        |

### Supported Hotkey Formats

| Format        | Examples                                    |
| ------------- | ------------------------------------------- |
| Function keys | `f1`, `f12`, `f19`                          |
| Single keys   | `fn`, `capslock`, `space`, `tab`, `esc`     |
| Combinations  | `cmd+shift+r`, `ctrl+alt+space`, `ctrl+win` |

### Platform Defaults

| Platform    | Toggle       | Hold             |
| ----------- | ------------ | ---------------- |
| **macOS**   | (none)       | `fn` (Globe key) |
| **Windows** | `ctrl+alt+r` | `ctrl+win`       |

---

## UI & Behavior

| Variable                        | Values          | Default | Description                               |
| ------------------------------- | --------------- | ------- | ----------------------------------------- |
| `PULSESCRIBE_OVERLAY`           | `true`, `false` | `true`  | Show animated overlay                     |
| `PULSESCRIBE_DOCK_ICON`         | `true`, `false` | `true`  | Show Dock icon (macOS)                    |
| `PULSESCRIBE_SHOW_RTF`          | `true`, `false` | `false` | Show Real-Time Factor after transcription |
| `PULSESCRIBE_CLIPBOARD_RESTORE` | `true`, `false` | `false` | Restore previous clipboard after paste    |

### Windows Recording Tail

| Variable                                  | Values                              | Default          | Description                                         |
| ----------------------------------------- | ----------------------------------- | ---------------- | --------------------------------------------------- |
| `PULSESCRIBE_WINDOWS_LATENCY_PRESET`      | `snappy`, `safe`, `compat`, `conservative` | `snappy` | Uses short Windows capture/finalize buffers by default; the adaptive stop tail protects final words independently of the preset. Set `safe` for conservative buffers if final words still get clipped on your microphone. Invalid values fall back to `safe`. |
| `PULSESCRIBE_WINDOWS_STOP_GRACE_SECONDS`  | `0`-`2.0` seconds                   | `0.20` (`snappy`, default), `0.30` (`safe`) | Keep recording briefly after hotkey release on Windows to avoid clipped final words. |
| `PULSESCRIBE_WINDOWS_ADAPTIVE_STOP_TAIL`  | `true`, `false`                     | `true` | Shorten the stop grace to ~50 ms when the audio tail was already silent for ~200 ms at hotkey release (the speaker finished talking), so text appears faster. Releasing mid-word keeps the full stop grace. Evaluated at stop time, so it works with settings reload. |
| `PULSESCRIBE_WINDOWS_PASTE_SYNC_MS`        | `0`-`500` milliseconds              | `50` | Upper bound for the clipboard sync check before sending Ctrl+V on Windows. PulseScribe pastes as soon as the clipboard read-back confirms the new content (typically <5 ms); this cap only applies when confirmation fails (e.g. clipboard managers/RDP). `0` skips the check entirely. |
| `PULSESCRIBE_WINDOWS_RESPONSIVENESS_BOOST` | `true`, `false`                     | `true` | Applies best-effort process tweaks at daemon startup: 1 ms system timer resolution (`timeBeginPeriod`) for tighter internal polling and `ABOVE_NORMAL` process priority for reliable hotkey/audio handling under load. Requires restart. |
| `PULSESCRIBE_DEEPGRAM_EMPTY_FINALIZE_GRACE_SECONDS` | `0`-e.g. `1.0` seconds     | `0.10` (`snappy`, default), `0.25` (`safe`) | Extra wait after Deepgram acknowledges Finalize without a transcript, in case the final transcript arrives late. Ends early as soon as a late final transcript arrives. Applies to Deepgram streaming on all platforms; requires restart. |
| `PULSESCRIBE_DEEPGRAM_WARM_WEBSOCKET`      | `true`, `false`                     | `true` | Preconnect the next Deepgram streaming session on Windows. Each socket is consumed once and replaced after `CloseStream`. |
| `PULSESCRIBE_DEEPGRAM_KEEPALIVE_INTERVAL_SECONDS` | `1`-`8` seconds              | `3` | KeepAlive interval for an unused preconnected Deepgram socket. |
| `PULSESCRIBE_DEEPGRAM_FINALIZE_SEND_TIMEOUT` | `0.05`-`10` seconds | `1.0` | Hard deadline for sending Deepgram `Finalize`. A timeout skips the response wait and closes the connection without another control send. Applies to Deepgram streaming on all platforms. |
| `PULSESCRIBE_DEEPGRAM_CLOSE_STREAM_SEND_TIMEOUT` | `0.05`-`10` seconds | `0.5` | Hard deadline for sending `CloseStream`; listener cleanup still runs after a timeout. Applies to Deepgram streaming on all platforms. |
| `PULSESCRIBE_DEEPGRAM_KEEPALIVE_SEND_TIMEOUT` | `0.05`-`10` seconds | `1.0` | Hard deadline for a warm-socket KeepAlive; timed-out sockets are discarded and replenished. Applies wherever warm Deepgram sockets are enabled. |

Set stop grace to `0` to disable the extra tail capture. Changing `PULSESCRIBE_WINDOWS_LATENCY_PRESET`, `PULSESCRIBE_WINDOWS_RESPONSIVENESS_BOOST`, `PULSESCRIBE_DEEPGRAM_EMPTY_FINALIZE_GRACE_SECONDS`, the KeepAlive interval, or a Deepgram control-send timeout requires restarting PulseScribe; the other Windows values above are read when settings reload.

### Windows Latency Diagnostics

| Variable                                      | Values          | Default | Description                               |
| --------------------------------------------- | --------------- | ------- | ----------------------------------------- |
| `PULSESCRIBE_WINDOWS_LATENCY_DIAGNOSTICS`     | `true`, `false` | `false` | Log privacy-safe timing events for Windows recording runs. |
| `PULSESCRIBE_WINDOWS_LATENCY_DIAGNOSTICS_FILE` | `true`, `false` | `true` when diagnostics are enabled | Also append structured JSONL to `~/.pulsescribe/logs/windows_latency.jsonl`. |

The diagnostics record event names, durations, mode, and success flags only — no audio and no transcript text.

### macOS Latency Diagnostics

| Variable                                      | Values          | Default | Description                               |
| --------------------------------------------- | --------------- | ------- | ----------------------------------------- |
| `PULSESCRIBE_MACOS_LATENCY_DIAGNOSTICS`       | `true`, `false` | `false` | Log privacy-safe end-to-end timings for accepted macOS recording runs. |
| `PULSESCRIBE_MACOS_LATENCY_DIAGNOSTICS_FILE`  | `true`, `false` | `true` when diagnostics are enabled | Append structured JSONL to `~/.pulsescribe/logs/macos_latency.jsonl`. |
| `PULSESCRIBE_MACOS_LATENCY_DIAGNOSTICS_PATH`  | file path       | default JSONL path | Override the JSONL destination. |

The macOS trace contains monotonic relative timings, mode, streaming flags, outcome, and numeric/boolean provider metadata. It excludes audio, transcript and clipboard text, prompts, hotkeys, application names, paths, and credentials. Stable `durations_ms` fields can be aggregated directly into P50/P95 values.

### RTF (Real-Time Factor)

Performance indicator shown in overlay when `PULSESCRIBE_SHOW_RTF=true`:

| RTF  | Meaning                  | Example (10s audio) |
| ---- | ------------------------ | ------------------- |
| 0.3x | 3× faster than real-time | 3s processing       |
| 1.0x | Real-time                | 10s processing      |
| 2.0x | 2× slower than real-time | 20s processing      |

---

## Local Mode

See [LOCAL_BACKENDS.md](LOCAL_BACKENDS.md) for detailed local mode configuration.

### Quick Reference

| Variable                               | Values                                          | Default | Description                       |
| -------------------------------------- | ----------------------------------------------- | ------- | --------------------------------- |
| `PULSESCRIBE_LOCAL_BACKEND`            | `whisper`, `faster`, `mlx`, `lightning`, `auto` | `auto`  | Local backend                     |
| `PULSESCRIBE_MLX_QUANT`                | `8bit`, `4bit`, `none`                           | `8bit`  | MLX weight quantization           |
| `PULSESCRIBE_LOCAL_MODEL`              | `tiny`...`large`, `turbo`, `large-v3-turbo-german`, `parakeet-ultra`, `parakeet-v3`, `canary-1b-v2`, `cohere-transcribe`, `qwen3-asr-0.6b` | `turbo` | Model ([Local Models](LOCAL_BACKENDS.md#sherpa-onnx-and-specialized-local-models)) |
| `PULSESCRIBE_DEVICE`                   | `auto`, `mps`, `cpu`, `cuda`                    | `auto`  | Compute device                    |
| `PULSESCRIBE_LOCAL_WARMUP`             | `true`, `false`, `auto`                         | `auto`  | Warmup on startup                 |
| `PULSESCRIBE_LOCAL_KEEPALIVE_INTERVAL` | `0`-`300` (seconds)                             | `60`    | Keep-Alive interval (0=disabled)  |
| `PULSESCRIBE_LOCAL_IDLE_UNLOAD_MINUTES` | minutes, e.g. `15`                             | unset   | macOS: free the model after this idle time; the next dictation loads it while you speak |
| `PULSESCRIBE_LOCAL_PREVIEW`            | `true`, `false`, `streaming`                    | `true`  | macOS: live text in the overlay while you speak. `true`: from Whisper (MLX with a fast model such as turbo). `streaming`: from a second model, with every local model (0.7 GB download, about 1.9 GB memory) ([details](LOCAL_BACKENDS.md#live-preview)) |

---

## File Paths

| Path                                  | Description                       |
| ------------------------------------- | --------------------------------- |
| `~/.pulsescribe/`                     | User configuration directory      |
| `~/.pulsescribe/.env`                 | User settings (priority 1)        |
| `~/.pulsescribe/logs/pulsescribe.log` | Main log file (rotating, max 1MB) |
| `~/.pulsescribe/startup.log`          | Emergency startup log             |
| `~/.pulsescribe/vocabulary.json`      | Custom vocabulary                 |
| `~/.pulsescribe/prompts.toml`         | Custom prompts                    |

---

## Custom Vocabulary

Improve recognition of domain-specific terms in `~/.pulsescribe/vocabulary.json`:

```json
{
  "keywords": ["Anthropic", "Claude", "Kubernetes", "OAuth", "GraphQL"]
}
```

**Model-level biasing:** Deepgram, OpenAI (`prompt`, except `gpt-4o-transcribe-diarize`), Groq (`prompt`, capped to Whisper's 224-token window), Local Whisper, `qwen3-asr-0.6b`, Own Server (`openai_compatible`, sent as OpenAI `prompt`)
**Deterministic local post-correction:** Applied automatically to plain-text transcripts across all local and cloud models (including `parakeet-ultra`, `parakeet-v3`, `canary-1b-v2`, `cohere-transcribe`, Groq, and OpenAI) before optional LLM refinement.

---

## Custom Prompts

Customize LLM prompts in `~/.pulsescribe/prompts.toml`:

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

**Priority:** CLI > ENV > Custom TOML > Hardcoded defaults

---

## Example Configurations

### Fastest Setup (Deepgram + Groq)

```bash
DEEPGRAM_API_KEY=your_key
GROQ_API_KEY=your_groq_key

PULSESCRIBE_MODE=deepgram
PULSESCRIBE_LANGUAGE=en
PULSESCRIBE_REFINE=true
PULSESCRIBE_REFINE_PROVIDER=groq
```

### Privacy-Focused (Local Only)

```bash
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_BACKEND=mlx
PULSESCRIBE_LOCAL_MODEL=turbo
PULSESCRIBE_LANGUAGE=de
# No API keys needed
```

### High Quality (OpenAI)

```bash
OPENAI_API_KEY=your_key

PULSESCRIBE_MODE=openai
PULSESCRIBE_MODEL=gpt-4o-transcribe
PULSESCRIBE_REFINE=true
PULSESCRIBE_REFINE_PROVIDER=openai
```

### Own Whisper Server in the LAN

```bash
PULSESCRIBE_MODE=openai_compatible
OPENAI_COMPATIBLE_BASE_URL=http://mac-mini:7860/v1
PULSESCRIBE_LANGUAGE=de
# Optional: OPENAI_COMPATIBLE_MODEL=large-v3 for the slower, more accurate model
```

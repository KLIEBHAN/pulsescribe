# CLI Reference

Complete reference for the `pulsescribe` command-line interface (`crates/cli`).

> When running from a source checkout without installing the binary, replace `pulsescribe` with `cargo run --release -p pulsescribe-cli --` (add `--features all-local` for `--mode local`).

## Basic Usage

```bash
# Transcribe an audio file
pulsescribe audio.mp3

# Record interactively from microphone (Enter starts, Enter stops)
pulsescribe --record

# Record and copy transcript to clipboard
pulsescribe --record --copy
```

- **Streams:** Only the final transcript is written to `stdout` (safe for pipes and file redirection); prompts, status notes, warnings, and logs go to `stderr`.
- **Supported audio formats:** `pulsescribe` accepts `.opus`, `.ogg`, `.oga`, `.mp3`, `.mp2`, `.mp1`, `.m4a`, `.mp4`, `.aac`, `.wav`, `.flac`, `.webm`, `.mkv`, `.aiff`, `.aif`, and `.caf` without `ffmpeg`. Formats not accepted natively by the selected cloud provider (for example `.opus`, or `.m4a`/`.mp4`/`.webm`/`.ogg` with `openai_compatible`) are transparently transcoded to 16 kHz mono WAV before upload.
- **Interactive recording (`--record`):** Prompts on `stderr` (press Enter to start, Enter to stop), captures audio using the default microphone or `PULSESCRIBE_INPUT_DEVICE`, and deletes the private temporary WAV file automatically after transcription. If the transcription fails, the recording is kept in `~/.pulsescribe/kept-recordings/` and its path is printed. After 7 days, the next `--record` or start of the app or daemon deletes it. If the microphone fails, everything recorded until then is transcribed.

## All Options

| Option | Short | Env Var | Description |
|--------|-------|---------|-------------|
| `[AUDIO]` | | | Path to an audio file (mutually exclusive with `--record`) |
| `--record` | `-r` | | Record interactively from microphone instead of reading a file |
| `--copy` | `-c` | | Copy the resulting transcript to the clipboard |
| `--mode <MODE>` | | `PULSESCRIBE_MODE` | Provider: `deepgram` *(default)*, `openai`, `groq`, `openai_compatible`, `local` |
| `--model <MODEL>` | | `PULSESCRIBE_MODEL` *(`PULSESCRIBE_LOCAL_MODEL` wins in `local`, `OPENAI_COMPATIBLE_MODEL` in `openai_compatible`)* | Model override (overrides provider default) |
| `--language <LANG>` | | `PULSESCRIBE_LANGUAGE` | ISO-639-1 language code (`de`, `en`, …) or `auto` |
| `--format <FMT>` | | | Output format: `text` *(default)*, `json`, `srt`, `vtt` (`--mode openai` only) |
| `--debug` | | `PULSESCRIBE_DEBUG` | Enable verbose debug logging on `stderr` (overridable via `RUST_LOG`) |
| `--refine` | | `PULSESCRIBE_REFINE` | Enable LLM post-processing |
| `--no-refine` | | | Disable LLM post-processing (overrides `--refine` and `PULSESCRIBE_REFINE`) |
| `--refine-provider <P>` | | `PULSESCRIBE_REFINE_PROVIDER` | LLM provider: `groq` *(default)*, `openai`, `openrouter`, `gemini`, `openai_compatible` |
| `--refine-model <M>` | | `PULSESCRIBE_REFINE_MODEL` | LLM model override for post-processing |
| `--context <CTX>` | | `PULSESCRIBE_CONTEXT` | Refinement context: `default`, `email`, `chat`, `code` |
| `--help` | `-h` | | Print usage help |
| `--version` | `-V` | | Print version |

## Provider-Specific Examples

### Deepgram (Default)

```bash
# REST upload (default model: nova-3)
pulsescribe --record --mode deepgram

# File transcription with explicit language and LLM post-processing
pulsescribe meeting.m4a --mode deepgram --language de --refine
```

> The CLI uploads recorded or existing audio via Deepgram's REST API. Live WebSocket streaming is handled by the desktop app and daemon (`pulsescribe-desktop` / `pulsescribe-daemon`).

### OpenAI

```bash
# Default model (gpt-transcribe)
pulsescribe audio.mp3 --mode openai
```

### Groq

```bash
# Default model (whisper-large-v3)
pulsescribe --record --mode groq

# English-only model
pulsescribe --record --mode groq --model whisper-large-v3-turbo
```

### Own Server (OpenAI-Compatible)

```bash
OPENAI_COMPATIBLE_BASE_URL=http://mac-mini:7860/v1 \
  pulsescribe audio.m4a --mode openai_compatible --model parakeet-ultra --language de
```

### Local (Offline)

```bash
# Default curated model (large-v3-turbo)
pulsescribe --record --mode local

# Specific curated model or custom Whisper GGML .bin file
pulsescribe audio.m4a --mode local --model parakeet-ultra --language de
pulsescribe audio.wav --mode local --model /path/to/ggml-model.bin
```

- Requires a build compiled with local ASR Cargo features (for example `--features all-local`).
- Unlike the desktop app and daemon, the CLI does **not** auto-download missing curated models. Download models once via **Settings → Local Models** in the desktop app, or pass a local Whisper GGML `.bin` path.
- See [Local Backends](LOCAL_BACKENDS.md) for curated model IDs, aliases, and engine details.

## Output Formats

`--format` is supported **only with `--mode openai`**. In all other modes (`deepgram`, `groq`, `openai_compatible`, `local`), non-`text` formats print a warning on `stderr` and output plain text.

| Format | Description | Required OpenAI Model |
|--------|-------------|-----------------------|
| `text` | Plain text *(default)* | Any OpenAI model |
| `json` | Pretty-printed JSON response (`response_format=json`) | Any OpenAI model |
| `srt` | SubRip subtitles | `--model whisper-1` |
| `vtt` | WebVTT subtitles | `--model whisper-1` |

```bash
# Generate SRT subtitles (requires --mode openai --model whisper-1, which OpenAI retires on Feb 26, 2027)
pulsescribe video.mp4 --mode openai --model whisper-1 --format srt > subtitles.srt

# Pretty-printed JSON response
pulsescribe audio.mp3 --mode openai --format json
```

> For structured OpenAI formats (`json`, `srt`, `vtt`), both vocabulary post-correction and `--refine` are skipped automatically so structured output stays valid.

## LLM Post-Processing

`--refine` cleans up transcripts using an LLM (`groq` by default; falls back to the original transcript on API errors):

- Removes filler words and fixes grammar and punctuation
- Formats into clean paragraphs while preserving the original language and meaning
- Applies custom vocabulary post-correction (`~/.pulsescribe/vocabulary.json`) beforehand
- Interprets spoken voice commands (configurable in `~/.pulsescribe/prompts.toml`)

```bash
# Default refine provider (groq, default model: openai/gpt-oss-120b)
pulsescribe --record --refine

# Explicit provider and model
pulsescribe --record --refine --refine-provider openai --refine-model gpt-6.1-terra

# Own OpenAI-compatible server (requires PULSESCRIBE_REFINE_BASE_URL and --refine-model / PULSESCRIBE_REFINE_MODEL;
# optional: PULSESCRIBE_REFINE_API_KEY and PULSESCRIBE_REFINE_REASONING_EFFORT)
PULSESCRIBE_REFINE_BASE_URL=http://localhost:8317/v1 \
  pulsescribe --record --refine --refine-provider openai_compatible --refine-model my-model

# Override PULSESCRIBE_REFINE=true from .env
pulsescribe audio.mp3 --no-refine
```

When using `--refine-provider openai_compatible`, configure `PULSESCRIBE_REFINE_BASE_URL` (required), a model via `--refine-model` or `PULSESCRIBE_REFINE_MODEL` (required), and optionally `PULSESCRIBE_REFINE_API_KEY` and `PULSESCRIBE_REFINE_REASONING_EFFORT`.

### Context Modes

In the CLI, context resolves as `--context` > `PULSESCRIBE_CONTEXT` > `default` (automatic frontmost-app detection is desktop/daemon only):

| Context | Style |
|---------|-------|
| `default` | Standard grammar and filler cleanup |
| `email` | Formal tone, complete sentences, clear paragraphs |
| `chat` | Casual, concise, preserves emojis |
| `code` | Preserves technical terms, identifiers, and camelCase/snake_case |

```bash
pulsescribe --record --refine --context email
```

### Voice Commands

Built-in voice commands interpreted during `--refine` (customizable under `[voice_commands]` in `~/.pulsescribe/prompts.toml`):

| Spoken (EN / DE) | Result |
|------------------|--------|
| "new paragraph" / "neuer Absatz" | Paragraph break |
| "new line" / "neue Zeile" | Line break |
| "period" / "Punkt" | `.` |
| "comma" / "Komma" | `,` |
| "question mark" / "Fragezeichen" | `?` |
| "exclamation mark" / "Ausrufezeichen" | `!` |
| "colon" / "Doppelpunkt" | `:` |
| "semicolon" / "Semikolon" | `;` |

## Environment Variables

**Priority order:** CLI arguments > Process environment > `~/.pulsescribe/.env` > `./.env` > Defaults

See [Configuration Reference](CONFIGURATION.md) for all options.

```bash
export PULSESCRIBE_MODE=deepgram
export PULSESCRIBE_LANGUAGE=en
export PULSESCRIBE_REFINE=true
```

## Exit Codes

| Code | Meaning |
|------|---------|
| `0` | Success |
| `1` | Runtime error (missing file, audio/decode error, provider/API error, local ASR error) |
| `2` | Invalid CLI arguments (including closed `stdin` during `--record`) |
| `130` | Interrupted with Ctrl+C during cloud transcription or refinement, or while a `--record` recording is transcribed locally (temporary audio is deleted) |

## Examples

### Quick Dictation

```bash
# Record interactively → print to stdout + copy to clipboard
pulsescribe --record --copy
```

### Batch Transcription

```bash
# Transcribe all MP3 files in the current directory
for f in *.mp3; do
  pulsescribe "$f" > "${f%.mp3}.txt"
done
```

### Generate Subtitles

```bash
# SRT subtitles via OpenAI whisper-1
pulsescribe interview.mp4 --mode openai --model whisper-1 --format srt > interview.srt
```

### German Dictation with Refinement

```bash
# German transcription with LLM cleanup
pulsescribe --record --language de --refine
```

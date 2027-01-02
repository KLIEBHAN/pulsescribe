# Local Backends Guide

[🇩🇪 Deutsche Version](LOKALE_BACKENDS.md)

PulseScribe runs offline speech recognition natively in Rust (`crates/local-asr`) with no Python runtime, `ffmpeg`, or `portaudio` required. **Full** installers bundle all native local engines; **Slim** installers are cloud-only.

## Local Engines

Engine selection is automatic based on the chosen model and platform — there is no separate backend override variable.

| Engine | Cargo Feature | Platforms & Hardware | Models |
|--------|---------------|----------------------|--------|
| **FluidAudio CoreML** | `local-coreml` | macOS Apple Silicon (macOS 14+, Apple Neural Engine) | `parakeet-ultra`, `parakeet-v3` |
| **`whisper-rs`** (`whisper.cpp` GGML) | `local-whisper` | macOS (Metal GPU), Windows (CPU, up to 8 threads) | Curated Whisper GGML models, `large-v3-turbo-german`, custom `.bin` paths |
| **`sherpa-onnx`** (C-API `2.0.x`) | `local-sherpa` | macOS & Windows (CPU, up to 8 fast cores) | `canary-1b-v2`, `cohere-transcribe`, `qwen3-asr-0.6b`, `nemotron-streaming`; `parakeet-ultra` & `parakeet-v3` on Windows / non-CoreML builds |

> `sherpa-onnx` always uses its CPU execution provider (`provider = "cpu"`). On Apple Silicon, `parakeet-ultra` and `parakeet-v3` run directly on the Apple Neural Engine via the statically linked Swift/FluidAudio CoreML bridge instead.

---

## Quick Start

### Desktop App (Full Installer)

1. Open **Settings → General**.
2. Set **Transcription Provider** to **Local Offline ASR**.
3. Pick a **Local Model** (recommended on Apple Silicon: `parakeet-ultra` or `large-v3-turbo`; for dedicated German: `large-v3-turbo-german`; on Windows CPU: `parakeet-ultra` or `large-v3-turbo-q5_0`).
4. Optional: pre-download, switch, delete, or unload models under **Settings → Local Models**.

In local mode, the desktop app and headless daemon automatically download missing curated offline models on startup or first dictation and keep the active model warm in RAM.

### Configuration (`~/.pulsescribe/.env`)

```bash
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=parakeet-ultra   # default: large-v3-turbo
PULSESCRIBE_LANGUAGE=de                  # optional; omit or "auto" for auto-detect
```

Local mode uses `PULSESCRIBE_LOCAL_MODEL`. If it is not set, PulseScribe defaults to `large-v3-turbo`; only the CLI tries `PULSESCRIBE_MODEL` first.

### CLI (`pulsescribe`)

```bash
pulsescribe audio.m4a --mode local --model parakeet-ultra --language de
pulsescribe --record --mode local --model large-v3-turbo
```

- The CLI decodes WAV, MP3, M4A/MP4/AAC, FLAC, OGG/Opus, CAF, MKV, and other common formats directly in Rust (`symphonia` + `symphonia-opus`) without `ffmpeg`.
- Unlike the desktop app and daemon, the CLI does **not** auto-download missing models. Download curated models first via **Settings → Local Models**, or pass a local Whisper GGML `.bin` file path to `--model` / `PULSESCRIBE_LOCAL_MODEL`.

---

## Curated Model Catalog

### Whisper Models (`whisper-rs`)

Standard Whisper models download GGML weights from `ggerganov/whisper.cpp` (`main`).

| Model ID | Aliases | Format | Download | Notes |
|----------|---------|--------|----------|-------|
| `large-v3-turbo` *(default)* | `turbo`, `whisper-large-v3-turbo`, `large-v3-turbo-q8_0` | GGML Q8_0 | 874 MB | Best all-round Whisper speed/accuracy balance |
| `large-v3-turbo-q5_0` | `turbo-q5`, `turbo-q5_0` | GGML Q5_0 | 574 MB | Smaller, faster turbo variant for CPU or tight RAM |
| `large-v3` | `large`, `whisper-large-v3` | GGML Q5_0 | 1.08 GB | Highest standard Whisper accuracy, slower |
| `medium` | `whisper-medium` | GGML | 1.53 GB | Full-precision medium model |
| `small` | `whisper-small` | GGML | 466 MB | Fast lightweight multilingual model |
| `base` | `whisper-base` | GGML | 142 MB | Minimal footprint, lower accuracy |
| `tiny` | `whisper-tiny` | GGML | 75 MB | Fastest, lowest accuracy |

For German-only dictation, see `large-v3-turbo-german` in the table below.

- **Custom GGML files:** Set `PULSESCRIBE_LOCAL_MODEL` (or `--model`) to any existing local `.bin` file path to run custom `whisper.cpp` GGML weights directly via `whisper-rs`.
- **Vocabulary biasing:** All Whisper models pass up to 50 terms from `~/.pulsescribe/vocabulary.json` (`keywords`) as `initial_prompt`, followed by post-transcription vocabulary correction.
- **Audio context:** `whisper-rs` keeps the full 30 s audio context (`audio_ctx = 0`) with greedy decoding (`best_of = 1`) so `large-v3-turbo` models do not enter hallucination loops on short clips.

### sherpa-onnx and Specialized Local Models

In addition to standard Whisper models, PulseScribe curates specialized offline models in `crates/local-asr`:

```bash
# In ~/.pulsescribe/.env
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=parakeet-ultra   # or parakeet-v3, canary-1b-v2, cohere-transcribe, qwen3-asr-0.6b, large-v3-turbo-german
```

| Model ID | Aliases | Engine | Download | Languages | Vocabulary Support | Language Setting |
|----------|---------|--------|----------|-----------|--------------------|------------------|
| `parakeet-ultra` | `parakeet`, `parakeet-tdt-0.6b-ultra`, `parakeet-ultra-int8` | FluidAudio CoreML/ANE (macOS arm64) / `sherpa-onnx` (CPU) | 632 MB / 672 MB | 25 European | post-correction (`vocabulary.json`) | auto-detects |
| `parakeet-v3` | `parakeet-tdt-0.6b-v3` | FluidAudio CoreML/ANE (macOS arm64) / `sherpa-onnx` (CPU) | 633 MB / 670 MB | 25 European | post-correction (`vocabulary.json`) | auto-detects |
| `canary-1b-v2` | `canary`, `canary-1b` | `sherpa-onnx` (CPU) | 1.02 GB | 25 European | post-correction (`vocabulary.json`) | explicit (locale / `en` fallback) |
| `cohere-transcribe` | `cohere`, `cohere-transcribe-2b` | `sherpa-onnx` (CPU) | 2.89 GB | 14 (AR, DE, EL, EN, ES, FR, IT, JA, KO, NL, PL, PT, VI, ZH) | post-correction (`vocabulary.json`) | explicit (locale / `en` fallback) |
| `qwen3-asr-0.6b` | `qwen3-asr`, `qwen3` | `sherpa-onnx` (CPU) | 987 MB | 30 (DE, EN, EU & Asian) | hotwords + post-correction (`vocabulary.json`) | optional (auto-detects) |
| `large-v3-turbo-german` | `turbo-de`, `turbo-german`, `whisper-large-v3-turbo-german` | `whisper-rs` (Metal / CPU) | 574 MB | German fine-tune (`primeline`) | `initial_prompt` + post-correction | German (`de`) |

- **`parakeet-ultra` & `parakeet-v3` on Apple Silicon (macOS 14+):** Full macOS builds (`local-coreml` / `all-local`) run both models on the **Apple Neural Engine (ANE)** via FluidAudio CoreML (`FluidInference/parakeet-ultra-coreml` 632 MB / `parakeet-tdt-0.6b-v3-coreml` 633 MB) with ~28–81 ms typical inference latency and lower RAM usage than CPU ONNX. Existing ONNX installs refresh automatically via `.pulsescribe-revision`. Windows and non-CoreML builds use `sherpa-onnx` CPU int8 weights (`parakeet-ultra` downloads from the pinned GitHub Release `model-parakeet-ultra-pr4179`).
- **`canary-1b-v2`** requires a supported 2-letter language code from its 25 European languages; unset, `auto`, or unsupported values fall back to the system language (`LC_ALL`/`LC_MESSAGES`/`LANG`, then the macOS or Windows settings) and then `en`. Changing languages reloads the model slot.
- **`cohere-transcribe`** (Cohere 2B Conformer-Transformer, Apache 2.0) enables punctuation and inverse text normalization (`use_punct`, `use_itn`) and passes the language per stream, so switching languages does not reload weights.
- **`qwen3-asr-0.6b`** (Alibaba Qwen3-ASR, Apache 2.0) passes per-stream hotwords from `~/.pulsescribe/vocabulary.json` (capped at 20 terms / 200 characters to fit its 512-token KV-cache budget alongside 15 s segments).
- **`large-v3-turbo-german`** (`cstr/whisper-large-v3-turbo-german-ggml` Q5_0, pinned commit) runs on `whisper-rs` (Metal on macOS, CPU on Windows) for dedicated German dictation.
- **Silence trimming & segmentation:** CoreML Parakeet and offline `sherpa-onnx` models trim dead leading/trailing silence (keeping 250 ms padding). Offline `sherpa-onnx` models size CPU threads to fast non-efficiency cores (capped at 8) and split long recordings at the quietest 100 ms in the final 5 s: up to **25 s** per piece for NeMo transducers (`parakeet-ultra`, `parakeet-v3`) and up to **15 s** per piece for encoder-decoder models (`canary-1b-v2`, `cohere-transcribe`, `qwen3-asr-0.6b`).
- **Post-transcription vocabulary correction:** Every local model applies deterministic post-correction from `~/.pulsescribe/vocabulary.json` (`keywords`) for casing, word splits, and conservative DE/EN phonetic fixes.

---

## Live Preview

On **macOS and Windows**, the overlay can display live text while you dictate locally. Configure this under **Settings → General → Live Preview** or with `PULSESCRIBE_LOCAL_PREVIEW`.

| Mode | `.env` Values | Source | Supported Models | Extra Footprint |
|------|---------------|--------|------------------|-----------------|
| **Active model** *(default)* | `true`, `on`, `1`, `yes`, `active`, `model` | Re-transcribes the running audio window with the already-loaded local model | `parakeet-ultra`, `parakeet-v3`, all Whisper models, custom `.bin` files | None (no second model or extra RAM) |
| **Streaming model** | `streaming`, `nemotron` | Dedicated `nemotron-streaming` online transducer via `sherpa-onnx` (2 CPU threads) | All local models (including Canary, Cohere, Qwen3-ASR) | 682 MB download, ~1.9 GB RAM while loaded |
| **Off** | `false`, `off`, `0`, `no` | None (transcript appears after stopping) | All local models | None |

### Active-Model Preview (`true`)

- **Model gating:** Slow non-cancellable `sherpa-onnx` encoder-decoder models (`canary-1b-v2`, `cohere-transcribe`, `qwen3-asr-0.6b`) are automatically skipped for active-model preview so they never block final transcript delivery. Use `streaming` if you want live preview with those models.
- **Adaptive cadence:**
  - **CoreML/ANE Parakeet** (`parakeet-ultra`, `parakeet-v3` on Apple Silicon): fast cadence — **0.6 s** initial speech wait, **0.35 s** minimum draft interval.
  - **Whisper & CPU Parakeet**: standard cadence — **1.0 s** initial speech wait, **0.7 s** minimum draft interval.
  - Consecutive draft passes space themselves adaptively by `max(min_interval, 2 × last_pass_duration)`.
- **Draft vs. settled passes:** While speaking, draft passes hold back the incomplete trailing word. After **0.35 s** of quiet, a settled pass reveals the full text.
- **Zero-redecode stop reuse:** For engines that trim silence before inference (`parakeet-ultra` and `parakeet-v3`), stopping after a settled pass with no new speech (within the first 20 s) reuses that settled transcript directly without running a duplicate decode.
- **Sliding window & safeguards:** Recordings longer than **20 s** slide the preview window forward to the newest **10–20 s** (cutting at the quietest chunk). If a draft pass takes longer than **1.0 s**, active-model preview pauses for the rest of that recording. Preview never triggers a cold load — it only runs once the active model is already loaded in RAM.

### Nemotron Streaming Model (`streaming`)

- Uses `nemotron-streaming` (aliases: `nemotron`, `live-preview`), a pinned `sherpa-onnx` int8 export of NVIDIA Nemotron 3.5 ASR Streaming 0.6B (560 ms chunk, OpenMDW-1.1 license).
- **Manual one-time download:** Unlike offline models, `nemotron-streaming` (682 MB) is **not** auto-downloaded. Download it once under **Settings → Local Models**. If `PULSESCRIBE_LOCAL_PREVIEW=streaming` is active before downloading it, dictation still works normally without live preview.
- **Separate RAM slot:** Loaded independently from the primary offline model (~1.9 GB RAM while loaded) so it never evicts your primary model. The primary local model still produces the final pasted transcript.
- Automatically unloaded when you switch `PULSESCRIBE_LOCAL_PREVIEW` away from `streaming`, leave local mode, or click **Unload RAM**.

---

## Model Cache, Preloading, and Memory

### Cache Locations

PulseScribe checks two locations in order:

1. **Managed cache:** `~/.pulsescribe/models/<model_id>/` (desktop app also honors `PULSESCRIBE_CONFIG_DIR`; headless daemon accepts `--config-dir`). Uses a `.pulsescribe-revision` marker so weight updates (such as migrating from CPU ONNX to CoreML Parakeet) refresh automatically.
2. **Existing Hugging Face Hub snapshots (read-only):** `~/.cache/huggingface/hub/models--<org>--<repo>/snapshots/<rev>/` (respecting `HF_HUB_CACHE`, `HUGGINGFACE_HUB_CACHE`, `HF_HOME`, and `XDG_CACHE_HOME`). Matching snapshots for Hugging Face-hosted models are reused automatically without duplicating gigabytes of weights.

Deleting a model in **Settings → Local Models** only removes `~/.pulsescribe/models/<model_id>/` and never modifies `~/.cache/huggingface/hub/`.

### Memory & Preloading

- **Single offline model slot:** At most one offline local model is kept in RAM at a time. Switching models waits for in-flight inference to finish and frees old weights before allocating the new model.
- **Automatic preload:** In desktop/daemon local mode, changing the model or starting in local mode downloads missing curated offline weights and warms the model in RAM in the background.
- **Releasing RAM:** Switching to a cloud provider automatically unloads local weights (including Nemotron). To free RAM manually while staying in local mode, open **Settings → Local Models** and click **Unload RAM**.

---

## Installers, Platform Notes, and Source Builds

### Release Variants

- **Full (`macOS arm64` DMG / `Windows x64` NSIS):** Built with `--features all-local`. Bundles `whisper-rs`, `sherpa-onnx` `2.0.x` shared libraries, and on macOS arm64 the statically linked FluidAudio CoreML/ANE bridge.
- **Slim:** Cloud-only build with no local ASR runtimes compiled in.

### Platform Notes

- **macOS (Apple Silicon, macOS 14+):** `parakeet-ultra` and `parakeet-v3` run on the Apple Neural Engine (CoreML); Whisper models use Metal GPU; other `sherpa-onnx` models use fast CPU cores (up to 8).
- **Windows (x64):** All local engines run on CPU (`whisper-rs` up to 8 threads, `sherpa-onnx` up to 8 threads). CUDA/GPU acceleration is not compiled into Windows builds; for responsive CPU dictation, prefer `parakeet-ultra`, `parakeet-v3`, `large-v3-turbo-q5_0`, or `small`.

### Building from Source

Requires Rust ≥ 1.88 and `cmake` (for `whisper-rs`). Enabling `local-coreml` on Apple Silicon macOS also requires Xcode / Swift 6 toolchain (macOS 14+).

Available Cargo features on `pulsescribe-desktop`, `pulsescribe-daemon`, `pulsescribe-cli`, and `pulsescribe-local-asr`:
- `local-whisper` — `whisper-rs` (Metal on macOS, CPU on Windows)
- `local-sherpa` — `sherpa-onnx` C-API `2.0.x` dynamic loader
- `local-coreml` — FluidAudio CoreML/ANE bridge (Apple Silicon macOS only; no-op on other targets)
- `all-local` — enables all three

```bash
cargo run --release -p pulsescribe-desktop --features all-local
cargo run --release -p pulsescribe-cli --features all-local -- audio.wav --mode local --model parakeet-ultra
```

#### `sherpa-onnx` Shared Library Lookup (Source Builds)

Full installers bundle `libsherpa-onnx-c-api.dylib` (macOS) or `sherpa-onnx-c-api.dll` (Windows) automatically. When building from source with `local-sherpa`, provide a `sherpa-onnx` **`2.0.x`** shared library (`libsherpa-onnx-c-api.dylib` / `sherpa-onnx-c-api.dll` / `libsherpa-onnx-c-api.so`) in one of these locations (searched in order):

1. `$PULSESCRIBE_SHERPA_LIB_DIR/<lib>`
2. Executable directory (and on macOS app bundles, `Contents/Frameworks/<lib>`)
3. `~/.pulsescribe/libs/<lib>` (or `<config_dir>/libs/<lib>` when overridden via `PULSESCRIBE_CONFIG_DIR` in the desktop app or `--config-dir` in the daemon)
4. OS dynamic loader search path

---

## Environment Variables Reference

| Variable | Values | Default | Description |
|----------|--------|---------|-------------|
| `PULSESCRIBE_MODE` | `local` | `deepgram` | Enable offline local transcription |
| `PULSESCRIBE_LOCAL_MODEL` | Curated model ID, alias, or local GGML `.bin` path | `large-v3-turbo` | Local model (only the CLI falls back to `PULSESCRIBE_MODEL` if unset) |
| `PULSESCRIBE_LANGUAGE` | ISO-639-1 code (e.g. `de`, `en`) or `auto` | `auto` | Language hint (`canary-1b-v2` and `cohere-transcribe` fall back to system locale / `en`) |
| `PULSESCRIBE_LOCAL_PREVIEW` | `true` (`on`), `streaming` (`nemotron`), `false` (`off`) | `true` | Live overlay preview during local dictation |
| `PULSESCRIBE_SHERPA_LIB_DIR` | Directory path | unset | Override directory containing `sherpa-onnx` `2.0.x` C-API shared library |
| `PULSESCRIBE_CONFIG_DIR` | Directory path | `~/.pulsescribe` | Desktop app only: override config base directory (`.env`, `models/`, `libs/`, `vocabulary.json`); daemon uses `--config-dir` |

---

## Example Configurations

### Apple Silicon — Fast Multilingual / German (Recommended)

```bash
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=parakeet-ultra
PULSESCRIBE_LANGUAGE=de
PULSESCRIBE_LOCAL_PREVIEW=true
```

### Dedicated German Whisper with Vocabulary Biasing

```bash
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=large-v3-turbo-german
PULSESCRIBE_LANGUAGE=de
PULSESCRIBE_LOCAL_PREVIEW=true
```

### Windows CPU / Low-Memory Setup

```bash
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=large-v3-turbo-q5_0   # or parakeet-ultra
PULSESCRIBE_LANGUAGE=en
PULSESCRIBE_LOCAL_PREVIEW=false
```

### Encoder-Decoder Model with Live Preview

```bash
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=qwen3-asr-0.6b        # download nemotron-streaming under Local Models
PULSESCRIBE_LANGUAGE=de
PULSESCRIBE_LOCAL_PREVIEW=streaming
```

---

## Troubleshooting

### `"is not compiled into this build"` / Slim Build

You are running a **Slim** installer or a source build without local Cargo features. Install the **Full** release or rebuild with `--features all-local` (or the specific `local-whisper` / `local-sherpa` / `local-coreml` feature).

### `libsherpa-onnx-c-api` Not Found or Unsupported ABI Version

PulseScribe requires the `sherpa-onnx` **`2.0.x`** C-API. Full installers bundle it; for source builds, place the matching `2.0.x` shared libraries in `~/.pulsescribe/libs/` or point `PULSESCRIBE_SHERPA_LIB_DIR` to their directory.

### CLI Reports `local model '<id>' is not downloaded yet`

The CLI does not download models automatically. Download the model once via **Settings → Local Models** in the desktop app, or pass a local Whisper GGML `.bin` path via `--model`.

### No Live Preview Text While Speaking

- Check `PULSESCRIBE_LOCAL_PREVIEW` (must be `true` or `streaming`).
- `canary-1b-v2`, `cohere-transcribe`, and `qwen3-asr-0.6b` do not support active-model preview (`true`); switch to `streaming` and download `nemotron-streaming` under **Settings → Local Models**.
- Active-model preview waits until the model is already loaded in RAM (it skips preview during a cold start) and pauses for the rest of a recording if a draft pass takes longer than `1.0 s`.

### High Memory Usage

- Switch from `cohere-transcribe` or `medium` to `parakeet-ultra` or `large-v3-turbo-q5_0`.
- Switch `PULSESCRIBE_LOCAL_PREVIEW` from `streaming` to `true` or `false` to release Nemotron (~1.9 GB RAM).
- Click **Unload RAM** under **Settings → Local Models** to evict cached weights immediately.

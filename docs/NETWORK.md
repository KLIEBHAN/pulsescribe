# Network Requirements

[🇩🇪 Deutsche Version](NETZWERK.md)

This document describes PulseScribe's network endpoints, proxy behavior, offline mode, timeouts, and bandwidth usage.

## Required Endpoints

Allow only the endpoints for the providers and features you use.

### Transcription Providers

| Provider | Endpoint | Port | Protocol |
|----------|----------|------|----------|
| **Deepgram** *(default)* | `api.deepgram.com` | 443 | HTTPS / WSS |
| **OpenAI** | `api.openai.com` | 443 | HTTPS |
| **Groq** | `api.groq.com` | 443 | HTTPS |
| **Own server** (`openai_compatible`) | Host from `OPENAI_COMPATIBLE_BASE_URL` | as configured | HTTPS recommended; plain HTTP (unencrypted audio & key) only in a trusted LAN |

### LLM Refine Providers (Optional)

| Provider | Endpoint | Port | Protocol |
|----------|----------|------|----------|
| **Groq** *(default)* | `api.groq.com` | 443 | HTTPS |
| **OpenAI** | `api.openai.com` | 443 | HTTPS |
| **OpenRouter** | `openrouter.ai` | 443 | HTTPS |
| **Google Gemini** | `generativelanguage.googleapis.com` | 443 | HTTPS |
| **Own server** (`openai_compatible`) | Host from `PULSESCRIBE_REFINE_BASE_URL` | as configured | HTTPS recommended; plain HTTP (unencrypted text/audio & key) only in a trusted LAN |

### Local Model Downloads (One-Time Setup)

| Engine / Model | Endpoint | Port | Purpose |
|----------------|----------|------|---------|
| **FluidAudio CoreML / `whisper-rs` / `sherpa-onnx`** | `huggingface.co`, `*.hf.co` | 443 (HTTPS) | Curated model weights download (Hugging Face Hub & CDN redirects) |
| **`parakeet-ultra` (Windows / non-CoreML builds)** | `github.com`, `*.githubusercontent.com` | 443 (HTTPS) | Pinned GitHub Release weights (`model-parakeet-ultra-pr4179`) |

### App Update Checks (Installed Desktop Builds)

| Feature | Endpoint | Port | Purpose |
|---------|----------|------|---------|
| **Automatic & manual update checks** | `api.github.com` | 443 (HTTPS) | Checks `/repos/KLIEBHAN/pulsescribe/releases/latest` (15 s after startup, then hourly; disabled for `cargo run` source runs) |
| **Verified installer & checksum download** | `github.com`, `*.githubusercontent.com` | 443 (HTTPS) | Downloads the matching signed macOS DMG or unsigned Windows EXE installer and `SHA256SUMS.txt` |

## Firewall Configuration

### Cloud Transcription & Refinement (Allow Used Providers Only)

Outbound TCP 443 (HTTPS; plus WSS for Deepgram streaming):

```text
api.deepgram.com
api.openai.com
api.groq.com
openrouter.ai
generativelanguage.googleapis.com
```

### Local Model Downloads & App Updates

```text
huggingface.co
*.hf.co
api.github.com
github.com
*.githubusercontent.com
```

> **Note:** After downloading a local model, offline dictation (`PULSESCRIBE_MODE=local`, `PULSESCRIBE_REFINE=false`, `PULSESCRIBE_AUDIO_REFINE=false`) requires no internet connection. Background update checks fail silently when offline and never block dictation.

## Proxy Configuration

HTTP/HTTPS requests (`reqwest` with `system-proxy` — cloud REST transcription, LLM refinement, local model downloads, and GitHub update checks) respect OS system proxy settings as well as standard environment variables:

```bash
export HTTP_PROXY=http://proxy.example.com:8080
export HTTPS_PROXY=http://proxy.example.com:8080
export NO_PROXY=localhost,127.0.0.1
```

### Deepgram WebSocket Streaming Behind a Proxy

Deepgram live streaming (`tokio-tungstenite`) connects directly to `wss://api.deepgram.com/v1/listen` over TCP/TLS and does **not** tunnel through `HTTP_PROXY`/`HTTPS_PROXY`. If your network blocks direct outbound port 443 connections and requires an HTTP proxy, disable **Live WebSocket Streaming** in **Settings → General**, add `PULSESCRIBE_STREAMING=false` to `~/.pulsescribe/.env`, or export it before launching the app from that shell:

```bash
# In ~/.pulsescribe/.env (or: export PULSESCRIBE_STREAMING=false)
PULSESCRIBE_STREAMING=false
```

## Offline Mode

### Complete Offline Operation

With a **Full** installer (or source build with `--features all-local`) and `PULSESCRIBE_MODE=local`, dictation works completely offline once a model is cached (explicitly disable refinement so transcripts are never sent to a cloud LLM):

```bash
# In ~/.pulsescribe/.env (requires internet once to download the model)
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=parakeet-ultra   # or large-v3-turbo
PULSESCRIBE_REFINE=false
PULSESCRIBE_AUDIO_REFINE=false
```

### Model Cache Locations

| Engine | Managed Cache | Read-Only Reuse |
|--------|---------------|-----------------|
| **FluidAudio CoreML** (`parakeet-ultra`, `parakeet-v3` on macOS arm64) | `~/.pulsescribe/models/<id>/` | `~/.cache/huggingface/hub/` |
| **`whisper-rs`** (GGML models) | `~/.pulsescribe/models/<id>/` | `~/.cache/huggingface/hub/` |
| **`sherpa-onnx`** (Parakeet CPU, Canary, Cohere, Qwen3-ASR, Nemotron) | `~/.pulsescribe/models/<id>/` | `~/.cache/huggingface/hub/` *(Hugging Face-hosted models only)* |

Hugging Face cache discovery also honors `HF_HUB_CACHE`, `HUGGINGFACE_HUB_CACHE`, `HF_HOME`, and `XDG_CACHE_HOME`.

### Offline Limitations

- **LLM Refine:** Requires a reachable refine backend (cloud providers or a local/LAN `openai_compatible` server via `PULSESCRIBE_REFINE_BASE_URL`).
- **Model downloads:** Initial download requires internet (or pre-populated cache / local Whisper GGML `.bin` file).
- **Custom vocabulary:** Works fully offline (`~/.pulsescribe/vocabulary.json`).

## Connection Behavior & Timeouts

### Behavior on Network Errors

| Scenario | Behavior |
|----------|----------|
| **Warm Deepgram socket expires or fails KeepAlive** | Discarded and replaced automatically before the next dictation |
| **Deepgram WebSocket drops during recording** | Capture stops cleanly and displays a connection error (no mid-recording reconnect or automatic REST fallback; use `PULSESCRIBE_STREAMING=false` on unreliable/proxied networks) |
| **Deepgram `Finalize` returns no final text** | Falls back to the latest interim transcript if available |
| **Own server (`openai_compatible`) returns HTTP 503** | Retries automatically with bounded backoff (`250 / 500 / 1000 / 2000 ms`, capped at `2000 ms` across 7 retries / `9.75 s` total) |
| **LLM Refine timeout or network error** | Logs warning and delivers the original unrefined transcript |
| **Background update check fails offline** | Stays silent in the tray menu; never interrupts dictation |

### Timeouts

| Operation | Timeout |
|-----------|---------|
| **Deepgram WebSocket connect** | 10 s |
| **Deepgram `Finalize` ack / empty grace** | 5 s / 0.25 s *(configurable via `PULSESCRIBE_DEEPGRAM_EMPTY_FINALIZE_GRACE_SECONDS`)* |
| **Deepgram control sends & close handshake** | 1.0 s (`Finalize` / `KeepAlive`), 0.5 s (`CloseStream` / close) *(configurable)* |
| **Cloud REST transcription** (Deepgram REST, OpenAI, Groq, `openai_compatible`) | 15 s connect, 120 s total request |
| **Own server model discovery** (`GET /models`) | 2 s |
| **LLM Refine** (Groq, OpenAI, OpenRouter, Gemini, `openai_compatible`) | 30 s (`openai_compatible`: 3 s connect) |
| **Audio Refine** (`PULSESCRIBE_AUDIO_REFINE`, `openai_compatible`) | 3 s connect, `30 s + 0.5 × recording duration` (capped at 300 s) |
| **Local model download** | 20 s connect, 60 s read inactivity per chunk (no overall wall-clock cap) |
| **App update check & download** | 15 s metadata request & connect, 30 s read inactivity |

## Bandwidth Usage

### Deepgram Streaming (16 kHz Mono, 16-bit PCM ≈ 32 KB/s)

| Audio Duration | Upload | Download |
|----------------|--------|----------|
| 10 seconds | ~320 KB | ~5 KB |
| 1 minute | ~1.9 MB | ~10 KB |
| 5 minutes | ~9.6 MB | ~20 KB |

### Curated Local Model Download Sizes

| Model | Size |
|-------|------|
| `tiny` | 75 MB |
| `base` | 142 MB |
| `small` | 466 MB |
| `large-v3-turbo-q5_0` / `large-v3-turbo-german` | 574 MB |
| `parakeet-ultra` / `parakeet-v3` | 632–633 MB *(macOS CoreML)* / 670–672 MB *(CPU `sherpa-onnx`)* |
| `nemotron-streaming` *(optional live preview)* | 682 MB |
| `large-v3-turbo` *(default)* | 874 MB |
| `qwen3-asr-0.6b` | 987 MB |
| `canary-1b-v2` | 1.02 GB |
| `large-v3` | 1.08 GB |
| `medium` | 1.53 GB |
| `cohere-transcribe` | 2.89 GB |

See [Local Backends](LOCAL_BACKENDS.md) for engine details and aliases.

## Troubleshooting

### Connection Issues

| Problem | Solution |
|---------|----------|
| `Connection refused` | Check firewall rules and verify the target endpoint is reachable |
| `SSL certificate error` | Update OS root CA certificates and verify system clock |
| WebSocket blocked behind proxy | Set `PULSESCRIBE_STREAMING=false` to use Deepgram REST through `HTTPS_PROXY` |
| `DNS resolution failed` | Check network/DNS configuration |

### Testing Connectivity

```bash
curl -I https://api.deepgram.com
curl -I https://api.openai.com
curl -I https://api.groq.com
curl -I https://generativelanguage.googleapis.com
curl -I --proxy http://proxy:8080 https://api.deepgram.com
```

### Diagnostic Logs

Network errors are logged in `~/.pulsescribe/logs/pulsescribe.log`:

```bash
grep -i "connection\|timeout\|error" ~/.pulsescribe/logs/pulsescribe.log | tail -20
```

# Contributing to PulseScribe

Thank you for your interest in contributing to PulseScribe! This guide covers development setup, workspace layout, testing, and PR conventions.

## Getting Started

### Prerequisites

- Rust toolchain (`rustc` ≥ 1.88) with `rustfmt` and `clippy`
- Git
- macOS (Apple Silicon, macOS 14+) or Windows (`x86_64-pc-windows-msvc`)
- **For local ASR features / Swift bridge tests:**
  - `cmake` — required for `--features local-whisper` / `--features all-local` (compiles `whisper.cpp`)
  - Xcode / Swift 6 toolchain (macOS 14+) — required on Apple Silicon macOS for `--features local-coreml` / `--features all-local` and standalone `swift test` in `crates/local-asr/swift/`

### Development Setup

```bash
# Clone the repository
git clone https://github.com/KLIEBHAN/pulsescribe.git && cd pulsescribe

# Verify formatting, lints, and tests
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Development Workflow

### Running the Application

```bash
# Desktop app (Slim / cloud-only: menu bar / system tray + Settings UI + native overlay)
cargo run -p pulsescribe-desktop

# Desktop app (Full: FluidAudio CoreML/ANE on macOS arm64 + whisper-rs + sherpa-onnx)
cargo run -p pulsescribe-desktop --features all-local

# Headless daemon (optional; pass -- --help to list daemon flags)
cargo run -p pulsescribe-daemon

# Standalone CLI (add --features all-local for --mode local)
cargo run -p pulsescribe-cli -- --record --copy --mode deepgram
```

### Running Tests

```bash
# Standard workspace suite (cloud + core + platform + desktop)
cargo test --workspace

# Settings UI tests (Node.js 22 or newer, no packages needed)
node --test "apps/desktop/ui-tests/*.test.mjs"

# Targeted crate tests
cargo test -p pulsescribe-desktop
cargo test -p pulsescribe-core

# Local ASR feature matrix (requires cmake; plus Xcode/Swift 6 on Apple Silicon macOS).
# Only local-asr has feature-gated tests; Clippy covers the all-local build of its dependents.
cargo clippy -p pulsescribe-local-asr -p pulsescribe-daemon -p pulsescribe-cli -p pulsescribe-desktop --features all-local --all-targets -- -D warnings
cargo test -p pulsescribe-local-asr --features all-local

# FluidAudio Swift bridge tests (Apple Silicon macOS)
(cd crates/local-asr/swift && swift test)
```

### Code Style

- MSRV **1.88**, `unsafe_code = "forbid"` at the workspace level — FFI is isolated to `crates/platform`, `crates/overlay`, and `crates/local-asr` (`unsafe_code = "deny"` with targeted `#[allow(unsafe_code)]` blocks and `// SAFETY:` invariants)
- `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` (plus `--features all-local` when touching local ASR crates) must pass cleanly
- Keep complexity at adapter boundaries; keep `crates/core` free of network, audio hardware, UI, and OS FFI dependencies
- Atomic, focused commits following [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `build:`, `chore:`)

## Project Structure

```text
pulsescribe/
├── apps/
│   └── desktop/           # Tauri v2 shell, native tray, lazy zero-build WebView UI, in-app updater
├── crates/
│   ├── core/              # Domain logic, state, hotkeys, prompts, vocabulary, history, .env & preferences persistence
│   ├── audio/             # Live capture (cpal/ringbuf), multi-format decoding (symphonia/opus), WAV I/O, RMS/DSP
│   ├── platform/          # macOS & Windows permissions, clipboard/paste, hotkeys, autostart
│   ├── providers/         # Deepgram (WebSocket/REST), OpenAI, Groq, OpenAI-compatible, LLM refine
│   ├── local-asr/         # Offline ASR (FluidAudio CoreML/ANE in swift/, whisper-rs Metal/CPU, sherpa-onnx) + catalog/downloader
│   ├── daemon/            # Dictation runtime state machine, live preview, preloading, watchdog, IPC
│   ├── overlay/           # Native 60 FPS macOS NSPanel/CALayer & Windows Direct2D overlays
│   └── cli/               # Standalone pulsescribe CLI binary
├── assets/                # App & tray icons (SVG, ICNS, ICO, template PNG)
├── macos/                 # macOS code-signing entitlements
└── docs/                  # Configuration, CLI, local backends, network, security, build, and release docs
```

## Pull Request Guidelines

- Branch from `master` with focused, reviewable PRs
- Ensure `cargo fmt --all -- --check`, `cargo clippy`, and relevant tests pass before pushing (CI runs on `macos-15` and `windows-latest`, and the UI tests on `ubuntu-24.04`, via `.github/workflows/rust.yml`)
- Update documentation when changing configuration, build steps, or user-facing behavior:

| Change Type | Update These Files |
|-------------|--------------------|
| New ENV variable | `docs/CONFIGURATION.md`, `docs/KONFIGURATION.md`, `.env.example` *(if `.env`-supported)* |
| New provider | `README.md`, `README.de.md`, `docs/CONFIGURATION.md`, `docs/KONFIGURATION.md`, `docs/NETWORK.md`, `docs/NETZWERK.md`, `docs/SECURITY.md`, `docs/SICHERHEIT.md` |
| New local model / engine | `docs/LOCAL_BACKENDS.md`, `docs/LOKALE_BACKENDS.md`, `docs/NETWORK.md`, `docs/NETZWERK.md` |
| New CLI flag | `docs/CLI_REFERENCE.md` |
| Version bump | `Cargo.toml`, `apps/desktop/tauri.conf.json`, `Cargo.lock`, `CHANGELOG.md`, `docs/releases/vX.Y.Z.md` |
| New feature | `README.md`, `README.de.md` |
| Security-related | `docs/SECURITY.md`, `docs/SICHERHEIT.md` |

## Reporting Issues

Include your PulseScribe version, OS version, provider/model configuration, and the diagnostics JSON exported from **Settings → Diagnostics → Export Diagnostics** (`~/.pulsescribe/diagnostics-YYYYMMDD-HHMMSS.json` — review local paths and microphone names before posting publicly).

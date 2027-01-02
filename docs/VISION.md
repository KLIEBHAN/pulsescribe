# PulseScribe Vision

> Eine schnelle, minimalistische Open-Source-Alternative zu [Wispr Flow](https://wisprflow.ai) – systemweite Spracheingabe und Audiodatei-Transkription in nativem Rust für macOS und Windows.

---

## Das Problem

Tippen ist langsam. Gedanken fließen schneller, als Finger tippen können.

Bestehende Diktat-Tools sind oft:

| Tool             | Problem                              |
| ---------------- | ------------------------------------ |
| **Wispr Flow**   | Abo-Modell, Cloud-only, closed source |
| **Dragon**       | Veraltet, komplex, teuer             |
| **macOS Diktat** | Eingeschränkt, nicht in allen Apps   |

## Die Lösung

**PulseScribe** – ein schlankes, natives Werkzeug, das:

1. Per **Hotkey** oder **Datei-Popup** Sprache aufnimmt oder einliest
2. Lokal (offline), über einen eigenen LAN-Server oder per Cloud-API in **Text** umwandelt
3. Text optional per LLM nachbearbeitet und automatisch **einfügt**

Kein Electron. Kein Python-Runtime-Ballast. Kein Cloud-Lock-in. Kein Abo.

---

## Kern-Prinzipien

| Prinzip            | Bedeutung                    |
| ------------------ | ---------------------------- |
| **Minimalistisch** | Eine Sache gut machen        |
| **Offline-fähig**  | Lokale Modelle & LAN-Server als vollwertige Option |
| **Schnell & schlank** | Natives Rust, ~20 MB Idle-Speicherbedarf, 60-FPS-Overlay |
| **Atomar**         | Kleine, fokussierte Releases mit In-App-Update |
| **Open Source**    | Transparent, erweiterbar     |

---

## Entwicklungsstand & Ausblick

### Erreicht (v2.x Rust/Tauri-Architektur)

- **Natives Rust-Workspace-Backend:** Vollständige Migration auf Rust (`crates/*` + `apps/desktop`, siehe [ADR-003](adr/003-rust-migration-architecture.md)).
- **macOS & Windows Desktop-Apps:** Signierte Apple-Silicon-DMGs (stabiles TCC-Zertifikat) und Windows-x64-NSIS-Installer jeweils als **Full** (lokal + Cloud) und **Slim** (Cloud-only), inkl. automatischem In-App-Update mit `SHA256SUMS.txt`-Prüfung.
- **Lokale Offline-ASR:** `whisper-rs` (Metal/CPU), `sherpa-onnx` (Parakeet Ultra/v3, Canary 1B v2, Cohere Transcribe, Qwen3-ASR) sowie macOS CoreML/ANE (`FluidAudio`) mit Live-Vorschau und automatischem Modell-Download.
- **Cloud- & Self-Hosted-Provider:** Deepgram (WebSocket-Streaming ~300 ms Latenz + REST), OpenAI, Groq sowie OpenAI-kompatible LAN-Server mit Custom-Vocabulary-`prompt` und automatischem HTTP-503-Retry.
- **Audiodatei-Transkription (Tray-Popup, Finder „Öffnen mit“ & CLI):** Reines Rust-Decoding via `symphonia` + `symphonia-opus` (`.opus`, `.ogg`, `.mp3`, `.m4a`, `.mp4`, `.aac`, `.wav`, `.flac`, `.webm`, `.mkv`, `.aiff`, `.caf`) ohne `ffmpeg`, mit automatischem 16-kHz-Mono-WAV-Transcoding für Cloud- und LAN-Provider.
- **Natives UI & Feedback:** 60-FPS-Overlay (`NSPanel`/`CALayer` auf macOS, Direct2D/DirectWrite auf Windows), Zero-Build-Settings-UI in Tauri v2, Verlauf & *Copy Last Transcript*, Audio-Zwischenablage (`audio_clipboard`, optional mit direktem Audio-Refine über `PULSESCRIBE_AUDIO_REFINE`) sowie kontextabhängiges LLM-Refine (Groq, OpenAI, OpenRouter, Gemini und eigene `openai_compatible`-Server).

### Offen / Geplant

- [ ] **Linux Support** – Wayland/X11-Hotkeys, Tray und Packaging.

---

## Architektur

```
┌─────────────────────────────────────────────────────────────────────────┐
│                              PulseScribe                                │
├──────────────┬──────────────────────────────────────────────────────────┤
│ Trigger      │ Globaler Hotkey (Hold/Toggle), Tray-Datei-Popup, CLI     │
├──────────────┼──────────────────────────────────────────────────────────┤
│ Audio        │ cpal + ringbuf (Live) · symphonia + symphonia-opus       │
├──────────────┼──────────────────────────────────────────────────────────┤
│ Transkription│ Lokal (whisper-rs, sherpa-onnx, CoreML/ANE)              │
│              │ Cloud/LAN (Deepgram WS/REST, OpenAI, Groq, OpenAI-Compat)│
├──────────────┼──────────────────────────────────────────────────────────┤
│ Feedback     │ Natives 60-FPS-Overlay (CALayer / Direct2D) + Tauri v2   │
├──────────────┼──────────────────────────────────────────────────────────┤
│ Nachbearbeit.│ Optionales LLM-Refine (Groq, OpenAI, OpenRouter, Gemini, │
│              │ OpenAI-Compat; auch direkt via PULSESCRIBE_AUDIO_REFINE) │
├──────────────┼──────────────────────────────────────────────────────────┤
│ Output       │ Auto-Paste, Zwischenablage (Text/Audio), Verlauf, stdout │
└──────────────┴──────────────────────────────────────────────────────────┘
```

### Projektstruktur (Cargo-Workspace)

```
pulsescribe/
├── Cargo.toml              # Workspace-Definition
├── crates/
│   ├── core/               # Konfiguration (.env, preferences), Vokabular, Prompts, Verlauf, Hotkey-Logik
│   ├── audio/              # Live-Aufnahme (cpal/ringbuf), Multi-Format-Decoding (Symphonia/Opus), DSP
│   ├── providers/          # Deepgram (WS/REST), OpenAI, Groq, OpenAI-Compatible, LLM- & Audio-Refine
│   ├── local-asr/          # Lokale Modelle (whisper-rs, sherpa-onnx, macOS CoreML/Swift-Bridge)
│   ├── platform/           # Native OS-Adapter (macOS & Windows: Hotkeys, Clipboard, Sound, App-Erkennung)
│   ├── daemon/             # Deterministische State-Machine, LiveDictationBackend
│   ├── overlay/            # Natives 60-FPS-Overlay (macOS NSPanel/CALayer, Windows Direct2D/DirectWrite)
│   └── cli/                # `pulsescribe` CLI-Binary (Datei- & Mikrofon-Transkription)
└── apps/
    └── desktop/            # Tauri-v2-App, Tray-Menü, Datei-Popup, In-App-Updater, Zero-Build-UI
```

Architekturentscheidungen und Benchmarks stehen in [docs/adr/003-rust-migration-architecture.md](adr/003-rust-migration-architecture.md).

### User-Daten

Nutzerspezifische Daten liegen unter `~/.pulsescribe/` (zusätzlich lädt die CLI optional eine projektlokale `./.env` mit niedrigerer Priorität als Prozess-Umgebung und `~/.pulsescribe/.env`):

```
~/.pulsescribe/
├── .env                    # API-Keys, Modus, Modell, Hotkeys, Sprache & Overrides
├── preferences.json        # Onboarding- und UI-Zustand (UI-Sprache, Update-Status)
├── vocabulary.json         # Custom Vocabulary (Korrekturen & Prompt-Biasing)
├── prompts.toml            # Eigene Refine-Prompts
├── history.jsonl           # Transkript-Verlauf (rotiert bei 10 MB)
├── kept-recordings/        # Nicht kopierbare Aufnahmen (7 Tage)
├── models/                 # Heruntergeladene lokale ASR-Modelle
├── libs/                   # Plattform-Bibliotheken für lokale ASR-Backends
└── logs/pulsescribe.log    # Rotierendes Anwendungslog
```

---

## Gemessene Zielwerte

| Metrik         | Ziel                 | Aktueller Stand                          |
| -------------- | -------------------- | ---------------------------------------- |
| Latenz         | < 2 s (Aufnahmeende → Text) | ~300 ms (Deepgram Streaming), < 100 ms Modell-Inferenz lokal (Parakeet/ANE) |
| Idle-RAM       | < 50 MB              | ~20 MB `phys_footprint` im Tray-Idle (macOS arm64) |
| Binary-Größe   | Kompakt              | 15,0 MB Desktop (Slim), 8,5 MB CLI       |
| Onboarding     | < 1 Minute           | Schnellstart in [README.md](../README.md) |
| Qualität       | Multi-Plattform-CI   | `cargo fmt`, `clippy -D warnings`, Unit-/Integrations-Tests auf macOS & Windows |

---

## Inspiration

- [Wispr Flow](https://wisprflow.ai) – UX-Vorbild
- [Talon Voice](https://talonvoice.com) – Accessibility-fokussiert
- [OpenAI Whisper](https://github.com/openai/whisper) & [NVIDIA NeMo](https://github.com/NVIDIA/NeMo) – Sprachmodelle

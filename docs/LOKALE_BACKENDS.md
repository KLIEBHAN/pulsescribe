# Leitfaden für lokale Backends

[🇺🇸 English Version](LOCAL_BACKENDS.md)

PulseScribe führt Offline-Spracherkennung nativ in Rust aus (`crates/local-asr`) – ohne Python-Laufzeit, ohne `ffmpeg` und ohne `portaudio`. **Full**-Installer enthalten alle lokalen Engines; **Slim**-Installer unterstützen ausschließlich Cloud-Anbieter.

## Lokale Engines

Die Engine wird automatisch anhand von gewähltem Modell und Plattform bestimmt – es gibt keine separate Variable zur Backend-Auswahl.

| Engine | Cargo-Feature | Plattformen & Hardware | Modelle |
|--------|---------------|------------------------|---------|
| **FluidAudio CoreML** | `local-coreml` | macOS Apple Silicon (macOS 14+, Apple Neural Engine) | `parakeet-ultra`, `parakeet-v3` |
| **`whisper-rs`** (`whisper.cpp` GGML) | `local-whisper` | macOS (Metal-GPU), Windows (CPU, bis zu 8 Threads) | Kuratierte Whisper-GGML-Modelle, `large-v3-turbo-german`, eigene `.bin`-Pfade |
| **`sherpa-onnx`** (C-API `2.0.x`) | `local-sherpa` | macOS & Windows (CPU, bis zu 8 schnelle Kerne) | `canary-1b-v2`, `cohere-transcribe`, `qwen3-asr-0.6b`, `nemotron-streaming`; `parakeet-ultra` & `parakeet-v3` auf Windows / Builds ohne CoreML |

> `sherpa-onnx` nutzt immer den CPU-Execution-Provider (`provider = "cpu"`). Auf Apple Silicon laufen `parakeet-ultra` und `parakeet-v3` stattdessen direkt über die statisch gelinkte Swift/FluidAudio-CoreML-Bridge auf der Apple Neural Engine.

---

## Schnellstart

### Desktop-App (Full-Installer)

1. Öffne **Einstellungen → Allgemein**.
2. Stelle **Transkriptionsanbieter** auf **Lokale Offline-Erkennung**.
3. Wähle ein **Lokales Modell** (Empfehlung für Apple Silicon: `parakeet-ultra` oder `large-v3-turbo`; für reines Deutsch: `large-v3-turbo-german`; auf Windows-CPU: `parakeet-ultra` oder `large-v3-turbo-q5_0`).
4. Optional: Lade, wechsle, lösche oder entlade Modelle direkt unter **Einstellungen → Lokale Modelle**.

Im lokalen Modus laden Desktop-App und Daemon fehlende kuratierte Offline-Modelle beim Start oder beim ersten Diktat automatisch herunter und halten das aktive Modell warm im RAM.

### Konfiguration (`~/.pulsescribe/.env`)

```bash
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=parakeet-ultra   # Standard: large-v3-turbo
PULSESCRIBE_LANGUAGE=de                  # optional; leer lassen oder "auto" für automatische Erkennung
```

Der lokale Modus nutzt `PULSESCRIBE_LOCAL_MODEL`. Ist es nicht gesetzt, verwendet PulseScribe `large-v3-turbo`; nur die CLI versucht vorher `PULSESCRIBE_MODEL`.

### CLI (`pulsescribe`)

```bash
pulsescribe audio.m4a --mode local --model parakeet-ultra --language de
pulsescribe --record --mode local --model large-v3-turbo
```

- Die CLI dekodiert WAV, MP3, M4A/MP4/AAC, FLAC, OGG/Opus, CAF, MKV und weitere gängige Formate direkt in Rust (`symphonia` + `symphonia-opus`) ohne `ffmpeg`.
- Anders als Desktop-App und Daemon lädt die CLI fehlende Modelle **nicht** automatisch herunter. Lade kuratierte Modelle zuerst unter **Einstellungen → Lokale Modelle** herunter oder übergib einen lokalen Whisper-GGML-`.bin`-Pfad über `--model` / `PULSESCRIBE_LOCAL_MODEL`.

---

## Kuratierter Modellkatalog

### Whisper-Modelle (`whisper-rs`)

Standard-Whisper-Modelle laden GGML-Gewichte aus `ggerganov/whisper.cpp` (`main`).

| Modell-ID | Aliase | Format | Download | Hinweise |
|-----------|--------|--------|----------|----------|
| `large-v3-turbo` *(Standard)* | `turbo`, `whisper-large-v3-turbo`, `large-v3-turbo-q8_0` | GGML Q8_0 | 874 MB | Beste Balance aus Tempo und Qualität für Whisper |
| `large-v3-turbo-q5_0` | `turbo-q5`, `turbo-q5_0` | GGML Q5_0 | 574 MB | Kompaktere, schnellere Turbo-Variante für CPU oder wenig RAM |
| `large-v3` | `large`, `whisper-large-v3` | GGML Q5_0 | 1,08 GB | Höchste Standard-Whisper-Genauigkeit, langsamer |
| `medium` | `whisper-medium` | GGML | 1,53 GB | Unquantisiertes Medium-Modell |
| `small` | `whisper-small` | GGML | 466 MB | Schnelles, leichtes mehrsprachiges Modell |
| `base` | `whisper-base` | GGML | 142 MB | Geringer Platzbedarf, niedrigere Genauigkeit |
| `tiny` | `whisper-tiny` | GGML | 75 MB | Am schnellsten, einfachste Qualität |

Für reines deutsches Diktat siehe `large-v3-turbo-german` in der nächsten Tabelle.

- **Eigene GGML-Dateien:** Setze `PULSESCRIBE_LOCAL_MODEL` (oder `--model`) auf den Pfad einer lokalen `.bin`-Datei, um eigene `whisper.cpp`-GGML-Gewichte direkt über `whisper-rs` auszuführen.
- **Vokabular-Biasing:** Alle Whisper-Modelle übergeben bis zu 50 Begriffe aus `~/.pulsescribe/vocabulary.json` (`keywords`) als `initial_prompt`, gefolgt von einer Vokabular-Nachkorrektur.
- **Audio-Kontext:** `whisper-rs` belässt den vollen 30-s-Kontext (`audio_ctx = 0`) bei Greedy-Decoding (`best_of = 1`), damit `large-v3-turbo`-Modelle bei kurzen Aufnahmen nicht in Halluzinationsschleifen geraten.

### sherpa-onnx und spezialisierte lokale Modelle

Zusätzlich zu den Standard-Whisper-Modellen kuratiert PulseScribe spezialisierte Offline-Modelle in `crates/local-asr`:

```bash
# In ~/.pulsescribe/.env
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=parakeet-ultra   # oder parakeet-v3, canary-1b-v2, cohere-transcribe, qwen3-asr-0.6b, large-v3-turbo-german
```

| Modell-ID | Aliase | Engine | Download | Sprachen | Vokabular-Unterstützung | Spracheinstellung |
|-----------|--------|--------|----------|----------|-------------------------|-------------------|
| `parakeet-ultra` | `parakeet`, `parakeet-tdt-0.6b-ultra`, `parakeet-ultra-int8` | FluidAudio CoreML/ANE (macOS arm64) / `sherpa-onnx` (CPU) | 632 MB / 672 MB | 25 europäische | Nachkorrektur (`vocabulary.json`) | erkennt sie selbst |
| `parakeet-v3` | `parakeet-tdt-0.6b-v3` | FluidAudio CoreML/ANE (macOS arm64) / `sherpa-onnx` (CPU) | 633 MB / 670 MB | 25 europäische | Nachkorrektur (`vocabulary.json`) | erkennt sie selbst |
| `canary-1b-v2` | `canary`, `canary-1b` | `sherpa-onnx` (CPU) | 1,02 GB | 25 europäische | Nachkorrektur (`vocabulary.json`) | explizit (Locale-/ `en`-Fallback) |
| `cohere-transcribe` | `cohere`, `cohere-transcribe-2b` | `sherpa-onnx` (CPU) | 2,89 GB | 14 (AR, DE, EL, EN, ES, FR, IT, JA, KO, NL, PL, PT, VI, ZH) | Nachkorrektur (`vocabulary.json`) | explizit (Locale-/ `en`-Fallback) |
| `qwen3-asr-0.6b` | `qwen3-asr`, `qwen3` | `sherpa-onnx` (CPU) | 987 MB | 30 (DE, EN, EU & Asien) | Hotwords + Nachkorrektur (`vocabulary.json`) | optional (erkennt sie selbst) |
| `large-v3-turbo-german` | `turbo-de`, `turbo-german`, `whisper-large-v3-turbo-german` | `whisper-rs` (Metal / CPU) | 574 MB | Deutsch-Fine-Tune (`primeline`) | `initial_prompt` + Nachkorrektur | Deutsch (`de`) |

- **`parakeet-ultra` & `parakeet-v3` auf Apple Silicon (macOS 14+):** Full-macOS-Builds (`local-coreml` / `all-local`) führen beide Modelle über FluidAudio CoreML auf der **Apple Neural Engine (ANE)** aus (`FluidInference/parakeet-ultra-coreml` 632 MB / `parakeet-tdt-0.6b-v3-coreml` 633 MB) – typischerweise 28–81 ms Latenz bei geringerem Speicherbedarf als CPU-ONNX. Bestehende ONNX-Caches aktualisieren sich über `.pulsescribe-revision` automatisch. Windows und Builds ohne `local-coreml` nutzen `sherpa-onnx`-CPU-int8-Gewichte (`parakeet-ultra` lädt vom gepinnten GitHub-Release `model-parakeet-ultra-pr4179`).
- **`canary-1b-v2`** benötigt einen unterstützten 2-stelligen Sprachcode aus seinen 25 europäischen Sprachen; fehlende, nicht unterstützte oder `auto`-Werte fallen auf die Systemsprache (`LC_ALL`/`LC_MESSAGES`/`LANG`, dann die Einstellungen von macOS oder Windows) und sonst auf `en` zurück. Ein Sprachwechsel lädt den Modell-Slot neu.
- **`cohere-transcribe`** (Cohere 2B Conformer-Transformer, Apache 2.0) aktiviert Satzzeichen und Zahlenformatierung (`use_punct`, `use_itn`) und übergibt die Sprache pro Stream, sodass ein Sprachwechsel das Modell nicht neu laden muss.
- **`qwen3-asr-0.6b`** (Alibaba Qwen3-ASR, Apache 2.0) übergibt Hotwords aus `~/.pulsescribe/vocabulary.json` pro Stream (begrenzt auf 20 Begriffe / 200 Zeichen für das 512-Token-KV-Cache-Budget bei 15-s-Segmenten).
- **`large-v3-turbo-german`** (`cstr/whisper-large-v3-turbo-german-ggml` Q5_0, gepinnter Commit) läuft über `whisper-rs` (Metal auf macOS, CPU auf Windows) für reines deutsches Diktat.
- **Stille-Trimming & Segmentierung:** CoreML-Parakeet und Offline-`sherpa-onnx`-Modelle schneiden tote führende und abschließende Stille mit 250 ms Rand ab. Offline-`sherpa-onnx`-Modelle nutzen schnelle Nicht-Effizienz-CPU-Kerne (maximal 8) und teilen lange Aufnahmen an der leisesten 100-ms-Stelle der letzten 5 s: bis zu **25 s** je Stück für NeMo-Transducer (`parakeet-ultra`, `parakeet-v3`) und bis zu **15 s** je Stück für Encoder-Decoder-Modelle (`canary-1b-v2`, `cohere-transcribe`, `qwen3-asr-0.6b`).
- **Vokabular-Nachkorrektur:** Jedes lokale Modell wendet nach der Transkription deterministische Korrekturen aus `~/.pulsescribe/vocabulary.json` (`keywords`) an (Groß-/Kleinschreibung, Worttrennungen und konservative DE/EN-Phonetik).

---

## Live-Vorschau

Auf **macOS und Windows** kann das Overlay während des lokalen Diktats Live-Text anzeigen. Die Einstellung findest du unter **Einstellungen → Allgemein → Live-Vorschau** oder über `PULSESCRIBE_LOCAL_PREVIEW`.

| Modus | `.env`-Werte | Quelle | Unterstützte Modelle | Zusätzlicher Bedarf |
|-------|--------------|--------|----------------------|---------------------|
| **Aktives Modell** *(Standard)* | `true`, `on`, `1`, `yes`, `active`, `model` | Transkribiert das laufende Audiofenster periodisch mit dem bereits geladenen lokalen Modell | `parakeet-ultra`, `parakeet-v3`, alle Whisper-Modelle, eigene `.bin`-Dateien | Keiner (kein zweites Modell, kein Zusatz-RAM) |
| **Streaming-Modell** | `streaming`, `nemotron` | Separater `nemotron-streaming`-Online-Transducer über `sherpa-onnx` (2 CPU-Threads) | Alle lokalen Modelle (inkl. Canary, Cohere, Qwen3-ASR) | 682 MB Download, ca. 1,9 GB RAM im geladenen Zustand |
| **Aus** | `false`, `off`, `0`, `no` | Keine (Text erscheint nach dem Stoppen) | Alle lokalen Modelle | Keiner |

### Vorschau mit aktivem Modell (`true`)

- **Modell-Filter:** Langsame, nicht abbrechbare `sherpa-onnx`-Encoder-Decoder-Modelle (`canary-1b-v2`, `cohere-transcribe`, `qwen3-asr-0.6b`) werden für die Vorschau mit aktivem Modell automatisch übersprungen, damit sie die finale Ausgabe beim Stoppen nicht blockieren. Für Live-Vorschau mit diesen Modellen `streaming` wählen.
- **Adaptive Taktung:**
  - **CoreML/ANE-Parakeet** (`parakeet-ultra`, `parakeet-v3` auf Apple Silicon): schnelle Taktung – **0,6 s** Wartezeit nach Sprechbeginn, mindestens **0,35 s** Abstand zwischen Entwürfen.
  - **Whisper & CPU-Parakeet**: Standard-Taktung – **1,0 s** Wartezeit nach Sprechbeginn, mindestens **0,7 s** Abstand.
  - Folge-Entwürfe passen ihren Abstand adaptiv an: `max(Mindestabstand, 2 × Dauer des letzten Durchlaufs)`.
- **Entwurf vs. abgeschlossener Durchlauf:** Während des Sprechens hält die Entwurfs-Vorschau das unvollständige letzte Wort zurück. Nach **0,35 s** Ruhe zeigt ein abgeschlossener Durchlauf den vollständigen Text.
- **Wiederverwendung beim Stopp:** Bei Engines mit Stille-Trimming (`parakeet-ultra` und `parakeet-v3`) übernimmt PulseScribe das Ergebnis eines abgeschlossenen Vorschau-Durchlaufs direkt als finales Transkript, wenn danach kein neuer Sprachanteil folgt (innerhalb der ersten 20 s) – ohne doppelte Dekodierung.
- **Gleitendes Fenster & Schutzgrenzen:** Aufnahmen über **20 s** verschieben das Vorschaufenster auf die neuesten **10–20 s** (Schnitt am leisesten Abschnitt). Dauert ein Entwurfs-Durchlauf länger als **1,0 s**, pausiert die Vorschau für den Rest dieser Aufnahme. Die Vorschau löst keinen Kaltstart aus – sie läuft erst, sobald das aktive Modell bereits im RAM geladen ist.

### Nemotron-Streaming-Modell (`streaming`)

- Nutzt `nemotron-streaming` (Aliase: `nemotron`, `live-preview`), einen gepinnten `sherpa-onnx`-int8-Export von NVIDIA Nemotron 3.5 ASR Streaming 0.6B (560-ms-Chunks, Lizenz OpenMDW-1.1).
- **Einmaliger manueller Download:** Anders als Offline-Modelle wird `nemotron-streaming` (682 MB) **nicht** automatisch heruntergeladen. Lade es einmal unter **Einstellungen → Lokale Modelle** herunter. Ist `PULSESCRIBE_LOCAL_PREVIEW=streaming` vorher aktiv, funktioniert das Diktat trotzdem regulär ohne Live-Vorschau.
- **Eigener RAM-Slot:** Wird unabhängig vom Hauptmodell geladen (ca. 1,9 GB RAM geladen) und verdrängt das Offline-Modell nicht. Das finale eingefügte Transkript erzeugt weiterhin das gewählte Hauptmodell.
- Wird automatisch entladen, sobald `PULSESCRIBE_LOCAL_PREVIEW` von `streaming` weggestellt wird, der lokale Modus verlassen wird oder du **RAM leeren** klickst.

---

## Modell-Cache, Vorladen und Speicher

### Cache-Speicherorte

PulseScribe prüft zwei Orte in dieser Reihenfolge:

1. **Verwalteter Cache:** `~/.pulsescribe/models/<model_id>/` (die Desktop-App berücksichtigt zusätzlich `PULSESCRIBE_CONFIG_DIR`, der Headless-Daemon `--config-dir`). Speichert eine `.pulsescribe-revision`-Markierung, sodass aktualisierte Gewichte (etwa der Wechsel von CPU-ONNX auf CoreML-Parakeet) automatisch erneuert werden.
2. **Vorhandene Hugging-Face-Hub-Snapshots (nur lesend):** `~/.cache/huggingface/hub/models--<org>--<repo>/snapshots/<rev>/` (berücksichtigt auch `HF_HUB_CACHE`, `HUGGINGFACE_HUB_CACHE`, `HF_HOME` und `XDG_CACHE_HOME`). Passende Snapshots von Hugging-Face-Modellen werden ohne Duplikate mitgenutzt.

Das Löschen eines Modells unter **Einstellungen → Lokale Modelle** entfernt ausschließlich `~/.pulsescribe/models/<model_id>/` und lässt `~/.cache/huggingface/hub/` unverändert.

### RAM-Verwaltung & Vorladen

- **Einzelner Offline-Slot:** Es bleibt höchstens ein Offline-Modell gleichzeitig im RAM geladen. Beim Modellwechsel wartet PulseScribe laufende Transkriptionen ab und gibt die alten Gewichte frei, bevor die neuen geladen werden.
- **Automatisches Vorladen:** Im lokalen Modus der Desktop-App bzw. des Daemons werden fehlende kuratierte Offline-Modelle beim Start oder Modellwechsel im Hintergrund geladen und vorgewärmt.
- **RAM freigeben:** Beim Wechsel auf einen Cloud-Anbieter werden lokale Gewichte (inkl. Nemotron) automatisch entladen. Im lokalen Modus kannst du den Speicher jederzeit manuell über **Einstellungen → Lokale Modelle → RAM leeren** freigeben.

---

## Installer, Plattformhinweise und Quellcode-Builds

### Release-Varianten

- **Full (`macOS arm64` DMG / `Windows x64` NSIS):** Gebaut mit `--features all-local`. Enthält `whisper-rs`, `sherpa-onnx`-`2.0.x`-Bibliotheken und auf macOS arm64 die statisch gelinkte FluidAudio-CoreML/ANE-Bridge.
- **Slim:** Reine Cloud-Variante ohne einkompilierte lokale ASR-Engines.

### Plattformhinweise

- **macOS (Apple Silicon, macOS 14+):** `parakeet-ultra` und `parakeet-v3` laufen auf der Apple Neural Engine (CoreML); Whisper-Modelle nutzen die Metal-GPU; weitere `sherpa-onnx`-Modelle nutzen schnelle CPU-Kerne (max. 8).
- **Windows (x64):** Alle lokalen Engines laufen auf der CPU (`whisper-rs` bis zu 8 Threads, `sherpa-onnx` bis zu 8 Threads). CUDA/GPU-Beschleunigung ist in Windows-Builds nicht einkompiliert; für zügiges Offline-Diktat empfehlen sich `parakeet-ultra`, `parakeet-v3`, `large-v3-turbo-q5_0` oder `small`.

### Aus dem Quellcode bauen

Benötigt Rust ≥ 1.88 und `cmake` (für `whisper-rs`). Für `local-coreml` auf Apple-Silicon-macOS wird zusätzlich die Xcode-/Swift-6-Toolchain (macOS 14+) benötigt.

Verfügbare Cargo-Features für `pulsescribe-desktop`, `pulsescribe-daemon`, `pulsescribe-cli` und `pulsescribe-local-asr`:
- `local-whisper` – `whisper-rs` (Metal auf macOS, CPU auf Windows)
- `local-sherpa` – dynamischer `sherpa-onnx`-C-API-`2.0.x`-Loader
- `local-coreml` – FluidAudio-CoreML/ANE-Bridge (nur macOS arm64; auf anderen Targets wirkungslos)
- `all-local` – aktiviert alle drei

```bash
cargo run --release -p pulsescribe-desktop --features all-local
cargo run --release -p pulsescribe-cli --features all-local -- audio.wav --mode local --model parakeet-ultra
```

#### Suchpfad für die `sherpa-onnx`-Bibliothek (Quellcode-Builds)

Full-Installer liefern `libsherpa-onnx-c-api.dylib` (macOS) bzw. `sherpa-onnx-c-api.dll` (Windows) bereits mit. Für eigene Builds mit `local-sherpa` wird eine `sherpa-onnx`-**`2.0.x`**-Bibliothek (`libsherpa-onnx-c-api.dylib` / `sherpa-onnx-c-api.dll` / `libsherpa-onnx-c-api.so`) in dieser Reihenfolge gesucht:

1. `$PULSESCRIBE_SHERPA_LIB_DIR/<lib>`
2. Verzeichnis der ausführbaren Datei (bei macOS-App-Bundles auch `Contents/Frameworks/<lib>`)
3. `~/.pulsescribe/libs/<lib>` (bzw. `<config_dir>/libs/<lib>` bei Überschreibung über `PULSESCRIBE_CONFIG_DIR` in der Desktop-App oder `--config-dir` im Daemon)
4. System-Suchpfad des dynamischen Linkers

---

## Umgebungsvariablen

| Variable | Werte | Standard | Beschreibung |
|----------|-------|----------|--------------|
| `PULSESCRIBE_MODE` | `local` | `deepgram` | Offline-Transkription aktivieren |
| `PULSESCRIBE_LOCAL_MODEL` | Kuratierte Modell-ID, Alias oder lokaler GGML-`.bin`-Pfad | `large-v3-turbo` | Lokales Modell (nur die CLI fällt sonst auf `PULSESCRIBE_MODEL` zurück) |
| `PULSESCRIBE_LANGUAGE` | ISO-639-1-Code (z. B. `de`, `en`) oder `auto` | `auto` | Sprachhinweis (`canary-1b-v2` und `cohere-transcribe` fallen auf System-Locale / `en` zurück) |
| `PULSESCRIBE_LOCAL_PREVIEW` | `true` (`on`), `streaming` (`nemotron`), `false` (`off`) | `true` | Live-Vorschau im Overlay beim lokalen Diktat |
| `PULSESCRIBE_SHERPA_LIB_DIR` | Verzeichnispfad | ungesetzt | Alternatives Verzeichnis für die `sherpa-onnx`-`2.0.x`-C-API-Bibliothek |
| `PULSESCRIBE_CONFIG_DIR` | Verzeichnispfad | `~/.pulsescribe` | Nur Desktop-App: alternatives Basisverzeichnis (`.env`, `models/`, `libs/`, `vocabulary.json`); der Daemon nutzt `--config-dir` |

---

## Beispielkonfigurationen

### Apple Silicon – Schnell für Deutsch & Mehrsprachigkeit (Empfohlen)

```bash
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=parakeet-ultra
PULSESCRIBE_LANGUAGE=de
PULSESCRIBE_LOCAL_PREVIEW=true
```

### Reines Deutsch mit Whisper & Vokabular-Biasing

```bash
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=large-v3-turbo-german
PULSESCRIBE_LANGUAGE=de
PULSESCRIBE_LOCAL_PREVIEW=true
```

### Windows-CPU / wenig RAM

```bash
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=large-v3-turbo-q5_0   # oder parakeet-ultra
PULSESCRIBE_LANGUAGE=en
PULSESCRIBE_LOCAL_PREVIEW=false
```

### Encoder-Decoder-Modell mit Live-Vorschau

```bash
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=qwen3-asr-0.6b        # nemotron-streaming unter Lokale Modelle herunterladen
PULSESCRIBE_LANGUAGE=de
PULSESCRIBE_LOCAL_PREVIEW=streaming
```

---

## Fehlerbehebung

### „is not compiled into this build“ / Slim-Build

Du verwendest einen **Slim**-Installer oder einen Quellcode-Build ohne lokale Cargo-Features. Installiere die **Full**-Version oder baue mit `--features all-local` (bzw. dem benötigten Feature `local-whisper` / `local-sherpa` / `local-coreml`) neu.

### `libsherpa-onnx-c-api` nicht gefunden oder falsche ABI-Version

PulseScribe benötigt die `sherpa-onnx`-**`2.0.x`**-C-API. Full-Installer bringen sie mit; bei Quellcode-Builds lege die passenden `2.0.x`-Bibliotheken unter `~/.pulsescribe/libs/` ab oder setze `PULSESCRIBE_SHERPA_LIB_DIR`.

### CLI meldet `local model '<id>' is not downloaded yet`

Die CLI lädt Modelle nicht automatisch herunter. Lade das Modell einmal über **Einstellungen → Lokale Modelle** in der Desktop-App herunter oder gib über `--model` einen lokalen Whisper-GGML-`.bin`-Pfad an.

### Keine Live-Vorschau beim Sprechen

- Prüfe `PULSESCRIBE_LOCAL_PREVIEW` (`true` oder `streaming`).
- `canary-1b-v2`, `cohere-transcribe` und `qwen3-asr-0.6b` unterstützen keine Vorschau über das aktive Modell (`true`); wechsle auf `streaming` und lade `nemotron-streaming` unter **Einstellungen → Lokale Modelle** herunter.
- Die Vorschau mit aktivem Modell wartet, bis das Modell im RAM geladen ist (kein Kaltstart durch Vorschau), und pausiert für den Rest einer Aufnahme, wenn ein Entwurfs-Durchlauf länger als `1,0 s` dauert.

### Hoher Arbeitsspeicherverbrauch

- Wechsle von `cohere-transcribe` oder `medium` auf `parakeet-ultra` oder `large-v3-turbo-q5_0`.
- Stelle `PULSESCRIBE_LOCAL_PREVIEW` von `streaming` auf `true` oder `false`, um Nemotron (ca. 1,9 GB RAM) freizugeben.
- Klicke unter **Einstellungen → Lokale Modelle** auf **RAM leeren**, um geladene Gewichte sofort freizugeben.

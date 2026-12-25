# PulseScribe

[![Rust CI](https://github.com/KLIEBHAN/pulsescribe/actions/workflows/rust.yml/badge.svg)](https://github.com/KLIEBHAN/pulsescribe/actions/workflows/rust.yml)

[🇺🇸 English Version](README.md)

**Spracheingabe für macOS und Windows** – inspiriert von [Wispr Flow](https://wisprflow.ai).

Hotkey drücken, sprechen, loslassen – Text erscheint. Das war's.

<p align="center">
  <img src="docs/assets/demo.gif" alt="PulseScribe Demo" width="700">
</p>

## Features

- **Echtzeit-Streaming** – ~300 ms Latenz mit Deepgram-Live-WebSockets
- **Live-Text offline** – native Rust-Offline-ASR auf macOS und Windows (Apple Neural Engine CoreML für Parakeet, Metal/CPU `whisper-rs` und `sherpa-onnx`) zeigt Live-Text im Overlay mit dem aktiven Modell ohne Zusatz-RAM oder über ein optionales Nemotron-Streaming-Modell mit jedem lokalen Modell
- **Mehrere Provider** – Deepgram, OpenAI, Groq, eigene OpenAI-kompatible Server (`openai_compatible`) oder vollständig lokale Offline-Modelle
- **LLM-Nachbearbeitung** – Transkriptionen bereinigen mit Groq, OpenAI, OpenRouter, Gemini oder eigenen OpenAI-kompatiblen Servern (`openai_compatible`)
- **Kontext-Awareness** – Passt den Schreibstil an die aktive App an (E-Mail, Chat, Code)
- **Visuelles Feedback** – Natives GPU-gerendertes Overlay zeigt Status, Pegel, Live-Text sowie Fehler beim Einfügen oder Kopieren
- **Audiodateien & Verlauf** – Bestehende Audiodateien direkt im Tray-Menü (**Audiodatei transkribieren…**), im Finder (**Öffnen mit → PulseScribe**) oder per CLI transkribieren, das letzte Diktat über **Letztes Transkript kopieren** sichern und frühere Diktate unter **Einstellungen → Verlauf** durchsuchen

## Inhaltsverzeichnis

- [Installation](#installation)
- [Schnellstart](#schnellstart)
- [Hotkey-Konfiguration](#hotkey-konfiguration)
- [Provider-Auswahl](#provider-auswahl)
- [LLM-Nachbearbeitung](#llm-nachbearbeitung)
- [Bekannte Einschränkungen](#bekannte-einschränkungen)
- [Troubleshooting](#troubleshooting)
- [Dokumentation](#dokumentation)

---

## Installation

### Fertige Installer (empfohlen)

Download von [Releases](https://github.com/KLIEBHAN/pulsescribe/releases):
- **macOS (Apple Silicon):** `PulseScribe-{version}-macOS-arm64-Full.dmg` (lokal + Cloud) oder `PulseScribe-{version}-macOS-arm64-Slim.dmg` (nur Cloud)
- **Windows (x64):** `PulseScribe-{version}-Windows-x64-Full-Setup.exe` (lokal + Cloud) oder `PulseScribe-{version}-Windows-x64-Slim-Setup.exe` (nur Cloud)

Installierte Versionen prüfen GitHub Releases automatisch im Hintergrund und unterstützen SHA-256-geprüfte In-App-Updates über **Nach Updates suchen…** im Menüleisten-/Tray-Menü oder den Button unten im Einstellungsfenster. Details: [Updates und Releases](docs/UPDATES.md).

**Benötigte Berechtigungen (macOS):**
- **Mikrofon** – Systemeinstellungen → Datenschutz & Sicherheit → Mikrofon
- **Bedienungshilfen** – Für Auto-Paste (`⌘V`-Simulation)
- **Eingabemonitoring** – Für Hold-to-Record-Hotkeys

### Aus dem Quellcode bauen (Rust)

Benötigt Rust ≥ 1.88 (`cmake` für `--features all-local`, sowie Xcode / Swift 6 auf macOS 14+ für `local-coreml`):

```bash
git clone https://github.com/KLIEBHAN/pulsescribe.git && cd pulsescribe

# Nur Cloud-Anbieter (Slim)
cargo run --release -p pulsescribe-desktop

# Vollversion mit lokaler Offline-ASR (FluidAudio CoreML/ANE auf macOS arm64 + whisper-rs + sherpa-onnx)
cargo run --release -p pulsescribe-desktop --features all-local
```

**Autostart:** Direkt unter **Einstellungen → Allgemein → Bei Anmeldung starten** aktivieren. Siehe [macOS Build](docs/BUILDING_MACOS.md) und [Windows Build](docs/BUILDING_WINDOWS.md).

---

## Schnellstart

### 1. API-Key besorgen *(für den lokalen Modus nicht nötig)*

| Provider | Gratis-Kontingent | Key holen |
|----------|-------------------|-----------|
| **Deepgram** (empfohlen) | 200 $ Guthaben | [console.deepgram.com](https://console.deepgram.com) |
| **Groq** | Kostenlos | [console.groq.com](https://console.groq.com) |
| **OpenAI** | Pay-as-you-go | [platform.openai.com](https://platform.openai.com/api-keys) |

### 2. Konfigurieren

Direkt in der Desktop-App unter **Einstellungen → Allgemein** konfigurieren oder `.env.example` kopieren:

```bash
mkdir -p ~/.pulsescribe
cp .env.example ~/.pulsescribe/.env
nano ~/.pulsescribe/.env
```

Minimale `~/.pulsescribe/.env`:

```bash
DEEPGRAM_API_KEY=dein_key_hier
PULSESCRIBE_MODE=deepgram
```

Das Mikrofon wählst du unter **Einstellungen → Allgemein → Mikrofon** und übernimmst es mit **Änderungen speichern** ab der nächsten Aufnahme. **Systemstandard** folgt dem Standardgerät des Betriebssystems, **Aktualisieren** lädt die Geräteliste neu. Ist ein gespeichertes Mikrofon nicht verfügbar, weicht PulseScribe automatisch auf ein verfügbares Eingabegerät aus.

### 3. Starten & Nutzen

**PulseScribe** über `/Applications` (macOS), das Startmenü (Windows) oder aus dem Quellcode per `cargo run --release -p pulsescribe-desktop` starten.

**Standard-Hotkeys:**
- **macOS:** `Fn` (Globe-Taste) halten → sprechen → loslassen
- **Windows:** `Ctrl+Win` halten → sprechen → loslassen, oder `Ctrl+Alt+R` drücken → sprechen → erneut `Ctrl+Alt+R` drücken

Alle Einstellungen und Deepgram-Streaming-Timeouts werden beim Speichern per Hot-Reload übernommen und sind in [docs/KONFIGURATION.md](docs/KONFIGURATION.md) dokumentiert.

---

## Hotkey-Konfiguration

### Modi

| Modus | Verhalten | Geeignet für |
|-------|-----------|--------------|
| **Hold** (Standard) | Taste halten → sprechen → loslassen | Schnelle Diktate |
| **Toggle** | Drücken → sprechen → nochmal drücken | Längere Aufnahmen |

Beide Modi können gleichzeitig aktiv sein.

### Konfiguration

Unter **Einstellungen → Allgemein → Tastenkürzel** auf **Aufzeichnen** klicken und die Tasten drücken, oder `~/.pulsescribe/.env` bearbeiten:

```bash
# Hold-to-Record (Push-to-Talk)
PULSESCRIBE_HOLD_HOTKEY=fn          # macOS Standard (Fn/Globe-Taste)
PULSESCRIBE_HOLD_HOTKEY=ctrl+win    # Windows Standard

# Toggle (Drücken-Start, Drücken-Stop)
PULSESCRIBE_TOGGLE_HOTKEY=f19       # Empfohlen für macOS
PULSESCRIBE_TOGGLE_HOTKEY=ctrl+alt+r # Windows Standard
```

### Unterstützte Formate

| Format | Beispiele |
|--------|-----------|
| Funktionstasten | `f1`, `f12`, `f19` |
| Einzeltasten | `fn`, `capslock`, `space`, `tab`, `esc` |
| Kombinationen | `cmd+shift+r`, `ctrl+alt+space`, `ctrl+win` |

### Visuelles Feedback

Das Overlay ist monochrom; Farbe markiert nur Ergebnisse. Die Statuszeile bleibt immer an derselben Stelle; Live-Text und Fehler erscheinen darüber.

| Status | Overlay | Bedeutung |
|--------|---------|-----------|
| Listening | Gedimmtes Mikrofon, niedrige Balken, „Höre zu…“ | Hotkey gedrückt, wartet auf Sprache |
| Recording | Balken folgen der Stimme, Live-Text über der Statuszeile | Sprache erkannt, Aufnahme läuft |
| Preparing / Transcribing / Refining | Linie mit wanderndem Lichtschimmer, Statustext | Modell lädt, Text wird verarbeitet, LLM-Nachbearbeitung |
| Done | Grüner Haken, „Eingefügt“ | Text eingefügt |
| No speech | Gelbes Warnsymbol, „Keine Sprache“ | Nichts eingefügt |
| Paste/Copy fehlgeschlagen | Gelb „Nicht eingefügt“ mit nächstem Schritt, × | Transkript kopiert bzw. über „Letztes Transkript kopieren“ verfügbar |
| Error | Rot „Fehler“ mit Ursache und nächstem Schritt, × | Fehler aufgetreten |

Fehler und fehlgeschlagenes Einfügen/Kopieren bleiben sichtbar, bis du auf × klickst oder die nächste Aufnahme startest; sonst gehen Klicks durch das Overlay hindurch.

---

## Provider-Auswahl

| Provider | Latenz | Methode | Geeignet für |
|----------|--------|---------|--------------|
| **Deepgram** | ~300 ms | WebSocket | Täglicher Cloud-Einsatz (Standard) |
| **Groq** | ~1 s | REST | Gratis-Tier, schnell |
| **OpenAI** | ~2–3 s | REST | Hohe Genauigkeit, SRT/VTT (`whisper-1`) |
| **Lokal** | ~28–81 ms (ANE) / variiert | CoreML/ANE, `whisper-rs`, `sherpa-onnx` | Offline, Datenschutz |
| **Eigener Server** (`openai_compatible`) | LAN-abhängig | REST | Selbst gehosteter Whisper-/Parakeet-Server |

```bash
# In ~/.pulsescribe/.env
PULSESCRIBE_MODE=deepgram  # oder: openai, groq, local, openai_compatible (eigener Server, siehe docs/KONFIGURATION.md)
```

### Lokaler Modus (Offline)

Den **Full**-Installer installieren (enthält FluidAudio CoreML/ANE auf Apple-Silicon-macOS, `whisper-rs` Metal/CPU und `sherpa-onnx` CPU) oder mit `--features all-local` bauen, dann unter **Einstellungen → Allgemein** **Lokale Offline-Erkennung** wählen (oder Modelle unter **Einstellungen → Lokale Modelle** verwalten). Fehlende kuratierte Offline-Modelle werden beim Start oder ersten Diktat automatisch heruntergeladen.

```bash
# In ~/.pulsescribe/.env
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=parakeet-ultra   # Standard: large-v3-turbo
```

Siehe [Lokale Backends](docs/LOKALE_BACKENDS.md) für alle Modelle, Engines und Live-Vorschau-Optionen.

---

## LLM-Nachbearbeitung

Aktiviere Refine, um Transkriptionen zu bereinigen:

- Entfernt Füllwörter (ähm, also, quasi)
- Korrigiert Grammatik und Zeichensetzung
- Interpretiert Sprach-Commands („neuer Absatz“ → ¶)

```bash
# In ~/.pulsescribe/.env
PULSESCRIBE_REFINE=true
PULSESCRIBE_REFINE_PROVIDER=groq  # Standard (Gratis-Tier)
```

### Kontext-Awareness

PulseScribe erkennt die aktive App und passt den Schreibstil an:

| Kontext | Apps | Stil |
|---------|------|------|
| `email` | Mail, Outlook, Spark, Thunderbird | Formell, vollständige Sätze |
| `chat` | Slack, Discord, Nachrichten, Telegram, WhatsApp, Signal | Locker, kurz |
| `code` | VS Code, Cursor, Zed, Xcode, Terminal, Ghostty | Technisch, Begriffe beibehalten |

### Sprach-Commands

Mit aktiviertem Refine funktionieren gesprochene deutsche und englische Befehle automatisch:

| Sprechen | Ergebnis |
|----------|----------|
| „neuer Absatz“ / „new paragraph“ | ¶ |
| „Komma“ / „comma“ | `,` |
| „Fragezeichen“ / „question mark“ | `?` |

Siehe [Konfigurations-Referenz](docs/KONFIGURATION.md) für alle Refine-Optionen.

---

## Bekannte Einschränkungen

| Bereich | Einschränkung |
|---------|---------------|
| **Plattformen** | Desktop-Installer gibt es für macOS (Apple Silicon) und Windows (x64); Linux-Desktop noch nicht unterstützt |
| **LLM-Refine** | Erfordert einen LLM-Anbieter (Groq, OpenAI, OpenRouter, Gemini oder einen eigenen OpenAI-kompatiblen Server) |
| **Windows lokale ASR** | Läuft ausschließlich auf der CPU (keine CUDA-/GPU-Beschleunigung einkompiliert) |
| **Unsignierte Quellcode-Builds** | macOS: Bedienungshilfen nach jedem lokalen Ad-hoc-Rebuild neu autorisieren |

---

## Troubleshooting

| Problem | Lösung |
|---------|--------|
| API-Key fehlt | `DEEPGRAM_API_KEY` (oder Schlüssel des gewählten Anbieters) in Einstellungen → Allgemein oder `~/.pulsescribe/.env` setzen |
| Mikrofon geht nicht | OS-Mikrofonberechtigung und gewähltes Eingabegerät unter Einstellungen → Allgemein prüfen |
| Keine Berechtigung | Mikrofon + Bedienungshilfen + Eingabemonitoring in den Systemeinstellungen freigeben (macOS) |
| Auto-Paste funktioniert nicht | App in Bedienungshilfen neu hinzufügen (macOS) oder **Letztes Transkript kopieren** nutzen |

**Logs:** `~/.pulsescribe/logs/pulsescribe.log`

**Diagnose:** Einstellungen → Diagnose → Diagnose exportieren

Weitere Lösungen unter [Detailliertes Troubleshooting](#detailliertes-troubleshooting) unten.

---

## Dokumentation

| Dokument | Beschreibung |
|----------|--------------|
| [Konfigurations-Referenz](docs/KONFIGURATION.md) | Alle Einstellungen und Umgebungsvariablen |
| [CLI-Referenz](docs/CLI_REFERENCE.md) | Kommandozeilen-Optionen für `pulsescribe` (`pulsescribe-cli`) |
| [Lokale Backends](docs/LOKALE_BACKENDS.md) | Offline-Transkription einrichten |
| [Sicherheit & Datenschutz](docs/SICHERHEIT.md) | Datenverarbeitung und Berechtigungen |
| [Netzwerk-Anforderungen](docs/NETZWERK.md) | Endpunkte und Firewall-Regeln |
| [macOS Build](docs/BUILDING_MACOS.md) | App-Bundle und DMG-Erstellung |
| [Windows Build](docs/BUILDING_WINDOWS.md) | EXE und NSIS-Installer-Erstellung |
| [Updates & Releases](docs/UPDATES.md) | Release-Prozess und Update-Prüfung |
| [Beitragen](CONTRIBUTING.md) | Entwicklungs-Setup und Richtlinien |

---

## CLI-Nutzung

Für Skripte und Automatisierung die eigenständige `pulsescribe`-CLI (`crates/cli`) verwenden:

```bash
# Datei transkribieren
pulsescribe audio.mp3

# Vom Mikrofon aufnehmen
pulsescribe --record --copy

# Mit LLM-Nachbearbeitung
pulsescribe --record --refine --context email
```

Aus einem Quellcode-Checkout per `cargo run --release -p pulsescribe-cli -- <args>`. Siehe [CLI-Referenz](docs/CLI_REFERENCE.md) für alle Optionen.

---

## Detailliertes Troubleshooting

### Auto-Paste funktioniert nicht (macOS App Bundle)

**Symptom:** Bedienungshilfen werden als fehlend gemeldet, obwohl PulseScribe eingetragen ist.

**Ursache:** Lokal ad-hoc signierte Builds ändern ihren Signatur-Hash bei jedem Rebuild. Offizielle Releases nutzen ein festes Signaturzertifikat, sodass Berechtigungen bei Updates erhalten bleiben.

**Lösung:**
1. Systemeinstellungen → Datenschutz & Sicherheit → Bedienungshilfen
2. PulseScribe entfernen (Minus-Button)
3. PulseScribe neu hinzufügen (Plus-Button oder Drag & Drop)

### Zwischenablage-Verhalten

- Standardmäßig fügt die Desktop-App das Transkript automatisch ein (`PULSESCRIBE_AUTO_PASTE=true`) und **stellt den vorherigen Inhalt der Zwischenablage anschließend wieder her**.
- Um Transkripte nur in die Zwischenablage zu kopieren, deaktiviere **Transkript automatisch einfügen** unter **Einstellungen → Allgemein** (oder setze `PULSESCRIBE_AUTO_PASTE=false`).
- Beim Headless-Daemon (`pulsescribe-daemon`) lässt `--no-clipboard-restore` das Transkript nach dem Einfügen in der Zwischenablage stehen.

### Log-Dateien

```bash
# Rotierendes Desktop-/Daemon-Log (max. 5 MiB -> pulsescribe.log.1)
~/.pulsescribe/logs/pulsescribe.log
```

### Häufige Probleme

| Problem | Lösung |
|---------|--------|
| Lokales Modell fehlt | Unter Einstellungen → Lokale Modelle herunterladen (oder beim ersten Diktat automatisch laden lassen) |
| Slim-Build startet keinen lokalen Modus | **Full**-Release installieren oder mit `--features all-local` neu bauen |
| Transkription langsam | `deepgram`, `groq`, `parakeet-ultra` oder ein kleineres lokales Modell (`large-v3-turbo-q5_0`) nutzen |
| Deepgram schneidet letztes Wort ab | `PULSESCRIBE_DEEPGRAM_TAIL_PADDING_SECONDS` oder `PULSESCRIBE_DEEPGRAM_EMPTY_FINALIZE_GRACE_SECONDS` erhöhen |

---

## Lizenz

MIT License – siehe [LICENSE](LICENSE) für Details.

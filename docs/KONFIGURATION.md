# Konfigurations-Referenz

[🇺🇸 English Version](CONFIGURATION.md)

Vollständige Referenz aller PulseScribe-Konfigurationsoptionen. Einstellungen können über Umgebungsvariablen oder `~/.pulsescribe/.env` konfiguriert werden.

## Schnellstart

```bash
# Beispielkonfiguration kopieren
cp .env.example ~/.pulsescribe/.env

# Mit API-Keys bearbeiten
nano ~/.pulsescribe/.env
```

**Prioritätsreihenfolge:** CLI-Argumente > Umgebungsvariablen > `.env`-Datei > Defaults

---

## API-Keys

Mindestens ein API-Key für Cloud-Transkription erforderlich:

| Variable             | Provider                   | Key holen                                                                 |
| -------------------- | -------------------------- | ------------------------------------------------------------------------- |
| `DEEPGRAM_API_KEY`   | Deepgram (empfohlen)       | [console.deepgram.com](https://console.deepgram.com) – $200 Startguthaben |
| `OPENAI_API_KEY`     | OpenAI                     | [platform.openai.com](https://platform.openai.com/api-keys)               |
| `GROQ_API_KEY`       | Groq                       | [console.groq.com](https://console.groq.com) – kostenlose Stufe           |
| `OPENROUTER_API_KEY` | OpenRouter (für Refine)    | [openrouter.ai](https://openrouter.ai/keys)                               |
| `GEMINI_API_KEY`     | Google Gemini (für Refine) | [aistudio.google.com](https://aistudio.google.com/apikey)                 |

---

## Transkription

### Provider-Auswahl

| Variable                | Werte                                 | Default  | Beschreibung                                 |
| ----------------------- | ------------------------------------- | -------- | -------------------------------------------- |
| `PULSESCRIBE_MODE`      | `deepgram`, `openai`, `groq`, `local`, `openai_compatible` | `openai` | Transkriptions-Provider |
| `PULSESCRIBE_MODEL`     | Provider-spezifisch                   | Auto     | Provider-Default überschreiben               |
| `PULSESCRIBE_LANGUAGE`  | `de`, `en`, `auto`, etc.              | `auto`   | Sprachcode (explizit verbessert Genauigkeit) |
| `PULSESCRIBE_STREAMING` | `true`, `false`                       | `true`   | WebSocket-Streaming für Deepgram             |

Bei `PULSESCRIBE_LANGUAGE=auto` oder nicht gesetzter Sprache aktivieren Deepgram-REST-Anfragen die [Spracherkennung](https://developers.deepgram.com/docs/language-detection) (`detect_language=true`). Deepgram-Streaming nutzt [mehrsprachige Erkennung](https://developers.deepgram.com/docs/multilingual-code-switching) (`language=multi`, Nova-2/Nova-3), da die automatische Sprachbestimmung beim Streaming nicht unterstützt wird. Eine explizite Sprache wie `de` wird unverändert gesendet. Ohne beide Optionen würde Deepgram [standardmäßig Englisch verwenden](https://developers.deepgram.com/docs/language).

### Provider-spezifische Modelle

| Provider     | Modelle                                                    | Empfohlen           |
| ------------ | ---------------------------------------------------------- | ------------------- |
| **Deepgram** | `nova-3`, `nova-2`                                         | `nova-3`            |
| **OpenAI**   | `gpt-4o-transcribe`, `gpt-4o-mini-transcribe`, `whisper-1` | `gpt-4o-transcribe` |
| **Groq**     | `whisper-large-v3`, `distil-whisper-large-v3-en`           | `whisper-large-v3`  |
| **Lokal**    | `tiny`, `base`, `small`, `medium`, `large`, `turbo`        | `turbo`             |
| **Eigener Server** | Serverabhängig, z. B. `whisper-1`, `large-v3-turbo`  | `whisper-1`         |

### Eigener Server (OpenAI-kompatibel)

`PULSESCRIBE_MODE=openai_compatible` lädt jede Aufnahme zu einem eigenen Server hoch, der die Transkriptions-API von OpenAI anbietet (`POST /audio/transcriptions`), etwa ein Whisper-Server auf einem anderen Rechner im Netzwerk. Die Transkription beginnt nach dem Ende der Aufnahme; Live-Text gibt es in diesem Modus nicht. In den Einstellungen unter Providers den Modus `openai_compatible` wählen und die Server-URL sowie optional das Server-Modell eintragen, oder die Variablen unten in der `.env` setzen.

| Variable                     | Beispiel                   | Beschreibung                                                       |
| ---------------------------- | -------------------------- | ------------------------------------------------------------------ |
| `OPENAI_COMPATIBLE_BASE_URL` | `http://mac-mini:7860/v1`  | Pflicht. Basis-URL der API einschließlich `/v1`. Mit `http://` gehen Audio und Key unverschlüsselt übers Netz: nur im vertrauenswürdigen LAN, sonst HTTPS |
| `OPENAI_COMPATIBLE_API_KEY`  | –                     | Optional. Nur nötig, wenn der Server einen Key prüft; `OPENAI_API_KEY` wird nie dorthin gesendet |
| `OPENAI_COMPATIBLE_MODEL`    | `large-v3`            | Optional. Modellname, den der Server erwartet. Ohne Angabe sendet PulseScribe `whisper-1`; Server bilden diesen Namen unterschiedlich ab oder lehnen ihn ab, daher die Modellnamen des Servers prüfen |

In den Einstellungen listet das Feld „Server Model“ die Modelle, die der Server unter `GET /models` meldet (geladen beim Öffnen, nach dem Bearbeiten der Server-URL oder per Refresh); ein Name lässt sich jederzeit auch eintippen. Auf der Kommandozeile überschreibt `--model` die Variable `OPENAI_COMPATIBLE_MODEL`. PulseScribe fordert JSON an (`response_format=json`), sendet hinterlegte Vokabular-Begriffe als OpenAI-`prompt` (kommagetrennt, bis zu 50 Begriffe / 2.000 Zeichen) und übernimmt nur das Feld `text` der Antwort; Untertitelformate wie SRT gibt es in diesem Modus nicht.

---

## LLM-Nachbearbeitung (Refine)

Entfernt Füllwörter, korrigiert Grammatik, formatiert Absätze:

| Variable                      | Werte                                    | Default               | Beschreibung                   |
| ----------------------------- | ---------------------------------------- | --------------------- | ------------------------------ |
| `PULSESCRIBE_REFINE`          | `true`, `false`                          | `false`               | LLM-Nachbearbeitung aktivieren |
| `PULSESCRIBE_REFINE_PROVIDER` | `groq`, `openai`, `openrouter`, `gemini` | `openai`              | LLM-Provider                   |
| `PULSESCRIBE_REFINE_MODEL`    | Provider-spezifisch                      | `openai/gpt-oss-120b` | Modell für Refine              |

### Refine-Modelle nach Provider

| Provider       | Empfohlene Modelle                                         |
| -------------- | ---------------------------------------------------------- |
| **Groq**       | `llama-3.3-70b-versatile`, `mixtral-8x7b-32768`            |
| **OpenAI**     | `gpt-4o`, `gpt-4o-mini`                                    |
| **OpenRouter** | `openai/gpt-4o`, `anthropic/claude-3.5-sonnet`             |
| **Gemini**     | `gemini-3-flash-preview` (default), `gemini-3-pro-preview` |

### Gemini Thinking Level

Gemini 3 Modelle verwenden automatische `thinking_level`-Optimierung für die Transkript-Nachbearbeitung:

| Modell                               | Thinking Level | Hinweise                                          |
| ------------------------------------ | -------------- | ------------------------------------------------- |
| **Flash** (`gemini-3-flash-preview`) | `minimal`      | Schnellste Latenz, ideal für schnelle Korrekturen |
| **Pro** (`gemini-3-pro-preview`)     | `low`          | `minimal` wird von Pro nicht unterstützt          |

Dies wird automatisch basierend auf dem Modellnamen konfiguriert – keine manuelle Konfiguration nötig.

### Kontext-Awareness

| Variable                   | Werte                              | Beschreibung                                    |
| -------------------------- | ---------------------------------- | ----------------------------------------------- |
| `PULSESCRIBE_CONTEXT`      | `email`, `chat`, `code`, `default` | Kontext erzwingen (überschreibt Auto-Erkennung) |
| `PULSESCRIBE_APP_CONTEXTS` | JSON                               | Eigene App-Kontext-Zuordnungen                  |

**Auto-Erkennung:** PulseScribe erkennt die aktive App und passt den Schreibstil an:

- **email:** Mail, Outlook, Spark → Formell, vollständige Sätze
- **chat:** Slack, Discord, Messages → Locker, kurz und knapp
- **code:** VS Code, Cursor, Terminal → Technisch, Begriffe beibehalten

Beispiel für eigene Zuordnungen:

```bash
PULSESCRIBE_APP_CONTEXTS='{"MeineApp": "chat", "MeineIDE": "code"}'
```

---

## Hotkeys

### Dual-Hotkey-Modus (Empfohlen)

| Variable                    | Beschreibung                             | Beispiel            |
| --------------------------- | ---------------------------------------- | ------------------- |
| `PULSESCRIBE_TOGGLE_HOTKEY` | Drücken-zum-Starten, Drücken-zum-Stoppen | `f19`, `ctrl+alt+r` |
| `PULSESCRIBE_HOLD_HOTKEY`   | Halten-zum-Aufnehmen (Push-to-Talk)      | `fn`, `ctrl+win`    |

Beide Hotkeys können gleichzeitig aktiv sein.

### Legacy Single-Hotkey-Modus

| Variable                  | Beschreibung                                       |
| ------------------------- | -------------------------------------------------- |
| `PULSESCRIBE_HOTKEY`      | Einzelner Hotkey (überschrieben durch TOGGLE/HOLD) |
| `PULSESCRIBE_HOTKEY_MODE` | `toggle` oder `hold`                               |

### Unterstützte Hotkey-Formate

| Format          | Beispiele                                   |
| --------------- | ------------------------------------------- |
| Funktionstasten | `f1`, `f12`, `f19`                          |
| Einzeltasten    | `fn`, `capslock`, `space`, `tab`, `esc`     |
| Kombinationen   | `cmd+shift+r`, `ctrl+alt+space`, `ctrl+win` |

### Plattform-Defaults

| Plattform   | Toggle       | Hold               |
| ----------- | ------------ | ------------------ |
| **macOS**   | (keiner)     | `fn` (Globe-Taste) |
| **Windows** | `ctrl+alt+r` | `ctrl+win`         |

---

## UI & Verhalten

| Variable                        | Werte           | Default | Beschreibung                                         |
| ------------------------------- | --------------- | ------- | ---------------------------------------------------- |
| `PULSESCRIBE_OVERLAY`           | `true`, `false` | `true`  | Animiertes Overlay anzeigen                          |
| `PULSESCRIBE_DOCK_ICON`         | `true`, `false` | `true`  | Dock-Icon anzeigen (macOS)                           |
| `PULSESCRIBE_SHOW_RTF`          | `true`, `false` | `false` | Real-Time Factor nach Transkription anzeigen         |
| `PULSESCRIBE_CLIPBOARD_RESTORE` | `true`, `false` | `false` | Vorherige Zwischenablage nach Paste wiederherstellen |

### Windows-Aufnahme-Nachlauf

| Variable                                  | Werte                               | Default          | Beschreibung                                      |
| ----------------------------------------- | ----------------------------------- | ---------------- | ------------------------------------------------- |
| `PULSESCRIBE_WINDOWS_LATENCY_PRESET`      | `snappy`, `safe`, `compat`, `conservative` | `snappy` | Nutzt standardmäßig kurze Windows-Aufnahme-/Finalize-Puffer; Wortenden schützt der adaptive Stop-Nachlauf unabhängig vom Preset. `safe` für konservative Puffer, falls dein Mikrofon trotzdem letzte Wörter abschneidet. Ungültige Werte fallen auf `safe` zurück. |
| `PULSESCRIBE_WINDOWS_STOP_GRACE_SECONDS`  | `0`-`2.0` Sekunden                  | `0.20` (`snappy`, Default), `0.30` (`safe`) | Nimmt unter Windows nach Hotkey-Release kurz weiter auf, damit letzte Wörter nicht abgeschnitten werden. |
| `PULSESCRIBE_WINDOWS_ADAPTIVE_STOP_TAIL`  | `true`, `false`                     | `true` | Verkürzt den Stop-Grace auf ~50 ms, wenn das Audio beim Hotkey-Release bereits ~200 ms still war (fertig gesprochen) – der Text erscheint schneller. Release mitten im Wort behält den vollen Nachlauf. Wird zum Stop-Zeitpunkt ausgewertet und funktioniert daher mit Settings-Reload. |
| `PULSESCRIBE_WINDOWS_PASTE_SYNC_MS`        | `0`-`500` Millisekunden             | `50` | Obergrenze für den Clipboard-Sync-Check vor Ctrl+V unter Windows. PulseScribe fügt ein, sobald das Clipboard-Zurücklesen den neuen Inhalt bestätigt (typisch <5 ms); die Obergrenze greift nur, wenn die Bestätigung ausbleibt (z.B. Clipboard-Manager/RDP). `0` überspringt den Check komplett. |
| `PULSESCRIBE_WINDOWS_RESPONSIVENESS_BOOST` | `true`, `false`                     | `true` | Aktiviert beim Daemon-Start best-effort Prozess-Tweaks: 1-ms-Systemtimer-Auflösung (`timeBeginPeriod`) für präzisere interne Polls und `ABOVE_NORMAL`-Prozesspriorität für zuverlässige Hotkey-/Audio-Verarbeitung unter Last. Benötigt Neustart. |
| `PULSESCRIBE_DEEPGRAM_EMPTY_FINALIZE_GRACE_SECONDS` | `0`-z.B. `1.0` Sekunden    | `0.10` (`snappy`, Default), `0.25` (`safe`) | Zusatzfenster, wenn Deepgram Finalize ohne Transkript quittiert und das finale Transkript später eintreffen könnte. Endet vorzeitig, sobald ein spätes Final-Transkript ankommt. Gilt für Deepgram-Streaming auf allen Plattformen; benötigt Neustart. |
| `PULSESCRIBE_DEEPGRAM_WARM_WEBSOCKET`      | `true`, `false`                     | `true` | Verbindet unter Windows die nächste Deepgram-Streaming-Session vorab. Jeder Socket wird einmal genutzt und nach `CloseStream` ersetzt. |
| `PULSESCRIBE_DEEPGRAM_KEEPALIVE_INTERVAL_SECONDS` | `1`-`8` Sekunden             | `3` | KeepAlive-Intervall für einen ungenutzten vorgewärmten Deepgram-Socket. |
| `PULSESCRIBE_DEEPGRAM_FINALIZE_SEND_TIMEOUT` | `0.05`-`10` Sekunden | `1.0` | Harte Grenze für das Senden von `Finalize`. Bei Timeout wird der Ack-Wait übersprungen und die Verbindung ohne weiteren Control-Send geschlossen. Gilt für Deepgram-Streaming auf allen Plattformen. |
| `PULSESCRIBE_DEEPGRAM_CLOSE_STREAM_SEND_TIMEOUT` | `0.05`-`10` Sekunden | `0.5` | Harte Grenze für `CloseStream`; der Listener-Cleanup läuft auch nach einem Timeout. Gilt für Deepgram-Streaming auf allen Plattformen. |
| `PULSESCRIBE_DEEPGRAM_KEEPALIVE_SEND_TIMEOUT` | `0.05`-`10` Sekunden | `1.0` | Harte Grenze für Warm-Socket-KeepAlive; betroffene Sockets werden verworfen und ersetzt. Gilt überall, wo vorgewärmte Deepgram-Sockets aktiviert sind. |

Mit `0` lässt sich der zusätzliche Nachlauf deaktivieren. Änderungen an `PULSESCRIBE_WINDOWS_LATENCY_PRESET`, `PULSESCRIBE_WINDOWS_RESPONSIVENESS_BOOST`, `PULSESCRIBE_DEEPGRAM_EMPTY_FINALIZE_GRACE_SECONDS`, dem KeepAlive-Intervall oder einem Deepgram-Control-Send-Timeout benötigen einen Neustart; die übrigen Windows-Werte oben werden beim Settings-Reload gelesen.

### Windows-Latenzdiagnose

| Variable                                      | Werte           | Default | Beschreibung                              |
| --------------------------------------------- | --------------- | ------- | ----------------------------------------- |
| `PULSESCRIBE_WINDOWS_LATENCY_DIAGNOSTICS`     | `true`, `false` | `false` | Schreibt privacy-sichere Timing-Events für Windows-Aufnahmen ins Log. |
| `PULSESCRIBE_WINDOWS_LATENCY_DIAGNOSTICS_FILE` | `true`, `false` | `true`, wenn Diagnose aktiv ist | Schreibt zusätzlich strukturierte JSONL-Daten nach `~/.pulsescribe/logs/windows_latency.jsonl`. |

Die Diagnose enthält nur Event-Namen, Dauern, Modus und Erfolgsflags – kein Audio und keinen Transkripttext.

### macOS-Latenzdiagnose

| Variable                                      | Werte           | Default | Beschreibung                              |
| --------------------------------------------- | --------------- | ------- | ----------------------------------------- |
| `PULSESCRIBE_MACOS_LATENCY_DIAGNOSTICS`       | `true`, `false` | `false` | Schreibt privacy-sichere End-to-End-Timings für akzeptierte macOS-Aufnahmen. |
| `PULSESCRIBE_MACOS_LATENCY_DIAGNOSTICS_FILE`  | `true`, `false` | `true`, wenn Diagnose aktiv ist | Schreibt strukturierte JSONL-Daten nach `~/.pulsescribe/logs/macos_latency.jsonl`. |
| `PULSESCRIBE_MACOS_LATENCY_DIAGNOSTICS_PATH`  | Dateipfad       | Standard-JSONL-Pfad | Überschreibt das JSONL-Ziel. |

Der macOS-Trace enthält monotone relative Zeiten, Modus, Streaming-Flag, Ergebnis und numerische/Bool-Provider-Metadaten. Audio, Transkript- und Clipboard-Text, Prompts, Hotkeys, App-Namen, Pfade und Zugangsdaten werden ausgeschlossen. Die stabilen `durations_ms`-Felder lassen sich direkt zu P50/P95 aggregieren.

---

## Lokaler Modus

Siehe [LOKALE_BACKENDS.md](LOKALE_BACKENDS.md) für detaillierte Konfiguration des lokalen Modus.

### Kurzreferenz

| Variable                    | Werte                                           | Default | Beschreibung      |
| --------------------------- | ----------------------------------------------- | ------- | ----------------- |
| `PULSESCRIBE_LOCAL_BACKEND` | `whisper`, `faster`, `mlx`, `lightning`, `auto` | `auto`  | Lokales Backend   |
| `PULSESCRIBE_MLX_QUANT` | `8bit`, `4bit`, `none` | `8bit`  | Quantisierung der MLX-Gewichte |
| `PULSESCRIBE_LOCAL_MODEL`   | `tiny`...`large`, `turbo`, `large-v3-turbo-german`, `parakeet-ultra`, `parakeet-v3`, `canary-1b-v2`, `cohere-transcribe`, `qwen3-asr-0.6b` | `turbo` | Modell ([Lokale Modelle](LOKALE_BACKENDS.md#sherpa-onnx-und-spezialisierte-lokale-modelle)) |
| `PULSESCRIBE_DEVICE`        | `auto`, `mps`, `cpu`, `cuda`                    | `auto`  | Rechengerät       |
| `PULSESCRIBE_LOCAL_WARMUP`  | `true`, `false`, `auto`                         | `auto`  | Warmup beim Start |
| `PULSESCRIBE_LOCAL_IDLE_UNLOAD_MINUTES` | Minuten, z. B. `15`                 | nicht gesetzt | macOS: Modell nach dieser Leerlaufzeit freigeben; das nächste Diktat lädt es, während du sprichst |
| `PULSESCRIBE_LOCAL_PREVIEW` | `true`, `false`, `streaming` | `true` | macOS: Live-Text im Overlay, während du sprichst. `true`: von Whisper (MLX mit einem schnellen Modell wie turbo). `streaming`: von einem zweiten Modell, mit jedem lokalen Modell (0,7 GB Download, rund 1,9 GB Arbeitsspeicher) ([Details](LOKALE_BACKENDS.md#live-vorschau)) |

---

## Dateipfade

| Pfad                                  | Beschreibung                        |
| ------------------------------------- | ----------------------------------- |
| `~/.pulsescribe/`                     | User-Konfigurationsverzeichnis      |
| `~/.pulsescribe/.env`                 | User-Einstellungen (Priorität 1)    |
| `~/.pulsescribe/logs/pulsescribe.log` | Haupt-Logdatei (rotierend, max 1MB) |
| `~/.pulsescribe/startup.log`          | Emergency Startup-Log               |
| `~/.pulsescribe/vocabulary.json`      | Custom Vocabulary                   |
| `~/.pulsescribe/prompts.toml`         | Custom Prompts                      |

---

## Custom Vocabulary

Erkennung von Fachbegriffen verbessern in `~/.pulsescribe/vocabulary.json`:

```json
{
  "keywords": ["Anthropic", "Claude", "Kubernetes", "OAuth", "GraphQL"]
}
```

**Modell-Biasing:** Deepgram, OpenAI (`prompt`, außer `gpt-4o-transcribe-diarize`), Groq (`prompt`, begrenzt auf Whispers 224-Token-Fenster), Lokales Whisper, `qwen3-asr-0.6b`, Eigener Server (`openai_compatible`, als OpenAI-`prompt`)
**Deterministische lokale Nachkorrektur:** Wird automatisch auf Klartext-Transkripte aller lokalen und Cloud-Modelle angewendet (inkl. `parakeet-ultra`, `parakeet-v3`, `canary-1b-v2`, `cohere-transcribe`, Groq und OpenAI) – noch vor einer optionalen LLM-Nachbearbeitung.

---

## Custom Prompts

LLM-Prompts anpassen in `~/.pulsescribe/prompts.toml`:

```toml
[voice_commands]
instruction = """
Eigene Voice-Command-Anweisungen...
"""

[prompts.email]
prompt = """
Eigener Email-Kontext-Prompt...
"""

[prompts.chat]
prompt = """
Eigener Chat-Kontext-Prompt...
"""

[app_contexts]
"MeineApp" = "email"
MeineIDE = "code"
```

**Priorität:** CLI > ENV > Custom TOML > Hardcoded Defaults

---

## Beispielkonfigurationen

### Schnellstes Setup (Deepgram + Groq)

```bash
DEEPGRAM_API_KEY=dein_key
GROQ_API_KEY=dein_groq_key

PULSESCRIBE_MODE=deepgram
PULSESCRIBE_LANGUAGE=de
PULSESCRIBE_REFINE=true
PULSESCRIBE_REFINE_PROVIDER=groq
```

### Datenschutz-fokussiert (Nur Lokal)

```bash
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_BACKEND=mlx
PULSESCRIBE_LOCAL_MODEL=turbo
PULSESCRIBE_LANGUAGE=de
# Keine API-Keys nötig
```

### Höchste Qualität (OpenAI)

```bash
OPENAI_API_KEY=dein_key

PULSESCRIBE_MODE=openai
PULSESCRIBE_MODEL=gpt-4o-transcribe
PULSESCRIBE_REFINE=true
PULSESCRIBE_REFINE_PROVIDER=openai
```

### Eigener Whisper-Server im LAN

```bash
PULSESCRIBE_MODE=openai_compatible
OPENAI_COMPATIBLE_BASE_URL=http://mac-mini:7860/v1
PULSESCRIBE_LANGUAGE=de
# Optional: OPENAI_COMPATIBLE_MODEL=large-v3 für das langsamere, genauere Modell
```

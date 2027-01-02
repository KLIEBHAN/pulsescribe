# Konfigurations-Referenz

[🇺🇸 English Version](CONFIGURATION.md)

Vollständige Referenz aller Laufzeit-Konfigurationsoptionen von PulseScribe. Einstellungen lassen sich direkt in der Desktop-App (**Einstellungen → Allgemein**) oder über Umgebungsvariablen und `~/.pulsescribe/.env` pflegen.

## Schnellstart

- **Desktop-App:** Öffne **Einstellungen → Allgemein**. Beim Speichern schreibt die App nach `~/.pulsescribe/.env` und lädt den laufenden Daemon automatisch neu (Hot-Reload).
- **Manuell / CLI:** `~/.pulsescribe/.env` anlegen oder bearbeiten:

```bash
mkdir -p ~/.pulsescribe
nano ~/.pulsescribe/.env
```

### Prioritätsreihenfolge

- **CLI (`pulsescribe`):** CLI-Argumente > Prozessumgebung > `~/.pulsescribe/.env` > `./.env` > Defaults
- **Desktop-App & Daemon:**
  - Beim Start: Prozessumgebung > `~/.pulsescribe/.env` > Defaults
  - Beim Hot-Reload (Änderung an `~/.pulsescribe/.env`): `~/.pulsescribe/.env` > Prozessumgebung > Defaults (reine Prozessvariablen ohne Eintrag in `.env` bleiben erhalten)

`.env`-Dateien unterstützen `${VAR}`- und `${VAR:-default}`-Ersetzung – außer `PULSESCRIBE_INPUT_DEVICE`, das immer wörtlich übernommen wird.

---

## API-Keys

Mindestens ein API-Key ist für Cloud-Transkription nötig (für `PULSESCRIBE_MODE=local` werden keine API-Keys benötigt):

| Variable             | Provider                   | Key holen                                                                 |
| -------------------- | -------------------------- | ------------------------------------------------------------------------- |
| `DEEPGRAM_API_KEY`   | Deepgram (Standard)        | [console.deepgram.com](https://console.deepgram.com) – $200 Startguthaben |
| `OPENAI_API_KEY`     | OpenAI                     | [platform.openai.com](https://platform.openai.com/api-keys)               |
| `GROQ_API_KEY`       | Groq                       | [console.groq.com](https://console.groq.com) – kostenlose Stufe           |
| `OPENROUTER_API_KEY` | OpenRouter (für Refine)    | [openrouter.ai](https://openrouter.ai/keys)                               |
| `GEMINI_API_KEY`     | Google Gemini (für Refine) | [aistudio.google.com](https://aistudio.google.com/apikey)                 |

---

## Transkription

### Provider-Auswahl

| Variable                | Werte                                                      | Standard   | Beschreibung                                                                 |
| ----------------------- | ---------------------------------------------------------- | ---------- | ---------------------------------------------------------------------------- |
| `PULSESCRIBE_MODE`      | `deepgram`, `openai`, `groq`, `local`, `openai_compatible` | `deepgram` | Transkriptions-Provider (Daemon akzeptiert auch den Legacy-Alias `api` für `openai`) |
| `PULSESCRIBE_MODEL`     | Provider-spezifisch                                        | Auto       | Provider-Default überschreiben in `deepgram`, `openai` und `groq`. `local` nutzt `PULSESCRIBE_LOCAL_MODEL`, `openai_compatible` nutzt `OPENAI_COMPATIBLE_MODEL`; nur die CLI fällt dort auf diesen Wert zurück |
| `PULSESCRIBE_LANGUAGE`  | ISO-639-1-Code (`de`, `en`, …) oder `auto`                 | `auto`     | Sprachhinweis (explizite Angabe verbessert die Erkennung)                    |
| `PULSESCRIBE_STREAMING` | `true`, `false`                                            | `true`     | Live-WebSocket-Streaming für Deepgram                                        |

Bei `PULSESCRIBE_LANGUAGE=auto` oder ungesetzter Sprache aktivieren Deepgram-REST-Anfragen die [Spracherkennung](https://developers.deepgram.com/docs/language-detection) (`detect_language=true`). Deepgram-WebSocket-Streaming nutzt [mehrsprachige Erkennung](https://developers.deepgram.com/docs/multilingual-code-switching) (`language=multi`, Nova-2/Nova-3), weil Streaming `detect_language` nicht unterstützt. Ein expliziter Sprachcode wie `de` wird unverändert gesendet.

### Provider-spezifische Modelle

| Provider           | Standardmodell      | Gängige Modelle                                                                                        |
| ------------------ | ------------------- | ------------------------------------------------------------------------------------------------------ |
| **Deepgram**       | `nova-3`            | `nova-3`, `nova-2`                                                                                     |
| **OpenAI**         | `gpt-transcribe`    | `gpt-transcribe`, `whisper-1` (nötig für SRT/VTT; OpenAI schaltet es, `gpt-4o-transcribe` und `gpt-4o-mini-transcribe` am 26.02.2027 ab) |
| **Groq**           | `whisper-large-v3`  | `whisper-large-v3`, `whisper-large-v3-turbo`                                                       |
| **Lokal**          | `large-v3-turbo`    | `parakeet-ultra`, `parakeet-v3`, `large-v3-turbo`, `large-v3-turbo-q5_0`, `large-v3-turbo-german`, `canary-1b-v2`, `cohere-transcribe`, `qwen3-asr-0.6b`, `large-v3`, `medium`, `small`, `base`, `tiny` ([Lokale Backends](LOKALE_BACKENDS.md)) |
| **Eigener Server** | `whisper-1`         | Serverabhängig, z. B. `whisper-1`, `large-v3-turbo`, `parakeet-ultra`                                  |

### Eigener Server (OpenAI-kompatibel)

`PULSESCRIBE_MODE=openai_compatible` lädt jede Aufnahme an einen eigenen Server mit OpenAI-kompatibler Transkriptions-API (`POST /audio/transcriptions`), z. B. einen lokalen oder LAN-Whisper-/Parakeet-Server. Einrichtung unter **Einstellungen → Allgemein** (**OpenAI-kompatibler Endpunkt**) oder in `.env`:

| Variable                     | Beispiel                  | Beschreibung                                                                                                                                    |
| ---------------------------- | ------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- |
| `OPENAI_COMPATIBLE_BASE_URL` | `http://mac-mini:7860/v1` | Pflicht. Basis-URL der API einschließlich `/v1`. Mit `http://` gehen Audio und Key unverschlüsselt übers Netz – nur im vertrauenswürdigen LAN, sonst HTTPS |
| `OPENAI_COMPATIBLE_API_KEY`  | –                         | Optional. Nur wenn dein Server einen Key prüft; `OPENAI_API_KEY` wird nie dorthin gesendet                                                      |
| `OPENAI_COMPATIBLE_MODEL`    | `large-v3-turbo`          | Optional. Modellname, den der Server erwartet (Standard ohne Angabe: `whisper-1`)                                                               |

- Unter **Einstellungen → Allgemein** listet **Server-Modell** alle von `GET /models` gemeldeten Modelle (geladen beim Öffnen, nach URL-Änderung oder per **Aktualisieren**); ein eigener Name lässt sich jederzeit eintippen. In der CLI überschreibt `--model` die Variable `OPENAI_COMPATIBLE_MODEL`.
- Fordert `response_format=json` an, sendet Vokabular als OpenAI-`prompt` (kommagetrennt, bis zu 50 Begriffe / 2.000 Zeichen), wiederholt vorübergehende HTTP-503-Antworten mit begrenztem Backoff (`250 / 500 / 1000 / 2000 ms`, gedeckelt bei `2000 ms` über 7 Retries / `9,75 s` gesamt) und liest nur `text` (kein SRT/VTT).

---

## Deepgram-Streaming

Gilt für Deepgram-Live-WebSocket-Streaming auf **macOS und Windows**. Änderungen greifen beim Hot-Reload ohne Neustart.

| Variable                                            | Bereich            | Standard | Beschreibung                                                                                                           |
| --------------------------------------------------- | ------------------ | -------- | ---------------------------------------------------------------------------------------------------------------------- |
| `PULSESCRIBE_DEEPGRAM_WARM_WEBSOCKET`               | `true`, `false`    | `true`   | Verbindet den nächsten Deepgram-WebSocket vorab für minimalen Startverzug; jeder Socket wird einmal genutzt und ersetzt |
| `PULSESCRIBE_DEEPGRAM_TAIL_PADDING_SECONDS`         | `0`–`5` s          | `0,25`   | Angehängte Stille vor `Finalize`, um Wortenden zu schützen                                                             |
| `PULSESCRIBE_DEEPGRAM_EMPTY_FINALIZE_GRACE_SECONDS` | `0`–`5` s          | `0,25`   | Zusätzliche Wartezeit, wenn Deepgram `Finalize` noch ohne Transkript quittiert (endet sofort bei spätem Final)         |
| `PULSESCRIBE_DEEPGRAM_KEEPALIVE_INTERVAL_SECONDS`   | `1`–`8` s          | `3`      | KeepAlive-Intervall für einen ungenutzten vorgewärmten WebSocket                                                       |
| `PULSESCRIBE_DEEPGRAM_FINALIZE_SEND_TIMEOUT`        | `0,05`–`10` s      | `1,0`    | Harte Grenze für das Senden von `Finalize`                                                                             |
| `PULSESCRIBE_DEEPGRAM_CLOSE_STREAM_SEND_TIMEOUT`    | `0,05`–`10` s      | `0,5`    | Harte Grenze für das Senden von `CloseStream`                                                                          |
| `PULSESCRIBE_DEEPGRAM_CLOSE_TIMEOUT`                | `0`–`10` s         | `0,5`    | Harte Grenze für den WebSocket-Close-Handshake                                                                         |
| `PULSESCRIBE_DEEPGRAM_KEEPALIVE_SEND_TIMEOUT`       | `0,05`–`10` s      | `1,0`    | Harte Grenze für Warm-Socket-KeepAlive (Sockets mit Timeout werden verworfen und ersetzt)                              |

---

## LLM-Nachbearbeitung (Refine)

Entfernt Füllwörter, korrigiert Grammatik und Zeichensetzung und formatiert Absätze (30 s Timeout pro Anfrage; fällt bei Fehlern auf das Original-Transkript zurück):

| Variable                      | Werte                                    | Standard         | Beschreibung                                                                      |
| ----------------------------- | ---------------------------------------- | ---------------- | --------------------------------------------------------------------------------- |
| `PULSESCRIBE_REFINE`          | `true`, `false`                          | `false`          | LLM-Nachbearbeitung aktivieren                                                    |
| `PULSESCRIBE_REFINE_PROVIDER` | `groq`, `openai`, `openrouter`, `gemini`, `openai_compatible` | `groq`           | LLM-Provider                                                                      |
| `PULSESCRIBE_REFINE_MODEL`    | Provider-spezifisch                      | Provider-Default | Standardmodell des Refine-Providers überschreiben                                 |
| `PULSESCRIBE_REFINE_BASE_URL` | URL inklusive `/v1` | ungesetzt | Server für `openai_compatible`: beliebige OpenAI-kompatible Chat-API, z. B. `http://localhost:8317/v1`. Dieser Provider benötigt `PULSESCRIBE_REFINE_MODEL` |
| `PULSESCRIBE_REFINE_API_KEY` | – | ungesetzt | Optionaler Key für diesen Server. Getrennt von `OPENAI_COMPATIBLE_API_KEY`, der zum Transkriptions-Server gehört |
| `PULSESCRIBE_REFINE_REASONING_EFFORT` | z. B. `low`, `medium`, `high`, `xhigh`, `max` | ungesetzt (Standard des Modells) | Reasoning Effort für `openai_compatible`, wird als `reasoning_effort` gesendet. Höhere Stufen dauern länger. Kennt das Modell die Stufe nicht, schlägt die Anfrage fehl |
| `PULSESCRIBE_AUDIO_REFINE` | `true`, `false` | `false` | Im Modus `audio_clipboard`: Aufnahme direkt an das Refine-Modell senden, siehe [unten](#aufnahmen-ohne-transkription-nachbearbeiten) |
| `PULSESCRIBE_VOICE_COMMANDS`  | `true`, `false`                          | `true`           | Desktop/Daemon: Anweisungen für gesprochene Satzzeichen- und Absatzbefehle voranstellen |

### Aufnahmen ohne Transkription nachbearbeiten

Mit `PULSESCRIBE_RECORDING_MODE=audio_clipboard` (oder dem sekundären Hotkey dafür) und `PULSESCRIBE_AUDIO_REFINE=true` erhält das Modell die Aufnahme zusammen mit dem Prompt der aktiven App. Sein Text wird wie ein Transkript eingefügt und im Verlauf gespeichert. Ein Transkriptions-Provider kommt nur als Ausweichlösung zum Einsatz.

```bash
PULSESCRIBE_RECORDING_MODE=audio_clipboard
PULSESCRIBE_AUDIO_REFINE=true
PULSESCRIBE_REFINE_PROVIDER=openai_compatible
PULSESCRIBE_REFINE_BASE_URL=http://localhost:8317/v1
PULSESCRIBE_REFINE_MODEL=gpt-6.3-astra
```

- Erfordert `openai_compatible` und ein Modell, das Audio annimmt. Die Aufnahme wird als Ogg Opus im `input_audio`-Teil von `/chat/completions` gesendet.
- Das Timeout beträgt 30 s plus die halbe Aufnahmedauer, höchstens 5 Minuten.
- Ist der Server nicht innerhalb von 3 s erreichbar oder schlägt die Anfrage fehl, transkribiert der Provider aus `PULSESCRIBE_MODE` die Aufnahme. Sein Text wird ohne Nachbearbeitung eingefügt. Bei einem Cloud-Provider wird die Aufnahme dann dorthin gesendet. Overlay und Menüleiste nennen den Grund.
- Ist auch dieser Provider nicht eingerichtet (z. B. fehlender Schlüssel oder nicht heruntergeladenes lokales Modell), landet die WAV-Datei in der Zwischenablage, wird aber nicht automatisch eingefügt.
- Mit `PULSESCRIBE_AUDIO_REFINE=false` kopiert der Audio-Modus nur die Datei und kontaktiert keinen Server.

### Refine-Modelle nach Provider

| Provider       | Standardmodell           | Weitere gängige Modelle                                |
| -------------- | ------------------------ | ------------------------------------------------------ |
| **Groq**       | `openai/gpt-oss-120b`    | `openai/gpt-oss-20b`                                   |
| **OpenAI**     | `gpt-6-luna`             | `gpt-6.1-terra` (nutzt die OpenAI Responses API; OpenAI schaltet `gpt-4o` und `gpt-4o-mini` am 14.01.2027 ab) |
| **OpenRouter** | `openai/gpt-oss-120b`    | `openai/gpt-6-luna`, `anthropic/claude-haiku-5.5`         |
| **Gemini**     | `gemini-3-flash-preview` | `gemini-3.1-pro-preview`                               |
| **OpenAI-kompatibel** | keins, muss gesetzt werden | Beliebiges Chat-Modell deines Servers, z. B. `gpt-6.3-astra` |

### Gemini Thinking-Optimierung

Wird automatisch anhand der Gemini-Modell-ID gesetzt:

| Modellfamilie                  | Flash                      | Pro / Andere          |
| ------------------------------ | -------------------------- | --------------------- |
| **Gemini 3** (`gemini-3*`)     | `thinkingLevel: MINIMAL`   | `thinkingLevel: LOW`  |
| **Gemini 2.5** (`gemini-2.5*`) | `thinkingBudget: 0`        | `thinkingBudget: 128` |

### Kontext-Awareness

| Variable                   | Werte                              | Beschreibung                                           |
| -------------------------- | ---------------------------------- | ------------------------------------------------------ |
| `PULSESCRIBE_CONTEXT`      | `default`, `email`, `chat`, `code` | Schreibkontext erzwingen (überschreibt App-Erkennung)  |
| `PULSESCRIBE_APP_CONTEXTS` | JSON-Objekt                        | Eigene App-Kontext-Zuordnungen (Groß-/Kleinschreibung egal) |

**Auto-Erkennung:** Ordnet die aktive App den eingebauten Defaults zu (z. B. Mail/Outlook/Spark/Thunderbird → `email`; Slack/Discord/Telegram/WhatsApp/Messages/Signal → `chat`; VS Code/Cursor/Zed/PyCharm/IntelliJ IDEA/Xcode/Terminal/iTerm2/Ghostty → `code`).

**Priorität:** CLI `--context` > `PULSESCRIBE_CONTEXT` > Aktive App (`PULSESCRIBE_APP_CONTEXTS` > `prompts.toml` > eingebaute Defaults) > `default`

```bash
PULSESCRIBE_APP_CONTEXTS='{"MeineApp": "chat", "MeineIDE": "code"}'
```

### OpenRouter-Routing-Optionen

| Variable                     | Werte           | Standard | Beschreibung                                                                           |
| ---------------------------- | --------------- | -------- | -------------------------------------------------------------------------------------- |
| `OPENROUTER_PROVIDER_ORDER`  | Kommagetrennt   | ungesetzt | Bevorzugte Upstream-Provider, z. B. `Together,DeepInfra`                               |
| `OPENROUTER_ALLOW_FALLBACKS` | `true`, `false` | `true`   | Fallback-Provider erlauben, wenn `OPENROUTER_PROVIDER_ORDER` gesetzt ist               |

---

## Hotkeys

### Dual-Hotkey-Modus (Empfohlen)

| Variable                              | Beschreibung                                                                        | Beispiel               |
| ------------------------------------- | ----------------------------------------------------------------------------------- | ---------------------- |
| `PULSESCRIBE_TOGGLE_HOTKEY`           | Drücken-zum-Starten, Drücken-zum-Stoppen (Haupt-Aufnahmemodus)                      | `f19`, `ctrl+alt+r`    |
| `PULSESCRIBE_HOLD_HOTKEY`             | Halten-zum-Aufnehmen / Push-to-Talk (Haupt-Aufnahmemodus)                           | `fn`, `ctrl+win`       |
| `PULSESCRIBE_SECONDARY_TOGGLE_HOTKEY` | Optionales Umschalt-Kürzel für den jeweils anderen Aufnahmemodus (Standard: aus)    | `f18`, `ctrl+alt+a`    |
| `PULSESCRIBE_SECONDARY_HOLD_HOTKEY`   | Optionales Halten-Kürzel für den jeweils anderen Aufnahmemodus (Standard: aus)      | `alt+space`, `alt+win` |

Alle gesetzten Hotkeys können gleichzeitig aktiv sein, solange sie sich nicht überschneiden. Sekundäre Hotkeys lösen bei `PULSESCRIBE_RECORDING_MODE=transcribe` den Modus `audio_clipboard` aus und bei `PULSESCRIBE_RECORDING_MODE=audio_clipboard` die normale Transkription (`transcribe`).

### Legacy Single-Hotkey-Modus

Wird nur ausgewertet, wenn weder `PULSESCRIBE_TOGGLE_HOTKEY` noch `PULSESCRIBE_HOLD_HOTKEY` gesetzt ist:

| Variable                  | Beschreibung                        |
| ------------------------- | ----------------------------------- |
| `PULSESCRIBE_HOTKEY`      | Einzelner Hotkey                    |
| `PULSESCRIBE_HOTKEY_MODE` | `toggle` (Standard) oder `hold`     |

### Unterstützte Formate & Plattform-Defaults

- **Formate:** Funktionstasten (`f1`, `f12`, `f19`), Einzeltasten (`fn`, `capslock`, `space`, `tab`, `esc`), Kombinationen (`cmd+shift+r`, `ctrl+alt+space`, `ctrl+win`).
- **Aufzeichnen:** **Aufzeichnen** unter **Einstellungen → Allgemein → Tastenkürzel** und im Einrichtungsassistenten trägt die gedrückten Tasten ein. Esc bricht ab.
- **Tastennamen auf macOS:** Buchstaben und Zeichen stehen für die Position auf einer US-Tastatur. Auf einer deutschen Tastatur heißt die Taste Z deshalb `y` und Ö heißt `;`. Beim Aufzeichnen wird der passende Name eingetragen.
- **Defaults** (wenn kein Hotkey gesetzt ist):
  - **macOS:** Toggle: *(keiner)* · Hold: `fn` (Globe-Taste)
  - **Windows / Linux:** Toggle: `ctrl+alt+r` · Hold: `ctrl+win`
- **Einzeltasten (Windows):** Ein Kürzel aus nur einer Taste wie `²`, `f5` oder `capslock` steuert nur PulseScribe, solange es läuft. Die Taste tippt nichts mehr und erreicht keine anderen Programme, die Feststelltaste schaltet nicht um. Kombinationen und Zusatztasten kommen weiterhin in anderen Programmen an.
- **Tasten-Programme (Windows):** Tasten, die andere Programme wie AutoHotkey oder Stream Deck simulieren, lösen Hotkeys wie echte Tasten aus.

---

## Audio, UI & Verhalten

| Variable                           | Werte              | Standard          | Beschreibung                                                                                          |
| ---------------------------------- | ------------------ | ----------------- | ----------------------------------------------------------------------------------------------------- |
| `PULSESCRIBE_RECORDING_MODE`       | `transcribe`, `audio_clipboard` | `transcribe` | `transcribe` transkribiert Sprache (Standard); `audio_clipboard` überspringt die Transkription und kopiert die aufgenommene WAV-Datei als echte Datei in die Zwischenablage, mit automatischer Löschung rund 5 Minuten nach Wechsel der Zwischenablage; fällt das Mikrofon aus oder ist das 2-Stunden-Limit erreicht, wird das bis dahin Aufgenommene kopiert |
| `PULSESCRIBE_AUDIO_AUTO_PASTE`     | `true`, `false`    | `false`           | Optional im `audio_clipboard`-Modus: sendet nach dem Kopieren automatisch `⌘V` / `Ctrl+V` (Datei bleibt bis zum nächsten Clipboard-Wechsel erhalten) |
| `PULSESCRIBE_INPUT_DEVICE`         | Mikrofonname       | Systemstandard    | Bevorzugtes Mikrofon (wird wörtlich gelesen, ohne `${VAR}`-Ersetzung)                                 |
| `PULSESCRIBE_OVERLAY`              | `true`, `false`    | `true`            | Schwebendes Status-, Wellenform- und Live-Vorschau-Overlay anzeigen                                   |
| `PULSESCRIBE_SOUND`                | `true`, `false`    | `true`            | Akustisches Feedback beim Starten/Stoppen abspielen                                                   |
| `PULSESCRIBE_AUTO_PASTE`           | `true`, `false`    | `true`            | Transkript automatisch einfügen (`⌘V` / `Ctrl+V`); bei `false` nur in die Zwischenablage kopieren     |
| `PULSESCRIBE_SHOW_RTF`             | `true`, `false`    | `false`           | Benötigte Transkriptionsdauer in Sekunden in der Abschlussmeldung anzeigen (z. B. `Transcript pasted · 1.2 s`) |
| `PULSESCRIBE_TRANSCRIBING_TIMEOUT` | `5`–`300` Sekunden | `45`              | Watchdog-Timeout für hängende Transkriptions-/Refine-Zustände; ohne Streaming kommt die Aufnahmelänge hinzu |
| `PULSESCRIBE_DEBUG`                | `true`, `false`    | `false`           | CLI (`pulsescribe`): ausführliches Debug-Logging aktivieren                                           |
| `PULSESCRIBE_CONFIG_DIR`           | Verzeichnispfad    | `~/.pulsescribe`  | Nur Desktop-App: Basisverzeichnis überschreiben (der Headless-Daemon `pulsescribe-daemon` nutzt `--config-dir`) |

> Beim automatischen Einfügen von Transkripten (`PULSESCRIBE_AUTO_PASTE`) stellt die Desktop-App den vorherigen Inhalt der Zwischenablage selbstständig wieder her (beim Headless-Daemon `pulsescribe-daemon` deaktiviert `--no-clipboard-restore` dies). Fällt das Mikrofon während eines Diktats aus, wird das bis dahin Gesprochene transkribiert und nur kopiert: Es wird nicht eingefügt, und der vorherige Inhalt der Zwischenablage wird nicht wiederhergestellt. Bei `PULSESCRIBE_AUDIO_AUTO_PASTE` bleibt die WAV-Datei in der Zwischenablage, damit Ziel-Apps sie lesen können; sie wird rund 5 Minuten nach dem nächsten Clipboard-Wechsel (oder beim Beenden von PulseScribe) automatisch gelöscht, damit Uploads bereits eingefügter Dateien fertig werden.

---

## Lokaler Modus

Siehe [LOKALE_BACKENDS.md](LOKALE_BACKENDS.md) für Engines, Modellgrößen, Live-Vorschau-Details und Quellcode-Builds.

### Kurzreferenz

| Variable                     | Werte                                                                                                                                                                     | Standard         | Beschreibung                                                                                                                  |
| ---------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------- | ----------------------------------------------------------------------------------------------------------------------------- |
| `PULSESCRIBE_LOCAL_MODEL`    | `large-v3-turbo` (`turbo`), `large-v3-turbo-q5_0`, `large-v3-turbo-german`, `large-v3`, `medium`, `small`, `base`, `tiny`, `parakeet-ultra`, `parakeet-v3`, `canary-1b-v2`, `cohere-transcribe`, `qwen3-asr-0.6b` oder lokaler GGML-`.bin`-Pfad | `large-v3-turbo` | Lokales Modell (nur die CLI fällt sonst auf `PULSESCRIBE_MODEL` zurück; [Lokale Modelle](LOKALE_BACKENDS.md#sherpa-onnx-und-spezialisierte-lokale-modelle)) |
| `PULSESCRIBE_LOCAL_PREVIEW`  | `true` (`on`), `streaming` (`nemotron`), `false` (`off`)                                                                                                                  | `true`           | Live-Text im Overlay auf macOS & Windows: `true` nutzt das aktive Modell (Parakeet/Whisper, kein Zusatz-RAM); `streaming` nutzt `nemotron-streaming` (682 MB manueller Download unter Lokale Modelle, ca. 1,9 GB RAM geladen) ([Details](LOKALE_BACKENDS.md#live-vorschau)) |
| `PULSESCRIBE_SHERPA_LIB_DIR` | Verzeichnispfad                                                                                                                                                           | ungesetzt        | Optionales Verzeichnis für die `sherpa-onnx`-`2.0.x`-C-API-Bibliothek bei Quellcode-Builds                                    |

Vorhandene Hugging-Face-Hub-Snapshots (`~/.cache/huggingface/hub/`, inkl. `HF_HUB_CACHE`, `HUGGINGFACE_HUB_CACHE`, `HF_HOME`, `XDG_CACHE_HOME`) werden nur lesend mitgenutzt, ohne Modellgewichte zu duplizieren.

---

## Dateipfade

| Pfad                                  | Beschreibung                                                          |
| ------------------------------------- | --------------------------------------------------------------------- |
| `~/.pulsescribe/`                     | Benutzer-Konfigurationsverzeichnis                                    |
| `~/.pulsescribe/.env`                 | Benutzereinstellungen und API-Keys                                    |
| `~/.pulsescribe/preferences.json`     | UI-Einstellungen und Onboarding-Status                                |
| `~/.pulsescribe/history.jsonl`        | Lokaler Diktatverlauf                                                 |
| `~/.pulsescribe/vocabulary.json`      | Eigenes Vokabular                                                     |
| `~/.pulsescribe/prompts.toml`         | Eigene LLM-Prompts und App-Kontext-Zuordnungen                        |
| `~/.pulsescribe/kept-recordings/`     | Nicht kopierbare Aufnahmen und nicht transkribierte CLI-Aufnahmen; nach 7 Tagen beim nächsten Start oder `--record` gelöscht |
| `~/.pulsescribe/models/`              | Verwaltete lokale ASR-Modellgewichte                                  |
| `~/.pulsescribe/libs/`                | Optionale `sherpa-onnx`-`2.0.x`-Bibliotheken (Quellcode-Builds)       |
| `~/.pulsescribe/logs/pulsescribe.log` | Rotierende Haupt-Logdatei (max. 5 MiB → `pulsescribe.log.1`)          |

**Defekte Dateien:** Enthält `prompts.toml` oder `vocabulary.json` einen Syntaxfehler oder einen ungültigen Eintrag, läuft das Diktieren mit den eingebauten Prompts bzw. ohne die nicht lesbaren Begriffe weiter, und die Einstellungen zeigen, was nicht stimmt. Bevor PulseScribe eine solche Datei speichert oder zurücksetzt, kopiert es sie im selben Ordner nach `prompts.backup-JJJJMMTT-HHMMSS.toml` bzw. `vocabulary.backup-JJJJMMTT-HHMMSS.json`. Schlägt die Kopie fehl oder ist die Datei gar nicht lesbar, bleibt sie unverändert und es erscheint ein Fehler. Die Sicherungen kannst nur du lesen (`0600` unter Unix), und PulseScribe löscht sie nie. Eine defekte `preferences.json` wird ebenso gesichert, aber ohne Hinweis.

---

## Custom Vocabulary

Erkennung von Fachbegriffen verbessern in `~/.pulsescribe/vocabulary.json` (oder unter **Einstellungen → Vokabular**):

```json
{
  "keywords": ["Anthropic", "Claude", "Kubernetes", "OAuth", "GraphQL"]
}
```

- **Modell-Biasing:** Deepgram (`keyterm` bei `nova-3*` / sonst `keywords`, bis zu 100 Begriffe), OpenAI (`prompt`, außer `gpt-4o-transcribe-diarize`, bis zu 50 Begriffe / 2.000 Zeichen bzw. 224 UTF-8-Bytes bei `whisper-1`), Groq (`prompt`, bis zu 50 Begriffe / 224 UTF-8-Bytes), Lokales Whisper (`initial_prompt`, bis zu 50 Begriffe), `qwen3-asr-0.6b` (Hotwords, bis zu 20 Begriffe / 200 Zeichen), Eigener Server (`openai_compatible`, `prompt`, bis zu 50 Begriffe / 2.000 Zeichen).
- **Deterministische Nachkorrektur:** Wird automatisch auf Klartext-Transkripte aller lokalen und Cloud-Modelle angewendet (inkl. `parakeet-ultra`, `parakeet-v3`, `canary-1b-v2`, `cohere-transcribe`, Groq und OpenAI) – noch vor einer optionalen LLM-Nachbearbeitung.

---

## Custom Prompts

LLM-Prompts und App-Zuordnungen anpassen in `~/.pulsescribe/prompts.toml` (oder unter **Einstellungen → Prompts**):

```toml
[voice_commands]
instruction = """
Eigene Voice-Command-Anweisungen...
"""

[prompts.email]
prompt = """
Eigener E-Mail-Kontext-Prompt...
"""

[prompts.chat]
prompt = """
Eigener Chat-Kontext-Prompt...
"""

[app_contexts]
"MeineApp" = "email"
MeineIDE = "code"
```

Fehlende oder ungültige TOML-Einträge fallen automatisch auf die eingebauten Defaults zurück (siehe [defekte Dateien](#dateipfade)). App-Zuordnungen kennen die Kontexte `default`, `email`, `chat` und `code`; andere Kontexte lehnen die Einstellungen beim Speichern ab.

---

## Beispielkonfigurationen

### Schnellstes Cloud-Setup (Deepgram + Groq Refine)

```bash
DEEPGRAM_API_KEY=dein_key
GROQ_API_KEY=dein_groq_key

PULSESCRIBE_MODE=deepgram
PULSESCRIBE_LANGUAGE=de
PULSESCRIBE_REFINE=true
PULSESCRIBE_REFINE_PROVIDER=groq
```

### Datenschutz-fokussiert (Vollständig Lokal)

```bash
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=parakeet-ultra   # oder large-v3-turbo / large-v3-turbo-german
PULSESCRIBE_LANGUAGE=de
PULSESCRIBE_LOCAL_PREVIEW=true
# Keine API-Keys nötig
```

### Höchste Qualität (OpenAI)

```bash
OPENAI_API_KEY=dein_key

PULSESCRIBE_MODE=openai
PULSESCRIBE_MODEL=gpt-transcribe
PULSESCRIBE_REFINE=true
PULSESCRIBE_REFINE_PROVIDER=openai
```

### Eigener Whisper-/Parakeet-Server im LAN

```bash
PULSESCRIBE_MODE=openai_compatible
OPENAI_COMPATIBLE_BASE_URL=http://mac-mini:7860/v1
PULSESCRIBE_LANGUAGE=de
# Optional: OPENAI_COMPATIBLE_MODEL=parakeet-ultra
```

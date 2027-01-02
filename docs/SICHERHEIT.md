# Sicherheit & Datenschutz

[🇺🇸 English Version](SECURITY.md)

Dieses Dokument beschreibt, wie PulseScribe mit Audio, Transkripten, Zugangsdaten, Berechtigungen, Updates und Diagnosedaten umgeht.

## Datenverarbeitung

### Audiodaten

| Aspekt | Verhalten |
|--------|-----------|
| **Dauerhafte Speicherung** | Audio wird von PulseScribe **niemals dauerhaft gespeichert** |
| **Nicht kopierbare Aufnahmen** | Scheitert im Modus `audio_clipboard` das Kopieren einer Aufnahme in die Zwischenablage, verschieben Desktop-App und Daemon die WAV-Datei nach `~/.pulsescribe/kept-recordings/` (Unix-Rechte: Ordner `0700`, Datei `0600`) und löschen sie beim ersten Start nach Ablauf von 7 Tagen. Den Dateipfad nennt das Log. Die CLI bewahrt dort ebenso eine `--record`-Aufnahme auf, deren Transkription scheitert, und löscht abgelaufene vor dem nächsten `--record`. Scheitert das Verschieben in App oder Daemon, bleibt die Datei nach denselben Regeln im Ordner `kept` innerhalb des temporären Audio-Ordners von PulseScribe |
| **Arbeitsspeicher vs. Temp-Dateien** | Deepgram-Streaming und lokale ASR halten erfasstes Audio im Arbeitsspeicher; Cloud-REST-Uploads (`openai`, `groq`, `deepgram` REST, `openai_compatible`) sowie CLI-`--record`/Transcodierung schreiben kurzlebige temporäre WAV-Dateien (Diktate in Desktop/Daemon für `openai`, `groq` und PulseScribe Pro: Ogg Opus, bei einem Kodierfehler WAV) mit eingeschränkten Unix-Rechten (`0600`-Datei in Desktop/Daemon; `0700`-Temp-Verzeichnis in der CLI) und löschen sie unmittelbar nach der Verarbeitung |
| **Übertragung** | Direkt an den konfigurierten Anbieter (`deepgram`, `openai`, `groq` oder `openai_compatible`) |
| **Offline-Modus** | Mit `PULSESCRIBE_MODE=local`, `PULSESCRIBE_REFINE=false` und `PULSESCRIBE_AUDIO_REFINE=false` bleiben sowohl Audio als auch Transkripte ausschließlich auf deinem Gerät |
| **Aufbewahrung** | Prüfe die API-Datenschutz- und Aufbewahrungsrichtlinie deines gewählten Cloud-Anbieters |

### Transkripte

| Aspekt | Verhalten |
|--------|-----------|
| **Lokaler Verlauf (Desktop & Daemon)** | Wird lokal in `~/.pulsescribe/history.jsonl` gespeichert (Unix-Rechte `0600`; Zeitstempel, Text, Modus, Sprache, optionaler App-Kontext und `refined`-Flag; Rotation bei 10 MiB). Einzelne Einträge oder den gesamten Verlauf kannst du unter **Einstellungen → Verlauf** einsehen und löschen |
| **CLI (`pulsescribe`)** | Gibt Text auf `stdout` aus (und kopiert optional per `--copy` in die Zwischenablage); schreibt **nicht** in `history.jsonl` |
| **Zwischenablage** | In der Desktop-App fügt `PULSESCRIBE_AUTO_PASTE=true` per `⌘V`/`Ctrl+V` ein und stellt danach **zuvor lesbaren Klartext** aus der Zwischenablage wieder her; war die Zwischenablage leer oder enthielt nur Nicht-Text-Daten (z. B. ein Bild), verbleibt das Transkript in der Zwischenablage. Mit `PULSESCRIBE_AUTO_PASTE=false` wird nur kopiert (der Headless-Daemon `pulsescribe-daemon` kennt `--no-clipboard-restore`) |
| **Logs** | Normale Logs protokollieren Metadaten (Zeichenzahl, Dauer, Status) statt vollständiger Transkripte; Provider-Fehler maskieren Zugangsdaten und Antwort-Bodys |

### Log-Dateien

Logs werden unter `~/.pulsescribe/logs/` abgelegt:

```text
~/.pulsescribe/logs/
├── pulsescribe.log     # Aktives Log (Unix-Rechte 0600, Verzeichnis logs/ 0700)
└── pulsescribe.log.1   # Einzelnes Backup nach Rotation ab 5 MiB
```

- **Log-Inhalte:** Zeitstempel, Statusübergänge, Timing-Metadaten und bereinigte Fehlerzusammenfassungen.
- **Nicht protokolliert:** Rohe Audiodaten und API-Keys (`RedactedEnv` und Provider-Fehlerzusammenfassungen entfernen Zugangsdaten).

## API-Key-Speicherung

API-Keys werden im **Klartext** in `~/.pulsescribe/.env` gespeichert (die CLI `pulsescribe` lädt bei Bedarf mit niedrigerer Priorität zusätzlich `./.env` aus dem aktuellen Arbeitsverzeichnis):

```bash
# ~/.pulsescribe/.env (nur Keys der genutzten Anbieter)
DEEPGRAM_API_KEY=...
OPENAI_API_KEY=...
GROQ_API_KEY=...
OPENROUTER_API_KEY=...
GEMINI_API_KEY=...
OPENAI_COMPATIBLE_API_KEY=...   # optional; OPENAI_API_KEY wird nie an eigene Server gesendet
PULSESCRIBE_REFINE_API_KEY=...  # optional; Server für `openai_compatible`-Refine
```

### Unix-Dateiberechtigungen & Empfehlungen

Von PulseScribe angelegte bzw. aktualisierte Verzeichnisse (`~/.pulsescribe/` samt `logs/` und `kept-recordings/`) erhalten Benutzer-exklusive Rechte (`0700` unter Unix), und alle verwalteten Nutzerdateien (`.env`, `preferences.json`, `prompts.toml`, `history.jsonl`, `vocabulary.json`, `logs/pulsescribe.log` und `diagnostics-*.json`) werden atomar bzw. mit restriktiven Rechten (`0600` unter Unix) angelegt (bestehende Verzeichnisse und Dateien mit offeneren Rechten werden beim nächsten Schreibvorgang verengt).

1. **Manuell angelegte `.env`-Dateien absichern:** Wenn du `~/.pulsescribe/.env` selbst anlegst, setze Benutzer-exklusive Rechte:
   ```bash
   chmod 600 ~/.pulsescribe/.env
   ```
2. **Niemals committen:** `.env` aus der Versionskontrolle heraushalten (in diesem Repository bereits in `.gitignore`).
3. **Minimale Rechte & Rotation:** API-Keys möglichst eng begrenzen und regelmäßig rotieren.

> **Hinweis:** Eine OS-Keychain-Integration ist noch nicht implementiert.

## Erforderliche Berechtigungen

### macOS

| Berechtigung | Grund | Aktivierung |
|--------------|-------|-------------|
| **Mikrofon** | Audioaufnahme (`NSMicrophoneUsageDescription`) | Systemeinstellungen → Datenschutz & Sicherheit → Mikrofon → PulseScribe aktivieren |
| **Bedienungshilfen** | Tastatur-Simulation für Auto-Paste (`⌘V`) | Systemeinstellungen → Datenschutz & Sicherheit → Bedienungshilfen → PulseScribe hinzufügen |
| **Eingabeüberwachung** | `CGEventTap` für Hold-to-Record-Hotkeys und Modifier-Einzeltasten (`fn`, `capslock`) | Systemeinstellungen → Datenschutz & Sicherheit → Eingabeüberwachung → PulseScribe aktivieren |

**Hinweise:**
- Reguläre **Toggle-Tastenkürzel** (z. B. `f19` oder `cmd+shift+r`) nutzen Carbon `RegisterEventHotKey` und benötigen weder Bedienungshilfen noch Eingabeüberwachung.
- **Hold-Hotkeys** und Modifier-Tasten (`fn`, `capslock`) nutzen Quartz `CGEventTap`.
- Offizielle macOS-Releases sind mit einem gepinnten Zertifikat signiert, sodass Berechtigungen über Updates hinweg erhalten bleiben; lokale Ad-hoc-Builds erfordern nach jedem Rebuild eine erneute Freigabe in den Bedienungshilfen.

### Windows

| Berechtigung | Grund | Aktivierung |
|--------------|-------|-------------|
| **Mikrofon** | Audioaufnahme | Über den Windows-Datenschutzdialog bei erster Nutzung |

**Hinweise:**
- Globale Hotkeys benötigen keine Administratorrechte; aufgrund von Windows UIPI greifen nicht-erhöhte Hooks jedoch nicht in als Administrator gestarteten Fenstern.

## Anwendungs- & Update-Sicherheit

- **Verifizierte In-App-Updates:** Installierte Desktop-Builds laden GitHub-Release-Metadaten und Pakete ausschließlich über HTTPS-Redirects, begrenzen die Dateigröße strikt und prüfen jeden Download gegen seine SHA-256-Prüfsumme (macOS-DMGs durchlaufen zusätzlich `codesign --verify --deep --strict`; Windows-NSIS-`.exe`-Installer sind unsigniert und werden über SHA-256 geprüft). Details: [UPDATES.md](UPDATES.md).
- **WebView-Härtung:** Die Tauri-v2-Einstellungsoberfläche startet bedarfsgesteuert (0 WebViews im geschlossenen Zustand) mit strikter lokaler CSP (`default-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self'`).

## Netzwerksicherheit

Siehe [NETZWERK.md](NETZWERK.md) für erforderliche Endpunkte, Firewall-Regeln, Proxy-Verhalten und den vollständigen Offline-Betrieb.

## Provider-Sicherheit

| Provider | Rolle | Datenverarbeitung | Datenschutzrichtlinie |
|----------|-------|-------------------|-----------------------|
| **Deepgram** | Transkription | Audio wird an `api.deepgram.com` gestreamt/hochgeladen | [deepgram.com/privacy](https://deepgram.com/privacy) |
| **OpenAI** | Transkription / Refine | OpenAI-API-Datennutzungsrichtlinie prüfen | [openai.com/policies/privacy-policy](https://openai.com/policies/privacy-policy) |
| **Groq** | Transkription / Refine | Groq-API-Aufbewahrungseinstellungen prüfen | [groq.com/privacy-policy](https://groq.com/privacy-policy) |
| **OpenRouter** | Refine | Leitet das Transkript an gewählte Upstream-LLM-Anbieter weiter | [openrouter.ai/privacy](https://openrouter.ai/privacy) |
| **Google Gemini** | Refine | Gemini-API-Nutzungsbedingungen prüfen | [ai.google.dev/gemini-api/terms](https://ai.google.dev/gemini-api/terms) |
| **Eigener Server** (`openai_compatible`) | Transkription / Refine | Audio oder Transkript geht nur an die von dir gesetzte URL (ein Gateway kann es an seinen Anbieter weiterleiten); außerhalb eines vertrauenswürdigen LANs HTTPS nutzen. Mit `PULSESCRIBE_AUDIO_REFINE=true` gehen Aufnahmen aus dem Audio-Modus an `PULSESCRIBE_REFINE_BASE_URL` und bei Fehlern an den Provider aus `PULSESCRIBE_MODE` | Selbst gehostet |
| **Lokal** (`PULSESCRIBE_MODE=local`, `PULSESCRIBE_REFINE=false`, `PULSESCRIBE_AUDIO_REFINE=false`) | Transkription | Gesamte Verarbeitung bleibt auf dem Gerät | Keine externe Übertragung |

## Diagnose-Export

**Einstellungen → Diagnose → Diagnose exportieren** schreibt ein eingeschränkt lesbares (`0600` unter Unix) JSON-Bündel nach `~/.pulsescribe/diagnostics-YYYYMMDD-HHMMSS.json` mit:

- App-Version, Betriebssystem, Architektur, einkompilierten lokalen ASR-Engines und Berechtigungsstatus
- Bereinigtem Einstellungs-Snapshot
- Liste der Audio-Eingabegeräte und Installationsstatus lokaler Modelle
- Den letzten **120 Zeilen** aus `~/.pulsescribe/logs/pulsescribe.log`

**Automatische Bereinigung:**
- API-Keys werden niemals im Klartext exportiert – enthalten sind nur ein kurzer maskierter Hinweis (`mask_secret`, z. B. `abc…wxyz` oder `••••`) und Konfigurations-Booleans.
- Bei `OPENAI_COMPATIBLE_BASE_URL` und `PULSESCRIBE_REFINE_BASE_URL` werden eingebettete Zugangsdaten, Query-Parameter und Fragmente entfernt.
- Log-Zeilen mit `api_key=`, `bearer `, `authorization:`, `token=`, `sk-` oder `gsk_` werden durch `[REDACTED_LOG_LINE]` ersetzt.

> **Vor dem Teilen prüfen:** Lokale Verzeichnispfade (z. B. Pfade installierter Modelle) und Mikrofonnamen bleiben im JSON enthalten – prüfe die Datei vor einer öffentlichen Weitergabe.

## Sicherheits-Best-Practices

1. **Vollständigen Offline-Modus für sensible Inhalte nutzen:**
   ```bash
   # In ~/.pulsescribe/.env
   PULSESCRIBE_MODE=local
   PULSESCRIBE_REFINE=false
   PULSESCRIBE_AUDIO_REFINE=false
   ```
2. **Auto-Paste in sensiblen Abläufen deaktivieren:** **Transkript automatisch einfügen** unter **Einstellungen → Allgemein** ausschalten (oder `PULSESCRIBE_AUTO_PASTE=false`), sodass Text nur in die Zwischenablage kopiert wird.
3. **Lokalen Transkriptverlauf pflegen:** Sensible Einträge löschen oder `~/.pulsescribe/history.jsonl` unter **Einstellungen → Verlauf → Alle löschen** leeren.
4. **HTTPS für eigene Server nutzen:** Reines `http://` für `OPENAI_COMPATIBLE_BASE_URL` und `PULSESCRIBE_REFINE_BASE_URL` nur in einem vertrauenswürdigen privaten LAN verwenden.
5. **Diagnose-Dateien & Logs vor dem Teilen prüfen** und PulseScribe aktuell halten.

## Sicherheitsprobleme melden

Für Sicherheitslücken bitte **kein** öffentliches GitHub-Issue öffnen.

Nutze stattdessen GitHubs private Vulnerability-Reporting-Funktion oder kontaktiere den Maintainer direkt.

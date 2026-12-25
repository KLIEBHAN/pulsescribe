# Netzwerk-Anforderungen

[🇺🇸 English Version](NETWORK.md)

Dieses Dokument beschreibt die Netzwerk-Endpunkte, das Proxy-Verhalten, den Offline-Modus, Timeouts und die Bandbreitennutzung von PulseScribe.

## Erforderliche Endpunkte

Gib jeweils nur die Endpunkte für die tatsächlich genutzten Anbieter und Funktionen frei.

### Transkriptions-Provider

| Provider | Endpunkt | Port | Protokoll |
|----------|----------|------|-----------|
| **Deepgram** *(Standard)* | `api.deepgram.com` | 443 | HTTPS / WSS |
| **OpenAI** | `api.openai.com` | 443 | HTTPS |
| **Groq** | `api.groq.com` | 443 | HTTPS |
| **Eigener Server** (`openai_compatible`) | Host aus `OPENAI_COMPATIBLE_BASE_URL` | wie konfiguriert | HTTPS empfohlen; reines HTTP (Audio & Key unverschlüsselt) nur im vertrauenswürdigen LAN |

### LLM-Refine-Provider (Optional)

| Provider | Endpunkt | Port | Protokoll |
|----------|----------|------|-----------|
| **Groq** *(Standard)* | `api.groq.com` | 443 | HTTPS |
| **OpenAI** | `api.openai.com` | 443 | HTTPS |
| **OpenRouter** | `openrouter.ai` | 443 | HTTPS |
| **Google Gemini** | `generativelanguage.googleapis.com` | 443 | HTTPS |
| **Eigener Server** (`openai_compatible`) | Host aus `PULSESCRIBE_REFINE_BASE_URL` | wie konfiguriert | HTTPS empfohlen; reines HTTP (Text/Audio & Key unverschlüsselt) nur im vertrauenswürdigen LAN |

### Lokale Modell-Downloads (Einmaliges Setup)

| Engine / Modell | Endpunkt | Port | Zweck |
|-----------------|----------|------|-------|
| **FluidAudio CoreML / `whisper-rs` / `sherpa-onnx`** | `huggingface.co`, `*.hf.co` | 443 (HTTPS) | Download kuratierter Modellgewichte (Hugging Face Hub & CDN-Redirects) |
| **`parakeet-ultra` (Windows / Builds ohne CoreML)** | `github.com`, `*.githubusercontent.com` | 443 (HTTPS) | Gepinnte GitHub-Release-Gewichte (`model-parakeet-ultra-pr4179`) |

### App-Update-Prüfungen (Installierte Desktop-Builds)

| Funktion | Endpunkt | Port | Zweck |
|----------|----------|------|-------|
| **Automatische & manuelle Update-Prüfung** | `api.github.com` | 443 (HTTPS) | Prüft `/repos/KLIEBHAN/pulsescribe/releases/latest` (15 s nach Start, danach stündlich; deaktiviert bei `cargo run`) |
| **Geprüfter Installer- & Prüfsummen-Download** | `github.com`, `*.githubusercontent.com` | 443 (HTTPS) | Lädt den passenden signierten macOS-DMG- oder unsignierten Windows-EXE-Installer und `SHA256SUMS.txt` |

## Firewall-Konfiguration

### Cloud-Transkription & Nachbearbeitung (nur genutzte Anbieter freigeben)

Ausgehend TCP 443 (HTTPS; plus WSS für Deepgram-Streaming):

```text
api.deepgram.com
api.openai.com
api.groq.com
openrouter.ai
generativelanguage.googleapis.com
```

### Lokale Modell-Downloads & App-Updates

```text
huggingface.co
*.hf.co
api.github.com
github.com
*.githubusercontent.com
```

> **Hinweis:** Nach dem Herunterladen eines lokalen Modells benötigt Offline-Diktat (`PULSESCRIBE_MODE=local`, `PULSESCRIBE_REFINE=false`, `PULSESCRIBE_AUDIO_REFINE=false`) keine Internetverbindung. Update-Prüfungen im Hintergrund bleiben offline still und blockieren kein Diktat.

## Proxy-Konfiguration

HTTP/HTTPS-Anfragen (`reqwest` mit `system-proxy` – Cloud-REST-Transkription, LLM-Nachbearbeitung, lokale Modell-Downloads und GitHub-Update-Prüfungen) nutzen sowohl System-Proxy-Einstellungen des Betriebssystems als auch die üblichen Umgebungsvariablen:

```bash
export HTTP_PROXY=http://proxy.example.com:8080
export HTTPS_PROXY=http://proxy.example.com:8080
export NO_PROXY=localhost,127.0.0.1
```

### Deepgram-WebSocket-Streaming hinter einem Proxy

Deepgram-Live-Streaming (`tokio-tungstenite`) verbindet sich direkt per TCP/TLS mit `wss://api.deepgram.com/v1/listen` und tunnelt **nicht** über `HTTP_PROXY`/`HTTPS_PROXY`. Blockiert dein Netzwerk direkte ausgehende Verbindungen auf Port 443 und verlangt einen HTTP-Proxy, deaktiviere **Live-WebSocket-Streaming** unter **Einstellungen → Allgemein**, trage `PULSESCRIBE_STREAMING=false` in `~/.pulsescribe/.env` ein oder exportiere die Variable vor dem Start aus der Shell:

```bash
# In ~/.pulsescribe/.env (oder: export PULSESCRIBE_STREAMING=false)
PULSESCRIBE_STREAMING=false
```

## Offline-Modus

### Vollständiger Offline-Betrieb

Mit einem **Full**-Installer (oder Quellcode-Build mit `--features all-local`) und `PULSESCRIBE_MODE=local` funktioniert das Diktat nach dem Laden eines Modells vollständig offline (Nachbearbeitung explizit deaktivieren, damit keine Transkripte an eine Cloud-LLM gesendet werden):

```bash
# In ~/.pulsescribe/.env (erfordert einmalig Internet zum Laden des Modells)
PULSESCRIBE_MODE=local
PULSESCRIBE_LOCAL_MODEL=parakeet-ultra   # oder large-v3-turbo
PULSESCRIBE_REFINE=false
PULSESCRIBE_AUDIO_REFINE=false
```

### Modell-Cache-Speicherorte

| Engine | Verwalteter Cache | Nur-lesende Mitnutzung |
|--------|-------------------|------------------------|
| **FluidAudio CoreML** (`parakeet-ultra`, `parakeet-v3` auf macOS arm64) | `~/.pulsescribe/models/<id>/` | `~/.cache/huggingface/hub/` |
| **`whisper-rs`** (GGML-Modelle) | `~/.pulsescribe/models/<id>/` | `~/.cache/huggingface/hub/` |
| **`sherpa-onnx`** (Parakeet CPU, Canary, Cohere, Qwen3-ASR, Nemotron) | `~/.pulsescribe/models/<id>/` | `~/.cache/huggingface/hub/` *(nur Modelle von Hugging Face)* |

Die Hugging-Face-Cache-Erkennung berücksichtigt zusätzlich `HF_HUB_CACHE`, `HUGGINGFACE_HUB_CACHE`, `HF_HOME` und `XDG_CACHE_HOME`.

### Offline-Einschränkungen

- **LLM-Refine:** Erfordert ein erreichbares Refine-Backend (Cloud-Anbieter oder einen lokalen/LAN-`openai_compatible`-Server über `PULSESCRIBE_REFINE_BASE_URL`).
- **Modell-Downloads:** Erstes Laden erfordert Internet (oder vorbefüllten Cache bzw. lokale Whisper-GGML-`.bin`-Datei).
- **Custom Vocabulary:** Funktioniert vollständig offline (`~/.pulsescribe/vocabulary.json`).

## Verbindungsverhalten & Timeouts

### Verhalten bei Netzwerkfehlern

| Szenario | Verhalten |
|----------|-----------|
| **Vorgewärmter Deepgram-Socket läuft ab oder KeepAlive schlägt fehl** | Wird automatisch verworfen und vor dem nächsten Diktat ersetzt |
| **Deepgram-WebSocket bricht während der Aufnahme ab** | Aufnahme stoppt sauber und meldet einen Verbindungsfehler (kein Reconnect während der Aufnahme und kein automatischer REST-Fallback; bei Proxy/instabiler Leitung `PULSESCRIBE_STREAMING=false` setzen) |
| **Deepgram `Finalize` liefert keinen finalen Text** | Fällt nach Möglichkeit auf das letzte Zwischenergebnis (Interim) zurück |
| **Eigener Server (`openai_compatible`) antwortet mit HTTP 503** | Automatischer Retry mit begrenztem Backoff (`250 / 500 / 1000 / 2000 ms`, gedeckelt bei `2000 ms` über 7 Retries / `9,75 s` gesamt) |
| **LLM-Refine-Timeout oder Netzwerkfehler** | Protokolliert eine Warnung und liefert das unveränderte Original-Transkript |
| **Update-Prüfung im Hintergrund schlägt offline fehl** | Bleibt im Tray-Menü still; unterbricht niemals ein Diktat |

### Timeouts

| Vorgang | Timeout |
|---------|---------|
| **Deepgram WebSocket-Verbindung** | 10 s |
| **Deepgram `Finalize`-Ack / Leer-Grace** | 5 s / 0,25 s *(konfigurierbar über `PULSESCRIBE_DEEPGRAM_EMPTY_FINALIZE_GRACE_SECONDS`)* |
| **Deepgram Control-Sends & Close-Handshake** | 1,0 s (`Finalize` / `KeepAlive`), 0,5 s (`CloseStream` / Close) *(konfigurierbar)* |
| **Cloud-REST-Transkription** (Deepgram REST, OpenAI, Groq, `openai_compatible`) | 15 s Connect, 120 s Gesamt-Request |
| **Modellabfrage eigener Server** (`GET /models`) | 2 s |
| **LLM-Refine** (Groq, OpenAI, OpenRouter, Gemini, `openai_compatible`) | 30 s (`openai_compatible`: 3 s Connect) |
| **Audio-Refine** (`PULSESCRIBE_AUDIO_REFINE`, `openai_compatible`) | 3 s Connect, `30 s + 0,5 × Aufnahmedauer` (gedeckelt bei 300 s) |
| **Lokaler Modell-Download** | 20 s Connect, 60 s Lese-Inaktivität je Chunk (kein Gesamt-Zeitlimit) |
| **App-Update-Prüfung & -Download** | 15 s Metadaten-Request & Connect, 30 s Lese-Inaktivität |

## Bandbreitennutzung

### Deepgram-Streaming (16 kHz Mono, 16-Bit PCM ≈ 32 KB/s)

| Audio-Dauer | Upload | Download |
|-------------|--------|----------|
| 10 Sekunden | ~320 KB | ~5 KB |
| 1 Minute | ~1,9 MB | ~10 KB |
| 5 Minuten | ~9,6 MB | ~20 KB |

### Kuratierte lokale Modell-Download-Größen

| Modell | Größe |
|--------|-------|
| `tiny` | 75 MB |
| `base` | 142 MB |
| `small` | 466 MB |
| `large-v3-turbo-q5_0` / `large-v3-turbo-german` | 574 MB |
| `parakeet-ultra` / `parakeet-v3` | 632–633 MB *(macOS CoreML)* / 670–672 MB *(CPU `sherpa-onnx`)* |
| `nemotron-streaming` *(optionale Live-Vorschau)* | 682 MB |
| `large-v3-turbo` *(Standard)* | 874 MB |
| `qwen3-asr-0.6b` | 987 MB |
| `canary-1b-v2` | 1,02 GB |
| `large-v3` | 1,08 GB |
| `medium` | 1,53 GB |
| `cohere-transcribe` | 2,89 GB |

Siehe [Lokale Backends](LOKALE_BACKENDS.md) für Engine-Details und Aliase.

## Fehlerbehebung

### Verbindungsprobleme

| Problem | Lösung |
|---------|--------|
| `Connection refused` | Firewall-Regeln prüfen und Erreichbarkeit des Ziel-Endpunkts testen |
| `SSL certificate error` | System-CA-Zertifikate aktualisieren und Systemzeit prüfen |
| WebSocket hinter Proxy blockiert | `PULSESCRIBE_STREAMING=false` setzen, um Deepgram per REST über `HTTPS_PROXY` zu nutzen |
| `DNS resolution failed` | Netzwerk-/DNS-Konfiguration prüfen |

### Konnektivität testen

```bash
curl -I https://api.deepgram.com
curl -I https://api.openai.com
curl -I https://api.groq.com
curl -I https://generativelanguage.googleapis.com
curl -I --proxy http://proxy:8080 https://api.deepgram.com
```

### Diagnose-Logs

Netzwerkfehler werden in `~/.pulsescribe/logs/pulsescribe.log` protokolliert:

```bash
grep -i "connection\|timeout\|error" ~/.pulsescribe/logs/pulsescribe.log | tail -20
```

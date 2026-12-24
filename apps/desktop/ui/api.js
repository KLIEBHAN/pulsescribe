// Thin Tauri v2 IPC client with a deterministic in-memory browser preview fallback
// so the UI works identically inside Tauri WebView and in headless/browser verification.

export const FALLBACK_APP_VERSION = "2.16.2";

const hasTauri = () => Boolean(window.__TAURI__?.core?.invoke);

const previewListeners = new Map();

function emitPreview(event, payload) {
  const handlers = previewListeners.get(event);
  if (!handlers) return;
  for (const fn of handlers) fn({ payload });
}

function localIsoStamp(offsetMs = 0) {
  const d = new Date(Date.now() + offsetMs);
  const pad = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

function previewUpdate(changes) {
  return {
    current_version: FALLBACK_APP_VERSION,
    status: "idle",
    latest_version: null,
    release_url: null,
    release_notes: null,
    asset_name: null,
    percent: 0,
    automatic: false,
    can_install_in_app: true,
    manual: false,
    checked_at_ms: null,
    hint: null,
    error: null,
    error_context: null,
    ...changes,
  };
}

function createPreviewStore() {
  let autostartEnabled = false;
  let uiLanguagePref = "system";
  try {
    const saved = window.localStorage?.getItem("pulsescribe_ui_language");
    if (saved === "system" || saved === "en" || saved === "de") uiLanguagePref = saved;
  } catch { /* ignore */ }
  let uiLanguageResolved = uiLanguagePref === "de" ? "de" : "en";
  const settings = {
    recording_mode: "transcribe",
    mode: "deepgram",
    model: "nova-3",
    local_model: "large-v3-turbo",
    language: "de",
    refine: true,
    refine_provider: "openrouter",
    refine_model: "openai/gpt-4.1-nano",
    refine_base_url: "",
    refine_reasoning_effort: "",
    audio_refine: false,
    context: "",
    voice_commands: true,
    streaming: true,
    local_preview: "true",
    deepgram_warm_websocket: true,
    overlay_enabled: true,
    sound_enabled: true,
    auto_paste: true,
    audio_auto_paste: false,
    show_rtf: true,
    input_device: "",
    toggle_hotkey: "f19",
    hold_hotkey: "fn",
    secondary_toggle_hotkey: "",
    secondary_hold_hotkey: "",
    transcribing_timeout_secs: 45,
    openai_compatible_base_url: "",
    openai_compatible_model: "",
    openrouter_provider_order: "",
    openrouter_allow_fallbacks: true,
    api_keys_configured: {
      DEEPGRAM_API_KEY: true,
      OPENAI_API_KEY: false,
      GROQ_API_KEY: true,
      OPENROUTER_API_KEY: true,
      GEMINI_API_KEY: false,
      OPENAI_COMPATIBLE_API_KEY: false,
      PULSESCRIBE_REFINE_API_KEY: false,
    },
    api_keys_masked: {
      DEEPGRAM_API_KEY: "dg_…7f2a",
      GROQ_API_KEY: "gsk…91c0",
      OPENROUTER_API_KEY: "sk-…4b1e",
    },
  };

  let themePref = { theme: "system", accent: "blue" };
  let daemonState = "idle";
  let onboardingStep = "done";
  let onboardingChoice = "fast";
  let lastTestTranscript = null;

  const models = [
    {
      id: "large-v3-turbo",
      display_name: "Whisper Large v3 Turbo (Q5)",
      engine: "whisper",
      approx_size_mb: 574,
      installed: true,
      source: "pulse_scribe_cache",
      installed_bytes: 574 * 1024 * 1024,
      path: "~/.pulsescribe/models/large-v3-turbo",
    },
    {
      id: "large-v3-turbo-german",
      display_name: "Whisper Large v3 Turbo German (Q5_0, primeline)",
      engine: "whisper",
      approx_size_mb: 574,
      installed: false,
      source: null,
      installed_bytes: null,
      path: null,
    },
    {
      id: "small",
      display_name: "Whisper Small",
      engine: "whisper",
      approx_size_mb: 488,
      installed: false,
      source: null,
      installed_bytes: null,
      path: null,
    },
    {
      id: "parakeet-ultra",
      display_name: "Parakeet Ultra 0.6B (int8, 25 EU-Sprachen, CPU)",
      engine: "sherpa_offline_transducer",
      approx_size_mb: 672,
      installed: true,
      source: "pulse_scribe_cache",
      installed_bytes: 672 * 1024 * 1024,
      path: "~/.pulsescribe/models/parakeet-ultra",
    },
    {
      id: "parakeet-v3",
      display_name: "NVIDIA Parakeet TDT v3 (25 EU Languages)",
      engine: "sherpa_offline_transducer",
      approx_size_mb: 670,
      installed: true,
      source: "hugging_face_hub_cache",
      installed_bytes: 670 * 1024 * 1024,
      path: "~/.cache/huggingface/hub/models--csukuangfj--sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8",
    },
    {
      id: "canary-1b-v2",
      display_name: "NVIDIA Canary 1B v2",
      engine: "sherpa_offline_canary",
      approx_size_mb: 1020,
      installed: false,
      source: null,
      installed_bytes: null,
      path: null,
    },
    {
      id: "cohere-transcribe",
      display_name: "Cohere Transcribe 2B (int8, 14 Sprachen, CPU)",
      engine: "sherpa_offline_cohere",
      approx_size_mb: 2888,
      installed: false,
      source: null,
      installed_bytes: null,
      path: null,
    },
    {
      id: "qwen3-asr-0.6b",
      display_name: "Qwen3-ASR 0.6B (int8, 30 Sprachen + Vokabular, CPU)",
      engine: "sherpa_offline_qwen3_asr",
      approx_size_mb: 987,
      installed: false,
      source: null,
      installed_bytes: null,
      path: null,
    },
    {
      id: "nemotron-streaming",
      display_name: "Nemotron Streaming Preview",
      engine: "sherpa_online_transducer",
      approx_size_mb: 682,
      installed: false,
      source: null,
      installed_bytes: null,
      path: null,
    },
  ];
  let loadedModelId = "large-v3-turbo";
  const activeDownloads = new Set();

  let history = [
    {
      timestamp: localIsoStamp(0),
      text: "Kurzer Test der nativen Rust-Desktop-Oberfläche mit Live-Overlay und Tauri.",
      mode: "deepgram",
      language: "de",
      app: "Cursor",
      refined: true,
    },
    {
      timestamp: localIsoStamp(-1800_000),
      text: "Bitte morgen um 10 Uhr das Architektur-Review für Phase 6 einplanen.",
      mode: "local",
      language: "de",
      app: "Mail",
      refined: true,
    },
    {
      timestamp: localIsoStamp(-86_400_000),
      text: "Check Whisper Metal inference latency on Apple Silicon.",
      mode: "local",
      language: "en",
      app: "Ghostty",
      refined: false,
    },
  ];

  let vocabulary = ["PulseScribe", "Deepgram", "whisper-rs", "sherpa-onnx", "Tauri"];

  const defaultPrompts = {
    default: "Korrigiere dieses Transkript:\n- Entferne Füllwörter\n- Korrigiere Grammatik und Rechtschreibung\n\nGib NUR den korrigierten Text zurück.",
    email: "Formeller, professioneller E-Mail-Ton. Gib NUR den korrigierten Text zurück.",
    chat: "Lockerer, prägnanter Chat-Ton. Gib NUR den korrigierten Text zurück.",
    code: "Technische Fachbegriffe und Bezeichner exakt beibehalten.",
    voice_commands: "Interpretiere gesprochene Befehle wie neuer Absatz, Punkt, Komma.",
    app_mappings: "# App → Context Mappings (one per line: AppName = context)\nCursor = code\nMail = email\nSlack = chat",
  };
  let prompts = { ...defaultPrompts };

  const promptContexts = [
    { key: "default", label: "Default", description: "Fallback instructions when no specific app context matches." },
    { key: "email", label: "Email", description: "Tune tone, structure, and sign-offs for email apps." },
    { key: "chat", label: "Chat", description: "Keep chat and messenger replies natural and concise." },
    { key: "code", label: "Code", description: "Preserve identifiers, CLI flags, and technical terms." },
    { key: "voice_commands", label: "Voice Commands", description: "Spoken editing instructions such as punctuation or new line." },
    { key: "app_mappings", label: "App Mappings", description: "Map app names to contexts (AppName = email|chat|code)." },
  ];

  const permissions = {
    microphone: "authorized",
    accessibility: true,
    input_monitoring: true,
  };

  function buildModelsPayload() {
    return {
      models: models.map((m) => ({ ...m })),
      active_downloads: [...activeDownloads],
      loaded_model_id: loadedModelId,
      capabilities: { whisper_compiled: true, sherpa_compiled: true, coreml_compiled: true },
      default_model_id: "large-v3-turbo",
    };
  }

  function buildPromptsPayload() {
    const hasCustom = Object.keys(defaultPrompts).some((k) => prompts[k] !== defaultPrompts[k]);
    return {
      contexts: promptContexts,
      drafts: { ...prompts },
      defaults: { ...defaultPrompts },
      has_custom_overrides: hasCustom,
    };
  }

  return async function mockInvoke(cmd, args = {}) {
    switch (cmd) {
      case "get_app_state":
        return {
          version: FALLBACK_APP_VERSION,
          platform: "macos",
          paste_shortcut: "⌘V",
          config_dir: "~/.pulsescribe",
          daemon_state: daemonState,
          status_label: daemonState === "recording" ? "Recording — speak now" : "Ready to dictate",
          status_hint: "Use your hotkey to start dictation.",
          status_detail: null,
          status_error: null,
          last_transcript: history[0]?.text ?? null,
          last_test_transcript: lastTestTranscript,
          last_test_error: null,
          onboarding_complete: onboardingStep === "done",
          onboarding_step: onboardingStep,
          onboarding_choice: onboardingChoice,
          show_welcome_on_startup: false,
          initial_route: "general",
          local_capabilities: { whisper_compiled: true, sherpa_compiled: true, coreml_compiled: true },
          toggle_hotkey: settings.toggle_hotkey,
          hold_hotkey: settings.hold_hotkey,
          secondary_toggle_hotkey: settings.secondary_toggle_hotkey || null,
          secondary_hold_hotkey: settings.secondary_hold_hotkey || null,
          recording_mode: settings.recording_mode,
          mode: settings.mode,
          ui_language: uiLanguagePref,
          resolved_ui_language: uiLanguageResolved,
        };
      case "get_settings":
        return structuredClone(settings);
      case "save_settings": {
        const patch = args.patch || {};
        for (const [k, v] of Object.entries(patch)) {
          if (k === "api_keys") {
            for (const [ak, av] of Object.entries(v || {})) {
              const trimmed = (av || "").trim();
              settings.api_keys_configured[ak] = Boolean(trimmed);
              if (trimmed) {
                settings.api_keys_masked[ak] = trimmed.length > 8
                  ? `${trimmed.slice(0, 3)}…${trimmed.slice(-4)}`
                  : "••••";
              } else {
                delete settings.api_keys_masked[ak];
              }
            }
          } else if (v !== undefined) {
            settings[k] = v;
          }
        }
        return structuredClone(settings);
      }
      case "list_openai_compatible_models": {
        const rawUrl = String(args?.baseUrl ?? args?.base_url ?? "").trim();
        if (!rawUrl) return [];
        let parsed;
        try {
          parsed = new URL(rawUrl);
        } catch {
          throw new Error("Invalid endpoint URL");
        }
        if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
          throw new Error("Endpoint URL must start with http:// or https://");
        }
        if (parsed.hostname === "unreachable.test") {
          throw new Error("Connection refused");
        }
        if (parsed.hostname === "empty.test") {
          return [];
        }
        return args?.forRefinement
          ? ["gpt-6.3-astra", "gpt-6.2-sol", "gemini-4-neon"]
          : ["whisper-1", "large-v3-turbo", "parakeet-tdt-0.6b-v3"];
      }
      case "validate_hotkey": {
        const norm = (args.value || "").trim().toLowerCase();
        if (!norm) return { normalized: "", level: "error", message: "The hotkey is empty." };
        const current = ((args.kind === "hold" ? args.holdCurrent : args.toggleCurrent) || "").trim().toLowerCase();
        const peers = Array.isArray(args.otherHotkeys)
          ? args.otherHotkeys.map((s) => (s || "").trim().toLowerCase()).filter(Boolean)
          : !args.replaceOther
          ? [((args.kind === "hold" ? args.toggleCurrent : args.holdCurrent) || "").trim().toLowerCase()].filter(Boolean)
          : [];
        const conflictingPeer = peers.find((p) => p === norm);
        if (conflictingPeer) {
          return { normalized: norm, level: "error", message: `Conflicts with another hotkey (${conflictingPeer}).` };
        }
        if (current && norm === current) return { normalized: norm, level: "ok", message: null };
        if (norm.includes("bogus")) return { normalized: norm, level: "error", message: "Unknown key: bogus" };
        if (norm === "cmd+space") return { normalized: norm, level: "error", message: "Shortcut is already reserved by macOS." };
        return { normalized: norm, level: "ok", message: null };
      }
      case "set_unsaved_changes":
        window.__unsaved = args.unsaved;
        return null;
      case "close_main_window":
        window.__closed = true;
        return null;
      case "check_permissions":
        return { ...permissions };
      case "request_permission":
        if (args.kind === "microphone") permissions.microphone = "authorized";
        return null;
      case "open_privacy_settings":
        return null;
      case "list_audio_devices":
        return [
          { id: "default", name: "MacBook Pro Microphone", default_sample_rate: 48000, default_channels: 1, is_default: true },
          { id: "usb", name: "Shure MV7 USB", default_sample_rate: 48000, default_channels: 1, is_default: false },
        ];
      case "get_history":
        return history.slice(0, args.limit || 100);
      case "clear_history":
        history = [];
        return null;
      case "delete_history_entry": {
        const idx = history.findIndex((h) => h.timestamp === args.timestamp && h.text === args.text);
        if (idx >= 0) {
          history.splice(idx, 1);
          return true;
        }
        return false;
      }
      case "copy_text_to_clipboard":
        if (navigator.clipboard?.writeText) {
          try { await navigator.clipboard.writeText(args.text || ""); } catch { /* preview fallback */ }
        }
        return null;
      case "get_vocabulary":
        return { keywords: [...vocabulary], issues: [], local_limit: 50, deepgram_limit: 100 };
      case "save_vocabulary": {
        const parts = (args.rawText || "").split(/[\n,]+/).map((s) => s.trim()).filter(Boolean);
        vocabulary = [...new Set(parts)];
        return { keywords: [...vocabulary], issues: [], local_limit: 50, deepgram_limit: 100 };
      }
      case "get_prompts":
        return buildPromptsPayload();
      case "save_prompts":
        prompts = { ...prompts, ...(args.drafts || {}) };
        return buildPromptsPayload();
      case "reset_prompts":
        prompts = { ...defaultPrompts };
        return buildPromptsPayload();
      case "list_local_models":
        return buildModelsPayload();
      case "download_local_model": {
        const target = models.find((m) => m.id === args.modelId);
        if (!target) throw new Error(`Unknown model '${args.modelId}'`);
        activeDownloads.add(target.id);
        const total = target.approx_size_mb * 1024 * 1024;
        for (const pct of [0.25, 0.65, 1.0]) {
          if (!activeDownloads.has(target.id)) {
            emitPreview("pulsescribe://model-download-finished", {
              model_id: target.id,
              ok: false,
              error: "local ASR operation cancelled",
            });
            throw new Error("local ASR operation cancelled");
          }
          emitPreview("pulsescribe://model-download-progress", {
            model_id: target.id,
            file: `${target.id}.bin`,
            file_index: 1,
            total_files: 1,
            bytes_downloaded: Math.round(total * pct),
            total_bytes: total,
          });
          await new Promise((r) => setTimeout(r, 90));
        }
        activeDownloads.delete(target.id);
        target.installed = true;
        target.source = "pulse_scribe_cache";
        target.installed_bytes = total;
        target.path = `~/.pulsescribe/models/${target.id}`;
        emitPreview("pulsescribe://model-download-finished", {
          model_id: target.id,
          ok: true,
          error: null,
        });
        return buildModelsPayload();
      }
      case "cancel_model_download":
        return activeDownloads.delete(args.modelId);
      case "delete_local_model": {
        const target = models.find((m) => m.id === args.modelId);
        if (target) {
          target.installed = false;
          target.source = null;
          target.installed_bytes = null;
          target.path = null;
          if (loadedModelId === target.id) loadedModelId = null;
        }
        return buildModelsPayload();
      }
      case "unload_local_model":
        loadedModelId = null;
        return null;
      case "toggle_dictation":
        daemonState = daemonState === "recording" ? "idle" : "recording";
        emitPreview("pulsescribe://daemon-event", {
          type: "state_changed",
          state: daemonState,
          detail: daemonState === "recording" ? "Preview recording" : null,
          error: null,
          generation: Date.now(),
        });
        return null;
      case "start_test_dictation":
        lastTestTranscript = "Hallo PulseScribe — Testdiktat erfolgreich empfangen.";
        emitPreview("pulsescribe://daemon-event", {
          type: "test_transcript",
          run_id: 1,
          text: lastTestTranscript,
          error: null,
        });
        return null;
      case "cancel_dictation":
        daemonState = "idle";
        return null;
      case "set_test_hotkey_mode":
      case "stop_hotkey_capture":
        return null;
      case "start_hotkey_capture":
        return daemonState === "idle" ? "ready" : "busy";
      case "copy_last_transcript":
        return history[0]?.text ?? null;
      case "set_onboarding_state":
        if (args.step) onboardingStep = args.step;
        if (args.choice !== undefined) onboardingChoice = args.choice || null;
        return null;
      case "get_theme_preference":
        return { ...themePref };
      case "save_theme_preference":
        themePref = { theme: args.theme || "system", accent: args.accent || "blue" };
        return { ...themePref };
      case "save_ui_language": {
        const next = args.language === "de" || args.language === "en" ? args.language : "system";
        uiLanguagePref = next;
        uiLanguageResolved = next === "system" ? (args.resolved === "de" ? "de" : "en") : next;
        try { window.localStorage?.setItem("pulsescribe_ui_language", uiLanguagePref); } catch { /* ignore */ }
        return { language: uiLanguagePref, resolved: uiLanguageResolved };
      }
      case "open_config_dir":
        return null;
      case "open_release_url":
        return null;
      case "get_autostart":
        return {
          supported: true,
          enabled: autostartEnabled,
          detail: "~/Library/LaunchAgents/com.kliebhan.pulsescribe.plist",
        };
      case "set_autostart":
        autostartEnabled = Boolean(args.enabled);
        return {
          supported: true,
          enabled: autostartEnabled,
          detail: "~/Library/LaunchAgents/com.kliebhan.pulsescribe.plist",
        };
      case "export_diagnostics":
        return {
          path: "~/.pulsescribe/diagnostics-preview.json",
          preview: JSON.stringify(
            {
              version: FALLBACK_APP_VERSION,
              os: "macos",
              mode: settings.mode,
              permissions,
              api_keys_configured: settings.api_keys_configured,
            },
            null,
            2,
          ),
        };
      case "get_update_state":
        return previewUpdate({});
      case "check_for_updates":
        return previewUpdate({
          latest_version: FALLBACK_APP_VERSION,
          manual: true,
          checked_at_ms: Date.now(),
        });
      case "download_update":
      case "install_update":
        return previewUpdate({
          status: "ready",
          latest_version: FALLBACK_APP_VERSION,
          release_url: `https://github.com/KLIEBHAN/pulsescribe/releases/tag/v${FALLBACK_APP_VERSION}`,
          release_notes: "Automatic updates preview.",
          asset_name: `PulseScribe-${FALLBACK_APP_VERSION}-macOS-arm64-Full.dmg`,
          percent: 100,
          automatic: true,
          manual: true,
          checked_at_ms: Date.now(),
          hint: "automatic",
        });
      case "get_changelog":
        return [
          {
            version: "2.16.2",
            date: "2026-12-24",
            summary: "More errors lead to the settings",
            changes: [
              {
                title: "More errors lead to the settings",
                body: "The overlay now shows the Settings button for every error that settings can fix. If macOS blocks the microphone, it opens the right page of System Settings.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.16.2",
          },
          {
            version: "2.16.1",
            date: "2026-12-24",
            summary: "Update button in the sidebar",
            changes: [
              {
                title: "Updates at a glance",
                body: "A button at the bottom of the settings window searches for updates, shows the download progress, and installs a ready update.",
              },
              {
                title: "More reliable update checks",
                body: "PulseScribe also checks for updates after the computer wakes up and repeats a failed check once.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.16.1",
          },
          {
            version: "2.16.0",
            date: "2026-12-23",
            summary: "Clearer overlay",
            changes: [
              {
                title: "Clearer overlay",
                body: "The overlay has one width, and its status line stays in the same place. Live text appears above it, larger and with three lines.",
              },
              {
                title: "Errors say what to do",
                body: "Errors in the overlay show the cause and the next step, with a button for the settings where it helps.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.16.0",
          },
          {
            version: "2.15.0",
            date: "2026-12-23",
            summary: "Open audio files from Finder",
            changes: [
              {
                title: "Open audio files from Finder",
                body: "On macOS, right-click an audio or MP4 file and choose Open With → PulseScribe. The transcription starts right away.",
              },
              {
                title: "Recording Fn without Input Monitoring",
                body: "On macOS, a hint next to the field now explains why Fn cannot be recorded.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.15.0",
          },
          {
            version: "2.14.0",
            date: "2026-12-23",
            summary: "Single-key hotkeys no longer type on Windows",
            changes: [
              {
                title: "Single-key hotkeys no longer type",
                body: "On Windows, a hotkey made of just one key, such as ² or F5, only controls PulseScribe. Combinations still reach other programs.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.14.0",
          },
          {
            version: "2.13.0",
            date: "2026-12-23",
            summary: "Record hotkeys by pressing them",
            changes: [
              {
                title: "Record hotkeys",
                body: "Every hotkey field in the settings and the setup wizard has a Record button. Click it and press the keys, including Fn on macOS.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.13.0",
          },
          {
            version: "2.12.1",
            date: "2026-12-22",
            summary: "Hotkeys from AutoHotkey and similar tools on Windows",
            changes: [
              {
                title: "Simulated keys trigger hotkeys again",
                body: "On Windows, keys sent by other programs such as AutoHotkey or Stream Deck count like physical keys. PulseScribe only ignores its own keystrokes.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.12.1",
          },
          {
            version: "2.12.0",
            date: "2026-12-22",
            summary: "Reminder about unsaved changes and a tidier history",
            changes: [
              {
                title: "Reminder about unsaved changes",
                body: "Prompts and Vocabulary use the same save bar as the settings. Closing the window asks whether to save.",
              },
              {
                title: "Shorter history entries",
                body: "Long dictations show three lines with Show more. Copy and delete sit at the top.",
              },
              {
                title: "Clearer hotkey messages",
                body: "Messages about invalid hotkeys are translated to German and appear next to the field.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.12.0",
          },
          {
            version: "2.11.0",
            date: "2026-12-22",
            summary: "Clearer settings",
            changes: [
              {
                title: "General settings in tabs",
                body: "The long page is split into Dictation, Refinement, Hotkeys, App, and API Keys. Unsaved input stays when you switch tabs.",
              },
              {
                title: "Only the API keys you need",
                body: "Keys in use and saved keys come first. The tab shows when your current settings need a key you have not saved.",
              },
              {
                title: "Calmer design",
                body: "Neutral download buttons, a taller prompt editor, plainer descriptions, and centered texts in the macOS overlay.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.11.0",
          },
          {
            version: "2.10.0",
            date: "2026-12-22",
            summary: "Adjustable reasoning effort for your own AI server",
            changes: [
              {
                title: "Reasoning effort",
                body: "Choose how long the model on your own refinement server thinks before it writes, from Low to Maximum. The default leaves it to the model.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.10.0",
          },
          {
            version: "2.9.0",
            date: "2026-12-22",
            summary: "The overlay speaks German",
            changes: [
              {
                title: "German overlay",
                body: "The floating overlay now follows the interface language, like the menu bar and settings.",
              },
              {
                title: "Readable reasons in the overlay",
                body: "When a recording was transcribed without the AI model, long reasons are no longer cut off.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.9.0",
          },
          {
            version: "2.8.0",
            date: "2026-12-22",
            summary: "Text even when the AI model fails, and clearer audio settings",
            changes: [
              {
                title: "Text even when the AI model fails",
                body: "If your refinement server does not respond within 3 seconds or the request fails, your transcription provider takes over and its text is pasted. The status names the reason.",
              },
              {
                title: "Audio settings in one place",
                body: "The AI switch sits directly below the recording mode, followed by server URL, API key, and model. Test Connection checks the server and lists its models.",
              },
              {
                title: "Corrected microphone display",
                body: "A saved microphone that is not connected is shown as such instead of as System Default.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.8.0",
          },
          {
            version: "2.7.0",
            date: "2026-12-21",
            summary: "AI refinement for audio recordings without transcription",
            changes: [
              {
                title: "Send recordings straight to an AI model",
                body: "In audio-to-clipboard mode, the recording can go directly to an audio-capable model together with your refinement prompt. The resulting text is pasted like a transcript. Off by default (PULSESCRIBE_AUDIO_REFINE).",
              },
              {
                title: "Own server for refinement",
                body: "The new OpenAI-compatible refinement provider has its own server URL and key and works for transcripts as well as recordings.",
              },
              {
                title: "Incomplete refinements are discarded",
                body: "If a Groq, OpenRouter, or own-server model stops early or refuses, the original transcript is pasted instead of the incomplete answer.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.7.0",
          },
          {
            version: "2.6.3",
            date: "2026-12-21",
            summary: "More reliable audio-to-clipboard recordings",
            changes: [
              {
                title: "Pasted audio files stay readable",
                body: "Temporary WAV files are deleted about 5 minutes after they leave the clipboard, so uploads of already pasted files can finish.",
              },
              {
                title: "Interrupted recordings are kept",
                body: "If the microphone disconnects or the 2-hour limit is reached, the audio recorded so far is copied to the clipboard instead of being discarded.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.6.3",
          },
          {
            version: "2.6.2",
            date: "2026-12-21",
            summary: "Optional secondary hotkeys for the alternate recording mode",
            changes: [
              {
                title: "Secondary recording-mode hotkeys",
                body: "Adds optional Secondary Toggle and Secondary Hold shortcuts under Settings -> General (PULSESCRIBE_SECONDARY_TOGGLE_HOTKEY / PULSESCRIBE_SECONDARY_HOLD_HOTKEY, disabled by default) to trigger the currently unselected recording mode without switching the primary mode.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.6.2",
          },
          {
            version: "2.6.1",
            date: "2026-12-20",
            summary: "Optional auto-paste for audio-to-clipboard mode",
            changes: [
              {
                title: "Optional audio file auto-paste",
                body: "Adds an opt-in Auto-Paste Audio File toggle under Settings -> General (PULSESCRIBE_AUDIO_AUTO_PASTE, off by default) that sends Cmd+V or Ctrl+V automatically after copying the recorded WAV file. The file stays on the clipboard until replaced so target apps can finish reading it.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.6.1",
          },
          {
            version: "2.6.0",
            date: "2026-12-20",
            summary: "Audio-to-clipboard mode for native AI audio chats, Ogg Opus uploads, and clear PulseScribe Pro errors",
            changes: [
              {
                title: "Audio-to-clipboard recording mode",
                body: "New Recording Mode option under Settings -> General skips transcription and copies recordings directly as a native WAV file to the clipboard for pasting into AI chats. Temporary files stay available while on the clipboard and delete automatically once replaced.",
              },
              {
                title: "Ogg Opus dictation uploads",
                body: "Desktop dictations for OpenAI, Groq, and PulseScribe Pro now upload as 24 kbit/s Ogg Opus instead of 16 kHz WAV, about 11 times smaller. Deepgram and other OpenAI-compatible servers keep WAV.",
              },
              {
                title: "Clear PulseScribe Pro errors",
                body: "An invalid license key or ended subscription and a used-up monthly quota now get their own messages instead of \"Missing API key\" and a connection error.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.6.0",
          },
          {
            version: "2.5.4",
            date: "2026-11-30",
            summary: "Hardened desktop logging, .env no-op saves, and TMPDIR single-instance sockets",
            changes: [
              {
                title: "Descriptor-based fail-closed log permissions and .env no-op tightening",
                body: "Desktop log opening now verifies and tightens `0600` permissions on the open file descriptor before truncating or writing, and `.env` saves tighten loose `0644` files and `0755` directories even when values did not change.",
              },
              {
                title: "Symlink-safe private `$TMPDIR` single-instance socket directory",
                body: "Long `config_dir` paths now place the Unix single-instance socket in a UID-scoped `0700` directory validated via `lstat`, rejecting symlinks and foreign owners before binding.",
              },
              {
                title: "Release version consistency and macOS DMG packaging reliability",
                body: "Centralized desktop UI fallback version handling with automated Cargo/Tauri/changelog parity checks and added bounded backoff retries for transient macOS `hdiutil` busy errors in CI.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.5.4",
          },
          {
            version: "2.5.3",
            date: "2026-11-30",
            summary: "Owner-only Unix permissions, CLI cloud WAV transcoding, and updated Rust docs",
            changes: [
              {
                title: "Owner-only Unix permissions for `~/.pulsescribe/` and all managed files",
                body: "Enforces `0700` on `~/.pulsescribe/` (and `logs/`) across desktop, daemon, IPC, and model downloads, and writes `history.jsonl`, `prompts.toml`, and `preferences.json` with `0600` (tightening loose permissions on the next write and failing closed on error).",
              },
              {
                title: "Transparent cloud WAV transcoding in the `pulsescribe` CLI",
                body: "Shares the daemon's provider-specific cloud audio format policy and automatically transcodes unsupported containers locally to 16 kHz mono WAV before upload without `ffmpeg`.",
              },
              {
                title: "Documentation aligned with the Rust & Tauri implementation",
                body: "Updated README, configuration, `.env.example`, CLI reference, local ASR backends, Windows build, network, security, contributing, and vision docs to match the native Rust workspace.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.5.3",
          },
          {
            version: "2.5.2",
            date: "2026-11-29",
            summary: "Reliable M4A/MP4/WebM uploads and HTTP 503 retries for OpenAI-compatible servers",
            changes: [
              {
                title: "Local WAV transcoding for OpenAI-compatible file uploads",
                body: "Transcodes `.m4a`, `.mp4`, `.webm`, and `.ogg` locally to 16 kHz mono WAV before uploading to `openai_compatible` servers, ensuring compatibility with `libsndfile`/WAV backends and stripping video tracks.",
              },
              {
                title: "Automatic retry on HTTP 503 busy responses",
                body: "Retries HTTP 503 responses in `OpenAiCompatibleProvider` with bounded exponential backoff (`250 ms` → `500 ms` → `1000 ms` → `2000 ms`) so overlapping requests against serialized single-GPU/MLX servers recover seamlessly.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.5.2",
          },
          {
            version: "2.5.1",
            date: "2026-11-29",
            summary: "WhatsApp & non-EOS Ogg Opus audio decoding fix",
            changes: [
              {
                title: "Fix decoding for WhatsApp `.opus` voice notes",
                body: "Treats an Ogg demuxer EOF right after the last decoded packet as a clean stream end so WhatsApp and other non-EOS Ogg Opus files transcribe cleanly.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.5.1",
          },
          {
            version: "2.5.0",
            date: "2026-11-29",
            summary: "Audio-file transcription popup from the tray menu & native Opus support",
            changes: [
              {
                title: "Transcribe audio files right from the tray menu",
                body: "The tray menu now includes **Transcribe Audio File…** opening a compact popup with Drag & Drop, native file picker, active-model transcription, and a one-click **Copy** button.",
              },
              {
                title: "Native Opus & broad format support",
                body: "Decodes `.opus`, `.ogg`, `.mp3`, `.m4a`, `.wav`, `.flac`, `.webm`, `.aac`, `.aiff`, and `.caf` natively in pure Rust across macOS and Windows.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.5.0",
          },
          {
            version: "2.4.3",
            date: "2026-11-29",
            summary: "In-app release changelog in Settings & custom vocabulary prompts for OpenAI and Groq",
            changes: [
              {
                title: "Offline release changelog in Settings",
                body: "Settings now includes a **Changelog** section displaying the last 15 releases with version, date, and changes sourced directly from bundled release notes.",
              },
              {
                title: "Custom vocabulary prompt biasing for OpenAI and Groq",
                body: "OpenAI and Groq transcription requests now forward configured `~/.pulsescribe/vocabulary.json` keywords via the `prompt` field.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.4.3",
          },
          {
            version: "2.4.2",
            date: "2026-11-29",
            summary: "Snappier ANE live preview, zero-decode pause stop, OpenAI-compatible vocabulary & Settings layout fix",
            changes: [
              {
                title: "Snappier Apple Neural Engine live preview & instant delivery after pauses",
                body: "CoreML/ANE Parakeet models (`parakeet-ultra`, `parakeet-v3`) now refresh active-model live previews faster (`0.6 s` initial wait, `0.35 s` draft cadence). Stopping a dictation after a brief speech pause reuses the already settled preview transcript directly without running a duplicate decode.",
              },
              {
                title: "Custom vocabulary biasing for OpenAI-compatible servers",
                body: "Self-hosted OpenAI-compatible endpoints now receive your configured `~/.pulsescribe/vocabulary.json` keywords via the OpenAI `prompt` field.",
              },
              {
                title: "Cleaner Settings row layout",
                body: "Long model dropdown labels now truncate gracefully with a hover tooltip instead of squeezing row descriptions.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.4.2",
          },
          {
            version: "2.4.1",
            date: "2026-11-29",
            summary: "Active-model local live preview, OpenAI-compatible model picker & CoreML mid-decode cancel",
            changes: [
              {
                title: "Local live preview with the active model (no Nemotron required)",
                body: "Local mode now defaults to live preview using your active local model with zero extra RAM.",
              },
              {
                title: "Server model discovery for OpenAI-compatible endpoints",
                body: "Choosing **OpenAI-Compatible Endpoint** loads models from `GET /models` automatically into a dropdown picker.",
              },
              {
                title: "Prompt mid-decode cancellation on Apple Silicon CoreML/ANE",
                body: "Cancelling a long dictation interrupts FluidAudio CoreML/ANE decoding within ~60 ms.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.4.1",
          },
          {
            version: "2.4.0",
            date: "2026-11-28",
            summary: "Native Apple Neural Engine (CoreML) acceleration for Parakeet",
            changes: [
              {
                title: "3–4× faster Parakeet Ultra & v3 on Apple Silicon (ANE)",
                body: "Full macOS builds now run `parakeet-ultra` and `parakeet-v3` directly on the **Apple Neural Engine**, cutting latency to **28–81 ms**.",
              },
            ],
            note: null,
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.4.0",
          },
          {
            version: "2.2.0",
            date: "2026-11-23",
            summary: "Automatic in-app updates for macOS and Windows",
            changes: [
              {
                title: "Automatic background update checks & verified downloads",
                body: "Installed builds check GitHub Releases automatically and verify SHA-256 checksums before preparing updates.",
              },
            ],
            note: "**Upgrading from v2.1.0:** Install `v2.2.0` once manually; future releases update automatically in-app.",
            release_url: "https://github.com/KLIEBHAN/pulsescribe/releases/tag/v2.2.0",
          },
        ];
      case "get_file_transcription_context":
        return {
          mode: settings.mode,
          model: settings.mode === "local" ? settings.local_model : settings.model,
          language: settings.language === "auto" ? null : settings.language,
          refine: settings.refine,
          refine_model: settings.refine ? settings.refine_model : null,
          ui_language: uiLanguagePref,
          resolved_ui_language: uiLanguageResolved,
          theme: themePref.theme,
          accent: themePref.accent,
          supported_extensions: [
            "opus", "ogg", "oga", "mp3", "mp2", "mp1", "m4a", "mp4", "aac",
            "wav", "flac", "webm", "mkv", "aiff", "aif", "caf",
          ],
        };
      case "take_opened_audio_file":
        return null;
      case "pick_audio_file":
        return "/Users/demo/Downloads/sprachnachricht.opus";
      case "transcribe_audio_file": {
        const rawPath = String(args?.path || "");
        const fileName = rawPath.split(/[\\/]/).pop() || "audio.opus";
        const model = settings.mode === "local" ? settings.local_model : settings.model;
        let cancelled = false;
        const cancelListener = () => { cancelled = true; };
        window.__pulsescribePreviewCancelFile = cancelListener;
        emitPreview("pulsescribe://file-transcription-progress", { job_id: 1, stage: "decoding" });
        await new Promise((r) => setTimeout(r, 180));
        if (cancelled) {
          return { text: "", provider: settings.mode, model, language: settings.language, refined: false, elapsed_secs: 0, file_name: fileName, cancelled: true };
        }
        emitPreview("pulsescribe://file-transcription-progress", { job_id: 1, stage: "transcribing" });
        await new Promise((r) => setTimeout(r, 220));
        if (cancelled) {
          return { text: "", provider: settings.mode, model, language: settings.language, refined: false, elapsed_secs: 0, file_name: fileName, cancelled: true };
        }
        if (settings.refine) {
          emitPreview("pulsescribe://file-transcription-progress", { job_id: 1, stage: "refining" });
          await new Promise((r) => setTimeout(r, 140));
        }
        const text = `Hallo Fabian, hier ist das transkribierte Beispiel aus ${fileName}. Alle Formate wie OPUS, MP3 und M4A laufen direkt über dein aktuell gesetztes Modell.`;
        history = [
          {
            timestamp: localIsoStamp(0),
            text,
            mode: settings.mode,
            language: settings.language,
            app: `Audio: ${fileName}`,
            refined: settings.refine,
          },
          ...history,
        ];
        return {
          text,
          provider: settings.mode,
          model,
          language: settings.language === "auto" ? null : settings.language,
          refined: settings.refine,
          elapsed_secs: 0.54,
          file_name: fileName,
          cancelled: false,
        };
      }
      case "cancel_file_transcription":
        if (typeof window.__pulsescribePreviewCancelFile === "function") {
          window.__pulsescribePreviewCancelFile();
          return true;
        }
        return false;
      default:
        throw new Error(`Unhandled preview command: ${cmd}`);
    }
  };
}

const mockInvoke = createPreviewStore();

export async function invoke(cmd, args) {
  if (hasTauri()) {
    return window.__TAURI__.core.invoke(cmd, args);
  }
  return mockInvoke(cmd, args);
}

export async function listen(event, handler) {
  if (window.__TAURI__?.event?.listen) {
    return window.__TAURI__.event.listen(event, handler);
  }
  if (!previewListeners.has(event)) previewListeners.set(event, new Set());
  previewListeners.get(event).add(handler);
  return () => previewListeners.get(event)?.delete(handler);
}

export function isTauriRuntime() {
  return hasTauri();
}

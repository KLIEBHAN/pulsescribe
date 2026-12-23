// Lightweight zero-dependency i18n dictionary for PulseScribe Desktop (en / de).

const STRINGS = {
  en: {
    "nav.main": "Main navigation",
    "nav.primary": "Primary navigation",
    "nav.hideSidebar": "Hide sidebar",
    "nav.showSidebar": "Show sidebar",
    "route.general": "General",
    "route.models": "Local Models",
    "route.prompts": "Prompts",
    "route.vocabulary": "Vocabulary",
    "route.history": "History",
    "route.onboarding": "Setup Wizard",
    "route.diagnostics": "Diagnostics",
    "route.changelog": "Changelog",
    "mobile.general": "General",
    "mobile.models": "Models",
    "mobile.prompts": "Prompts",
    "mobile.vocabulary": "Vocab",
    "mobile.history": "History",
    "mobile.onboarding": "Setup",
    "mobile.diagnostics": "Status",
    "mobile.changelog": "Changelog",

    "theme.group": "Color mode",
    "theme.system": "System",
    "theme.systemAria": "System theme",
    "theme.light": "Light",
    "theme.lightAria": "Light theme",
    "theme.dark": "Dark",
    "theme.darkAria": "Dark theme",
    "accent.label": "Accent",
    "accent.group": "Accent color",
    "accent.blue": "Blue",
    "accent.mono": "Mono",

    "common.ready": "Ready",
    "common.confirm": "Confirm",
    "common.cancel": "Cancel",
    "common.dismissError": "Dismiss error",
    "common.discard": "Discard",
    "common.saveChanges": "Save changes",
    "common.save": "Save",
    "unsaved.title": "Save changes?",
    "unsaved.message": "There are unsaved changes in: {pages}.",
    "common.unsavedChanges": "Unsaved changes",
    "common.unsavedWithKeys": "Unsaved settings and API key updates",
    "common.refresh": "Refresh",
    "common.open": "Open",
    "common.add": "Add",
    "common.copy": "Copy",
    "common.delete": "Delete",
    "common.clear": "Clear",
    "common.manage": "Manage",
    "common.active": "Active",
    "common.default": "Default",
    "common.custom": "Custom",
    "common.none": "None",
    "common.notSet": "Not set",
    "common.back": "Back",
    "common.continue": "Continue",

    "action.startDictation": "Start Dictation",
    "action.stopDictation": "Stop Dictation",
    "action.cancelDictation": "Cancel Dictation",
    "action.unloadRam": "Unload RAM",
    "action.resetDefaults": "Reset Defaults",
    "action.clearAll": "Clear All",
    "action.configFolder": "Config Folder",
    "action.exportDiagnostics": "Export Diagnostics",
    "action.githubReleases": "GitHub Releases",

    "recordingMode.transcribe": "Transcribe speech (Default)",
    "recordingMode.audio_clipboard": "Audio without transcription",
    "recordingMode.short.transcribe": "Transcribe",
    "recordingMode.short.audio_clipboard": "Audio",

    "provider.deepgram": "Deepgram (Live Streaming)",
    "provider.openai": "OpenAI Whisper API",
    "provider.groq": "Groq Whisper (Ultra Fast)",
    "provider.openai_compatible": "OpenAI-Compatible Endpoint",
    "provider.local": "Local Offline ASR",

    "lang.auto": "Auto-detect",
    "lang.de": "German (de)",
    "lang.en": "English (en)",
    "lang.fr": "French (fr)",
    "lang.es": "Spanish (es)",
    "lang.it": "Italian (it)",
    "lang.nl": "Dutch (nl)",
    "lang.pt": "Portuguese (pt)",
    "lang.pl": "Polish (pl)",

    "general.loading": "Loading settings…",
    "general.tabsAria": "Settings sections",
    "general.tab.dictation": "Dictation",
    "general.tab.refine": "Refinement",
    "general.tab.hotkeys": "Hotkeys",
    "general.tab.app": "App",
    "general.tab.keys": "API Keys",
    "general.tabDesc.dictation": "What happens to a recording, and who turns it into text.",
    "general.tabDesc.refine": "Optional post-processing using custom prompts per active application.",
    "general.tabDesc.hotkeys": "Work in every app while PulseScribe is running.",
    "general.tabDesc.app": "Updates, display, sounds, startup, and language.",
    "general.tabDesc.keys": "Stored only on this computer, in ~/.pulsescribe/.env, readable only by you.",
    "general.recordingModeTitle": "Recording Mode",
    "general.recordingModeDescTranscribe": "Transcribe speech to text using the provider below.",
    "general.recordingModeDescAudio": "Skips transcription and copies the recording as a WAV file to your clipboard. Paste directly into AI chats with {shortcut}. The temporary file is deleted automatically about 5 minutes after the clipboard changes.",
    "general.recordingModeDescAudioRefine": "Your AI model hears the recording and writes the text, which is then pasted.",
    "general.audioAutoPasteTitle": "Auto-Paste Audio File",
    "general.audioAutoPasteDesc": "Automatically press {shortcut} after copying so the audio file attaches directly to the focused app or AI chat.",
    "general.providerTitle": "Transcription Provider",
    "general.providerDesc": "Choose cloud streaming or fully offline local models.",
    "general.localModelTitle": "Local Model",
    "general.localModelDesc": "Transcribes on this computer, even without internet.",
    "general.localPreviewTitle": "Live Preview",
    "general.localPreviewActive": "Active model",
    "general.localPreviewStreaming": "Streaming model (Nemotron)",
    "general.localPreviewOff": "Off",
    "general.localPreviewDescActive": "Periodically transcribes while you speak using the selected local model — no second model or extra RAM needed.",
    "general.localPreviewDescActiveUnsupported": "The selected model is too slow for active-model live preview. Choose Parakeet/Whisper, or switch to the Nemotron streaming model.",
    "general.localPreviewDescStreaming": "Uses the dedicated Nemotron streaming model (~1.9 GB RAM while loaded). The selected local model still writes the final transcript.",
    "general.localPreviewDescStreamingMissing": "Requires downloading Nemotron Streaming Preview (~682 MB, ~1.9 GB RAM while loaded) under Local Models.",
    "general.localPreviewDescOff": "No live text while speaking; the transcript appears after stopping.",
    "general.installedSuffix": " (Installed)",
    "general.endpointUrlTitle": "Endpoint Base URL",
    "general.endpointUrlDesc": "Custom OpenAI-compatible audio transcription server.",
    "general.customModelTitle": "Server Model",
    "general.customModelDesc": "Pick a model reported by /models or type any model name.",
    "general.customModelDefault": "Default (whisper-1)",
    "general.customModelCustomOption": "Custom model name…",
    "general.customModelPickList": "List ({count})",
    "general.customModelRefresh": "Refresh",
    "general.customModelRefreshAria": "Refresh models from endpoint",
    "general.customModelLoading": "Loading models from server…",
    "general.customModelLoaded": "{count} models loaded from server — pick one or enter a custom name.",
    "general.customModelLoadedOne": "1 model loaded from server — pick it or enter a custom name.",
    "general.customModelEmpty": "Server reported no models — type a model name manually.",
    "general.customModelError": "Could not load models: {error}",
    "general.cloudModelTitle": "Cloud Model Override",
    "general.cloudModelDesc": "Leave blank for provider default (e.g. nova-3, whisper-large-v3-turbo).",
    "general.cloudModelPlaceholder": "default",
    "general.liveStreamingTitle": "Live Streaming",
    "general.liveStreamingDesc": "Streams audio live and shows interim text in the floating overlay.",
    "general.warmSocketTitle": "Keep Warm Deepgram Connection",
    "general.warmSocketDesc": "Stays connected so dictation starts without delay.",
    "general.dictationLangTitle": "Dictation Language",
    "general.dictationLangDesc": "Primary dictation language or automatic detection.",

    "general.hotkeyRecord": "Record",
    "general.hotkeyRecordPrompt": "Press keys…",
    "general.hotkeyRecordBusy": "Finish the current dictation before recording a hotkey.",
    "general.hotkeyRecordFnBlocked": "Fn can only be recorded with Input Monitoring (System Settings → Privacy & Security).",
    "general.toggleHotkeyTitle": "Toggle Hotkey",
    "general.toggleHotkeyDesc": "Press once to start recording, press again to finish.",
    "general.holdHotkeyTitle": "Hold-to-Record Hotkey",
    "general.holdHotkeyDesc": "Hold to dictate and release to transcribe.",
    "general.secondaryToggleHotkeyTitle": "Secondary Toggle ({mode})",
    "general.secondaryToggleHotkeyDesc": "Optional toggle shortcut for {mode} without changing the primary mode.",
    "general.secondaryHoldHotkeyTitle": "Secondary Hold ({mode})",
    "general.secondaryHoldHotkeyDesc": "Optional push-to-talk shortcut for {mode} without changing the primary mode.",
    "common.optional": "Optional",
    "general.micTitle": "Microphone",
    "general.micDesc": "Input device used for audio capture.",
    "general.systemDefault": "System Default",
    "general.defaultSuffix": " (Default)",
    "general.disconnectedSuffix": " (not connected)",
    "general.overlayTitle": "Floating Overlay",
    "general.overlayDesc": "Shows status and microphone level at the bottom of the screen.",
    "general.soundTitle": "Sound Feedback",
    "general.soundDesc": "Play subtle audio cues on start, stop, and completion.",
    "general.autoPasteTitle": "Auto-Paste Transcript",
    "general.autoPasteDesc": "Automatically paste into the focused app via {shortcut}.",
    "general.showRtfTitle": "Show Transcription Timing",
    "general.showRtfDesc": "Include elapsed transcription seconds in completion feedback.",
    "general.autostartTitle": "Launch at Login",
    "general.autostartDesc": "Start PulseScribe automatically in the background when you sign in.",
    "general.autostartEnabled": "Launch at Login enabled",
    "general.autostartDisabled": "Launch at Login disabled",

    "general.uiLangTitle": "Interface Language",
    "general.uiLangDesc": "For settings, menu bar, and overlay. Applies immediately.",
    "general.uiLangSystem": "System ({lang})",
    "general.uiLangNameEn": "English",
    "general.uiLangNameDe": "Deutsch",
    "general.uiLangSaved": "Interface language updated",

    "general.refineToggleTitle": "Refine Transcripts",
    "general.refineToggleDesc": "Polish grammar, filler words, and formatting before pasting.",
    "general.refineProviderTitle": "Refinement Provider",
    "general.refineProviderDefault": "Default (Groq)",
    "general.refineModelTitle": "Refinement Model",
    "general.refineModelDesc": "Optional override (e.g. openai/gpt-4.1-nano or llama-3.3-70b-versatile).",
    "general.refineModelPlaceholder": "provider default",
    "general.refineBaseUrlTitle": "Refinement Server URL",
    "general.refineBaseUrlDesc": "Base URL of an OpenAI-compatible chat API, including /v1.",
    "general.refineServerModelDesc": "Required. Recordings need a model that accepts audio.",
    "general.refineServerModelNone": "Choose a model…",
    "general.refineServerConnected": "Connected, {count} models available. Recordings need one that accepts audio.",
    "general.refineServerConnectedOne": "Connected, 1 model available. Recordings need one that accepts audio.",
    "general.refineServerError": "Connection failed: {error}",
    "general.refineServerTest": "Test Connection",
    "general.refineServerTestAria": "Test the refinement server and reload its models",
    "general.refineEffortTitle": "Reasoning Effort",
    "general.refineEffortDesc": "How long the model thinks before it writes. Higher levels take longer; not every model supports all of them.",
    "general.refineEffortDefault": "Model default",
    "general.refineEffort.low": "Low",
    "general.refineEffort.medium": "Medium",
    "general.refineEffort.high": "High",
    "general.refineEffort.xhigh": "Extra high",
    "general.refineEffort.max": "Maximum",
    "general.audioRefineTitle": "Send Audio Straight to the AI Model",
    "general.audioRefineDesc": "If the model fails, your transcription provider takes over; if that fails too, the audio file is copied. When off, only the audio file is copied.",
    "general.audioRefineProviderHint": "Choose “{provider}” in the Refinement tab, and a model that accepts audio.",
    "general.voiceCommandsTitle": "Spoken Voice Commands",
    "general.voiceCommandsDesc": "Interpret spoken punctuation and paragraph commands.",

    "apiKey.DEEPGRAM_API_KEY": "Deepgram API Key",
    "apiKey.OPENAI_API_KEY": "OpenAI API Key",
    "apiKey.GROQ_API_KEY": "Groq API Key",
    "apiKey.OPENROUTER_API_KEY": "OpenRouter API Key",
    "apiKey.GEMINI_API_KEY": "Gemini API Key",
    "apiKey.OPENAI_COMPATIBLE_API_KEY": "OpenAI-Compatible API Key",
    "apiKey.PULSESCRIBE_REFINE_API_KEY": "Refinement Server API Key",
    "apiKey.pendingRemoval": "Pending removal",
    "apiKey.pendingUpdate": "Pending update",
    "apiKey.saved": "Saved ({masked})",
    "apiKey.notConfigured": "Not configured",
    "apiKey.required": "Required",
    "apiKey.missing": "Missing",
    "apiKey.noneNeeded": "Your current settings need no key here.",
    "apiKey.showMore": "Show other providers ({count})",
    "apiKey.placeholderNew": "Enter new key…",
    "apiKey.placeholderPaste": "Paste key…",
    "apiKey.markedForRemoval": "Marked {label} for removal — click Save changes",

    "settings.saved": "Settings saved and reloaded",
    "settings.savedPartial": "Settings saved — newer edits remain unsaved",

    "models.scanning": "Scanning local model cache…",
    "models.slimBuild": "Slim Build",
    "models.installed": "Installed",
    "models.loadedInRam": "Loaded in RAM",
    "models.unloadedToast": "Unloaded local model from RAM",
    "models.refreshedToast": "Model cache refreshed",
    "models.sourceHf": "Hugging Face Cache",
    "models.sourceLocal": "PulseScribe Cache",
    "models.livePreview": "Live Preview",
    "models.downloading": "Downloading {file} ({index}/{total}) — {pct}%",
    "models.startingDownload": "Starting download…",
    "models.connecting": "connecting…",
    "models.progressAria": "Download progress for {name}",
    "models.cancelling": "Cancelling {id}…",
    "models.useModel": "Use Model",
    "models.switchedToast": "Switched local model to {id}",
    "models.deleteAria": "Delete {name}",
    "models.deleteTitle": "Delete {name}?",
    "models.deleteMessage": "This removes the downloaded weights from ~/.pulsescribe/models/.",
    "models.deleteConfirm": "Delete model",
    "models.deletedToast": "Deleted {id}",
    "models.downloadedToast": "Downloaded {name}",
    "models.download": "Download",
    "models.catalogTitle": "Model Catalog",
    "models.catalogDesc": "Models already downloaded from Hugging Face are detected and not downloaded again.",

    "prompts.loading": "Loading prompts…",
    "prompts.contextsAria": "Prompt contexts",
    "prompts.revertSection": "Revert section",
    "prompts.editorAria": "{label} prompt",
    "prompts.resetTitle": "Reset all prompts?",
    "prompts.resetMessage": "This removes custom overrides from prompts.toml and restores PulseScribe's default prompts.",
    "prompts.resetConfirm": "Reset defaults",
    "prompts.resetToast": "Prompts reset to defaults",
    "prompts.savedToast": "Prompts saved to prompts.toml",
    "prompts.savedPartialToast": "Prompts saved — newer edits remain unsaved",
    "prompts.ctx.default.label": "Default",
    "prompts.ctx.default.desc": "Fallback instructions used when PulseScribe cannot infer a more specific writing context.",
    "prompts.ctx.email.label": "Email",
    "prompts.ctx.email.desc": "Tune how rewritten dictation should sound in emails, including tone, structure, and sign-offs.",
    "prompts.ctx.chat.label": "Chat",
    "prompts.ctx.chat.desc": "Tune short back-and-forth messages for chat apps and messengers.",
    "prompts.ctx.code.label": "Code",
    "prompts.ctx.code.desc": "Tune formatting and cleanup when you dictate technical text, code, or commit messages.",
    "prompts.ctx.voice_commands.label": "Voice Commands",
    "prompts.ctx.voice_commands.desc": "Define spoken editing commands such as punctuation, formatting, or cursor actions.",
    "prompts.ctx.app_mappings.label": "App Mappings",
    "prompts.ctx.app_mappings.desc": "Map app names to prompt contexts so PulseScribe can choose the right rewrite style automatically.",

    "vocab.loading": "Loading vocabulary…",
    "vocab.count": "{count} terms (local ≤ {local}, Deepgram ≤ {deepgram})",
    "vocab.emptyTitle": "No custom vocabulary yet",
    "vocab.emptyDesc": "Add names, technical acronyms, or brand spellings to improve accuracy.",
    "vocab.removeAria": "Remove {term}",
    "vocab.inputAria": "Add custom vocabulary terms",
    "vocab.inputPlaceholder": "Add terms (comma-separated, e.g. PulseScribe, Deepgram, Kliebhan)…",
    "vocab.sectionTitle": "Custom Keywords",
    "vocab.sectionDesc": "Proper nouns, product names, and domain terms biased during transcription.",
    "vocab.savedToast": "Saved {count} vocabulary terms",
    "vocab.savedPartialToast": "Vocabulary saved — newer edits remain unsaved",

    "history.earlier": "Earlier",
    "history.today": "Today",
    "history.yesterday": "Yesterday",
    "history.clearTitle": "Clear transcript history?",
    "history.clearMessage": "This permanently deletes all {count} saved transcripts from history.jsonl.",
    "history.clearConfirm": "Clear history",
    "history.clearedToast": "History cleared",
    "history.emptyMatchTitle": "No matching transcripts",
    "history.emptyTitle": "No transcripts yet",
    "history.emptyMatchDesc": "Try a different search query or switch the filter back to All.",
    "history.emptyDesc": "Your recent dictations will appear here automatically after your first transcription.",
    "history.refinedBadge": "Refined",
    "history.showMore": "Show more",
    "history.showLess": "Show less",
    "history.copyAria": "Copy transcript",
    "history.copiedToast": "Copied transcript to clipboard",
    "history.deleteAria": "Delete transcript",
    "history.deletedToast": "Transcript deleted",
    "history.entryOne": "1 entry",
    "history.entryMany": "{count} entries",
    "history.searchPlaceholder": "Search transcripts…",
    "history.searchAria": "Search transcripts",
    "history.filterAria": "Filter history",
    "history.filterAll": "All",
    "history.filterRefined": "Refined",

    "onboarding.step.choose_goal": "1. Goal",
    "onboarding.step.permissions": "2. Permissions",
    "onboarding.step.hotkey": "3. Hotkeys",
    "onboarding.step.test_dictation": "4. Try It",
    "onboarding.step.cheat_sheet": "5. Ready",
    "onboarding.goalTitle": "How do you want to dictate?",
    "onboarding.goalDesc": "You can change provider, model, and API keys anytime in General.",
    "onboarding.choice.fast.title": "Fast Cloud",
    "onboarding.choice.fast.desc": "Deepgram live streaming with lowest latency and instant interim captions.",
    "onboarding.choice.private.title": "Private Offline",
    "onboarding.choice.private.desc": "100% local transcription with Whisper or Parakeet — audio never leaves your device.",
    "onboarding.choice.advanced.title": "Custom / Advanced",
    "onboarding.choice.advanced.desc": "OpenAI, Groq, or your own OpenAI-compatible server with AI refinement.",
    "onboarding.perm.granted": "Granted",
    "onboarding.perm.required": "Required",
    "onboarding.perm.request": "Request",
    "onboarding.perm.openSettings": "Open Settings",
    "onboarding.perm.mic.title": "Microphone",
    "onboarding.perm.mic.desc": "Captures your voice while dictating.",
    "onboarding.perm.acc.title": "Accessibility",
    "onboarding.perm.acc.desc": "Allows pasting transcripts into the active window.",
    "onboarding.perm.input.title": "Input Monitoring",
    "onboarding.perm.input.desc": "Enables global hold-to-record hotkeys such as Fn.",
    "onboarding.hotkeyTitle": "Choose your dictation hotkeys",
    "onboarding.hotkeyInvalid": "Fix the invalid hotkey before continuing.",
    "onboarding.testTitle": "Try a test dictation",
    "onboarding.testDesc": "Press your hotkey or click below. Test transcripts stay inside this box and are never pasted.",
    "onboarding.testStop": "Stop & Transcribe",
    "onboarding.testCancel": "Cancel Test",
    "onboarding.testStart": "Start Test Dictation",
    "onboarding.readyTitle": "PulseScribe is ready",
    "onboarding.readyDesc": "Close this window anytime — PulseScribe keeps running in the menu bar (macOS) or system tray (Windows).",
    "onboarding.toggleLabel": "Toggle: ",
    "onboarding.holdLabel": " · Hold: ",
    "onboarding.finish": "Finish Setup",
    "onboarding.completeToast": "Setup complete",

    "diag.verdictError": "Daemon reported an error",
    "diag.verdictPerms": "Running with missing permissions",
    "diag.verdictOk": "PulseScribe is running normally",
    "diag.allReady": "All subsystems ready.",
    "diag.metricVersion": "Version",
    "diag.metricPlatform": "Platform",
    "diag.metricProvider": "Mode",
    "diag.modeAudioClipboard": "Audio",
    "diag.metricModels": "Local Models",
    "update.title": "Software Updates",
    "update.available": "Version v{latest} is available (installed: v{current}).",
    "update.upToDate": "Up to date (v{current}).",
    "update.checkPrompt": "Check GitHub Releases for newer builds.",
    "update.checking": "Checking for updates…",
    "update.downloading": "Downloading PulseScribe v{latest}… {percent}%",
    "update.preparing": "Verifying & preparing PulseScribe v{latest}…",
    "update.downloadingShort": "Downloading… {percent}%",
    "update.preparingShort": "Preparing Update…",
    "update.automatic": "Checks automatically at startup and every hour.",
    "update.lastChecked": "Last check: {time}.",
    "update.readyAuto": "Version v{latest} is verified and ready. PulseScribe will quit, install the update, and restart automatically.",
    "update.readyManual": "Version v{latest} is verified. The disk image will open — drag PulseScribe into Applications.",
    "update.restartAndInstall": "Restart & Install",
    "update.openInstaller": "Open Installer",
    "update.download": "Download Update",
    "update.openRelease": "Download Release",
    "update.releasePage": "Release Page",
    "update.retry": "Try Again",
    "update.whatsNew": "What's new in v{latest}",
    "update.check": "Check for Updates",
    "update.toastAvailable": "Update available",
    "update.toastUpToDate": "Up to date",
    "update.toastInstallerOpened": "Verified installer opened in Downloads",
    "update.toastRestarting": "Installing update and restarting…",
    "diag.configDirTitle": "Configuration Directory",
    "diag.exportedBundle": "Exported Diagnostics Bundle",
    "diag.exportedToast": "Diagnostics exported",

    "changelog.sectionTitle": "Release History",
    "changelog.sectionDesc": "Last {count} releases bundled offline from release notes.",
    "changelog.installedBadge": "Installed",
    "changelog.emptyTitle": "No release notes available",
    "changelog.emptyBody": "Bundled release notes could not be loaded for this build.",

    "file.windowTitle": "Transcribe Audio File",
    "file.dropTitle": "Drop an audio file here or choose one",
    "file.dropSubtitle": "Supports OPUS, MP3, M4A, WAV, OGG, FLAC, WebM, AAC, AIFF, and CAF.",
    "file.chooseButton": "Choose Audio File…",
    "file.chooseAnother": "Another File…",
    "file.dropReplaceHint": "Drop another file here anytime",
    "file.copyButton": "Copy Transcript",
    "file.copiedButton": "Copied",
    "file.copiedToast": "Transcript copied to clipboard",
    "file.refinedBadge": "AI",
    "file.stageDecoding": "Decoding audio file…",
    "file.stageDownloading": "Downloading {model}…",
    "file.stageTranscribing": "Transcribing with {model}…",
    "file.stageRefining": "Refining transcript…",
    "file.emptyTranscript": "No speech was detected in this audio file.",
    "file.unsupportedFile": "Unsupported file format ({ext}). Supported: OPUS, MP3, M4A, WAV, OGG, FLAC, WebM, AAC, AIFF, CAF.",
    "file.wordsChars": "{words} words · {chars} chars",
    "file.wordsCharsOne": "1 word · {chars} chars",
    "file.elapsedSecs": "{secs} s",
    "file.transcriptLabel": "Transcript",
    "file.providerShort.deepgram": "Deepgram",
    "file.providerShort.openai": "OpenAI",
    "file.providerShort.groq": "Groq",
    "file.providerShort.openai_compatible": "Custom",
    "file.providerShort.local": "Local",
  },

  de: {
    "nav.main": "Hauptnavigation",
    "nav.primary": "Primäre Navigation",
    "nav.hideSidebar": "Seitenleiste ausblenden",
    "nav.showSidebar": "Seitenleiste einblenden",
    "route.general": "Allgemein",
    "route.models": "Lokale Modelle",
    "route.prompts": "Prompts",
    "route.vocabulary": "Vokabular",
    "route.history": "Verlauf",
    "route.onboarding": "Einrichtungsassistent",
    "route.diagnostics": "Diagnose",
    "route.changelog": "Changelog",
    "mobile.general": "Allgemein",
    "mobile.models": "Modelle",
    "mobile.prompts": "Prompts",
    "mobile.vocabulary": "Vokabular",
    "mobile.history": "Verlauf",
    "mobile.onboarding": "Setup",
    "mobile.diagnostics": "Status",
    "mobile.changelog": "Changelog",

    "theme.group": "Farbmodus",
    "theme.system": "System",
    "theme.systemAria": "System-Farbmodus",
    "theme.light": "Hell",
    "theme.lightAria": "Helles Design",
    "theme.dark": "Dunkel",
    "theme.darkAria": "Dunkles Design",
    "accent.label": "Akzent",
    "accent.group": "Akzentfarbe",
    "accent.blue": "Blau",
    "accent.mono": "Monochrom",

    "common.ready": "Bereit",
    "common.confirm": "Bestätigen",
    "common.cancel": "Abbrechen",
    "common.dismissError": "Fehlermeldung schließen",
    "common.discard": "Verwerfen",
    "common.saveChanges": "Änderungen speichern",
    "common.save": "Speichern",
    "unsaved.title": "Änderungen speichern?",
    "unsaved.message": "Noch nicht gespeichert: {pages}.",
    "common.unsavedChanges": "Ungespeicherte Änderungen",
    "common.unsavedWithKeys": "Ungespeicherte Einstellungen und API-Schlüssel",
    "common.refresh": "Aktualisieren",
    "common.open": "Öffnen",
    "common.add": "Hinzufügen",
    "common.copy": "Kopieren",
    "common.delete": "Löschen",
    "common.clear": "Entfernen",
    "common.manage": "Verwalten",
    "common.active": "Aktiv",
    "common.default": "Standard",
    "common.custom": "Angepasst",
    "common.none": "Keines",
    "common.notSet": "Nicht festgelegt",
    "common.back": "Zurück",
    "common.continue": "Weiter",

    "action.startDictation": "Diktat starten",
    "action.stopDictation": "Diktat stoppen",
    "action.cancelDictation": "Diktat abbrechen",
    "action.unloadRam": "RAM leeren",
    "action.resetDefaults": "Zurücksetzen",
    "action.clearAll": "Alle löschen",
    "action.configFolder": "Konfigurationsordner",
    "action.exportDiagnostics": "Diagnose exportieren",
    "action.githubReleases": "GitHub Releases",

    "recordingMode.transcribe": "Sprache transkribieren (Standard)",
    "recordingMode.audio_clipboard": "Audio ohne Transkription",
    "recordingMode.short.transcribe": "Transkription",
    "recordingMode.short.audio_clipboard": "Audio",

    "provider.deepgram": "Deepgram (Live-Streaming)",
    "provider.openai": "OpenAI Whisper API",
    "provider.groq": "Groq Whisper (Sehr schnell)",
    "provider.openai_compatible": "OpenAI-kompatibler Endpunkt",
    "provider.local": "Lokale Offline-Erkennung",

    "lang.auto": "Automatisch erkennen",
    "lang.de": "Deutsch (de)",
    "lang.en": "Englisch (en)",
    "lang.fr": "Französisch (fr)",
    "lang.es": "Spanisch (es)",
    "lang.it": "Italienisch (it)",
    "lang.nl": "Niederländisch (nl)",
    "lang.pt": "Portugiesisch (pt)",
    "lang.pl": "Polnisch (pl)",

    "general.loading": "Einstellungen werden geladen…",
    "general.tabsAria": "Bereiche der Einstellungen",
    "general.tab.dictation": "Diktat",
    "general.tab.refine": "Nachbearbeitung",
    "general.tab.hotkeys": "Tastenkürzel",
    "general.tab.app": "App",
    "general.tab.keys": "API-Schlüssel",
    "general.tabDesc.dictation": "Was mit einer Aufnahme passiert und wer daraus Text macht.",
    "general.tabDesc.refine": "Optionale Textverbesserung mit eigenen Prompts je aktiver App.",
    "general.tabDesc.hotkeys": "Gelten in jeder App, solange PulseScribe läuft.",
    "general.tabDesc.app": "Updates, Anzeige, Töne, Start und Sprache.",
    "general.tabDesc.keys": "Nur auf diesem Rechner gespeichert, in ~/.pulsescribe/.env, und nur für dich lesbar.",
    "general.recordingModeTitle": "Aufnahmemodus",
    "general.recordingModeDescTranscribe": "Transkribiert Sprache mit dem unten gewählten Anbieter in Text.",
    "general.recordingModeDescAudio": "Überspringt die Transkription komplett und kopiert die Aufnahme als WAV-Datei in die Zwischenablage. Direkt per {shortcut} in KI-Chats einfügen; die temporäre Datei wird rund 5 Minuten nach dem nächsten Wechsel der Zwischenablage automatisch gelöscht.",
    "general.recordingModeDescAudioRefine": "Dein KI-Modell hört die Aufnahme und schreibt daraus den Text, der dann eingefügt wird.",
    "general.audioAutoPasteTitle": "Audiodatei automatisch einfügen",
    "general.audioAutoPasteDesc": "Sendet nach dem Kopieren automatisch {shortcut}, sodass die Audiodatei direkt in die aktive App oder den KI-Chat eingefügt wird.",
    "general.providerTitle": "Transkriptionsanbieter",
    "general.providerDesc": "Wähle Cloud-Streaming oder vollständig lokale Offline-Modelle.",
    "general.localModelTitle": "Lokales Modell",
    "general.localModelDesc": "Transkribiert auf diesem Rechner, auch ohne Internet.",
    "general.localPreviewTitle": "Live-Vorschau",
    "general.localPreviewActive": "Aktives Modell",
    "general.localPreviewStreaming": "Streaming-Modell (Nemotron)",
    "general.localPreviewOff": "Aus",
    "general.localPreviewDescActive": "Transkribiert während des Sprechens periodisch mit dem gewählten lokalen Modell — kein zweites Modell und kein zusätzlicher RAM nötig.",
    "general.localPreviewDescActiveUnsupported": "Das gewählte Modell ist für die Live-Vorschau mit aktivem Modell zu langsam. Wähle Parakeet/Whisper oder das Nemotron-Streaming-Modell.",
    "general.localPreviewDescStreaming": "Nutzt das separate Nemotron-Streaming-Modell (~1,9 GB RAM geladen). Das gewählte lokale Modell erstellt weiterhin das finale Transkript.",
    "general.localPreviewDescStreamingMissing": "Erfordert den Download von Nemotron Streaming Preview (~682 MB, ~1,9 GB RAM geladen) unter Lokale Modelle.",
    "general.localPreviewDescOff": "Kein Live-Text während der Aufnahme; das Transkript erscheint nach dem Stoppen.",
    "general.installedSuffix": " (Installiert)",
    "general.endpointUrlTitle": "Endpunkt-Basis-URL",
    "general.endpointUrlDesc": "Eigener OpenAI-kompatibler Transkriptionsserver.",
    "general.customModelTitle": "Server-Modell",
    "general.customModelDesc": "Wähle ein Modell aus /models oder gib einen eigenen Namen ein.",
    "general.customModelDefault": "Standard (whisper-1)",
    "general.customModelCustomOption": "Eigener Modellname…",
    "general.customModelPickList": "Liste ({count})",
    "general.customModelRefresh": "Aktualisieren",
    "general.customModelRefreshAria": "Modelle vom Endpunkt abrufen",
    "general.customModelLoading": "Modelle werden vom Server geladen…",
    "general.customModelLoaded": "{count} Modelle vom Server geladen — auswählen oder eigenen Namen eingeben.",
    "general.customModelLoadedOne": "1 Modell vom Server geladen — auswählen oder eigenen Namen eingeben.",
    "general.customModelEmpty": "Server hat keine Modelle gemeldet — Modellnamen manuell eingeben.",
    "general.customModelError": "Modelle konnten nicht geladen werden: {error}",
    "general.cloudModelTitle": "Cloud-Modell überschreiben",
    "general.cloudModelDesc": "Leer lassen für den Anbieter-Standard (z. B. nova-3, whisper-large-v3-turbo).",
    "general.cloudModelPlaceholder": "Standard",
    "general.liveStreamingTitle": "Live-Übertragung",
    "general.liveStreamingDesc": "Überträgt Audio live und zeigt Zwischentext im Overlay.",
    "general.warmSocketTitle": "Deepgram-Verbindung warm halten",
    "general.warmSocketDesc": "Bleibt verbunden, damit Diktate ohne Verzögerung starten.",
    "general.dictationLangTitle": "Diktiersprache",
    "general.dictationLangDesc": "Hauptsprache für die Spracherkennung oder automatische Erkennung.",

    "general.hotkeyRecord": "Aufzeichnen",
    "general.hotkeyRecordPrompt": "Tasten drücken…",
    "general.hotkeyRecordBusy": "Beende das laufende Diktat, bevor du ein Kürzel aufzeichnest.",
    "general.hotkeyRecordFnBlocked": "Fn lässt sich nur mit Eingabeüberwachung aufzeichnen (Systemeinstellungen → Datenschutz & Sicherheit).",
    "general.toggleHotkeyTitle": "Umschalt-Tastenkürzel",
    "general.toggleHotkeyDesc": "Einmal drücken zum Starten, erneut drücken zum Beenden.",
    "general.holdHotkeyTitle": "Halten-Tastenkürzel",
    "general.holdHotkeyDesc": "Zum Diktieren gedrückt halten, zum Transkribieren loslassen.",
    "general.secondaryToggleHotkeyTitle": "Sekundär: Umschalten ({mode})",
    "general.secondaryToggleHotkeyDesc": "Optionales Umschalt-Kürzel für {mode}, ohne den Hauptmodus umzustellen.",
    "general.secondaryHoldHotkeyTitle": "Sekundär: Halten ({mode})",
    "general.secondaryHoldHotkeyDesc": "Optionales Halten-Kürzel für {mode}, ohne den Hauptmodus umzustellen.",
    "common.optional": "Optional",
    "general.micTitle": "Mikrofon",
    "general.micDesc": "Eingabegerät für die Audioaufnahme.",
    "general.systemDefault": "Systemstandard",
    "general.defaultSuffix": " (Standard)",
    "general.disconnectedSuffix": " (nicht verbunden)",
    "general.overlayTitle": "Schwebendes Overlay",
    "general.overlayDesc": "Zeigt Status und Mikrofonpegel am unteren Bildschirmrand.",
    "general.soundTitle": "Ton-Feedback",
    "general.soundDesc": "Spielt dezente Signaltöne bei Start, Stopp und Abschluss.",
    "general.autoPasteTitle": "Transkript automatisch einfügen",
    "general.autoPasteDesc": "Fügt den Text automatisch per {shortcut} in die aktive App ein.",
    "general.showRtfTitle": "Transkriptionsdauer anzeigen",
    "general.showRtfDesc": "Zeigt die benötigten Sekunden in der Abschlussmeldung an.",
    "general.autostartTitle": "Bei Anmeldung starten",
    "general.autostartDesc": "Startet PulseScribe beim Anmelden automatisch im Hintergrund.",
    "general.autostartEnabled": "Autostart aktiviert",
    "general.autostartDisabled": "Autostart deaktiviert",

    "general.uiLangTitle": "Oberflächensprache",
    "general.uiLangDesc": "Für Einstellungen, Menüleiste und Overlay. Gilt sofort.",
    "general.uiLangSystem": "System ({lang})",
    "general.uiLangNameEn": "English",
    "general.uiLangNameDe": "Deutsch",
    "general.uiLangSaved": "Oberflächensprache aktualisiert",

    "general.refineToggleTitle": "Transkripte nachbearbeiten",
    "general.refineToggleDesc": "Glättet Grammatik, Füllwörter und Formatierung vor dem Einfügen.",
    "general.refineProviderTitle": "Anbieter für Nachbearbeitung",
    "general.refineProviderDefault": "Standard (Groq)",
    "general.refineModelTitle": "Modell für Nachbearbeitung",
    "general.refineModelDesc": "Optionale Vorgabe (z. B. openai/gpt-4.1-nano oder llama-3.3-70b-versatile).",
    "general.refineModelPlaceholder": "Anbieter-Standard",
    "general.refineBaseUrlTitle": "Server-URL für Nachbearbeitung",
    "general.refineBaseUrlDesc": "Basis-URL einer OpenAI-kompatiblen Chat-API inklusive /v1.",
    "general.refineServerModelDesc": "Pflichtfeld. Für Aufnahmen muss das Modell Audio annehmen.",
    "general.refineServerModelNone": "Modell wählen…",
    "general.refineServerConnected": "Verbunden, {count} Modelle verfügbar. Für Aufnahmen muss es Audio annehmen.",
    "general.refineServerConnectedOne": "Verbunden, 1 Modell verfügbar. Für Aufnahmen muss es Audio annehmen.",
    "general.refineServerError": "Verbindung fehlgeschlagen: {error}",
    "general.refineServerTest": "Verbindung testen",
    "general.refineServerTestAria": "Nachbearbeitungs-Server testen und Modelle neu laden",
    "general.refineEffortTitle": "Reasoning Effort",
    "general.refineEffortDesc": "Wie lange das Modell vor dem Schreiben nachdenkt. Höhere Stufen dauern länger, nicht jedes Modell kennt alle.",
    "general.refineEffortDefault": "Standard des Modells",
    "general.refineEffort.low": "Niedrig",
    "general.refineEffort.medium": "Mittel",
    "general.refineEffort.high": "Hoch",
    "general.refineEffort.xhigh": "Sehr hoch",
    "general.refineEffort.max": "Maximal",
    "general.audioRefineTitle": "Audio direkt an das KI-Modell senden",
    "general.audioRefineDesc": "Fällt das Modell aus, springt dein Transkriptionsanbieter ein. Gelingt auch das nicht, wird die Audiodatei kopiert. Ausgeschaltet wird immer nur die Audiodatei kopiert.",
    "general.audioRefineProviderHint": "Wähle im Reiter „Nachbearbeitung“ den Anbieter „{provider}“ und ein Modell, das Audio annimmt.",
    "general.voiceCommandsTitle": "Gesprochene Sprachbefehle",
    "general.voiceCommandsDesc": "Interpretiert gesprochene Satzzeichen und Absatzbefehle.",

    "apiKey.DEEPGRAM_API_KEY": "Deepgram-API-Schlüssel",
    "apiKey.OPENAI_API_KEY": "OpenAI-API-Schlüssel",
    "apiKey.GROQ_API_KEY": "Groq-API-Schlüssel",
    "apiKey.OPENROUTER_API_KEY": "OpenRouter-API-Schlüssel",
    "apiKey.GEMINI_API_KEY": "Gemini-API-Schlüssel",
    "apiKey.OPENAI_COMPATIBLE_API_KEY": "OpenAI-kompatibler API-Schlüssel",
    "apiKey.PULSESCRIBE_REFINE_API_KEY": "API-Schlüssel des Nachbearbeitungs-Servers",
    "apiKey.pendingRemoval": "Wird entfernt",
    "apiKey.pendingUpdate": "Wird aktualisiert",
    "apiKey.saved": "Gespeichert ({masked})",
    "apiKey.notConfigured": "Nicht konfiguriert",
    "apiKey.required": "Wird benötigt",
    "apiKey.missing": "Fehlt",
    "apiKey.noneNeeded": "Für deine Einstellungen ist hier kein Schlüssel nötig.",
    "apiKey.showMore": "Weitere Anbieter anzeigen ({count})",
    "apiKey.placeholderNew": "Neuen Schlüssel eingeben…",
    "apiKey.placeholderPaste": "Schlüssel einfügen…",
    "apiKey.markedForRemoval": "{label} zum Entfernen vorgemerkt — auf Änderungen speichern klicken",

    "settings.saved": "Einstellungen gespeichert und neu geladen",
    "settings.savedPartial": "Einstellungen gespeichert — neuere Änderungen sind noch ungespeichert",

    "models.scanning": "Lokaler Modell-Cache wird geprüft…",
    "models.slimBuild": "Slim-Build",
    "models.installed": "Installiert",
    "models.loadedInRam": "Im RAM geladen",
    "models.unloadedToast": "Lokales Modell aus dem RAM entladen",
    "models.refreshedToast": "Modell-Cache aktualisiert",
    "models.sourceHf": "Hugging-Face-Cache",
    "models.sourceLocal": "PulseScribe-Cache",
    "models.livePreview": "Live-Vorschau",
    "models.downloading": "Lade {file} ({index}/{total}) — {pct} %",
    "models.startingDownload": "Download wird gestartet…",
    "models.connecting": "Verbindung wird hergestellt…",
    "models.progressAria": "Download-Fortschritt für {name}",
    "models.cancelling": "Breche {id} ab…",
    "models.useModel": "Verwenden",
    "models.switchedToast": "Lokales Modell auf {id} umgestellt",
    "models.deleteAria": "{name} löschen",
    "models.deleteTitle": "{name} löschen?",
    "models.deleteMessage": "Entfernt die heruntergeladenen Modelldaten aus ~/.pulsescribe/models/.",
    "models.deleteConfirm": "Modell löschen",
    "models.deletedToast": "{id} gelöscht",
    "models.downloadedToast": "{name} heruntergeladen",
    "models.download": "Herunterladen",
    "models.catalogTitle": "Modellkatalog",
    "models.catalogDesc": "Bereits von Hugging Face geladene Modelle werden erkannt und nicht erneut heruntergeladen.",

    "prompts.loading": "Prompts werden geladen…",
    "prompts.contextsAria": "Prompt-Kontexte",
    "prompts.revertSection": "Abschnitt zurücksetzen",
    "prompts.editorAria": "{label}-Prompt",
    "prompts.resetTitle": "Alle Prompts zurücksetzen?",
    "prompts.resetMessage": "Entfernt eigene Anpassungen aus prompts.toml und stellt die Standard-Prompts wieder her.",
    "prompts.resetConfirm": "Auf Standard zurücksetzen",
    "prompts.resetToast": "Prompts auf Standard zurückgesetzt",
    "prompts.savedToast": "Prompts in prompts.toml gespeichert",
    "prompts.savedPartialToast": "Prompts gespeichert — neuere Änderungen sind noch ungespeichert",
    "prompts.ctx.default.label": "Standard",
    "prompts.ctx.default.desc": "Allgemeine Anweisungen, wenn kein spezifischer App-Kontext erkannt wird.",
    "prompts.ctx.email.label": "E-Mail",
    "prompts.ctx.email.desc": "Steuert Ton, Struktur und Grußformeln für diktierte E-Mails.",
    "prompts.ctx.chat.label": "Chat",
    "prompts.ctx.chat.desc": "Optimiert kurze, lockere Nachrichten für Chat-Apps und Messenger.",
    "prompts.ctx.code.label": "Code",
    "prompts.ctx.code.desc": "Steuert Formatierung und Fachbegriffe für technischen Text, Code und Commit-Nachrichten.",
    "prompts.ctx.voice_commands.label": "Sprachbefehle",
    "prompts.ctx.voice_commands.desc": "Definiert gesprochene Bearbeitungsbefehle wie Satzzeichen und Absätze.",
    "prompts.ctx.app_mappings.label": "App-Zuordnungen",
    "prompts.ctx.app_mappings.desc": "Ordnet App-Namen einem Prompt-Kontext zu, damit PulseScribe den Stil automatisch wählt.",

    "vocab.loading": "Vokabular wird geladen…",
    "vocab.count": "{count} Begriffe (lokal ≤ {local}, Deepgram ≤ {deepgram})",
    "vocab.emptyTitle": "Noch kein eigenes Vokabular",
    "vocab.emptyDesc": "Füge Namen, Fachbegriffe oder Markenschreibweisen hinzu, um die Erkennung zu verbessern.",
    "vocab.removeAria": "{term} entfernen",
    "vocab.inputAria": "Eigene Vokabularbegriffe hinzufügen",
    "vocab.inputPlaceholder": "Begriffe eingeben (kommagetrennt, z. B. PulseScribe, Deepgram, Kliebhan)…",
    "vocab.sectionTitle": "Eigene Fachbegriffe",
    "vocab.sectionDesc": "Eigennamen, Produktnamen und Fachbegriffe zur gezielten Erkennung beim Diktat.",
    "vocab.savedToast": "{count} Vokabularbegriffe gespeichert",
    "vocab.savedPartialToast": "Vokabular gespeichert — neuere Änderungen sind noch ungespeichert",

    "history.earlier": "Früher",
    "history.today": "Heute",
    "history.yesterday": "Gestern",
    "history.clearTitle": "Transkriptverlauf löschen?",
    "history.clearMessage": "Löscht alle {count} gespeicherten Transkripte dauerhaft aus history.jsonl.",
    "history.clearConfirm": "Verlauf löschen",
    "history.clearedToast": "Verlauf gelöscht",
    "history.emptyMatchTitle": "Keine passenden Transkripte",
    "history.emptyTitle": "Noch keine Transkripte",
    "history.emptyMatchDesc": "Versuche einen anderen Suchbegriff oder stelle den Filter zurück auf Alle.",
    "history.emptyDesc": "Deine letzten Diktate erscheinen hier automatisch nach der ersten Transkription.",
    "history.refinedBadge": "Bearbeitet",
    "history.showMore": "Mehr anzeigen",
    "history.showLess": "Weniger anzeigen",
    "history.copyAria": "Transkript kopieren",
    "history.copiedToast": "Transkript in die Zwischenablage kopiert",
    "history.deleteAria": "Transkript löschen",
    "history.deletedToast": "Transkript gelöscht",
    "history.entryOne": "1 Eintrag",
    "history.entryMany": "{count} Einträge",
    "history.searchPlaceholder": "Transkripte durchsuchen…",
    "history.searchAria": "Transkripte durchsuchen",
    "history.filterAria": "Verlauf filtern",
    "history.filterAll": "Alle",
    "history.filterRefined": "Bearbeitet",

    "onboarding.step.choose_goal": "1. Ziel",
    "onboarding.step.permissions": "2. Berechtigungen",
    "onboarding.step.hotkey": "3. Tastenkürzel",
    "onboarding.step.test_dictation": "4. Testen",
    "onboarding.step.cheat_sheet": "5. Fertig",
    "onboarding.goalTitle": "Wie möchtest du diktieren?",
    "onboarding.goalDesc": "Anbieter, Modell und API-Schlüssel lassen sich jederzeit unter Allgemein ändern.",
    "onboarding.choice.fast.title": "Schnell (Cloud)",
    "onboarding.choice.fast.desc": "Deepgram Live-Streaming mit geringster Latenz und sofortiger Live-Vorschau.",
    "onboarding.choice.private.title": "Privat (Offline)",
    "onboarding.choice.private.desc": "100 % lokale Transkription mit Whisper oder Parakeet — Audio verlässt dein Gerät nicht.",
    "onboarding.choice.advanced.title": "Eigene Konfiguration",
    "onboarding.choice.advanced.desc": "OpenAI, Groq oder eigener OpenAI-kompatibler Server mit KI-Nachbearbeitung.",
    "onboarding.perm.granted": "Erteilt",
    "onboarding.perm.required": "Erforderlich",
    "onboarding.perm.request": "Anfragen",
    "onboarding.perm.openSettings": "Einstellungen öffnen",
    "onboarding.perm.mic.title": "Mikrofon",
    "onboarding.perm.mic.desc": "Nimmt deine Stimme während des Diktats auf.",
    "onboarding.perm.acc.title": "Bedienungshilfen",
    "onboarding.perm.acc.desc": "Erlaubt das Einfügen von Transkripten in das aktive Fenster.",
    "onboarding.perm.input.title": "Eingabeüberwachung",
    "onboarding.perm.input.desc": "Ermöglicht globale Halten-Tastenkürzel wie Fn.",
    "onboarding.hotkeyTitle": "Wähle deine Diktat-Tastenkürzel",
    "onboarding.hotkeyInvalid": "Bitte ungültiges Tastenkürzel vor dem Fortfahren korrigieren.",
    "onboarding.testTitle": "Testdiktat ausprobieren",
    "onboarding.testDesc": "Drücke dein Tastenkürzel oder klicke unten. Test-Transkripte bleiben in diesem Feld und werden nicht eingefügt.",
    "onboarding.testStop": "Stoppen & transkribieren",
    "onboarding.testCancel": "Test abbrechen",
    "onboarding.testStart": "Testdiktat starten",
    "onboarding.readyTitle": "PulseScribe ist bereit",
    "onboarding.readyDesc": "Du kannst dieses Fenster jederzeit schließen — PulseScribe läuft in der Menüleiste (macOS) oder im Infobereich (Windows) weiter.",
    "onboarding.toggleLabel": "Umschalten: ",
    "onboarding.holdLabel": " · Halten: ",
    "onboarding.finish": "Einrichtung abschließen",
    "onboarding.completeToast": "Einrichtung abgeschlossen",

    "diag.verdictError": "Daemon meldet einen Fehler",
    "diag.verdictPerms": "Läuft mit fehlenden Berechtigungen",
    "diag.verdictOk": "PulseScribe läuft normal",
    "diag.allReady": "Alle Subsysteme bereit.",
    "diag.metricVersion": "Version",
    "diag.metricPlatform": "Plattform",
    "diag.metricProvider": "Modus",
    "diag.modeAudioClipboard": "Audio",
    "diag.metricModels": "Lokale Modelle",
    "update.title": "Software-Updates",
    "update.available": "Version v{latest} ist verfügbar (installiert: v{current}).",
    "update.upToDate": "Auf dem neuesten Stand (v{current}).",
    "update.checkPrompt": "GitHub Releases auf neuere Versionen prüfen.",
    "update.checking": "Suche nach Updates…",
    "update.downloading": "Lade PulseScribe v{latest}… {percent} %",
    "update.preparing": "Prüfe & bereite PulseScribe v{latest} vor…",
    "update.downloadingShort": "Lade Update… {percent} %",
    "update.preparingShort": "Bereite Update vor…",
    "update.automatic": "Automatische Prüfung beim Start und danach stündlich.",
    "update.lastChecked": "Letzte Prüfung: {time}.",
    "update.readyAuto": "Version v{latest} ist geprüft und bereit. PulseScribe wird beendet, aktualisiert und automatisch neu gestartet.",
    "update.readyManual": "Version v{latest} ist geprüft. Das Disk-Image wird geöffnet — ziehe PulseScribe in Programme.",
    "update.restartAndInstall": "Neustart & Update",
    "update.openInstaller": "Installer öffnen",
    "update.download": "Update laden",
    "update.openRelease": "Zum Download",
    "update.releasePage": "Release-Seite",
    "update.retry": "Erneut versuchen",
    "update.whatsNew": "Neu in v{latest}",
    "update.check": "Nach Updates suchen",
    "update.toastAvailable": "Update verfügbar",
    "update.toastUpToDate": "Auf dem neuesten Stand",
    "update.toastInstallerOpened": "Geprüfter Installer aus Downloads geöffnet",
    "update.toastRestarting": "Installiere Update und starte neu…",
    "diag.configDirTitle": "Konfigurationsordner",
    "diag.exportedBundle": "Exportiertes Diagnosepaket",
    "diag.exportedToast": "Diagnose exportiert",

    "changelog.sectionTitle": "Release-Verlauf",
    "changelog.sectionDesc": "Die letzten {count} Releases aus den integrierten Release-Notes.",
    "changelog.installedBadge": "Installiert",
    "changelog.emptyTitle": "Keine Release-Notes verfügbar",
    "changelog.emptyBody": "Für diesen Build konnten keine Release-Notes geladen werden.",

    "file.windowTitle": "Audiodatei transkribieren",
    "file.dropTitle": "Audiodatei hierher ziehen oder auswählen",
    "file.dropSubtitle": "Unterstützt OPUS, MP3, M4A, WAV, OGG, FLAC, WebM, AAC, AIFF und CAF.",
    "file.chooseButton": "Audiodatei auswählen…",
    "file.chooseAnother": "Andere Datei…",
    "file.dropReplaceHint": "Neue Datei einfach hierher ziehen",
    "file.copyButton": "Kopieren",
    "file.copiedButton": "Kopiert",
    "file.copiedToast": "Transkript in Zwischenablage kopiert",
    "file.refinedBadge": "KI",
    "file.stageDecoding": "Audiodatei wird decodiert…",
    "file.stageDownloading": "Lade {model}…",
    "file.stageTranscribing": "Transkribiere mit {model}…",
    "file.stageRefining": "Optimiere Text…",
    "file.emptyTranscript": "In dieser Audiodatei wurde keine Sprache erkannt.",
    "file.unsupportedFile": "Dateiformat ({ext}) wird nicht unterstützt. Unterstützt: OPUS, MP3, M4A, WAV, OGG, FLAC, WebM, AAC, AIFF, CAF.",
    "file.wordsChars": "{words} Wörter · {chars} Zeichen",
    "file.wordsCharsOne": "1 Wort · {chars} Zeichen",
    "file.elapsedSecs": "{secs} s",
    "file.transcriptLabel": "Transkript",
    "file.providerShort.deepgram": "Deepgram",
    "file.providerShort.openai": "OpenAI",
    "file.providerShort.groq": "Groq",
    "file.providerShort.openai_compatible": "Server",
    "file.providerShort.local": "Lokal",
  },
};

const DE_DAEMON_STATE_LABELS = {
  idle: "Bereit zum Diktieren",
  loading: "Transkription wird vorbereitet",
  listening: "Höre zu",
  recording: "Aufnahme läuft — jetzt sprechen",
  transcribing: "Transkribiere",
  refining: "Bearbeite Text",
  done: "Transkript eingefügt",
  no_speech: "Keine Sprache erkannt",
  error: "Etwas ist schiefgelaufen",
};

const DE_DAEMON_STATE_HINTS = {
  idle: "Tastenkürzel nutzen, um ein Diktat zu starten.",
  loading: "Erster Start oder Anbieterwechsel kann einen Moment dauern.",
  listening: "Jetzt sprechen oder Halten-Taste zum Abbrechen loslassen.",
  recording: "Taste loslassen oder Umschalt-Kürzel zum Beenden drücken.",
  transcribing: "PulseScribe wandelt deine Sprache in Text um.",
  refining: "PulseScribe optimiert Zeichensetzung und Formatierung.",
  done: "Bereit für das nächste Diktat.",
  no_speech: "Erneut versuchen und nach dem Signal kurz sprechen.",
  error: "Erneut versuchen oder Diagnose exportieren, falls der Fehler bestehen bleibt.",
};

const DE_ERROR_LABELS = {
  missing_api_key: "API-Schlüssel fehlt",
  busy: "PulseScribe ist beschäftigt",
  timeout: "Zeitüberschreitung bei Transkription",
  invalid_provider: "Ungültige Anbieter-Einstellung",
  input_monitoring: "Eingabeüberwachung erforderlich",
  accessibility_permission: "Bedienungshilfen erforderlich",
  microphone_permission: "Mikrofonzugriff erforderlich",
  microphone_unavailable: "Mikrofon nicht verfügbar",
  connection: "Transkriptionsdienst nicht erreichbar",
  missing_dependency: "Fehlende Abhängigkeit",
};

const DE_ERROR_HINTS = {
  missing_api_key: "Erforderlichen Schlüssel unter Allgemein eintragen und erneut versuchen.",
  busy: "Kurz warten, bis die laufende Aufgabe abgeschlossen ist.",
  timeout: "PulseScribe ist gleich wieder bereit. Bei Wiederholung Diagnose exportieren.",
  invalid_provider: "Unterstützten Anbieter in den Einstellungen auswählen.",
  input_monitoring: "Fehlende Berechtigung im Einrichtungsassistenten erteilen.",
  accessibility_permission: "Fehlende Berechtigung im Einrichtungsassistenten erteilen.",
  microphone_permission: "Mikrofonzugriff im Einrichtungsassistenten erlauben.",
  microphone_unavailable: "Mikrofonzugriff und gewähltes Eingabegerät prüfen.",
  connection: "Internetverbindung oder Anbieterstatus prüfen und erneut versuchen.",
  missing_dependency: "Fehlende Komponente installieren oder Anbieter in den Einstellungen wechseln.",
};

// Keys are `PRO_LICENSE_INVALID` / `PRO_QUOTA_EXHAUSTED` from crates/core/src/daemon_status_feedback.rs;
// the German copy mirrors `de_pro_error` in apps/desktop/src/tray.rs.
const DE_PRO_ERRORS = new Map([
  ["PulseScribe Pro license key invalid or subscription ended", {
    label: "PulseScribe-Pro-Lizenz ungültig oder Abo beendet",
    hint: "Lizenzschlüssel in den Einstellungen prüfen oder PulseScribe Pro verlängern.",
  }],
  ["PulseScribe Pro monthly quota used up", {
    label: "Monatskontingent von PulseScribe Pro aufgebraucht",
    hint: "Kontingent wird nächsten Monat zurückgesetzt. Bis dahin Anbieter wechseln.",
  }],
]);

let currentPref = "system";
let currentLang = "en";

export function normalizeUiLanguagePref(raw) {
  const lower = String(raw || "").trim().toLowerCase();
  if (lower === "de" || lower.startsWith("de-") || lower.startsWith("de_") || lower === "deutsch" || lower === "german") {
    return "de";
  }
  if (lower === "en" || lower.startsWith("en-") || lower.startsWith("en_") || lower === "english") {
    return "en";
  }
  return "system";
}

export function detectSystemLanguage() {
  const candidates = Array.isArray(navigator.languages) && navigator.languages.length > 0
    ? navigator.languages
    : [navigator.language || "en"];
  for (const locale of candidates) {
    const lower = String(locale || "").trim().toLowerCase();
    if (!lower) continue;
    if (lower === "de" || lower.startsWith("de-") || lower.startsWith("de_")) return "de";
    if (lower === "en" || lower.startsWith("en-") || lower.startsWith("en_")) return "en";
  }
  return "en";
}

export function resolveUiLanguage(pref) {
  const normalized = normalizeUiLanguagePref(pref);
  if (normalized === "de" || normalized === "en") return normalized;
  return detectSystemLanguage();
}

export function getUiLanguagePref() {
  return currentPref;
}

export function getUiLanguage() {
  return currentLang;
}

export function setUiLanguagePref(pref) {
  currentPref = normalizeUiLanguagePref(pref);
  currentLang = resolveUiLanguage(currentPref);
  document.documentElement.lang = currentLang;
  return { pref: currentPref, resolved: currentLang };
}

export function t(key, vars = null) {
  const table = STRINGS[currentLang] || STRINGS.en;
  let template = Object.prototype.hasOwnProperty.call(table, key)
    ? table[key]
    : Object.prototype.hasOwnProperty.call(STRINGS.en, key)
    ? STRINGS.en[key]
    : key;
  if (!vars) return template;
  return template.replace(/\{([a-zA-Z0-9_]+)\}/g, (_, name) =>
    vars[name] !== undefined && vars[name] !== null ? String(vars[name]) : `{${name}}`,
  );
}

export function applyStaticTranslations() {
  for (const node of document.querySelectorAll("[data-i18n]")) {
    node.textContent = t(node.dataset.i18n);
  }
  for (const node of document.querySelectorAll("[data-i18n-aria]")) {
    node.setAttribute("aria-label", t(node.dataset.i18nAria));
  }
  for (const node of document.querySelectorAll("[data-i18n-title]")) {
    node.setAttribute("title", t(node.dataset.i18nTitle));
  }
}

const DE_DELIVERY_OUTCOMES = {
  savingAudio: "Saving audio…",
  audioPastedPrefix: "Audio pasted",
  audioCopiedPrefix: "Audio copied to clipboard",
  copiedPrefix: "Copied to clipboard",
  testCompletePrefix: "Test complete",
  pasteFailedMacos: "Copied — press ⌘V",
  pasteFailedOther: "Copied — press Ctrl+V",
  audioPasteFailedMacos: "Audio copied — press ⌘V",
  audioPasteFailedOther: "Audio copied — press Ctrl+V",
  copyFailed: "Copy failed — use Copy Last Transcript",
  audioCopyFailed: "Could not copy audio file",
  audioInterrupted: "Recording interrupted — audio copied",
  pasteFailedHintDe: "Manuell einfügen oder „Letztes Transkript kopieren“ wählen.",
  audioPasteFailedHintDe: "Manuell einfügen; die Audiodatei bleibt in der Zwischenablage.",
  copyFailedHintDe: "Im Menü „Letztes Transkript kopieren“ wählen, um es erneut zu versuchen.",
  audioCopyFailedHintDe: "Erneut aufnehmen, um die Audiodatei in die Zwischenablage zu kopieren.",
  audioInterruptedHintDe:
    "Alles bis zur Unterbrechung liegt in der Zwischenablage; manuell einfügen.",
};

// Mirrors `RefineFailure` in transcript_delivery.rs and `de_refine_failure` in tray.rs.
const DE_REFINE_FAILURES = new Map([
  ["server unreachable", {
    reason: "Server nicht erreichbar",
    hint: "Netzwerkverbindung zum Nachbearbeitungs-Server prüfen.",
  }],
  ["server too slow", {
    reason: "Server zu langsam",
    hint: "Der Nachbearbeitungs-Server hat zu lange gebraucht. Später erneut versuchen.",
  }],
  ["API key rejected", {
    reason: "API-Schlüssel abgelehnt",
    hint: "Schlüssel des Nachbearbeitungs-Servers in den Einstellungen prüfen.",
  }],
  ["usage limit reached", {
    reason: "Nutzungslimit erreicht",
    hint: "Das Limit des KI-Modells ist erreicht. Später erneut versuchen.",
  }],
  ["model rejected the recording", {
    reason: "Modell lehnt Aufnahme ab",
    hint: "Modell wählen, das Audio annimmt, oder Server-URL und Reasoning Effort prüfen.",
  }],
  ["no usable answer", {
    reason: "keine brauchbare Antwort",
    hint: "Das Modell hat abgelehnt oder abgebrochen. Erneut aufnehmen.",
  }],
  ["setup incomplete", {
    reason: "Einrichtung unvollständig",
    hint: "Anbieter, Server-URL und Modell in den Einstellungen festlegen.",
  }],
  ["unexpected error", {
    reason: "unerwarteter Fehler",
    hint: "Erneut versuchen. Details stehen im Log.",
  }],
]);

function localizeDeRefineFailure(state, detail) {
  const [prefix, outcome] = state === "done"
    ? ["Transcribed without AI: ", "Ohne KI transkribiert"]
    : ["Audio copied: ", "Audio kopiert"];
  if ((state !== "done" && state !== "error") || !detail.startsWith(prefix)) return null;
  const failure = DE_REFINE_FAILURES.get(detail.slice(prefix.length));
  return failure ? { label: `${outcome}: ${failure.reason}`, hint: failure.hint } : null;
}

function localizeDeDeliveryOutcome(state, detail) {
  if (!detail) return null;
  const refineFailure = localizeDeRefineFailure(state, detail);
  if (refineFailure) return refineFailure;
  if (state === "transcribing" && detail === DE_DELIVERY_OUTCOMES.savingAudio) {
    return { label: "Speichere Audiodatei", hint: null };
  }
  if (state === "done") {
    if (detail.startsWith(DE_DELIVERY_OUTCOMES.audioPastedPrefix)) {
      return { label: "Audiodatei eingefügt", hint: null };
    }
    if (detail.startsWith(DE_DELIVERY_OUTCOMES.audioCopiedPrefix)) {
      return { label: "Audiodatei in Zwischenablage kopiert", hint: null };
    }
    if (detail.startsWith(DE_DELIVERY_OUTCOMES.copiedPrefix)) {
      return { label: "In Zwischenablage kopiert", hint: null };
    }
    if (detail.startsWith(DE_DELIVERY_OUTCOMES.testCompletePrefix)) {
      return { label: "Test abgeschlossen", hint: null };
    }
    return null;
  }
  if (state === "error") {
    if (detail === DE_DELIVERY_OUTCOMES.pasteFailedMacos) {
      return { label: "Kopiert, ⌘V drücken", hint: DE_DELIVERY_OUTCOMES.pasteFailedHintDe };
    }
    if (detail === DE_DELIVERY_OUTCOMES.pasteFailedOther) {
      return { label: "Kopiert, Strg+V drücken", hint: DE_DELIVERY_OUTCOMES.pasteFailedHintDe };
    }
    if (detail === DE_DELIVERY_OUTCOMES.audioPasteFailedMacos) {
      return {
        label: "Audio kopiert, ⌘V drücken",
        hint: DE_DELIVERY_OUTCOMES.audioPasteFailedHintDe,
      };
    }
    if (detail === DE_DELIVERY_OUTCOMES.audioPasteFailedOther) {
      return {
        label: "Audio kopiert, Strg+V drücken",
        hint: DE_DELIVERY_OUTCOMES.audioPasteFailedHintDe,
      };
    }
    if (detail === DE_DELIVERY_OUTCOMES.copyFailed) {
      return {
        label: "Kopieren fehlgeschlagen — Letztes Transkript kopieren",
        hint: DE_DELIVERY_OUTCOMES.copyFailedHintDe,
      };
    }
    if (detail === DE_DELIVERY_OUTCOMES.audioCopyFailed) {
      return {
        label: "Audiodatei konnte nicht kopiert werden",
        hint: DE_DELIVERY_OUTCOMES.audioCopyFailedHintDe,
      };
    }
    if (detail === DE_DELIVERY_OUTCOMES.audioInterrupted) {
      return {
        label: "Aufnahme unterbrochen — Audio kopiert",
        hint: DE_DELIVERY_OUTCOMES.audioInterruptedHintDe,
      };
    }
  }
  return null;
}

export function localizeDaemonStatus(app) {
  if (!app) return { label: t("common.ready"), hint: t("diag.allReady") };
  if (currentLang !== "de") {
    return {
      label: app.status_label || t("common.ready"),
      hint: app.status_hint || t("diag.allReady"),
    };
  }
  const st = app.daemon_state || "idle";
  const errCode = app.status_error?.code;
  const detail = String(app.status_detail || app.status_error?.detail || "").trim();
  const delivery = localizeDeDeliveryOutcome(st, detail) || DE_PRO_ERRORS.get(detail);

  let label = delivery?.label || (errCode && DE_ERROR_LABELS[errCode]) || null;
  if (!label && detail.startsWith("Downloading ")) {
    label = `Lade ${detail.slice("Downloading ".length)}`;
  } else if (!label && detail.startsWith("Loading ")) {
    label = `Lade ${detail.slice("Loading ".length)}`;
  }
  if (!label) {
    label = DE_DAEMON_STATE_LABELS[st] || app.status_label || t("common.ready");
  }

  const hint = delivery?.hint
    || (errCode && DE_ERROR_HINTS[errCode])
    || DE_DAEMON_STATE_HINTS[st]
    || app.status_hint
    || t("diag.allReady");

  return { label, hint };
}

// Mirrors the messages in `crates/core/src/hotkey.rs` and `commands.rs`.
const DE_HOTKEY_MESSAGES = new Map([
  ["The hotkey is empty.", "Das Kürzel ist leer."],
  ["Invalid format.", "Ungültiges Format."],
  ["Use exactly one non-modifier key.", "Neben Strg, Alt, Umschalt und Win ist nur eine Taste möglich."],
  ["Toggle and Hold can't use the same hotkey.", "Umschalten und Halten brauchen verschiedene Kürzel."],
  ["Toggle and Hold can't overlap.", "Umschalten und Halten überschneiden sich."],
  ["Hotkeys can't use the same shortcut.", "Dieses Kürzel ist schon vergeben."],
  ["Hotkeys can't overlap.", "Das Kürzel überschneidet sich mit einem anderen."],
  [
    "This hotkey needs Input Monitoring (System Settings → Privacy & Security).",
    "Dieses Kürzel braucht die Eingabeüberwachung (Systemeinstellungen → Datenschutz & Sicherheit).",
  ],
  [
    "macOS blocks this combination as a global hotkey. PulseScribe uses Input Monitoring instead.",
    "macOS sperrt diese Kombination. PulseScribe nutzt stattdessen die Eingabeüberwachung.",
  ],
  [
    "macOS blocks this combination as a global hotkey. Allow Input Monitoring or choose another hotkey.",
    "macOS sperrt diese Kombination. Erlaube die Eingabeüberwachung oder wähle ein anderes Kürzel.",
  ],
]);
const DE_HOTKEY_PATTERNS = [
  [/^Unknown (?:key|modifier): (.*)$/, "Unbekannte Taste: $1"],
  [/^Conflicts with (?:another|the other) hotkey \((.*)\)\.$/, "Überschneidet sich mit einem anderen Kürzel ($1)."],
];

export function localizeHotkeyMessage(message) {
  if (!message || currentLang !== "de") return message ?? null;
  const known = DE_HOTKEY_MESSAGES.get(message);
  if (known) return known;
  const pattern = DE_HOTKEY_PATTERNS.find(([re]) => re.test(message));
  return pattern ? message.replace(pattern[0], pattern[1]) : message;
}

export function localizePromptContext(ctx) {
  const labelKey = `prompts.ctx.${ctx.key}.label`;
  const descKey = `prompts.ctx.${ctx.key}.desc`;
  const table = STRINGS[currentLang] || STRINGS.en;
  return {
    label: Object.prototype.hasOwnProperty.call(table, labelKey) ? table[labelKey] : ctx.label,
    description: Object.prototype.hasOwnProperty.call(table, descKey) ? table[descKey] : ctx.description,
  };
}

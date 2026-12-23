import { invoke, listen } from "./api.js";
import { applyStaticTranslations, setUiLanguagePref, t } from "./i18n.js";

const state = {
  context: null,
  phase: "idle", // "idle" | "processing" | "result"
  activeRunSeq: 0,
  fileName: "",
  result: null,
  copiedTimer: null,
};

const dom = {
  shell: document.getElementById("popup-shell"),
  activeModelBadge: document.getElementById("active-model-badge"),
  refineBadge: document.getElementById("refine-badge"),
  errorBanner: document.getElementById("error-banner"),
  errorBannerText: document.getElementById("error-banner-text"),
  btnDismissError: document.getElementById("btn-dismiss-error"),
  viewDropzone: document.getElementById("view-dropzone"),
  viewProcessing: document.getElementById("view-processing"),
  viewResult: document.getElementById("view-result"),
  popupFooter: document.getElementById("popup-footer"),
  btnChooseFile: document.getElementById("btn-choose-file"),
  btnCancelFile: document.getElementById("btn-cancel-file"),
  btnAnotherFile: document.getElementById("btn-another-file"),
  btnCopyTranscript: document.getElementById("btn-copy-transcript"),
  copyBtnIcon: document.getElementById("copy-btn-icon"),
  copyBtnLabel: document.getElementById("copy-btn-label"),
  processingFileName: document.getElementById("processing-file-name"),
  processingStage: document.getElementById("processing-stage"),
  processingTrack: document.getElementById("processing-track"),
  processingFill: document.getElementById("processing-fill"),
  resultFileName: document.getElementById("result-file-name"),
  resultStats: document.getElementById("result-stats"),
  resultTextarea: document.getElementById("result-textarea"),
  resultEmpty: document.getElementById("result-empty"),
  toastStack: document.getElementById("toast-stack"),
};

function showError(message) {
  dom.errorBannerText.textContent = String(message?.message || message);
  dom.errorBanner.hidden = false;
}

function clearError() {
  dom.errorBanner.hidden = true;
  dom.errorBannerText.textContent = "";
}

function showToast(message, kind = "success") {
  const toast = document.createElement("div");
  toast.className = `toast toast-${kind}`;
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("class", "ic ic-sm");
  svg.setAttribute("aria-hidden", "true");
  const use = document.createElementNS("http://www.w3.org/2000/svg", "use");
  use.setAttribute("href", kind === "error" ? "#ic-alert" : "#ic-check");
  svg.appendChild(use);
  const label = document.createElement("span");
  label.textContent = message;
  toast.append(svg, label);
  dom.toastStack.appendChild(toast);
  setTimeout(() => toast.remove(), 2400);
}

function providerShortLabel(mode) {
  const key = `file.providerShort.${mode}`;
  const translated = t(key);
  return translated === key ? mode : translated;
}

function applyContext(ctx) {
  state.context = ctx;
  const root = document.documentElement;
  root.dataset.theme = ctx.theme || "system";
  root.dataset.accent = ctx.accent || "blue";
  setUiLanguagePref(ctx.ui_language || "system", ctx.resolved_ui_language || null);
  applyStaticTranslations(document);
  document.title = `PulseScribe — ${t("file.windowTitle")}`;

  const providerLabel = providerShortLabel(ctx.mode || "local");
  const modelLabel = ctx.model ? `${providerLabel} · ${ctx.model}` : providerLabel;
  dom.activeModelBadge.textContent = modelLabel;
  dom.activeModelBadge.title = modelLabel;
  dom.refineBadge.hidden = !ctx.refine;

  if (state.phase === "result" && state.result) {
    renderResultStats();
  }
}

function setPhase(phase) {
  state.phase = phase;
  dom.viewDropzone.hidden = phase !== "idle";
  dom.viewProcessing.hidden = phase !== "processing";
  dom.viewResult.hidden = phase !== "result";
  dom.popupFooter.hidden = phase !== "result";
}

function setProgress(label, percent = null) {
  dom.processingStage.textContent = label;
  if (typeof percent === "number" && Number.isFinite(percent)) {
    const clamped = Math.max(0, Math.min(100, Math.round(percent)));
    dom.processingTrack.classList.remove("indeterminate");
    dom.processingTrack.setAttribute("aria-valuenow", String(clamped));
    dom.processingFill.style.width = `${clamped}%`;
  } else {
    dom.processingTrack.classList.add("indeterminate");
    dom.processingTrack.removeAttribute("aria-valuenow");
    dom.processingFill.style.width = "";
  }
}

function formatProgressPayload(payload) {
  const model = state.context?.model || "";
  switch (payload?.stage) {
    case "decoding":
      return { label: t("file.stageDecoding"), percent: null };
    case "downloading_model": {
      const pct = typeof payload.percent === "number" ? payload.percent : null;
      const base = payload.detail || t("file.stageDownloading", { model: payload.model_id || model });
      return { label: base, percent: pct };
    }
    case "transcribing":
      return { label: t("file.stageTranscribing", { model }), percent: null };
    case "refining":
      return { label: t("file.stageRefining"), percent: null };
    default:
      return { label: t("file.stageTranscribing", { model }), percent: null };
  }
}

function extractFileName(filePath) {
  return String(filePath || "").split(/[\\/]/).pop() || "audio";
}

function extractExtension(filePath) {
  const name = extractFileName(filePath);
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
}

function renderResultStats() {
  const res = state.result;
  if (!res) return;
  const text = dom.resultTextarea.value;
  const trimmed = text.trim();
  const words = trimmed ? trimmed.split(/\s+/).length : 0;
  const chars = text.length;
  const countText = words === 1
    ? t("file.wordsCharsOne", { chars })
    : t("file.wordsChars", { words, chars });
  const parts = [];
  if (
    res.model &&
    (res.model !== state.context?.model || res.provider !== state.context?.mode)
  ) {
    parts.push(`${providerShortLabel(res.provider)} · ${res.model}`);
  }
  if (typeof res.elapsed_secs === "number" && res.elapsed_secs > 0) {
    parts.push(t("file.elapsedSecs", { secs: res.elapsed_secs.toLocaleString(document.documentElement.lang || "en", {
      minimumFractionDigits: 1,
      maximumFractionDigits: 1,
    }) }));
  }
  if (trimmed) parts.push(countText);
  dom.resultStats.textContent = parts.join(" · ");
}

function resetCopyButton() {
  if (state.copiedTimer) {
    clearTimeout(state.copiedTimer);
    state.copiedTimer = null;
  }
  const use = dom.copyBtnIcon.querySelector("use");
  if (use) use.setAttribute("href", "#ic-copy");
  dom.copyBtnLabel.textContent = t("file.copyButton");
}

function showResult(res) {
  state.result = res;
  resetCopyButton();
  dom.resultFileName.textContent = res.file_name || state.fileName;
  const hasText = Boolean(res.text && res.text.trim());
  dom.resultTextarea.value = res.text || "";
  dom.resultTextarea.hidden = !hasText;
  dom.resultEmpty.hidden = hasText;
  dom.btnCopyTranscript.disabled = !hasText;
  renderResultStats();
  setPhase("result");
  if (hasText) {
    dom.resultTextarea.focus();
    dom.resultTextarea.setSelectionRange(0, 0);
  }
}

async function startTranscription(filePath) {
  if (!filePath) return;
  clearError();

  const ext = extractExtension(filePath);
  const supported = state.context?.supported_extensions;
  if (ext && Array.isArray(supported) && !supported.includes(ext)) {
    showError(t("file.unsupportedFile", { ext: `.${ext}` }));
    return;
  }

  const runSeq = ++state.activeRunSeq;
  state.fileName = extractFileName(filePath);
  dom.processingFileName.textContent = state.fileName;
  setProgress(t("file.stageDecoding"), null);
  setPhase("processing");

  try {
    const res = await invoke("transcribe_audio_file", { path: filePath });
    if (runSeq !== state.activeRunSeq) return;
    if (res?.cancelled) {
      setPhase(state.result ? "result" : "idle");
      return;
    }
    showResult(res);
  } catch (err) {
    if (runSeq !== state.activeRunSeq) return;
    showError(err);
    setPhase(state.result ? "result" : "idle");
  }
}

async function pickAndTranscribe() {
  clearError();
  try {
    const picked = await invoke("pick_audio_file");
    if (picked) {
      await startTranscription(picked);
    }
  } catch (err) {
    showError(err);
  }
}

async function transcribeOpenedFile() {
  try {
    await startTranscription(await invoke("take_opened_audio_file"));
  } catch (err) {
    showError(err);
  }
}

async function cancelActiveTranscription() {
  try {
    await invoke("cancel_file_transcription");
  } catch (err) {
    showError(err);
  }
}

async function copyTranscript() {
  const text = dom.resultTextarea.value;
  if (!text.trim()) return;
  try {
    await invoke("copy_text_to_clipboard", { text });
    const use = dom.copyBtnIcon.querySelector("use");
    if (use) use.setAttribute("href", "#ic-check");
    dom.copyBtnLabel.textContent = t("file.copiedButton");
    showToast(t("file.copiedToast"), "success");
    if (state.copiedTimer) clearTimeout(state.copiedTimer);
    state.copiedTimer = setTimeout(() => resetCopyButton(), 2000);
  } catch (err) {
    showError(err);
  }
}

async function refreshContext() {
  try {
    const ctx = await invoke("get_file_transcription_context");
    applyContext(ctx);
  } catch (err) {
    showError(err);
  }
}

function wireNativeDragAndDrop() {
  const setDragging = (active) => {
    dom.shell.classList.toggle("drag-active", Boolean(active));
  };

  const webview = window.__TAURI__?.webview?.getCurrentWebview?.();
  if (webview?.onDragDropEvent) {
    webview.onDragDropEvent((event) => {
      const kind = event?.payload?.type;
      if (kind === "enter" || kind === "over") {
        setDragging(true);
      } else if (kind === "leave") {
        setDragging(false);
      } else if (kind === "drop") {
        setDragging(false);
        const first = event?.payload?.paths?.[0];
        if (first) {
          void startTranscription(first);
        }
      }
    });
    return;
  }

  // Fallback for browser preview verification and Tauri event bridge.
  listen("tauri://drag-enter", () => setDragging(true));
  listen("tauri://drag-leave", () => setDragging(false));
  listen("tauri://drag-drop", (event) => {
    setDragging(false);
    const first = event?.payload?.paths?.[0];
    if (first) {
      void startTranscription(first);
    }
  });

  window.addEventListener("dragover", (e) => {
    e.preventDefault();
    setDragging(true);
  });
  window.addEventListener("dragleave", (e) => {
    if (!e.relatedTarget) setDragging(false);
  });
  window.addEventListener("drop", (e) => {
    e.preventDefault();
    setDragging(false);
    const file = e.dataTransfer?.files?.[0];
    if (file?.name) {
      void startTranscription(file.name);
    }
  });
}

async function init() {
  dom.btnDismissError.addEventListener("click", clearError);
  dom.btnChooseFile.addEventListener("click", () => void pickAndTranscribe());
  dom.btnAnotherFile.addEventListener("click", () => void pickAndTranscribe());
  dom.btnCancelFile.addEventListener("click", () => void cancelActiveTranscription());
  dom.btnCopyTranscript.addEventListener("click", () => void copyTranscript());
  dom.resultTextarea.addEventListener("input", () => {
    dom.btnCopyTranscript.disabled = !dom.resultTextarea.value.trim();
    renderResultStats();
  });

  await listen("pulsescribe://file-transcription-progress", (event) => {
    if (state.phase !== "processing") return;
    const { label, percent } = formatProgressPayload(event?.payload);
    setProgress(label, percent);
  });

  await listen("pulsescribe://transcribe-context-changed", () => {
    void refreshContext();
  });

  await listen("pulsescribe://audio-file-opened", () => {
    void transcribeOpenedFile();
  });

  wireNativeDragAndDrop();
  await refreshContext();
  await transcribeOpenedFile();
}

void init();

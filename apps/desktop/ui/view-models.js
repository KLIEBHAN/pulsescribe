// Local models catalog view and download progress helpers.

import { invoke } from "./api.js";
import { t } from "./i18n.js";
import { STREAMING_PREVIEW_ENGINE, appCallbacks, state } from "./ui-state.js";
import {
  clearError,
  confirmAction,
  el,
  formatBytes,
  icon,
  runSafe,
  showError,
  showToast,
} from "./ui-kit.js";

export function reconcileDownloadProgress(modelsPayload) {
  const active = new Set(modelsPayload?.active_downloads || []);
  for (const id of Object.keys(state.downloadProgress)) {
    if (!active.has(id) && !state.localDownloadsInFlight.has(id)) {
      delete state.downloadProgress[id];
    }
  }
}

export function updateModelProgressInPlace(progress) {
  const metaNode = document.getElementById(`dl-meta-${progress.model_id}`);
  const barNode = document.getElementById(`dl-bar-${progress.model_id}`);
  if (!metaNode || !barNode) return false;
  const pct = progress.total_bytes
    ? Math.min(100, Math.round((progress.bytes_downloaded / progress.total_bytes) * 100))
    : 0;
  metaNode.textContent = t("models.downloading", {
    file: progress.file,
    index: progress.file_index,
    total: progress.total_files,
    pct,
  });
  barNode.value = pct;
  return true;
}

export function renderModelsView() {
  const data = state.models;
  if (!data) return el("p", { className: "muted", text: t("models.scanning") });

  const stack = el("div", { className: "page-stack" });
  const caps = data.capabilities || {};

  stack.append(
    el("section", { className: "section" }, [
      el("div", { className: "panel" }, [
        el("div", { className: "metrics-grid" }, [
          el("div", { className: "metric-cell" }, [
            el("span", { className: "metric-label", text: "whisper-rs" }),
            el("span", { className: "metric-value", text: caps.whisper_compiled ? t("common.ready") : t("models.slimBuild") }),
          ]),
          el("div", { className: "metric-cell" }, [
            el("span", { className: "metric-label", text: caps.coreml_compiled ? "CoreML / sherpa" : "sherpa-onnx" }),
            el("span", {
              className: "metric-value",
              text: caps.coreml_compiled && caps.sherpa_compiled
                ? `${t("common.ready")} (ANE)`
                : (caps.coreml_compiled || caps.sherpa_compiled)
                ? t("common.ready")
                : t("models.slimBuild"),
            }),
          ]),
          el("div", { className: "metric-cell" }, [
            el("span", { className: "metric-label", text: t("models.installed") }),
            el("span", {
              className: "metric-value tabular",
              text: `${data.models.filter((m) => m.installed).length} / ${data.models.length}`,
            }),
          ]),
          el("div", { className: "metric-cell" }, [
            el("span", { className: "metric-label", text: t("models.loadedInRam") }),
            el("span", {
              className: "metric-value metric-text",
              title: data.loaded_model_id || t("common.none"),
              text: data.loaded_model_id || t("common.none"),
            }),
          ]),
        ]),
      ]),
    ]),
  );

  const rows = data.models.map((m) => {
    const downloading = data.active_downloads.includes(m.id)
      || state.localDownloadsInFlight.has(m.id)
      || Boolean(state.downloadProgress[m.id]);
    const prog = state.downloadProgress[m.id];
    const pct = prog && prog.total_bytes
      ? Math.min(100, Math.round((prog.bytes_downloaded / prog.total_bytes) * 100))
      : 0;
    const isActive = state.settings?.mode === "local" && state.settings?.local_model === m.id;
    const isStreamingPreview = m.engine === STREAMING_PREVIEW_ENGINE;

    const sourceLabel = m.source === "hugging_face_hub_cache"
      ? t("models.sourceHf")
      : m.source === "pulse_scribe_cache"
      ? t("models.sourceLocal")
      : null;

    const copy = el("div", { className: "row-copy" }, [
      el("div", { className: "row-title" }, [
        el("span", { text: m.display_name }),
        " ",
        isActive ? el("span", { className: "badge badge-success", text: t("common.active") }) : null,
        isStreamingPreview ? el("span", { className: "badge badge-neutral", text: t("models.livePreview") }) : null,
      ]),
      el("div", { className: "row-sub tabular" }, [
        el("span", { text: `${m.id} · ${m.installed_bytes ? formatBytes(m.installed_bytes) : `~${m.approx_size_mb} MB`}` }),
        sourceLabel ? el("span", { text: ` · ${sourceLabel}` }) : null,
      ]),
    ]);

    if (downloading) {
      copy.append(
        el("div", {
          className: "meta tabular",
          id: `dl-meta-${m.id}`,
          text: prog
            ? t("models.downloading", {
                file: prog.file,
                index: prog.file_index,
                total: prog.total_files,
                pct,
              })
            : t("models.startingDownload"),
        }),
        el("progress", {
          className: "progress-bar",
          id: `dl-bar-${m.id}`,
          max: 100,
          value: pct,
          "aria-label": t("models.progressAria", { name: m.display_name }),
        }),
      );
    }

    const controls = el("div", { className: "row-ctrl" });
    if (downloading) {
      controls.append(
        el("button", {
          type: "button",
          className: "btn btn-sm btn-danger-ghost",
          text: t("common.cancel"),
          onClick: () => runSafe(async () => {
            const cancelled = await invoke("cancel_model_download", { modelId: m.id });
            delete state.downloadProgress[m.id];
            if (cancelled) {
              showToast(t("models.cancelling", { id: m.id }));
            } else {
              const models = await invoke("list_local_models");
              reconcileDownloadProgress(models);
              state.models = models;
            }
            appCallbacks.render();
          }),
        }),
      );
    } else if (m.installed) {
      if (!isStreamingPreview && !isActive) {
        controls.append(
          el("button", {
            type: "button",
            className: "btn btn-sm",
            text: t("models.useModel"),
            onClick: () => runSafe(async () => {
              state.settings = await invoke("save_settings", {
                patch: { mode: "local", local_model: m.id, api_keys: {} },
              });
              if (!state.dirtySettings) {
                state.draft = structuredClone(state.settings);
              } else if (state.draft) {
                state.draft.mode = "local";
                state.draft.local_model = m.id;
              }
              state.app = await invoke("get_app_state");
              showToast(t("models.switchedToast", { id: m.id }));
              appCallbacks.render();
            }),
          }),
        );
      }
      if (m.source === "pulse_scribe_cache") {
        controls.append(
          el("button", {
            type: "button",
            className: "btn btn-sm btn-danger-ghost",
            "aria-label": t("models.deleteAria", { name: m.display_name }),
            onClick: () => runSafe(async () => {
              const ok = await confirmAction({
                title: t("models.deleteTitle", { name: m.display_name }),
                message: t("models.deleteMessage"),
                confirmLabel: t("models.deleteConfirm"),
                destructive: true,
              });
              if (!ok) return;
              state.models = await invoke("delete_local_model", { modelId: m.id });
              showToast(t("models.deletedToast", { id: m.id }));
              appCallbacks.render();
            }),
          }, [icon("ic-trash", "ic ic-sm")]),
        );
      }
    } else {
      controls.append(
        el("button", {
          type: "button",
          className: "btn btn-sm",
          onClick: async () => {
            clearError();
            state.localDownloadsInFlight.add(m.id);
            state.downloadProgress[m.id] = {
              model_id: m.id,
              file: t("models.connecting"),
              file_index: 1,
              total_files: 1,
              bytes_downloaded: 0,
              total_bytes: 0,
            };
            appCallbacks.render();
            try {
              const models = await invoke("download_local_model", { modelId: m.id });
              state.localDownloadsInFlight.delete(m.id);
              delete state.downloadProgress[m.id];
              reconcileDownloadProgress(models);
              state.models = models;
              showToast(t("models.downloadedToast", { name: m.display_name }));
              appCallbacks.render();
            } catch (e) {
              state.localDownloadsInFlight.delete(m.id);
              delete state.downloadProgress[m.id];
              if (e) showError(e); // Empty after a cancellation.
              const models = await invoke("list_local_models").catch(() => state.models);
              reconcileDownloadProgress(models);
              state.models = models;
              appCallbacks.render();
            }
          },
        }, [icon("ic-download", "ic ic-sm"), el("span", { text: t("models.download") })]),
      );
    }

    return el("div", { className: "panel-row" }, [copy, controls]);
  });

  stack.append(
    el("section", { className: "section" }, [
      el("h2", { className: "section-title", text: t("models.catalogTitle") }),
      el("p", { className: "section-desc", text: t("models.catalogDesc") }),
      el("div", { className: "panel" }, rows),
    ]),
  );

  return stack;
}

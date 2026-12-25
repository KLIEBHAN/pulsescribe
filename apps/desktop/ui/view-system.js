// System views and controllers: App updates, Diagnostics, and Changelog.

import { FALLBACK_APP_VERSION, invoke } from "./api.js";
import { t } from "./i18n.js";
import { updateButton } from "./update-button.js";
import { UPDATE_COMMANDS, appCallbacks, dom, state } from "./ui-state.js";
import {
  appendInlineMarkdown,
  clearError,
  el,
  formatReleaseDate,
  icon,
  runSafe,
  showError,
  showToast,
} from "./ui-kit.js";

export function updateStatusText() {
  const upd = state.updateState;
  const vars = {
    latest: upd?.latest_version || "",
    current: upd?.current_version || state.app?.version || FALLBACK_APP_VERSION,
    percent: upd?.percent ?? 0,
  };
  switch (upd?.status) {
    case "checking": return t("update.checking");
    case "downloading": return t("update.downloading", vars);
    case "preparing": return t("update.preparing", vars);
    case "ready": return t(upd.automatic ? "update.readyAuto" : "update.readyManual", vars);
    case "available": return t("update.available", vars);
    case "error":
      if (upd.manual && upd.error) return upd.error;
      break;
    case "idle":
      if (upd.latest_version) return t("update.upToDate", vars);
      break;
  }
  return t("update.checkPrompt");
}

export function lastUpdateCheckText() {
  const checkedAt = state.updateState?.checked_at_ms;
  if (!checkedAt) return "";
  const locale = (typeof document !== "undefined" && document.documentElement?.lang === "de")
    ? "de-DE"
    : "en-US";
  const time = new Date(checkedAt).toLocaleString(locale, { dateStyle: "medium", timeStyle: "short" });
  return t("update.lastChecked", { time });
}

export function updatePanelRows() {
  const upd = state.updateState;
  const button = updateButton(upd);
  const downloading = upd?.status === "downloading" || upd?.status === "preparing";
  const offered = upd?.status === "available" || upd?.status === "ready";

  const copy = [
    el("div", { className: "row-title", text: t("update.title") }),
    el("div", { className: "row-sub", id: "update-status-text", text: updateStatusText() }),
  ];
  if (downloading) {
    copy.push(el("progress", {
      className: "progress-bar",
      id: "update-progress-bar",
      "aria-label": t("update.title"),
      max: "100",
      value: upd.percent ?? 0,
    }));
  } else {
    const schedule = upd?.can_install_in_app && !offered ? t("update.automatic") : "";
    copy.push(el("div", { className: "row-sub", text: `${schedule} ${lastUpdateCheckText()}`.trim() }));
  }

  const rows = [
    el("div", { className: "panel-row" }, [
      el("div", { className: "row-copy" }, copy),
      el("div", { className: "row-ctrl" }, [
        offered && button.action !== "open_release"
          ? el("button", {
              type: "button",
              className: "btn btn-sm",
              text: t("update.releasePage"),
              onClick: () => runSafe(() => runUpdateAction("open_release")),
            })
          : null,
        el("button", {
          type: "button",
          className: button.primary ? "btn btn-sm btn-primary" : "btn btn-sm",
          disabled: !button.action,
          text: t(button.label, button.vars),
          onClick: () => runSafe(() => runUpdateAction(button.action)),
        }),
      ]),
    ]),
  ];
  if (upd?.release_notes && (offered || downloading)) {
    rows.push(
      el("details", { className: "panel-details" }, [
        el("summary", {}, [
          el("div", { className: "row-title", text: t("update.whatsNew", { latest: upd.latest_version }) }),
          icon("ic-chevron-right", "ic chev"),
        ]),
        el("div", { className: "details-body" }, [
          el("pre", { className: "code-pre", text: upd.release_notes }),
        ]),
      ]),
    );
  }
  return rows;
}

export function renderUpdateButton() {
  const button = updateButton(state.updateState);
  dom.btnUpdate.className = button.primary ? "btn btn-primary" : "btn";
  dom.btnUpdate.disabled = !button.action;
  dom.btnUpdate.title = updateStatusText();
  dom.btnUpdate.replaceChildren(
    icon(button.icon, "ic ic-sm"),
    el("span", { className: "nav-label", text: t(button.label, button.vars) }),
  );
}

// Every progress step arrives here, so a running download only changes its text and bar.
export function applyUpdateState(next) {
  const sameDownload = next.status === "downloading" && state.updateState?.status === "downloading";
  state.updateState = next;
  renderUpdateButton();
  const bar = document.getElementById("update-progress-bar");
  if (sameDownload && bar) {
    bar.value = next.percent ?? 0;
    document.getElementById("update-status-text").textContent = updateStatusText();
    return;
  }
  document.getElementById("update-panel")?.replaceChildren(...updatePanelRows());
}

export async function runUpdateAction(action) {
  clearError();
  if (action === "open_release") {
    await invoke("open_release_url", { url: state.updateState.release_url });
    return;
  }
  if (action === "install" && !(await appCallbacks.confirmUnsavedChanges())) return; // The restart would lose them.
  const next = await invoke(UPDATE_COMMANDS[action]);
  applyUpdateState(next);
  if (next.status === "error" && next.error) {
    showError(next.error);
  } else if (action === "install") {
    showToast(t(next.automatic ? "update.toastRestarting" : "update.toastInstallerOpened"));
  } else if (action === "check") {
    if (next.status === "idle") showToast(t("update.toastUpToDate"));
    else if (next.status === "available" || next.status === "ready") showToast(t("update.toastAvailable"));
  }
}

export function renderDiagnosticsView() {
  const stack = el("div", { className: "page-stack" });
  const app = state.app || {};
  const perms = state.permissions || { microphone: "unknown", accessibility: false, input_monitoring: false };
  const isError = app.daemon_state === "error";
  const missingPerms = perms.microphone !== "authorized" || !perms.accessibility || !perms.input_monitoring;

  const verdictCls = isError ? "error" : missingPerms ? "warn" : "";
  const verdictText = isError
    ? t("diag.verdictError")
    : missingPerms
    ? t("diag.verdictPerms")
    : t("diag.verdictOk");

  stack.append(
    el("div", { className: "verdict" }, [
      el("span", { className: `verdict-icon ${verdictCls}` }, [
        icon(isError ? "ic-alert" : missingPerms ? "ic-shield" : "ic-check"),
      ]),
      el("div", {}, [
        el("h2", { className: "verdict-title", text: verdictText }),
        el("div", { className: "meta", text: app.status_hint || t("diag.allReady") }),
      ]),
    ]),
  );

  stack.append(
    el("div", { className: "panel" }, [
      el("div", { className: "metrics-grid" }, [
        el("div", { className: "metric-cell" }, [
          el("span", { className: "metric-label", text: t("diag.metricVersion") }),
          el("span", { className: "metric-value tabular", text: `v${app.version || FALLBACK_APP_VERSION}` }),
        ]),
        el("div", { className: "metric-cell" }, [
          el("span", { className: "metric-label", text: t("diag.metricPlatform") }),
          el("span", { className: "metric-value", text: (app.platform || "desktop").toUpperCase() }),
        ]),
        el("div", { className: "metric-cell" }, [
          el("span", { className: "metric-label", text: t("diag.metricProvider") }),
          el("span", {
            className: "metric-value metric-text",
            text: app.recording_mode === "audio_clipboard"
              ? t("diag.modeAudioClipboard")
              : (app.mode || "deepgram"),
          }),
        ]),
        el("div", { className: "metric-cell" }, [
          el("span", { className: "metric-label", text: t("diag.metricModels") }),
          el("span", {
            className: "metric-value tabular",
            text: String((state.models?.models || []).filter((m) => m.installed).length),
          }),
        ]),
      ]),
    ]),
  );

  stack.append(
    el("div", { className: "panel" }, [
      el("div", { className: "panel-row" }, [
        el("div", { className: "row-copy" }, [
          el("div", { className: "row-title", text: t("diag.configDirTitle") }),
          el("div", { className: "row-sub mono", text: app.config_dir || "~/.pulsescribe" }),
        ]),
        el("div", { className: "row-ctrl" }, [
          el("button", {
            type: "button",
            className: "btn btn-sm",
            text: t("common.open"),
            onClick: () => runSafe(() => invoke("open_config_dir")),
          }),
        ]),
      ]),
    ]),
  );

  if (state.diagnostics) {
    stack.append(
      el("div", { className: "panel" }, [
        el("details", { className: "panel-details", open: true }, [
          el("summary", {}, [
            el("div", {}, [
              el("div", { className: "row-title", text: t("diag.exportedBundle") }),
              el("div", { className: "row-sub mono", text: state.diagnostics.path }),
            ]),
            icon("ic-chevron-right", "ic chev"),
          ]),
          el("div", { className: "details-body" }, [
            el("pre", { className: "code-pre", text: state.diagnostics.preview }),
          ]),
        ]),
      ]),
    );
  }

  return stack;
}

export function renderChangelogView() {
  const stack = el("div", { className: "page-stack" });
  const entries = Array.isArray(state.changelog) ? state.changelog : [];
  const currentVersion = String(state.app?.version || "").replace(/^v/i, "");

  if (entries.length === 0) {
    stack.append(
      el("div", { className: "panel" }, [
        el("div", { className: "empty-state" }, [
          icon("ic-file-text", "ic"),
          el("h3", { text: t("changelog.emptyTitle") }),
          el("p", { text: t("changelog.emptyBody") }),
        ]),
      ]),
    );
    return stack;
  }

  const releaseRows = entries.map((entry, idx) => {
    const isInstalled = currentVersion !== "" && entry.version === currentVersion;
    const versionBadge = el("span", {
      className: "changelog-version mono tabular",
      text: `v${entry.version}`,
    });
    const badges = [versionBadge];
    if (isInstalled) {
      badges.push(el("span", {
        className: "badge badge-success",
        text: t("changelog.installedBadge"),
      }));
    }

    const changeNodes = (entry.changes || []).map((change) => {
      const li = el("li", { className: "changelog-item" });
      if (change.title) {
        const titleSpan = el("strong", { className: "changelog-item-title" });
        appendInlineMarkdown(titleSpan, change.title);
        li.append(titleSpan);
        li.append(document.createTextNode(" — "));
      }
      appendInlineMarkdown(li, change.body);
      return li;
    });

    const bodyChildren = [];
    if (changeNodes.length > 0) {
      bodyChildren.push(el("ul", { className: "changelog-items" }, changeNodes));
    }
    if (entry.note) {
      const noteEl = el("p", { className: "changelog-note" });
      appendInlineMarkdown(noteEl, entry.note);
      bodyChildren.push(noteEl);
    }

    return el("details", {
      className: "panel-details changelog-release",
      open: idx < 3,
    }, [
      el("summary", { className: "changelog-summary" }, [
        el("div", { className: "changelog-head" }, [
          el("div", { className: "changelog-badges" }, badges),
          el("div", { className: "changelog-title", text: entry.summary || `v${entry.version}` }),
        ]),
        el("div", { className: "changelog-meta" }, [
          entry.date ? el("time", {
            className: "changelog-date tabular",
            datetime: entry.date,
            text: formatReleaseDate(entry.date),
          }) : null,
          icon("ic-chevron-right", "ic chev"),
        ]),
      ]),
      el("div", { className: "details-body changelog-body" }, bodyChildren),
    ]);
  });

  stack.append(
    el("section", { className: "section" }, [
      el("div", { className: "section-head" }, [
        el("h2", { className: "section-title", text: t("changelog.sectionTitle") }),
      ]),
      el("p", { className: "section-desc", text: t("changelog.sectionDesc", { count: entries.length }) }),
      el("div", { className: "panel" }, releaseRows),
    ]),
  );

  return stack;
}

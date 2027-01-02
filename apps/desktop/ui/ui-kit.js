// DOM creation, notification, dialog, theme, and formatting primitives for the Settings UI.

import { localizeFileError, t } from "./i18n.js";
import { dom, state } from "./ui-state.js";

export function el(tag, attrs = {}, children = []) {
  const node = document.createElement(tag);
  for (const [key, val] of Object.entries(attrs)) {
    if (val === undefined || val === null || val === false) continue;
    if (key === "className") node.className = val;
    else if (key === "text") node.textContent = val;
    else if (key === "dataset") Object.assign(node.dataset, val);
    else if (key === "value" && (tag === "input" || tag === "textarea" || tag === "select" || tag === "progress")) {
      node.value = val;
    } else if (key.startsWith("on") && typeof val === "function") {
      node.addEventListener(key.slice(2).toLowerCase(), val);
    } else if (val === true) {
      node.setAttribute(key, "");
    } else {
      node.setAttribute(key, String(val));
    }
  }
  for (const child of Array.isArray(children) ? children : [children]) {
    if (child === null || child === undefined || child === false) continue;
    node.append(typeof child === "string" ? document.createTextNode(child) : child);
  }
  return node;
}

export function icon(id, cls = "ic") {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("class", cls);
  svg.setAttribute("aria-hidden", "true");
  const use = document.createElementNS("http://www.w3.org/2000/svg", "use");
  use.setAttribute("href", `#${id}`);
  svg.appendChild(use);
  return svg;
}

export function makeSwitch(checked, label, onToggle) {
  const btn = el("button", {
    type: "button",
    className: "switch",
    role: "switch",
    "aria-checked": checked ? "true" : "false",
    "aria-label": label,
    onClick: () => {
      const next = btn.getAttribute("aria-checked") !== "true";
      btn.setAttribute("aria-checked", next ? "true" : "false");
      onToggle(next);
    },
  });
  return btn;
}

// Tab buttons with arrow-key navigation. `items`: `{ id, label, badge?, attrs? }`.
export function renderTabBar({ idPrefix, ariaLabel, items, selected, panelId, onSelect }) {
  const bar = el("div", {
    className: "tab-bar",
    role: "tablist",
    "aria-label": ariaLabel,
    onKeydown: (e) => {
      if (e.key !== "ArrowRight" && e.key !== "ArrowLeft") return;
      e.preventDefault();
      const tabs = [...bar.children].filter((tab) => !tab.hidden);
      const idx = tabs.findIndex((tab) => tab.getAttribute("aria-selected") === "true");
      const step = e.key === "ArrowRight" ? 1 : -1;
      tabs[(idx + step + tabs.length) % tabs.length].click();
    },
  }, items.map((item) => el("button", {
    type: "button",
    role: "tab",
    id: `${idPrefix}-${item.id}`,
    tabindex: item.id === selected ? "0" : "-1",
    className: `tab-btn${item.id === selected ? " active" : ""}`,
    "aria-selected": item.id === selected ? "true" : "false",
    "aria-controls": panelId(item.id),
    onClick: () => onSelect(item.id),
    ...item.attrs,
  }, [el("span", { text: item.label }), item.badge ?? null])));
  return bar;
}

export function showError(message) {
  dom.errorBannerText.textContent = localizeFileError(String(message?.message || message));
  dom.errorBanner.hidden = false;
}

export function clearError() {
  dom.errorBanner.hidden = true;
  dom.errorBannerText.textContent = "";
}

export function showToast(message, kind = "success") {
  const toast = el("div", { className: `toast toast-${kind}` }, [
    icon(kind === "error" ? "ic-alert" : "ic-check", "ic ic-sm"),
    el("span", { text: message }),
  ]);
  dom.toastStack.appendChild(toast);
  setTimeout(() => toast.remove(), 2800);
}

export async function runSafe(fn) {
  try {
    return await fn();
  } catch (err) {
    showError(err);
    return undefined;
  }
}

// Resolves to true, false, or "discard" when the optional third button was used.
export function confirmAction({
  title,
  message,
  confirmLabel = t("common.confirm"),
  discardLabel = null,
  destructive = false,
}) {
  return new Promise((resolve) => {
    dom.confirmTitle.textContent = title;
    dom.confirmMessage.textContent = message;
    dom.confirmOk.textContent = confirmLabel;
    dom.confirmOk.className = destructive ? "btn btn-danger" : "btn btn-primary";
    dom.confirmDiscard.hidden = !discardLabel;
    dom.confirmDiscard.textContent = discardLabel ?? "";

    const cleanup = (accepted) => {
      dom.confirmDialog.removeEventListener("close", onClose);
      dom.confirmDialog.removeEventListener("cancel", onDialogCancel);
      dom.confirmOk.removeEventListener("click", onOk);
      dom.confirmCancel.removeEventListener("click", onCancel);
      dom.confirmDiscard.removeEventListener("click", onDiscard);
      resolve(accepted);
    };
    const onOk = () => dom.confirmDialog.close("ok");
    const onCancel = () => dom.confirmDialog.close("cancel");
    const onDiscard = () => dom.confirmDialog.close("discard");
    const onDialogCancel = () => { dom.confirmDialog.returnValue = "cancel"; };
    const onClose = () => {
      const { returnValue } = dom.confirmDialog;
      cleanup(returnValue === "discard" ? "discard" : returnValue === "ok");
    };

    dom.confirmDialog.returnValue = "cancel";
    dom.confirmOk.addEventListener("click", onOk);
    dom.confirmCancel.addEventListener("click", onCancel);
    dom.confirmDiscard.addEventListener("click", onDiscard);
    dom.confirmDialog.addEventListener("cancel", onDialogCancel);
    dom.confirmDialog.addEventListener("close", onClose);
    dom.confirmDialog.showModal();
    if (destructive) {
      dom.confirmDialog.focus();
    } else {
      dom.confirmOk.focus();
    }
  });
}

export function applyThemePref(pref) {
  state.themePref = pref;
  document.documentElement.dataset.theme = pref.theme;
  document.documentElement.dataset.accent = pref.accent;
  for (const btn of document.querySelectorAll("[data-theme-choice]")) {
    const active = btn.dataset.themeChoice === pref.theme;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", active ? "true" : "false");
  }
  for (const btn of document.querySelectorAll("[data-accent-choice]")) {
    const active = btn.dataset.accentChoice === pref.accent;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", active ? "true" : "false");
  }
}

export function formatBytes(bytes) {
  if (!bytes || bytes <= 0) return "0 MB";
  const mb = bytes / (1024 * 1024);
  return mb >= 1024 ? `${(mb / 1024).toFixed(2)} GB` : `${Math.round(mb)} MB`;
}

export function localDateKey(date) {
  const pad = (n) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

export function formatDayHeading(isoTimestamp) {
  const datePart = (isoTimestamp || "").slice(0, 10);
  if (!datePart) return t("history.earlier");
  const now = new Date();
  const today = localDateKey(now);
  const yesterday = localDateKey(new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1));
  if (datePart === today) return t("history.today");
  if (datePart === yesterday) return t("history.yesterday");
  return datePart;
}

export function formatTimeOnly(isoTimestamp) {
  return (isoTimestamp || "").slice(11, 16) || "--:--";
}

export function formatReleaseDate(isoDate) {
  if (!isoDate) return "";
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(isoDate.trim());
  if (!match) return isoDate;
  const dt = new Date(Date.UTC(Number(match[1]), Number(match[2]) - 1, Number(match[3])));
  if (Number.isNaN(dt.getTime())) return isoDate;
  const locale = (typeof document !== "undefined" && document.documentElement?.lang === "de")
    ? "de-DE"
    : "en-US";
  try {
    return new Intl.DateTimeFormat(locale, {
      year: "numeric",
      month: "short",
      day: "numeric",
      timeZone: "UTC",
    }).format(dt);
  } catch {
    return isoDate;
  }
}

export function appendInlineMarkdown(parent, text) {
  if (!text) return;
  const pattern = /(\*\*[^*]+\*\*|`[^`]+`)/g;
  let lastIndex = 0;
  let match;
  while ((match = pattern.exec(text)) !== null) {
    if (match.index > lastIndex) {
      parent.append(document.createTextNode(text.slice(lastIndex, match.index)));
    }
    const token = match[0];
    if (token.startsWith("**") && token.endsWith("**")) {
      parent.append(el("strong", { text: token.slice(2, -2) }));
    } else if (token.startsWith("`") && token.endsWith("`")) {
      parent.append(el("code", { className: "inline-code", text: token.slice(1, -1) }));
    }
    lastIndex = pattern.lastIndex;
  }
  if (lastIndex < text.length) {
    parent.append(document.createTextNode(text.slice(lastIndex)));
  }
}

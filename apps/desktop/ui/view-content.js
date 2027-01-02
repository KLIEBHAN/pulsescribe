// Content views: Prompts, Vocabulary, and History.

import { invoke } from "./api.js";
import { localizePromptContext, t } from "./i18n.js";
import { appCallbacks, state } from "./ui-state.js";
import {
  clearError,
  el,
  formatDayHeading,
  formatTimeOnly,
  icon,
  renderTabBar,
  runSafe,
  showToast,
} from "./ui-kit.js";

function renderFileProblem(file, problem) {
  if (!problem) return null;
  return el("div", { className: "notice", role: "alert" }, [
    icon("ic-alert"),
    el("div", { className: "row-copy" }, [
      el("div", { className: "row-title", text: t(`fileProblem.${problem.kind}`, { file, ...problem }) }),
      el("div", {
        className: "row-sub",
        text: t(problem.kind === "unreadable" ? "fileProblem.blocked" : "fileProblem.backup", {
          backup: file.replace(".", ".backup-*."),
        }),
      }),
    ]),
    el("button", {
      type: "button",
      className: "btn",
      onClick: () => runSafe(() => invoke("open_config_dir")),
    }, [icon("ic-folder", "ic ic-sm"), el("span", { text: t("action.configFolder") })]),
  ]);
}

// Takes over the loaded prompts. Only edited sections keep their draft, because the other drafts
// are defaults if the file was damaged and has been repaired since. All drafts stay if it is
// damaged now; `editedFrom` then remembers what they were edited from until it is repaired.
export function adoptPrompts(prompts) {
  const drafts = { ...prompts.drafts };
  let editedFrom = null;
  if (state.dirtyPrompts && state.prompts) {
    const before = state.prompts.editedFrom ?? state.prompts.drafts;
    for (const [key, draft] of Object.entries(state.promptDrafts)) {
      if (prompts.problem || draft !== before[key]) drafts[key] = draft;
    }
    if (prompts.problem) editedFrom = before;
  }
  state.prompts = { ...prompts, editedFrom };
  state.promptDrafts = drafts;
}

// Takes over the loaded keywords and applies the unsaved additions and removals to them.
// The edited list stays if the file is damaged now; for `editedFrom` see `adoptPrompts`.
export function adoptVocabulary(vocabulary) {
  let { keywords } = vocabulary;
  let editedFrom = null;
  if (state.dirtyVocab && state.vocabulary) {
    const before = state.vocabulary.editedFrom ?? state.vocabulary.keywords;
    if (vocabulary.problem) {
      keywords = state.vocabKeywords;
      editedFrom = before;
    } else {
      const edited = state.vocabKeywords;
      const added = edited.filter((term) => !before.includes(term) && !keywords.includes(term));
      keywords = keywords
        .filter((term) => edited.includes(term) || !before.includes(term))
        .concat(added);
    }
  }
  state.vocabulary = { ...vocabulary, editedFrom };
  state.vocabKeywords = [...keywords];
}

export function setPromptDraft(key, value) {
  state.promptDrafts[key] = value;
  state.promptsRev += 1;
  state.dirtyPrompts = true;
  appCallbacks.updateDirtyBar();
}

export function discardPrompts() {
  state.prompts.editedFrom = null;
  state.promptDrafts = { ...state.prompts.drafts };
  state.promptsRev += 1;
  state.dirtyPrompts = false;
}

export async function savePromptsAction() {
  clearError();
  await runSafe(async () => {
    // The user may have repaired the file while its defaults were shown.
    if (state.prompts.problem) {
      adoptPrompts(await invoke("get_prompts"));
      appCallbacks.render();
    }
    const saveRev = state.promptsRev;
    const submittedDrafts = { ...state.promptDrafts };
    const saved = await invoke("save_prompts", { drafts: submittedDrafts });
    state.prompts = saved;
    if (state.promptsRev === saveRev) {
      state.promptDrafts = { ...saved.drafts };
      state.dirtyPrompts = false;
      showToast(t("prompts.savedToast"));
      appCallbacks.render();
    } else {
      state.dirtyPrompts = true;
      appCallbacks.updateDirtyBar();
      showToast(t("prompts.savedPartialToast"));
    }
  });
}

export function renderPromptsView() {
  const data = state.prompts;
  if (!data) return el("p", { className: "muted", text: t("prompts.loading") });

  const currentCtx = data.contexts.find((c) => c.key === state.activePromptTab) || data.contexts[0];
  const currentLoc = localizePromptContext(currentCtx);
  const defaultVal = data.defaults[currentCtx.key] ?? "";
  const isModified = (key) => (state.promptDrafts[key] ?? "") !== (data.defaults[key] ?? "");

  const switchPromptTab = (key) => {
    state.activePromptTab = key;
    appCallbacks.render();
    document.getElementById(`prompt-tab-${key}`)?.focus();
  };

  const renderTabs = () => renderTabBar({
    idPrefix: "prompt-tab",
    ariaLabel: t("prompts.contextsAria"),
    selected: currentCtx.key,
    panelId: () => "prompt-tabpanel",
    onSelect: switchPromptTab,
    items: data.contexts.map((ctx) => ({
      id: ctx.key,
      label: localizePromptContext(ctx).label,
      badge: isModified(ctx.key)
        ? el("span", { className: "badge badge-warning", text: t("common.custom") })
        : null,
    })),
  });
  const renderHeadStatus = () => isModified(currentCtx.key)
    ? el("button", {
        type: "button",
        className: "btn btn-sm btn-ghost",
        id: "prompt-head-status",
        text: t("prompts.revertSection"),
        onClick: () => {
          setPromptDraft(currentCtx.key, defaultVal);
          appCallbacks.render();
        },
      })
    : el("span", {
        className: "badge badge-neutral",
        id: "prompt-head-status",
        text: t("common.default"),
      });

  return el("div", { className: "page-stack fill-page" }, [
    renderFileProblem("prompts.toml", data.problem),
    el("section", { className: "section" }, [
      renderTabs(),
      el("div", {
        className: "panel",
        id: "prompt-tabpanel",
        role: "tabpanel",
        "aria-labelledby": `prompt-tab-${currentCtx.key}`,
      }, [
        el("div", { className: "panel-row stack" }, [
          el("div", { className: "section-head" }, [
            el("div", { className: "row-title", text: currentLoc.label }),
            renderHeadStatus(),
          ]),
          el("p", { className: "section-desc", text: currentLoc.description }),
          el("textarea", {
            className: "textarea",
            id: "prompt-editor",
            "aria-label": t("prompts.editorAria", { label: currentLoc.label }),
            value: state.promptDrafts[currentCtx.key] ?? "",
            onInput: (e) => {
              const wasModified = isModified(currentCtx.key);
              setPromptDraft(currentCtx.key, e.target.value);
              if (isModified(currentCtx.key) === wasModified) return;
              document.querySelector(".tab-bar")?.replaceWith(renderTabs());
              document.getElementById("prompt-head-status")?.replaceWith(renderHeadStatus());
            },
          }),
        ]),
      ]),
    ]),
  ]);
}

export function markVocabularyChanged() {
  state.vocabRev += 1;
  state.dirtyVocab = true;
  appCallbacks.updateDirtyBar();
}

export function discardVocabulary() {
  state.vocabulary.editedFrom = null;
  state.vocabKeywords = [...state.vocabulary.keywords];
  state.vocabRev += 1;
  state.dirtyVocab = false;
}

export async function saveVocabularyAction() {
  clearError();
  await runSafe(async () => {
    // The user may have repaired the file while an empty list was shown.
    if (state.vocabulary.problem) {
      adoptVocabulary(await invoke("get_vocabulary"));
      appCallbacks.render();
    }
    const saveRev = state.vocabRev;
    const submittedText = state.vocabKeywords.join("\n");
    const saved = await invoke("save_vocabulary", { rawText: submittedText });
    state.vocabulary = saved;
    if (state.vocabRev === saveRev) {
      state.vocabKeywords = [...saved.keywords];
      state.dirtyVocab = false;
      showToast(t("vocab.savedToast", { count: state.vocabKeywords.length }));
      appCallbacks.render();
    } else {
      state.dirtyVocab = true;
      appCallbacks.updateDirtyBar();
      showToast(t("vocab.savedPartialToast"));
    }
  });
}

export function renderVocabularyView() {
  const data = state.vocabulary;
  if (!data) return el("p", { className: "muted", text: t("vocab.loading") });

  const countBadge = el("span", { className: "badge tabular" });
  const chipsHost = el("div", { className: "panel-row stack" });

  const refreshVocabDom = () => {
    const count = state.vocabKeywords.length;
    const overLocal = count > data.local_limit;
    const overDeepgram = count > data.deepgram_limit;
    countBadge.className = `badge tabular ${overDeepgram ? "badge-error" : overLocal ? "badge-warning" : "badge-neutral"}`;
    countBadge.textContent = t("vocab.count", {
      count,
      local: data.local_limit,
      deepgram: data.deepgram_limit,
    });

    if (count === 0) {
      chipsHost.replaceChildren(
        el("div", { className: "empty-state" }, [
          icon("ic-book"),
          el("h3", { text: t("vocab.emptyTitle") }),
          el("p", { text: t("vocab.emptyDesc") }),
        ]),
      );
    } else {
      chipsHost.replaceChildren(
        el("div", { className: "chip-list" }, state.vocabKeywords.map((kw, idx) =>
          el("span", { className: "chip" }, [
            el("span", { text: kw }),
            el("button", {
              type: "button",
              className: "chip-remove",
              "aria-label": t("vocab.removeAria", { term: kw }),
              onClick: () => {
                state.vocabKeywords.splice(idx, 1);
                markVocabularyChanged();
                refreshVocabDom();
              },
            }, [icon("ic-x", "ic ic-sm")]),
          ]),
        )),
      );
    }
  };

  const addInput = el("input", {
    className: "input input-wide",
    id: "vocab-add-input",
    type: "text",
    "aria-label": t("vocab.inputAria"),
    placeholder: t("vocab.inputPlaceholder"),
    onKeydown: (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        addTermsFromInput();
      }
    },
  });

  const addTermsFromInput = () => {
    const raw = addInput.value.trim();
    if (!raw) return;
    const incoming = raw.split(/[\n,]+/).map((s) => s.trim()).filter(Boolean);
    const seen = new Set(state.vocabKeywords.map((k) => k.toLowerCase()));
    let changed = false;
    for (const term of incoming) {
      if (!seen.has(term.toLowerCase())) {
        state.vocabKeywords.push(term);
        seen.add(term.toLowerCase());
        changed = true;
      }
    }
    if (changed) markVocabularyChanged();
    addInput.value = "";
    refreshVocabDom();
    addInput.focus();
  };

  refreshVocabDom();

  return el("div", { className: "page-stack" }, [
    renderFileProblem("vocabulary.json", data.problem),
    el("section", { className: "section" }, [
      el("div", { className: "section-head" }, [
        el("h2", { className: "section-title", text: t("vocab.sectionTitle") }),
        countBadge,
      ]),
      el("p", { className: "section-desc", text: t("vocab.sectionDesc") }),
      el("div", { className: "panel" }, [
        el("div", { className: "panel-row" }, [
          addInput,
          el("button", {
            type: "button",
            className: "btn",
            onClick: addTermsFromInput,
          }, [icon("ic-plus", "ic ic-sm"), el("span", { text: t("common.add") })]),
        ]),
        chipsHost,
      ]),
    ]),
  ]);
}

export function renderHistoryList(container) {
  const q = state.historyQuery.trim().toLowerCase();
  const filtered = state.history.filter((entry) => {
    if (state.historyFilter === "refined" && !entry.refined) return false;
    if (!q) return true;
    return (entry.text || "").toLowerCase().includes(q)
      || (entry.app || "").toLowerCase().includes(q)
      || (entry.mode || "").toLowerCase().includes(q);
  });

  if (filtered.length === 0) {
    const hasEntries = state.history.length > 0;
    container.replaceChildren(
      el("div", { className: "panel" }, [
        el("div", { className: "empty-state" }, [
          icon("ic-clock"),
          el("h3", { text: t(hasEntries ? "history.emptyMatchTitle" : "history.emptyTitle") }),
          el("p", { text: t(hasEntries ? "history.emptyMatchDesc" : "history.emptyDesc") }),
        ]),
      ]),
    );
    return;
  }

  const groups = new Map();
  for (const item of filtered) {
    const day = formatDayHeading(item.timestamp);
    if (!groups.has(day)) groups.set(day, []);
    groups.get(day).push(item);
  }

  const sections = [];
  for (const [day, items] of groups.entries()) {
    const rows = items.map((entry) => {
      const mode = entry.mode === "audio_clipboard"
        ? t("recordingMode.short.audio_clipboard")
        : entry.mode;
      const metaParts = [formatTimeOnly(entry.timestamp), mode, entry.language, entry.app].filter(Boolean);
      const key = `${entry.timestamp}|${entry.text}`;
      const textNode = el("div", {
        className: "history-text",
        text: entry.text,
        dataset: { matchAt: q ? (entry.text || "").toLowerCase().indexOf(q) : -1 },
      });
      const toggle = el("button", { type: "button", className: "link-btn history-toggle", hidden: true });
      const setExpanded = (expanded) => {
        textNode.classList.toggle("clamped", !expanded);
        toggle.setAttribute("aria-expanded", expanded ? "true" : "false");
        toggle.textContent = expanded ? t("history.showLess") : t("history.showMore");
        if (expanded) toggle.hidden = false;
      };
      setExpanded(state.expandedHistory.has(key));
      toggle.addEventListener("click", () => {
        const expanded = textNode.classList.contains("clamped");
        if (expanded) state.expandedHistory.add(key);
        else state.expandedHistory.delete(key);
        delete textNode.dataset.matchAt; // The user decides from here on.
        setExpanded(expanded);
      });
      textNode.expand = () => setExpanded(true);
      return el("div", { className: "panel-row history-row" }, [
        el("div", { className: "row-copy" }, [
          textNode,
          el("div", { className: "row-sub tabular" }, [
            el("span", { text: metaParts.join(" · ") }),
            entry.refined ? " " : null,
            entry.refined ? el("span", { className: "badge badge-neutral", text: t("history.refinedBadge") }) : null,
            toggle,
          ]),
        ]),
        el("div", { className: "row-ctrl" }, [
          el("button", {
            type: "button",
            className: "icon-btn",
            "aria-label": t("history.copyAria"),
            title: t("common.copy"),
            onClick: () => runSafe(async () => {
              await invoke("copy_text_to_clipboard", { text: entry.text });
              showToast(t("history.copiedToast"));
            }),
          }, [icon("ic-copy", "ic ic-sm")]),
          el("button", {
            type: "button",
            className: "icon-btn",
            "aria-label": t("history.deleteAria"),
            title: t("common.delete"),
            onClick: () => runSafe(async () => {
              await invoke("delete_history_entry", { timestamp: entry.timestamp, text: entry.text });
              state.history = await invoke("get_history", { limit: 200 });
              showToast(t("history.deletedToast"));
              renderHistoryList(container);
              appCallbacks.renderTopbarActions();
            }),
          }, [icon("ic-trash", "ic ic-sm")]),
        ]),
      ]);
    });

    sections.push(
      el("section", { className: "section" }, [
        el("div", { className: "day-head" }, [
          el("span", { className: "day-title", text: day }),
          el("span", {
            className: "meta tabular",
            text: items.length === 1 ? t("history.entryOne") : t("history.entryMany", { count: items.length }),
          }),
        ]),
        el("div", { className: "panel" }, rows),
      ]),
    );
  }
  container.replaceChildren(...sections);
  syncHistoryToggles(container);
}

// Offers "Show more" only where text is cut off, and expands entries whose search match is hidden.
// Reads all sizes first to lay out once.
export function syncHistoryToggles(container) {
  if (!container.isConnected) return;
  const measured = [...container.querySelectorAll(".history-text.clamped")].map((node) => {
    const cut = node.scrollHeight > node.clientHeight + 1;
    const matchAt = Number(node.dataset.matchAt ?? -1);
    if (!cut || matchAt < 0) return { node, cut, matchHidden: false };
    const range = document.createRange();
    // Lowercasing can lengthen text ("İ"), so the offset may lie past the end.
    const offset = Math.min(matchAt, node.firstChild.length - 1);
    range.setStart(node.firstChild, offset);
    range.setEnd(node.firstChild, offset + 1);
    const matchTop = range.getBoundingClientRect().top;
    return { node, cut, matchHidden: matchTop >= node.getBoundingClientRect().bottom - 1 };
  });
  for (const { node, cut, matchHidden } of measured) {
    if (matchHidden) node.expand();
    else node.parentElement.querySelector(".history-toggle").hidden = !cut;
  }
}

export function renderHistoryView() {
  const stack = el("div", { className: "page-stack" });
  const listContainer = el("div", { className: "page-stack", id: "history-list" });

  const searchInput = el("input", {
    className: "input",
    id: "history-search",
    type: "search",
    value: state.historyQuery,
    placeholder: t("history.searchPlaceholder"),
    "aria-label": t("history.searchAria"),
    onInput: (e) => {
      state.historyQuery = e.target.value;
      renderHistoryList(listContainer);
    },
  });

  const btnAll = el("button", {
    type: "button",
    className: `seg-btn${state.historyFilter === "all" ? " active" : ""}`,
    "aria-pressed": state.historyFilter === "all" ? "true" : "false",
    text: t("history.filterAll"),
    onClick: () => setFilter("all"),
  });
  const btnRefined = el("button", {
    type: "button",
    className: `seg-btn${state.historyFilter === "refined" ? " active" : ""}`,
    "aria-pressed": state.historyFilter === "refined" ? "true" : "false",
    text: t("history.filterRefined"),
    onClick: () => setFilter("refined"),
  });

  const setFilter = (next) => {
    state.historyFilter = next;
    btnAll.classList.toggle("active", next === "all");
    btnAll.setAttribute("aria-pressed", next === "all" ? "true" : "false");
    btnRefined.classList.toggle("active", next === "refined");
    btnRefined.setAttribute("aria-pressed", next === "refined" ? "true" : "false");
    renderHistoryList(listContainer);
  };

  stack.append(
    el("div", { className: "toolbar" }, [
      el("div", { className: "search-wrap" }, [icon("ic-search", "ic ic-sm"), searchInput]),
      el("div", { className: "segmented", role: "group", "aria-label": t("history.filterAria") }, [btnAll, btnRefined]),
    ]),
    listContainer,
  );

  renderHistoryList(listContainer);
  // Runs once the list is on the page, and again when the window width changes.
  new ResizeObserver(() => syncHistoryToggles(listContainer)).observe(listContainer);
  return stack;
}

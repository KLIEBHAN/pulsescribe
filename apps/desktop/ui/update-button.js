// What the update button shows and does in each updater state. The sidebar and the settings share it.
// `action` is null while the updater is busy. `label` is a translation key for `vars`.
export function updateButton(update) {
  switch (update?.status) {
    case "checking":
      return { action: null, icon: "ic-refresh", label: "update.checking" };
    case "downloading":
      return {
        action: null,
        icon: "ic-download",
        label: "update.downloadingShort",
        vars: { percent: update.percent ?? 0 },
      };
    case "preparing":
      return { action: null, icon: "ic-download", label: "update.preparingShort" };
    case "ready":
      return {
        action: "install",
        icon: "ic-refresh",
        label: update.automatic ? "update.restartAndInstall" : "update.openInstaller",
        primary: true,
      };
    case "available":
      return canDownload(update)
        ? { action: "download", icon: "ic-download", label: "update.download", primary: true }
        : { action: "open_release", icon: "ic-external-link", label: "update.openRelease", primary: true };
    case "error":
      // A failed background check stays quiet, because the next one follows by itself.
      if (!update.manual) break;
      return {
        action: update.error_context === "download" && canDownload(update) ? "download" : "check",
        icon: "ic-alert",
        label: "update.retry",
      };
  }
  return { action: "check", icon: "ic-refresh", label: "update.check" };
}

function canDownload(update) {
  return Boolean(update.can_install_in_app && update.asset_name);
}

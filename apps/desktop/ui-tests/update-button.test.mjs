import assert from "node:assert/strict";
import test from "node:test";

import { updateButton } from "../ui/update-button.js";

const installable = { can_install_in_app: true, asset_name: "PulseScribe.dmg" };

const actionFor = (update) => updateButton(update).action;

test("offers a check until an update is found", () => {
  assert.equal(actionFor(null), "check");
  assert.equal(actionFor({ status: "idle" }), "check");
});

test("does nothing while the updater is busy", () => {
  for (const status of ["checking", "downloading", "preparing"]) {
    assert.equal(actionFor({ status }), null, status);
  }
  assert.deepEqual(updateButton({ status: "downloading", percent: 42 }).vars, { percent: 42 });
});

test("installs a ready update and says whether the app restarts", () => {
  const restart = updateButton({ status: "ready", automatic: true });
  assert.deepEqual([restart.action, restart.label], ["install", "update.restartAndInstall"]);
  const installer = updateButton({ status: "ready", automatic: false });
  assert.deepEqual([installer.action, installer.label], ["install", "update.openInstaller"]);
});

test("opens the release page when the app cannot download the update", () => {
  assert.equal(actionFor({ status: "available", ...installable }), "download");
  assert.equal(actionFor({ status: "available", ...installable, can_install_in_app: false }), "open_release");
  assert.equal(actionFor({ status: "available", ...installable, asset_name: null }), "open_release");
});

test("shows only errors of updates the user started", () => {
  const error = { status: "error", ...installable };
  assert.equal(updateButton({ ...error, manual: false }).label, "update.check");
  assert.equal(updateButton({ ...error, manual: true }).label, "update.retry");
  assert.equal(actionFor({ ...error, manual: true, error_context: "check" }), "check");
  assert.equal(actionFor({ ...error, manual: true, error_context: "download" }), "download");
});

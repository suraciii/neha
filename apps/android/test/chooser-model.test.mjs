// Direct unit tests for the chooser's pure policy, normalization, and
// formatting helpers. Runs directly against www/chooser-model.js with zero
// DOM scaffolding and zero vm.runInContext.
import assert from "node:assert/strict";
import { test } from "node:test";
import chooserModel from "../www/chooser-model.js";

const {
  DEFAULT_SPACE_LIMIT,
  isChineseLocale,
  labelFor,
  errorMessage,
  connectRefusal,
  normalizeSpaceLimit,
  normalizeState,
  sameSavedState,
  retypeableOrigin,
  hasPush,
  selectedPushTransport,
  pushSpaceAvailable,
  showNotifications,
  browserPushSpace,
  formattedSize,
  nightlyRun,
  isNightlyBuild,
  updateTarget,
  hasAvailableUpdate,
  settingsValue,
  updateSecondaryLink,
  updateManualLink,
  UPDATE_LINKS,
  describeUpdate,
  pushStatusLabel,
  stripChooserQuery,
} = chooserModel;

const copy = {
  check: "Check for updates",
  checking: "Checking",
  checkingAria: "Checking for updates…",
  downloading: "Downloading…",
  verifying: "Verifying",
  installing: "Installing…",
  latest: "Up to date",
  retry: "Retry",
  install: (target) => `Install ${target}`,
  installAria: (target) => `Install ${target}, already downloaded`,
  available: (target) => `Update to ${target}`,
  manualDownload: "Download manually",
  unsupported: "Auto-update unavailable",
  nightly: "Nightly",
  dev: "Dev",
  failures: {
    check: "Check failed. Check your connection.",
    incompatible: "A newer Android version is required.",
    download: "Download failed. Check your connection and storage.",
    verify: "Verification failed. File deleted.",
    storage: "Not enough storage",
    conflict: "Signature mismatch. Can’t update in place.",
    permission: "Can’t open install permission settings",
    install: "Installation failed",
  },
};

test("isChineseLocale prefers languages[0], falls back to language, and defaults to English", () => {
  assert.equal(isChineseLocale({ languages: ["zh-CN", "en-US"], language: "en-US" }), true);
  assert.equal(isChineseLocale({ languages: ["ZH-Hant"], language: "en-US" }), true);
  assert.equal(isChineseLocale({ languages: ["en-US", "zh-CN"], language: "zh-CN" }), false);
  assert.equal(isChineseLocale({ languages: [], language: "zh-TW" }), true);
  assert.equal(isChineseLocale({ language: "zh" }), true);
  assert.equal(isChineseLocale({}), false);
  assert.equal(isChineseLocale(null), false);
  assert.equal(isChineseLocale(undefined), false);
});

test("labelFor extracts host and non-default port and falls back for invalid or hostless inputs", () => {
  assert.equal(labelFor("https://studio.example.com"), "studio.example.com");
  assert.equal(labelFor("https://studio.example.com:443/chat"), "studio.example.com");
  assert.equal(labelFor("http://127.0.0.1:7612"), "127.0.0.1:7612");
  assert.equal(labelFor("https://space.example.com:8443/"), "space.example.com:8443");
  assert.equal(labelFor("mailto:user@example.com"), "mailto:user@example.com");
  assert.equal(labelFor("not a url"), "not a url");
  assert.equal(labelFor(""), "");
});

test("errorMessage and connectRefusal separate user-cancelled direct pairing from refusals", () => {
  assert.equal(errorMessage("plain reason", "fallback"), "plain reason");
  assert.equal(errorMessage("", "fallback"), "");
  assert.equal(errorMessage(new Error("native message"), "fallback"), "native message");
  assert.equal(errorMessage(new Error(""), "fallback"), "fallback");
  assert.equal(errorMessage(null, "fallback"), "fallback");
  assert.equal(errorMessage(undefined, "fallback"), "fallback");

  const cancelled = new Error("User declined the dialog.");
  cancelled.code = "DIRECT_PAIR_CANCELLED";
  assert.deepEqual(connectRefusal(cancelled, "connect failed", "pair cancelled"), {
    text: "pair cancelled",
    cancelled: true,
  });

  const refused = new Error("That connect code is no longer valid.");
  refused.code = "DIRECT_PAIR_REFUSED";
  assert.deepEqual(connectRefusal(refused, "connect failed", "pair cancelled"), {
    text: "That connect code is no longer valid.",
    cancelled: false,
  });

  assert.deepEqual(connectRefusal(null, "connect failed", "pair cancelled"), {
    text: "connect failed",
    cancelled: false,
  });
});

test("normalizeSpaceLimit accepts only positive integers and falls back otherwise", () => {
  assert.equal(DEFAULT_SPACE_LIMIT, 20);
  assert.equal(normalizeSpaceLimit(1), 1);
  assert.equal(normalizeSpaceLimit(50), 50);
  assert.equal(normalizeSpaceLimit(0), 20);
  assert.equal(normalizeSpaceLimit(-5), 20);
  assert.equal(normalizeSpaceLimit(3.5), 20);
  assert.equal(normalizeSpaceLimit(Number.NaN), 20);
  assert.equal(normalizeSpaceLimit(Number.POSITIVE_INFINITY), 20);
  assert.equal(normalizeSpaceLimit("20"), 20);
  assert.equal(normalizeSpaceLimit(undefined, 12), 12);
  assert.equal(normalizeSpaceLimit(null, 12), 12);
});

test("normalizeState reconciles active flags, fills missing labels, and preserves legacy { origin } shape", () => {
  const inputSpaces = [
    { origin: "https://a.example.com:8443", active: true },
    { origin: "https://b.example.com", label: "Home", direct: true, active: false },
    { origin: "https://c.example.com", label: "Work", direct: "yes" },
    null,
    { origin: "" },
    { origin: 42 },
  ];
  const normalized = normalizeState({
    active: "https://b.example.com",
    spaces: inputSpaces,
  });

  assert.deepEqual(normalized, [
    {
      origin: "https://a.example.com:8443",
      label: "a.example.com:8443",
      active: false,
      direct: false,
    },
    {
      origin: "https://b.example.com",
      label: "Home",
      active: true,
      direct: true,
    },
    {
      origin: "https://c.example.com",
      label: "Work",
      active: false,
      direct: false,
    },
  ]);
  // Input array is never mutated.
  assert.equal(inputSpaces.length, 6);

  // Older native shells that return only { origin } remain readable.
  assert.deepEqual(normalizeState({ origin: "https://legacy.example.com" }), [
    {
      origin: "https://legacy.example.com",
      label: "legacy.example.com",
      active: true,
      direct: false,
    },
  ]);

  assert.deepEqual(normalizeState(null), []);
  assert.deepEqual(normalizeState({}), []);
});

test("sameSavedState fingerprints saved Spaces and active selection for catalog diffing", () => {
  const base = [
    { origin: "https://a.example.com", label: "A", active: true, direct: false },
    { origin: "https://b.example.com", label: "B", active: false, direct: true },
  ];
  const identical = base.map((space) => ({ ...space }));
  assert.equal(
    sameSavedState(base, "https://a.example.com"),
    sameSavedState(identical, "https://a.example.com"),
  );
  assert.notEqual(
    sameSavedState(base, "https://a.example.com"),
    sameSavedState(base, "https://b.example.com"),
  );
  assert.notEqual(
    sameSavedState(base, "https://a.example.com"),
    sameSavedState([base[1], base[0]], "https://a.example.com"),
  );
  assert.notEqual(
    sameSavedState(base, "https://a.example.com"),
    sameSavedState([{ ...base[0], label: "Renamed" }, base[1]], "https://a.example.com"),
  );
  assert.notEqual(
    sameSavedState(base, "https://a.example.com"),
    sameSavedState([{ ...base[0], direct: true }, base[1]], "https://a.example.com"),
  );
});

test("retypeableOrigin allows plain HTTP(S) origins and blocks one-time secrets and non-origin inputs", () => {
  for (const allowed of [
    "https://space.example.com",
    "https://space.example.com/",
    "http://pc.ts.net/",
    "http://127.0.0.1:7612",
    "https://[::1]:8443/",
  ]) {
    assert.equal(retypeableOrigin(allowed), true, `expected retypeable: ${allowed}`);
  }

  for (const blocked of [
    "neha-connect/1:AQDtSSjGKNHCxurpAziQWZVhKVknOlxj-TY2wUYUrIc30QE",
    "https://pc.ts.net/connect?pair=abc",
    "https://pc.ts.net/?pair=abc",
    "https://neha.example.com/space-invite#tok1234567890123456",
    "https://neha.example.com/#tok1234567890123456",
    "https://space.example.com/some/path",
    "https://user:pass@space.example.com/",
    "https://user@space.example.com/",
    "javascript:alert(1)",
    "neha://join?code=secret",
    "file:///etc/passwd",
    "",
    "not a url",
    null,
    undefined,
    {},
  ]) {
    assert.equal(retypeableOrigin(blocked), false, `expected blocked: ${String(blocked)}`);
  }
});

test("hasPush requires a saved Space plus either a distributor or built-in delivery", () => {
  assert.equal(
    hasPush({ distributors: [{ pkg: "io.heckel.ntfy" }], spaces: [{ origin: "https://a.test" }] }),
    true,
  );
  assert.equal(
    hasPush({
      distributors: [],
      builtIn: { available: true },
      spaces: [{ origin: "https://a.test" }],
    }),
    true,
  );
  assert.equal(hasPush({ distributors: [], spaces: [{ origin: "https://a.test" }] }), false);
  assert.equal(
    hasPush({
      distributors: [],
      builtIn: { available: false },
      spaces: [{ origin: "http://127.0.0.1:7612" }],
    }),
    false,
  );
  assert.equal(
    hasPush({
      distributors: [],
      builtIn: { available: false },
      spaces: [{ origin: "http://127.0.0.1:7612", enabled: true }],
    }),
    true,
  );
  assert.equal(hasPush({ distributors: [{ pkg: "io.heckel.ntfy" }], spaces: [] }), false);
  assert.equal(hasPush({}), false);
  assert.equal(hasPush(null), false);
  assert.equal(hasPush(undefined), false);
});

test("selectedPushTransport prefers the saved choice and falls back safely", () => {
  const distributors = [{ pkg: "io.heckel.ntfy" }];
  const spaces = [{ origin: "https://a.test" }];
  assert.equal(
    selectedPushTransport({ distributors, builtIn: { available: true }, spaces }),
    "io.heckel.ntfy",
  );
  assert.equal(
    selectedPushTransport({
      distributors: [],
      builtIn: { available: true },
      transport: "builtin",
      spaces,
    }),
    "builtin",
  );
  assert.equal(
    selectedPushTransport({
      distributors,
      builtIn: { available: false },
      transport: "builtin",
      spaces,
    }),
    "io.heckel.ntfy",
  );
  assert.equal(
    selectedPushTransport({
      distributors,
      builtIn: { available: false },
      transport: "missing.pkg",
      spaces,
    }),
    "io.heckel.ntfy",
  );
  assert.equal(
    selectedPushTransport({
      distributors,
      builtIn: { available: true },
      transport: "builtin",
      spaces,
    }),
    "builtin",
  );
  assert.equal(selectedPushTransport({ distributors: [], builtIn: {}, spaces }), null);
});

test("pushSpaceAvailable checks the selected transport and always allows turning off", () => {
  assert.equal(
    pushSpaceAvailable({ origin: "https://a.test", builtInAvailable: true }, "builtin"),
    true,
  );
  assert.equal(
    pushSpaceAvailable({ origin: "https://a.test", builtInAvailable: false }, "builtin"),
    false,
  );
  assert.equal(
    pushSpaceAvailable(
      { origin: "https://a.test", builtInAvailable: false, enabled: true },
      "builtin",
    ),
    true,
  );
  assert.equal(
    pushSpaceAvailable(
      { origin: "http://127.0.0.1:7612", builtInAvailable: false },
      "io.heckel.ntfy",
    ),
    true,
  );
  assert.equal(pushSpaceAvailable({ origin: "https://a.test" }, null), false);
  assert.equal(pushSpaceAvailable(null, "builtin"), false);
});

test("showNotifications follows saved Spaces so zero distributors still explains the feature", () => {
  assert.equal(
    showNotifications({ distributors: [], spaces: [{ origin: "https://a.test" }] }),
    true,
  );
  assert.equal(
    showNotifications({
      distributors: [{ pkg: "io.heckel.ntfy" }],
      spaces: [{ origin: "https://a.test" }],
    }),
    true,
  );
  assert.equal(showNotifications({ distributors: [], spaces: [] }), false);
  assert.equal(showNotifications({}), false);
  assert.equal(showNotifications(null), false);
  assert.equal(showNotifications(undefined), false);
});

test("browserPushSpace prefers the active public HTTPS Space and excludes direct or local ones", () => {
  assert.deepEqual(
    browserPushSpace([
      { origin: "https://first.example.com", label: "first.example.com" },
      { origin: "https://active.example.com", label: "active.example.com", active: true },
    ]),
    { origin: "https://active.example.com", label: "active.example.com", active: true },
  );
  assert.equal(
    browserPushSpace([
      { origin: "https://home.example.com", label: "Home", active: true, direct: true },
      { origin: "https://public.example.com", label: "public.example.com" },
    ])?.origin,
    "https://public.example.com",
  );
  assert.equal(
    browserPushSpace([
      { origin: "http://127.0.0.1:7612", label: "127.0.0.1:7612" },
      { origin: "http://neha-abc123.localhost:7612", label: "neha-abc123.localhost:7612" },
      { origin: "https://abc.p2p.neha.invalid", label: "Direct" },
      { origin: "https://192.168.1.5", label: "192.168.1.5" },
      { origin: "https://10.0.0.8:8443", label: "10.0.0.8:8443" },
      { origin: "https://[::1]:8443", label: "[::1]:8443" },
      { origin: "https://[fc00::1]", label: "[fc00::1]" },
      { origin: "https://[fd12:3456::1]:8443", label: "[fd12:3456::1]:8443" },
      { origin: "https://[fe80::1]", label: "[fe80::1]" },
      { origin: "https://[fe80::1%25wlan0]:8443", label: "[fe80::1%25wlan0]:8443" },
      { origin: "https://nas.local", label: "nas.local" },
      { origin: "https://space.internal", label: "space.internal" },
    ]),
    null,
  );
  assert.equal(
    browserPushSpace([{ origin: "https://[2606:4700:4700::1111]", label: "IPv6" }])?.origin,
    "https://[2606:4700:4700::1111]",
  );
  assert.equal(
    browserPushSpace([{ origin: "https://8.8.8.8", label: "8.8.8.8" }])?.origin,
    "https://8.8.8.8",
  );
  assert.equal(browserPushSpace([]), null);
  assert.equal(browserPushSpace(null), null);
  assert.equal(browserPushSpace(undefined), null);
});

test("formattedSize formats positive byte counts in megabytes and rejects invalid sizes", () => {
  assert.equal(formattedSize(8812544, false), "8.4 MB");
  assert.equal(formattedSize(8812544, true), "8.4 MB");
  assert.equal(formattedSize(1024 * 1024, false), "1 MB");
  assert.equal(formattedSize(0), "");
  assert.equal(formattedSize(-1024), "");
  assert.equal(formattedSize(Number.NaN), "");
  assert.equal(formattedSize(Number.POSITIVE_INFINITY), "");
  assert.equal(formattedSize(null), "");
  assert.equal(formattedSize("8812544"), "");
});

test("hasAvailableUpdate requires a supported build with an available or cached update", () => {
  assert.equal(hasAvailableUpdate(null), false);
  assert.equal(hasAvailableUpdate({ availableVersion: null, cached: false }), false);
  assert.equal(hasAvailableUpdate({ availableVersion: "2026.12.2", cached: false }), true);
  assert.equal(hasAvailableUpdate({ availableVersion: null, cached: true }), true);
  assert.equal(
    hasAvailableUpdate({
      supported: false,
      availableVersion: "2026.12.2",
      cached: true,
    }),
    false,
  );
});

test("update helpers parse the Nightly run, compact targets, settings values, and link routing", () => {
  assert.equal(nightlyRun("0.0.83-ci.g4d2e1ab"), 83);
  assert.equal(nightlyRun("0.0.0-ci.g4d2e1ab"), null);
  assert.equal(nightlyRun("0.0.65536-ci.g4d2e1ab"), null);
  assert.equal(nightlyRun("2026.12.4"), null);
  assert.equal(updateTarget("0.0.83-ci.g4d2e1ab"), "#83");
  assert.equal(updateTarget("2026.12.4"), "v2026.12.4");
  assert.equal(isNightlyBuild({ nightly: true, currentVersion: "0.0.82-ci.g099e114" }), true);
  assert.equal(isNightlyBuild({ currentVersion: "0.0.82-ci.g099e114" }), true);
  assert.equal(isNightlyBuild({ currentVersion: "2026.12.3" }), false);

  assert.equal(settingsValue(null, copy), "");
  assert.equal(settingsValue({ currentVersion: "2026.12.3" }, copy), "v2026.12.3");
  assert.equal(
    settingsValue({ currentVersion: "0.0.82-ci.g099e114", nightly: true }, copy),
    "Nightly #82",
  );
  assert.equal(settingsValue({ currentVersion: "0.0.0-dev", channel: "debug" }, copy), "Dev");

  assert.deepEqual(updateSecondaryLink({ supported: true, currentVersion: "2026.12.3" }), {
    kind: "notes",
    href: UPDATE_LINKS.releases,
  });
  assert.deepEqual(
    updateSecondaryLink({
      supported: true,
      currentVersion: "2026.12.3",
      availableVersion: "2026.12.4",
    }),
    {
      kind: "notes",
      href: `${UPDATE_LINKS.releases}/tag/v2026.12.4`,
    },
  );
  assert.deepEqual(
    updateSecondaryLink({
      supported: true,
      nightly: true,
      currentVersion: "0.0.82-ci.g099e114",
    }),
    {
      kind: "changes",
      href: UPDATE_LINKS.changes,
    },
  );
  assert.equal(updateSecondaryLink({ supported: false, currentVersion: "0.0.0-dev" }), null);
  assert.equal(updateManualLink({ nightly: true }), UPDATE_LINKS.nightly);
  assert.equal(
    updateManualLink({ currentVersion: "0.0.0-dev", channel: "debug" }),
    UPDATE_LINKS.releases,
  );
});

test("describeUpdate maps all nine states, the eight failures, and supported precedence", () => {
  const base = {
    currentVersion: "2026.12.3",
    channel: "stable",
    nightly: false,
    supported: true,
    status: "idle",
    failure: "",
    availableVersion: null,
    size: 0,
    cached: false,
  };
  const stableNotes = { kind: "notes", href: UPDATE_LINKS.releases };
  const nightlyChanges = { kind: "changes", href: UPDATE_LINKS.changes };

  const idle = describeUpdate(base, copy);
  assert.equal(idle.kind, "check");
  assert.equal(idle.action, "check");
  assert.equal(idle.label, "Check for updates");
  assert.equal(idle.disabled, false);
  assert.equal(idle.statusText, "");
  assert.equal(idle.alert, false);
  assert.deepEqual(idle.secondary, stableNotes);

  assert.equal(describeUpdate(null, copy).label, "Check for updates");
  assert.equal(describeUpdate(base, copy, { busy: true }).disabled, true);

  const checking = describeUpdate(base, copy, { checking: true });
  assert.equal(checking.kind, "checking");
  assert.equal(checking.label, "Checking");
  assert.equal(checking.ariaLabel, "Checking for updates…");
  assert.equal(checking.disabled, true);
  assert.equal(checking.busy, true);
  assert.equal(checking.statusText, "");
  assert.deepEqual(describeUpdate({ ...base, status: "checking" }, copy), checking);

  const latest = describeUpdate({ ...base, status: "up_to_date" }, copy);
  assert.equal(latest.kind, "latest");
  assert.equal(latest.latest, true);
  assert.equal(latest.label, "Up to date");
  assert.equal(latest.ariaLabel, "Check for updates");
  assert.equal(latest.statusText, "");
  assert.deepEqual(latest.secondary, stableNotes);

  const available = describeUpdate(
    {
      ...base,
      status: "available",
      availableVersion: "2026.12.4",
      size: 8812544,
    },
    copy,
  );
  assert.equal(available.kind, "available");
  assert.equal(available.action, "start");
  assert.equal(available.label, "Update to v2026.12.4");
  assert.equal(available.sizeText, "8.4 MB");
  assert.equal(available.disabled, false);
  assert.equal(available.statusText, "");
  assert.deepEqual(available.secondary, {
    kind: "notes",
    href: `${UPDATE_LINKS.releases}/tag/v2026.12.4`,
  });

  const nightlyAvailable = describeUpdate(
    {
      ...base,
      currentVersion: "0.0.82-ci.g099e114",
      channel: "nightly",
      nightly: true,
      status: "available",
      availableVersion: "0.0.83-ci.g4d2e1ab",
      size: 40265318,
    },
    copy,
  );
  assert.equal(nightlyAvailable.label, "Update to #83");
  assert.equal(nightlyAvailable.target, "#83");
  assert.equal(nightlyAvailable.sizeText, "38.4 MB");
  assert.deepEqual(nightlyAvailable.secondary, nightlyChanges);

  const downloading = describeUpdate({ ...base, status: "downloading" }, copy);
  assert.equal(downloading.kind, "busy");
  assert.equal(downloading.label, "");
  assert.equal(downloading.ariaLabel, "Downloading…");
  assert.equal(downloading.disabled, true);
  assert.equal(downloading.busy, true);
  assert.equal(describeUpdate({ ...base, status: "verifying" }, copy).ariaLabel, "Verifying");

  const ready = describeUpdate(
    {
      ...base,
      status: "ready_to_install",
      cached: true,
      availableVersion: "2026.12.4",
      size: 8812544,
    },
    copy,
  );
  assert.equal(ready.kind, "install");
  assert.equal(ready.action, "start");
  assert.equal(ready.label, "Install v2026.12.4");
  assert.equal(ready.ariaLabel, "Install v2026.12.4, already downloaded");
  assert.equal(ready.icon, "local");
  assert.equal(ready.sizeText, "");
  assert.equal(
    describeUpdate(
      {
        ...base,
        nightly: true,
        currentVersion: "0.0.82-ci.g099e114",
        status: "ready_to_install",
        cached: true,
        availableVersion: "0.0.83-ci.g4d2e1ab",
      },
      copy,
    ).label,
    "Install #83",
  );

  for (const status of ["permission_required", "installing"]) {
    const busy = describeUpdate({ ...base, status }, copy);
    assert.equal(busy.kind, "busy");
    assert.equal(busy.ariaLabel, "Installing…");
    assert.equal(busy.disabled, true);
  }

  const failureCopy = {
    check: "Check failed. Check your connection.",
    incompatible: "A newer Android version is required.",
    download: "Download failed. Check your connection and storage.",
    verify: "Verification failed. File deleted.",
    storage: "Not enough storage",
    conflict: "Signature mismatch. Can’t update in place.",
    permission: "Can’t open install permission settings",
    install: "Installation failed",
  };
  const checkError = describeUpdate({ ...base, status: "error", failure: "check" }, copy);
  assert.equal(checkError.kind, "error");
  assert.equal(checkError.action, "check");
  assert.equal(checkError.label, "Retry");
  assert.equal(checkError.statusText, failureCopy.check);
  assert.equal(checkError.alert, true);

  const incompatible = describeUpdate({ ...base, status: "error", failure: "incompatible" }, copy);
  assert.equal(incompatible.label, "Check for updates");
  assert.equal(incompatible.statusText, failureCopy.incompatible);
  assert.equal(incompatible.alert, true);

  const candidate = {
    ...base,
    status: "error",
    availableVersion: "2026.12.4",
    size: 8812544,
  };
  const download = describeUpdate({ ...candidate, failure: "download" }, copy);
  assert.equal(download.kind, "error");
  assert.equal(download.action, "start");
  assert.equal(download.label, "Update to v2026.12.4");
  assert.equal(download.sizeText, "8.4 MB");
  assert.equal(download.statusText, failureCopy.download);
  assert.equal(download.alert, true);
  const verify = describeUpdate({ ...candidate, failure: "verify" }, copy);
  assert.equal(verify.label, "Update to v2026.12.4");
  assert.equal(verify.statusText, failureCopy.verify);

  const cached = { ...candidate, cached: true };
  const storage = describeUpdate({ ...cached, failure: "storage" }, copy);
  assert.equal(storage.kind, "error");
  assert.equal(storage.action, "start");
  assert.equal(storage.label, "Install v2026.12.4");
  assert.equal(storage.icon, "local");
  assert.equal(storage.sizeText, "");
  assert.equal(storage.statusText, failureCopy.storage);
  const permission = describeUpdate({ ...cached, failure: "permission" }, copy);
  assert.equal(permission.label, "Install v2026.12.4");
  assert.equal(permission.statusText, failureCopy.permission);
  const install = describeUpdate({ ...cached, failure: "install" }, copy);
  assert.equal(install.label, "Install v2026.12.4");
  assert.equal(install.statusText, failureCopy.install);

  const conflict = describeUpdate({ ...base, status: "error", failure: "conflict" }, copy);
  assert.equal(conflict.action, "check");
  assert.equal(conflict.label, "Retry");
  assert.equal(conflict.statusText, failureCopy.conflict);
  assert.equal(conflict.alert, true);

  const unsupportedDev = describeUpdate(
    {
      ...base,
      currentVersion: "0.0.0-dev",
      channel: "debug",
      supported: false,
      status: "error",
      failure: "unsupported",
      availableVersion: "2026.12.4",
      cached: true,
    },
    copy,
  );
  assert.equal(unsupportedDev.kind, "unsupported");
  assert.equal(unsupportedDev.action, "manual");
  assert.equal(unsupportedDev.label, "Download manually");
  assert.equal(unsupportedDev.statusText, "Auto-update unavailable");
  assert.equal(unsupportedDev.alert, false);
  assert.equal(unsupportedDev.href, UPDATE_LINKS.releases);
  assert.equal(unsupportedDev.secondary, null);
  assert.equal(unsupportedDev.disabled, false);

  const unsupportedNightly = describeUpdate(
    {
      ...base,
      currentVersion: "0.0.82-ci.g099e114",
      channel: "nightly",
      nightly: true,
      supported: false,
      status: "idle",
    },
    copy,
  );
  assert.equal(unsupportedNightly.kind, "unsupported");
  assert.equal(unsupportedNightly.href, UPDATE_LINKS.nightly);
  assert.equal(unsupportedNightly.secondary, null);

  // Explicit transient message overrides the native status text.
  const overridden = describeUpdate({ ...base, status: "up_to_date" }, copy, {
    message: "Temporary failure",
  });
  assert.equal(overridden.statusText, "Temporary failure");
  assert.equal(overridden.alert, true);
});

test("pushStatusLabel maps disabled, active, failed, sign-in, reconnect, and registering states", () => {
  const copy = {
    pushOff: "Off",
    pushOn: "On",
    pushFailed: "Failed",
    pushRegistering: "Connecting…",
    pushSigninRequired: "Sign in again",
    pushReconnectRequired: "Reconnect needed",
  };
  assert.equal(pushStatusLabel({ enabled: false, status: "active" }, copy), "Off");
  assert.equal(pushStatusLabel({ enabled: false, status: "failed" }, copy), "Off");
  assert.equal(pushStatusLabel(null, copy), "Off");
  assert.equal(pushStatusLabel({ enabled: true, status: "active" }, copy), "On");
  assert.equal(pushStatusLabel({ enabled: true, status: "failed" }, copy), "Failed");
  assert.equal(
    pushStatusLabel({ enabled: true, status: "signin_required" }, copy),
    "Sign in again",
  );
  assert.equal(
    pushStatusLabel({ enabled: true, status: "reconnect_required" }, copy),
    "Reconnect needed",
  );
  assert.equal(pushStatusLabel({ enabled: true, status: "registering" }, copy), "Connecting…");
  assert.equal(pushStatusLabel({ enabled: true }, copy), "Connecting…");
});

test("stripChooserQuery extracts notice and removes chooser params while keeping unrelated URL parts", () => {
  assert.deepEqual(stripChooserQuery("https://localhost/index.html"), {
    notice: null,
    cleanUrl: null,
  });
  assert.deepEqual(stripChooserQuery("https://localhost/index.html?notice="), {
    notice: null,
    cleanUrl: null,
  });
  assert.deepEqual(stripChooserQuery("https://localhost/index.html?choose=1"), {
    notice: null,
    cleanUrl: "/index.html",
  });
  assert.deepEqual(
    stripChooserQuery("https://localhost/index.html?choose=1&notice=logout-unconfirmed"),
    {
      notice: "logout-unconfirmed",
      cleanUrl: "/index.html",
    },
  );
  assert.deepEqual(
    stripChooserQuery(
      "https://localhost/index.html?keep=1&choose=1&notice=logout-unconfirmed#section",
    ),
    {
      notice: "logout-unconfirmed",
      cleanUrl: "/index.html?keep=1#section",
    },
  );
});

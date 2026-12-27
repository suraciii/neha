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
  hasAvailableUpdate,
  describeUpdate,
  pushStatusLabel,
  stripChooserQuery,
} = chooserModel;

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

test("hasAvailableUpdate and describeUpdate cover every native update status and precedence rule", () => {
  const copy = {
    check: "Check for updates",
    checking: "Checking…",
    downloading: "Downloading…",
    installing: "Installing…",
    install: (version) => `Install v${version}`,
    available: (version, size) => `Update to v${version} (${size})`,
    upToDate: "Up to date.",
    failed: "Could not check.",
  };

  assert.equal(hasAvailableUpdate(null), false);
  assert.equal(hasAvailableUpdate({ availableVersion: null, cached: false }), false);
  assert.equal(hasAvailableUpdate({ availableVersion: "2026.12.2", cached: false }), true);
  assert.equal(hasAvailableUpdate({ availableVersion: null, cached: true }), true);

  assert.deepEqual(describeUpdate(null, copy), {
    label: "Check for updates",
    disabled: false,
    statusText: "",
  });
  assert.deepEqual(describeUpdate({ status: "idle" }, copy, { busy: true }), {
    label: "Check for updates",
    disabled: true,
    statusText: "",
  });
  assert.deepEqual(describeUpdate({ status: "checking" }, copy), {
    label: "Checking…",
    disabled: true,
    statusText: "",
  });
  assert.deepEqual(describeUpdate({ status: "downloading" }, copy), {
    label: "Downloading…",
    disabled: true,
    statusText: "",
  });
  assert.deepEqual(describeUpdate({ status: "verifying" }, copy), {
    label: "Downloading…",
    disabled: true,
    statusText: "",
  });
  assert.deepEqual(describeUpdate({ status: "installing" }, copy), {
    label: "Installing…",
    disabled: true,
    statusText: "",
  });
  assert.deepEqual(describeUpdate({ status: "permission_required" }, copy), {
    label: "Installing…",
    disabled: true,
    statusText: "",
  });
  assert.deepEqual(
    describeUpdate(
      { status: "ready_to_install", cached: true, availableVersion: "2026.12.2" },
      copy,
    ),
    {
      label: "Install v2026.12.2",
      disabled: false,
      statusText: "",
    },
  );
  assert.deepEqual(
    describeUpdate(
      { status: "available", cached: false, availableVersion: "2026.12.2", size: 8812544 },
      copy,
    ),
    {
      label: "Update to v2026.12.2 (8.4 MB)",
      disabled: false,
      statusText: "",
    },
  );
  assert.deepEqual(describeUpdate({ status: "up_to_date" }, copy), {
    label: "Check for updates",
    disabled: false,
    statusText: "Up to date.",
  });
  assert.deepEqual(describeUpdate({ status: "error" }, copy), {
    label: "Check for updates",
    disabled: false,
    statusText: "Could not check.",
  });
  // Explicit transient message overrides the native status text.
  assert.deepEqual(
    describeUpdate({ status: "up_to_date" }, copy, { message: "Temporary failure" }),
    {
      label: "Check for updates",
      disabled: false,
      statusText: "Temporary failure",
    },
  );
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

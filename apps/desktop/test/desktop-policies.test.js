// Direct zero-mock unit tests for pure desktop policies hoisted onto their
// owning domain modules.
const assert = require("node:assert/strict");
const { test } = require("node:test");

const {
  aggregateComputerStatus,
  aggregateDriverState,
  computerRestartDelay,
  controllerAwaitingUpdate,
  controllerInUse,
  controllerOnline,
  daemonStartFailure,
} = require("../src/computer");
const { desktopPath, requestPathname, responseSetsHostSession } = require("../src/local-space");
const {
  RELAY_TOKEN_MAX,
  parseRelayToken,
  probeReasonClass,
  relayTokenProblemCode,
  relayTokenProblemMessage,
} = require("../src/remote-access");
const {
  escapeHtml,
  initialLoadUrl,
  isAllowedExternalLink,
  isAllowedMailto,
  isInternalViewLink,
  isLoopbackHostname,
  launcherPageUrl,
  loadErrorPage,
  pickerBounds,
  pickerPageUrl,
} = require("../src/windows");

test("remote-access: parseRelayToken validates visible ASCII, length, spaces, and never echoes secrets", () => {
  assert.deepEqual(parseRelayToken("  tok_abc-123  "), { ok: true, token: "tok_abc-123" });
  assert.deepEqual(parseRelayToken("x".repeat(RELAY_TOKEN_MAX)), {
    ok: true,
    token: "x".repeat(RELAY_TOKEN_MAX),
  });

  const nonString = parseRelayToken(42);
  assert.equal(nonString.ok, false);
  assert.equal(nonString.code, "remote_access.token_invalid");

  for (const emptyInput of ["", "   "]) {
    const empty = parseRelayToken(emptyInput);
    assert.equal(empty.ok, false, JSON.stringify(emptyInput));
    assert.equal(empty.code, "remote_access.token_empty", JSON.stringify(emptyInput));
  }

  for (const control of [
    "secret-line-1\nsecret-line-2",
    "secret\u001btoken",
    "secret\u007ftoken",
  ]) {
    const result = parseRelayToken(control);
    assert.equal(result.ok, false, JSON.stringify(control));
    assert.equal(result.code, "remote_access.token_invalid", JSON.stringify(control));
    assert.equal(result.message.includes("secret"), false);
  }

  for (const nonAsciiInput of ["secret-\u00e9", "邀请码"]) {
    const nonAscii = parseRelayToken(nonAsciiInput);
    assert.equal(nonAscii.ok, false, nonAsciiInput);
    assert.equal(nonAscii.code, "remote_access.token_invalid", nonAsciiInput);
    assert.equal(nonAscii.message.includes("secret-"), false);
    assert.equal(nonAscii.message.includes("邀请码"), false);
  }

  const withSpace = parseRelayToken("secret token");
  assert.equal(withSpace.ok, false);
  assert.equal(withSpace.code, "remote_access.token_invalid");
  assert.equal(withSpace.message.includes("secret"), false);

  const tooLong = parseRelayToken("a".repeat(RELAY_TOKEN_MAX + 1));
  assert.equal(tooLong.ok, false);
  assert.equal(tooLong.code, "remote_access.token_invalid");
  assert.equal(tooLong.message.includes("a".repeat(8)), false);
});

test("remote-access: probeReasonClass and relay token problem helpers map known classes", () => {
  assert.equal(probeReasonClass("tls"), "tls");
  assert.equal(probeReasonClass("host"), "host");
  assert.equal(probeReasonClass("timeout"), "timeout");
  assert.equal(probeReasonClass("invalid"), "unreachable");
  assert.equal(probeReasonClass("other"), "unreachable");
  assert.equal(probeReasonClass(null), "unreachable");

  assert.equal(relayTokenProblemCode("missing"), "remote_access.token_missing");
  assert.equal(relayTokenProblemCode("unreadable"), "remote_access.token_unreadable");
  assert.equal(relayTokenProblemCode(null), "remote_access.token_missing");
  assert.match(relayTokenProblemMessage("missing"), /needs a saved relay invite token/);
  assert.match(relayTokenProblemMessage("unreadable"), /could not be read/);
});

test("windows: external link, loopback, mailto, and internal-link allowlists enforce boundaries", () => {
  for (const host of ["localhost", "127.0.0.1", "[::1]", "neha-abc.localhost", "a.b.localhost"]) {
    assert.equal(isLoopbackHostname(host), true, host);
  }
  for (const host of ["example.com", ".localhost", "a..localhost", "localhost.example", ""]) {
    assert.equal(isLoopbackHostname(host), false, host);
  }

  const base = "https://example.com/";
  const maxLength = base + "a".repeat(4096 - base.length);
  for (const allowed of [
    "https://example.com/docs",
    "https://example.com/a?b=c",
    "http://localhost:7337/chat",
    "http://127.0.0.1:7337/",
    "http://[::1]:7337/",
    "http://neha-0123456789abcdef.localhost:7337/",
    "http://preview.localhost:3000/",
    "mailto:ada@example.com",
    "mailto:ada@example.com?subject=Hello",
    "mailto:a@b?subject=x",
    "mailto:ada@example.com,grace@example.com?subject=Hi",
    "mailto:a@b%2Cc@d",
    "mailto:?subject=Share",
    maxLength,
  ]) {
    assert.equal(isAllowedExternalLink(allowed), true, allowed);
  }
  for (const denied of [
    "javascript:alert(1)",
    "data:text/html,hi",
    "file:///etc/passwd",
    "vbscript:msgbox(1)",
    "blob:https://example.com/a",
    "neha://ui/desktop.html",
    "cmd:calc",
    "ms-msdt:/id",
    "search-ms:query=x",
    "smb://server/share",
    "ftp://example.com/a",
    "ssh://host",
    "tel:+123",
    "http://example.com/a",
    "http://192.168.1.5/",
    "http://[::]/",
    "http://[::ffff:127.0.0.1]/",
    "http://0.0.0.0/",
    "http://127.0.0.2/",
    "http://.localhost/",
    "http://localhost./",
    "http://foo.localhost.evil.com/",
    "http://localhost@evil.com/",
    "http://user:pass@localhost/",
    "https://user:pass@example.com/",
    "https://",
    "mailto:",
    "mailto:user",
    "mailto:not-an-address",
    "mailto:user name@example.com",
    "mailto://evil.com",
    "mailto://evil.com?subject=x",
    "mailto://host/ada@example.com",
    "mailto:///evil.com",
    "mailto:/etc/passwd",
    "mailto:/foo",
    "mailto:\\foo",
    "mailto:-foo",
    "mailto:-flag@example.com",
    "mailto:a@b,-x@y",
    "mailto:%2Dx@y?subject=1",
    "mailto:-x@y?subject=1",
    "mailto:a@b,//x@y",
    "mailto:a@b,",
    "mailto:a@b%2C-evil@x",
    "mailto:a@b%2c-evil@x?subject=1",
    "mailto:a@b%2C",
    "mailto:a@b%2C%2Ftmp@x",
    "mailto:a@b%ZZ",
    "mailto:a@b%2",
    "mailto:ada@example.com%0d%0aBcc:evil@example.com",
    "mailto:user@example.com%0aBcc:x@y.com",
    "mailto:user@example.com%0DBcc:x@y.com",
    "mailto:user@example.com%00",
    "mailto:us%09er@example.com",
    "https://example.com/\n",
    "https://example.com/\nfoo",
    "https://example.com/\x7f",
    "https://example.com/\x00",
    "a".repeat(4097),
    `https://example.com/${"a".repeat(4100)}`,
    "",
    "not a url",
    "//example.com/a",
    "///example.com",
    null,
    7,
  ]) {
    assert.equal(isAllowedExternalLink(denied), false, String(denied));
  }

  assert.equal(isAllowedMailto(new URL("mailto:ada@example.com"), "mailto:ada@example.com"), true);
  assert.equal(
    isAllowedMailto(new URL("mailto:ada@example.com%0a"), "mailto:ada@example.com%0a"),
    false,
  );

  const localOrigin = "http://neha-0123456789abcdef.localhost:7337";
  assert.equal(isInternalViewLink(localOrigin, null, `${localOrigin}/chats/1`), true);
  assert.equal(isInternalViewLink("http://127.0.0.1:7337", null, `${localOrigin}/chats/1`), true);
  assert.equal(isInternalViewLink(localOrigin, null, "http://127.0.0.1:7337/chats/1"), true);
  assert.equal(
    isInternalViewLink("https://space.example", "https://root.example", "https://root.example/"),
    true,
  );
  assert.equal(
    isInternalViewLink("https://space.example", "https://root.example", "https://other.example/"),
    false,
  );
  assert.equal(isInternalViewLink("https://space.example", null, "not a url"), false);
  assert.equal(isInternalViewLink("https://space.example", null, "data:text/html,hi"), false);
});

test("windows: escapeHtml, loadErrorPage, pickerBounds, and page URL builders stay deterministic", () => {
  assert.equal(
    escapeHtml(`<script attr="1" & '2'>`),
    "&lt;script attr=&quot;1&quot; &amp; &#39;2&#39;&gt;",
  );

  const darkZh = loadErrorPage(
    { loadFailedTitle: "A < B", loadFailedMessage: `Try "again" & reload` },
    true,
    "zh-CN",
  );
  assert.match(darkZh, /<html lang="zh-CN">/);
  assert.match(darkZh, /color-scheme: dark/);
  assert.match(darkZh, /--err-ground: #0a0a0a/);
  assert.match(darkZh, /<h1>A &lt; B<\/h1>/);
  assert.match(darkZh, /<p>Try &quot;again&quot; &amp; reload<\/p>/);

  const lightEn = loadErrorPage({ loadFailedTitle: "Offline", loadFailedMessage: "Retry" }, false);
  assert.match(lightEn, /<html lang="en-US">/);
  assert.match(lightEn, /color-scheme: light/);
  assert.match(lightEn, /--err-ground: #ffffff/);

  // Anchored picker stays clamped inside the window with margins.
  assert.deepEqual(pickerBounds(1200, 800, { anchor: { x: 54, y: 13, height: 34 } }), {
    x: 50,
    y: 53,
    width: 320,
    height: 460,
  });
  assert.deepEqual(pickerBounds(720, 520, { anchor: { x: 900, y: 600, height: 20 } }), {
    x: 388,
    y: 300,
    width: 320,
    height: 208,
  });
  // Unanchored picker centers horizontally at y=56.
  assert.deepEqual(pickerBounds(1000, 700), { x: 340, y: 56, width: 320, height: 460 });

  assert.equal(
    pickerPageUrl({ x: 50, y: 53, width: 320, height: 460 }, "zh-CN"),
    "neha://ui/spaces.html?x=50&y=53&w=320&h=460&locale=zh-CN",
  );
  assert.equal(
    pickerPageUrl({ x: 12, y: 56, width: 320, height: 460 }, "fr-FR&evil=1"),
    "neha://ui/spaces.html?x=12&y=56&w=320&h=460",
  );

  assert.equal(launcherPageUrl(), "neha://ui/desktop.html");
  assert.equal(
    launcherPageUrl(true, "https://acme.example", { locale: "zh-CN" }),
    "neha://ui/desktop.html?remote-access=1&return=https%3A%2F%2Facme.example&locale=zh-CN",
  );
  assert.equal(
    launcherPageUrl(false, "https://acme.example", { locale: "bad", fallbackLocale: "en-US" }),
    "neha://ui/desktop.html?locale=en-US",
  );
  assert.equal(
    launcherPageUrl(false, null, { recovery: true, locale: "zh-CN" }),
    "neha://ui/desktop.html?recovery=1&locale=zh-CN",
  );

  assert.equal(
    initialLoadUrl("http://neha-abc.localhost:7337/", "connect-phone"),
    "http://neha-abc.localhost:7337/#connect-phone",
  );
  // Setup token and existing fragments are preserved untouched.
  assert.equal(
    initialLoadUrl("http://neha-abc.localhost:7337/setup#token123", "connect-phone"),
    "http://neha-abc.localhost:7337/setup#token123",
  );
  assert.equal(
    initialLoadUrl("http://neha-abc.localhost:7337/setup", "connect-phone"),
    "http://neha-abc.localhost:7337/setup",
  );
  assert.equal(
    initialLoadUrl("http://neha-abc.localhost:7337/#existing", "connect-phone"),
    "http://neha-abc.localhost:7337/#existing",
  );
  assert.equal(initialLoadUrl("not a url", "connect-phone"), "not a url");
});

test("computer: restart backoff, controller state predicates, status aggregation, and failure mapping", () => {
  assert.equal(computerRestartDelay(0), 1_000);
  assert.equal(computerRestartDelay(1), 2_000);
  assert.equal(computerRestartDelay(5), 32_000);
  assert.equal(computerRestartDelay(6), 60_000);
  assert.equal(computerRestartDelay(100), 60_000);
  assert.equal(computerRestartDelay(-3), 1_000);
  assert.equal(computerRestartDelay(Number.NaN, { baseMs: 10, maxMs: 50 }), 10);
  assert.equal(computerRestartDelay(2, { baseMs: 10, maxMs: 50 }), 40);
  assert.equal(computerRestartDelay(3, { baseMs: 10, maxMs: 50 }), 50);

  for (const status of [
    "Online",
    "Being watched remotely",
    "Controlled remotely",
    "Update available",
  ]) {
    assert.equal(controllerOnline({ status }), true, status);
  }
  for (const status of ["Offline", "Needs update", "Space needs update"]) {
    assert.equal(controllerOnline({ status }), false, status);
  }

  assert.equal(controllerAwaitingUpdate({ status: "Needs update" }), true);
  assert.equal(controllerAwaitingUpdate({ status: "Space needs update" }), true);
  assert.equal(controllerAwaitingUpdate({ status: "Update available" }), false);
  assert.equal(controllerAwaitingUpdate({ status: "Online" }), false);

  assert.equal(controllerInUse({ activity: undefined }, 1000), false);
  assert.equal(controllerInUse({ activity: { until: 1000 } }, 1000), false);
  assert.equal(controllerInUse({ activity: { until: 1001 } }, 1000), true);

  const ctrl = (key, status, extras = {}) => ({
    key,
    status,
    phase: status === "Offline" ? "offline" : "online",
    activity: undefined,
    ...extras,
  });
  const now = 5_000;
  const useName = (c) => (c.key === "local" ? "your Local Space" : (c.label ?? c.key));

  assert.equal(aggregateComputerStatus([], { now }), "Offline");
  assert.equal(
    aggregateComputerStatus([ctrl("local", "Offline", { phase: "pairing" })], { now }),
    "Pairing",
  );
  assert.equal(aggregateComputerStatus([ctrl("local", "Online")], { now }), "Online");
  assert.equal(
    aggregateComputerStatus([ctrl("local", "Online"), ctrl("acme", "Online")], { now }),
    "Online (2 Spaces)",
  );
  assert.equal(
    aggregateComputerStatus([ctrl("local", "Online"), ctrl("acme", "Update available")], { now }),
    "Update available",
  );
  assert.equal(
    aggregateComputerStatus(
      [ctrl("local", "Update available"), ctrl("acme", "Space needs update")],
      { now },
    ),
    "Space needs update",
  );
  assert.equal(
    aggregateComputerStatus([ctrl("local", "Space needs update"), ctrl("acme", "Needs update")], {
      now,
    }),
    "Needs update",
  );
  assert.equal(
    aggregateComputerStatus(
      [
        ctrl("local", "Needs update"),
        ctrl("acme", "Online", { label: "Acme", activity: { until: now + 1000 } }),
      ],
      { now, useName },
    ),
    "In use by Acme",
  );
  assert.equal(
    aggregateComputerStatus(
      [
        ctrl("local", "Online", { activity: { until: now + 1000 } }),
        ctrl("acme", "Being watched remotely"),
      ],
      { now, useName },
    ),
    "Being watched remotely",
  );
  assert.equal(
    aggregateComputerStatus(
      [ctrl("local", "Being watched remotely"), ctrl("acme", "Controlled remotely")],
      { now },
    ),
    "Controlled remotely",
  );

  assert.equal(aggregateDriverState([]), undefined);
  assert.equal(aggregateDriverState([{ driverState: "installed" }]), "installed");
  assert.equal(
    aggregateDriverState([{ driverState: "installed" }, { driverState: "unavailable" }]),
    "unavailable",
  );
  assert.equal(
    aggregateDriverState([{ driverState: "unavailable" }, { driverState: "installing" }]),
    "installing",
  );

  assert.deepEqual(
    daemonStartFailure(new Error("its working directory overlaps another Space's")),
    {
      ok: false,
      message: "This computer's working directory overlaps another Space's.",
      paired: true,
    },
  );
  assert.deepEqual(daemonStartFailure(new Error("secret /path/token leak")), {
    ok: false,
    message: "The Local Computer could not start.",
    paired: true,
  });
});

test("local-space: requestPathname, responseSetsHostSession, and desktopPath handle edge cases", () => {
  assert.equal(requestPathname("http://neha-abc.localhost:7337/api/me?x=1"), "/api/me");
  assert.equal(requestPathname("not a url"), null);

  assert.equal(responseSetsHostSession(null), false);
  assert.equal(responseSetsHostSession({ "content-type": ["application/json"] }), false);
  assert.equal(responseSetsHostSession({ "set-cookie": ["other=1; Path=/"] }), false);
  assert.equal(
    responseSetsHostSession({ "Set-Cookie": ["neha_host=session-tok; HttpOnly; SameSite=Strict"] }),
    true,
  );
  assert.equal(
    responseSetsHostSession({
      "set-cookie": "theme=dark; Path=/, __Host-neha_host=abc; Secure; HttpOnly",
    }),
    true,
  );
  assert.equal(
    responseSetsHostSession({
      "set-cookie": "neha_host=; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
    }),
    false,
  );

  const darwin = desktopPath("/usr/bin:/usr/local/bin", {
    platform: "darwin",
    home: "/Users/ada",
    readdirSync: () => ["v20.11.0", "v22.5.0"],
    join: (...parts) => parts.join("/"),
  });
  assert.deepEqual(darwin.split(":"), [
    "/usr/bin",
    "/usr/local/bin",
    "/opt/homebrew/bin",
    "/opt/homebrew/sbin",
    "/Users/ada/.local/bin",
    "/Users/ada/.cargo/bin",
    "/Users/ada/.volta/bin",
    "/Users/ada/.bun/bin",
    "/Users/ada/.deno/bin",
    "/Users/ada/.nvm/versions/node/v22.5.0/bin",
    "/Users/ada/.nvm/versions/node/v20.11.0/bin",
  ]);

  const linux = desktopPath("", {
    platform: "linux",
    home: "/home/ada",
    readdirSync: () => {
      throw new Error("ENOENT");
    },
    join: (...parts) => parts.join("/"),
  });
  assert.equal(linux.includes("/opt/homebrew/bin"), false);
  assert.equal(linux.startsWith("/usr/local/bin:"), true);
  assert.equal(linux.includes("/home/ada/.cargo/bin"), true);
});

const assert = require("node:assert/strict");
const { test } = require("node:test");

const {
  LOCAL_KEY,
  REMOTE_ACCESS_DEFAULTS,
  addressOf,
  desktopPowerConfig,
  setDesktopPower,
  canonicalRootLogin,
  catalogRoots,
  classifySpaceInput,
  customHandoffCandidate,
  customSpaceOriginsForRoot,
  emptyModel,
  emptyRemoteAccess,
  evictionVictim,
  extractConnectCode,
  hasOtherViewOnHost,
  healModel,
  isCustomSpaceOrigin,
  isDirectSubdomainOf,
  isSingleOriginRoot,
  isSpaceToRootTarget,
  nextAfterRemoval,
  savedRootFor,
  singleOriginRootFor,
  savedViews,
  normalizeExternalOrigin,
  normalizeDirectCaSha256,
  normalizeDirectRelayUrl,
  normalizeRelayUrl,
  needsSpaceRestart,
  normalizeRemoteUrl,
  normalizedRoot,
  isSpaceCookie,
  isHostCookie,
  isConsolePath,
  isRootEntryPath,
  mergeCatalog,
  readModel,
  remoteAccessConfig,
  readRemoteAccess,
  rememberedRemoteUrl,
  rootHandoff,
  rootNavigationAllowed,
  rootReturnAllowed,
  rename,
  serialize,
  setLocale,
  setRemoteBootstrap,
  setRemoteLocalComputer,
  setQuitOnClose,
  setTimeZone,
  settledRemoteUrl,
  sameRemoteAccess,
  spaceEntries,
  spaceLabel,
  withLocal,
  withRemote,
  withRemoteAccess,
  withoutRemote,
  validateRemoteAccess,
  validateSpaceBootstrap,
} = require("../src/selection");

test("accepts an https Space and keeps its path", () => {
  assert.equal(
    normalizeRemoteUrl(" https://space.example.com/chat "),
    "https://space.example.com/chat",
  );
});

test("accepts loopback http for local development", () => {
  assert.equal(normalizeRemoteUrl("http://127.0.0.1:7337"), "http://127.0.0.1:7337/");
  assert.equal(
    normalizeRemoteUrl("http://neha-abc.localhost:7337"),
    "http://neha-abc.localhost:7337/",
  );
});

test("refuses plaintext remote Spaces", () => {
  assert.throws(() => normalizeRemoteUrl("http://space.example.com"), /https/);
});

test("refuses addresses carrying credentials", () => {
  assert.throws(() => normalizeRemoteUrl("https://user:secret@space.example.com"), /credentials/);
});

test("refuses values that are not URLs", () => {
  assert.throws(() => normalizeRemoteUrl("space.example.com"), /address/);
});

test("classifies Space addresses, direct connect codes, and mixed links", () => {
  const code = "neha-connect/1:AQDtSSjGKNHCxurpAziQWZVhKVknOlxj-TY2wUYUrIc30QE";
  const link = `https://space.example.com/#p2p=${encodeURIComponent(code)}`;
  assert.equal(extractConnectCode(` ${code} `), code);
  assert.deepEqual(classifySpaceInput(` ${code} `), { kind: "direct", code });
  assert.deepEqual(classifySpaceInput(link), { kind: "direct", code });
  assert.equal(
    extractConnectCode(`https://space.example.com/#other=1&p2p=${encodeURIComponent(code)}`),
    code,
  );
  assert.deepEqual(classifySpaceInput("https://space.example.com/chat"), {
    kind: "url",
    url: "https://space.example.com/chat",
  });
  assert.deepEqual(classifySpaceInput("http://127.0.0.1:7337"), {
    kind: "url",
    url: "http://127.0.0.1:7337/",
  });
  for (const bad of [
    "",
    "   ",
    "not an address",
    "neha-connect/1:",
    "neha-connect/1:not valid",
    "https://space.example.com/#p2p=",
    "https://space.example.com/#p2p=other",
    `https://user:secret@space.example.com/#p2p=${encodeURIComponent(code)}`,
    `ftp://space.example.com/#p2p=${encodeURIComponent(code)}`,
    `not a url#p2p=${encodeURIComponent(code)}`,
  ]) {
    assert.equal(classifySpaceInput(bad), null, bad);
  }
});

test("a saved direct Space keeps its stable peer origin and pairing metadata", () => {
  const direct = {
    version: 1,
    peerOrigin: "https://abcdefgh12345678.p2p.neha.invalid",
    stateFile: "/profile/direct/abcdefgh12345678.state.json",
    cookieName: "neha_host",
    spaceId: "space-1",
    spaceAddress: "home",
    spaceName: "Home",
  };
  const model = withRemote(emptyModel(), "https://abcdefgh12345678.p2p.neha.invalid/", {
    direct,
    name: "Home",
  });
  assert.equal(model.remotes[0].url, "https://abcdefgh12345678.p2p.neha.invalid/");
  assert.equal(model.remotes[0].name, "Home");
  assert.deepEqual(model.remotes[0].direct, direct);
  assert.equal(model.last, "https://abcdefgh12345678.p2p.neha.invalid");
  const body = serialize(model);
  assert.deepEqual(body.remotes[0].direct, direct);
  assert.deepEqual(readModel(body), model);
  assert.deepEqual(
    rename(model, "https://abcdefgh12345678.p2p.neha.invalid", "Work").remotes[0].direct,
    direct,
  );

  // Malformed direct metadata is never trusted back into the model.
  const bad = readModel({
    version: 3,
    remotes: [
      {
        url: "https://space.example.com",
        direct: { version: 1, peerOrigin: "https://evil.example", stateFile: "/tmp/x" },
      },
    ],
  });
  assert.equal(bad.remotes[0].direct, undefined);
  assert.equal(serialize(bad).remotes[0].direct, undefined);
});

test("Direct access is on by default and its own changes restart a Local Space", () => {
  assert.equal(emptyRemoteAccess().direct, true);
  assert.equal(emptyRemoteAccess().directRelayUrl, "");
  assert.equal(readRemoteAccess({}).direct, true);
  assert.equal(readRemoteAccess({ direct: false }).direct, false);
  assert.equal(readRemoteAccess({ direct: "no" }).direct, true);

  const off = emptyRemoteAccess();
  assert.equal(needsSpaceRestart(off, { ...off, direct: false }), true);
  assert.equal(needsSpaceRestart({ ...off, direct: false }, off), true);
  assert.equal(
    needsSpaceRestart(off, { ...off, directRelayUrl: "https://relay.example.com" }),
    true,
  );
  assert.equal(
    needsSpaceRestart(
      { ...off, directRelayUrl: "https://relay.example.com" },
      { ...off, directRelayUrl: "https://relay.example.com" },
    ),
    false,
  );
  assert.equal(
    needsSpaceRestart(
      { ...off, direct: false },
      { ...off, direct: false, directRelayUrl: "https://relay.example.com" },
    ),
    false,
  );

  const relay = validateRemoteAccess({
    ...emptyRemoteAccess(),
    directRelayUrl: " https://direct-relay.example.com/ ",
  });
  assert.equal(relay.ok, true);
  assert.equal(relay.config.directRelayUrl, "https://direct-relay.example.com");
  for (const directRelayUrl of ["http://relay.example.com", "https://relay.example.com/path", 42]) {
    const refused = validateRemoteAccess({ ...emptyRemoteAccess(), directRelayUrl });
    assert.equal(refused.ok, false, String(directRelayUrl));
    assert.equal(refused.code, "remote_access.direct_relay_invalid", String(directRelayUrl));
  }
  // A save from a shell before Direct existed keeps the saved switch as-is.
  const offDirect = { ...emptyRemoteAccess(), direct: false };
  assert.equal(
    validateRemoteAccess(
      { enabled: true, mode: "proxy", externalOrigin: "https://pc.example" },
      offDirect,
    ).config.direct,
    false,
  );
  assert.equal(normalizeDirectRelayUrl("https://127.0.0.1:8443"), "https://127.0.0.1:8443");
});

test("A direct relay fingerprint is saved in lower case, belongs to its relay, and restarts with it", () => {
  const off = emptyRemoteAccess();
  assert.equal(off.directCaSha256, "");
  const FINGERPRINT = "AB12CD34EF56AB12CD34EF56AB12CD34EF56AB12CD34EF56AB12CD34EF56AB12";
  assert.equal(normalizeDirectCaSha256(` ${FINGERPRINT} `), FINGERPRINT.toLowerCase());
  // Only 64 hexadecimal digits in one piece: shorter, longer, non-hex, spaced
  // out, or not text at all.
  for (const bad of ["", "ab", "z".repeat(64), `${"ab".repeat(31)} `, "ab ".repeat(32), 42, null]) {
    assert.throws(() => normalizeDirectCaSha256(bad), /64 hexadecimal/, String(bad));
  }

  const pinned = validateRemoteAccess({
    ...off,
    directRelayUrl: "https://relay.example.com",
    directCaSha256: FINGERPRINT,
  });
  assert.equal(pinned.ok, true);
  assert.equal(pinned.config.directCaSha256, FINGERPRINT.toLowerCase());
  // A fingerprint that is not 64 hexadecimal digits is refused while a relay
  // is named, in the shell's own words.
  for (const bad of ["not-a-fingerprint", "ab".repeat(63), 42]) {
    const refused = validateRemoteAccess({
      ...off,
      directRelayUrl: "https://relay.example.com",
      directCaSha256: bad,
    });
    assert.equal(refused.ok, false, String(bad));
    assert.equal(refused.code, "remote_access.direct_ca_invalid", String(bad));
  }

  // Clearing the relay address clears its fingerprint, and whatever the page
  // left in the field is neither validated nor refused.
  const cleared = validateRemoteAccess(
    { ...off, directRelayUrl: "", directCaSha256: "not-a-fingerprint" },
    pinned.config,
  );
  assert.equal(cleared.ok, true);
  assert.equal(cleared.config.directRelayUrl, "");
  assert.equal(cleared.config.directCaSha256, "");
  // A page that sends no fingerprint keeps the saved one beside its relay; an
  // empty one drops the pin.
  const { directCaSha256: _omitted, ...beforeTheField } = off;
  const kept = validateRemoteAccess(
    { ...beforeTheField, directRelayUrl: "https://relay.example.com" },
    pinned.config,
  );
  assert.equal(kept.config.directCaSha256, FINGERPRINT.toLowerCase());
  const dropped = validateRemoteAccess(
    { ...off, directRelayUrl: "https://relay.example.com", directCaSha256: " " },
    pinned.config,
  );
  assert.equal(dropped.config.directCaSha256, "");

  // The saved file round-trips the fingerprint; a hand-edited unusable one,
  // or one beside no relay, reads as none instead of refusing the launch.
  const model = withRemoteAccess(emptyModel(), pinned.config);
  assert.equal(readModel(serialize(model)).remoteAccess.directCaSha256, FINGERPRINT.toLowerCase());
  assert.equal(readRemoteAccess({ ...pinned.config, directCaSha256: "nope" }).directCaSha256, "");
  assert.equal(readRemoteAccess({ ...pinned.config, directRelayUrl: "" }).directCaSha256, "");

  // A changed fingerprint restarts a running Local Space the way its relay
  // address does, and only while Direct access is on.
  const a = "ab".repeat(32);
  const b = "cd".repeat(32);
  const withRelay = { ...off, directRelayUrl: "https://relay.example.com" };
  assert.equal(
    needsSpaceRestart({ ...withRelay, directCaSha256: a }, { ...withRelay, directCaSha256: b }),
    true,
  );
  assert.equal(
    needsSpaceRestart({ ...withRelay, directCaSha256: a }, { ...withRelay, directCaSha256: a }),
    false,
  );
  assert.equal(
    needsSpaceRestart(
      { ...withRelay, direct: false, directCaSha256: a },
      { ...withRelay, direct: false, directCaSha256: b },
    ),
    false,
  );
  assert.equal(
    sameRemoteAccess({ ...withRelay, directCaSha256: a }, { ...withRelay, directCaSha256: b }),
    false,
  );
  assert.equal(
    sameRemoteAccess({ ...withRelay, directCaSha256: a }, { ...withRelay, directCaSha256: a }),
    true,
  );
  // Case alone is no difference: the saved form is lower case either way.
  assert.equal(
    sameRemoteAccess(
      { ...withRelay, directCaSha256: a },
      { ...withRelay, directCaSha256: a.toUpperCase() },
    ),
    true,
  );
});

test("Remote Access is off with fixed defaults and old files read them", () => {
  assert.deepEqual(emptyRemoteAccess(), {
    enabled: false,
    mode: "relay",
    relayUrl: "",
    externalOrigin: "",
    port: 7337,
    preventSleep: true,
    trustedProxies: "127.0.0.1,::1",
    direct: true,
    directRelayUrl: "",
    directCaSha256: "",
  });
  assert.deepEqual(emptyModel().remoteAccess, REMOTE_ACCESS_DEFAULTS);
  // A file written before Remote Access existed reads the off defaults at
  // every saved version.
  for (const body of [
    { version: 3 },
    { version: 3, local: {} },
    { version: 2, local: { localComputer: false } },
    { version: 1, mode: "local" },
  ]) {
    assert.deepEqual(readModel(body).remoteAccess, emptyRemoteAccess(), JSON.stringify(body));
  }
});

test("a saved SingleOrigin Console address reads back as the Space origin", () => {
  const model = readModel({
    version: 3,
    remotes: [{ url: "https://neha.example.com/console/account", addressMode: "single_origin" }],
  });
  assert.equal(model.remotes[0].url, "https://neha.example.com/");
  assert.equal(model.remotes[0].addressMode, "single_origin");

  // A Subdomain Space's own path is untouched; only a shared-origin Console
  // address is normalized.
  const subdomain = readModel({
    version: 3,
    remotes: [{ url: "https://work.example.com/console/account" }],
  });
  assert.equal(subdomain.remotes[0].url, "https://work.example.com/console/account");
});

test("Remote Access settings round-trip through the saved file", () => {
  const model = withRemoteAccess(emptyModel(), {
    enabled: true,
    externalOrigin: "https://my-pc.tailnet.ts.net",
    port: 8443,
    preventSleep: false,
    trustedProxies: "10.0.0.0/8,fd00::/8",
    direct: true,
    directRelayUrl: "",
    directCaSha256: "",
  });
  const body = serialize(model);
  assert.deepEqual(body.remoteAccess, {
    enabled: true,
    // A record without a mode that was enabled migrated to the proxy mode.
    mode: "proxy",
    relayUrl: "",
    externalOrigin: "https://my-pc.tailnet.ts.net",
    port: 8443,
    preventSleep: false,
    trustedProxies: "10.0.0.0/8,fd00::/8",
    direct: true,
    directRelayUrl: "",
    directCaSha256: "",
  });
  assert.deepEqual(readModel(body), model);
});

test("saved Remote Access records without a valid mode migrate by enabled state", () => {
  const legacy = {
    enabled: true,
    externalOrigin: "https://my-pc.tailnet.ts.net",
    port: 8443,
    preventSleep: false,
    trustedProxies: "10.0.0.0/8",
  };
  assert.deepEqual(readRemoteAccess({ ...legacy, mode: "bogus" }), {
    enabled: true,
    mode: "proxy",
    relayUrl: "",
    externalOrigin: "https://my-pc.tailnet.ts.net",
    port: 8443,
    preventSleep: false,
    trustedProxies: "10.0.0.0/8",
    direct: true,
    directRelayUrl: "",
    directCaSha256: "",
  });
  const disabled = readModel({
    version: 3,
    remoteAccess: { enabled: false, externalOrigin: "https://my-pc.tailnet.ts.net" },
  });
  assert.equal(disabled.remoteAccess.mode, "relay");
  assert.equal(disabled.remoteAccess.externalOrigin, "https://my-pc.tailnet.ts.net");

  const explicit = readRemoteAccess({
    enabled: true,
    mode: "relay",
    relayUrl: "https://relay.example.com/",
  });
  assert.equal(explicit.mode, "relay");
  assert.equal(explicit.relayUrl, "https://relay.example.com");
  // A hand-edited invalid relay address stays empty rather than reaching a launch.
  assert.equal(
    readRemoteAccess({ enabled: true, mode: "relay", relayUrl: "http://relay.example.com" })
      .relayUrl,
    "",
  );

  const body = serialize(
    withRemoteAccess(emptyModel(), {
      enabled: true,
      mode: "relay",
      relayUrl: "https://relay.example.com/",
    }),
  );
  assert.deepEqual(body.remoteAccess, {
    enabled: true,
    mode: "relay",
    relayUrl: "https://relay.example.com",
    externalOrigin: "",
    port: 7337,
    preventSleep: true,
    trustedProxies: "127.0.0.1,::1",
    direct: true,
    directRelayUrl: "",
    directCaSha256: "",
  });
});

test("the relay origin is one canonical https DNS origin", () => {
  assert.equal(normalizeRelayUrl("https://relay.example.com"), "https://relay.example.com");
  assert.equal(normalizeRelayUrl(" https://RELAY.example.com/ "), "https://relay.example.com");
  assert.equal(
    normalizeRelayUrl("https://relay.example.com:8443/"),
    "https://relay.example.com:8443",
  );
  // A bare DNS host defaults to https, the same rule the CLI's --relay uses.
  assert.equal(normalizeRelayUrl("relay.example.com"), "https://relay.example.com");
  assert.equal(normalizeRelayUrl(" RELAY.example.com/ "), "https://relay.example.com");
  assert.equal(normalizeRelayUrl("relay.example.com:8443"), "https://relay.example.com:8443");
  for (const [value, pattern] of [
    ["", /relay address/],
    ["/relay.example.com", /relay address/],
    ["//relay.example.com", /relay address/],
    ["http://relay.example.com", /https/],
    ["relay.example.com/path", /origin/],
    ["relay.example.com?q=1", /origin/],
    ["relay.example.com#frag", /origin/],
    ["user:secret@relay.example.com", /credentials/],
    ["localhost", /computer/],
    ["127.0.0.1", /DNS host/],
    ["https://user:secret@relay.example.com", /credentials/],
    ["https://relay.example.com/path", /origin/],
    ["https://relay.example.com/?q=1", /origin/],
    ["https://relay.example.com/#frag", /origin/],
    ["https://localhost", /computer/],
    ["https://relay.localhost", /computer/],
    ["https://127.0.0.1", /DNS host/],
    ["https://[::1]", /DNS host/],
    ["https://0.0.0.0", /DNS host/],
    ["https://relay", /public DNS host/],
    ["https://relay.example.com.", /public DNS host/],
  ]) {
    assert.throws(() => normalizeRelayUrl(value), pattern, String(value));
  }
});

test("relay validation canonicalizes a bare host while enabled", () => {
  const validated = validateRemoteAccess({
    enabled: true,
    mode: "relay",
    relayUrl: "relay.example.com",
  });
  assert.equal(validated.ok, true);
  assert.equal(validated.config.relayUrl, "https://relay.example.com");
  const refused = validateRemoteAccess({
    enabled: true,
    mode: "relay",
    relayUrl: "http://relay.example.com",
  });
  assert.equal(refused.ok, false);
  assert.equal(refused.code, "remote_access.relay_url_invalid");
  assert.match(refused.message, /https/);
});

test("the external origin is one canonical https origin without a trailing slash", () => {
  assert.equal(
    normalizeExternalOrigin("https://my-pc.tailnet.ts.net"),
    "https://my-pc.tailnet.ts.net",
  );
  assert.equal(
    normalizeExternalOrigin(" https://my-pc.tailnet.ts.net/ "),
    "https://my-pc.tailnet.ts.net",
  );
  assert.equal(normalizeExternalOrigin("https://pc.example:8443/"), "https://pc.example:8443");
});

test("Remote Access refuses every external address a proxy cannot front", () => {
  const base = {
    ...emptyRemoteAccess(),
    enabled: true,
    mode: "proxy",
    externalOrigin: "https://my-pc.tailnet.ts.net",
  };
  const refusals = [
    ["http://my-pc.tailnet.ts.net", /https/],
    ["my-pc.tailnet.ts.net", /address/],
    ["https://user:secret@my-pc.tailnet.ts.net", /credentials/],
    ["https://my-pc.tailnet.ts.net/chat", /origin/],
    ["https://my-pc.tailnet.ts.net/?space=1", /origin/],
    ["https://my-pc.tailnet.ts.net/#fragment", /origin/],
    ["https://localhost", /computer/],
    ["https://localhost.", /computer/],
    ["https://space.localhost:8443", /computer/],
    ["https://127.0.0.1", /computer/],
    ["https://127.10.0.2:8443", /computer/],
    ["https://[::1]:8443", /computer/],
    ["https://[::ffff:127.0.0.1]", /computer/],
    ["https://0.0.0.0", /computer/],
    ["https://[::]", /computer/],
  ];
  for (const [externalOrigin, pattern] of refusals) {
    const result = validateRemoteAccess({ ...base, externalOrigin });
    assert.equal(result.ok, false, externalOrigin);
    assert.equal(result.code, "remote_access.origin_invalid", externalOrigin);
    assert.match(result.message, pattern, externalOrigin);
  }
});

test("Remote Access refuses ports outside 1024 to 65535", () => {
  const base = {
    ...emptyRemoteAccess(),
    enabled: true,
    mode: "proxy",
    externalOrigin: "https://my-pc.tailnet.ts.net",
  };
  for (const port of [0, 80, 1023, 65536, 3.5, "7337", null, Number.NaN]) {
    const result = validateRemoteAccess({ ...base, port });
    assert.equal(result.ok, false, String(port));
    assert.equal(result.code, "remote_access.port_invalid", String(port));
    assert.match(result.message, /port/);
  }
  assert.equal(validateRemoteAccess({ ...base, port: 1024 }).ok, true);
  assert.equal(validateRemoteAccess({ ...base, port: 65535 }).ok, true);
});

test("Remote Access refuses a proxy list the Space could not parse", () => {
  const base = {
    ...emptyRemoteAccess(),
    enabled: true,
    mode: "proxy",
    externalOrigin: "https://my-pc.tailnet.ts.net",
  };
  for (const trustedProxies of [
    "127.0.0.1;::1",
    "127.0.0.1 ::1",
    "proxy.example.com?x=1",
    "x".repeat(513),
    // A prefix must fit the address family and be complete.
    "127.0.0.1/99",
    "::1/129",
    "1.2.3.4/",
    "1.2.3.4/-1",
    "127.0.0.1/024",
    // Rust parses a bare IpAddr/CIDR, which carries no zone identifier.
    "fe80::1%eth0/64",
    "fe80::1%eth0",
    // Empty entries and malformed hostnames are refused, not passed on.
    "a,,b",
    "127.0.0.1, ,::1",
    ",127.0.0.1",
    "proxy..example.com",
    "proxy.example.com.",
    "host_name.example.com",
    `${"a".repeat(64)}.example.com`,
    `${"a".repeat(63)}.${"b".repeat(63)}.${"c".repeat(63)}.${"d".repeat(63)}.example`,
    42,
    null,
  ]) {
    const result = validateRemoteAccess({ ...base, trustedProxies });
    assert.equal(result.ok, false, String(trustedProxies));
    assert.equal(result.code, "remote_access.trusted_proxies_invalid", String(trustedProxies));
    assert.match(result.message, /trusted proxies/);
  }
  for (const trustedProxies of [
    "127.0.0.1,::1",
    "10.0.0.0/8,192.168.0.0/16",
    "fd00::/8",
    "fe80::1/64",
    "127.0.0.1/32,fd00::/128",
    "0.0.0.0/0,::/0",
    "proxy.example.com,my-pc.tailnet.ts.net",
    "LOCALHOST",
    // An empty list is valid: the Space trusts no proxy at all.
    "",
  ]) {
    assert.equal(validateRemoteAccess({ ...base, trustedProxies }).ok, true, trustedProxies);
  }
});

test("an empty trusted-proxy list means trust no proxy and survives a save", () => {
  const base = {
    ...emptyRemoteAccess(),
    enabled: true,
    mode: "proxy",
    externalOrigin: "https://my-pc.tailnet.ts.net",
    trustedProxies: "",
  };
  const validated = validateRemoteAccess(base);
  assert.equal(validated.ok, true);
  assert.equal(validated.config.trustedProxies, "");

  const model = withRemoteAccess(emptyModel(), validated.config);
  assert.equal(model.remoteAccess.trustedProxies, "");
  const reloaded = readModel(serialize(model));
  assert.equal(reloaded.remoteAccess.trustedProxies, "");
  assert.equal(remoteAccessConfig(reloaded).trustedProxies, "");

  // Disabling keeps an empty list as the User's choice, not the default.
  const off = validateRemoteAccess({ ...base, enabled: false }, validated.config);
  assert.equal(off.ok, true);
  assert.equal(off.config.trustedProxies, "");
});

test("only a launch-changing Remote Access edit needs a Space restart", () => {
  const off = emptyRemoteAccess();
  const on = {
    ...off,
    enabled: true,
    mode: "proxy",
    externalOrigin: "https://my-pc.tailnet.ts.net",
  };
  assert.equal(needsSpaceRestart(off, on), true, "enabling changes the launch");
  assert.equal(needsSpaceRestart(on, { ...on, enabled: false }), true, "disabling changes it back");
  assert.equal(needsSpaceRestart(on, { ...on }), false);
  assert.equal(needsSpaceRestart(on, { ...on, preventSleep: false }), false);

  // Drafts saved while Remote Access is off are for a later start only.
  assert.equal(needsSpaceRestart(off, { ...off, port: 7443 }), false);
  assert.equal(needsSpaceRestart(off, { ...off, externalOrigin: "https://other.ts.net" }), false);
  assert.equal(needsSpaceRestart(off, { ...off, trustedProxies: "" }), false);
  assert.equal(needsSpaceRestart(off, { ...off, mode: "proxy" }), false);

  // While on, each network-facing field changes what the child is told.
  assert.equal(needsSpaceRestart(on, { ...on, port: 7443 }), true);
  assert.equal(needsSpaceRestart(on, { ...on, externalOrigin: "https://other.ts.net" }), true);
  assert.equal(needsSpaceRestart(on, { ...on, trustedProxies: "10.0.0.0/8" }), true);
  // Proxy mode ignores the dormant relay fields.
  assert.equal(needsSpaceRestart(on, { ...on, relayUrl: "https://relay.example.com" }), false);

  const relay = {
    ...off,
    enabled: true,
    mode: "relay",
    relayUrl: "https://relay.example.com",
  };
  assert.equal(needsSpaceRestart(off, relay), true);
  assert.equal(needsSpaceRestart(relay, { ...relay, relayUrl: "https://other.example.com" }), true);
  assert.equal(needsSpaceRestart(relay, { ...relay, port: 7443 }), false);
  assert.equal(
    needsSpaceRestart(relay, { ...relay, externalOrigin: "https://other.ts.net" }),
    false,
  );
  assert.equal(needsSpaceRestart(relay, { ...relay, trustedProxies: "" }), false);
  assert.equal(needsSpaceRestart(relay, on), true, "changing mode changes the launch");
  // A saved proxy record without a mode migrates before comparing.
  const legacy = {
    enabled: true,
    externalOrigin: "https://my-pc.tailnet.ts.net",
    port: 7337,
    preventSleep: true,
    trustedProxies: "127.0.0.1,::1",
  };
  assert.equal(needsSpaceRestart(legacy, on), false);
});

test("relay validation requires a relay origin while enabled and accepts legacy proxy payloads", () => {
  const validated = validateRemoteAccess({
    ...emptyRemoteAccess(),
    enabled: true,
    mode: "relay",
    relayUrl: "https://relay.example.com/",
  });
  assert.equal(validated.ok, true);
  assert.deepEqual(validated.config, {
    ...emptyRemoteAccess(),
    enabled: true,
    mode: "relay",
    relayUrl: "https://relay.example.com",
  });

  const empty = validateRemoteAccess({
    ...emptyRemoteAccess(),
    enabled: true,
    mode: "relay",
    relayUrl: "",
  });
  assert.equal(empty.ok, false);
  assert.equal(empty.code, "remote_access.relay_url_invalid");
  assert.match(empty.message, /relay address/);

  const off = validateRemoteAccess(
    { ...emptyRemoteAccess(), enabled: false, mode: "relay", relayUrl: "" },
    validated.config,
  );
  assert.equal(off.ok, true);
  assert.equal(off.config.relayUrl, "https://relay.example.com");
  const draft = validateRemoteAccess(
    { enabled: false, mode: "relay", relayUrl: "https://other.example.com/" },
    validated.config,
  );
  assert.equal(draft.config.relayUrl, "https://other.example.com");

  const badMode = validateRemoteAccess({ ...validated.config, mode: "tunnel" });
  assert.equal(badMode.ok, false);
  assert.equal(badMode.code, "remote_access.mode_invalid");
  assert.match(badMode.message, /mode/);

  // A payload from before mode existed with a proxy address validates as proxy.
  const legacy = {
    enabled: true,
    externalOrigin: "https://my-pc.tailnet.ts.net",
    port: 7443,
    preventSleep: true,
    trustedProxies: "127.0.0.1,::1",
  };
  const proxy = validateRemoteAccess(legacy);
  assert.equal(proxy.ok, true);
  assert.equal(proxy.config.mode, "proxy");
  assert.equal(proxy.config.relayUrl, "");
  const badProxy = validateRemoteAccess({
    ...legacy,
    externalOrigin: "http://my-pc.tailnet.ts.net",
  });
  assert.equal(badProxy.ok, false);
  assert.equal(badProxy.code, "remote_access.origin_invalid");
  assert.match(badProxy.message, /https/);

  // A no-mode payload naming only a relay address is a relay save.
  const relayPayload = validateRemoteAccess({
    enabled: true,
    relayUrl: "https://relay.example.com",
  });
  assert.equal(relayPayload.ok, true);
  assert.equal(relayPayload.config.mode, "relay");

  // Switching modes keeps each mode's last usable address.
  const switched = validateRemoteAccess(
    { ...proxy.config, mode: "relay", relayUrl: "https://relay.example.com" },
    proxy.config,
  );
  assert.equal(switched.ok, true);
  assert.equal(switched.config.externalOrigin, "https://my-pc.tailnet.ts.net");
  assert.equal(switched.config.relayUrl, "https://relay.example.com");
});

test("sameRemoteAccess compares mode and relayUrl too", () => {
  const proxy = {
    ...emptyRemoteAccess(),
    enabled: true,
    mode: "proxy",
    externalOrigin: "https://my-pc.tailnet.ts.net",
  };
  const relay = {
    ...emptyRemoteAccess(),
    enabled: true,
    mode: "relay",
    relayUrl: "https://relay.example.com",
  };
  assert.equal(sameRemoteAccess(proxy, { ...proxy }), true);
  assert.equal(sameRemoteAccess(proxy, relay), false);
  assert.equal(sameRemoteAccess(relay, { ...relay, relayUrl: "https://other.example.com" }), false);
  assert.equal(sameRemoteAccess(proxy, { ...proxy, relayUrl: "https://relay.example.com" }), false);
});

test("trusted proxies trim comma spaces and stay under 64 entries", () => {
  const base = {
    ...emptyRemoteAccess(),
    enabled: true,
    mode: "proxy",
    externalOrigin: "https://my-pc.tailnet.ts.net",
  };
  for (const trustedProxies of [
    "127.0.0.1, ::1",
    " 127.0.0.1 ,  ::1 ",
    " 10.0.0.0/8 , fd00::/8 ",
  ]) {
    assert.equal(validateRemoteAccess({ ...base, trustedProxies }).ok, true, trustedProxies);
  }

  const sixtyFour = Array.from({ length: 64 }, (_, index) => `proxy${index}`).join(",");
  assert.equal(validateRemoteAccess({ ...base, trustedProxies: sixtyFour }).ok, true);
  const over = validateRemoteAccess({
    ...base,
    trustedProxies: `${sixtyFour},proxy64`,
  });
  assert.equal(over.ok, false);
  assert.match(over.message, /trusted proxies/);
});

test("turning Remote Access off keeps the last address for the next enable", () => {
  const base = {
    ...emptyRemoteAccess(),
    enabled: true,
    mode: "proxy",
    externalOrigin: "https://my-pc.tailnet.ts.net",
    port: 8443,
  };
  const enabled = validateRemoteAccess(base);
  assert.equal(enabled.ok, true);
  const disabled = validateRemoteAccess(
    { ...base, enabled: false, preventSleep: false },
    enabled.config,
  );
  assert.equal(disabled.ok, true);
  assert.deepEqual(disabled.config, {
    enabled: false,
    mode: "proxy",
    relayUrl: "",
    externalOrigin: "https://my-pc.tailnet.ts.net",
    port: 8443,
    preventSleep: false,
    trustedProxies: "127.0.0.1,::1",
    direct: true,
    directRelayUrl: "",
    directCaSha256: "",
  });

  // A disabled form may still carry a half-typed address; it must not erase
  // the usable one.
  const junk = validateRemoteAccess(
    { ...base, enabled: false, externalOrigin: "https://" },
    disabled.config,
  );
  assert.equal(junk.ok, true);
  assert.equal(junk.config.externalOrigin, "https://my-pc.tailnet.ts.net");

  // Enabling again can leave the address out and start from the saved value.
  const again = validateRemoteAccess({ enabled: true }, junk.config);
  assert.equal(again.ok, true);
  assert.equal(again.config.externalOrigin, "https://my-pc.tailnet.ts.net");
  assert.equal(again.config.port, 8443);
});

test("a hand-edited Remote Access record never reaches a start with bad values", () => {
  const config = remoteAccessConfig({
    remoteAccess: {
      enabled: true,
      externalOrigin: "http://my-pc.tailnet.ts.net",
      port: 1,
      preventSleep: "yes",
      trustedProxies: "not a proxy",
    },
  });
  assert.deepEqual(config, {
    enabled: true,
    mode: "proxy",
    relayUrl: "",
    externalOrigin: "",
    port: 7337,
    preventSleep: true,
    trustedProxies: "127.0.0.1,::1",
    direct: true,
    directRelayUrl: "",
    directCaSha256: "",
  });
});

test("clears a Space cookie but never the deployment root cookie", () => {
  for (const name of ["neha_session_abc", "neha_space_abc", "__Host-neha_space_abc"]) {
    assert.equal(isSpaceCookie(name), true, name);
  }
  for (const name of ["neha_host", "__Host-neha_host", "other"]) {
    assert.equal(isSpaceCookie(name), false, name);
  }
});

test("recognizes the SingleOrigin Host cookie and deployment-root entries", () => {
  assert.equal(isHostCookie("neha_host"), true);
  assert.equal(isHostCookie("__Host-neha_host"), true);
  assert.equal(isHostCookie("neha_space_abc"), false);
  for (const path of [
    "/space-invite",
    "/space-invite/",
    "/invite",
    "/invite/",
    "/register",
    "/register/",
    "/setup",
    "/setup/",
    "/login",
    "/login/",
    "/reset",
    "/reset/",
    "/device",
    "/device/",
    "/console",
    "/console/",
    "/console/spaces",
    "/admin",
    "/admin/accounts",
    "/account",
    "/your-spaces",
  ]) {
    assert.equal(isRootEntryPath(path), true, path);
  }
  assert.equal(isRootEntryPath("/chat"), false);
  assert.equal(isRootEntryPath("/register-other"), false);
  assert.equal(isRootEntryPath("/space-invite/extra"), false);
  assert.equal(isRootEntryPath("/console-other"), false);
});

test("recognizes only the Console's own paths, with strict segment boundaries", () => {
  for (const path of [
    "/console",
    "/console/",
    "/console/spaces",
    "/console/admin/accounts",
    "/admin",
    "/admin/",
    "/admin/accounts",
    "/account",
    "/account/",
    "/your-spaces",
    "/console.html",
    "/host.html",
  ]) {
    assert.equal(isConsolePath(path), true, path);
  }
  for (const path of [
    "/",
    "/chat",
    "/settings",
    "/settings/general",
    "/console-other",
    "/administrator",
    "/account-extra",
    "/your-spaces-extra",
    "/space-invite",
  ]) {
    assert.equal(isConsolePath(path), false, path);
  }
});

test("a SingleOrigin Space shares its Console origin, a Subdomain Space does not", () => {
  const model = {
    ...emptyModel(),
    remotes: [
      { url: "https://neha.example.com/", addressMode: "single_origin" },
      {
        url: "https://acme.example.com/",
        addressMode: "subdomain",
        rootOrigin: "https://example.com",
      },
      { url: "https://legacy.example.com/" },
    ],
  };
  assert.equal(singleOriginRootFor(model, "https://neha.example.com"), "https://neha.example.com");
  assert.equal(singleOriginRootFor(model, "https://acme.example.com"), null);
  assert.equal(singleOriginRootFor(model, "https://legacy.example.com"), null);
  assert.equal(singleOriginRootFor(model, LOCAL_KEY), null);

  assert.equal(
    rootReturnAllowed(model, "https://neha.example.com", "https://neha.example.com"),
    true,
  );
  assert.equal(rootReturnAllowed(model, "https://example.com", "https://acme.example.com"), true);
  assert.equal(rootReturnAllowed(model, "https://example.com", "https://neha.example.com"), false);
  assert.equal(
    rootReturnAllowed(model, "https://neha.example.com", "https://acme.example.com"),
    false,
  );
  assert.equal(
    rootReturnAllowed(model, "https://example.com", "https://legacy.example.com"),
    false,
  );
  assert.equal(rootReturnAllowed(model, "https://neha.example.com", LOCAL_KEY), false);
});

test("recognizes only direct single-label subdomains of an explicit deployment root", () => {
  assert.equal(isDirectSubdomainOf("https://team.example.com", "https://example.com"), true);
  assert.equal(isDirectSubdomainOf("https://team.example.com/chat", "https://example.com/"), true);
  assert.equal(
    isDirectSubdomainOf("https://team.example.com:8443", "https://example.com:8443"),
    true,
  );
  assert.equal(
    isDirectSubdomainOf("https://team.corp.example.com", "https://corp.example.com"),
    true,
  );
  assert.equal(isDirectSubdomainOf("http://team.localhost:7337", "http://localhost:7337"), true);
  assert.equal(
    isDirectSubdomainOf("http://neha-abc.localhost:7337", "http://localhost:7337"),
    true,
  );
  assert.equal(isDirectSubdomainOf("http://work.localhost", "http://localhost"), true);

  for (const [spaceUrl, rootOrigin] of [
    ["https://example.com", "https://example.com"],
    ["https://a.b.example.com", "https://example.com"],
    ["https://evil.com", "https://victim.com"],
    ["https://notexample.com", "https://example.com"],
    ["https://team.example.com:8443", "https://example.com"],
    ["http://team.example.com", "https://example.com"],
    ["http://team.example.com", "http://example.com"],
    ["https://user:secret@team.example.com", "https://example.com"],
    ["https://-bad.example.com", "https://example.com"],
    ["https://bad-.example.com", "https://example.com"],
    ["http://localhost:7337", "http://localhost:7337"],
    ["http://a.b.localhost:7337", "http://localhost:7337"],
    ["http://team.127.0.0.1:7337", "http://127.0.0.1:7337"],
    ["https://team.127.0.0.1", "https://127.0.0.1"],
    ["https://team.example.com", "https://example.com/login"],
    ["https://team.example.com.", "https://example.com."],
    ["https://acme.com", "https://com"],
    ["https://acme.corp", "https://corp"],
    ["https://a.b.123", "https://b.123"],
    ["not a URL", "https://example.com"],
    ["https://team.example.com", null],
  ]) {
    assert.equal(isDirectSubdomainOf(spaceUrl, rootOrigin), false, `${spaceUrl} vs ${rootOrigin}`);
  }
});

test("validates /api/space/bootstrap responses fail-closed against the Space origin", () => {
  // 3-label SingleOrigin Space never exposes a parent deployment root.
  assert.deepEqual(
    validateSpaceBootstrap("https://neha.example.com", {
      address_mode: "single_origin",
      root_origin: "https://neha.example.com",
    }),
    { addressMode: "single_origin", rootOrigin: null },
  );
  // Even if a single_origin response puts another origin in root_origin, it stays null.
  assert.deepEqual(
    validateSpaceBootstrap("https://neha.example.com", {
      address_mode: "single_origin",
      root_origin: "https://example.com",
    }),
    { addressMode: "single_origin", rootOrigin: null },
  );
  // Valid Subdomain Space (HTTPS and explicit *.localhost).
  assert.deepEqual(
    validateSpaceBootstrap("https://team.example.com", {
      address_mode: "subdomain",
      root_origin: "https://example.com",
    }),
    { addressMode: "subdomain", rootOrigin: "https://example.com" },
  );
  assert.deepEqual(
    validateSpaceBootstrap("http://team.localhost:7337", {
      address_mode: "subdomain",
      root_origin: "http://localhost:7337/",
    }),
    { addressMode: "subdomain", rootOrigin: "http://localhost:7337" },
  );
  // A reported deployment mode is kept so callers can tell Local from Hosted.
  assert.deepEqual(
    validateSpaceBootstrap("https://neha.example.com", {
      address_mode: "single_origin",
      deployment_mode: "local",
      root_origin: "https://neha.example.com",
    }),
    { addressMode: "single_origin", rootOrigin: null, deploymentMode: "local" },
  );
  assert.deepEqual(
    validateSpaceBootstrap("https://team.example.com", {
      address_mode: "subdomain",
      deployment_mode: "cluster",
      root_origin: "https://example.com",
    }),
    { addressMode: "subdomain", rootOrigin: "https://example.com", deploymentMode: "cluster" },
  );
  // An older bootstrap without deployment_mode keeps the previous shape.
  assert.deepEqual(
    validateSpaceBootstrap("https://neha.example.com", { address_mode: "single_origin" }),
    { addressMode: "single_origin", rootOrigin: null },
  );

  // Rejects foreign root spoofing, multi-label subdomains, and malformed bodies fail-closed.
  for (const [spaceOrigin, body] of [
    ["https://evil.com", { address_mode: "subdomain", root_origin: "https://victim.com" }],
    ["https://acme.com", { address_mode: "subdomain", root_origin: "https://com" }],
    ["https://a.b.123", { address_mode: "subdomain", root_origin: "https://b.123" }],
    ["https://a.b.example.com", { address_mode: "subdomain", root_origin: "https://example.com" }],
    ["https://example.com", { address_mode: "subdomain", root_origin: "https://example.com" }],
    [
      "https://team.example.com:8443",
      { address_mode: "subdomain", root_origin: "https://example.com" },
    ],
    ["http://team.example.com", { address_mode: "subdomain", root_origin: "http://example.com" }],
    [
      "https://team.example.com",
      { address_mode: "subdomain", root_origin: "https://example.com/path" },
    ],
    ["https://team.example.com", { address_mode: "subdomain" }],
    ["https://team.example.com", { address_mode: "subdomain", root_origin: null }],
    ["https://team.example.com", { address_mode: "unknown", root_origin: "https://example.com" }],
    ["https://team.example.com", { address_mode: "single_origin", deployment_mode: "bogus" }],
    ["https://team.example.com", { address_mode: "single_origin", deployment_mode: 1 }],
    ["https://team.example.com", {}],
    ["https://team.example.com", null],
    ["https://team.example.com", "single_origin"],
    [
      "ftp://team.example.com",
      { address_mode: "single_origin", root_origin: "ftp://team.example.com" },
    ],
    ["https://user@neha.example.com", { address_mode: "single_origin" }],
  ]) {
    assert.equal(
      validateSpaceBootstrap(spaceOrigin, body),
      null,
      `${spaceOrigin} -> ${JSON.stringify(body)}`,
    );
  }
});

test("a Local deployment bootstrap never stamps or keeps Hosted SingleOrigin metadata", () => {
  const local = "https://neha.example.com";
  const model = withRemote(emptyModel(), "https://neha.example.com/console/account", {
    addressMode: "single_origin",
    rootOrigin: null,
    deploymentMode: "local",
  });
  assert.equal(model.remotes[0].addressMode, undefined);
  assert.equal(model.remotes[0].rootOrigin, undefined);
  assert.equal(
    setRemoteBootstrap(model, "https://neha.example.com", {
      addressMode: "single_origin",
      rootOrigin: null,
      deploymentMode: "local",
    }),
    model,
  );

  // Standalone Hosted bootstraps keep the SingleOrigin metadata.
  const hosted = withRemote(emptyModel(), "https://neha.example.com/console/account", {
    addressMode: "single_origin",
    rootOrigin: null,
    deploymentMode: "standalone",
  });
  assert.equal(hosted.remotes[0].addressMode, "single_origin");

  // A legacy save without deployment evidence keeps its tag until a probe or
  // read proves the deployment is Local.
  const stale = readModel({
    version: 3,
    remotes: [{ url: `${local}/`, addressMode: "single_origin" }],
    last: local,
  });
  assert.equal(stale.remotes[0].addressMode, "single_origin");

  // Reading a marked Local record drops the stale Hosted label.
  for (const marker of [{ deploymentMode: "local" }, { deployment_mode: "local" }]) {
    const healed = readModel({
      version: 3,
      remotes: [{ url: `${local}/`, addressMode: "single_origin", ...marker }],
      last: local,
    });
    assert.equal(healed.remotes[0].addressMode, undefined);
    assert.equal(healed.remotes[0].rootOrigin, undefined);
  }

  // A Local bootstrap clears a stale label on update and on probe.
  const updated = withRemote(stale, `${local}/`, {
    addressMode: "single_origin",
    deploymentMode: "local",
  });
  assert.equal(updated.remotes[0].addressMode, undefined);
  assert.equal(updated.remotes[0].rootOrigin, undefined);

  const probed = setRemoteBootstrap(stale, local, {
    addressMode: "single_origin",
    rootOrigin: null,
    deploymentMode: "local",
  });
  assert.equal(probed.remotes[0].addressMode, undefined);
  assert.equal(probed.remotes[0].rootOrigin, undefined);
  assert.equal(JSON.stringify(serialize(probed)).includes("addressMode"), false);
});

test("allows only the root login page for a Space's verified deployment root", () => {
  assert.equal(
    canonicalRootLogin("https://example.com", "https://example.com/login?space=space-123"),
    true,
  );
  assert.equal(
    canonicalRootLogin("https://example.com", "https://example.com/login?next=%2F&space=space-123"),
    true,
  );
  assert.equal(
    canonicalRootLogin("http://localhost:7337", "http://localhost:7337/login?space=space-123"),
    true,
  );
});

test("refuses every root login target without a verified root or outside canonical /login", () => {
  const root = "https://example.com";
  for (const target of [
    "https://example.com/",
    "https://example.com/spaces",
    "https://example.com/login/",
    "https://example.com/login",
    "https://example.com/login?space=",
    "https://example.com/login?space=%20",
    "https://example.com/login?space=space-123&space=other",
    "https://example.com/login?next=%2F",
    "https://example.com:8443/login?space=space-123",
    "http://example.com/login?space=space-123",
    "https://other.example/login?space=space-123",
    "https://user@example.com/login?space=space-123",
    "https://example.com/login?space=space-123#fragment",
    "https://example.com/login?space=space-123#",
  ]) {
    assert.equal(canonicalRootLogin(root, target), false, target);
  }
  for (const noRoot of [null, undefined, "", "http://example.com", "https://example.com/login"]) {
    assert.equal(
      canonicalRootLogin(noRoot, "https://example.com/login?space=space-123"),
      false,
      String(noRoot),
    );
  }
});

test("isSpaceToRootTarget allows only clean root-origin Console and auth entry targets", () => {
  const root = "https://example.com";
  for (const target of [
    "https://example.com/login?space=acme",
    "https://example.com/console",
    "https://example.com/console/",
    "https://example.com/console/spaces",
    "https://example.com/console/account",
    "https://example.com/console/admin/accounts",
    "https://example.com/console.html",
    "https://example.com/host.html",
    "https://example.com/admin",
    "https://example.com/admin/accounts",
    "https://example.com/account",
    "https://example.com/your-spaces",
    "https://example.com/space-invite#secret",
    "https://example.com/invite/#secret",
    "https://example.com/device",
  ]) {
    assert.equal(isSpaceToRootTarget(root, target), true, target);
  }
  for (const target of [
    "https://example.com/",
    "https://example.com/chat",
    "https://example.com/console-other",
    "https://example.com/administrator",
    "https://example.com/account-extra",
    "https://example.com/login",
    "https://example.com/login?space=",
    "https://example.com/login?space=acme#fragment",
    "https://user:secret@example.com/console/account",
    "https://user@example.com/console/account",
    "https://acme.example.com/console/account",
    "https://evil.com/account",
    "http://example.com/account",
    "https://example.com:8443/account",
    "not a url",
  ]) {
    assert.equal(isSpaceToRootTarget(root, target), false, target);
  }
  assert.equal(isSpaceToRootTarget(null, "https://example.com/account"), false);
  assert.equal(
    isSpaceToRootTarget("https://example.com/console", "https://example.com/account"),
    false,
  );
  assert.equal(
    isSpaceToRootTarget("http://localhost:7337", "http://localhost:7337/login?space=acme"),
    true,
  );
  assert.equal(
    isSpaceToRootTarget("http://localhost:7337", "http://localhost:7337/console/account"),
    true,
  );
});

test("savedRootFor returns a root only for verified subdomain remotes, never by DNS guessing", () => {
  let model = withLocal(emptyModel(), { localComputer: false });
  // A 3-label remote without saved bootstrap metadata has no guessed root.
  model = withRemote(model, "https://acme.example.com/");
  assert.equal(savedRootFor(model, "https://acme.example.com"), null);
  assert.equal(savedRootFor(model, LOCAL_KEY), null);

  // 3-label SingleOrigin Space has savedRootFor === null and persists no rootOrigin.
  model = withRemote(model, "https://neha.example.com/", {
    addressMode: "single_origin",
    rootOrigin: null,
  });
  assert.equal(savedRootFor(model, "https://neha.example.com"), null);
  const singleEntry = model.remotes.find((entry) => entry.url === "https://neha.example.com/");
  assert.equal(singleEntry.addressMode, "single_origin");
  assert.equal(Object.hasOwn(singleEntry, "rootOrigin"), false);

  // Valid Subdomain Space persists addressMode + rootOrigin and returns the root.
  model = withRemote(model, "https://team.example.com/", {
    addressMode: "subdomain",
    rootOrigin: "https://example.com",
  });
  assert.equal(savedRootFor(model, "https://team.example.com"), "https://example.com");

  // A bootstrap update fills an entry that has no saved metadata in place.
  model = setRemoteBootstrap(model, "https://acme.example.com", {
    addressMode: "subdomain",
    rootOrigin: "https://example.com",
  });
  assert.equal(savedRootFor(model, "https://acme.example.com"), "https://example.com");

  // Round-trip through v3 serialization keeps bootstrap metadata and drops spoofed disk edits.
  const body = serialize(model);
  assert.equal(body.version, 3);
  assert.deepEqual(readModel(body), model);

  const tampered = readModel({
    version: 3,
    remotes: [
      { url: "https://evil.com/", addressMode: "subdomain", rootOrigin: "https://victim.com" },
      {
        url: "https://neha.example.com/",
        addressMode: "single_origin",
        rootOrigin: "https://example.com",
      },
      { url: "https://legacy.example.com/" },
    ],
  });
  assert.equal(savedRootFor(tampered, "https://evil.com"), null);
  assert.equal(tampered.remotes[0].addressMode, undefined);
  assert.equal(tampered.remotes[0].rootOrigin, undefined);
  assert.equal(savedRootFor(tampered, "https://neha.example.com"), null);
  assert.equal(tampered.remotes[1].addressMode, "single_origin");
  assert.equal(Object.hasOwn(tampered.remotes[1], "rootOrigin"), false);
  assert.equal(savedRootFor(tampered, "https://legacy.example.com"), null);
  assert.equal(tampered.remotes[2].addressMode, undefined);
});

test("a root view stays on its own clean origin", () => {
  const root = "https://example.com";
  assert.equal(rootNavigationAllowed(root, "https://example.com/"), true);
  assert.equal(rootNavigationAllowed(root, "https://example.com/login?space=space-123"), true);
  assert.equal(rootNavigationAllowed(root, "https://user@example.com/"), false);
  assert.equal(rootNavigationAllowed(root, "https://user:secret@example.com/"), false);
  assert.equal(rootNavigationAllowed(root, "https://other.example/"), false);
  assert.equal(rootNavigationAllowed(root, "http://example.com/"), false);
  assert.equal(rootNavigationAllowed(root, "neha://ui/spaces.html"), false);
});

test("a root view follows only one same-deployment Space handoff code", () => {
  const root = "https://example.com";
  assert.deepEqual(rootHandoff(root, "https://acme.example.com/__auth?code=one-time"), {
    key: "https://acme.example.com",
    url: "https://acme.example.com/__auth?code=one-time",
  });
  assert.deepEqual(rootHandoff(root, "https://acme.example.com/__auth?code=one-time&to=settings"), {
    key: "https://acme.example.com",
    url: "https://acme.example.com/__auth?code=one-time&to=settings",
  });
  for (const target of [
    "https://acme.example.com/__auth",
    "https://acme.example.com/__auth?code=",
    "https://acme.example.com/__auth?code=%20",
    "https://acme.example.com/__auth?code=one&code=two",
    "https://acme.example.com/__auth?to=settings",
    "https://acme.example.com/__auth?code=one&to=other",
    "https://acme.example.com/__auth?code=one&to=",
    "https://acme.example.com/__auth?code=one&to=Settings",
    "https://acme.example.com/__auth?code=one&to=settings&to=settings",
    "https://acme.example.com/__auth?code=one&state=two",
    "https://acme.example.com/__auth?code=one&&to=settings",
    "https://acme.example.com/__auth?code=one&to=settings&",
    "https://acme.example.com/__auth?code=one#fragment",
    "https://acme.example.com/__auth?code=one#",
    "https://acme.example.com/__auth?code=one&to=settings#fragment",
    "https://user@acme.example.com/__auth?code=one",
    "https://acme.example.com/__auth/",
    "https://studio.other.example/__auth?code=one",
    "https://a.b.example.com/__auth?code=one",
    "https://example.com/__auth?code=one",
  ]) {
    assert.equal(rootHandoff(root, target), null, target);
  }
  assert.deepEqual(
    rootHandoff("http://localhost:7337", "http://work.localhost:7337/__auth?code=one"),
    {
      key: "http://work.localhost:7337",
      url: "http://work.localhost:7337/__auth?code=one",
    },
  );
  assert.equal(rootHandoff("http://localhost:7337", "http://localhost:7337/__auth?code=one"), null);
  assert.equal(rootHandoff("http://127.0.0.1:7337", "http://127.0.0.1:7337/__auth?code=one"), null);
});

test("a saved Space address never keeps a handoff code", () => {
  const handoff = "https://acme.example.com/__auth?code=one-time";
  assert.equal(rememberedRemoteUrl(handoff), "https://acme.example.com/");
  const model = withRemote(emptyModel(), handoff);
  assert.equal(addressOf(model, "https://acme.example.com"), "https://acme.example.com/");
  assert.equal(JSON.stringify(serialize(model)).includes("one-time"), false);
  assert.equal(settledRemoteUrl(model, handoff), null);
  assert.deepEqual(readModel({ version: 2, remotes: [{ url: handoff }] }).remotes, [
    { url: "https://acme.example.com/" },
  ]);
});

test("reads a list of Spaces, and keeps one entry per origin", () => {
  const model = readModel({
    version: 2,
    remotes: [
      { url: "https://acme.example/" },
      { url: "https://acme.example/invite#secret", label: "Acme" },
      { url: "https://studio.example/" },
    ],
    last: "https://studio.example",
  });
  assert.equal(model.remotes.length, 2);
  assert.equal(model.remotes[0].url, "https://acme.example/invite#secret");
  assert.equal(model.remotes[0].label, "Acme");
  assert.equal(model.last, "https://studio.example");
});

test("migrates the first saved shape", () => {
  const local = readModel({ version: 1, mode: "local", localComputer: true });
  assert.deepEqual(local.local, { localComputer: true });
  assert.equal(local.last, LOCAL_KEY);

  const remote = readModel({ version: 1, mode: "remote", spaceUrl: "https://acme.example/x" });
  assert.equal(remote.remotes.length, 1);
  assert.equal(remote.last, "https://acme.example");
});

test("ignores legacy isolatedComputers fields in saved lists without error", () => {
  const model = readModel({ version: 3, local: { localComputer: true, isolatedComputers: true } });
  assert.deepEqual(model.local, { localComputer: true });
  const body = serialize(model);
  assert.equal(body.version, 3);
  assert.deepEqual(body.local, { localComputer: true });
  assert.equal("isolatedComputers" in body.local, false);
  // Creating a Local Space without specifying localComputer defaults it to true.
  assert.deepEqual(withLocal(emptyModel(), {}).local, { localComputer: true });
});

test("refuses a body that names no list", () => {
  assert.equal(readModel({ version: 4 }), null);
  assert.equal(readModel({ version: 2, remotes: [{ url: "not a url" }] }), null);
  assert.equal(readModel(null), null);
});

test("writes back the shape it read", () => {
  const model = withRemote(
    withRemote(emptyModel(), "https://acme.example/"),
    "https://studio.example/",
  );
  const body = serialize(model);
  assert.equal(body.version, 3);
  assert.deepEqual(readModel(body), model);
});

test("a Space keeps whether this machine is paired as its Local Computer", () => {
  let model = withRemote(emptyModel(), "https://acme.example/");
  assert.equal(model.remotes[0].localComputer, undefined);
  model = setRemoteLocalComputer(model, "https://acme.example", true);
  assert.equal(model.remotes[0].localComputer, true);
  const body = serialize(model);
  assert.equal(body.remotes[0].localComputer, true);
  assert.equal(readModel(body).remotes[0].localComputer, true);
  assert.equal(
    readModel({ version: 2, remotes: [{ url: "https://acme.example/" }] }).remotes[0].localComputer,
    undefined,
  );
  assert.equal(
    readModel({ version: 1, mode: "remote", spaceUrl: "https://acme.example/" }).remotes[0]
      .localComputer,
    undefined,
  );
  model = setRemoteLocalComputer(model, "https://acme.example", false);
  assert.equal(Object.hasOwn(serialize(model).remotes[0], "localComputer"), false);
});

test("quitOnClose defaults to false and old v3 files stay compatible", () => {
  assert.equal(emptyModel().quitOnClose, false);
  const model = readModel({ version: 3, remotes: [{ url: "https://acme.example/" }] });
  assert.equal(model.quitOnClose, false);
  assert.equal(Object.hasOwn(serialize(model), "quitOnClose"), false);
  assert.equal(readModel({ version: 3, quitOnClose: "true" }).quitOnClose, false);
});

test("setQuitOnClose is the single strict-boolean write rule", () => {
  const original = withRemote(emptyModel(), "https://acme.example/");
  const enabled = setQuitOnClose(original, true);
  assert.equal(original.quitOnClose, false);
  assert.equal(enabled.quitOnClose, true);
  assert.deepEqual(serialize(enabled), {
    version: 3,
    quitOnClose: true,
    remoteAccess: emptyRemoteAccess(),
    remotes: [{ url: "https://acme.example/" }],
    last: "https://acme.example",
  });
  assert.equal(readModel(serialize(enabled)).quitOnClose, true);
  for (const value of [false, undefined, null, 1, "true"]) {
    assert.equal(setQuitOnClose(enabled, value).quitOnClose, false);
  }
});

test("only a clean deployment origin may receive the catalog request", () => {
  assert.equal(normalizedRoot("https://example.com/"), "https://example.com");
  assert.equal(normalizedRoot("https://example.com:8443/"), "https://example.com:8443");
  assert.equal(normalizedRoot("http://localhost:7399/"), "http://localhost:7399");
  assert.equal(normalizedRoot("http://127.0.0.1:7399/"), "http://127.0.0.1:7399");
  for (const value of [
    "http://work.localhost:7399/",
    "http://example.com/",
    "https://example.com/spaces",
    "https://example.com/?x=1",
    "https://user@example.com/",
    "ftp://example.com/",
    "not a URL",
  ]) {
    assert.equal(normalizedRoot(value), null, value);
  }
});

test("reads only clean roots from the saved model", () => {
  const model = readModel({
    version: 3,
    roots: ["https://example.com/", "http://work.localhost:7399/", "http://example.com/"],
  });
  assert.deepEqual(model.roots, ["https://example.com"]);
});

test("adds the Account's Spaces under a root, then keeps a local removal hidden", () => {
  let model = withRemote(emptyModel(), "https://acme.example.com/");
  model = mergeCatalog(model, "https://example.com", [
    { address: "acme", name: "Acme" },
    { address: "studio", name: "Studio" },
  ]);
  assert.deepEqual(
    model.remotes.map((entry) => [
      entry.url,
      entry.name,
      entry.catalog === true,
      entry.addressMode,
      entry.rootOrigin,
    ]),
    [
      ["https://acme.example.com/", "Acme", false, "subdomain", "https://example.com"],
      ["https://studio.example.com/", "Studio", true, "subdomain", "https://example.com"],
    ],
  );
  assert.equal(savedRootFor(model, "https://acme.example.com"), "https://example.com");
  assert.equal(savedRootFor(model, "https://studio.example.com"), "https://example.com");
  assert.deepEqual(
    spaceEntries(model)
      .filter((entry) => entry.kind === "remote")
      .map((entry) => entry.label),
    ["Acme", "Studio"],
  );

  model = withoutRemote(model, "https://studio.example.com");
  model = mergeCatalog(model, "https://example.com", [
    { address: "acme", name: "Acme" },
    { address: "studio", name: "Studio" },
  ]);
  assert.equal(addressOf(model, "https://studio.example.com"), null);

  model = mergeCatalog(model, "https://example.com", [{ address: "acme", name: "Acme" }]);
  assert.deepEqual(
    model.remotes.map((entry) => entry.url),
    ["https://acme.example.com/"],
  );
});

test("a dismissal survives a restart and an explicit add clears it", () => {
  let model = withRemote(emptyModel(), "https://acme.example.com/");
  model = withoutRemote(model, "https://acme.example.com");
  const restarted = readModel(serialize(model));
  assert.equal(addressOf(restarted, "https://acme.example.com"), null);
  assert.deepEqual(restarted.dismissed, ["https://acme.example.com"]);

  const added = withRemote(restarted, "https://acme.example.com/");
  assert.deepEqual(added.dismissed, []);
  assert.equal(addressOf(added, "https://acme.example.com"), "https://acme.example.com/");
});

test("one root's catalog leaves another root's Spaces alone", () => {
  let model = mergeCatalog(emptyModel(), "https://one.example.com", [
    { address: "acme", name: "Acme" },
  ]);
  model = mergeCatalog(model, "https://two.example.net", [{ address: "studio", name: "Studio" }]);
  model = mergeCatalog(model, "https://one.example.com", []);
  assert.deepEqual(
    model.remotes.map((entry) => entry.url),
    ["https://studio.two.example.net/"],
  );
  assert.deepEqual(model.roots, ["https://one.example.com", "https://two.example.net"]);
});

test("a SingleOrigin deployment's catalog never becomes a default subdomain Space", () => {
  const singleSpace = "https://neha.example.com";
  const polluted = readModel({
    version: 3,
    roots: [singleSpace],
    remotes: [
      { url: `${singleSpace}/`, addressMode: "single_origin" },
      {
        url: "https://default.neha.example.com/",
        name: "Owner",
        catalog: true,
        addressMode: "subdomain",
        rootOrigin: singleSpace,
      },
    ],
    last: "https://default.neha.example.com",
  });
  assert.equal(isSingleOriginRoot(polluted, singleSpace), true);
  assert.equal(isSingleOriginRoot(polluted, "https://example.com"), false);

  const merged = mergeCatalog(polluted, singleSpace, [
    { address: "default", name: "Owner", url: `${singleSpace}/` },
  ]);
  assert.deepEqual(merged.remotes, [{ url: `${singleSpace}/`, addressMode: "single_origin" }]);
  assert.deepEqual(merged.roots, []);
  assert.equal(merged.last, singleSpace);
  assert.equal(JSON.stringify(serialize(merged)).includes("default.neha.example.com"), false);

  // The deployment config marked the root single-origin even before a Space
  // was saved; its default catalog row still never becomes a subdomain.
  const configured = mergeCatalog(
    { ...emptyModel(), roots: ["https://example.com"] },
    "https://example.com",
    [{ address: "default", name: "Owner" }],
    { singleOrigin: true },
  );
  assert.deepEqual(configured.remotes, []);
  assert.deepEqual(configured.roots, []);

  // An ordinary multi-space deployment may name a Space `default`.
  const ordinary = mergeCatalog(emptyModel(), "https://example.com", [
    { address: "default", name: "Default space" },
  ]);
  assert.equal(addressOf(ordinary, "https://default.example.com"), "https://default.example.com/");
});

test("healModel drops stale SingleOrigin roots and default-subdomain rows", () => {
  const singleSpace = "https://neha.example.com";
  const legacy = readModel({
    version: 3,
    roots: [singleSpace, "https://example.com"],
    remotes: [
      { url: `${singleSpace}/`, addressMode: "single_origin" },
      {
        url: "https://default.neha.example.com/",
        name: "Owner",
        catalog: true,
        addressMode: "subdomain",
        rootOrigin: singleSpace,
      },
      {
        url: "https://acme.example.com/",
        addressMode: "subdomain",
        rootOrigin: "https://example.com",
      },
    ],
    last: "https://default.neha.example.com",
  });
  const healed = healModel(legacy);
  assert.deepEqual(
    healed.remotes.map((entry) => entry.url),
    [`${singleSpace}/`, "https://acme.example.com/"],
  );
  assert.deepEqual(healed.roots, ["https://example.com"]);
  assert.equal(healed.last, singleSpace);
  assert.equal(healModel(healed), healed, "a clean model keeps its identity");
  const empty = emptyModel();
  assert.equal(healModel(empty), empty);
});

test("only visited deployment roots carry the catalog Session", () => {
  const model = withRemote(emptyModel(), "https://acme.deploy.example/");
  // A saved Space records no root of its own: cookies are host-scoped, so an
  // inferred root on another port could receive the wrong Session.
  assert.deepEqual(catalogRoots(model), []);

  const known = mergeCatalog(emptyModel(), "https://deploy.example", [
    { address: "acme", name: "Acme" },
  ]);
  assert.deepEqual(catalogRoots(known), ["https://deploy.example"]);

  const ported = withRemote(emptyModel(), "https://acme.deploy.example:8443/");
  assert.deepEqual(catalogRoots({ ...ported, roots: ["https://deploy.example:8443"] }), [
    "https://deploy.example:8443",
  ]);
  assert.deepEqual(catalogRoots({ ...ported, roots: ["https://deploy.example"] }), [
    "https://deploy.example",
  ]);
});

test("paused catalog entries are not added", () => {
  const model = mergeCatalog(emptyModel(), "https://example.com", [
    { address: "acme", name: "Acme", status: "active" },
    { address: "paused", name: "Paused", status: "disabled" },
  ]);
  assert.deepEqual(
    model.remotes.map((entry) => entry.url),
    ["https://acme.example.com/"],
  );
});

test("a renamed Space falls back to its Account name, then its host", () => {
  let model = mergeCatalog(emptyModel(), "https://example.com", [
    { address: "acme", name: "Acme" },
  ]);
  const key = "https://acme.example.com";
  assert.equal(spaceEntries(model)[0].label, "Acme");
  model = rename(model, key, "Mine");
  assert.equal(spaceEntries(model)[0].label, "Mine");
  model = rename(model, key, "");
  assert.equal(spaceEntries(model)[0].label, "Acme");
});

test("a catalog entry cannot name another host, and the Local choice survives", () => {
  let model = withLocal(emptyModel(), { localComputer: false });
  const before = model;
  model = mergeCatalog(model, "https://example.com", [
    { address: "acme", name: "Acme" },
    { address: "../evil.example", name: "Evil" },
    { address: "studio:8443", name: "Port" },
    { address: "ok.example", name: "Other root" },
  ]);
  assert.equal(model, before);
  model = mergeCatalog(model, "https://example.com", [{ address: "acme", name: "Acme" }]);
  assert.deepEqual(
    model.remotes.map((entry) => entry.url),
    ["https://acme.example.com/"],
  );
  assert.equal(model.last, LOCAL_KEY);
});

test("forgets one Space and clears a last choice that named it", () => {
  const model = withRemote(emptyModel(), "https://acme.example/");
  assert.equal(model.last, "https://acme.example");
  const after = withoutRemote(model, "https://acme.example");
  assert.deepEqual(after.remotes, []);
  assert.deepEqual(after.dismissed, ["https://acme.example"]);
  assert.equal(after.last, null);
  assert.equal(addressOf(after, "https://acme.example"), null);
});

test("settles a consumed invite against the canonical redirected origin", () => {
  const model = withRemote(emptyModel(), "http://127.0.0.1:7337/invite#secret");
  assert.equal(
    settledRemoteUrl(model, "http://neha-abc.localhost:7337/"),
    "http://neha-abc.localhost:7337/",
  );
  // The invitation itself is one use, so it is never what an entry remembers.
  assert.equal(settledRemoteUrl(model, "http://neha-abc.localhost:7337/invite#secret"), null);
  // A page outside every saved Space settles nothing.
  assert.equal(settledRemoteUrl(model, "https://elsewhere.example/"), null);
});

test("settling the invite moves the one entry rather than adding a second", () => {
  const model = withRemote(emptyModel(), "http://127.0.0.1:7337/invite#secret");
  const settled = settledRemoteUrl(model, "http://neha-abc.localhost:7337/");
  const after = withRemote(model, settled);
  assert.equal(after.remotes.length, 1);
  assert.equal(after.remotes[0].url, "http://neha-abc.localhost:7337/");
  assert.equal(after.last, "http://neha-abc.localhost:7337");
});

test("a Space shows its own name, and otherwise its host", () => {
  assert.equal(spaceLabel("https://acme.example/work", "  Acme  "), "Acme");
  assert.equal(spaceLabel("https://acme.example/work", ""), "acme.example");
  assert.equal(spaceLabel("https://acme.example:8443/", undefined), "acme.example:8443");
});

test("renaming changes one Space and an empty name restores its host", () => {
  const model = withRemote(emptyModel(), "https://acme.example/");
  const named = rename(model, "https://acme.example", "Acme");
  assert.equal(named.remotes[0].label, "Acme");
  const cleared = rename(named, "https://acme.example", "  ");
  assert.equal(cleared.remotes[0].label, undefined);
  // The Local Space has no name of its own.
  assert.deepEqual(rename(withLocal(model, { localComputer: false }), LOCAL_KEY, "Home").local, {
    localComputer: false,
  });
});

test("the list leads with the Local Space, then the remote ones in record order", () => {
  let model = withRemote(emptyModel(), "https://acme.example/");
  model = withRemote(model, "https://studio.example/");
  model = withLocal(model, { localComputer: false });
  const entries = spaceEntries(model, {
    activeKey: "https://studio.example",
    waiting: { [LOCAL_KEY]: 1, "https://acme.example": 3 },
    localHost: "neha-abc.localhost:7337",
  });
  assert.deepEqual(
    entries.map((entry) => [entry.key, entry.label, entry.waiting, entry.active]),
    [
      [LOCAL_KEY, "This computer", 1, false],
      ["https://acme.example", "acme.example", 3, false],
      ["https://studio.example", "studio.example", 0, true],
    ],
  );
  assert.deepEqual(
    entries.map((entry) => entry.kind),
    ["local", "remote", "remote"],
  );
});

test("the Space after a removal is the last choice, and otherwise the first left", () => {
  const two = withRemote(
    withRemote(emptyModel(), "https://acme.example/"),
    "https://studio.example/",
  );
  assert.equal(
    nextAfterRemoval(withoutRemote(two, "https://acme.example")),
    "https://studio.example",
  );
  assert.equal(
    nextAfterRemoval(withoutRemote(two, "https://studio.example")),
    "https://acme.example",
  );
  // Nothing left, and no Local Space: the start page.
  assert.equal(
    nextAfterRemoval(
      withoutRemote(withoutRemote(two, "https://acme.example"), "https://studio.example"),
    ),
    null,
  );
  // A Local Space is the fallback when it is all that remains.
  const local = withLocal(withoutRemote(two, "https://studio.example"), { localComputer: false });
  assert.equal(nextAfterRemoval(withoutRemote(local, "https://acme.example")), LOCAL_KEY);
});

test("eviction drops the least recently used Space, never the one on screen", () => {
  const live = [
    { key: LOCAL_KEY, lastUsed: 1 },
    { key: "https://acme.example", lastUsed: 30 },
    { key: "https://studio.example", lastUsed: 10 },
  ];
  assert.equal(evictionVictim(live, "https://acme.example"), "https://studio.example");
  // The Local Space is never the victim, even when it is the oldest.
  assert.equal(evictionVictim(live, "https://studio.example"), "https://acme.example");
  assert.equal(evictionVictim([{ key: LOCAL_KEY, lastUsed: 1 }], LOCAL_KEY), null);
  assert.equal(evictionVictim([], null), null);
});

test("settles only the address that says where the Space lives", () => {
  const saved = withRemote(emptyModel(), "https://acme.example/");
  // The same page on the host the Space redirects to.
  assert.equal(
    settledRemoteUrl(
      withRemote(emptyModel(), "http://127.0.0.1:7337/"),
      "http://neha-abc.localhost:7337/",
    ),
    "http://neha-abc.localhost:7337/",
  );
  // A route inside the Space is not its address, so the entry keeps the root.
  assert.equal(settledRemoteUrl(saved, "https://acme.example/chat/01a2"), null);
  assert.equal(settledRemoteUrl(saved, "https://acme.example/?bot=writer"), null);
  // The invitation becomes the Space itself.
  const invited = withRemote(emptyModel(), "https://acme.example/invite#secret");
  assert.equal(settledRemoteUrl(invited, "https://acme.example/"), "https://acme.example/");
  // A join that lands somewhere other than the Space's root leaves the entry be.
  assert.equal(settledRemoteUrl(invited, "https://acme.example/chat/01a2"), null);
});

test("treats two views on one hostname as cookie-ambiguous", () => {
  const views = [
    { key: "http://127.0.0.1:7337", origin: "http://127.0.0.1:7337/" },
    { key: "http://127.0.0.1:7338", origin: "http://127.0.0.1:7338/" },
    { key: "https://acme.example", origin: "https://acme.example/" },
  ];
  assert.equal(hasOtherViewOnHost(views, views[0].key, views[0].origin), true);
  assert.equal(hasOtherViewOnHost(views, views[2].key, views[2].origin), false);
  assert.equal(hasOtherViewOnHost([views[0]], views[0].key, views[0].origin), false);
});

test("saved views cover an evicted Space that still holds cookies", () => {
  const model = {
    ...emptyModel(),
    remotes: [
      { url: "http://127.0.0.1:7337/" },
      { url: "http://127.0.0.1:7338/" },
      { url: "https://acme.example/" },
    ],
  };
  const views = savedViews(model, "http://127.0.0.1:7339/");
  assert.equal(hasOtherViewOnHost(views, "http://127.0.0.1:7338", "http://127.0.0.1:7338/"), true);
  assert.equal(hasOtherViewOnHost(views, "https://acme.example", "https://acme.example/"), false);
});

test("v3 model persists allowlisted locale and rejects unknown values", () => {
  const fresh = emptyModel();
  assert.equal(fresh.locale, null);
  assert.equal("locale" in serialize(fresh), false);

  const saved = setLocale(fresh, "zh-CN");
  assert.equal(saved.locale, "zh-CN");
  const wire = serialize(saved);
  assert.equal(wire.locale, "zh-CN");
  assert.equal(readModel(wire).locale, "zh-CN");

  assert.equal(setLocale(saved, "fr-FR").locale, "zh-CN");
  assert.equal(readModel({ ...wire, locale: "fr-FR" }).locale, null);

  // null restores "follow the system" and omits the key again.
  const following = setLocale(saved, null);
  assert.equal(following.locale, null);
  assert.equal("locale" in serialize(following), false);
  assert.equal(readModel(serialize(following)).locale, null);
});

test("v3 model persists the time zone and keeps aliases under their modern names", () => {
  const fresh = emptyModel();
  assert.equal(fresh.timeZone, null);
  assert.equal("timeZone" in serialize(fresh), false);

  const saved = setTimeZone(fresh, "asia/shanghai");
  assert.equal(saved.timeZone, "Asia/Shanghai", "case is normalized to the IANA spelling");
  const wire = serialize(saved);
  assert.equal(wire.timeZone, "Asia/Shanghai");
  assert.deepEqual(readModel(wire).timeZone, "Asia/Shanghai");

  // A v3 file written before the field existed reads as "follow this computer".
  const legacy = readModel({ version: 3, remotes: [] });
  assert.equal(legacy.timeZone, null);
  assert.equal("timeZone" in serialize(legacy), false);

  for (const value of ["EST5EDT", "GMT", "America/Ciudad_Juarez"]) {
    assert.equal(setTimeZone(fresh, value).timeZone, value, value);
  }
  assert.equal(setTimeZone(fresh, "EST5EDT").timeZone, "EST5EDT");
  assert.equal(setTimeZone(fresh, "asia/kolkata").timeZone, "Asia/Kolkata");
  assert.equal(setTimeZone(fresh, "europe/kyiv").timeZone, "Europe/Kyiv");
  assert.equal(setTimeZone(fresh, "Etc/UTC").timeZone, "UTC");

  // An invalid name keeps the saved choice and never reaches the file.
  for (const value of ["+08:00", "-05:00", "SystemV/EST5", "Not/A_Zone", "", "UTC+8"]) {
    assert.equal(setTimeZone(saved, value).timeZone, "Asia/Shanghai", value);
    assert.equal(readModel({ ...wire, timeZone: value }).timeZone, null, value);
  }

  const following = setTimeZone(saved, null);
  assert.equal(following.timeZone, null);
  assert.equal("timeZone" in serialize(following), false);
  assert.equal(readModel(serialize(following)).timeZone, null);
});

test("custom Space domains require mutual attestation and stay disjoint from the root namespace", () => {
  const root = "https://neha.corp.example";
  const custom = "https://team.corp.example";

  assert.equal(isCustomSpaceOrigin(custom, root), true);
  assert.equal(isCustomSpaceOrigin("https://team.neha.corp.example", root), false);
  assert.equal(isCustomSpaceOrigin(root, root), false);
  assert.equal(isCustomSpaceOrigin("http://team.corp.example", root), false);
  assert.equal(isCustomSpaceOrigin("https://team.corp.example:8443", root), false);
  assert.equal(isCustomSpaceOrigin("https://127.0.0.1", root), false);
  assert.equal(isCustomSpaceOrigin("https://localhost", root), false);
  // Root origin itself must also be a public DNS hostname (blocks client-side SSRF to IP/localhost).
  assert.equal(isCustomSpaceOrigin(custom, "https://127.0.0.1"), false);
  assert.equal(isCustomSpaceOrigin(custom, "https://169.254.169.254"), false);
  assert.equal(isCustomSpaceOrigin(custom, "https://localhost"), false);

  // Unattested bootstrap fails closed for custom domains, preventing spoofed root_origin.
  assert.equal(
    validateSpaceBootstrap(custom, { address_mode: "subdomain", root_origin: root }),
    null,
  );
  // Once attested over HTTPS by root_origin, bootstrap carries customDomain: true.
  const verified = validateSpaceBootstrap(
    custom,
    { address_mode: "subdomain", root_origin: root },
    { customDomainVerified: true },
  );
  assert.deepEqual(verified, {
    addressMode: "subdomain",
    rootOrigin: root,
    customDomain: true,
  });

  // Saved model persists customDomain and restores savedRootFor + customSpaceOriginsForRoot.
  let model = withRemote(emptyModel(), `${custom}/`);
  model = setRemoteBootstrap(model, custom, verified);
  const restored = readModel(serialize(model));
  assert.equal(savedRootFor(restored, custom), root);
  assert.deepEqual([...customSpaceOriginsForRoot(restored, root)], [custom]);

  // Handoff refuses unattested custom hosts, accepts attested ones, and exposes candidate for async attestation.
  const handoffUrl = `${custom}/__auth?code=one-time-secret`;
  assert.equal(rootHandoff(root, handoffUrl), null);
  assert.deepEqual(rootHandoff(root, handoffUrl, new Set([custom])), {
    key: custom,
    url: handoffUrl,
    customDomain: true,
  });
  assert.deepEqual(customHandoffCandidate(root, handoffUrl), {
    key: custom,
    url: handoffUrl,
    host: "team.corp.example",
  });
  assert.equal(
    customHandoffCandidate(root, "https://team.neha.corp.example/__auth?code=one-time-secret"),
    null,
  );
});

test("mergeCatalog tracks custom-domain Spaces and refuses cross-deployment hijacking", () => {
  const rootA = "https://neha.corp.example";
  const rootB = "https://other.example.com";
  const custom = "https://team.corp.example";

  // Catalog from rootA registers the custom-domain Space with customDomain: true.
  const added = mergeCatalog(emptyModel(), rootA, [
    { address: "default", name: "Team", status: "active", url: `${custom}/` },
  ]);
  assert.equal(savedRootFor(added, custom), rootA);
  assert.deepEqual([...customSpaceOriginsForRoot(added, rootA)], [custom]);

  // A malicious or misconfigured rootB cannot hijack a Space already owned by rootA,
  // nor a saved SingleOrigin, Direct, or unstamped Space.
  const hijacked = mergeCatalog(added, rootB, [
    { address: "spoof", name: "Spoof", status: "active", url: `${custom}/` },
  ]);
  assert.equal(savedRootFor(hijacked, custom), rootA);
  assert.equal(savedRootFor(hijacked, "https://spoof.other.example.com"), null);
  assert.deepEqual([...customSpaceOriginsForRoot(hijacked, rootB)], []);

  const singleOriginModel = setRemoteBootstrap(
    withRemote(emptyModel(), "https://solo.example.com/"),
    "https://solo.example.com",
    { addressMode: "single_origin" },
  );
  const afterSingleHijack = mergeCatalog(singleOriginModel, rootB, [
    { address: "solo", name: "Hijack", status: "active", url: "https://solo.example.com/" },
  ]);
  assert.equal(savedRootFor(afterSingleHijack, "https://solo.example.com"), null);
  assert.equal(
    singleOriginRootFor(afterSingleHijack, "https://solo.example.com"),
    "https://solo.example.com",
  );

  const unstampedModel = withRemote(emptyModel(), "https://manual.example.com/");
  const afterUnstampedHijack = mergeCatalog(unstampedModel, rootB, [
    { address: "manual", name: "Hijack", status: "active", url: "https://manual.example.com/" },
  ]);
  assert.equal(savedRootFor(afterUnstampedHijack, "https://manual.example.com"), null);

  // Switching back to the built-in subdomain replaces the catalog-managed custom-domain row.
  const reverted = mergeCatalog(added, rootA, [
    {
      address: "default",
      name: "Team",
      status: "active",
      url: "https://default.neha.corp.example/",
    },
  ]);
  assert.equal(savedRootFor(reverted, custom), null);
  assert.equal(savedRootFor(reverted, "https://default.neha.corp.example"), rootA);
});

test("desktop power settings default on for keep-awake, off for auto-lock, and migrate the old sleep switch", () => {
  const model = emptyModel();
  assert.deepEqual(desktopPowerConfig(model), { keepAwake: true, preventAutoLock: false });

  // A file from before the block existed keeps tier 1 off only when the old
  // Remote Access record explicitly turned sleep prevention off.
  const migrated = readModel({
    version: 3,
    remoteAccess: { enabled: true, port: 7443, preventSleep: false },
  });
  assert.deepEqual(desktopPowerConfig(migrated), { keepAwake: false, preventAutoLock: false });
  const defaulted = readModel({
    version: 3,
    remoteAccess: { enabled: true, port: 7443 },
  });
  assert.deepEqual(desktopPowerConfig(defaulted), { keepAwake: true, preventAutoLock: false });

  // Saving tier 1 mirrors the legacy field so an older shell keeps honoring it.
  const saved = setDesktopPower(model, { keepAwake: false, preventAutoLock: true });
  assert.deepEqual(desktopPowerConfig(saved), { keepAwake: false, preventAutoLock: true });
  assert.equal(saved.remoteAccess.preventSleep, false);
  const body = serialize(saved);
  assert.deepEqual(body.desktopPower, { keepAwake: false, preventAutoLock: true });
  assert.deepEqual(readModel(body).desktopPower, { keepAwake: false, preventAutoLock: true });

  // Defaults are not written into the file, keeping older shells untouched.
  assert.equal(JSON.stringify(serialize(emptyModel())).includes("desktopPower"), false);
  assert.equal(setDesktopPower(model, { keepAwake: true }).remoteAccess.preventSleep, true);
});

test("saving Remote Access without preventSleep keeps the current keep-awake tier", () => {
  const configured = withRemoteAccess(emptyModel(), {
    enabled: true,
    mode: "proxy",
    externalOrigin: "https://pc.example",
  });
  const saved = setDesktopPower(configured, { keepAwake: false });
  const validated = validateRemoteAccess({ enabled: true }, remoteAccessConfig(saved));
  assert.equal("message" in validated, false);
  const merged = withRemoteAccess(saved, validated.config);
  assert.deepEqual(desktopPowerConfig(merged), { keepAwake: false, preventAutoLock: false });
  assert.equal(merged.remoteAccess.preventSleep, false);
});

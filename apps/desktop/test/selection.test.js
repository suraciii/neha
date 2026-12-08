const assert = require("node:assert/strict");
const { test } = require("node:test");

const {
  LOCAL_KEY,
  addressOf,
  canonicalRootLogin,
  catalogRoots,
  emptyModel,
  evictionVictim,
  hasOtherViewOnHost,
  hostedRootFor,
  nextAfterRemoval,
  savedViews,
  normalizeRemoteUrl,
  normalizedRoot,
  probeUrl,
  isSpaceCookie,
  isHostCookie,
  isRootEntryPath,
  mergeCatalog,
  readModel,
  rememberedRemoteUrl,
  rootOriginFor,
  rootHandoff,
  rootNavigationAllowed,
  rename,
  remoteLocalComputer,
  serialize,
  setRemoteLocalComputer,
  setQuitOnClose,
  settledRemoteUrl,
  spaceEntries,
  spaceLabel,
  withLocal,
  withIsolatedComputers,
  withRemote,
  withoutRemote,
} = require("../src/selection");

test("accepts an https Space and keeps its path", () => {
  assert.equal(
    normalizeRemoteUrl(" https://space.example.com/chat "),
    "https://space.example.com/chat",
  );
});

test("accepts loopback http for local development", () => {
  assert.equal(normalizeRemoteUrl("http://127.0.0.1:7337"), "http://127.0.0.1:7337/");
  assert.equal(normalizeRemoteUrl("http://neha-abc.localhost:7337"), "http://neha-abc.localhost:7337/");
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

test("probes a localhost Space through loopback", () => {
  assert.equal(probeUrl("http://neha-abc.localhost:7337"), "http://127.0.0.1:7337/");
  assert.equal(probeUrl("https://space.example.com"), "https://space.example.com/");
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
  for (const path of ["/space-invite", "/invite", "/setup", "/login", "/reset", "/device"]) {
    assert.equal(isRootEntryPath(path), true, path);
  }
  assert.equal(isRootEntryPath("/chat"), false);
  assert.equal(isRootEntryPath("/space-invite/"), false);
});

test("derives the deployment root from a local or hosted Space origin", () => {
  assert.equal(rootOriginFor("http://neha-abc123.localhost:7337/invite#secret"), "http://localhost:7337");
  assert.equal(rootOriginFor("http://neha-abc123.localhost"), "http://localhost");
  assert.equal(rootOriginFor("http://work.localhost:7337"), "http://localhost:7337");
  assert.equal(rootOriginFor("http://localhost:7337"), "http://localhost:7337");
  assert.equal(rootOriginFor("https://acme.example.com:8443/chat"), "https://example.com:8443");
  assert.equal(rootOriginFor("https://acme.example.com"), "https://example.com");
  assert.equal(rootOriginFor("http://127.0.0.1:7337/"), "http://127.0.0.1:7337");
  assert.equal(rootOriginFor("https://127.0.0.1:7337/"), "https://127.0.0.1:7337");
});

test("a bare domain, unrelated IP, or malformed origin has no deployment root", () => {
  for (const value of [
    "https://example.com",
    "http://127.0.0.2:7337",
    "http://[::1]:7337",
    "ftp://acme.example.com",
    "https://user:secret@acme.example.com",
    "not a URL",
  ]) {
    assert.equal(rootOriginFor(value), null, value);
  }
});

test("allows only the root login page carrying a Space for that deployment", () => {
  assert.equal(
    canonicalRootLogin("https://acme.example.com", "https://example.com/login?space=space-123"),
    true,
  );
  assert.equal(
    canonicalRootLogin("https://acme.example.com", "https://example.com/login?next=%2F&space=space-123"),
    true,
  );
  assert.equal(
    canonicalRootLogin("http://neha-abc.localhost:7337", "http://localhost:7337/login?space=space-123"),
    true,
  );
  assert.equal(
    canonicalRootLogin("http://work.localhost:7337", "http://localhost:7337/login?space=space-123"),
    true,
  );
  assert.equal(
    canonicalRootLogin("http://127.0.0.1:7337", "http://127.0.0.1:7337/login?space=space-123"),
    true,
  );
});

test("refuses every root target except the Space's fragment-free login", () => {
  const space = "https://acme.example.com";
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
    assert.equal(canonicalRootLogin(space, target), false, target);
  }
  assert.equal(canonicalRootLogin("https://example.com", "https://example.com/login?space=space-123"), false);
});

test("derives a hosted root only for a Space that has one", () => {
  assert.equal(hostedRootFor("https://acme.example.com"), "https://example.com");
  assert.equal(hostedRootFor("http://work.localhost:7337"), "http://localhost:7337");
  assert.equal(hostedRootFor(LOCAL_KEY), null);
  assert.equal(hostedRootFor("https://example.com"), null);
  assert.equal(hostedRootFor("https://user:secret@acme.example.com"), null);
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
  for (const target of [
    "https://acme.example.com/__auth",
    "https://acme.example.com/__auth?code=",
    "https://acme.example.com/__auth?code=%20",
    "https://acme.example.com/__auth?code=one&code=two",
    "https://acme.example.com/__auth?code=one#fragment",
    "https://acme.example.com/__auth?code=one#",
    "https://user@acme.example.com/__auth?code=one",
    "https://acme.example.com/__auth/",
    "https://studio.other.example/__auth?code=one",
    "https://example.com/__auth?code=one",
  ]) {
    assert.equal(rootHandoff(root, target), null, target);
  }
  assert.equal(
    rootHandoff("http://localhost:7337", "http://localhost:7337/__auth?code=one"),
    null,
  );
  assert.equal(
    rootHandoff("http://127.0.0.1:7337", "http://127.0.0.1:7337/__auth?code=one"),
    null,
  );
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
  assert.deepEqual(local.local, { localComputer: true, isolatedComputers: false });
  assert.equal(local.last, LOCAL_KEY);

  const remote = readModel({ version: 1, mode: "remote", spaceUrl: "https://acme.example/x" });
  assert.equal(remote.remotes.length, 1);
  assert.equal(remote.last, "https://acme.example");
});

test("the isolated Hosted Computers choice is a strict boolean a saved list may lack", () => {
  // A file written before the choice existed reads as off, at every version.
  for (const version of [1, 2, 3]) {
    const body = version === 1
      ? { version, mode: "local", localComputer: false }
      : { version, local: { localComputer: false } };
    assert.equal(readModel(body).local.isolatedComputers, false);
  }
  assert.equal(readModel({ version: 3, local: { isolatedComputers: "true" } }).local.isolatedComputers, false);

  const model = withIsolatedComputers(readModel({ version: 3, local: {} }), true);
  assert.equal(model.local.isolatedComputers, true);
  assert.equal(model.local.localComputer, false);
  const body = serialize(model);
  assert.equal(body.version, 3);
  assert.deepEqual(body.local, { localComputer: false, isolatedComputers: true });
  assert.deepEqual(readModel(body), model);
  // An older shell reads the same file and ignores the choice it does not know.
  assert.equal(body.local.localComputer, false);

  assert.equal(withIsolatedComputers(model, "true").local.isolatedComputers, false);
  assert.equal(withIsolatedComputers(emptyModel(), true).local, null);
  assert.equal(
    withLocal(model, { localComputer: true, isolatedComputers: true }).local.isolatedComputers,
    true,
  );
});

test("refuses a body that names no list", () => {
  assert.equal(readModel({ version: 4 }), null);
  assert.equal(readModel({ version: 2, remotes: [{ url: "not a url" }] }), null);
  assert.equal(readModel(null), null);
});

test("writes back the shape it read", () => {
  const model = withRemote(withRemote(emptyModel(), "https://acme.example/"), "https://studio.example/");
  const body = serialize(model);
  assert.equal(body.version, 3);
  assert.deepEqual(readModel(body), model);
});

test("a Space keeps whether this machine is paired as its Local Computer", () => {
  let model = withRemote(emptyModel(), "https://acme.example/");
  assert.equal(remoteLocalComputer(model, "https://acme.example"), false);
  model = setRemoteLocalComputer(model, "https://acme.example", true);
  assert.equal(remoteLocalComputer(model, "https://acme.example"), true);
  const body = serialize(model);
  assert.equal(body.remotes[0].localComputer, true);
  assert.equal(readModel(body).remotes[0].localComputer, true);
  assert.equal(readModel({ version: 2, remotes: [{ url: "https://acme.example/" }] }).remotes[0].localComputer, undefined);
  assert.equal(readModel({ version: 1, mode: "remote", spaceUrl: "https://acme.example/" }).remotes[0].localComputer, undefined);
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
    model.remotes.map((entry) => [entry.url, entry.name, entry.catalog === true]),
    [
      ["https://acme.example.com/", "Acme", false],
      ["https://studio.example.com/", "Studio", true],
    ],
  );
  assert.deepEqual(
    spaceEntries(model).filter((entry) => entry.kind === "remote").map((entry) => entry.label),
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
  assert.equal(
    settledRemoteUrl(model, "http://neha-abc.localhost:7337/invite#secret"),
    null,
  );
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
    isolatedComputers: false,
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
  const two = withRemote(withRemote(emptyModel(), "https://acme.example/"), "https://studio.example/");
  assert.equal(nextAfterRemoval(withoutRemote(two, "https://acme.example")), "https://studio.example");
  assert.equal(nextAfterRemoval(withoutRemote(two, "https://studio.example")), "https://acme.example");
  // Nothing left, and no Local Space: the start page.
  assert.equal(nextAfterRemoval(withoutRemote(withoutRemote(two, "https://acme.example"), "https://studio.example")), null);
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
    settledRemoteUrl(withRemote(emptyModel(), "http://127.0.0.1:7337/"), "http://neha-abc.localhost:7337/"),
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
  assert.equal(
    hasOtherViewOnHost(
      views,
      "http://127.0.0.1:7338",
      "http://127.0.0.1:7338/",
    ),
    true,
  );
  assert.equal(
    hasOtherViewOnHost(views, "https://acme.example", "https://acme.example/"),
    false,
  );
});

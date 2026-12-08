// Pure validation and the Space list the desktop shell remembers.
//
// Keeping this Electron-free makes the multi-Space boundary testable: what a
// remote Space address may be, how a saved list reads and changes, and the one
// label a Space shows. The shell owns cookies, views, and sessions; this module
// owns the file's shape and its rules.

/** The key the one Local Space's entry uses. */
const LOCAL_KEY = "local";

function isLoopbackHost(hostname) {
  return (
    hostname === "127.0.0.1" ||
    hostname === "localhost" ||
    hostname === "[::1]" ||
    hostname === "::1" ||
    hostname.endsWith(".localhost")
  );
}

function normalizeRemoteUrl(value) {
  let url;
  try {
    url = new URL(String(value).trim());
  } catch {
    throw new Error("enter a Space address such as https://space.example.com");
  }
  if (url.username || url.password) {
    throw new Error("the Space address must not carry credentials");
  }
  if (url.protocol !== "https:" && !(url.protocol === "http:" && isLoopbackHost(url.hostname))) {
    throw new Error("a remote Space must use https; only a loopback Space may use http");
  }
  // Keep the path and fragment: a remote invitation is an /invite#secret URL,
  // not just the origin. The shell loads this exact page so the Space's own
  // join screen receives the secret.
  return url.href;
}

/**
 * The URL a trusted main-process request uses to reach a Space.
 *
 * Chromium resolves `*.localhost` for the window, but Node's Windows resolver
 * does not. A `.localhost` Space is on this machine, so its probe goes to the
 * same port on 127.0.0.1; the browser still loads the named origin.
 */
function probeUrl(origin) {
  const url = new URL(origin);
  if (url.hostname.endsWith(".localhost")) {
    url.hostname = "127.0.0.1";
  }
  return url.href;
}

/** A saved list with nothing in it. */
function emptyModel() {
  return { local: null, remotes: [], dismissed: [], roots: [], last: null, quitOnClose: false };
}

/**
 * The key one remote address belongs to: its origin.
 *
 * The key is the origin rather than the address so an invitation's exact page
 * and the Space it settles on stay one entry.
 */
function originKey(value) {
  try {
    return new URL(String(value)).origin;
  } catch {
    return null;
  }
}

/**
 * Whether `nextUrl` is the canonical host a loopback address redirects to.
 *
 * A local Space serves `127.0.0.1:<port>` and redirects the browser to the
 * hostname stable for its home, `neha-<hash>.localhost:<port>`. Both names reach
 * one Space, so one entry covers them.
 */
function canonicalLocalRedirect(fromOrigin, nextUrl) {
  try {
    const current = new URL(fromOrigin);
    const next = new URL(nextUrl);
    if (current.port !== next.port) return false;
    if (
      current.hostname !== "127.0.0.1" &&
      current.hostname !== "localhost" &&
      current.hostname !== "[::1]"
    ) {
      return false;
    }
    return /^neha-[a-f0-9]+\.localhost$/.test(next.hostname);
  } catch {
    return false;
  }
}

/**
 * The deployment root that can sign an Account in for one Space.
 *
 * A Local Space keeps its stable `neha-<hash>.localhost` browser host, while a
 * hosted Space sits one label below the deployment's root. A bare domain or an
 * unrelated IP names no deployment root, so it cannot widen navigation.
 */
function rootOriginFor(value) {
  let current;
  try {
    current = new URL(String(value));
  } catch {
    return null;
  }
  if (current.username || current.password) return null;
  if (
    (current.protocol === "http:" || current.protocol === "https:") &&
    current.hostname === "127.0.0.1"
  ) {
    return current.origin;
  }
  if (current.protocol === "http:" && current.hostname.endsWith(".localhost")) {
    return `http://localhost${current.port ? `:${current.port}` : ""}`;
  }
  if (current.protocol === "http:" && current.hostname === "localhost") {
    return current.origin;
  }
  if (current.protocol !== "https:") return null;
  const labels = current.hostname.split(".");
  const domainLabel = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/i;
  if (
    labels.length < 3 ||
    labels.some((label) => !domainLabel.test(label)) ||
    /^\d+$/.test(labels[labels.length - 1])
  ) {
    return null;
  }
  return `https://${labels.slice(1).join(".")}${current.port ? `:${current.port}` : ""}`;
}

/**
 * The exact deployment root a request may carry credentials to.
 *
 * A saved Space's parent host is only a candidate; this accepts a clean HTTPS
 * origin or a loopback HTTP origin, with no path, query, fragment, or userinfo.
 */
function normalizedRoot(value) {
  let url;
  try {
    url = new URL(String(value));
  } catch {
    return null;
  }
  if (url.username || url.password || url.search || url.hash) return null;
  if (url.pathname !== "/") return null;
  if (url.protocol === "https:") return url.origin;
  if (url.protocol !== "http:") return null;
  return isLoopbackHost(url.hostname) && !url.hostname.endsWith(".localhost")
    ? url.origin
    : null;
}

/** The deployment root a saved Space can open, or null when it has none. */
function hostedRootFor(value) {
  if (value === LOCAL_KEY) return null;
  return normalizedRoot(rootOriginFor(value));
}

/** Whether a root view may stay on `value` without leaving its own origin. */
function rootNavigationAllowed(rootOrigin, value) {
  const root = normalizedRoot(rootOrigin);
  if (root === null) return false;
  try {
    const next = new URL(String(value));
    return (
      (next.protocol === "https:" || next.protocol === "http:") &&
      next.origin === root &&
      !next.username &&
      !next.password
    );
  } catch {
    return false;
  }
}

/**
 * The one Space handoff a root view may follow, or null.
 *
 * The code is returned only for the view's one load. Callers remember the
 * Space's origin, never this URL.
 */
function rootHandoff(rootOrigin, value) {
  const root = normalizedRoot(rootOrigin);
  if (root === null) return null;
  const raw = String(value);
  if (raw.includes("#")) return null;
  let next;
  try {
    next = new URL(raw);
  } catch {
    return null;
  }
  if (
    next.pathname !== "/__auth" ||
    next.origin === root ||
    next.username ||
    next.password ||
    rootOriginFor(next.href) !== root
  ) {
    return null;
  }
  const codes = next.searchParams.getAll("code");
  if (codes.length !== 1 || codes[0].trim() === "") return null;
  const key = originKey(next.href);
  return key === null ? null : { key, url: next.href };
}

/** The address a model may keep: a handoff code is never saved. */
function rememberedRemoteUrl(value) {
  try {
    const url = new URL(String(value));
    return url.pathname === "/__auth" ? `${url.origin}/` : String(value);
  } catch {
    return null;
  }
}

/** Whether `nextUrl` is the one root-domain sign-in page for this Space. */
function canonicalRootLogin(spaceOrigin, nextUrl) {
  const root = rootOriginFor(spaceOrigin);
  if (root === null) return false;
  let next;
  try {
    next = new URL(String(nextUrl));
  } catch {
    return false;
  }
  const space = next.searchParams.getAll("space");
  return (
    next.origin === root &&
    next.pathname === "/login" &&
    !next.username &&
    !next.password &&
    !next.href.includes("#") &&
    space.length === 1 &&
    space[0]?.trim().length > 0
  );
}

/** Whether a cookie is the SingleOrigin Host Session. */
function isHostCookie(name) {
  return name === "neha_host" || name === "__Host-neha_host";
}

/** Whether a URL path is a deployment-root entry rather than a Space page. */
function isRootEntryPath(pathname) {
  return (
    pathname === "/space-invite" ||
    pathname === "/invite" ||
    pathname === "/setup" ||
    pathname === "/login" ||
    pathname === "/reset" ||
    pathname === "/device"
  );
}

/** Whether a cookie belongs to a Space rather than the deployment root. */
function isSpaceCookie(name) {
  return (
    name.startsWith("neha_session_") ||
    name.startsWith("neha_space_") ||
    name.startsWith("__Host-neha_space_")
  );
}

/**
 * Whether another open view shares this origin's hostname.
 *
 * Cookies ignore the port, so two saved loopback Spaces on one hostname can
 * expose each other's cookies to the main process. Such a view's cookie is not
 * safe to send or clear for one Space without a persisted Space id.
 */
function hasOtherViewOnHost(views, key, origin) {
  const host = new URL(origin).hostname;
  return views.some((view) => {
    if (view.key === key || typeof view.origin !== "string") return false;
    const other = originKey(view.origin);
    return other !== null && new URL(other).hostname === host;
  });
}

/** Every saved remote and the Local Space as cookie-ownership views. */
function savedViews(model, localOrigin) {
  const views = [];
  for (const entry of model.remotes) {
    const origin = originKey(entry.url);
    if (origin !== null) views.push({ key: origin, origin });
  }
  if (typeof localOrigin === "string" && localOrigin) {
    views.push({ key: LOCAL_KEY, origin: localOrigin });
  }
  return views;
}

/** The saved entry that `url` belongs to, or -1. */
function remoteIndexOf(model, url) {
  const key = originKey(url);
  if (key === null) return -1;
  return model.remotes.findIndex((entry) => {
    const entryKey = originKey(entry.url);
    return entryKey === key || canonicalLocalRedirect(entryKey, url);
  });
}

/** Reads the saved body into the model, or null when it names no list. */
function readModel(body) {
  if (typeof body !== "object" || body === null) return null;
  if (body.version === 3) return readV3(body);
  if (body.version === 2) return readV2(body);
  if (body.version === 1) return fromV1(body);
  return null;
}

function readV3(body) {
  const model = readV2(body);
  if (!model) return null;
  model.quitOnClose = body.quitOnClose === true;
  const dismissed = new Set(model.dismissed);
  if (Array.isArray(body.dismissed)) {
    for (const value of body.dismissed) {
      if (typeof value !== "string") continue;
      const key = originKey(value);
      if (key !== null) dismissed.add(key);
    }
  }
  model.dismissed = [...dismissed];
  if (Array.isArray(body.roots)) {
    for (const value of body.roots) {
      if (typeof value !== "string") continue;
      const root = normalizedRoot(value);
      if (root !== null && !model.roots.includes(root)) model.roots.push(root);
    }
  }
  return model;
}

function readV2(body) {
  const model = emptyModel();
  if (body.local && typeof body.local === "object") {
    model.local = {
      localComputer: body.local.localComputer === true,
      // A file from before the isolated choice reads as off.
      isolatedComputers: body.local.isolatedComputers === true,
    };
  }
  if (Array.isArray(body.remotes)) {
    for (const entry of body.remotes) {
      if (typeof entry?.url !== "string") return null;
      const url = rememberedRemoteUrl(entry.url);
      if (url === null) return null;
      const key = originKey(url);
      if (key === null) return null;
      const label = typeof entry.label === "string" ? entry.label.trim() : "";
      const name = typeof entry.name === "string" ? entry.name.trim() : "";
      const known = model.remotes.find((candidate) => originKey(candidate.url) === key);
      if (known) {
        known.url = url;
        if (label) known.label = label;
        if (name) known.name = name;
        if (entry.catalog === true) known.catalog = true;
        if (entry.localComputer === true) known.localComputer = true;
      } else {
        model.remotes.push({
          url,
          ...(label ? { label } : {}),
          ...(name ? { name } : {}),
          ...(entry.catalog === true ? { catalog: true } : {}),
          ...(entry.localComputer === true ? { localComputer: true } : {}),
        });
      }
    }
  }
  model.last = readLast(body.last, model);
  return model;
}

// The Local Space is the one entry whose address the Space itself prints at
// each start, so a saved list never stores it.
function fromV1(body) {
  const model = emptyModel();
  if (body.mode === "local") {
    model.local = { localComputer: body.localComputer === true, isolatedComputers: false };
    model.last = LOCAL_KEY;
    return model;
  }
  if (body.mode === "remote" && typeof body.spaceUrl === "string") {
    const url = rememberedRemoteUrl(body.spaceUrl);
    const key = url === null ? null : originKey(url);
    if (key === null) return null;
    model.remotes.push({ url });
    model.last = key;
    return model;
  }
  return null;
}

function readLast(value, model) {
  if (typeof value !== "string") return null;
  if (value === LOCAL_KEY) return model.local ? LOCAL_KEY : null;
  const key = originKey(value);
  if (key === null) return null;
  return model.remotes.some((entry) => originKey(entry.url) === key) ? key : null;
}

/** The body the shell writes: the model with its version named. */
function serialize(model) {
  const body = { version: 3 };
  if (model.quitOnClose === true) body.quitOnClose = true;
  if (model.local) {
    body.local = {
      localComputer: model.local.localComputer === true,
      isolatedComputers: model.local.isolatedComputers === true,
    };
  }
  body.remotes = model.remotes.map((entry) => ({
    url: entry.url,
    ...(entry.label ? { label: entry.label } : {}),
    ...(entry.name ? { name: entry.name } : {}),
    ...(entry.catalog === true ? { catalog: true } : {}),
    ...(entry.localComputer === true ? { localComputer: true } : {}),
  }));
  if (model.dismissed?.length) body.dismissed = model.dismissed;
  if (model.roots?.length) body.roots = model.roots;
  if (model.last) body.last = model.last;
  return body;
}

/** Sets whether closing the last window quits instead of hiding the app. */
function setQuitOnClose(model, value) {
  return { ...model, quitOnClose: value === true };
}

/** Adds or updates the remote Space at `url`, and makes it the last shown. */
function withRemote(model, url, label) {
  const remembered = rememberedRemoteUrl(url);
  if (remembered === null) return model;
  const key = originKey(remembered);
  if (key === null) return model;
  const index = remoteIndexOf(model, remembered);
  const remotes = model.remotes.map((entry) => ({ ...entry }));
  if (index >= 0) remotes[index] = { ...remotes[index], url: remembered };
  else remotes.push({ url: remembered });
  if (label !== undefined) {
    const entry = remotes[index >= 0 ? index : remotes.length - 1];
    const trimmed = String(label).trim();
    if (trimmed) entry.label = trimmed;
    else delete entry.label;
  }
  return {
    ...model,
    remotes,
    dismissed: (model.dismissed ?? []).filter((value) => value !== key),
    last: key,
  };
}

/** Forgets the remote Space whose origin is `key`. */
function withoutRemote(model, key) {
  const remotes = model.remotes.filter((entry) => originKey(entry.url) !== key);
  const last = model.last === key ? null : model.last;
  const dismissed = [...(model.dismissed ?? []).filter((value) => value !== key), key];
  return { ...model, remotes, dismissed, last };
}

/** Whether one saved Space is also paired as a Local Computer here. */
function remoteLocalComputer(model, key) {
  const entry = model.remotes.find((candidate) => originKey(candidate.url) === key);
  return entry?.localComputer === true;
}

/** Records whether one saved Space is also paired as a Local Computer here. */
function setRemoteLocalComputer(model, key, value) {
  const remotes = model.remotes.map((entry) => {
    if (originKey(entry.url) !== key) return entry;
    const next = { ...entry };
    if (value === true) next.localComputer = true;
    else delete next.localComputer;
    return next;
  });
  return { ...model, remotes };
}

/**
 * Merges the Spaces an Account can open at one deployment root.
 *
 * The list is a directory, not an authority: an existing label stays, a Space
 * the User removed here stays removed, and a Space that left the catalog stops
 * being listed for that root, unless the shell still has to clean it up: a key
 * in `keep` stays listed until the next pass. Other roots are untouched.
 */
function mergeCatalog(model, root, spaces, { keep = [] } = {}) {
  if (!Array.isArray(spaces)) return model;
  try {
    new URL(root);
  } catch {
    return model;
  }
  const wanted = new Map();
  for (const space of spaces) {
    if (typeof space?.address !== "string" || space.address.trim() === "") return model;
    if (space.status !== undefined && space.status !== "active") continue;
    const address = space.address.trim().toLowerCase();
    // One DNS label, as the root's own address rules require. A catalog entry
    // must not be able to name another host, port, or path.
    if (!/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(address)) return model;
    let url;
    try {
      const base = new URL(root);
      url = `${base.protocol}//${address}.${base.host}/`;
    } catch {
      return model;
    }
    const key = originKey(url);
    if (key === null || rootOriginFor(url) !== root) return model;
    wanted.set(key, typeof space.name === "string" ? space.name.trim() : "");
  }
  const dismissed = model.dismissed ?? [];
  const remotes = [];
  const seen = new Set();
  for (const entry of model.remotes) {
    const key = originKey(entry.url);
    if (key === null) continue;
    const underRoot = rootOriginFor(entry.url) === root;
    if (underRoot && entry.catalog === true && !wanted.has(key) && !keep.includes(key)) continue;
    if (wanted.has(key)) {
      seen.add(key);
      const copy = { ...entry };
      const name = wanted.get(key);
      if (name) copy.name = name;
      remotes.push(copy);
    } else {
      remotes.push(entry);
    }
  }
  for (const [key, name] of wanted) {
    if (seen.has(key) || dismissed.includes(key)) continue;
    remotes.push({ url: `${key}/`, ...(name ? { name } : {}), catalog: true });
  }
  const last =
    model.last === LOCAL_KEY && model.local
      ? LOCAL_KEY
      : model.last !== null && remotes.some((entry) => originKey(entry.url) === model.last)
        ? model.last
        : null;
  const roots = model.roots?.includes(root) ? model.roots : [...(model.roots ?? []), root];
  return { ...model, remotes, roots, last };
}

/**
 * Records the one Local Space, or clears it when `local` is null.
 *
 * Both choices are written together: a Local Computer needs the User's
 * consent, and isolated Hosted Computers need a choice of their own, so a
 * caller never carries one of them over from the model by accident.
 */
function withLocal(model, local) {
  if (!local) {
    return { ...model, local: null, last: model.last === LOCAL_KEY ? null : model.last };
  }
  return {
    ...model,
    local: {
      localComputer: local.localComputer === true,
      isolatedComputers: local.isolatedComputers === true,
    },
    last: LOCAL_KEY,
  };
}

/** Sets whether the Local Space runs isolated Hosted Computers through a local Supervisor. */
function withIsolatedComputers(model, enabled) {
  if (!model.local) return model;
  return { ...model, local: { ...model.local, isolatedComputers: enabled === true } };
}

/** Renames one Space, or restores its host when the label is empty. */
function rename(model, key, label) {
  const trimmed = String(label ?? "").trim();
  if (key === LOCAL_KEY) return model;
  const remotes = model.remotes.map((entry) => {
    if (originKey(entry.url) !== key) return entry;
    const next = { ...entry };
    if (trimmed) next.label = trimmed;
    else delete next.label;
    return next;
  });
  return { ...model, remotes };
}

/** The address the shell loads for one key, or null when the key names none. */
function addressOf(model, key) {
  if (key === LOCAL_KEY) return null;
  const entry = model.remotes.find((candidate) => originKey(candidate.url) === key);
  return entry ? entry.url : null;
}

/** The label a Space shows: this computer's name, the Account name, or its host. */
function spaceLabel(url, label, name) {
  const local = typeof label === "string" ? label.trim() : "";
  if (local) return local;
  const account = typeof name === "string" ? name.trim() : "";
  if (account) return account;
  try {
    return new URL(url).host;
  } catch {
    return String(url ?? "");
  }
}

/** The host a Space shows under its label. */
function spaceHost(url) {
  try {
    return new URL(url).host;
  } catch {
    return "";
  }
}

/**
 * The rows the launcher and the picker draw, in record order: the Local Space
 * first when one is saved, then the remote Spaces.
 *
 * `state` carries what only the shell knows: the active key, each key's waiting
 * count, and whether a key's session still reaches it.
 */
function spaceEntries(model, state = {}) {
  const waiting = state.waiting ?? {};
  const online = state.online ?? {};
  const entries = [];
  if (model.local) {
    entries.push({
      key: LOCAL_KEY,
      label: state.localLabel ?? "This computer",
      host: state.localHost ?? "",
      kind: "local",
      active: state.activeKey === LOCAL_KEY,
      waiting: waiting[LOCAL_KEY] ?? 0,
      online: online[LOCAL_KEY] !== false,
    });
  }
  for (const entry of model.remotes) {
    const key = originKey(entry.url);
    if (key === null) continue;
    entries.push({
      key,
      label: spaceLabel(entry.url, entry.label, entry.name),
      host: spaceHost(entry.url),
      kind: "remote",
      active: state.activeKey === key,
      waiting: waiting[key] ?? 0,
      online: online[key] !== false,
    });
  }
  return entries;
}

/**
 * The Space to show after one is forgotten: the last choice, and otherwise the
 * first the list still holds. Null means the start page.
 */
function nextAfterRemoval(model) {
  if (model.last) return model.last;
  const first = model.remotes[0];
  return first ? originKey(first.url) : model.local ? LOCAL_KEY : null;
}

/**
 * The Space whose view to drop, given each live view's last use.
 *
 * The Space on screen and the bundled Local Space stay: one is in use, and the
 * other holds the page its own invitation opened. Null means nothing evicts.
 */
function evictionVictim(live, activeKey) {
  let victim = null;
  for (const { key, lastUsed } of live) {
    if (key === activeKey) continue;
    if (key === LOCAL_KEY) continue;
    if (!victim || lastUsed < victim.lastUsed) victim = { key, lastUsed };
  }
  return victim ? victim.key : null;
}

/**
 * Returns the address to remember after a page `url` proves, or null.
 *
 * A saved address settles to the page the Space actually serves: joining turns
 * the invitation into the Space's own page, and a loopback address may redirect
 * to the canonical `*.localhost` host. Either way one entry names where the
 * Space lives now, so the cookies and the sign-out go to the right origin. The
 * invitation itself is never remembered: it works once.
 */
function settledRemoteUrl(model, url) {
  let next;
  try {
    next = new URL(url);
  } catch {
    return null;
  }
  if (next.pathname === "/__auth") return null;
  if (next.pathname.startsWith("/invite")) return null;
  if (next.pathname.startsWith("/space-invite")) return null;
  const index = remoteIndexOf(model, next.href);
  if (index < 0) return null;
  const saved = new URL(model.remotes[index].url);
  if (saved.href === next.href) return null;
  // Two changes say where the Space lives: the same page served from the host
  // it redirects to, and the invitation a join turned into the Space itself.
  // Any other page is a route inside the Space, not its address.
  const samePage = saved.pathname === next.pathname && saved.search === next.search;
  const joined =
    (saved.pathname.startsWith("/invite") || saved.pathname.startsWith("/space-invite")) &&
    next.pathname === "/";
  return samePage || joined ? next.href : null;
}

/**
 * The deployment roots worth reading for one saved list.
 *
 * Only a root the browser reached is kept. Saved Spaces never imply one,
 * because an inferred origin could receive a Session from another port.
 */
function catalogRoots(model) {
  // Only an origin the browser actually recorded as a deployment root may
  // receive its Session. A root merely inferred from a saved Space can point
  // at another port on that host, and browser cookies ignore the port.
  return [...new Set(model.roots ?? [])];
}

module.exports = {
  LOCAL_KEY,
  addressOf,
  canonicalRootLogin,
  canonicalLocalRedirect,
  catalogRoots,
  emptyModel,
  evictionVictim,
  hostedRootFor,
  isLoopbackHost,
  nextAfterRemoval,
  normalizeRemoteUrl,
  originKey,
  probeUrl,
  isSpaceCookie,
  isHostCookie,
  isRootEntryPath,
  readModel,
  remoteIndexOf,
  rememberedRemoteUrl,
  rename,
  hasOtherViewOnHost,
  savedViews,
  rootOriginFor,
  rootHandoff,
  rootNavigationAllowed,
  serialize,
  setQuitOnClose,
  settledRemoteUrl,
  spaceEntries,
  spaceHost,
  spaceLabel,
  remoteLocalComputer,
  setRemoteLocalComputer,
  withLocal,
  withIsolatedComputers,
  withRemote,
  withoutRemote,
  mergeCatalog,
  normalizedRoot,
};

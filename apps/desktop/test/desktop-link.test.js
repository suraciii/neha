const assert = require("node:assert/strict");
const { test } = require("node:test");
const createDesktopLink = require("../src/desktop-link");
const selection = require("../src/selection");

const CODE = "a".repeat(43);
const ROOT = "https://neha.example.com";
const SPACE = "https://design.neha.example.com";

async function flush() {
  for (let i = 0; i < 8; i += 1) {
    await new Promise((resolve) => setImmediate(resolve));
  }
}

function openLink(origin) {
  return `neha://open?origin=${encodeURIComponent(origin)}`;
}

function noRequest() {
  throw new Error("no request expected");
}

function shell(
  handler,
  { confirm = 1, model = selection.emptyModel(), hostConfig = null, add = null } = {},
) {
  const opened = [];
  const shown = [];
  const roots = [];
  const windows = [];
  const probes = [];
  const requests = [];
  const dialogs = [];
  const logs = [];
  // The order the shell did things in, for assertions about what leads.
  const events = [];
  const electron = {
    dialog: {
      showMessageBox: async (...args) => {
        dialogs.push(args[args.length - 1]);
        events.push("dialog");
        return { response: confirm };
      },
    },
    session: {
      defaultSession: {
        fetch: async (url, init = {}) => {
          requests.push({ url: String(url), init });
          return handler(String(url), init);
        },
      },
    },
  };
  const openedOptions = [];
  const shownOptions = [];
  const ctx = {
    addRemoteSpace: async (url, _bootstrap, options) => {
      events.push("add");
      opened.push(url);
      openedOptions.push(options ?? {});
      if (add) await add(url);
    },
    fetchHostConfig: async (origin) => {
      events.push("probe");
      probes.push(origin);
      return typeof hostConfig === "function" ? hostConfig(origin) : hostConfig;
    },
    model,
    openRoot: async (value, url) => {
      events.push("root");
      roots.push([value, url]);
    },
    showMainWindow: () => {
      events.push("window");
      windows.push(1);
    },
    showSpace: async (key, _handoff, _fromRoot, options) => {
      events.push("show");
      shown.push(key);
      shownOptions.push(options ?? {});
    },
    log: (...args) => {
      logs.push(args.map(String).join(" "));
    },
  };
  const link = createDesktopLink({
    ctx,
    electron,
    lib: {
      URL,
      selection,
    },
  });
  return {
    link,
    opened,
    openedOptions,
    shown,
    shownOptions,
    roots,
    windows,
    probes,
    requests,
    dialogs,
    logs,
    events,
  };
}

test("a join link redeems its code and opens the Space it names", async () => {
  const { link, opened, requests } = shell((url, init) => {
    assert.equal(url, "https://acme.example/api/host/space-invitations/desktop-redeem");
    assert.deepEqual(JSON.parse(init.body), { code: CODE });
    return {
      ok: true,
      status: 200,
      json: async () => ({ url: "https://design.acme.example/" }),
    };
  });
  link.markDesktopLinkReady();
  await link.handleDesktopLink(`neha://join?code=${CODE}&origin=https%3A%2F%2Facme.example`);
  await flush();
  assert.deepEqual(opened, ["https://design.acme.example/"]);
  assert.equal(requests.length, 1);
});

test("a link that arrives before startup waits for it", async () => {
  const { link, opened, requests } = shell(() => ({
    ok: true,
    status: 200,
    json: async () => ({ url: "https://space.example/" }),
  }));
  await link.handleDesktopLink(
    `neha://join?code=${"b".repeat(43)}&origin=https%3A%2F%2Facme.example`,
  );
  assert.equal(requests.length, 0);
  link.markDesktopLinkReady();
  await flush();
  assert.equal(requests.length, 1);
  assert.deepEqual(opened, ["https://space.example/"]);
});

test("an open link that arrives before startup waits for it", async () => {
  const { link, opened, shown } = shell(noRequest);
  await link.handleDesktopLink(openLink("https://acme.example"));
  assert.deepEqual(opened, []);
  assert.deepEqual(shown, []);
  link.markDesktopLinkReady();
  await flush();
  assert.deepEqual(opened, ["https://acme.example"]);
});

test("a cold-start queue drains both join and open links", async () => {
  const { link, opened, shown, requests, dialogs, windows } = shell(
    () => ({
      ok: true,
      status: 200,
      json: async () => ({ url: "https://joined.example/" }),
    }),
    {
      model: selection.withRemote(selection.emptyModel(), `${SPACE}/`),
    },
  );
  await link.handleDesktopLink(
    `neha://join?code=${"e".repeat(43)}&origin=https%3A%2F%2Facme.example`,
  );
  await link.handleDesktopLink(openLink(SPACE));
  assert.equal(requests.length, 0);
  assert.deepEqual(opened, []);
  assert.deepEqual(shown, []);
  link.markDesktopLinkReady();
  await flush();
  assert.equal(requests.length, 1);
  assert.deepEqual(opened, ["https://joined.example/"]);
  assert.deepEqual(shown, [SPACE]);
  assert.equal(dialogs.length, 1, "only the invitation asks for confirmation");
  assert.equal(windows.length, 2, "each accepted link shows the main window");
});

test("join still refuses a path or credentials, exactly as it always did", async () => {
  for (const value of [
    `neha://join/legacy?code=${"f".repeat(43)}&origin=https%3A%2F%2Facme.example`,
    `neha://user@join?code=${"g".repeat(43)}&origin=https%3A%2F%2Facme.example`,
  ]) {
    const { link, opened, requests } = shell(noRequest);
    link.markDesktopLinkReady();
    await link.handleDesktopLink(value);
    await flush();
    assert.equal(requests.length, 0, value);
    assert.deepEqual(opened, [], value);
  }
});

test("anything but a join or open link on a safe origin is ignored", async () => {
  const { link, opened, shown, roots, requests, dialogs } = shell(noRequest);
  link.markDesktopLinkReady();
  for (const value of [
    "https://acme.example/join?code=handoff-code-1234",
    "neha://ui/desktop.html",
    "neha://ui?origin=https%3A%2F%2Facme.example",
    "neha://open",
    "neha://open?origin=",
    "neha://open?url=https://acme.example",
    "neha://user@open?origin=https%3A%2F%2Facme.example",
    "neha://open/path?origin=https%3A%2F%2Facme.example",
    "neha://open?origin=https://acme.example#fragment",
    "neha://open?origin=https://acme.example#",
    "neha://open?origin=https://acme.example?q=1",
    "neha://join?code=short&origin=https%3A%2F%2Facme.example",
    `neha://join?code=${CODE}`,
    `neha://join?code=${CODE}&origin=http%3A%2F%2Fremote.example`,
    openLink("http://192.168.1.10"),
    openLink("https://user:pass@acme.example"),
    openLink("neha://ui"),
    openLink("file:///etc/passwd"),
  ]) {
    await link.handleDesktopLink(value);
  }
  await flush();
  assert.equal(requests.length, 0);
  assert.deepEqual(opened, []);
  assert.deepEqual(shown, []);
  assert.deepEqual(roots, []);
  assert.deepEqual(dialogs, []);
});

test("an open link names one bare origin and refuses a path, query, or fragment", async () => {
  const { link, opened, shown, roots, probes, dialogs } = shell(noRequest);
  link.markDesktopLinkReady();
  for (const origin of [
    "https://acme.example/path",
    "https://acme.example/?q=1",
    "https://acme.example/#fragment",
    "https://acme.example/?",
    "https://acme.example/#",
    "https://acme.example/console",
  ]) {
    await link.handleDesktopLink(openLink(origin));
  }
  await flush();
  assert.deepEqual(probes, []);
  assert.deepEqual(opened, []);
  assert.deepEqual(shown, []);
  assert.deepEqual(roots, []);
  assert.deepEqual(dialogs, []);
});

test("an open link opens a saved Space without asking", async () => {
  const { link, opened, shown, roots, windows, probes, dialogs } = shell(noRequest, {
    model: selection.withRemote(selection.emptyModel(), `${SPACE}/`),
  });
  link.markDesktopLinkReady();
  // A trailing slash and the default port still name the same origin.
  await link.handleDesktopLink(openLink(`${SPACE}:443/`));
  await flush();
  assert.deepEqual(shown, [SPACE]);
  assert.deepEqual(windows, [1]);
  assert.deepEqual(roots, []);
  assert.deepEqual(opened, []);
  assert.deepEqual(probes, [], "a saved Space is not probed");
  assert.deepEqual(dialogs, []);
});

test("an open link forwards only the allowlisted add-computer action and rejects unknown query params", async () => {
  const saved = shell(noRequest, {
    model: selection.withRemote(selection.emptyModel(), `${SPACE}/`),
  });
  saved.link.markDesktopLinkReady();
  await saved.link.handleDesktopLink(`${openLink(SPACE)}&action=add-computer`);
  await flush();
  assert.deepEqual(saved.shown, [SPACE]);
  assert.deepEqual(saved.shownOptions, [{ fragment: "add-computer" }]);

  // Unknown actions, empty/duplicate actions, duplicate origins, or extra query keys are refused silently.
  for (const bad of [
    `${openLink(SPACE)}&action=`,
    `${openLink(SPACE)}&action=settings`,
    `${openLink(SPACE)}&action=add-computer&action=add-computer`,
    `${openLink(SPACE)}&origin=${encodeURIComponent("https://other.example")}`,
    `${openLink(SPACE)}&extra=1`,
  ]) {
    await saved.link.handleDesktopLink(bad);
  }
  await flush();
  assert.equal(saved.shown.length, 1);

  // An unsaved Space forwards the fragment through the 3rd options argument of addRemoteSpace.
  const unsaved = shell(noRequest);
  unsaved.link.markDesktopLinkReady();
  await unsaved.link.handleDesktopLink(`${openLink(SPACE)}&action=add-computer`);
  await flush();
  assert.deepEqual(unsaved.opened, [SPACE]);
  assert.deepEqual(unsaved.openedOptions, [{ fragment: "add-computer" }]);
});

test("an open link confirms once and hands the address to the one classifier", async () => {
  // The root-versus-Space decision belongs to addRemoteSpace (and is covered
  // by space-store.test.js); the link must not probe or classify on its own,
  // so the rule has one implementation and one request.
  const { link, opened, shown, roots, windows, probes, dialogs, events } = shell(noRequest, {
    hostConfig: { address_mode: "subdomain", root_origin: `${ROOT}/` },
  });
  link.markDesktopLinkReady();
  await link.handleDesktopLink(openLink(ROOT));
  await flush();
  assert.deepEqual(events, ["dialog", "window", "add"]);
  assert.match(dialogs[0].detail, new RegExp(`^From ${ROOT}\\.`), "the dialog names the address");
  assert.deepEqual(probes, [], "the link itself probes nothing");
  assert.deepEqual(roots, []);
  assert.deepEqual(windows, [1]);
  assert.deepEqual(opened, [ROOT]);
  assert.deepEqual(shown, []);
  assert.equal(dialogs.length, 1);
});

test("a Space beneath a deployment root is handed over the same way", async () => {
  const { link, opened, shown, roots, dialogs, events } = shell(noRequest, {
    hostConfig: { address_mode: "subdomain", root_origin: ROOT },
  });
  link.markDesktopLinkReady();
  await link.handleDesktopLink(openLink(SPACE));
  await flush();
  assert.deepEqual(events, ["dialog", "window", "add"]);
  assert.deepEqual(opened, [SPACE]);
  assert.deepEqual(roots, []);
  assert.deepEqual(shown, []);
  assert.equal(dialogs.length, 1);
});

test("an unsaved Space is added only after the person confirms", async () => {
  const cases = [
    { hostConfig: null, origin: "https://acme.example" },
    {
      hostConfig: { address_mode: "single_origin", deployment_mode: "standalone" },
      origin: "https://acme.example",
    },
    {
      hostConfig: { address_mode: "subdomain" },
      origin: "https://unproven.example",
    },
    { hostConfig: null, origin: "http://localhost:7612" },
  ];
  for (const { hostConfig, origin } of cases) {
    const { link, opened, shown, roots, windows, probes, dialogs, events } = shell(noRequest, {
      hostConfig,
    });
    link.markDesktopLinkReady();
    await link.handleDesktopLink(openLink(origin));
    await flush();
    assert.deepEqual(events, ["dialog", "window", "add"], origin);
    assert.deepEqual(probes, [], `${origin} is not probed before the confirmation`);
    assert.match(dialogs[0].detail, new RegExp(`^From ${origin}\\.`), `${origin} is named`);
    assert.deepEqual(opened, [origin]);
    assert.deepEqual(windows, [1]);
    assert.deepEqual(roots, []);
    assert.deepEqual(shown, []);
    assert.equal(dialogs.length, 1);
  }
});

test("a person who declines sends nothing to the address and opens nothing", async () => {
  const { link, opened, shown, roots, windows, dialogs, probes, requests, events } = shell(
    noRequest,
    { confirm: 0, hostConfig: { address_mode: "subdomain", root_origin: ROOT } },
  );
  link.markDesktopLinkReady();
  await link.handleDesktopLink(openLink(ROOT));
  await link.handleDesktopLink(openLink(SPACE));
  await flush();
  assert.deepEqual(events, ["dialog", "dialog"]);
  assert.equal(dialogs.length, 2);
  assert.deepEqual(probes, [], "a declined address is never probed");
  assert.deepEqual(requests, [], "a declined address is never requested");
  assert.deepEqual(roots, []);
  assert.deepEqual(opened, []);
  assert.deepEqual(shown, []);
  assert.deepEqual(windows, []);
});

test("an address that cannot be added says so", async () => {
  const { link, opened, shown, roots, dialogs, logs } = shell(noRequest, {
    add: async () => {
      throw new Error("the Space did not answer (503)");
    },
  });
  link.markDesktopLinkReady();
  await link.handleDesktopLink(openLink("https://acme.example"));
  await flush();
  assert.deepEqual(opened, ["https://acme.example"], "the address was tried once");
  assert.deepEqual(shown, []);
  assert.deepEqual(roots, []);
  assert.equal(dialogs.length, 2, "one confirmation, one failure");
  assert.match(logs.join("\n"), /did not answer \(503\)/);
});

test("a refused code opens nothing and says so", async () => {
  const { link, opened, dialogs } = shell(() => ({ ok: false, status: 404 }));
  link.markDesktopLinkReady();
  await link.handleDesktopLink(
    `neha://join?code=${"c".repeat(43)}&origin=https%3A%2F%2Facme.example`,
  );
  await flush();
  assert.deepEqual(opened, []);
  assert.equal(dialogs.length, 2, "one confirmation, one failure");
});

test("a name_taken refusal guides the user back to Join in browser", async () => {
  const shownDialogs = [];
  const electron = {
    dialog: {
      showMessageBox: async (...args) => {
        const options = args[args.length - 1];
        shownDialogs.push(options);
        return { response: 1 };
      },
    },
    session: {
      defaultSession: {
        fetch: async () => ({
          ok: false,
          status: 409,
          json: async () => ({ code: "name_taken", message: "that name is already used" }),
        }),
      },
    },
  };
  const opened = [];
  const link = createDesktopLink({
    ctx: {
      addRemoteSpace: async (url) => opened.push(url),
      showMainWindow: () => {},
      log: () => {},
    },
    electron,
    lib: { URL, selection },
  });
  link.markDesktopLinkReady();
  await link.handleDesktopLink(
    `neha://join?code=${"h".repeat(43)}&origin=https%3A%2F%2Facme.example`,
  );
  await flush();
  assert.deepEqual(opened, []);
  assert.equal(shownDialogs.length, 2);
  assert.match(shownDialogs[1].message, /already used in this Space/);
  assert.match(shownDialogs[1].detail, /Join in browser/);
});

test("a person who declines the confirmation spends no code", async () => {
  const { link, opened, requests, dialogs } = shell(noRequest, { confirm: 0 });
  link.markDesktopLinkReady();
  await link.handleDesktopLink(
    `neha://join?code=${"d".repeat(43)}&origin=https%3A%2F%2Facme.example`,
  );
  await flush();
  assert.equal(dialogs.length, 1);
  assert.equal(requests.length, 0);
  assert.deepEqual(opened, []);
});

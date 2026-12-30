// The saved Space list's fixed refusals: each carries a stable code beside the
// English sentence older renderers still show.
const assert = require("node:assert/strict");
const { test } = require("node:test");
const createSpaceStore = require("../src/space-store");
const selection = require("../src/selection");
const { createTestShell } = require("./support/shell-harness");

const ROOT = "https://neha.example.com";
const SPACE = "https://design.neha.example.com";

/**
 * The space store with every shell service replaced by a recording double.
 * `hostConfig` answers the deployment config and the reachability probe
 * always succeeds, so a case opens no socket and asserts the exact calls.
 */
function remoteStore(hostConfig = null, { sendSpaceRequest = null, realConfig = false } = {}) {
  const calls = [];
  const ctx = {
    model: selection.emptyModel(),
    log: () => {},
    // `realConfig` leaves ctx.fetchHostConfig to the store's own implementation
    // (as production's Object.assign does), so a test can drive it through
    // sendSpaceRequest instead of a double that cannot fail the way it does.
    ...(realConfig
      ? {}
      : {
          fetchHostConfig: async (origin) => {
            calls.push(["config", origin]);
            return typeof hostConfig === "function" ? hostConfig(origin) : hostConfig;
          },
        }),
    fetchSpaceBootstrap: async (origin) => {
      calls.push(["bootstrap", origin]);
      return null;
    },
    openRoot: async (...args) => {
      calls.push(["root", ...args]);
    },
    showSpace: async (key) => {
      calls.push(["show", key]);
    },
    writeModel: (next) => {
      calls.push(["write"]);
      ctx.model = next;
      return next;
    },
  };
  const lib = {
    selection,
    URL,
    AbortSignal,
    TextDecoder,
    logs: { redactText: String },
    console: { error() {} },
    probe: async (origin) => {
      calls.push(["probe", origin]);
      return { status: 200 };
    },
    sendSpaceRequest:
      sendSpaceRequest ??
      (async () => {
        throw new Error("no request expected");
      }),
  };
  const store = createSpaceStore({ ctx, electron: {}, lib });
  if (realConfig) ctx.fetchHostConfig = store.fetchHostConfig;
  return { store, ctx, calls };
}

test("removeSpace refuses the Local Space and an unknown Space with codes", async (t) => {
  const main = createTestShell(t);
  assert.deepEqual(await main.ctx.removeSpace("local"), {
    ok: false,
    code: "spaces.remove.local",
    message: "the Local Space cannot be removed from this app",
  });
  assert.deepEqual(await main.ctx.removeSpace("https://missing.example"), {
    ok: false,
    code: "spaces.remove.not_saved",
    message: "that Space is not saved here",
  });
});

test("renameSpace refuses the Local Space with a code", (t) => {
  const main = createTestShell(t);
  assert.deepEqual(main.ctx.renameSpace("local", "Home"), {
    ok: false,
    code: "spaces.rename.local",
    message: "the Local Space has no name",
  });
});

test("adding a Subdomain deployment's bare root opens the bridge-less root view at /console and saves nothing", async () => {
  const { store, ctx, calls } = remoteStore({
    address_mode: "subdomain",
    deployment_mode: "standalone",
    root_origin: `${ROOT}/`,
  });
  await store.addRemoteSpace(ROOT);
  assert.deepEqual(calls, [
    ["config", ROOT],
    ["root", ROOT, `${ROOT}/console`],
  ]);
  assert.deepEqual(ctx.model.remotes, [], "the Console root is never saved as a Space");
});

test("adding a Subdomain bare root with a custom homepage at / still opens /console via /api/host/config", async () => {
  const { store, ctx, calls } = remoteStore(null, {
    realConfig: true,
    sendSpaceRequest: async (origin, options) => {
      assert.equal(origin, ROOT);
      if (options.path === "/api/host/config") {
        return {
          status: 200,
          body: JSON.stringify({
            address_mode: "subdomain",
            deployment_mode: "standalone",
            root_origin: ROOT,
          }),
        };
      }
      return { status: 200, body: "<!doctype html><h1>Custom Homepage</h1>" };
    },
  });
  await store.addRemoteSpace(ROOT);
  assert.deepEqual(calls, [["root", ROOT, `${ROOT}/console`]]);
  assert.deepEqual(
    ctx.model.remotes,
    [],
    "a root with a custom homepage is never saved as a Space",
  );
});

test("adding a Subdomain deployment's invitation link preserves the explicit path and fragment", async () => {
  const { store, ctx, calls } = remoteStore({
    address_mode: "subdomain",
    deployment_mode: "standalone",
    root_origin: ROOT,
  });
  await store.addRemoteSpace(`${ROOT}/invite#tok`);
  assert.deepEqual(calls, [
    ["config", ROOT],
    ["root", ROOT, `${ROOT}/invite#tok`],
  ]);
  assert.deepEqual(ctx.model.remotes, []);
});

test("a bare origin is a Space unless the deployment names it as its own root", async () => {
  const cases = [
    { name: "a deployment without the config endpoint", hostConfig: null },
    {
      name: "a Hosted SingleOrigin deployment, whose Console is a path",
      hostConfig: { address_mode: "single_origin", deployment_mode: "standalone" },
    },
    {
      name: "a Local deployment",
      hostConfig: { address_mode: "single_origin", deployment_mode: "local" },
    },
    {
      name: "a Space beneath a Subdomain root, which answers with the root's origin",
      origin: SPACE,
      hostConfig: { address_mode: "subdomain", root_origin: ROOT },
    },
  ];
  for (const { name, hostConfig, origin = ROOT } of cases) {
    const { store, ctx, calls } = remoteStore(hostConfig);
    await store.addRemoteSpace(origin);
    assert.deepEqual(
      calls.map(([step]) => step),
      ["config", "probe", "bootstrap", "write", "show"],
      name,
    );
    assert.deepEqual(
      ctx.model.remotes.map((entry) => entry.url),
      [`${origin}/`],
      name,
    );
  }
});

test("a deployment that cannot be asked refuses its bare origin instead of saving a Space", async () => {
  // The real fetchHostConfig is what runs here: the request itself fails, as
  // a timeout or a closed connection does in production. That must be told
  // apart from an older deployment that simply answers 404, because saving a
  // Space on a guess is not the same choice as leaving one unsaved.
  const { store, ctx, calls } = remoteStore(null, {
    realConfig: true,
    sendSpaceRequest: async () => {
      throw new Error("the connection closed");
    },
  });
  await assert.rejects(store.addRemoteSpace(ROOT), /could not be read/);
  assert.deepEqual(calls, [], "nothing after the failed config read: no probe, no write, no show");
  assert.deepEqual(ctx.model.remotes, []);
});

test("a config answer that is not JSON refuses the bare origin too", async () => {
  // A proxy or captive portal can answer 200 with an HTML page. That is not
  // the deployment saying "not a Hosted deployment", so it is refused like
  // any other unreadable answer rather than guessed into a Space.
  const { store, ctx, calls } = remoteStore(null, {
    realConfig: true,
    sendSpaceRequest: async () => ({ status: 200, body: "<html>sign in to the network</html>" }),
  });
  await assert.rejects(store.addRemoteSpace(ROOT), /could not be read/);
  assert.deepEqual(calls, [], "nothing after the unreadable answer: no probe, no write, no show");
  assert.deepEqual(ctx.model.remotes, []);
});

test("a config endpoint returning a transient server error or remote redirect refuses the bare origin", async () => {
  // A proxy or overloaded deployment can answer 502/503 or redirect to a login
  // portal on /api/host/config while `/` still responds 200. None of those are
  // "older Space without the endpoint", so they fail closed instead of saving.
  for (const answer of [
    { status: 500, body: "" },
    { status: 502, body: "" },
    { status: 503, body: "" },
    { status: 302, body: "", headers: { location: "https://portal.example.com/login" } },
  ]) {
    const { store, ctx, calls } = remoteStore(null, {
      realConfig: true,
      sendSpaceRequest: async () => answer,
    });
    await assert.rejects(store.addRemoteSpace(ROOT), /could not be read/);
    assert.deepEqual(calls, [], `HTTP ${answer.status}: no probe, no write, no show`);
    assert.deepEqual(ctx.model.remotes, []);
  }
});

test("a loopback Local Space's 307 redirect to its canonical *.localhost host is followed once", async () => {
  const loopback = "http://127.0.0.1:7337";
  const canonical = "http://neha-0123456789abcdef.localhost:7337";
  const requested = [];
  const { store, ctx, calls } = remoteStore(null, {
    realConfig: true,
    sendSpaceRequest: async (origin, options) => {
      requested.push([origin, options.path]);
      if (origin === loopback) {
        return {
          status: 307,
          body: "",
          headers: { location: `${canonical}/api/host/config` },
        };
      }
      return {
        status: 200,
        body: JSON.stringify({ address_mode: "single_origin", deployment_mode: "local" }),
      };
    },
  });
  await store.addRemoteSpace(loopback);
  assert.deepEqual(requested, [
    [loopback, "/api/host/config"],
    [canonical, "/api/host/config"],
  ]);
  assert.deepEqual(
    calls.map(([step]) => step),
    ["probe", "bootstrap", "write", "show"],
  );
  assert.deepEqual(
    ctx.model.remotes.map((entry) => entry.url),
    [`${loopback}/`],
  );
});

test("a deployment that answers the config with 404 stays an ordinary Space", async () => {
  // An older Space has no /api/host/config at all; that is an answer, not a
  // failure, and it must keep the pre-existing behavior of adding the Space.
  const { store, ctx, calls } = remoteStore(null, {
    realConfig: true,
    sendSpaceRequest: async () => ({ status: 404, body: "{}" }),
  });
  await store.addRemoteSpace(ROOT);
  assert.deepEqual(
    calls.map(([step]) => step),
    ["probe", "bootstrap", "write", "show"],
  );
  assert.deepEqual(
    ctx.model.remotes.map((entry) => entry.url),
    [`${ROOT}/`],
  );
});

test("a Subdomain root's sign-in page on a Space beneath it still opens the root view", async () => {
  const { store, ctx, calls } = remoteStore({ address_mode: "subdomain", root_origin: ROOT });
  await store.addRemoteSpace(`${SPACE}/login`);
  assert.deepEqual(calls, [
    ["config", SPACE],
    ["root", SPACE, `${SPACE}/login`],
  ]);
  assert.deepEqual(ctx.model.remotes, []);
});

test("showing the next Space after a drop opens recovery when the Local Space is refused", async (t) => {
  const main = createTestShell(t);
  const calls = [];
  main.ctx.model = selection.withLocal(selection.emptyModel(), { localComputer: false });
  main.ctx.activeKey = null;
  main.ctx.rootActive = false;
  main.ctx.pickerOpen = false;
  main.ctx.showSpace = async (key) => {
    calls.push(["space", key]);
    main.ctx.localSpaceRecovery = {
      spaceRefused: true,
      spaceId: "0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b",
      reason: "previous projection rebuild did not finish",
    };
    const error = new Error("the local Space refused to open its saved data");
    error.spaceRefused = true;
    throw error;
  };
  main.ctx.showMainWindow = () => calls.push("main");
  main.ctx.showLocalRecovery = () => {
    calls.push("recovery");
    return Promise.resolve();
  };

  await main.ctx.showAfterDrop();
  assert.deepEqual(calls, [["space", selection.LOCAL_KEY], "main", "recovery"]);
});

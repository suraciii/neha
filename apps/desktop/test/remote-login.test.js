const assert = require("node:assert/strict");
const { test } = require("node:test");
const createRemoteLogin = require("../src/remote-login");

function answer(body, status = 200) {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => body,
  };
}

function shell(handler, bootstrap = null, options = {}) {
  const opened = [];
  const saved = [];
  const bootstraps = [];
  const requests = [];
  const electron = {
    shell: {
      openExternal: async (url) => {
        opened.push(url);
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
  const ctx = {
    fetchSpaceBootstrap: async () => bootstrap,
    addRemoteSpace: async (url, bootstrap) => {
      bootstraps.push(bootstrap);
      saved.push(url);
    },
    log: () => {},
  };
  const remote = createRemoteLogin({
    ctx,
    electron,
    lib: {
      URL,
      selection: {
        normalizeRemoteUrl: (value) => {
          const parsed = new URL(value);
          if (parsed.protocol === "http:" && parsed.hostname !== "127.0.0.1") {
            throw new Error("enter a remote address such as https://example.com");
          }
          return value;
        },
      },
    },
    pollFloorMs: 1,
    ...options,
  });
  return { remote, opened, saved, bootstraps, requests, ctx };
}

const signedIn = (url) => url.endsWith("/api/host/config");

test("a signed-in deployment keeps the in-app path", async () => {
  const { remote, opened, requests } = shell((url) => {
    assert.ok(signedIn(url), url);
    return answer({
      initialized: true,
      account: { id: "account" },
      address_mode: "single_origin",
    });
  });
  const began = await remote.beginRemoteConnect("https://space.example.com");
  assert.equal(began.status, "ready");
  assert.deepEqual(opened, []);
  assert.equal(requests.length, 1);
  assert.deepEqual(await remote.waitRemoteLogin(), { status: "idle" });
});

test("an anonymous Space signs in through the browser and then opens", async () => {
  let polls = 0;
  const { remote, opened, saved, bootstraps, requests } = shell((url, init) => {
    if (signedIn(url)) {
      return answer({ initialized: true, account: null, address_mode: "single_origin" });
    }
    if (url.endsWith("/api/host/connect/start")) {
      const body = JSON.parse(init.body);
      assert.equal(body.client_kind, "desktop");
      assert.equal(body.space_invite, undefined);
      return answer({ device: "device-1", code: "ABCD1234", expires_in: 60, interval: 0.001 });
    }
    if (url.endsWith("/api/host/connect/device-1/poll")) {
      polls += 1;
      return answer({ status: polls === 1 ? "pending" : "approved" });
    }
    throw new Error(`unexpected request ${url}`);
  });

  const began = await remote.beginRemoteConnect("https://space.example.com");
  assert.deepEqual(began, { status: "waiting", host: "space.example.com" });
  assert.equal(opened.length, 1);
  assert.equal(opened[0], "https://space.example.com/device?code=ABCD1234");
  assert.equal((await remote.waitRemoteLogin()).status, "approved");
  assert.deepEqual(saved, ["https://space.example.com"]);
  assert.equal(requests.length >= 4, true);
});

test("an approved browser sign-in closes an open picker and refreshes the menu", async () => {
  let polls = 0;
  const { remote, saved, ctx } = shell((url) => {
    if (signedIn(url)) {
      return answer({ initialized: true, account: null, address_mode: "single_origin" });
    }
    if (url.endsWith("/api/host/connect/start")) {
      return answer({ device: "device-picker", code: "PICK1234", expires_in: 60, interval: 0.001 });
    }
    if (url.endsWith("/api/host/connect/device-picker/poll")) {
      polls += 1;
      return answer({ status: polls === 1 ? "pending" : "approved" });
    }
    throw new Error(`unexpected request ${url}`);
  });
  const calls = [];
  ctx.closePicker = () => calls.push("closePicker");
  ctx.installMenu = () => calls.push("installMenu");
  assert.deepEqual(await remote.beginRemoteConnect("https://space.example.com"), {
    status: "waiting",
    host: "space.example.com",
  });
  assert.equal((await remote.waitRemoteLogin()).status, "approved");
  assert.deepEqual(saved, ["https://space.example.com"]);
  assert.deepEqual(calls, ["closePicker", "installMenu"]);
});

test("a refusal in the browser ends the wait without storing the Space", async () => {
  const { remote, saved } = shell((url) => {
    if (signedIn(url)) {
      return answer({ initialized: true, account: null, address_mode: "single_origin" });
    }
    if (url.endsWith("/api/host/connect/start")) {
      return answer({ device: "device-2", code: "WXYZ7890", expires_in: 60, interval: 0.001 });
    }
    if (url.endsWith("/api/host/connect/device-2/poll")) {
      return answer({ status: "denied" });
    }
    throw new Error(`unexpected request ${url}`);
  });
  await remote.beginRemoteConnect("https://space.example.com");
  assert.equal((await remote.waitRemoteLogin()).status, "denied");
  assert.deepEqual(saved, []);
});

test("cancelling stops the wait and the request is not stored", async () => {
  const { remote, saved } = shell((url) => {
    if (signedIn(url)) {
      return answer({ initialized: true, account: null, address_mode: "single_origin" });
    }
    if (url.endsWith("/api/host/connect/start")) {
      return answer({ device: "device-3", code: "LMNO4567", expires_in: 60, interval: 5 });
    }
    throw new Error(`unexpected request ${url}`);
  });
  await remote.beginRemoteConnect("https://space.example.com");
  const waiting = remote.waitRemoteLogin();
  assert.equal(remote.cancelRemoteLogin().status, "cancelled");
  assert.equal((await waiting).status, "cancelled");
  assert.deepEqual(saved, []);
});

test("a later browser sign-in supersedes an earlier probe without losing its own wait", async () => {
  let releaseOldConfig;
  let markOldConfig;
  const oldConfigStarted = new Promise((resolve) => {
    markOldConfig = resolve;
  });
  const oldConfig = new Promise((resolve) => {
    releaseOldConfig = resolve;
  });
  let newPolls = 0;
  const { remote, opened, saved } = shell((url) => {
    if (signedIn(url)) {
      if (url.startsWith("https://old.example/")) {
        markOldConfig();
        return oldConfig.then(() =>
          answer({ initialized: true, account: null, address_mode: "single_origin" }),
        );
      }
      return answer({ initialized: true, account: null, address_mode: "single_origin" });
    }
    if (url.endsWith("/api/host/connect/start")) {
      if (url.startsWith("https://new.example/")) {
        return answer({ device: "new-device", code: "NEW1", expires_in: 60, interval: 0.001 });
      }
      return answer({ device: "old-device", code: "OLD1", expires_in: 60, interval: 0.001 });
    }
    if (url.endsWith("/api/host/connect/new-device/poll")) {
      newPolls += 1;
      return answer({ status: newPolls === 1 ? "pending" : "approved" });
    }
    throw new Error(`unexpected request ${url}`);
  });
  const tokenOld = {};
  const tokenNew = {};
  const oldBegan = remote.beginRemoteConnect("https://old.example", tokenOld);
  await oldConfigStarted;
  assert.deepEqual(await remote.beginRemoteConnect("https://new.example", tokenNew), {
    status: "waiting",
    host: "new.example",
  });
  const waiter = remote.waitRemoteLogin();

  // The old request's token cannot cancel the newer pending wait.
  assert.deepEqual(remote.cancelRemoteLogin(tokenOld), { status: "idle" });
  releaseOldConfig();
  assert.deepEqual(await oldBegan, { status: "superseded" });
  assert.deepEqual(opened, ["https://new.example/device?code=NEW1"]);
  assert.deepEqual(saved, []);

  assert.equal((await waiter).status, "approved");
  assert.equal(newPolls >= 2, true);
  assert.deepEqual(saved, ["https://new.example"]);
  assert.deepEqual(remote.cancelRemoteLogin(tokenNew), { status: "idle" });
});

test("a new begin settles the old waiter and scoped cancel only stops its own wait", async () => {
  let started = 0;
  const { remote, opened, saved } = shell((url) => {
    if (signedIn(url)) {
      return answer({ initialized: true, account: null, address_mode: "single_origin" });
    }
    if (url.endsWith("/api/host/connect/start")) {
      started += 1;
      return answer({
        device: `device-${started}`,
        code: `CODE${started}`,
        expires_in: 60,
        interval: 5,
      });
    }
    throw new Error(`unexpected request ${url}`);
  });
  const tokenFirst = {};
  await remote.beginRemoteConnect("https://first.example", tokenFirst);
  const firstWaiter = remote.waitRemoteLogin();
  assert.equal(remote.cancelRemoteLogin({}).status, "idle");

  const tokenSecond = {};
  await remote.beginRemoteConnect("https://second.example", tokenSecond);
  assert.equal((await firstWaiter).status, "cancelled");
  const secondWaiter = remote.waitRemoteLogin();
  // The old request cannot cancel the newer wait; the current one can.
  assert.deepEqual(remote.cancelRemoteLogin(tokenFirst), { status: "idle" });
  assert.deepEqual(remote.cancelRemoteLogin(tokenSecond), { status: "cancelled" });
  assert.equal((await secondWaiter).status, "cancelled");

  // A no-argument cancel still stops whichever wait is current for the UI.
  await remote.beginRemoteConnect("https://third.example", {});
  const thirdWaiter = remote.waitRemoteLogin();
  assert.deepEqual(remote.cancelRemoteLogin(), { status: "cancelled" });
  assert.equal((await thirdWaiter).status, "cancelled");
  assert.deepEqual(remote.cancelRemoteLogin(), { status: "idle" });
  assert.deepEqual(saved, []);
  assert.deepEqual(opened, [
    "https://first.example/device?code=CODE1",
    "https://second.example/device?code=CODE2",
    "https://third.example/device?code=CODE3",
  ]);
});

test("an invitation joins the Space its token names and opens it", async () => {
  let joined = false;
  const { remote, opened, saved, bootstraps, requests } = shell((url, init) => {
    if (signedIn(url) && url.startsWith("https://acme.example/")) {
      return answer({ initialized: true, account: null, address_mode: "subdomain" });
    }
    if (url.endsWith("/api/host/space-invitations/lookup")) {
      assert.deepEqual(JSON.parse(init.body), { token: "secret" });
      return answer({
        space_name: "Product Design",
        space_address: "design",
        inviter: "Cheng Chen",
        role: "member",
      });
    }
    if (url.endsWith("/api/host/connect/start")) {
      assert.equal(JSON.parse(init.body).space_invite, "secret");
      return answer({ device: "device-4", code: "PQRS1234", expires_in: 60, interval: 0.001 });
    }
    if (url.endsWith("/api/host/connect/device-4/poll")) {
      joined = true;
      return answer({ status: "approved" });
    }
    throw new Error(`unexpected request ${url}`);
  });

  const began = await remote.beginRemoteConnect("https://acme.example/space-invite#secret");
  assert.deepEqual(began, { status: "waiting", host: "acme.example" });
  // The invitation rides in the fragment: the browser keeps it out of every
  // request while the approval page can still admit a new Account.
  assert.equal(opened[0], "https://acme.example/device?code=PQRS1234#secret");
  assert.equal((await remote.waitRemoteLogin()).status, "approved");
  assert.equal(joined, true);
  assert.deepEqual(saved, ["https://design.acme.example/"]);
  assert.equal(
    bootstraps[0],
    undefined,
    "the root's bootstrap is never reused for the Space it opens",
  );
  assert.equal(
    requests.filter(({ url }) => url.endsWith("/api/space/bootstrap")).length,
    0,
    "the root's bootstrap is never reused for the Space it opens",
  );
  assert.equal(
    requests.some(({ url }) => url.includes("secret")),
    false,
    "the token rides in a request body, never in a URL",
  );
});

test("an insecure non-loopback address is refused before any request", async () => {
  const { remote, opened, requests } = shell((url) => {
    throw new Error(`unexpected request ${url}`);
  });
  const began = await remote.beginRemoteConnect("http://remote.example");
  assert.equal(began.status, "ready");
  assert.deepEqual(requests, []);
  assert.deepEqual(opened, []);
});

test("an approval that lands after cancel never opens the Space", async () => {
  let finishPoll;
  const polled = new Promise((resolve) => {
    finishPoll = resolve;
  });
  const { remote, saved } = shell((url) => {
    if (signedIn(url)) {
      return answer({ initialized: true, account: null, address_mode: "single_origin" });
    }
    if (url.endsWith("/api/host/connect/start")) {
      return answer({ device: "device-5", code: "TVWX1234", expires_in: 60, interval: 0.001 });
    }
    if (url.endsWith("/api/host/connect/device-5/poll")) {
      return polled.then(() => answer({ status: "approved" }));
    }
    throw new Error(`unexpected request ${url}`);
  });
  await remote.beginRemoteConnect("https://space.example.com");
  const waiting = remote.waitRemoteLogin();
  assert.equal(remote.cancelRemoteLogin().status, "cancelled");
  finishPoll();
  await waiting;
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.deepEqual(saved, []);
});

test("a hung poll times out and the next poll still decides", async () => {
  let polls = 0;
  const { remote, saved } = shell(
    (url, init) => {
      if (signedIn(url)) {
        return answer({ initialized: true, account: null, address_mode: "single_origin" });
      }
      if (url.endsWith("/api/host/connect/start")) {
        return answer({ device: "device-6", code: "YZAB1234", expires_in: 60, interval: 0.001 });
      }
      if (url.endsWith("/api/host/connect/device-6/poll")) {
        polls += 1;
        if (polls === 1) {
          // A request that never answers on its own; the poll timeout aborts it.
          return new Promise((_, reject) => {
            init.signal.addEventListener("abort", () =>
              reject(new DOMException("aborted", "AbortError")),
            );
          });
        }
        return answer({ status: "approved" });
      }
      throw new Error(`unexpected request ${url}`);
    },
    null,
    { pollTimeoutMs: 5 },
  );
  await remote.beginRemoteConnect("https://space.example.com");
  assert.equal((await remote.waitRemoteLogin()).status, "approved");
  assert.ok(polls >= 2, `polled ${polls} times`);
  assert.deepEqual(saved, ["https://space.example.com"]);
});

test("a deployment that cannot start the ceremony keeps the in-app path", async () => {
  const { remote, opened } = shell((url) => {
    if (signedIn(url)) {
      return answer({ initialized: true, account: null, address_mode: "single_origin" });
    }
    return answer({ message: "unavailable" }, 400);
  });
  const began = await remote.beginRemoteConnect("https://space.example.com");
  assert.equal(began.status, "ready");
  assert.deepEqual(opened, []);
});

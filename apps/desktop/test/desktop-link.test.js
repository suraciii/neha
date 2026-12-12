const assert = require("node:assert/strict");
const { test } = require("node:test");
const createDesktopLink = require("../src/desktop-link");

const CODE = "a".repeat(43);

function shell(handler, { confirm = 1 } = {}) {
  const opened = [];
  const requests = [];
  const dialogs = [];
  const electron = {
    dialog: {
      showMessageBox: async (...args) => {
        dialogs.push(args.length);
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
  const ctx = {
    addRemoteSpace: async (url) => {
      opened.push(url);
    },
    showMainWindow: () => {},
    log: () => {},
  };
  const link = createDesktopLink({
    ctx,
    electron,
    lib: {
      URL,
      selection: {
        normalizeRemoteUrl: (value) => {
          const parsed = new URL(value);
          if (parsed.protocol === "http:" && parsed.hostname !== "127.0.0.1") {
            throw new Error("an insecure address");
          }
          return value;
        },
      },
    },
  });
  return { link, opened, requests, dialogs };
}

test("a join link redeems its code and opens the Space it names", async () => {
  const { link, opened, requests } = shell((url, init) => {
    assert.equal(
      url,
      "https://acme.example/api/host/space-invitations/desktop-redeem",
    );
    assert.deepEqual(JSON.parse(init.body), { code: CODE });
    return {
      ok: true,
      status: 200,
      json: async () => ({ url: "https://design.acme.example/" }),
    };
  });
  link.markDesktopLinkReady();
  await link.handleDesktopLink(
    `neha://join?code=${CODE}&origin=https%3A%2F%2Facme.example`,
  );
  await new Promise((resolve) => setTimeout(resolve, 10));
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
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(requests.length, 1);
  assert.deepEqual(opened, ["https://space.example/"]);
});

test("anything but a join link on a safe origin is ignored", async () => {
  const { link, opened, requests } = shell(() => {
    throw new Error("no request expected");
  });
  link.markDesktopLinkReady();
  for (const value of [
    "https://acme.example/join?code=handoff-code-1234",
    "neha://ui/desktop.html",
    "neha://open?url=https://acme.example",
    "neha://join?code=short&origin=https%3A%2F%2Facme.example",
    `neha://join?code=${CODE}`,
    `neha://join?code=${CODE}&origin=http%3A%2F%2Fremote.example`,
    `neha://join/path?code=${CODE}&origin=https%3A%2F%2Facme.example`,
  ]) {
    await link.handleDesktopLink(value);
  }
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(requests.length, 0);
  assert.deepEqual(opened, []);
});

test("a refused code opens nothing and says so", async () => {
  const { link, opened, dialogs } = shell(() => ({ ok: false, status: 404 }));
  link.markDesktopLinkReady();
  await link.handleDesktopLink(
    `neha://join?code=${"c".repeat(43)}&origin=https%3A%2F%2Facme.example`,
  );
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.deepEqual(opened, []);
  assert.equal(dialogs.length, 2, "one confirmation, one failure");
});

test("a person who declines the confirmation spends no code", async () => {
  const { link, opened, requests, dialogs } = shell(
    () => {
      throw new Error("no request expected");
    },
    { confirm: 0 },
  );
  link.markDesktopLinkReady();
  await link.handleDesktopLink(
    `neha://join?code=${"d".repeat(43)}&origin=https%3A%2F%2Facme.example`,
  );
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(dialogs.length, 1);
  assert.equal(requests.length, 0);
  assert.deepEqual(opened, []);
});

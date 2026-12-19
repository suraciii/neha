// The Remote Access `/healthz` probe and its four refusal classes.
const assert = require("node:assert/strict");
const { test } = require("node:test");

const {
  HEALTHZ_TIMEOUT_MS,
  MAX_HEALTH_BODY_BYTES,
  probeFailureReason,
  probeRemoteAccess,
  probeResponse,
} = require("../src/remote-access");

function failing(error) {
  return async () => {
    throw error;
  };
}

function coded(code, message = "fetch failed") {
  return Object.assign(new Error(message), { code });
}

test("a probe is bounded to five seconds and a tiny health body", () => {
  assert.equal(HEALTHZ_TIMEOUT_MS, 5_000);
  assert.equal(MAX_HEALTH_BODY_BYTES, 16);
});

test("a 2xx healthz answer succeeds with its latency", async () => {
  const seen = [];
  const result = await probeRemoteAccess("https://my-pc.tailnet.ts.net", {
    fetch: async (url, init) => {
      seen.push([url, init]);
      return new Response("ok", { status: 200 });
    },
  });
  assert.equal(result.ok, true);
  assert.ok(Number.isInteger(result.latencyMs));
  assert.ok(result.latencyMs >= 0);
  assert.equal(seen.length, 1);
  assert.equal(seen[0][0], "https://my-pc.tailnet.ts.net/healthz");
  assert.equal(seen[0][1].redirect, "manual");
  assert.ok(seen[0][1].signal);
});

test("an invalid origin fails without contacting anything", async () => {
  let called = 0;
  const fetch = async () => {
    called += 1;
    return new Response("ok", { status: 200 });
  };
  for (const origin of [
    undefined,
    "",
    "http://my-pc.tailnet.ts.net",
    "https://localhost",
    "https://my-pc.tailnet.ts.net/chat",
    "https://user:secret@my-pc.tailnet.ts.net",
  ]) {
    assert.deepEqual(await probeRemoteAccess(origin, { fetch }), {
      ok: false,
      reason: "invalid",
    });
  }
  assert.equal(called, 0);
});

test("a certificate the proxy does not serve reports TLS", async () => {
  const result = await probeRemoteAccess("https://my-pc.tailnet.ts.net", {
    fetch: failing(coded("DEPTH_ZERO_SELF_SIGNED_CERT", "self-signed certificate")),
  });
  assert.deepEqual(result, { ok: false, reason: "tls" });

  const wrapped = await probeRemoteAccess("https://my-pc.tailnet.ts.net", {
    fetch: failing(new TypeError("fetch failed", { cause: coded("CERT_HAS_EXPIRED") })),
  });
  assert.deepEqual(wrapped, { ok: false, reason: "tls" });
});

test("a probe without an answer reports a timeout", async () => {
  const timedOut = Object.assign(new Error("The operation was aborted due to timeout"), {
    name: "TimeoutError",
  });
  assert.deepEqual(
    await probeRemoteAccess("https://my-pc.tailnet.ts.net", { fetch: failing(timedOut) }),
    { ok: false, reason: "timeout" },
  );
  assert.equal(probeFailureReason(coded("UND_ERR_CONNECT_TIMEOUT")), "timeout");
});

test("403, 404, and a redirect report the proxy not passing the Space's Host", async () => {
  for (const status of [302, 307, 403, 404]) {
    const result = await probeRemoteAccess("https://my-pc.tailnet.ts.net", {
      fetch: async () =>
        new Response("not this Space", {
          status,
          ...(status >= 300 && status < 400
            ? { headers: { location: "https://elsewhere.example/" } }
            : {}),
        }),
    });
    assert.deepEqual(result, { ok: false, reason: "host" }, String(status));
  }
});

test("a large error answer is never read to the end", async () => {
  const chunk = new TextEncoder().encode("<html>a large proxy error page</html>");
  const chunks = 100;
  let pulled = 0;
  const body = new ReadableStream({
    pull(controller) {
      if (pulled === chunks) {
        controller.close();
        return;
      }
      pulled += 1;
      controller.enqueue(chunk);
    },
  });
  const result = await probeRemoteAccess("https://my-pc.tailnet.ts.net", {
    fetch: async () => new Response(body, { status: 500 }),
  });
  assert.deepEqual(result, { ok: false, reason: "unreachable" });
  assert.ok(pulled < chunks, `read ${pulled} of ${chunks} chunks; the status alone classifies it`);
});

test("a declared oversized healthy body is cancelled before it is read", async () => {
  let pulled = 0;
  let cancelled = false;
  const body = new ReadableStream({
    pull(controller) {
      pulled += 1;
      controller.enqueue(new TextEncoder().encode("ok"));
    },
    cancel() {
      cancelled = true;
    },
  });
  const result = await probeRemoteAccess("https://my-pc.tailnet.ts.net", {
    fetch: async () => new Response(body, { status: 200, headers: { "content-length": "100" } }),
  });
  assert.deepEqual(result, { ok: false, reason: "unreachable" });
  assert.equal(cancelled, true, "the stream is cancelled instead of drained");
  assert.ok(pulled < 2);
});

test("an oversized healthy body is cancelled and reported unreachable", async () => {
  let pulled = 0;
  let cancelled = false;
  const body = new ReadableStream({
    pull(controller) {
      pulled += 1;
      controller.enqueue(new TextEncoder().encode("x".repeat(8)));
    },
    cancel() {
      cancelled = true;
    },
  });
  const result = await probeRemoteAccess("https://my-pc.tailnet.ts.net", {
    fetch: async () => new Response(body, { status: 200 }),
  });
  assert.deepEqual(result, { ok: false, reason: "unreachable" });
  assert.equal(cancelled, true, "the rest of the body is cancelled");
  assert.ok(pulled < 10, "the probe stops reading once the limit is passed");
});

test("refused, unknown, and other answers report unreachable", async () => {
  for (const error of [
    coded("ECONNREFUSED"),
    coded("ENOTFOUND"),
    coded("EHOSTUNREACH"),
    new Error("something else"),
  ]) {
    assert.deepEqual(
      await probeRemoteAccess("https://my-pc.tailnet.ts.net", { fetch: failing(error) }),
      { ok: false, reason: "unreachable" },
      String(error.code ?? error.message),
    );
  }
  for (const [status, body] of [
    [500, "error"],
    [200, "<html>someone else</html>"],
    // The body must be exactly `ok`; a newline or a word is not the Space.
    [200, "ok\n"],
    [204, ""],
  ]) {
    assert.deepEqual(probeResponse(status, body, 1), { ok: false, reason: "unreachable" });
  }
  for (const status of [301, 302, 307, 308, 403, 404]) {
    assert.deepEqual(probeResponse(status, "whatever", 1), { ok: false, reason: "host" });
  }
  assert.deepEqual(probeResponse(200, "ok", 5), { ok: true, latencyMs: 5 });
});

test("the failure classifier names every code class without a request", () => {
  assert.equal(probeFailureReason({ name: "TimeoutError" }), "timeout");
  assert.equal(probeFailureReason({ name: "AbortError" }), "timeout");
  assert.equal(
    probeFailureReason(
      Object.assign(new Error("self-signed certificate in chain"), {
        code: "SELF_SIGNED_CERT_IN_CHAIN",
      }),
    ),
    "tls",
  );
  assert.equal(probeFailureReason(coded("ERR_TLS_CERT_ALTNAME_INVALID")), "tls");
  assert.equal(probeFailureReason(coded("ECONNREFUSED")), "unreachable");
});

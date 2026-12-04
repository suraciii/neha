// Reaching a Space before the window loads it.
//
// A `*.localhost` Space is on this machine, but Node's resolver cannot always
// resolve its browser name. The probe therefore connects to the loopback
// address while keeping the Space's own Host, which a hosting server uses to
// choose the Space. Node's fetch owns the Host header, so this uses the HTTP
// client directly.
const http = require("node:http");
const https = require("node:https");

function target(origin) {
  const url = new URL(origin);
  const loopback = url.hostname.endsWith(".localhost");
  const transport = url.protocol === "https:" ? https : http;
  return {
    url,
    loopback,
    transport,
    options: {
      protocol: url.protocol,
      hostname: loopback ? "127.0.0.1" : url.hostname.replace(/^\[|\]$/g, ""),
      port: url.port || (url.protocol === "https:" ? 443 : 80),
      path: `${url.pathname || "/"}${url.search}`,
      method: "GET",
      headers: { host: url.host },
      ...(url.protocol === "https:" && loopback ? { servername: url.hostname } : {}),
    },
  };
}

/** One request to a Space, without following its redirects. */
function send(origin, { method = "GET", path = "/", headers = {}, body = null, timeout = 8_000 } = {}) {
  return new Promise((resolve, reject) => {
    const { transport, options } = target(origin);
    const request = transport.request(
      {
        ...options,
        method,
        path,
        headers: {
          ...options.headers,
          ...headers,
          ...(body === null ? {} : { "content-length": Buffer.byteLength(body) }),
        },
      },
      (response) => {
        response.resume();
        resolve({ status: response.statusCode ?? 0 });
      },
    );
    request.setTimeout(timeout, () => request.destroy(new Error("the Space did not answer")));
    request.on("error", reject);
    request.end(body ?? undefined);
  });
}

/** The status one Space answers with, without following its redirects. */
function probe(origin, timeout = 8_000) {
  return send(origin, { timeout });
}

module.exports = { probe, send, target };

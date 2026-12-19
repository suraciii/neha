// Reaching a Space before the window loads it.
//
// A `*.localhost` Space is on this machine, but Node's resolver cannot always
// resolve its browser name. The probe therefore connects to the loopback
// address while keeping the Space's own Host, which a hosting server uses to
// choose the Space. Node's fetch owns the Host header, so this uses the HTTP
// client directly.
const http = require("node:http");
const https = require("node:https");

/** @typedef {{ method?: string, path?: string, headers?: Record<string, string>, body?: string | null, timeout?: number, signal?: AbortSignal | null, collect?: boolean }} RequestOptions */

/** @param {string} origin */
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

/**
 * One request to a Space, without following its redirects.
 * @param {string} origin
 * @param {RequestOptions} [options]
 */
function sendWithBody(origin, options = {}) {
  const {
    method = "GET",
    path = "/",
    headers = {},
    body = null,
    timeout = 8_000,
    signal = null,
    collect = true,
  } = options;
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      reject(new Error("aborted"));
      return;
    }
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
        if (!collect) {
          response.resume();
          response.on("end", () => {
            signal?.removeEventListener("abort", onAbort);
            resolve({ status: response.statusCode ?? 0, body: "", headers: response.headers });
          });
          response.on("error", (error) => {
            signal?.removeEventListener("abort", onAbort);
            reject(error);
          });
          return;
        }
        let responseBody = "";
        response.setEncoding("utf8");
        response.on("data", (chunk) => {
          responseBody += chunk;
          if (responseBody.length > 64 * 1024) {
            request.destroy(new Error("the Space answer is too large"));
          }
        });
        response.on("error", (error) => {
          signal?.removeEventListener("abort", onAbort);
          reject(error);
        });
        response.on("end", () => {
          signal?.removeEventListener("abort", onAbort);
          resolve({
            status: response.statusCode ?? 0,
            body: responseBody,
            headers: response.headers,
          });
        });
      },
    );
    const onAbort = () => request.destroy(new Error("aborted"));
    signal?.addEventListener("abort", onAbort, { once: true });
    request.setTimeout(timeout, () => request.destroy(new Error("the Space did not answer")));
    request.on("error", (error) => {
      signal?.removeEventListener("abort", onAbort);
      reject(error);
    });
    request.end(body ?? undefined);
  });
}

/** One request to a Space, including its bounded text answer and headers. */
/**
 * @param {string} origin
 * @param {RequestOptions} [options]
 */
function request(origin, options) {
  return sendWithBody(origin, options);
}

/** The status one Space answers with, without following its redirects. */
/**
 * @param {string} origin
 * @param {RequestOptions} [options]
 */
function send(origin, options) {
  return sendWithBody(origin, { ...options, collect: false }).then(({ status }) => ({ status }));
}

/** The status one Space answers with, without following its redirects. */
/**
 * @param {string} origin
 * @param {number} [timeout]
 */
function probe(origin, timeout = 8_000) {
  return send(origin, { timeout });
}

module.exports = { probe, request, send, target };

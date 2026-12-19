// HTTP answers the fake Space serves to the client: the File download path,
// the Page content route, and the sign-out route.
import { vi } from "vitest";
import { space } from "./state";

// Answers the client's HTTP calls from the fake Space: the File download path,
// which is how an app Card's HTML arrives, and the sign-out route, whose body
// says which sessions it ends.
export function serveFiles() {
  return vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const path = new URL(url, "http://space.test").pathname;
    if (path === "/api/logout") {
      const body = JSON.parse(String(init?.body ?? "{}")) as { all?: boolean };
      if (space.logoutFails) {
        return new Response(JSON.stringify({ code: "internal", message: "the Space failed" }), {
          status: 500,
          headers: { "content-type": "application/json" },
        });
      }
      space.loggedOut = body.all === true ? "all" : "current";
      return new Response(JSON.stringify({ signed_out: true }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }
    // The Page viewer's frame reads the current HTML from this same-origin
    // route, which checks the reader's access on every request.
    if (path.startsWith("/api/pages/") && path.endsWith("/content")) {
      const page = decodeURIComponent(
        path.slice("/api/pages/".length, path.length - "/content".length),
      );
      if (space.pagePrivate[page] === true) return new Response("not found", { status: 404 });
      const html = space.pageContents[page];
      if (html === undefined) return new Response("not found", { status: 404 });
      return new Response(html, {
        status: 200,
        headers: {
          "content-type": "text/html",
          "content-security-policy": "default-src 'none'; script-src 'unsafe-inline'",
        },
      });
    }
    if (!path.startsWith("/api/files/")) return new Response("not found", { status: 404 });
    const id = decodeURIComponent(path.slice("/api/files/".length));
    const html = space.fileContents[id];
    if (html === undefined) return new Response("not found", { status: 404 });
    return new Response(html, { status: 200, headers: { "content-type": "text/html" } });
  });
}

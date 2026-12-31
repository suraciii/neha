// HTTP answers the fake Space serves to the client: the File download path,
// the Page content route, and the sign-out route.
import { vi } from "vitest";
import { spaceEndpoints } from "@/generated/endpoints";
import { space as defaultSpace, type FakeSpace } from "./state";

// A Page content path is the route template with the page segment left open.
const pageContentSuffix = "/content";
const pageContentPrefix = spaceEndpoints.pagesByPageContent("").slice(0, -pageContentSuffix.length);
const filesPrefix = spaceEndpoints.filesById("");

// Answers the client's HTTP calls from the given fake Space (defaulting to the
// singleton `space`): the File download path, which is how an app Card's HTML
// arrives, the Page content route, and the sign-out route.
export function serveFiles(targetSpace: FakeSpace = defaultSpace) {
  return vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const path = new URL(url, "http://space.test").pathname;
    if (path === spaceEndpoints.logout) {
      const body = JSON.parse(String(init?.body ?? "{}")) as { all?: boolean };
      if (targetSpace.logoutFails) {
        return new Response(JSON.stringify({ code: "internal", message: "the Space failed" }), {
          status: 500,
          headers: { "content-type": "application/json" },
        });
      }
      targetSpace.loggedOut = body.all === true ? "all" : "current";
      return new Response(JSON.stringify({ signed_out: true }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }
    // The Page viewer's frame reads the current HTML from this same-origin
    // route, which checks the reader's access on every request.
    if (path.startsWith(pageContentPrefix) && path.endsWith(pageContentSuffix)) {
      const page = decodeURIComponent(
        path.slice(pageContentPrefix.length, path.length - pageContentSuffix.length),
      );
      if (targetSpace.pagePrivate[page] === true) return new Response("not found", { status: 404 });
      const html = targetSpace.pageContents[page];
      if (html === undefined) return new Response("not found", { status: 404 });
      return new Response(html, {
        status: 200,
        headers: {
          "content-type": "text/html",
          "content-security-policy": "default-src 'none'; script-src 'unsafe-inline'",
        },
      });
    }
    if (!path.startsWith(filesPrefix)) return new Response("not found", { status: 404 });
    const id = decodeURIComponent(path.slice(filesPrefix.length));
    const html = targetSpace.fileContents[id];
    if (html === undefined) return new Response("not found", { status: 404 });
    return new Response(html, { status: 200, headers: { "content-type": "text/html" } });
  });
}

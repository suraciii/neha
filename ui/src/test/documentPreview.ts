// What an Office document's in-app preview needs from its surroundings: the
// Space's answer to the preview request, the Blob URLs a browser mints for
// it, and the Space capability that decides whether a preview is offered at
// all.
import { ReadableStream } from "node:stream/web";
import { vi } from "vitest";
import { applySpaceBootstrap, type SpaceBootstrap } from "@/shared/api";

// The PDF the Space converts an Office document into, answered the way the
// preview route answers: the document as the body, and the fonts it
// substituted (if any) in the percent-encoded JSON header.
export function convertedPdf(fonts?: string[], type = "application/pdf"): Response {
  const headers = new Headers({ "content-type": type });
  if (fonts !== undefined) {
    headers.set("X-Neha-Missing-Fonts", encodeURIComponent(JSON.stringify(fonts)));
  }
  return new Response("%PDF-1.7", { status: 200, headers });
}

// A conversion whose body breaks off while it is read.
export function unreadablePdf(): Response {
  const body = new ReadableStream<Uint8Array>({
    pull(controller) {
      controller.error(new Error("the connection was reset"));
    },
  });
  // jsdom exposes no ReadableStream, so the body is Node's, which the DOM
  // types do not name as a BodyInit.
  return new Response(body as unknown as BodyInit, {
    status: 200,
    headers: { "content-type": "application/pdf" },
  });
}

// Blob URLs the frame mounts. jsdom mints none, so the case hands out one
// numbered name per Blob and records the revocations; `forgetBlobUrls`
// restores whatever the environment had before.
const nativeBlobUrls = {
  create: Object.getOwnPropertyDescriptor(URL, "createObjectURL"),
  revoke: Object.getOwnPropertyDescriptor(URL, "revokeObjectURL"),
};

export function blobUrls() {
  let next = 0;
  const create = vi.fn((_blob: Blob) => `blob:${++next}`);
  const revoke = vi.fn();
  Object.defineProperty(URL, "createObjectURL", {
    configurable: true,
    writable: true,
    value: create,
  });
  Object.defineProperty(URL, "revokeObjectURL", {
    configurable: true,
    writable: true,
    value: revoke,
  });
  return { create, revoke };
}

export function forgetBlobUrls(): void {
  for (const [name, descriptor] of [
    ["createObjectURL", nativeBlobUrls.create],
    ["revokeObjectURL", nativeBlobUrls.revoke],
  ] as const) {
    if (descriptor === undefined) Reflect.deleteProperty(URL, name);
    else Object.defineProperty(URL, name, descriptor);
  }
}

// Makes this client's Space one whose bootstrap says whether it converts
// Office documents. A missing value stands for a Space built before the
// field existed.
export function spaceConvertsDocuments(documentPreview: boolean | undefined): void {
  applySpaceBootstrap({
    ux_mode: "single",
    address_mode: "single_origin",
    deployment_mode: "standalone",
    root_origin: "https://neha.test",
    document_preview: documentPreview,
  } as SpaceBootstrap);
}

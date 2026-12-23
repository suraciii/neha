import { flush } from "solid-js";
import { describe, expect, it } from "vitest";
import type { SpaceBootstrap } from "@/shared/api";
import {
  applySpaceBootstrap,
  documentPreviewEnabled,
  spaceAllowsDocumentPreview,
} from "./capabilities";

// The Space's bootstrap, naming only whether it converts Office documents; the
// other fields are the ones every bootstrap carries.
const bootstrap = (documentPreview?: boolean) =>
  ({
    ux_mode: "single",
    address_mode: "single_origin",
    deployment_mode: "standalone",
    root_origin: "https://neha.test",
    document_preview: documentPreview,
  }) as SpaceBootstrap;

// A write lands at the next flush, as it would before the page renders.
const bootWith = (answer: SpaceBootstrap | null) => flush(() => applySpaceBootstrap(answer));

describe("spaceAllowsDocumentPreview", () => {
  it.each([
    ["no bootstrap", null],
    ["a Space that predates the field", bootstrap(undefined)],
    ["a Space with an engine", bootstrap(true)],
  ])("allows the preview on %s", (_case, answer) => {
    expect(spaceAllowsDocumentPreview(answer)).toBe(true);
  });

  it("refuses the preview only where the Space says it has no engine", () => {
    expect(spaceAllowsDocumentPreview(bootstrap(false))).toBe(false);
  });
});

describe("documentPreviewEnabled", () => {
  it("starts allowed, follows the bootstrap, and returns to the default without one", () => {
    expect(documentPreviewEnabled()).toBe(true);
    bootWith(bootstrap(false));
    expect(documentPreviewEnabled()).toBe(false);
    bootWith(bootstrap(true));
    expect(documentPreviewEnabled()).toBe(true);
    bootWith(bootstrap(false));
    bootWith(null);
    expect(documentPreviewEnabled()).toBe(true);
  });
});

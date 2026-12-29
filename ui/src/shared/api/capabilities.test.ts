import { flush } from "solid-js";
import { describe, expect, it } from "vitest";
import type { SpaceBootstrap } from "@/shared/api";
import {
  applySpaceBootstrap,
  documentPreviewEnabled,
  spaceAllowsDocumentPreview,
  spaceWebhookCapability,
  webhookBaseOrigin,
  webhookCapability,
  webhookReachability,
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

describe("spaceWebhookCapability", () => {
  const withWebhook = (reachability?: string, baseOrigin?: string) =>
    ({
      ...bootstrap(true),
      ...(reachability === undefined ? {} : { webhook_reachability: reachability }),
      ...(baseOrigin === undefined ? {} : { webhook_base_origin: baseOrigin }),
    }) as SpaceBootstrap;

  it.each([
    ["no bootstrap", null],
    ["a Space that predates the field", bootstrap(true)],
    ["a Space with no external address", withWebhook("local_only")],
    ["a public Space without an origin", withWebhook("public")],
    ["a relay Space without an origin", withWebhook("relay", "  ")],
  ])("stays local only on %s", (_case, answer) => {
    expect(spaceWebhookCapability(answer)).toEqual({
      reachability: "local_only",
      baseOrigin: null,
    });
  });

  it("keeps a reachable mode and strips a trailing slash from its origin", () => {
    expect(spaceWebhookCapability(withWebhook("public", "https://space.example.com/"))).toEqual({
      reachability: "public",
      baseOrigin: "https://space.example.com",
    });
    expect(spaceWebhookCapability(withWebhook("relay", "https://relay.example.com"))).toEqual({
      reachability: "relay",
      baseOrigin: "https://relay.example.com",
    });
    // A local-only Space never shows an origin even if one is present.
    expect(spaceWebhookCapability(withWebhook("local_only", "https://space.example.com"))).toEqual({
      reachability: "local_only",
      baseOrigin: null,
    });
  });
});

describe("webhookCapability", () => {
  it("fails closed, follows the bootstrap, and returns to the default without one", () => {
    expect(webhookReachability()).toBe("local_only");
    expect(webhookBaseOrigin()).toBeNull();
    expect(webhookCapability()).toEqual({ reachability: "local_only", baseOrigin: null });

    bootWith({
      ...bootstrap(true),
      webhook_reachability: "public",
      webhook_base_origin: "https://space.example.com/",
    } as SpaceBootstrap);
    expect(webhookReachability()).toBe("public");
    expect(webhookBaseOrigin()).toBe("https://space.example.com");
    expect(webhookCapability()).toEqual({
      reachability: "public",
      baseOrigin: "https://space.example.com",
    });

    bootWith({
      ...bootstrap(true),
      webhook_reachability: "relay",
      webhook_base_origin: "https://relay.example.com",
    } as SpaceBootstrap);
    expect(webhookCapability()).toEqual({
      reachability: "relay",
      baseOrigin: "https://relay.example.com",
    });

    bootWith(bootstrap(true));
    expect(webhookCapability()).toEqual({ reachability: "local_only", baseOrigin: null });

    bootWith({
      ...bootstrap(true),
      webhook_reachability: "public",
      webhook_base_origin: "https://space.example.com",
    } as SpaceBootstrap);
    bootWith(null);
    expect(webhookCapability()).toEqual({ reachability: "local_only", baseOrigin: null });
  });
});

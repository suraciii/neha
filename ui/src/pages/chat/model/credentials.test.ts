import { describe, expect, it } from "vitest";
import type { RecordEvent, VaultRequest, VaultSchema } from "@/shared/api";
import { vaultTemplateSchema } from "@/shared/lib/vault";
import { mergeCredentials, vaultRequested } from "./credentials";

const CUSTOM_SCHEMA: VaultSchema = {
  type: "object",
  fields: [{ key: "api_key", title: "API key", type: "string", format: null, "x-secret": true }],
  required: ["api_key"],
};

type VaultRequestedData = Extract<RecordEvent, { kind: "neha.vault.requested" }>["data"];

function vaultRequestedEvent(overrides: Partial<VaultRequestedData> = {}): RecordEvent {
  return {
    seq: "10",
    kind: "neha.vault.requested",
    version: 1,
    at: "2026-01-02T15:00:00.000Z",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    data: {
      request: "vr1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      acting: "u1",
      step: 0,
      index: 0,
      call: "c1",
      kind: "secret",
      name: "prod-bastion",
      label: "Bastion SSH key",
      purpose: "Connect to the bastion host.",
      ...overrides,
    },
  };
}

function vaultRequest(overrides: Partial<VaultRequest> = {}): VaultRequest {
  return {
    request: "vr1",
    run: "r1",
    chat: "h1",
    bot: "b1",
    kind: "secret",
    name: "prod-bastion",
    label: "Bastion SSH key",
    purpose: "Connect to the bastion host.",
    saved: false,
    declined: false,
    ...overrides,
  };
}

describe("chat credential request helpers", () => {
  it("resolves built-in, custom, and legacy schemas on live neha.vault.requested events", () => {
    const builtIn = vaultRequested(
      vaultRequestedEvent({ template: "ssh", schema: null, defaults: { host: "10.0.1.5" } }),
    );
    expect(builtIn?.template).toBe("ssh");
    expect(builtIn?.schema).toEqual(vaultTemplateSchema("ssh"));
    expect(builtIn?.defaults).toEqual({ host: "10.0.1.5" });

    const custom = vaultRequested(
      vaultRequestedEvent({ request: "vr2", template: "custom", schema: CUSTOM_SCHEMA }),
    );
    expect(custom?.template).toBe("custom");
    expect(custom?.schema).toBe(CUSTOM_SCHEMA);

    const legacy = vaultRequested(vaultRequestedEvent({ request: "vr3" }));
    expect(legacy?.template).toBeUndefined();
    expect(legacy?.schema).toBeUndefined();
  });

  it("upgrades a schema-less shown card when listed supplies a schema while preserving identity on normal re-reads", () => {
    const schema = vaultTemplateSchema("ssh");
    const shownWithoutSchema = vaultRequest({ template: "ssh" });
    const listedWithSchema = vaultRequest({ template: "ssh", schema });

    const upgraded = mergeCredentials([listedWithSchema], [shownWithoutSchema]);
    expect(upgraded).toHaveLength(1);
    expect(upgraded[0]).toBe(listedWithSchema);
    expect(upgraded[0]?.schema).toBe(schema);

    // Once shown already holds a schema, a normal re-read with the same verdict
    // keeps the existing object reference so the view does not refocus.
    const listedAgain = vaultRequest({ template: "ssh", schema });
    const preserved = mergeCredentials([listedAgain], [listedWithSchema]);
    expect(preserved[0]).toBe(listedWithSchema);

    // Legacy requests with no schema on either side also preserve object identity.
    const legacyShown = vaultRequest({ request: "vr-legacy" });
    const legacyListed = vaultRequest({ request: "vr-legacy" });
    const preservedLegacy = mergeCredentials([legacyListed], [legacyShown]);
    expect(preservedLegacy[0]).toBe(legacyShown);
  });
});

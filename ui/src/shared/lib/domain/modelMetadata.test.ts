import { describe, expect, it } from "vitest";
import type { Model, ModelOverrides } from "@/shared/api";
import {
  badgeSource,
  deprecated,
  fieldSource,
  metadataUnavailable,
  modelFieldSource,
} from "./modelMetadata";

const base: Model = {
  id: "m1",
  provider: "p1",
  name: "atlas",
  context_limit: 128_000,
  max_output: 8_192,
  reads_images: false,
  thinks: false,
  tools: true,
  thinking: null,
  thinking_levels: [],
  is_default: true,
};

describe("Model metadata sources", () => {
  it("marks only the overridden field custom and restores its inherited source", () => {
    const overrides: ModelOverrides = { context_limit: 256_000 };
    const source = { kind: "catalog", vendor: "openai", model: "atlas" } as const;
    expect(fieldSource(source, overrides, "context_limit")).toBe("custom");
    expect(fieldSource(source, overrides, "max_output")).toBe("catalog");
    expect(fieldSource(source, null, "context_limit")).toBe("catalog");
  });

  it("keeps undisclosed discovered capabilities at their fallback source", () => {
    expect(fieldSource({ kind: "discovered" }, null, "context_limit")).toBe("discovered");
    expect(fieldSource({ kind: "discovered" }, null, "max_output")).toBe("discovered");
    expect(fieldSource({ kind: "discovered" }, null, "reads_images")).toBe("fallback");
    expect(fieldSource({ kind: "discovered" }, null, "thinking")).toBe("fallback");
  });

  it("shows a custom Model badge until its last override is reset", () => {
    const model = {
      ...base,
      source: { kind: "catalog", vendor: "openai", model: "atlas" } as const,
    };
    expect(badgeSource(model)).toBe("catalog");
    expect(badgeSource({ ...model, overrides: { tools: true } })).toBe("custom");
    expect(badgeSource({ ...model, overrides: { tools: null } })).toBe("catalog");
    // Pausing a Model is the row's switch, not a metadata customization: it
    // must not leave the "reset to defaults" action armed forever.
    expect(badgeSource({ ...model, overrides: { enabled: false } })).toBe("catalog");
    expect(badgeSource({ ...model, overrides: { enabled: true } })).toBe("catalog");
    expect(badgeSource({ ...model, source: { kind: "legacy" } })).toBe("custom");
  });

  it("uses the recorded source of each field", () => {
    const model = {
      ...base,
      source: { kind: "catalog", vendor: "fake", model: "hybrid" } as const,
      field_sources: {
        context_limit: "discovered",
        max_output: "catalog",
        reads_images: "fallback",
        tools: "catalog",
        thinking: "catalog",
      },
    };
    expect(modelFieldSource(model, "fake", "context_limit")).toBe("discovered");
    expect(modelFieldSource(model, "fake", "max_output")).toBe("catalog");
    expect(modelFieldSource(model, "fake", "reads_images")).toBe("fallback");
  });

  it("infers an old catalog Model and marks only fallback metadata unavailable", () => {
    expect(modelFieldSource(base, "openai", "tools")).toBe("catalog");
    expect(metadataUnavailable(base, "openai")).toBe(false);
    expect(metadataUnavailable(base)).toBe(true);
    expect(deprecated({ status: "deprecated" })).toBe(true);
    expect(deprecated({ status: null })).toBe(false);
  });
});

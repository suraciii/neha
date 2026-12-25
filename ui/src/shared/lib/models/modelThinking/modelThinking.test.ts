import { describe, expect, it } from "vitest";
import type { Model } from "@/shared/api";
import {
  adaptThinkingToProtocol,
  defaultThinkingApi,
  modelsWithIncompatibleCustomThinking,
  thinkingValueCompatible,
} from "./modelThinking";

function model(overrides: Partial<Model> & { id: string; provider: string }): Model {
  return {
    name: overrides.id,
    context_limit: 128_000,
    max_output: 16_000,
    reads_images: true,
    thinks: true,
    tools: true,
    thinking: null,
    thinking_levels: [],
    is_default: false,
    ...overrides,
  };
}

describe("modelThinking protocol compatibility and adaptation", () => {
  it("supplies built-in protocol defaults for each thinking level", () => {
    expect(defaultThinkingApi("off", "openai_responses")).toBe("");
    expect(defaultThinkingApi("high", "openai_responses")).toBe("high");
    expect(defaultThinkingApi("high", "chat_completions")).toBe("high");
    expect(defaultThinkingApi("minimal", "anthropic_messages")).toBe("1024");
    expect(defaultThinkingApi("high", "anthropic_messages")).toBe("8192");
    expect(defaultThinkingApi("max", "anthropic_messages")).toBe("16384");
  });

  it("checks wire compatibility per protocol while always accepting null and blank text", () => {
    expect(thinkingValueCompatible(null, "openai_responses")).toBe(true);
    expect(thinkingValueCompatible(null, "anthropic_messages")).toBe(true);
    expect(thinkingValueCompatible("", "openai_responses")).toBe(true);
    expect(thinkingValueCompatible("   ", "anthropic_messages")).toBe(true);
    expect(thinkingValueCompatible("xhigh", "openai_responses")).toBe(true);
    expect(thinkingValueCompatible("xhigh", "anthropic_messages")).toBe(false);
    expect(thinkingValueCompatible(8192, "anthropic_messages")).toBe(true);
    expect(thinkingValueCompatible(512, "anthropic_messages")).toBe(false);
    expect(thinkingValueCompatible(8192, "openai_responses")).toBe(false);
  });

  it("adapts incompatible entries while preserving levels, nulls, blank text, and compatible values in canonical order", () => {
    const customOpenAi = {
      levels: [
        { level: "high" as const, api: " xhigh " },
        { level: "low" as const, api: "   " },
        { level: "off" as const, api: "" },
      ],
    };
    expect(adaptThinkingToProtocol(customOpenAi, "openai_responses")).toEqual({
      levels: [
        { level: "off", api: null },
        { level: "low", api: null },
        { level: "high", api: "xhigh" },
      ],
    });
    expect(adaptThinkingToProtocol(customOpenAi, "anthropic_messages")).toEqual({
      levels: [
        { level: "off", api: null },
        { level: "low", api: null },
        { level: "high", api: 8192 },
      ],
    });
  });

  it("flags only Models with user-customized incompatible thinking overrides", () => {
    const legacy = model({
      id: "m1",
      provider: "p1",
      name: "deepseek-v4.1-flash",
      thinking: {
        levels: [
          { level: "off", api: null },
          { level: "high", api: 8192 },
        ],
      },
      overrides: { context_limit: 800_000 },
    });
    const customBlank = model({
      id: "m2",
      provider: "p1",
      name: "blank-custom",
      overrides: {
        thinking: {
          mode: "mapping",
          levels: [
            { level: "off", api: "" },
            { level: "low", api: "   " },
            { level: "high", api: null },
          ],
        },
      },
    });
    const customBudget = model({
      id: "m3",
      provider: "p1",
      name: "custom-budget",
      overrides: {
        thinking: {
          mode: "mapping",
          levels: [
            { level: "off", api: null },
            { level: "high", api: 12_000 },
          ],
        },
      },
    });

    expect(
      modelsWithIncompatibleCustomThinking([legacy, customBlank, customBudget], "openai_responses"),
    ).toEqual([customBudget]);
    expect(
      modelsWithIncompatibleCustomThinking(
        [legacy, customBlank, customBudget],
        "anthropic_messages",
      ),
    ).toEqual([]);
  });
});

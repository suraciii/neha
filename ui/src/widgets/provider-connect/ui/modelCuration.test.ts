import { describe, expect, it } from "vitest";

import type { PreviewModel } from "@/shared/api";
import {
  CURATED_MODEL_COUNT,
  CURATED_MODEL_THRESHOLD,
  curatePreviewModels,
  isPreferredDefault,
  rankPreviewModels,
} from "./modelCuration";

function model(name: string, overrides: Partial<PreviewModel> = {}): PreviewModel {
  return {
    name,
    context_limit: 128_000,
    max_output: 8_192,
    reads_images: false,
    thinks: false,
    tools: true,
    thinking: null,
    thinking_levels: [],
    speech: null,
    ...overrides,
  };
}

const VOLCENGINE_MODELS = [
  model("kimi-k3-1-pro", { release_date: "2026-10-23", reads_images: true }),
  model("kimi-k3-1-pro-261024", { release_date: "2026-10-23", reads_images: true }),
  model("deepseek-v4-1-flash-261017", { release_date: "2026-10-17", reads_images: true }),
  model("deepseek-v4-pro-ga-260813", { release_date: "2026-08-13" }),
  model("doubao-seed-2-1-lite-260915", { release_date: "2026-09-15", reads_images: true }),
  model("doubao-seed-2-1-pro-260915", { release_date: "2026-06-23", reads_images: true }),
  model("doubao-seed-2-1-pro-260628", { release_date: "2026-06-23", reads_images: true }),
  model("glm-5-3-flash-260828", { release_date: "2026-08-26", reads_images: true }),
];

const ZHIPUAI_MODELS = [
  model("glm-4.5-flash", { release_date: "2025-07-28" }),
  model("glm-4.6v", { release_date: "2025-12-08", reads_images: true }),
  model("glm-4.7", { release_date: "2025-12-22" }),
  model("glm-5", { release_date: "2026-02-12" }),
  model("glm-5.1", { release_date: "2026-04-07" }),
  model("glm-5.2", { release_date: "2026-06-13" }),
  model("glm-5.3", { release_date: "2026-08-14" }),
  model("glm-5.3-flash", { release_date: "2026-08-26", reads_images: true }),
  model("glm-5.3-flashx", { release_date: "2026-09-18", reads_images: true }),
  model("glm-5.3-flashx-legal", { release_date: "2026-11-02", reads_images: true }),
];

describe("modelCuration", () => {
  it("keeps a short directory fully selected and leaves its default logic unchanged", () => {
    const models = Array.from({ length: CURATED_MODEL_THRESHOLD }, (_, index) =>
      model(`acme-${index}`),
    );
    expect(curatePreviewModels(models, "acme-0", "acme")).toEqual({
      curated: false,
      selected: models.map((entry) => entry.name),
      defaultModel: null,
    });
  });

  it("curates a large unknown directory to 2-4 Models while keeping the valid suggested default", () => {
    const models = [
      model("acme-pro"),
      model("acme-chat", { reads_images: true }),
      model("acme-deprecated", { status: "deprecated", release_date: "2026-11-20" }),
      model("acme-text-only", { tools: false, release_date: "2026-11-19" }),
      ...Array.from({ length: 8 }, (_, index) => model(`acme-m${index + 1}`)),
    ];
    const result = curatePreviewModels(models, "acme-pro", "acme");
    expect(result.curated).toBe(true);
    expect(result.defaultModel).toBe("acme-pro");
    expect(result.selected).toContain("acme-pro");
    expect(result.selected.length).toBeGreaterThanOrEqual(2);
    expect(result.selected.length).toBeLessThanOrEqual(4);
    expect(result.selected).not.toContain("acme-deprecated");
    expect(result.selected).not.toContain("acme-text-only");
  });

  it("drops a suggested default that is deprecated, non-tool, or specialized", () => {
    const models = [
      model("acme-old", { status: "deprecated", release_date: "2026-11-20" }),
      model("acme-text", { tools: false }),
      model("acme-legal", { release_date: "2026-11-01" }),
      model("acme-fast", { release_date: "2026-10-01" }),
      ...Array.from({ length: 5 }, (_, index) => model(`acme-${index}`)),
    ];
    expect(curatePreviewModels(models, "acme-old", "acme").defaultModel).toBe("acme-fast");
    expect(curatePreviewModels(models, "acme-text", "acme").defaultModel).toBe("acme-fast");
    expect(curatePreviewModels(models, "acme-legal", "acme").defaultModel).toBe("acme-fast");
  });

  it("keeps Volcengine off the newest Kimi model and on a Seed or DeepSeek main line", () => {
    for (const hint of ["kimi-k3-1-pro", "kimi-k3-1-pro-261024", null]) {
      const result = curatePreviewModels(VOLCENGINE_MODELS, hint, "volcengine");
      expect(result.defaultModel, String(hint)).toBe("doubao-seed-2-1-pro-260915");
      expect(result.selected.some((name) => name.includes("kimi"))).toBe(false);
      expect(result.selected.length).toBeGreaterThanOrEqual(2);
      expect(result.selected.length).toBeLessThanOrEqual(CURATED_MODEL_COUNT);
    }
    // A DeepSeek primary hint is already inside the allowed main line.
    expect(
      curatePreviewModels(VOLCENGINE_MODELS, "deepseek-v4-pro-ga-260813", "volcengine")
        .defaultModel,
    ).toBe("deepseek-v4-pro-ga-260813");
    expect(isPreferredDefault(model("kimi-k3-1-pro"), "volcengine")).toBe(false);
    expect(isPreferredDefault(model("doubao-seed-2-1-pro-260915"), "volcengine")).toBe(true);
    expect(isPreferredDefault(model("deepseek-v4-pro-ga-260813"), "volcengine")).toBe(true);
  });

  it("keeps Zhipu AI off the legal model and on the GLM main line", () => {
    const result = curatePreviewModels(ZHIPUAI_MODELS, "glm-5.3-flashx-legal", "zhipuai");
    expect(result.defaultModel).toBe("glm-5.3");
    expect(result.selected).toEqual(["glm-5.3", "glm-5.2", "glm-5.1"]);
    expect(result.selected).not.toContain("glm-5.3-flashx-legal");
    expect(isPreferredDefault(model("glm-5.3-flashx-legal"), "zhipuai")).toBe(false);
    expect(isPreferredDefault(model("glm-5.3"), "zhipuai")).toBe(true);
  });

  it("curates a large international directory without choosing a specialized model", () => {
    const openai = [
      model("gpt-6.2-sol-healthcare", { release_date: "2026-11-24", reads_images: true }),
      model("gpt-6.2-astra-healthcare", { release_date: "2026-11-24", reads_images: true }),
      model("gpt-6.2-sol", { release_date: "2026-11-17", reads_images: true }),
      model("gpt-6.2-astra", { release_date: "2026-11-17", reads_images: true }),
      model("gpt-6.1-terra", { release_date: "2026-10-26", reads_images: true }),
      model("gpt-5.4-mini", { release_date: "2026-03-17", reads_images: true }),
      ...Array.from({ length: 4 }, (_, index) =>
        model(`gpt-5.${index}`, { release_date: "2025-01-01", reads_images: true }),
      ),
    ];
    const result = curatePreviewModels(openai, "gpt-6.2-sol-healthcare", "openai");
    expect(result.defaultModel).toBe("gpt-6.2-sol");
    expect(result.selected).toEqual(["gpt-6.2-sol", "gpt-6.2-astra", "gpt-6.1-terra"]);
    expect(result.selected.some((name) => name.includes("healthcare"))).toBe(false);
    expect(isPreferredDefault(model("gpt-6.2-sol-healthcare"), "openai")).toBe(false);
  });

  it("does not steer an unknown international vendor to the Chinese family order", () => {
    const openrouter = [
      model("openai/gpt-6.2-sol-healthcare", { release_date: "2026-11-24", reads_images: true }),
      model("google/gemini-4-neon", { release_date: "2026-11-18", reads_images: true }),
      model("openai/gpt-6.2-sol-pro", { release_date: "2026-11-17", reads_images: true }),
      model("qwen/qwen4-max", { release_date: "2026-11-16", reads_images: true }),
      model("qwen/qwen3.8-max", { release_date: "2026-10-01", reads_images: true }),
      model("anthropic/claude-opus-5.5", { release_date: "2026-09-22", reads_images: true }),
      model("deepseek/deepseek-v4.1-flash", {
        release_date: "2026-10-17",
        reads_images: true,
      }),
    ];
    const result = curatePreviewModels(openrouter, "openai/gpt-6.2-sol-healthcare", "openrouter");
    expect(result.defaultModel).toBe("google/gemini-4-neon");
    expect(result.selected).toHaveLength(CURATED_MODEL_COUNT);
    expect(result.selected.filter((name) => name.startsWith("qwen/")).length).toBeLessThan(3);
    expect(result.selected.some((name) => name.includes("healthcare"))).toBe(false);
  });

  it("prefers the vendor's main series, current Models, tools, images, and newer dates", () => {
    const ranked = rankPreviewModels(
      [
        model("kimi-k3.1-pro", { release_date: "2026-10-23", reads_images: true }),
        model("deepseek-v4.1-flash", { release_date: "2026-10-17", reads_images: true }),
        model("qwen3.8-flash", { release_date: "2026-10-01", reads_images: true }),
        model("qwen4-max", { release_date: "2026-09-01", reads_images: true }),
        model("qwen3.7-max", { release_date: "2026-09-01", reads_images: false }),
        model("qwen3.6-max", {
          release_date: "2026-08-01",
          reads_images: true,
          status: "deprecated",
        }),
        model("qwen3.5-max", { release_date: "2026-07-01", reads_images: true, tools: false }),
      ],
      "alibaba-cn",
    );
    expect(ranked.map((entry) => entry.name)).toEqual([
      "qwen4-max",
      "qwen3.7-max",
      "qwen3.8-flash",
      "deepseek-v4.1-flash",
      "kimi-k3.1-pro",
    ]);

    // Without a vendor mapping, newer mainline Models lead and images break a
    // same-date tie before the stable id tie-break.
    const generic = rankPreviewModels(
      [
        model("zeta", { release_date: "2026-01-01" }),
        model("beta", { release_date: "2026-01-01", reads_images: true }),
        model("alpha", { release_date: "2026-02-01" }),
        model("gamma", { release_date: "2026-02-01", reads_images: true }),
      ],
      "acme",
    );
    expect(generic.map((entry) => entry.name)).toEqual(["gamma", "alpha", "beta", "zeta"]);
  });

  it("never prefers or ranks speech Models as a default", () => {
    const speech = model("acme-stt", { tools: true, speech: "transcribe" });
    const chat = model("acme-chat");
    expect(isPreferredDefault(speech, "acme")).toBe(false);
    expect(rankPreviewModels([speech, chat], "acme").map((entry) => entry.name)).toEqual([
      "acme-chat",
    ]);

    const speechOnly = Array.from({ length: 8 }, (_, index) =>
      model(`acme-speech-${index}`, { tools: false, speech: "transcribe" }),
    );
    const result = curatePreviewModels(speechOnly, "acme-speech-0", "acme");
    expect(result.defaultModel).toBeNull();
  });

  it("never prefers or ranks realtime Models as a default", () => {
    const realtime = {
      ...model("gpt-realtime", { tools: true, release_date: "2026-11-20" }),
      realtime: "open_ai_realtime" as const,
    };
    const chat = model("gpt-chat");
    expect(isPreferredDefault(realtime, "openai")).toBe(false);
    expect(rankPreviewModels([realtime, chat], "openai").map((entry) => entry.name)).toEqual([
      "gpt-chat",
    ]);
    const result = curatePreviewModels(
      [realtime, chat, ...Array.from({ length: 6 }, (_, i) => model(`gpt-${i}`))],
      "gpt-realtime",
      "openai",
    );
    expect(result.defaultModel).toBe("gpt-chat");
    expect(result.selected).not.toContain("gpt-realtime");
  });

  it("still opens with a small selection when only one Model can call tools", () => {
    const models = [
      model("acme-tool"),
      model("acme-a", { tools: false }),
      ...Array.from({ length: 5 }, (_, index) => model(`acme-${index}`, { tools: false })),
    ];
    const result = curatePreviewModels(models, null, "acme");
    expect(result.curated).toBe(true);
    expect(result.defaultModel).toBe("acme-tool");
    expect(result.selected).toEqual(["acme-tool", "acme-a"]);
  });
});

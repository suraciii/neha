import { describe, expect, it } from "vitest";
import type { Model, Provider } from "@/shared/api";
import { canCreateBotWith, personalBotModel } from "./botActions";

function providerOf(overrides: Partial<Provider>): Provider {
  return {
    id: "v-p",
    protocol: "chat_completions",
    base_url: "https://provider.example/v1",
    vendor: null,
    ...overrides,
  };
}

function modelOf(overrides: Partial<Model>): Model {
  return {
    id: "m-1",
    provider: "v-p",
    name: "atlas",
    context_limit: 128_000,
    max_output: 8_192,
    reads_images: false,
    thinks: false,
    tools: true,
    thinking: null,
    thinking_levels: [],
    is_default: false,
    scope: "personal",
    ...overrides,
  };
}

const personalProvider = providerOf({ id: "v-p", scope: "personal" });
const pausedProvider = providerOf({ id: "v-paused", scope: "personal", enabled: false });
const spaceProvider = providerOf({ id: "v-s", scope: "space" });
const defaultModel = modelOf({
  id: "m-default",
  provider: "v-s",
  scope: "space",
  is_default: true,
});
const personalPlain = modelOf({ id: "m-plain", provider: "v-p", tools: false });
const personalTooled = modelOf({ id: "m-tools", provider: "v-p", tools: true });
const personalPaused = modelOf({ id: "m-paused", provider: "v-paused", tools: true });
const personalFlagged = modelOf({ id: "m-flagged", provider: "v-p", is_default: true });

describe("creating a Bot in a Space with only Personal Models", () => {
  it("allows a Bot when a default Model exists, even without a Space Provider", () => {
    expect(canCreateBotWith([defaultModel], [], false)).toBe(true);
  });

  it("allows a Bot only for an enabled Personal Model the Space permits", () => {
    expect(canCreateBotWith([], [], true)).toBe(false);
    expect(canCreateBotWith([personalTooled], [personalProvider], false)).toBe(false);
    expect(canCreateBotWith([personalPaused], [pausedProvider], true)).toBe(false);
    expect(canCreateBotWith([personalTooled], [personalProvider], true)).toBe(true);
    expect(canCreateBotWith([personalFlagged], [personalProvider], false)).toBe(false);
    expect(canCreateBotWith([personalFlagged], [personalProvider], true)).toBe(true);
  });

  it("never binds a new Bot to dictation or read-aloud, even on a fully enabled Provider", () => {
    const speech = [
      modelOf({ speech: "transcribe" }),
      modelOf({ id: "tts", speech: "synthesize" }),
    ];
    expect(canCreateBotWith(speech, [personalProvider], true)).toBe(false);
    expect(personalBotModel([...speech, personalPlain], [personalProvider], true)).toBe("m-plain");
  });

  it("binds a new Bot to the first usable tool-capable Personal Model without a default", () => {
    expect(
      personalBotModel([defaultModel, personalTooled], [spaceProvider, personalProvider], true),
    ).toBeUndefined();
    expect(
      personalBotModel(
        [personalPaused, personalPlain, personalTooled],
        [pausedProvider, personalProvider],
        false,
      ),
    ).toBeUndefined();
    expect(
      personalBotModel(
        [personalPaused, personalPlain, personalTooled],
        [pausedProvider, personalProvider],
        true,
      ),
    ).toBe("m-tools");
    expect(personalBotModel([personalPlain], [personalProvider], true)).toBe("m-plain");
    expect(personalBotModel([personalFlagged], [personalProvider], true)).toBe("m-flagged");
  });
});

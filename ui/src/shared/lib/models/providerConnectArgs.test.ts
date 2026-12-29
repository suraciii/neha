import { describe, expect, it } from "vitest";
import { type CustomProviderInput, customProviderArguments } from "./providerConnectArgs";

function input(overrides: Partial<CustomProviderInput> = {}): CustomProviderInput {
  return {
    baseUrl: "https://api.acme.test/v1",
    apiKey: "sk-test",
    protocol: "chat_completions",
    metadataVendor: null,
    model: "acme-chat",
    ...overrides,
  };
}

describe("customProviderArguments", () => {
  it("keeps the default Model for a manual chat declaration", () => {
    const args = customProviderArguments(input({ overrides: { reads_images: true } }));
    expect(args.default_model).toBe("acme-chat");
    expect(args.declarations).toEqual([{ name: "acme-chat", overrides: { reads_images: true } }]);
  });

  it("omits default_model when the manual declarations are speech Models", () => {
    const args = customProviderArguments(
      input({
        model: "acme-stt",
        models: ["acme-stt", "acme-tts"],
        overrides: { speech: "transcribe" },
      }),
    );
    expect(args.declarations).toEqual([
      { name: "acme-stt", overrides: { speech: "transcribe" } },
      { name: "acme-tts", overrides: { speech: "transcribe" } },
    ]);
    expect(args.default_model).toBeUndefined();
  });

  it("still sends a discovered default Model when one was chosen", () => {
    const args = customProviderArguments(
      input({
        discover: true,
        enabledModels: ["acme-chat"],
        defaultModel: "acme-chat",
        overrides: { speech: "transcribe" },
      }),
    );
    expect(args.discover).toBe(true);
    expect(args.enabled_models).toEqual(["acme-chat"]);
    expect(args.default_model).toBe("acme-chat");
    expect(args.declarations).toBeUndefined();
  });
});

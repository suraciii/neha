import { describe, expect, it } from "vitest";
import type { CatalogVendor, Model, Provider } from "@/shared/api";
import { botModelReadiness, providerChooserName, providerDisplayName } from "./modelPresentation";

function model(overrides: Partial<Model> & { id: string; provider: string }): Model {
  return {
    name: overrides.id,
    context_limit: 128_000,
    max_output: 16_000,
    reads_images: true,
    thinks: false,
    tools: true,
    thinking: null,
    thinking_levels: [],
    is_default: false,
    ...overrides,
  };
}

function provider(id: string, base_url: string, name?: string): Provider {
  return {
    id,
    protocol: "chat_completions",
    base_url,
    vendor: null,
    ...(name === undefined ? {} : { name }),
  };
}

describe("Provider chooser names", () => {
  it("keeps a unique name alone", () => {
    const vendors: CatalogVendor[] = [];
    const one = provider("p1", "https://one.example/v1", "Production");
    expect(providerChooserName(one, vendors, [one])).toBe("Production");
  });

  it("adds the endpoint's host and path when two Providers share a name", () => {
    const vendors: CatalogVendor[] = [];
    const one = provider("p1", "https://one.example/v1", "Production");
    const two = provider("p2", "https://two.example/proxy/v1", "Production");
    expect(providerChooserName(one, vendors, [one, two])).toBe("Production · one.example/v1");
    expect(providerChooserName(two, vendors, [one, two])).toBe("Production · two.example/proxy/v1");
  });

  it("uses the catalog name before a host, and disambiguates the same too", () => {
    const vendors: CatalogVendor[] = [
      {
        id: "acme",
        name: "Acme",
        npm: "@acme/ai",
        protocol: "chat_completions",
        selectable: true,
        api: "https://api.acme.test/v1",
        env: [],
        doc: null,
        model_count: 1,
      },
    ];
    const one: Provider = {
      id: "p1",
      protocol: "chat_completions",
      base_url: "https://first.example/v1",
      vendor: "acme",
    };
    const two: Provider = {
      id: "p2",
      protocol: "chat_completions",
      base_url: "https://second.example/v1",
      vendor: "acme",
    };
    expect(providerDisplayName(one, vendors)).toBe("Acme");
    expect(providerChooserName(one, vendors, [one, two])).toBe("Acme · first.example/v1");
  });
});

describe("Bot model readiness", () => {
  it("reports needs_setup when a Bot follows the Space default and no Providers or Models exist", () => {
    expect(botModelReadiness({ model: null }, [], [])).toBe("needs_setup");
  });

  it("reports ready when the Space default or explicit Model is enabled on an enabled Provider", () => {
    const p1 = provider("p1", "https://api.example/v1");
    const m1 = model({ id: "m1", provider: "p1", is_default: true });
    const m2 = model({ id: "m2", provider: "p1", is_default: false });
    expect(botModelReadiness({ model: null }, [m1, m2], [p1])).toBe("ready");
    expect(botModelReadiness({ model: "m2" }, [m1, m2], [p1])).toBe("ready");
  });

  it("reports model_unavailable when the resolved Model is disabled, missing, or its Provider is paused", () => {
    const enabledProvider = provider("p1", "https://api.example/v1");
    const pausedProvider: Provider = { ...enabledProvider, id: "p2", enabled: false };
    const disabledDefault = model({
      id: "m1",
      provider: "p1",
      is_default: true,
      overrides: { enabled: false },
    });
    const pausedModel = model({ id: "m2", provider: "p2", is_default: true });
    expect(botModelReadiness({ model: null }, [disabledDefault], [enabledProvider])).toBe(
      "model_unavailable",
    );
    expect(botModelReadiness({ model: null }, [pausedModel], [pausedProvider])).toBe(
      "model_unavailable",
    );
    expect(botModelReadiness({ model: "gone" }, [pausedModel], [enabledProvider])).toBe(
      "model_unavailable",
    );
    // A Member with a Personal Provider but no Space default gets model_unavailable on a default-following Bot.
    const personalModel = model({
      id: "m3",
      provider: "p1",
      is_default: false,
      scope: "personal",
    });
    expect(botModelReadiness({ model: null }, [personalModel], [enabledProvider])).toBe(
      "model_unavailable",
    );
  });
});

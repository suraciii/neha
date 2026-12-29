import { flush } from "solid-js";
import { beforeEach, describe, expect, it } from "vitest";
import type { CatalogVendor, Model, Provider } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  botModelReadiness,
  botPersonalModelDisabled,
  deploymentCreditGateOf,
  isDeploymentModelBlocked,
  isFreeDeploymentModel,
  isVoiceOnlyModel,
  modelLabel,
  modelNeedsSource,
  modelSourceLabel,
  modelUsable,
  providerDisplayName,
  providerHost,
  providerSourceName,
  safeProviderName,
} from "./modelPresentation";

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

beforeEach(() => setLocale("en-US"));

describe("Provider chooser names", () => {
  it("keeps a unique name alone", () => {
    const vendors: CatalogVendor[] = [];
    const one = provider("p1", "https://one.example/v1", "Production");
    expect(providerSourceName(one, vendors, [one])).toBe("Production");
  });

  it("uses the same suffix as a usage row when two Providers share a name", () => {
    const vendors: CatalogVendor[] = [];
    const one = provider("source-1a2b", "https://one.example/v1", "Production");
    const two = provider("source-9c8d", "https://two.example/proxy/v1", "Production");
    expect(providerSourceName(one, vendors, [one, two])).toBe("Production · 1a2b");
    expect(providerSourceName(two, vendors, [one, two])).toBe("Production · 9c8d");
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
    expect(providerSourceName(one, vendors, [one, two])).toBe("Acme · p1");
  });

  it("uses the reader's catalog vendor name and keeps unknown vendors and endpoints unchanged", () => {
    const vendor = (id: string, name: string): CatalogVendor => ({
      id,
      name,
      npm: `@${id}/ai`,
      protocol: "chat_completions",
      selectable: true,
      api: null,
      env: [],
      doc: null,
      model_count: 1,
    });
    const vendors = [
      vendor("alibaba-cn", "Alibaba (China)"),
      vendor("volcengine", "Volcengine Ark"),
      vendor("zhipuai", "Zhipu AI"),
      vendor("unknown-vendor", "Unknown Vendor"),
    ];
    const catalogProvider = (id: string, vendorId: string, name?: string): Provider => ({
      ...provider(id, "https://api.example/v1", name),
      vendor: vendorId,
    });

    flush(() => setLocale("zh-CN"));
    expect(providerDisplayName(catalogProvider("p1", "alibaba-cn"), vendors)).toBe("阿里云百炼");
    expect(providerDisplayName(catalogProvider("p2", "volcengine"), vendors)).toBe("火山方舟");
    expect(providerDisplayName(catalogProvider("p3", "zhipuai"), vendors)).toBe("智谱");
    expect(providerDisplayName(catalogProvider("p4", "unknown-vendor"), vendors)).toBe(
      "Unknown Vendor",
    );
    expect(providerDisplayName(catalogProvider("p5", "alibaba-cn", "Team key"), vendors)).toBe(
      "Team key",
    );
    expect(providerDisplayName(catalogProvider("p6", "missing-vendor"), vendors)).toBe(
      "api.example",
    );
    expect(providerDisplayName(provider("p7", "https://gateway.example/v1"), vendors)).toBe(
      "gateway.example",
    );
    expect(
      providerSourceName(catalogProvider("p2", "volcengine"), vendors, [
        catalogProvider("p2", "volcengine"),
      ]),
    ).toBe("火山方舟");

    flush(() => setLocale("en-US"));
    expect(providerDisplayName(catalogProvider("p1", "alibaba-cn"), vendors)).toBe(
      "Alibaba (China)",
    );
    expect(providerDisplayName(catalogProvider("p2", "volcengine"), vendors)).toBe(
      "Volcengine Ark",
    );
  });

  it("does not use a path to distinguish two accounts at the same host", () => {
    const vendors: CatalogVendor[] = [];
    const one = provider("source-a111", "https://gateway.example/one/v1", "Gateway");
    const two = provider("source-b222", "https://gateway.example/two/v1", "Gateway");
    const labels = [
      providerSourceName(one, vendors, [one, two]),
      providerSourceName(two, vendors, [one, two]),
    ];
    expect(labels).toEqual(["Gateway · a111", "Gateway · b222"]);
  });

  it("never shows an endpoint's credentials, path, query, or fragment", () => {
    const vendors: CatalogVendor[] = [];
    const one = provider(
      "p1",
      "https://admin:sup3r-secret@east.example/proxy/sk-live-123?api_key=top-secret#private",
      "Production",
    );
    const two = provider("p2", "https://west.example/v1", "Production");
    const label = providerSourceName(one, vendors, [one, two]);
    expect(label).toBe("Production · p1");
    expect(providerHost(one)).toBe("east.example");
    expect(label).not.toContain("sup3r-secret");
    expect(label).not.toContain("sk-live-123");
    expect(label).not.toContain("top-secret");
    expect(label).not.toContain("/proxy");
    expect(label).not.toContain("#private");
  });

  it("treats a name that is itself a credential-bearing address as its host", () => {
    const vendors: CatalogVendor[] = [];
    const one = provider(
      "p1",
      "https://api.example/v1",
      "https://user:pass@api.example/v1?key=secret#frag",
    );
    expect(providerDisplayName(one, vendors)).toBe("api.example");
    expect(providerDisplayName(one, vendors)).not.toContain("pass");
    expect(providerDisplayName(one, vendors)).not.toContain("secret");
    for (const host of ["[::1]:8080", "gateway:8080", "internal_api"]) {
      expect(safeProviderName(`${host}/v1?api_key=hidden`)).toBe(host);
    }
    for (const label of ["North / South", "AC/DC", "What? Models"]) {
      expect(safeProviderName(label)).toBe(label);
    }
    expect(safeProviderName("gateway/token-secret")).toBe("gateway");
  });

  it("keeps a friendly name with an at sign, but hides a bare address's password", () => {
    const vendors: CatalogVendor[] = [];
    expect(
      providerDisplayName(provider("p1", "https://east.example/v1", "Team @ East"), vendors),
    ).toBe("Team @ East");
    expect(
      providerDisplayName(
        provider("p2", "https://east.example/v1", "admin:hunter2@east.example/v1"),
        vendors,
      ),
    ).toBe("east.example");
    expect(
      providerDisplayName(
        provider("p3", "https://east.example/v1", "east.example/proxy?api_key=secret"),
        vendors,
      ),
    ).toBe("east.example");
  });

  it("never falls back to a raw URL or an identifier", () => {
    const vendors: CatalogVendor[] = [];
    const anonymous: Provider = {
      id: "0190af6e-7c00-7000-8000-000000000000",
      protocol: "chat_completions",
      base_url: "not a URL with a token",
      vendor: null,
    };
    expect(providerDisplayName(anonymous, vendors)).toBe("Unknown provider");
    expect(providerDisplayName(anonymous, vendors)).not.toContain(anonymous.id);
    expect(providerDisplayName(anonymous, vendors)).not.toContain("token");
  });
});

describe("same-named Models", () => {
  const vendors: CatalogVendor[] = [];
  const east = provider("p1", "https://east.example/v1");
  const west = provider("p2", "https://west.example/v1");
  const atlasEast = model({ id: "m1", provider: "p1", display_name: "Atlas" });
  const atlasWest = model({ id: "m2", provider: "p2", display_name: "Atlas" });

  it("names the real Provider only when another Provider shares the label", () => {
    const models = [atlasEast, atlasWest];
    expect(modelNeedsSource(atlasEast, models)).toBe(true);
    expect(modelSourceLabel(atlasEast, models, [east, west], vendors)).toBe("Atlas · east.example");
    expect(modelSourceLabel(atlasWest, models, [east, west], vendors)).toBe("Atlas · west.example");
    expect(modelSourceLabel(atlasEast, [atlasEast], [east], vendors)).toBe("Atlas");
  });

  it("does not call two Models of one Provider same-named", () => {
    const sameProvider = model({ id: "m3", provider: "p1", display_name: "Atlas" });
    expect(modelNeedsSource(atlasEast, [atlasEast, sameProvider])).toBe(false);
  });

  it("does not renumber Space sources when a Personal Provider matches", () => {
    const shared = { ...east, name: "North" };
    const personal = { ...west, scope: "personal" as const, name: "North" };
    const sources = [shared, personal];
    const models = [atlasEast, atlasWest];
    expect(providerSourceName(shared, vendors, sources)).toBe("North");
    expect(modelSourceLabel(atlasEast, models, sources, vendors)).toBe("Atlas · Space · North");
    expect(modelSourceLabel(atlasWest, models, sources, vendors)).toBe("Atlas · Personal · North");
  });

  it("still tells unresolvable same-named Models apart without their ids", () => {
    const models = [atlasEast, atlasWest];
    const first = modelSourceLabel(atlasEast, models, [], vendors);
    const second = modelSourceLabel(atlasWest, models, [], vendors);
    expect(first).toBe("Atlas · Unknown provider (1)");
    expect(second).toBe("Atlas · Unknown provider (2)");
    for (const label of [first, second]) {
      expect(label).not.toContain("m1");
      expect(label).not.toContain("m2");
      expect(label).not.toContain("p1");
      expect(label).not.toContain("p2");
    }
  });

  it("prefers a Model's display label over its identifier", () => {
    expect(modelLabel(model({ id: "m1", provider: "p1", display_name: "  " }))).toBe("m1");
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
    // A Personal Model flagged as default never answers a default-following
    // Bot when the Space has no shared default.
    const personalDefault = model({
      id: "m4",
      provider: "p1",
      is_default: true,
      scope: "personal",
    });
    expect(botModelReadiness({ model: null }, [personalDefault], [enabledProvider])).toBe(
      "model_unavailable",
    );
  });

  it("reports a Personal Model the Space turned off as unavailable with its own reason", () => {
    const providerOne = provider("p1", "https://api.example/v1");
    const personal = model({
      id: "m1",
      provider: "p1",
      scope: "personal",
    });
    const spaceModel = model({
      id: "m2",
      provider: "p1",
      is_default: true,
      scope: "space",
    });
    expect(botModelReadiness({ model: "m1" }, [personal, spaceModel], [providerOne], true)).toBe(
      "ready",
    );
    expect(botModelReadiness({ model: "m1" }, [personal, spaceModel], [providerOne], false)).toBe(
      "model_unavailable",
    );
    expect(botPersonalModelDisabled({ model: "m1" }, [personal, spaceModel], false)).toBe(true);
    expect(botPersonalModelDisabled({ model: "m1" }, [personal, spaceModel], true)).toBe(false);
    // A Space Model or a default-following Bot is unaffected by the policy.
    expect(botModelReadiness({ model: "m2" }, [personal, spaceModel], [providerOne], false)).toBe(
      "ready",
    );
    expect(botModelReadiness({ model: null }, [spaceModel], [providerOne], false)).toBe("ready");
    expect(botPersonalModelDisabled({ model: "m2" }, [personal, spaceModel], false)).toBe(false);
    expect(botPersonalModelDisabled({ model: null }, [spaceModel], false)).toBe(false);
  });

  it("returns needs_setup instead of model_unavailable when only unfunded Deployment models exist", () => {
    const deploymentProvider = {
      ...provider("dep", "https://dep.example/v1"),
      scope: "deployment" as const,
    };
    const deploymentModel = model({
      id: "dm1",
      provider: "dep",
      is_default: false,
      scope: "deployment",
    });
    expect(
      botModelReadiness({ model: null }, [deploymentModel], [deploymentProvider], true, true),
    ).toBe("needs_setup");
    expect(
      botModelReadiness({ model: "dm1" }, [deploymentModel], [deploymentProvider], true, true),
    ).toBe("model_unavailable");
  });

  it("distinguishes Free Deployment Models from paid ones under zero credits vs hard pauses", () => {
    const depProvider: Provider = {
      ...provider("dep", "https://dep.example/v1"),
      scope: "deployment",
    };
    const freeModel = model({
      id: "dm-free",
      provider: "dep",
      is_default: true,
      scope: "deployment",
      pricing: { input: 0, output: 0 },
    });
    const paidModel = model({
      id: "dm-paid",
      provider: "dep",
      is_default: false,
      scope: "deployment",
      pricing: { input: 2_500_000, output: 10_000_000 },
    });

    const zeroBalanceGate = deploymentCreditGateOf({
      granted_micro_usd: 0,
      spent_micro_usd: 0,
      compute_spent_micro_usd: 0,
      model_spent_micro_usd: 0,
      remaining_micro_usd: 0,
      low_credit: false,
      exhausted: true,
      suspended: false,
      global_paused: false,
    });
    expect(zeroBalanceGate).toEqual({
      hardBlocked: false,
      suspended: false,
      globalPaused: false,
      paidBlocked: true,
    });
    expect(isFreeDeploymentModel(freeModel)).toBe(true);
    expect(isFreeDeploymentModel(paidModel)).toBe(false);
    expect(isDeploymentModelBlocked(freeModel, zeroBalanceGate)).toBe(false);
    expect(isDeploymentModelBlocked(paidModel, zeroBalanceGate)).toBe(true);
    // Free default stays ready at 0 credits; pinned paid model is unavailable.
    expect(
      botModelReadiness(
        { model: null },
        [freeModel, paidModel],
        [depProvider],
        true,
        zeroBalanceGate,
      ),
    ).toBe("ready");
    expect(
      botModelReadiness(
        { model: "dm-paid" },
        [freeModel, paidModel],
        [depProvider],
        true,
        zeroBalanceGate,
      ),
    ).toBe("model_unavailable");

    // Global pause / suspension hard-blocks even Free Deployment Models.
    const pausedGate = deploymentCreditGateOf({
      granted_micro_usd: 10_000_000,
      spent_micro_usd: 0,
      compute_spent_micro_usd: 0,
      model_spent_micro_usd: 0,
      remaining_micro_usd: 10_000_000,
      low_credit: false,
      exhausted: true,
      suspended: false,
      global_paused: true,
    });
    expect(pausedGate).toEqual({
      hardBlocked: true,
      suspended: false,
      globalPaused: true,
      paidBlocked: false,
    });
    expect(isDeploymentModelBlocked(freeModel, pausedGate)).toBe(true);
    expect(
      botModelReadiness({ model: null }, [freeModel, paidModel], [depProvider], true, pausedGate),
    ).toBe("needs_setup");

    const suspendedGate = deploymentCreditGateOf({
      granted_micro_usd: 10_000_000,
      spent_micro_usd: 0,
      compute_spent_micro_usd: 0,
      model_spent_micro_usd: 0,
      remaining_micro_usd: 10_000_000,
      low_credit: false,
      exhausted: true,
      suspended: true,
      global_paused: false,
    });
    expect(suspendedGate).toEqual({
      hardBlocked: true,
      suspended: true,
      globalPaused: false,
      paidBlocked: false,
    });
    expect(isDeploymentModelBlocked(freeModel, suspendedGate)).toBe(true);
  });
});

describe("voice-only Models", () => {
  it("keeps speech and realtime Models out of chat usability", () => {
    expect(isVoiceOnlyModel(null)).toBe(false);
    expect(isVoiceOnlyModel({ speech: null, realtime: null })).toBe(false);
    expect(isVoiceOnlyModel({ speech: "transcribe" })).toBe(true);
    expect(isVoiceOnlyModel({ realtime: "open_ai_realtime" })).toBe(true);
    const chat = model({ id: "m-chat", provider: "p1" });
    const speech = model({ id: "m-tts", provider: "p1", speech: "synthesize" });
    const realtime = {
      ...model({ id: "m-live", provider: "p1", tools: true }),
      realtime: "open_ai_realtime" as const,
    };
    expect(modelUsable(chat, [])).toBe(true);
    expect(modelUsable(speech, [])).toBe(false);
    expect(modelUsable(realtime, [])).toBe(false);
    expect(botModelReadiness({ model: "m-live" }, [realtime], [])).toBe("model_unavailable");
  });
});

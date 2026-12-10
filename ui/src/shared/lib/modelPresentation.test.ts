import { describe, expect, it } from "vitest";
import type { CatalogVendor, Provider } from "@/shared/api";
import { providerChooserName, providerDisplayName } from "./modelPresentation";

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

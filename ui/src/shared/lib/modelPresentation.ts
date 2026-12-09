import type { CatalogVendor, Model, Provider } from "@/shared/api";

// The name a reader recognizes for a Provider: the catalog vendor's name, the
// host of a custom endpoint, or the identifier the Space still holds. The same
// rule names a Provider in Settings and in a Model chooser.
export function providerDisplayName(provider: Provider, vendors: CatalogVendor[]): string {
  const known = vendors.find((vendor) => vendor.id === provider.vendor);
  if (known) return known.name;
  try {
    const host = new URL(provider.base_url).host;
    if (host !== "") return host;
  } catch {
    // A base URL the pocket held before a refresh is not a URL; fall through.
  }
  return provider.vendor ?? provider.base_url;
}

// A Model's readable label: the provider's display name when it has one, the
// Model's own name otherwise.
export function modelDisplayName(model: Model): string {
  return model.display_name ?? model.name;
}

// Whether a Model offers reasoning control at all: the current Space states a
// thinking mapping, and an older Space states legacy levels.
export function modelThinks(model: Model): boolean {
  return model.thinking !== null || (model.thinking_levels?.length ?? 0) > 0;
}

// The levels a Model accepts, cheapest first. `off` is a level like any other
// when the Model states it; a Model with no mapping offers none.
export function modelLevels(model: Model): string[] {
  if (model.thinking !== null) return model.thinking.levels.map((option) => option.level);
  return model.thinking_levels ?? [];
}

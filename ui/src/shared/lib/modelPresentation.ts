import type { Bot, CatalogVendor, Model, Provider } from "@/shared/api";

// The name a reader recognizes for a Provider: the catalog vendor's name, the
// host of a custom endpoint, or the identifier the Space still holds. The same
// rule names a Provider in Settings and in a Model chooser.
export function providerDisplayName(provider: Provider, vendors: CatalogVendor[]): string {
  const named = provider.name?.trim() ?? "";
  if (named !== "") return named;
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

// The endpoint part that tells two Providers with one name apart.
export function providerAddress(provider: Provider): string {
  try {
    const url = new URL(provider.base_url);
    const path = url.pathname.replace(/\/+$/, "");
    return `${url.host}${path}`;
  } catch {
    return provider.base_url;
  }
}

// The name a chooser shows for a Provider. Two Providers may share a catalog
// name or a custom name; then the endpoint's host and path disambiguate them.
export function providerChooserName(
  provider: Provider,
  vendors: CatalogVendor[],
  all: Provider[],
): string {
  const name = providerDisplayName(provider, vendors);
  const clash = all.some(
    (other) => other.id !== provider.id && providerDisplayName(other, vendors) === name,
  );
  return clash ? `${name} · ${providerAddress(provider)}` : name;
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

// Whether a Provider may serve its Models. The record defaults an absent
// field to enabled, so only an explicit false pauses it.
export function providerEnabled(provider: Provider): boolean {
  return provider.enabled !== false;
}

// Whether a Model may be chosen. A Model without an override is enabled.
export function modelEnabled(model: Model): boolean {
  return model.overrides?.enabled !== false;
}

// Whether a Model can currently serve Runs: both the Model and its Provider
// (when known locally; a Deployment Model may have no Space Provider row) are
// enabled.
export function modelUsable(model: Model, providers: readonly Provider[]): boolean {
  if (!modelEnabled(model)) return false;
  const provider = providers.find((known) => known.id === model.provider);
  return provider === undefined || providerEnabled(provider);
}

// Whether a Bot currently has an enabled, usable Model to run with:
// - "ready": its resolved Model (explicit Model or Space default) is usable.
// - "needs_setup": the Bot follows the Space default and no Providers or Models
//   exist yet (fresh Space or all Providers removed).
// - "model_unavailable": a Provider or explicit Model exists, or the Bot was
//   pinned to a Model that is now missing, disabled, or on a paused Provider.
export type BotModelReadiness = "ready" | "needs_setup" | "model_unavailable";

export function botModelReadiness(
  bot: Pick<Bot, "model">,
  models: readonly Model[],
  providers: readonly Provider[],
): BotModelReadiness {
  const resolved =
    bot.model === null
      ? models.find((known) => known.is_default)
      : models.find((known) => known.id === bot.model);
  if (resolved !== undefined && modelUsable(resolved, providers)) {
    return "ready";
  }
  if (bot.model === null && providers.length === 0 && models.length === 0) {
    return "needs_setup";
  }
  return "model_unavailable";
}

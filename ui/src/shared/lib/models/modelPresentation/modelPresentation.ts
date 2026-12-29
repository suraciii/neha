import type { AccountCreditSummary, Bot, CatalogVendor, Model, Provider } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { distinctName } from "@/shared/lib/computers";
import { vendorDisplayName } from "@/shared/lib/domain";
import { pricingIsFree } from "@/shared/lib/usage";

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

// Old ledgers and user-supplied names may include an entire endpoint. Keep
// the host and port, never credentials, path, query or fragment. A bare
// address may use an intranet hostname or IPv6, not just a public suffix.
export function safeProviderName(value: string): string {
  const name = value.trim();
  if (!name || UUID.test(name)) return "";
  const authority = name.split(/[/?#\\]/u, 1)[0] ?? "";
  const address =
    name.includes("://") ||
    name.startsWith("//") ||
    (authority.includes(":") && authority.includes("@")) ||
    (authority !== name &&
      (/[.:[]/u.test(authority) ||
        authority.toLowerCase() === "localhost" ||
        name.includes("=") ||
        (!/\s/u.test(name) && !/^[A-Z]+\/[A-Z]+$/u.test(name))));
  if (!address) return name;
  try {
    const url = new URL(name.includes("://") ? name : `https://${name.replace(/^\/\//, "")}`);
    return url.host;
  } catch {
    return "";
  }
}

// The part of an endpoint a reader may see.
export function providerHost(provider: Provider): string {
  try {
    return new URL(provider.base_url).host;
  } catch {
    return "";
  }
}

// The name a reader recognizes for a Provider: the name an Admin gave it, the
// catalog vendor's name, or the host of a custom endpoint. It never repeats a
// URL's credentials, path, query, fragment, or a raw identifier.
export function providerDisplayName(provider: Provider, vendors: CatalogVendor[]): string {
  const named = safeProviderName(provider.name ?? "");
  if (named !== "") return named;
  const known = vendors.find((vendor) => vendor.id === provider.vendor);
  if (known) return vendorDisplayName(known, locale());
  const host = providerHost(provider);
  if (host !== "") return host;
  return safeProviderName(provider.vendor ?? "") || t("settings.models.provider.unknown");
}

// Reuse the same short discriminator in pickers and historical charges. A
// host alone cannot distinguish two accounts on the same gateway.
export function providerSourceName(
  provider: Provider,
  vendors: CatalogVendor[],
  all: readonly Provider[],
): string {
  const scope = provider.scope ?? "space";
  const peers = all.filter((source) => (source.scope ?? "space") === scope);
  return distinctName(provider, peers, (source) => providerDisplayName(source, vendors));
}

// The name a reader recognizes for a Model before its Provider is named.
export function modelLabel(model: Model): string {
  const named = model.display_name?.trim() ?? "";
  return named === "" ? model.name : named;
}

// Whether another Provider offers a Model with the same label. The real
// `provider` reference answers this: two same-named Models never share a source
// just because their scopes or display names look alike.
export function modelNeedsSource(model: Model, models: readonly Model[]): boolean {
  const label = modelLabel(model);
  return models.some((other) => other.provider !== model.provider && modelLabel(other) === label);
}

// A Provider a reader cannot look up (a partial read, a removed record) still
// has to tell same-named Models apart. Number them in provider-and-model order
// so neither a raw identifier nor an unreadable URL reaches the label.
function unresolvedProviderSource(
  model: Model,
  models: readonly Model[],
  providers: readonly Provider[],
): string {
  const label = modelLabel(model);
  const unresolved = [
    ...new Set(
      models
        .filter(
          (other) =>
            modelLabel(other) === label &&
            !providers.some((provider) => provider.id === other.provider),
        )
        .map((other) => other.provider),
    ),
  ].sort();
  if (unresolved.length < 2) return t("settings.models.provider.unknown");
  const position = unresolved.indexOf(model.provider) + 1;
  return `${t("settings.models.provider.unknown")} (${position})`;
}

// The Provider that really offers a Model, in a label a reader can tell apart.
export function modelProviderSource(
  model: Model,
  models: readonly Model[],
  providers: readonly Provider[],
  vendors: CatalogVendor[],
): string {
  const provider = providers.find((known) => known.id === model.provider);
  if (!provider) return unresolvedProviderSource(model, models, providers);
  const source = providerSourceName(provider, vendors, providers);
  const scope = provider.scope ?? model.scope ?? "space";
  // Scope separates otherwise identical personal and shared sources. Adding
  // a Personal connection must not renumber the shared Provider cards.
  const ambiguous = providers.some(
    (other) =>
      (other.scope ?? "space") !== scope &&
      models.some(
        (candidate) =>
          candidate.provider === other.id && modelLabel(candidate) === modelLabel(model),
      ) &&
      providerSourceName(other, vendors, providers) === source,
  );
  return ambiguous ? `${t(`settings.usage.scope.${scope}`)} · ${source}` : source;
}

// A Model's label plus the Provider that really offers it, when a chooser or a
// selected value could otherwise confuse it with a same-named Model.
export function modelSourceLabel(
  model: Model,
  models: readonly Model[],
  providers: readonly Provider[],
  vendors: CatalogVendor[],
): string {
  const label = modelLabel(model);
  if (!modelNeedsSource(model, models)) return label;
  return `${label} · ${modelProviderSource(model, models, providers, vendors)}`;
}

// Whether a Model offers reasoning control at all: the current Space states a
// thinking mapping, and an older Space states legacy levels.
export function modelThinks(model: Model): boolean {
  return model.thinking !== null || (model.thinking_levels?.length ?? 0) > 0;
}

// A voice-only Model serves speech transcription, read-aloud, or realtime
// conversation rather than a Bot's chat Runs. This mirrors the server's
// `is_voice_only_model` rule; `realtime` is absent on older Spaces' records.
export function isVoiceOnlyModel(
  model: { speech?: unknown; realtime?: unknown } | null | undefined,
): boolean {
  return model != null && (model.speech != null || model.realtime != null);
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

// Speech endpoints can be enabled for dictation or read-aloud without being
// candidates for a Bot's Runs. A Deployment Model may lack a Space Provider row.
export function modelUsable(model: Model, providers: readonly Provider[]): boolean {
  if (isVoiceOnlyModel(model) || !modelEnabled(model)) return false;
  const provider = providers.find((known) => known.id === model.provider);
  return provider === undefined || providerEnabled(provider);
}

// Whether a Bot currently has an enabled, usable Model to run with:
// - "ready": its resolved Model (explicit Model or Space default) is usable.
// - "needs_setup": the Bot follows the Space default and no Providers or Models
//   exist yet (fresh Space or all Providers removed).
// - "model_unavailable": a Provider or explicit Model exists, or the Bot was
//   pinned to a Model that is now missing, disabled, on a paused Provider, or
//   a Personal Model the Space policy no longer allows.
export type BotModelReadiness = "ready" | "needs_setup" | "model_unavailable";

// The Model a Bot resolves to: its own choice, or the Space's shared default
// (never a Personal Model that happens to carry the flag).
export function resolvedBotModel(
  bot: Pick<Bot, "model">,
  models: readonly Model[],
): Model | undefined {
  return bot.model === null
    ? models.find((known) => known.is_default && (known.scope ?? "space") !== "personal")
    : models.find((known) => known.id === bot.model);
}

// Whether the Bot's resolved Model is a Personal Model that the Space policy
// turned off. The caller can name this reason instead of reporting a generic
// unavailable Model.
export function botPersonalModelDisabled(
  bot: Pick<Bot, "model">,
  models: readonly Model[],
  allowPersonalProviders: boolean,
): boolean {
  if (allowPersonalProviders) return false;
  const resolved = resolvedBotModel(bot, models);
  return resolved !== undefined && (resolved.scope ?? "space") === "personal";
}

export interface DeploymentCreditGate {
  /** Global pause or Account suspension: blocks ALL Deployment Models, including Free. */
  hardBlocked: boolean;
  /** Account is suspended by the Operator: blocks ALL Deployment Models, including Free. */
  suspended: boolean;
  /** Deployment managed Models are globally paused: blocks ALL Deployment Models, including Free. */
  globalPaused: boolean;
  /** Zero remaining balance (not hardBlocked): blocks ONLY paid Deployment Models. */
  paidBlocked: boolean;
}

export function deploymentCreditGateOf(
  credit: AccountCreditSummary | null | undefined,
): DeploymentCreditGate {
  if (!credit) {
    return { hardBlocked: false, suspended: false, globalPaused: false, paidBlocked: false };
  }
  const suspended = credit.suspended;
  const globalPaused = credit.global_paused;
  const hardBlocked = suspended || globalPaused;
  return {
    hardBlocked,
    suspended,
    globalPaused,
    paidBlocked: !hardBlocked && credit.exhausted,
  };
}

export function isFreeDeploymentModel(model: Pick<Model, "scope" | "pricing">): boolean {
  return (
    (model.scope ?? "space") === "deployment" &&
    model.pricing != null &&
    pricingIsFree(model.pricing)
  );
}

export function isDeploymentModelBlocked(
  model: Pick<Model, "scope" | "pricing">,
  gate: DeploymentCreditGate,
): boolean {
  if ((model.scope ?? "space") !== "deployment") return false;
  if (gate.hardBlocked) return true;
  if (gate.paidBlocked) return !isFreeDeploymentModel(model);
  return false;
}

function normalizeCreditGate(
  deploymentCredit: boolean | DeploymentCreditGate,
): DeploymentCreditGate {
  if (typeof deploymentCredit === "boolean") {
    return {
      hardBlocked: deploymentCredit,
      suspended: false,
      globalPaused: deploymentCredit,
      paidBlocked: deploymentCredit,
    };
  }
  return deploymentCredit;
}

export function botModelReadiness(
  bot: Pick<Bot, "model">,
  models: readonly Model[],
  providers: readonly Provider[],
  allowPersonalProviders = true,
  deploymentCredit: boolean | DeploymentCreditGate = false,
): BotModelReadiness {
  const gate = normalizeCreditGate(deploymentCredit);
  const hasAnyUsableAlternative = () =>
    models.some((model) => {
      const scope = model.scope ?? "space";
      if (scope === "personal" && !allowPersonalProviders) return false;
      if (scope === "deployment" && isDeploymentModelBlocked(model, gate)) return false;
      return model.tools && modelUsable(model, providers);
    });
  const hasLocalProviderOrModel = () =>
    providers.some((provider) => (provider.scope ?? "space") !== "deployment") ||
    models.some((model) => (model.scope ?? "space") !== "deployment");

  const resolved = resolvedBotModel(bot, models);
  if (resolved !== undefined) {
    const scope = resolved.scope ?? "space";
    if (scope === "personal" && !allowPersonalProviders) {
      return "model_unavailable";
    }
    if (scope === "deployment" && isDeploymentModelBlocked(resolved, gate)) {
      if (bot.model === null && !hasLocalProviderOrModel() && !hasAnyUsableAlternative()) {
        return "needs_setup";
      }
      return "model_unavailable";
    }
    if (modelUsable(resolved, providers)) return "ready";
  }
  if (bot.model === null && providers.length === 0 && models.length === 0) {
    return "needs_setup";
  }
  if (bot.model === null && !hasLocalProviderOrModel() && !hasAnyUsableAlternative()) {
    return "needs_setup";
  }
  return "model_unavailable";
}

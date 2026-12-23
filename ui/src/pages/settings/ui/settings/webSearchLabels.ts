// The words and rules the Web search row and its dialog share: how the two
// stored fields project onto the three ways a reader chooses a search source,
// which dedicated service carries which key slot, and the one-line summaries
// the row and the dialog show. Keeping them here means the row, the dialog, and
// the switch that turns search off cannot disagree about what is saved.
import type { WebSearchConfigView, WebSearchMode, WebSearchProviderKind } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";

// A reader's answer to "how should Bots search": the two methods, plus naming
// one dedicated service. Off is the row's switch, so the dialog never lists it.
export type SearchMethod = "auto" | "native" | "direct";

export const METHOD_ORDER: readonly SearchMethod[] = ["auto", "native", "direct"];

export const METHOD_LABEL: Record<SearchMethod, MessageKey> = {
  auto: "settings.webSearch.mode.auto",
  native: "settings.webSearch.mode.preferNative",
  direct: "settings.webSearch.mode.direct",
};
export const METHOD_HINT: Record<SearchMethod, MessageKey> = {
  auto: "settings.webSearch.mode.auto.hint",
  native: "settings.webSearch.mode.preferNative.hint",
  direct: "settings.webSearch.mode.direct.hint",
};

export const PROVIDER_CHOICES: readonly WebSearchProviderKind[] = [
  "auto",
  "deepseek",
  "tavily",
  "brave",
  "searxng",
];
export const PROVIDER_LABEL: Record<WebSearchProviderKind, MessageKey> = {
  auto: "settings.webSearch.provider.auto",
  deepseek: "settings.webSearch.provider.deepseek",
  tavily: "settings.webSearch.provider.tavily",
  brave: "settings.webSearch.provider.brave",
  searxng: "settings.webSearch.provider.searxng",
};
export const PROVIDER_HINT: Record<WebSearchProviderKind, MessageKey> = {
  auto: "settings.webSearch.provider.auto.hint",
  deepseek: "settings.webSearch.provider.deepseek.hint",
  tavily: "settings.webSearch.provider.tavily.hint",
  brave: "settings.webSearch.provider.brave.hint",
  searxng: "settings.webSearch.provider.searxng.hint",
};
export const KEY_LABEL: Record<"deepseek" | "tavily" | "brave", MessageKey> = {
  deepseek: "settings.webSearch.key.deepseek",
  tavily: "settings.webSearch.key.tavily",
  brave: "settings.webSearch.key.brave",
};
export const KEY_PLACEHOLDER: Record<"deepseek" | "tavily" | "brave", MessageKey> = {
  deepseek: "settings.webSearch.key.placeholder.deepseek",
  tavily: "settings.webSearch.key.placeholder.tavily",
  brave: "settings.webSearch.key.placeholder.brave",
};

// A scope with no stored record reads as the default: Automatic with no
// dedicated service, which is exactly what the server reports for it.
export const EMPTY_CONFIG: WebSearchConfigView = {
  mode: "auto",
  provider: "auto",
  has_api_key: false,
  has_dedicated_key: false,
};

export function providerLabel(provider: WebSearchProviderKind): string {
  return t(PROVIDER_LABEL[provider]);
}

// The three choices and the two stored fields stay in step both ways, so a
// saved record always reopens as the choice that wrote it.
export function methodOf(config: {
  mode: WebSearchMode;
  provider: WebSearchProviderKind;
}): SearchMethod {
  if (config.mode === "prefer_native") return "native";
  return config.provider === "auto" ? "auto" : "direct";
}

// The dedicated services that carry a key; SearXNG is keyless and Automatic
// reuses a DeepSeek Provider or the Deployment's hosted search.
export function needsKey(
  provider: WebSearchProviderKind,
): provider is "deepseek" | "tavily" | "brave" {
  return provider === "deepseek" || provider === "tavily" || provider === "brave";
}

// Mirrors the server's key slots: Automatic and DeepSeek Search share the
// DeepSeek Search slot, so switching between them keeps a saved key.
export function keySlot(provider: WebSearchProviderKind): WebSearchProviderKind {
  return provider === "auto" || provider === "deepseek" ? "deepseek" : provider;
}

// The services a method offers: only Prefer the Model's built-in search may
// name Automatic as its backup, because Direct names the one service it uses.
export function serviceChoices(method: SearchMethod): readonly WebSearchProviderKind[] {
  return method === "native"
    ? PROVIDER_CHOICES
    : PROVIDER_CHOICES.filter((choice) => choice !== "auto");
}

// The label above the service control: Prefer the Model's built-in search names
// a backup, while Direct names the service that answers every search.
export function serviceLabelKey(method: SearchMethod): MessageKey {
  return method === "native" ? "settings.webSearch.provider.native" : "settings.webSearch.provider";
}

// The one line under the service control. Automatic is only a possible backup
// under Prefer the Model's built-in search, so it needs that method's wording
// instead of the Automatic-supply hint.
export function serviceHintKey(provider: WebSearchProviderKind): MessageKey {
  // Automatic is only reachable as a backup, so it reads as the backup service.
  if (provider === "auto") return "settings.webSearch.provider.native.hint";
  return PROVIDER_HINT[provider];
}

// Mirrors the server's rule for a SearXNG base URL: http or https, no
// credentials, no query, and no fragment.
export function validateBaseUrl(raw: string): string | null {
  const value = raw.trim();
  if (value === "") return t("settings.webSearch.baseUrl.required");
  try {
    const url = new URL(value);
    const plain =
      (url.protocol === "http:" || url.protocol === "https:") &&
      url.hostname !== "" &&
      url.username === "" &&
      url.password === "" &&
      url.search === "" &&
      url.hash === "";
    return plain ? null : t("settings.webSearch.baseUrl.invalid");
  } catch {
    return t("settings.webSearch.baseUrl.invalid");
  }
}

// The row's one short line: the method, unless the reader named the one service
// that answers. Automatic keeps its own name because the service it picks is a
// runtime decision, and the dialog shows which service it would use.
export function rowSummary(config: WebSearchConfigView): string {
  if (config.mode === "off") return t("settings.webSearch.mode.off");
  const method = methodOf(config);
  if (method === "direct") return providerLabel(config.provider);
  if (method === "native" && config.provider !== "auto") {
    return `${t(METHOD_LABEL.native)} · ${providerLabel(config.provider)}`;
  }
  return t(METHOD_LABEL[method]);
}

// The effective source when Runs use a different configuration. Direct search
// is already identified by the service name, not the menu's imperative label.
export function configSummary(config: WebSearchConfigView): string {
  if (config.mode === "off") return t("settings.webSearch.mode.off");
  const method = methodOf(config);
  const parts = method === "direct" ? [] : [t(METHOD_LABEL[method])];
  if (config.provider === "searxng") {
    parts.push(providerLabel("searxng"));
    parts.push(
      config.base_url !== undefined && config.base_url.trim() !== ""
        ? config.base_url
        : t("settings.webSearch.baseUrl.missingShort"),
    );
  } else if (config.provider === "auto") {
    if (config.has_dedicated_key) parts.push(t("settings.webSearch.key.savedShort"));
  } else {
    parts.push(providerLabel(config.provider));
    parts.push(
      !config.has_api_key
        ? t("settings.webSearch.key.missingShort")
        : config.has_dedicated_key
          ? t("settings.webSearch.key.savedShort")
          : t("settings.webSearch.key.reusedShort"),
    );
  }
  return parts.join(" · ");
}

//! The Provider, Model, and catalog slice of the fake Space.

import type {
  CatalogStatus,
  CatalogVendor,
  EventKind,
  Model,
  Provider,
  ThinkingLevel,
} from "@/shared/api";

export interface ProviderState {
  providers: Provider[];
  models: Model[];
  vendors: CatalogVendor[];
  catalog: CatalogStatus | null;
  connects: unknown[];
  providerAdds: unknown[];
  refreshes: string[];
  replaces: { provider: string; api_key: string }[];
  removals: string[];
  defaults: string[];
  catalogRefreshes: number;
  catalogRefreshChanged: boolean;
}

export function providerState(): ProviderState {
  return {
    providers: [],
    models: [],
    vendors: [],
    catalog: null,
    connects: [],
    providerAdds: [],
    refreshes: [],
    replaces: [],
    removals: [],
    defaults: [],
    catalogRefreshes: 0,
    catalogRefreshChanged: true,
  };
}

export function resetProviders(state: ProviderState): void {
  // The baseline reset clears these records but leaves `replaces` alone; keep
  // that quirk so a split does not change test-visible state.
  state.providers = [
    { id: "v1", protocol: "chat_completions", base_url: "http://provider", vendor: null },
  ];
  state.models = [
    {
      id: "m1",
      provider: "v1",
      name: "Atlas",
      context_limit: 128_000,
      max_output: 8_192,
      reads_images: false,
      thinks: false,
      tools: true,
      thinking: null,
      thinking_levels: [],
      is_default: true,
    },
  ];
  state.vendors = [];
  state.catalog = null;
  state.connects = [];
  state.providerAdds = [];
  state.refreshes = [];
  state.removals = [];
  state.defaults = [];
  state.catalogRefreshes = 0;
  state.catalogRefreshChanged = true;
}

type ProviderCommandName =
  | "catalog_list"
  | "catalog_status"
  | "catalog_refresh"
  | "provider_add"
  | "provider_connect"
  | "provider_update"
  | "provider_remove"
  | "provider_refresh"
  | "model_default"
  | "model_thinking_set";

export function providerCommand<T>(
  state: ProviderState,
  emit: (kind: EventKind, data: Record<string, unknown>) => void,
  ensureInitialBot: () => void,
  name: ProviderCommandName,
  args: unknown,
): T {
  switch (name) {
    case "catalog_list":
      return state.vendors.map((known) => ({ ...known })) as T;
    case "catalog_status":
      return state.catalog ? ({ ...state.catalog } as T) : (null as T);
    case "catalog_refresh": {
      // A refresh reads the catalog again, which replaces the cache it holds.
      state.catalogRefreshes += 1;
      state.catalog = {
        ...(state.catalog ?? {
          source: "https://models.dev/api.json",
          builtin: false,
          etag: null,
          fetched_at: null,
          checked_at: null,
          age_seconds: null,
          stale: false,
          provider_count: 0,
          cache_path: "/home/catalog.json",
          model_count: 0,
        }),
        source: "https://models.dev/api.json",
        builtin: false,
        fetched_at: 1_764_000_000,
        checked_at: 1_764_000_000,
        age_seconds: 1,
        stale: false,
      };
      return { status: { ...state.catalog }, changed: state.catalogRefreshChanged } as T;
    }
    case "provider_add": {
      // The browser's onboarding connects a manual Provider: a current Space
      // records each Model with an explicit null mapping until an Admin sets
      // one.
      const asked = args as {
        protocol: string;
        base_url: string;
        api_key: string;
        models: {
          name: string;
          context_limit: number;
          max_output: number;
          reads_images?: boolean;
        }[];
        default_model?: string | null;
      };
      state.providerAdds.push(asked);
      const defaultIndex =
        asked.default_model === undefined || asked.default_model === null
          ? 0
          : asked.models.findIndex((spec) => spec.name === asked.default_model);
      const provider: Provider = {
        id: `v${state.providers.length + 1}`,
        protocol: asked.protocol,
        base_url: asked.base_url,
        vendor: null,
      };
      const added: Model[] = asked.models.map((spec, index) => ({
        id: `m${state.models.length + index + 1}`,
        provider: provider.id,
        name: spec.name,
        context_limit: spec.context_limit,
        max_output: spec.max_output,
        reads_images: spec.reads_images ?? false,
        thinks: false,
        tools: true,
        thinking: null,
        thinking_levels: [],
        is_default: index === defaultIndex,
      }));
      // A Provider write makes one of its Models the Space default, so the
      // previous default loses that marker in the same answer.
      state.providers = [...state.providers, provider];
      state.models = [
        ...state.models.map((known) =>
          known.is_default ? { ...known, is_default: false } : known,
        ),
        ...added,
      ];
      // The fake answers reads synchronously. Let the first-Bot offer change
      // the lists before this event asks the client to read them, so its
      // workspace read sees the same state an asynchronous Space would.
      ensureInitialBot();
      emit("neha.provider.added", { provider: provider.id });
      return { provider: provider.id, protocol: provider.protocol, models: added } as T;
    }
    case "provider_connect": {
      const asked = args as Record<string, unknown> & { vendor: string; api_key: string };
      state.connects.push(asked);
      const vendor = state.vendors.find((known) => known.id === asked.vendor);
      const provider: Provider = {
        id: `v${state.providers.length + 1}`,
        protocol:
          vendor?.protocol ?? (asked.protocol as Provider["protocol"]) ?? "chat_completions",
        base_url: (asked.base_url as string) ?? vendor?.api ?? "http://vendor",
        vendor: asked.vendor,
      };
      state.providers = [...state.providers, provider];
      const model: Model = {
        id: `m-${provider.id}`,
        provider: provider.id,
        name: "Atlas",
        context_limit: 128_000,
        max_output: 8_192,
        reads_images: false,
        thinks: false,
        tools: true,
        thinking: null,
        thinking_levels: [],
        is_default: true,
      };
      state.models = [...state.models, model];
      emit("neha.provider.added", { provider: provider.id });
      ensureInitialBot();
      return { provider, models: [model] } as T;
    }
    case "provider_update": {
      const asked = args as { provider: string; api_key: string };
      state.replaces.push({ provider: asked.provider, api_key: asked.api_key });
      emit("neha.provider.key_replaced", { provider: asked.provider });
      return { provider: asked.provider } as T;
    }
    case "provider_remove": {
      const asked = args as { provider: string };
      state.removals.push(asked.provider);
      state.providers = state.providers.filter((known) => known.id !== asked.provider);
      state.models = state.models.filter((known) => known.provider !== asked.provider);
      emit("neha.provider.removed", { provider: asked.provider });
      return { provider: asked.provider } as T;
    }
    case "provider_refresh": {
      const asked = args as { provider: string };
      state.refreshes.push(asked.provider);
      emit("neha.provider.models_updated", { provider: asked.provider });
      return { provider: asked.provider, models: [] } as T;
    }
    case "model_default": {
      const asked = args as { model: string };
      state.defaults.push(asked.model);
      state.models = state.models.map((known) => ({
        ...known,
        is_default: known.id === asked.model,
      }));
      const chosen = state.models.find((known) => known.id === asked.model);
      const provider = chosen?.provider ?? "";
      // The Provider's Models changed, so the page hears about it.
      emit("neha.provider.models_updated", { provider });
      // A Space that gains its first default Model offers the initial Bot.
      ensureInitialBot();
      return {
        provider,
        models: state.models
          .filter((known) => known.provider === provider)
          .map((known) => ({ ...known })),
        default_model: asked.model,
      } as T;
    }
    case "model_thinking_set": {
      const asked = args as {
        model: string;
        levels?: { level: ThinkingLevel; api?: string | null }[];
      };
      const known = state.models.find((entry) => entry.id === asked.model);
      if (known) {
        // A reset restores a mapping only for a Model that had one; a Model
        // the Space records without one stays a nonthinking Model.
        known.thinking =
          asked.levels === undefined
            ? known.thinking === null
              ? null
              : {
                  levels: (["off", "minimal", "low", "medium", "high", "max"] as const).map(
                    (level) => ({ level, api: level === "off" ? null : level }),
                  ),
                }
            : {
                levels: asked.levels.map(({ level, api }) => ({
                  level,
                  api: api ?? null,
                })),
              };
        known.thinks = known.thinking?.levels.some((option) => option.level !== "off") ?? false;
        known.thinking_levels =
          known.thinking?.levels.map((option) => option.level).filter((level) => level !== "off") ??
          [];
        state.models = [...state.models];
        emit("neha.provider.models_updated", { provider: known.provider });
      }
      return {
        provider: known?.provider ?? "",
        models: state.models
          .filter((entry) => entry.provider === known?.provider)
          .map((entry) => ({ ...entry })),
        default_model: state.models.find((entry) => entry.is_default)?.id ?? null,
      } as T;
    }
  }
}

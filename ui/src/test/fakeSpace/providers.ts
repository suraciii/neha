//! The Provider, Model, and catalog slice of the fake Space.

import type {
  CatalogPreview,
  CatalogStatus,
  CatalogVendor,
  EventKind,
  Model,
  ModelDeclaration,
  ModelOverrideField,
  ModelOverrides,
  ModelSet,
  PreviewModel,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTestResult,
  Thinking,
  ThinkingLevel,
  ThinkingOverride,
} from "@/shared/api";

export interface ProviderState {
  providers: Provider[];
  models: Model[];
  vendors: CatalogVendor[];
  catalog: CatalogStatus | null;
  connects: unknown[];
  providerAdds: unknown[];
  providerEdits: unknown[];
  providerTests: unknown[];
  providerTestResult: ProviderTestResult | null;
  modelSetEnableds: { provider: string; models: string[]; enabled: boolean }[];
  refreshes: string[];
  replaces: { provider: string; api_key: string }[];
  removals: string[];
  defaults: string[];
  catalogRefreshes: number;
  catalogRefreshChanged: boolean;
  defaultThinking: ThinkingLevel | null;
  catalogShows: { vendor: string; protocol?: string | null }[];
  catalogPreviews: Record<string, CatalogPreview>;
  providerPreviews: Record<string, unknown>[];
  discoveredModels: PreviewModel[];
  modelSets: ModelSet[];
  modelResets: { model: string; fields?: ModelOverrideField[] }[];
}

export function providerState(): ProviderState {
  return {
    providers: [],
    models: [],
    vendors: [],
    catalog: null,
    connects: [],
    providerAdds: [],
    providerEdits: [],
    providerTests: [],
    providerTestResult: null,
    modelSetEnableds: [],
    refreshes: [],
    replaces: [],
    removals: [],
    defaults: [],
    catalogRefreshes: 0,
    catalogRefreshChanged: true,
    defaultThinking: "medium",
    catalogShows: [],
    catalogPreviews: {},
    providerPreviews: [],
    discoveredModels: [endpointModel("endpoint-atlas", "Endpoint Atlas", 64_000, 4_000)],
    modelSets: [],
    modelResets: [],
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
  state.providerEdits = [];
  state.providerTests = [];
  state.providerTestResult = null;
  state.modelSetEnableds = [];
  state.refreshes = [];
  state.removals = [];
  state.defaults = [];
  state.catalogRefreshes = 0;
  state.catalogRefreshChanged = true;
  state.defaultThinking = "medium";
  state.catalogShows = [];
  state.catalogPreviews = {};
  state.providerPreviews = [];
  state.discoveredModels = [endpointModel("endpoint-atlas", "Endpoint Atlas", 64_000, 4_000)];
  state.modelSets = [];
  state.modelResets = [];
}

function endpointModel(
  name: string,
  displayName: string | null,
  contextLimit: number,
  maxOutput: number,
): PreviewModel {
  return {
    name,
    display_name: displayName,
    context_limit: contextLimit,
    max_output: maxOutput,
    reads_images: false,
    thinks: false,
    tools: true,
    thinking: null,
    thinking_levels: [],
    source: { kind: "discovered" },
  };
}

function fallbackModel(name: string): PreviewModel {
  return {
    name,
    display_name: null,
    context_limit: 128_000,
    max_output: 8_192,
    reads_images: false,
    thinks: false,
    tools: true,
    thinking: null,
    thinking_levels: [],
    source: { kind: "fallback" },
  };
}

function catalogPreview(state: ProviderState, vendor: string): CatalogPreview {
  const known = state.vendors.find((entry) => entry.id === vendor);
  const protocol = (known?.protocol as ProviderProtocol | undefined) ?? "chat_completions";
  return (
    state.catalogPreviews[vendor] ?? {
      vendor,
      protocol,
      base_url: known?.api ?? null,
      models: [
        {
          ...fallbackModel("Atlas"),
          display_name: "Atlas",
          source: { kind: "catalog", vendor, model: "Atlas" },
        },
      ],
      default_model: "Atlas",
    }
  );
}

function storedModel(
  preview: PreviewModel,
  id: string,
  provider: string,
  isDefault: boolean,
): Model {
  return {
    id,
    provider,
    name: preview.name,
    display_name: preview.display_name,
    context_limit: preview.context_limit,
    max_output: preview.max_output,
    reads_images: preview.reads_images,
    thinks: preview.thinks,
    tools: preview.tools,
    thinking: preview.thinking,
    thinking_levels: preview.thinking_levels,
    source: preview.source,
    status: preview.status,
    release_date: preview.release_date,
    is_default: isDefault,
  };
}

function previewOfStored(model: Model): PreviewModel {
  const { id: _id, provider: _provider, is_default: _default, ...preview } = model;
  return { ...preview, source: model.source ?? { kind: "fallback" } };
}

function thinkingOf(override: ThinkingOverride): {
  thinking: Thinking | null;
  thinks: boolean;
  levels: ThinkingLevel[];
} {
  if (override.mode === "disabled") return { thinking: null, thinks: false, levels: [] };
  return {
    thinking: { levels: override.levels },
    thinks: override.levels.some((option) => option.level !== "off"),
    levels: override.levels.map((option) => option.level).filter((level) => level !== "off"),
  };
}

function withOverrides(model: Model, overrides: ModelOverrides | null | undefined): Model {
  if (!overrides) return model;
  const next = { ...model };
  if (overrides.context_limit !== null && overrides.context_limit !== undefined) {
    next.context_limit = overrides.context_limit;
  }
  if (overrides.max_output !== null && overrides.max_output !== undefined) {
    next.max_output = overrides.max_output;
  }
  if (overrides.reads_images !== null && overrides.reads_images !== undefined) {
    next.reads_images = overrides.reads_images;
  }
  if (overrides.tools !== null && overrides.tools !== undefined) next.tools = overrides.tools;
  if (overrides.thinking !== null && overrides.thinking !== undefined) {
    Object.assign(next, thinkingOf(overrides.thinking));
  }
  if (Object.values(overrides).some((value) => value !== null && value !== undefined)) {
    next.overrides = { ...model.overrides, ...overrides };
  }
  return next;
}

function declaredModel(
  state: ProviderState,
  declaration: ModelDeclaration,
  metadataVendor: string | null,
  id: string,
  provider: string,
): Model {
  const inherited = metadataVendor
    ? catalogPreview(state, metadataVendor).models.find((entry) => entry.name === declaration.name)
    : undefined;
  const preview = inherited ?? fallbackModel(declaration.name);
  return withOverrides(storedModel(preview, id, provider, false), declaration.overrides);
}

function resetField(state: ProviderState, model: Model, field: ModelOverrideField): void {
  if (model.source?.kind === "legacy") return;
  let inherited: PreviewModel | undefined;
  if (model.source?.kind === "catalog") {
    inherited = catalogPreview(state, model.source.vendor).models.find(
      (entry) => entry.name === model.name,
    );
  } else if (model.source?.kind === "discovered") {
    inherited = state.discoveredModels.find((entry) => entry.name === model.name);
  }
  const base = inherited ?? fallbackModel(model.name);
  if (field === "context_limit") model.context_limit = base.context_limit;
  if (field === "max_output") model.max_output = base.max_output;
  if (field === "reads_images") model.reads_images = base.reads_images;
  if (field === "tools") model.tools = base.tools;
  if (field === "thinking") {
    model.thinking = base.thinking;
    model.thinks = base.thinks;
    model.thinking_levels = base.thinking_levels;
  }
}

type ProviderCommandName =
  | "catalog_list"
  | "catalog_status"
  | "catalog_refresh"
  | "catalog_show"
  | "provider_preview"
  | "provider_add"
  | "provider_connect"
  | "provider_edit"
  | "provider_test"
  | "provider_update"
  | "provider_remove"
  | "provider_refresh"
  | "model_default"
  | "model_set_enabled"
  | "model_thinking_set"
  | "model_set"
  | "model_reset";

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
    case "catalog_show": {
      const asked = args as { vendor: string; protocol?: string | null };
      state.catalogShows.push({ vendor: asked.vendor, protocol: asked.protocol });
      const preview = catalogPreview(state, asked.vendor);
      if (!state.vendors.some((entry) => entry.id === asked.vendor)) {
        throw new Error(`no catalog vendor ${asked.vendor}`);
      }
      return {
        ...preview,
        protocol: asked.protocol ?? preview.protocol,
        models: preview.models.map((entry) => ({ ...entry })),
      } as T;
    }
    case "provider_preview": {
      const asked = args as {
        base_url: string;
        protocol: ProviderProtocol;
        api_key?: string | null;
        metadata_vendor?: string | null;
        models?: ModelDeclaration[];
        discover?: boolean;
      };
      state.providerPreviews.push(asked as unknown as Record<string, unknown>);
      const models = asked.discover
        ? state.discoveredModels.map((entry) => {
            const inherited = asked.metadata_vendor
              ? catalogPreview(state, asked.metadata_vendor).models.find(
                  (known) => known.name === entry.name,
                )
              : undefined;
            return inherited ? { ...inherited, source: inherited.source } : { ...entry };
          })
        : (asked.models ?? []).map((declaration) => {
            return previewOfStored(
              declaredModel(
                state,
                declaration,
                asked.metadata_vendor ?? null,
                "preview",
                "preview",
              ),
            );
          });
      const answer: ProviderPreviewResult = {
        protocol: asked.protocol,
        base_url: asked.base_url,
        metadata_vendor: asked.metadata_vendor ?? null,
        discovery_mode: asked.discover ? "discover" : "named",
        models,
        default_model: models.find((entry) => entry.tools)?.name ?? null,
      };
      return answer as T;
    }
    case "provider_add": {
      // A current client sends sparse declarations or a selected discovery
      // list. The older full `models` shape stays accepted for compatibility.
      const asked = args as {
        protocol: Provider["protocol"];
        base_url: string;
        api_key: string;
        models?: {
          name: string;
          context_limit: number;
          max_output: number;
          reads_images?: boolean;
          thinking?: Thinking | null;
          thinks?: boolean;
          tools?: boolean;
          thinking_levels?: ThinkingLevel[];
        }[];
        declarations?: ModelDeclaration[];
        metadata_vendor?: string | null;
        discover?: boolean;
        selected_models?: string[];
        default_model?: string | null;
      };
      state.providerAdds.push(asked as unknown as Record<string, unknown>);
      const provider: Provider = {
        id: `v${state.providers.length + 1}`,
        protocol: asked.protocol,
        base_url: asked.base_url,
        vendor: null,
        metadata_vendor: asked.metadata_vendor ?? null,
        discovery_mode: asked.discover ? "discover" : asked.declarations ? "named" : "discover",
      };
      const previews: PreviewModel[] = asked.discover
        ? state.discoveredModels
            .filter(
              (entry) =>
                asked.selected_models === undefined || asked.selected_models.includes(entry.name),
            )
            .map((entry) => {
              const inherited = asked.metadata_vendor
                ? catalogPreview(state, asked.metadata_vendor).models.find(
                    (known) => known.name === entry.name,
                  )
                : undefined;
              return inherited ?? entry;
            })
        : asked.declarations
          ? asked.declarations.map((declaration) => {
              return previewOfStored(
                declaredModel(
                  state,
                  declaration,
                  asked.metadata_vendor ?? null,
                  "pending",
                  provider.id,
                ),
              );
            })
          : (asked.models ?? []).map((spec) => ({
              ...fallbackModel(spec.name),
              context_limit: spec.context_limit,
              max_output: spec.max_output,
              reads_images: spec.reads_images ?? false,
              tools: spec.tools ?? true,
              thinking: spec.thinking ?? null,
              thinks: spec.thinks ?? false,
              thinking_levels: spec.thinking_levels ?? [],
              source: { kind: "fallback" },
              overrides: {
                context_limit: spec.context_limit,
                max_output: spec.max_output,
                reads_images: spec.reads_images ?? false,
                tools: spec.tools ?? true,
              },
            }));
      const added: Model[] = previews.map((preview, index) =>
        storedModel(preview, `m${state.models.length + index + 1}`, provider.id, false),
      );
      const defaultName =
        asked.default_model ??
        added.find((entry) => entry.tools && entry.status !== "deprecated")?.name ??
        added.find((entry) => entry.tools)?.name;
      for (const entry of added) entry.is_default = entry.name === defaultName;
      if (asked.selected_models?.some((name) => !previews.some((entry) => entry.name === name))) {
        throw new Error("a selected Model was not discovered");
      }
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
      return {
        provider: provider.id,
        protocol: provider.protocol,
        models: added,
        default_model: defaultName,
      } as T;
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
        discovery_mode: "catalog",
      };
      state.providers = [...state.providers, provider];
      const previews = catalogPreview(state, asked.vendor).models;
      const models = previews.map((preview, index) =>
        storedModel(preview, `m-${provider.id}-${index}`, provider.id, false),
      );
      const defaultName =
        catalogPreview(state, asked.vendor).default_model ??
        models.find((entry) => entry.tools)?.name;
      for (const entry of models) entry.is_default = entry.name === defaultName;
      state.models = [
        ...state.models.map((known) =>
          known.is_default ? { ...known, is_default: false } : known,
        ),
        ...models,
      ];
      emit("neha.provider.added", { provider: provider.id });
      ensureInitialBot();
      return { provider, models, default_model: defaultName } as T;
    }
    case "provider_edit": {
      const asked = args as {
        provider: string;
        name?: string | null;
        enabled?: boolean | null;
        base_url?: string | null;
        protocol?: ProviderProtocol | null;
        metadata_vendor?: string | null;
        add_models?: ModelDeclaration[];
        remove_models?: string[];
      };
      state.providerEdits.push(asked as unknown as Record<string, unknown>);
      const index = state.providers.findIndex((known) => known.id === asked.provider);
      if (index === -1) throw new Error("no such Provider");
      const provider = { ...state.providers[index] } as Provider;
      if (asked.name !== undefined) {
        provider.name = asked.name === null || asked.name === "" ? undefined : asked.name.trim();
      }
      if (asked.enabled !== undefined && asked.enabled !== null) {
        provider.enabled = asked.enabled;
      }
      if (asked.base_url !== undefined && asked.base_url !== null) {
        provider.base_url = asked.base_url.trim();
      }
      if (asked.protocol !== undefined && asked.protocol !== null) {
        provider.protocol = asked.protocol;
      }
      if (asked.metadata_vendor !== undefined) {
        const vendor = asked.metadata_vendor?.trim() ?? "";
        provider.metadata_vendor = vendor === "" ? undefined : vendor;
      }
      const adds = asked.add_models ?? [];
      const removes = (asked.remove_models ?? []).map((name) => name.trim()).filter(Boolean);
      if (adds.length > 0 || removes.length > 0) {
        if (provider.vendor !== null) {
          throw new Error("a catalog Provider takes its Models from the catalog");
        }
      }
      const providerModels = state.models.filter((model) => model.provider === provider.id);
      const removed = new Set<string>();
      for (const name of removes) {
        const model = providerModels.find((known) => known.name === name);
        if (!model) throw new Error(`the Provider offers no Model named ${name}`);
        if (model.is_default) {
          throw new Error("the Space's default Model cannot be removed");
        }
        removed.add(name);
      }
      if (providerModels.length - removed.size === 0) {
        throw new Error("a Provider needs at least one Model");
      }
      const added: Model[] = [];
      for (const declaration of adds) {
        const name = declaration.name.trim();
        if (providerModels.some((known) => known.name === name && !removed.has(name))) {
          throw new Error(`the Provider already offers a Model named ${name}`);
        }
        if (added.some((known) => known.name === name)) {
          throw new Error(`the Model ${name} is declared twice`);
        }
        const preview = declaredModel(
          state,
          { ...declaration, name },
          provider.metadata_vendor ?? null,
          `m${state.models.length + added.length + 1}`,
          provider.id,
        );
        added.push(preview);
      }
      state.providers = state.providers.map((known, at) => (at === index ? provider : known));
      state.models = [
        ...state.models.filter(
          (known) => !removed.has(known.name) || known.provider !== provider.id,
        ),
        ...added,
      ];
      const models = state.models.filter((known) => known.provider === provider.id);
      if (adds.length > 0 || removes.length > 0) {
        emit("neha.provider.models_updated", {
          provider: provider.id,
          models: models.map((known) => ({ ...known })),
          default_model: models.find((known) => known.is_default)?.id ?? null,
        });
      }
      if (
        asked.name !== undefined ||
        (asked.enabled !== undefined && asked.enabled !== null) ||
        asked.base_url !== undefined ||
        asked.protocol !== undefined ||
        asked.metadata_vendor !== undefined
      ) {
        emit("neha.provider.updated", { provider: provider.id });
      }
      return {
        provider: provider.id,
        models,
        default_model: models.find((known) => known.is_default)?.id ?? null,
      } as T;
    }
    case "provider_test": {
      const asked = args as {
        provider?: string | null;
        base_url?: string | null;
        protocol?: ProviderProtocol | null;
        api_key?: string | null;
        metadata_vendor?: string | null;
      };
      state.providerTests.push(asked as unknown as Record<string, unknown>);
      if (state.providerTestResult) return state.providerTestResult as T;
      let names = state.discoveredModels.map((model) => model.name);
      if (asked.provider) {
        if (!state.providers.some((known) => known.id === asked.provider)) {
          throw new Error("no such Provider");
        }
        names = [
          ...state.models
            .filter((model) => model.provider === asked.provider)
            .map((model) => model.name),
          ...names,
        ];
      }
      names = [...new Set(names)];
      return {
        ok: true,
        latency_ms: 12,
        model_count: names.length,
        models: names,
      } as T;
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
    case "model_set_enabled": {
      const asked = args as { provider: string; models: string[]; enabled: boolean };
      state.modelSetEnableds.push(asked);
      if (!state.providers.some((known) => known.id === asked.provider)) {
        throw new Error("no such Provider");
      }
      const ids = [...new Set(asked.models)];
      if (ids.length === 0) throw new Error("a Model state change names at least one Model");
      for (const id of ids) {
        const known = state.models.find((model) => model.id === id);
        if (!known) throw new Error("no such Model");
        if (known.provider !== asked.provider) {
          throw new Error("every Model a state change names must belong to its Provider");
        }
      }
      const kept =
        asked.enabled === false
          ? ids.filter((id) => state.models.find((model) => model.id === id)?.is_default === true)
          : [];
      const changing = new Set(ids.filter((id) => !kept.includes(id)));
      state.models = state.models.map((known) => {
        if (!changing.has(known.id)) return known;
        const overrides = { ...known.overrides };
        if (asked.enabled) delete overrides.enabled;
        else overrides.enabled = false;
        const edited: Model = { ...known };
        if (Object.keys(overrides).length === 0) delete edited.overrides;
        else edited.overrides = overrides;
        return edited;
      });
      emit("neha.provider.models_updated", { provider: asked.provider });
      return {
        provider: asked.provider,
        models: state.models
          .filter((known) => known.provider === asked.provider)
          .map((known) => ({ ...known })),
        default_model: state.models.find((known) => known.is_default)?.id ?? null,
        kept_enabled: kept,
      } as T;
    }
    case "model_set": {
      const asked = args as ModelSet;
      state.modelSets.push(asked);
      const known = state.models.find((entry) => entry.id === asked.model);
      if (!known) throw new Error("no such Model");
      if (known.is_default && asked.overrides.tools === false) {
        throw new Error("the default Model cannot call tools");
      }
      const edited = withOverrides(known, asked.overrides);
      state.models = state.models.map((entry) => (entry.id === known.id ? edited : entry));
      emit("neha.provider.models_updated", { provider: known.provider });
      return {
        provider: known.provider,
        models: state.models.filter((entry) => entry.provider === known.provider),
      } as T;
    }
    case "model_reset": {
      const asked = args as { model: string; fields?: ModelOverrideField[] };
      state.modelResets.push(asked);
      const known = state.models.find((entry) => entry.id === asked.model);
      if (!known) throw new Error("no such Model");
      const fields = asked.fields ?? [];
      const cleared = (
        fields.length === 0 ? Object.keys(known.overrides ?? {}) : fields
      ) as ModelOverrideField[];
      const edited: Model = { ...known, overrides: { ...known.overrides } };
      for (const field of cleared) {
        resetField(state, edited, field);
        delete edited.overrides?.[field];
      }
      if (Object.values(edited.overrides ?? {}).every((value) => value == null)) {
        delete edited.overrides;
      }
      state.models = state.models.map((entry) => (entry.id === known.id ? edited : entry));
      emit("neha.provider.models_updated", { provider: known.provider });
      return {
        provider: known.provider,
        models: state.models.filter((entry) => entry.provider === known.provider),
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

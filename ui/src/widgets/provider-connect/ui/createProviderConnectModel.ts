// The Provider connection form's state and behavior: the chosen catalog or
// custom endpoint, the secret and draft fields, the live Model discovery and
// curation, connection tests, and the submit mapping. The form's views render
// what this model exposes; the thin shell owns only the element order.
import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  onCleanup,
  untrack,
} from "solid-js";
import type {
  CatalogVendor,
  ModelOverrides,
  PreviewModel,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTestResult,
  ThinkingLevel,
} from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import {
  vendorDocUrl as catalogVendorDocUrl,
  deprecated,
  normalizeVendorTerm,
  popularVendorLimit,
  popularVendorOrder,
  protocolServesSpeech,
  vendorDisplayName,
  vendorMatchedAlias,
  vendorMatchesQuery,
} from "@/shared/lib/domain";
import { messageFor, providerWriteError } from "@/shared/lib/errors";
import { isVoiceOnlyModel, providerSourceName } from "@/shared/lib/models";
import type { ProviderConnectFormProps } from "./arguments";
import { curatePreviewModels, isPreferredDefault, rankPreviewModels } from "./modelCuration";

// How much thought a Model can give, cheapest first.
export const LEVELS: ThinkingLevel[] = ["off", "minimal", "low", "medium", "high", "max"];

function safeDocUrl(value: string | null | undefined): string | null {
  if (!value) return null;
  try {
    const parsed = new URL(value);
    return parsed.protocol === "https:" ? parsed.toString() : null;
  } catch {
    return null;
  }
}

// Only show a model search box once the discovered list grows past a single glance.
export const MODEL_SEARCH_THRESHOLD = 10;

// A directory this small fits on one screen, so its expanded list stays the
// whole directory. A large catalog leads only with the familiar providers in
// order instead of dumping hundreds of A–Z entries under an empty search.
const EXTENDED_VENDOR_LIMIT = 24;

// Each domestic `-cn` endpoint replaces its overseas fallback in the Chinese
// expanded catalog, so the same Provider is not offered twice.
const CN_VENDOR_FALLBACKS: Readonly<Record<string, string>> = {
  "alibaba-cn": "alibaba",
  "moonshotai-cn": "moonshotai",
  "siliconflow-cn": "siliconflow",
  "minimax-cn": "minimax",
};

// Wait briefly after the reader stops typing before probing /models automatically.
const AUTO_PREVIEW_DELAY_MS = 450;

// A Settings directory lists every vendor it can reach; a long catalog scrolls
// rather than hiding entries the reader cannot search for by name.
const DIRECTORY_VENDOR_LIMIT = 60;

// One row the Settings directory draws: either a catalog vendor to connect or a
// Provider already in the Space to reveal.
export interface DirectoryRow {
  key: string;
  label: string;
  alias: string | null;
  /** The catalog vendor a new connection would use. */
  vendor: CatalogVendor | null;
  /** The Provider an already-added row reveals, when one exists. */
  provider: Provider | null;
  /** The vendor is already connected; a second instance stays possible. */
  connected: boolean;
}

function sortDiscoveredModels(
  models: PreviewModel[],
  defaultModel: string | null | undefined,
): PreviewModel[] {
  return [...models].sort((left, right) => {
    if (left.name === defaultModel && right.name !== defaultModel) return -1;
    if (right.name === defaultModel && left.name !== defaultModel) return 1;
    const leftDeprecated = deprecated(left) ? 1 : 0;
    const rightDeprecated = deprecated(right) ? 1 : 0;
    if (leftDeprecated !== rightDeprecated) return leftDeprecated - rightDeprecated;
    const leftDate = left.release_date ?? "";
    const rightDate = right.release_date ?? "";
    if (leftDate !== rightDate) return rightDate.localeCompare(leftDate);
    return 0;
  });
}

export type ConnectMode = "catalog" | "custom";

export function createProviderConnectModel(
  props: ProviderConnectFormProps,
  formRef: () => HTMLFormElement | undefined,
) {
  // A Settings directory lists the Space's own Providers, so its presence is
  // what marks that surface: the directory presentation, all-Model enablement,
  // and the reveal action all belong to it.
  const directoryMode = () => props.connectedProviders !== undefined;
  // A speech-only catalog vendor (Cartesia) can connect without a chat
  // default; it still belongs in a voice directory and in the metadata vendor
  // choices for a custom endpoint.
  const selectableVendors = () =>
    props.vendors.filter((entry) => entry.selectable || entry.supports_speech === true);
  // A voice connection shows only the vendors whose catalog entry states speech
  // support. A catalog that states the capability nowhere predates the field,
  // so the whole directory stays rather than leaving nothing to connect.
  const connectable = () => {
    const entries = selectableVendors();
    if (props.voiceOnly !== true) return entries;
    const stated = entries.filter((entry) => entry.supports_speech !== undefined);
    if (stated.length === 0) return entries;
    return stated.filter((entry) => entry.supports_speech === true);
  };
  const initialVendorId = () => {
    const id = props.initialVendor ?? "";
    if (id === "") return "";
    return connectable().some((entry) => entry.id === id) ? id : "";
  };
  const startsCustom = () => props.initialMode === "custom";

  // Until the User chooses, the catalog wins as soon as its read lands. A
  // choice already made is never taken back by a late catalog answer.
  const [chosenMode, setChosenMode] = createSignal<ConnectMode | null>(
    untrack(() => (startsCustom() ? "custom" : initialVendorId() === "" ? null : "catalog")),
  );
  const [vendor, setVendor] = createSignal(
    untrack(() => (startsCustom() ? "" : initialVendorId())),
  );
  const [vendorQuery, setVendorQuery] = createSignal("");
  const [browseAll, setBrowseAll] = createSignal(false);
  const [apiKey, setApiKey] = createSignal("");
  const [providerName, setProviderName] = createSignal("");
  const [catalogAdvanced, setCatalogAdvanced] = createSignal(false);
  const [catalogBaseUrl, setCatalogBaseUrl] = createSignal("");
  const [catalogProtocol, setCatalogProtocol] = createSignal("");
  const [thinking, setThinking] = createSignal("");
  const [curateOpen, setCurateOpen] = createSignal(false);
  const [customAdvanced, setCustomAdvanced] = createSignal(false);
  const [customBaseUrl, setCustomBaseUrl] = createSignal("");
  const [customProtocol, setCustomProtocolSignal] =
    createSignal<ProviderProtocol>("chat_completions");
  const [metadataVendor, setMetadataVendor] = createSignal("");
  const [manualOpen, setManualOpen] = createSignal(
    untrack(() => props.onPreviewProvider === undefined),
  );
  const [model, setModel] = createSignal("");
  const [contextLimit, setContextLimit] = createSignal<number | "">(128_000);
  const [maxOutput, setMaxOutput] = createSignal<number | "">(8_192);
  const [manualOverrides, setManualOverrides] = createSignal<ModelOverrides>({});
  const setCustomProtocol = (protocol: ProviderProtocol) => {
    setCustomProtocolSignal(protocol);
    // A manual speech override is invalid under a protocol without speech
    // endpoints; switching protocol drops it instead of sending an invalid
    // declaration.
    if (!protocolServesSpeech(protocol)) {
      setManualOverrides((current) => {
        if (current.speech == null) return current;
        const next = { ...current };
        delete next.speech;
        return next;
      });
    }
  };
  const [readsImages, setReadsImages] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [failed, setFailed] = createSignal(false);
  // Which field the current error belongs to. Only that control turns red; a
  // missing Model must not paint the API key as invalid.
  const [errorField, setErrorField] = createSignal<"api_key" | "base_url" | "model" | null>(null);
  const [discovery, setDiscovery] = createSignal<ProviderPreviewResult | null>(null);
  const [discoveryLoading, setDiscoveryLoading] = createSignal(false);
  const [discoveryError, setDiscoveryError] = createSignal<string | null>(null);
  const [testing, setTesting] = createSignal(false);
  const [testResult, setTestResult] = createSignal<ProviderTestResult | null>(null);
  const [discoveryQuery, setDiscoveryQuery] = createSignal("");
  const [picked, setPicked] = createSignal<Set<string>>(new Set());
  const [curatedDefault, setCuratedDefault] = createSignal<string | null>(null);

  // The previous step's controls are unmounted. Restore focus only after an
  // explicit navigation, never when a late catalog updates the form.
  function focusStep(name: string, fallback?: string) {
    queueMicrotask(() => {
      const target =
        formRef()?.elements.namedItem(name) ??
        (fallback && formRef()?.elements.namedItem(fallback));
      if (target instanceof HTMLElement) target.focus();
    });
  }

  const known = () => props.vendors.find((entry) => entry.id === vendor());
  const vendorDocUrl = () => {
    const entry = known();
    return entry ? safeDocUrl(catalogVendorDocUrl(entry, locale())) : null;
  };
  const displayVendorName = (entry: CatalogVendor) => vendorDisplayName(entry, locale());
  // A catalog the Space could not read (or that names nothing connectable) still
  // has to let a reader connect an endpoint by hand, exactly as the other
  // surfaces do. A directory whose voice filter merely left the list empty keeps
  // its empty state instead, because the catalog itself is readable.
  const catalogAvailable = () => selectableVendors().length > 0;
  const mode = () => {
    if (directoryMode() && catalogAvailable()) return chosenMode() ?? "catalog";
    return connectable().length > 0 ? (chosenMode() ?? "catalog") : "custom";
  };
  const isOnboardingQuick = () =>
    props.onboarding === true && mode() === "catalog" && known() === undefined && !browseAll();
  const showSubmit = () => mode() === "custom" || known() !== undefined;
  // The endpoint's own default may be a Model the curated starter set leaves
  // out, so the list keeps its natural recency order until the UI names the
  // active default below.
  const baseDiscoveredModels = createMemo(() =>
    sortDiscoveredModels(discovery()?.models ?? [], null),
  );
  const pickedNames = createMemo(() =>
    (discovery()?.models ?? []).map((entry) => entry.name).filter((name) => picked().has(name)),
  );
  const pickedModels = createMemo(() => {
    const names = new Set(pickedNames());
    return (discovery()?.models ?? []).filter((entry) => names.has(entry.name));
  });
  const speechOnlySelection = createMemo(() => {
    const selected = pickedModels();
    return (
      discovery() !== null &&
      selected.length > 0 &&
      selected.every((entry) => isVoiceOnlyModel(entry))
    );
  });
  const isCuratedSubset = () => {
    const total = discovery()?.models.length ?? 0;
    const count = pickedNames().length;
    return total > 0 && count > 0 && count < total;
  };
  const previewVendor = () => {
    const preview = discovery();
    if (!preview) return null;
    return preview.vendor ?? preview.metadata_vendor ?? (mode() === "catalog" ? vendor() : null);
  };
  const activeDefaultModel = createMemo(() => {
    const preview = discovery();
    if (!preview) return null;
    const vendorId = previewVendor();
    const curated = curatedDefault();
    if (curated && picked().has(curated)) {
      const matched = preview.models.find((entry) => entry.name === curated);
      if (matched?.tools && !isVoiceOnlyModel(matched)) return matched.name;
    }
    if (preview.default_model && picked().has(preview.default_model)) {
      const matched = preview.models.find((entry) => entry.name === preview.default_model);
      if (matched && !isVoiceOnlyModel(matched) && isPreferredDefault(matched, vendorId)) {
        return matched.name;
      }
    }
    const ranked = rankPreviewModels(
      preview.models.filter((entry) => picked().has(entry.name)),
      vendorId,
    );
    if (ranked.length > 0) return ranked[0]?.name ?? null;
    const ordered = baseDiscoveredModels();
    return (
      ordered.find(
        (entry) =>
          picked().has(entry.name) && entry.tools && !isVoiceOnlyModel(entry) && !deprecated(entry),
      )?.name ??
      ordered.find((entry) => picked().has(entry.name) && entry.tools && !isVoiceOnlyModel(entry))
        ?.name ??
      null
    );
  });
  // The expanded list leads with whichever Model the form would submit as the
  // default, not necessarily the endpoint's suggested one.
  const discoveredModels = createMemo(() =>
    sortDiscoveredModels(discovery()?.models ?? [], activeDefaultModel()),
  );
  const missingToolModel = () =>
    discovery() !== null &&
    pickedNames().length > 0 &&
    activeDefaultModel() === null &&
    !speechOnlySelection();
  const defaultCandidate = createMemo(() => {
    const preview = discovery();
    if (!preview) return null;
    const curated = curatedDefault();
    if (curated) return curated;
    const vendorId = previewVendor();
    if (preview.default_model) {
      const matched = preview.models.find((entry) => entry.name === preview.default_model);
      if (matched && isPreferredDefault(matched, vendorId)) return preview.default_model;
    }
    const ranked = rankPreviewModels(preview.models, vendorId);
    if (ranked.length > 0) return ranked[0]?.name ?? null;
    return (
      baseDiscoveredModels().find(
        (entry) => entry.tools && !isVoiceOnlyModel(entry) && !deprecated(entry),
      )?.name ??
      baseDiscoveredModels().find((entry) => entry.tools && !isVoiceOnlyModel(entry))?.name ??
      baseDiscoveredModels()[0]?.name ??
      null
    );
  });
  const onlyDefaultDisabled = () => {
    const candidate = defaultCandidate();
    return (
      (discovery()?.models.length ?? 0) <= 1 ||
      candidate === null ||
      (picked().size === 1 && picked().has(candidate))
    );
  };
  const submitDisabled = () =>
    props.busy ||
    missingToolModel() ||
    Boolean(discovery()?.suggested_base_url) ||
    (mode() === "catalog" &&
      (apiKey().trim() === "" ||
        (discovery() !== null &&
          (discovery()?.models.length ?? 0) > 0 &&
          pickedNames().length === 0)));
  // A manual entry accepts several identifiers separated by a comma or a line
  // break; the first one becomes the Provider's default Model.
  const manualNames = createMemo(() =>
    model()
      .split(/[,，\s]+/)
      .map((name) => name.trim())
      .filter((name, index, all) => name !== "" && all.indexOf(name) === index),
  );
  const filteredDiscovery = createMemo(() => {
    const needle = discoveryQuery().trim().toLowerCase();
    return discoveredModels().filter(
      (entry) =>
        entry.name.toLowerCase().includes(needle) ||
        (entry.display_name ?? "").toLowerCase().includes(needle),
    );
  });
  const hiddenSelectedCount = createMemo(() => {
    if (discoveryQuery().trim() === "") return 0;
    const visible = new Set(filteredDiscovery().map((entry) => entry.name));
    return pickedNames().filter((name) => !visible.has(name)).length;
  });
  const allFilteredPicked = createMemo(() => {
    const entries = filteredDiscovery();
    return entries.length > 0 && entries.every((entry) => picked().has(entry.name));
  });
  const popularVendors = createMemo(() => {
    const language = locale();
    const entries = connectable();
    // A small directory is its own shortlist: every vendor fits one screen, so
    // asking for a search first would only hide what the reader already sees.
    if (entries.length <= 12) {
      return [...entries].sort((left, right) => left.name.localeCompare(right.name));
    }
    const limit = popularVendorLimit(language);
    const byId = new Map(entries.map((entry) => [entry.id, entry]));
    const popular: CatalogVendor[] = [];
    for (const id of popularVendorOrder(language)) {
      const entry = byId.get(id);
      if (entry && !popular.some((known) => known.id === entry.id)) popular.push(entry);
      if (popular.length === limit) break;
    }
    // A directory that no longer lists enough of the familiar entries fills the
    // grid from its own order, so the shortlist never collapses to one card.
    if (popular.length < limit) {
      for (const entry of entries) {
        if (popular.length === limit) break;
        if (!popular.some((known) => known.id === entry.id)) popular.push(entry);
      }
    }
    return popular;
  });
  const allVendors = createMemo(() =>
    [...connectable()].sort((left, right) => left.name.localeCompare(right.name)),
  );
  // The expanded catalog leads with every familiar vendor in the locale's
  // popular order. A small directory stays whole, with the remaining entries
  // after them in catalog order; a large one never dumps its long tail.
  const extendedVendors = createMemo(() => {
    const language = locale();
    const entries = connectable();
    const order = popularVendorOrder(language);
    const rank = new Map(order.map((id, index) => [id, index]));
    const listed = entries
      .filter((entry) => rank.has(entry.id))
      .sort(
        (left, right) => (rank.get(left.id) ?? order.length) - (rank.get(right.id) ?? order.length),
      );
    let shown: CatalogVendor[];
    if (entries.length > EXTENDED_VENDOR_LIMIT) {
      // A catalog without any familiar id still shows one bounded page rather
      // than an empty grid; the search reaches everything else.
      shown =
        listed.length > 0
          ? listed
          : [...entries]
              .sort((left, right) => left.name.localeCompare(right.name))
              .slice(0, EXTENDED_VENDOR_LIMIT);
    } else {
      const listedIds = new Set(listed.map((entry) => entry.id));
      shown = [
        ...listed,
        ...entries
          .filter((entry) => !listedIds.has(entry.id))
          .sort((left, right) => left.name.localeCompare(right.name)),
      ];
    }
    if (language !== "zh-CN") return shown;
    const ids = new Set(entries.map((entry) => entry.id));
    const hidden = new Set<string>();
    for (const [cnId, fallbackId] of Object.entries(CN_VENDOR_FALLBACKS)) {
      if (ids.has(cnId)) hidden.add(fallbackId);
    }
    return hidden.size === 0 ? shown : shown.filter((entry) => !hidden.has(entry.id));
  });
  const remainingVendorCount = createMemo(() => connectable().length - extendedVendors().length);
  const filteredVendors = createMemo(() => {
    const needle = vendorQuery().trim();
    if (needle === "") return [];
    const language = locale();
    const order = popularVendorOrder(language);
    const rank = new Map(order.map((id, index) => [id, index]));
    return connectable()
      .filter((entry) => vendorMatchesQuery(entry, needle, language))
      .sort((left, right) => {
        const leftRank = rank.get(left.id) ?? order.length;
        const rightRank = rank.get(right.id) ?? order.length;
        if (leftRank !== rightRank) return leftRank - rightRank;
        return left.name.localeCompare(right.name);
      });
  });
  const connectedProviders = () => props.connectedProviders ?? [];
  // Locating an already-added Provider needs the surface's reveal action. A
  // directory without one is a plain catalog: its rows add a connection, which
  // is what keeps a second endpoint on the same vendor legitimate.
  const locatable = () => (props.onShowProvider === undefined ? [] : connectedProviders());
  const connectedProvider = (vendorId: string) =>
    locatable().find((provider) => provider.vendor === vendorId);
  const connectedName = (provider: Provider) =>
    providerSourceName(provider, props.vendors, connectedProviders());
  const connectedMatchesQuery = (provider: Provider, query: string) => {
    const parts = query
      .split(/\s+/)
      .map(normalizeVendorTerm)
      .filter((part) => part !== "");
    if (parts.length === 0) return false;
    const folded = normalizeVendorTerm(connectedName(provider));
    return parts.every((part) => folded.includes(part));
  };
  // Lead with common vendors, then sort by localized name. Search includes
  // the full catalog, even entries beyond the initial list.
  const directoryOrder = createMemo(() => {
    const language = locale();
    const order = popularVendorOrder(language);
    const rank = new Map(order.map((id, index) => [id, index]));
    return [...connectable()].sort((left, right) => {
      const leftRank = rank.get(left.id) ?? order.length;
      const rightRank = rank.get(right.id) ?? order.length;
      if (leftRank !== rightRank) return leftRank - rightRank;
      return vendorDisplayName(left, language).localeCompare(vendorDisplayName(right, language));
    });
  });
  const directoryRows = createMemo<DirectoryRow[]>(() => {
    const needle = vendorQuery().trim();
    const language = locale();
    const entries = directoryOrder();
    if (needle === "") {
      return entries
        .filter((entry) => connectedProvider(entry.id) === undefined)
        .slice(0, DIRECTORY_VENDOR_LIMIT)
        .map((entry) => ({
          key: `vendor:${entry.id}`,
          label: vendorDisplayName(entry, language),
          alias: null,
          vendor: entry,
          provider: null,
          connected: false,
        }));
    }
    // An already-added Provider is one row that locates it and, beside it,
    // offers another account on the same vendor. The vendor therefore appears
    // once: through its connected Provider when there is one, and as a plain
    // connect row otherwise.
    const rows: DirectoryRow[] = [];
    for (const provider of locatable()) {
      const entry = entries.find((candidate) => candidate.id === provider.vendor);
      if (props.voiceOnly && !entry) continue;
      const vendorHit = entry !== undefined && vendorMatchesQuery(entry, needle, language);
      if (!vendorHit && !connectedMatchesQuery(provider, needle)) continue;
      rows.push({
        key: `provider:${provider.id}`,
        label: connectedName(provider),
        alias: entry === undefined ? null : vendorMatchedAlias(entry, needle, language),
        // The attach action needs the catalog vendor a second connection would
        // use; a custom endpoint has none, so that Provider only locates.
        vendor: entry ?? null,
        provider,
        connected: true,
      });
    }
    const located = new Set(
      locatable().flatMap((provider) => (provider.vendor === null ? [] : [provider.vendor])),
    );
    for (const entry of entries) {
      if (located.has(entry.id)) continue;
      if (!vendorMatchesQuery(entry, needle, language)) continue;
      rows.push({
        key: `vendor:${entry.id}`,
        label: vendorDisplayName(entry, language),
        alias: vendorMatchedAlias(entry, needle, language),
        vendor: entry,
        provider: null,
        connected: false,
      });
    }
    return rows;
  });
  const directoryRemaining = createMemo(() => {
    if (vendorQuery().trim() !== "") return 0;
    const available = directoryOrder().filter(
      (entry) => connectedProvider(entry.id) === undefined,
    ).length;
    return Math.max(0, available - DIRECTORY_VENDOR_LIMIT);
  });
  const officialVendor = createMemo(() => {
    const address = customBaseUrl().trim().replace(/\/+$/, "");
    if (address === "") return undefined;
    return selectableVendors().find((entry) => entry.api?.replace(/\/+$/, "") === address);
  });
  const officialHint = createMemo(() => {
    const entry = officialVendor();
    return entry && entry.id !== metadataVendor() ? entry : undefined;
  });
  const submitText = () => {
    if (isCuratedSubset()) {
      return t("settings.models.preview.connectEnabled", { count: pickedNames().length });
    }
    return props.submitLabel;
  };

  let discoveryRequest = 0;
  let testRequest = 0;
  let autoPreviewTimer: ReturnType<typeof setTimeout> | undefined;
  let settledPreviewKey: string | null = null;
  function clearAutoPreviewTimer() {
    if (autoPreviewTimer !== undefined) {
      clearTimeout(autoPreviewTimer);
      autoPreviewTimer = undefined;
    }
  }
  function currentAutoPreviewKey(): string {
    return `${mode()}|${vendor()}|${catalogProtocol()}|${apiKey().trim()}`;
  }
  onCleanup(() => {
    clearAutoPreviewTimer();
    discoveryRequest += 1;
    testRequest += 1;
  });

  // A parent that moves the form to a new starting choice owns that one
  // transition. The draft-clearing effect below must not undo the vendor it
  // just selected.
  let applyingInitial = false;

  function clearApiKey() {
    setApiKey("");
  }

  // A refreshed directory can remove the chosen vendor or the last catalog
  // entry. Neither a key nor an override may cross that change into a custom
  // endpoint. A custom form the User already chose keeps its own draft.
  createEffect(
    () => ({
      mode: mode(),
      vendor: vendor(),
      listed: connectable().some((entry) => entry.id === vendor()),
    }),
    (state, previous) => {
      if (previous === undefined) return;
      const modeChanged = state.mode !== previous.mode;
      const vendorRemoved =
        state.mode === "catalog" && previous.mode === "catalog" && previous.listed && !state.listed;
      if (applyingInitial || (!modeChanged && !vendorRemoved)) return;
      clearApiKey();
      setVendor("");
      invalidateDiscovery();
      setError(null);
      setErrorField(null);
      setFailed(false);
      if (modeChanged) clearCatalog();
      else clearCatalogOverrides();
    },
  );

  // A surface may hand the form a different starting choice without
  // remounting it. Follow that request, but never let it replace a draft the
  // reader has not saved: only a prop change of its own can move the form.
  createEffect(
    () => ({
      initialVendor: props.initialVendor ?? "",
      initialMode: props.initialMode,
      busy: props.busy,
      mode: mode(),
      listed: connectable(),
    }),
    (state, previous) => {
      if (previous === undefined || state.busy) return;
      if (
        state.initialVendor === previous.initialVendor &&
        state.initialMode === previous.initialMode
      ) {
        return;
      }
      applyingInitial = true;
      queueMicrotask(() => {
        applyingInitial = false;
      });
      if (state.initialMode !== previous.initialMode) {
        if (state.initialMode === "custom" && state.mode !== "custom") {
          setChosenMode("custom");
          clearApiKey();
          invalidateDiscovery();
          setError(null);
          setErrorField(null);
          setFailed(false);
        } else if (state.initialMode === "catalog" && state.mode !== "catalog") {
          setChosenMode("catalog");
          clearApiKey();
          invalidateDiscovery();
          setError(null);
          setErrorField(null);
          setFailed(false);
          clearCatalog();
        }
      }
      if (state.initialVendor !== previous.initialVendor) {
        if (state.initialVendor === "") {
          // The parent cleared its request: return to a fresh Provider choice
          // with no vendor, key, or custom address carried over.
          setChosenMode(state.initialMode ?? "catalog");
          setVendor("");
          setVendorQuery("");
          clearApiKey();
          invalidateDiscovery();
          clearCatalogOverrides();
          setError(null);
          setErrorField(null);
          setFailed(false);
        } else {
          const entry = state.listed.find((known) => known.id === state.initialVendor);
          if (entry !== undefined) {
            setChosenMode("catalog");
            setVendor(entry.id);
            setVendorQuery("");
            clearApiKey();
            invalidateDiscovery();
            clearCatalogOverrides();
            setError(null);
            setErrorField(null);
            setFailed(false);
          }
        }
      }
    },
  );

  function clearCatalogOverrides() {
    setCatalogBaseUrl("");
    setCatalogProtocol("");
    setThinking("");
  }

  function clearCatalog() {
    setVendor("");
    setVendorQuery("");
    clearCatalogOverrides();
    setCatalogAdvanced(false);
    invalidateDiscovery();
  }

  // The first keystroke in the custom form is a choice: a catalog answer that
  // lands after it must not replace the form or drop what was typed into it.
  function touchCustom() {
    setChosenMode("custom");
  }

  function chooseMode(next: ConnectMode) {
    if (props.busy || next === mode()) return;
    setChosenMode(next);
    // Neither mode lends its key to the other, and an error belongs to the
    // fields that were being answered.
    clearApiKey();
    invalidateDiscovery();
    setError(null);
    setErrorField(null);
    setFailed(false);
    if (next === "catalog") clearCatalog();
    if (props.onboarding) focusStep(next === "custom" ? "base_url" : "custom_endpoint");
    else if (directoryMode()) focusStep(next === "custom" ? "base_url" : "vendor_search");
  }

  function pickVendor(entry: CatalogVendor) {
    if (props.busy) return;
    setVendor(entry.id);
    setVendorQuery("");
    setBrowseAll(false);
    clearApiKey();
    invalidateDiscovery();
    clearCatalogOverrides();
    setError(null);
    setErrorField(null);
    setFailed(false);
    focusStep("api_key");
  }

  // A directory row either opens a vendor's key step or reveals the Provider
  // the Space already holds. Revealing never connects a second account, so the
  // reader lands on the settings that hold the one they meant.
  function activateDirectoryRow(row: DirectoryRow) {
    if (props.busy) return;
    if (row.provider !== null) {
      props.onShowProvider?.(row.provider.id);
      return;
    }
    if (row.vendor !== null) pickVendor(row.vendor);
  }

  function changeVendor() {
    if (props.busy) return;
    const previous = vendor();
    setVendor("");
    setBrowseAll(false);
    clearApiKey();
    invalidateDiscovery();
    clearCatalogOverrides();
    setError(null);
    setErrorField(null);
    setFailed(false);
    if (props.onboarding) focusStep(`vendor:${previous}`, "more_providers");
    else focusStep("vendor_search");
  }

  function browseVendors(all: boolean) {
    setBrowseAll(all);
    setVendorQuery("");
    focusStep(props.onboarding && !all ? "more_providers" : "vendor_search");
  }

  function invalidateTest() {
    testRequest += 1;
    setTesting(false);
    setTestResult(null);
  }

  function invalidateDiscovery() {
    invalidateTest();
    clearAutoPreviewTimer();
    settledPreviewKey = null;
    discoveryRequest += 1;
    setDiscovery(null);
    setDiscoveryLoading(false);
    setDiscoveryError(null);
    setDiscoveryQuery("");
    setPicked(new Set<string>());
    setCuratedDefault(null);
    setCurateOpen(false);
  }

  function cancel() {
    clearApiKey();
    clearCatalog();
    setError(null);
    setErrorField(null);
    setFailed(false);
    // First run's Cancel chooses the other way to connect. Settings supplies
    // an onCancel that closes its add form instead.
    setChosenMode("custom");
    props.onCancel?.();
  }

  function applyPreview(
    preview: ProviderPreviewResult,
    previewVendorId: string | null,
    openCurator?: boolean,
  ) {
    // A Settings directory enables what the connection discovers. Curating a
    // starter subset is the other surfaces' job, and a second copy of that
    // rule here would silently leave Models paused.
    if (directoryMode()) {
      setDiscovery(preview);
      setCuratedDefault(null);
      setPicked(new Set(preview.models.map((entry) => entry.name)));
      if (openCurator !== undefined) setCurateOpen(false);
      setDiscoveryLoading(false);
      setDiscoveryError(null);
      return;
    }
    const curation = curatePreviewModels(preview.models, preview.default_model, previewVendorId);
    setDiscovery(preview);
    setCuratedDefault(curation.curated ? curation.defaultModel : null);
    setPicked(new Set(curation.selected));
    if (openCurator !== undefined) setCurateOpen(openCurator);
    setDiscoveryLoading(false);
    setDiscoveryError(null);
  }

  async function runDiscovery(options: { automatic: boolean }) {
    if (props.busy || !props.onPreviewProvider) return;
    clearAutoPreviewTimer();
    const current = mode();
    if (current === "catalog") {
      const currentVendor = vendor();
      if (currentVendor === "" || apiKey().trim() === "") {
        if (!options.automatic) {
          setFailed(false);
          setErrorField("api_key");
          setError(t("settings.providers.connect.required"));
        }
        return;
      }
      settledPreviewKey = currentAutoPreviewKey();
      const overrideBase = catalogBaseUrl().trim();
      const request = ++discoveryRequest;
      if (!options.automatic) {
        setError(null);
        setErrorField(null);
        setFailed(false);
      }
      setDiscoveryError(null);
      setDiscoveryLoading(true);
      setDiscovery(null);
      setPicked(new Set<string>());
      setCuratedDefault(null);
      setDiscoveryQuery("");
      setCurateOpen(false);
      let preview: ProviderPreviewResult;
      try {
        preview = await props.onPreviewProvider({
          vendor: currentVendor,
          ...(overrideBase !== "" ? { baseUrl: overrideBase } : {}),
          ...(catalogProtocol() !== "" ? { protocol: catalogProtocol() as ProviderProtocol } : {}),
          apiKey: apiKey(),
        });
      } catch (reason) {
        if (request !== discoveryRequest) return;
        setDiscoveryLoading(false);
        setDiscoveryError(messageFor(providerWriteError(reason)));
        return;
      }
      if (request !== discoveryRequest) return;
      applyPreview(preview, preview.vendor ?? currentVendor, false);
      return;
    }

    if (customBaseUrl().trim() === "" || apiKey().trim() === "") {
      if (!options.automatic) {
        setFailed(false);
        setErrorField(customBaseUrl().trim() === "" ? "base_url" : "api_key");
        setError(t("settings.models.preview.required"));
      }
      return;
    }
    const request = ++discoveryRequest;
    if (!options.automatic) {
      setError(null);
      setErrorField(null);
      setFailed(false);
    }
    setDiscoveryError(null);
    setDiscoveryLoading(true);
    setDiscovery(null);
    setPicked(new Set<string>());
    setCuratedDefault(null);
    setDiscoveryQuery("");
    let preview: ProviderPreviewResult;
    try {
      preview = await props.onPreviewProvider({
        baseUrl: customBaseUrl().trim(),
        apiKey: apiKey(),
        protocol: customProtocol(),
        metadataVendor: metadataVendor() === "" ? null : metadataVendor(),
      });
    } catch (reason) {
      if (request !== discoveryRequest) return;
      setDiscoveryLoading(false);
      setDiscoveryError(messageFor(providerWriteError(reason)));
      setManualOpen(true);
      return;
    }
    if (request !== discoveryRequest) return;
    applyPreview(
      preview,
      preview.metadata_vendor ?? (metadataVendor() === "" ? null : metadataVendor()),
      !options.automatic,
    );
    // An endpoint without /models leaves the manual Model path as the way
    // forward, so it opens where the reader is looking.
    if (preview.models.length === 0) setManualOpen(true);
  }

  // Automatic debounced discovery runs only against a trusted catalog vendor's
  // preset address, never while typing a custom or overridden base URL (which
  // would send the API key to a half-typed hostname).
  createEffect(
    () => ({
      currentMode: mode(),
      currentVendor: vendor(),
      key: apiKey().trim(),
      overrideBase: catalogBaseUrl().trim(),
      overrideProtocol: catalogProtocol(),
      hasPreview: props.onPreviewProvider !== undefined,
      busy: props.busy,
    }),
    (state) => {
      clearAutoPreviewTimer();
      if (state.busy || !state.hasPreview) return;
      const eligible =
        state.currentMode === "catalog" &&
        state.currentVendor !== "" &&
        state.overrideBase === "" &&
        state.key.length >= 8;
      if (!eligible) return;
      const previewKey = `${state.currentMode}|${state.currentVendor}|${state.overrideProtocol}|${state.key}`;
      if (settledPreviewKey === previewKey) return;
      autoPreviewTimer = setTimeout(() => {
        autoPreviewTimer = undefined;
        void runDiscovery({ automatic: true });
      }, AUTO_PREVIEW_DELAY_MS);
      return () => clearAutoPreviewTimer();
    },
  );

  function requireTestAddress() {
    const catalog = mode() === "catalog";
    if (catalog) setCatalogAdvanced(true);
    setFailed(false);
    setTestResult(null);
    setErrorField("base_url");
    setError(t("settings.providers.test.addressRequired"));
    focusStep(catalog ? "connect_base_url" : "base_url");
  }

  function editAddress(value: string) {
    if (mode() === "catalog") setCatalogBaseUrl(value);
    else {
      touchCustom();
      setCustomBaseUrl(value);
    }
    if (errorField() === "base_url" && value.trim() !== "") {
      setErrorField(null);
      setError(null);
    }
    invalidateDiscovery();
  }

  // Probes the draft without saving anything. A failed probe keeps every
  // field, including the key the reader typed.
  async function testConnection() {
    if (props.busy || !props.onTestProvider) return;
    const catalog = mode() === "catalog";
    const entry = catalog ? known() : undefined;
    if (catalog && !entry) return;
    const baseUrl = entry ? catalogBaseUrl().trim() || entry.api : customBaseUrl().trim();
    if (!baseUrl) return requireTestAddress();
    const request = ++testRequest;
    setError(null);
    setErrorField(null);
    setFailed(false);
    setTestResult(null);
    setTesting(true);
    try {
      const result = await props.onTestProvider({
        baseUrl,
        apiKey: apiKey(),
        protocol: entry
          ? ((catalogProtocol() || entry.protocol) as ProviderProtocol)
          : customProtocol(),
        ...(!catalog && { model: manualNames()[0] }),
      });
      if (request === testRequest) setTestResult(result);
    } catch (reason) {
      if (request !== testRequest) return;
      setError(messageFor(providerWriteError(reason)));
      if (!catalog) setErrorField("base_url");
    } finally {
      if (request === testRequest) setTesting(false);
    }
  }

  function togglePicked(name: string, checked: boolean) {
    setPicked((current) => {
      const next = new Set(current);
      if (checked) next.add(name);
      else next.delete(name);
      return next;
    });
  }

  function selectAllFiltered() {
    setPicked((current) => {
      const next = new Set(current);
      for (const entry of filteredDiscovery()) next.add(entry.name);
      return next;
    });
  }

  function keepOnlyDefaultModel() {
    const candidate = defaultCandidate();
    if (candidate) setPicked(new Set([candidate]));
  }

  async function connect(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy || missingToolModel() || discovery()?.suggested_base_url) return;
    // Submitting immediately cancels any pending or in-flight preview so fast
    // paste + Enter never waits and a failed submit never wipes selections.
    clearAutoPreviewTimer();
    settledPreviewKey = currentAutoPreviewKey();
    discoveryRequest += 1;
    const current = mode();
    const chosenModels = pickedNames();
    // The Settings directory always enables everything it discovered, so it
    // never states a subset: an empty `enabled_models` is the backend's own
    // "every Model stays enabled".
    const curated = !directoryMode() && isCuratedSubset();
    const defaultChoice = speechOnlySelection() ? null : activeDefaultModel();
    if (current === "catalog") {
      if (vendor() === "" || !connectable().some((entry) => entry.id === vendor())) {
        setFailed(false);
        setErrorField(null);
        setError(t("settings.providers.connect.required"));
        return;
      }
      if (apiKey().trim() === "") {
        setFailed(false);
        setErrorField("api_key");
        setError(t("settings.providers.connect.required"));
        return;
      }
    } else if (customBaseUrl().trim() === "") {
      setFailed(false);
      setErrorField("base_url");
      setError(t("setup.provider.required"));
      return;
    } else if (apiKey().trim() === "") {
      setFailed(false);
      setErrorField("api_key");
      setError(t("setup.provider.required"));
      return;
    } else if (chosenModels.length === 0 && manualNames().length === 0) {
      setFailed(false);
      setErrorField("model");
      setError(t("setup.provider.required"));
      return;
    }
    setError(null);
    setErrorField(null);
    setFailed(false);
    const done =
      current === "catalog"
        ? await props.onConnect({
            vendor: vendor(),
            apiKey: apiKey(),
            baseUrl: catalogBaseUrl().trim() !== "" ? catalogBaseUrl().trim() : null,
            protocol: catalogProtocol() !== "" ? (catalogProtocol() as ProviderProtocol) : null,
            thinking: thinking() !== "" ? (thinking() as ThinkingLevel) : null,
            name: providerName().trim() === "" ? undefined : providerName().trim(),
            discover: true,
            ...(curated ? { enabledModels: chosenModels } : {}),
            ...(defaultChoice !== null ? { defaultModel: defaultChoice } : {}),
          })
        : await props.onProvider({
            baseUrl: customBaseUrl().trim(),
            apiKey: apiKey(),
            protocol: customProtocol(),
            metadataVendor: metadataVendor() === "" ? null : metadataVendor(),
            name: providerName().trim() === "" ? undefined : providerName().trim(),
            model: defaultChoice ?? chosenModels[0] ?? manualNames()[0] ?? "",
            overrides: manualOverrides(),
            ...(chosenModels.length > 0
              ? {
                  discover: true,
                  ...(curated ? { enabledModels: chosenModels } : {}),
                  ...(defaultChoice !== null ? { defaultModel: defaultChoice } : {}),
                }
              : manualNames().length > 1
                ? { models: manualNames() }
                : {}),
          });
    if (!done) {
      // The key is never shown again, so a failed attempt keeps what the
      // reader typed to correct; success is what spends it. When the surface
      // above already knows the Space's refusal, its words beat the generic
      // sentence the form would otherwise repeat.
      setFailed(true);
      setErrorField(null);
      setError(props.failure ?? t("settings.providers.connect.invalid"));
      return;
    }
    clearApiKey();
    setProviderName("");
    if (current === "catalog") {
      setCatalogBaseUrl("");
      clearCatalog();
    } else {
      invalidateDiscovery();
      setModel("");
      setManualOverrides({});
      setReadsImages(false);
    }
  }
  const addressId = createUniqueId();
  const showAddressError = () =>
    errorField() === "base_url" && (mode() === "custom" || catalogAdvanced());

  return {
    props,
    connectable,
    known,
    vendorDocUrl,
    displayVendorName,
    mode,
    isOnboardingQuick,
    showSubmit,
    pickedNames,
    isCuratedSubset,
    activeDefaultModel,
    speechOnlySelection,
    missingToolModel,
    defaultCandidate,
    onlyDefaultDisabled,
    submitDisabled,
    manualNames,
    filteredDiscovery,
    hiddenSelectedCount,
    allFilteredPicked,
    popularVendors,
    allVendors,
    extendedVendors,
    remainingVendorCount,
    filteredVendors,
    directoryMode,
    directoryRows,
    directoryRemaining,
    officialVendor,
    officialHint,
    submitText,
    addressId,
    showAddressError,
    chosenMode,
    setChosenMode,
    vendor,
    setVendor,
    vendorQuery,
    setVendorQuery,
    browseAll,
    setBrowseAll,
    apiKey,
    setApiKey,
    providerName,
    setProviderName,
    catalogAdvanced,
    setCatalogAdvanced,
    catalogBaseUrl,
    setCatalogBaseUrl,
    catalogProtocol,
    setCatalogProtocol,
    thinking,
    setThinking,
    curateOpen,
    setCurateOpen,
    customAdvanced,
    setCustomAdvanced,
    customBaseUrl,
    setCustomBaseUrl,
    customProtocol,
    setCustomProtocol,
    metadataVendor,
    setMetadataVendor,
    manualOpen,
    setManualOpen,
    model,
    setModel,
    contextLimit,
    setContextLimit,
    maxOutput,
    setMaxOutput,
    manualOverrides,
    setManualOverrides,
    readsImages,
    setReadsImages,
    error,
    setError,
    failed,
    setFailed,
    errorField,
    setErrorField,
    discovery,
    setDiscovery,
    discoveryLoading,
    setDiscoveryLoading,
    discoveryError,
    setDiscoveryError,
    testing,
    setTesting,
    testResult,
    setTestResult,
    discoveryQuery,
    setDiscoveryQuery,
    picked,
    setPicked,
    curatedDefault,
    setCuratedDefault,
    clearApiKey,
    clearCatalogOverrides,
    clearCatalog,
    touchCustom,
    chooseMode,
    pickVendor,
    changeVendor,
    browseVendors,
    activateDirectoryRow,
    invalidateTest,
    invalidateDiscovery,
    cancel,
    runDiscovery,
    editAddress,
    testConnection,
    togglePicked,
    selectAllFiltered,
    keepOnlyDefaultModel,
    connect,
  };
}

export type ProviderConnectModel = ReturnType<typeof createProviderConnectModel>;

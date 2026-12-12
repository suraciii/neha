import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
} from "solid-js";
import type {
  CatalogPreview,
  CatalogVendor,
  CommandArgs,
  ModelDeclaration,
  ModelOverrides,
  PreviewModel,
  ProviderAdd,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTestResult,
  ThinkingLevel,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { deprecated, metadataUnavailable } from "@/shared/lib/domain";
import { messageFor, providerWriteError } from "@/shared/lib/errors";
import { providerTestMessage } from "@/shared/lib/providerTest";
import Icon from "@/shared/ui/Icon";
import ProviderMark from "@/shared/ui/ProviderMark";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import VendorPicker from "@/shared/ui/VendorPicker";
import "./ProviderConnectForm.css";

// How much thought a Model can give, cheapest first.
const LEVELS: ThinkingLevel[] = ["off", "minimal", "low", "medium", "high", "max"];

// The Providers a reader is most likely to connect, in the order the catalog
// grid shows them. Every leading entry is selectable in the embedded catalog,
// so real directories never fall back to arbitrary alphabetical entries.
export const POPULAR_VENDOR_ORDER = [
  "openai",
  "anthropic",
  "deepseek",
  "siliconflow",
  "alibaba",
  "moonshotai",
  "zhipuai",
  "volcengine",
  "fireworks-ai",
  "minimax",
  "openrouter",
  "google",
  "xai",
  "groq",
  "mistral",
];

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
const MODEL_SEARCH_THRESHOLD = 10;

// Wait briefly after the reader stops typing before probing /models automatically.
const AUTO_PREVIEW_DELAY_MS = 450;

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

export interface ProviderPreviewInput {
  vendor?: string;
  baseUrl?: string;
  apiKey: string;
  protocol?: ProviderProtocol | null;
  metadataVendor?: string | null;
}

export interface ProviderConnectInput {
  vendor: string;
  apiKey: string;
  baseUrl: string | null;
  protocol: ProviderProtocol | null;
  thinking: ThinkingLevel | null;
  name?: string;
  personal?: boolean;
  /** Ask the vendor's live `/models` endpoint (defaults to true in the UI). */
  discover?: boolean;
  /** Curated subset of Models to keep enabled; others are recorded disabled. */
  enabledModels?: string[];
  defaultModel?: string | null;
}

export function vendorConnectArguments(
  input: ProviderConnectInput,
): CommandArgs<"provider_connect"> {
  const args: CommandArgs<"provider_connect"> = {
    vendor: input.vendor,
    api_key: input.apiKey,
    discover: input.discover ?? true,
  };
  if (input.baseUrl) args.base_url = input.baseUrl;
  if (input.protocol) args.protocol = input.protocol;
  if (!input.personal && input.thinking) args.thinking = input.thinking;
  if (input.name && input.name.trim() !== "") args.name = input.name.trim();
  if (input.personal) args.personal = true;
  if (input.enabledModels && input.enabledModels.length > 0) {
    args.enabled_models = input.enabledModels;
  }
  if (!input.personal && input.defaultModel) {
    args.default_model = input.defaultModel;
  }
  return args;
}

export interface CustomProviderInput {
  baseUrl: string;
  apiKey: string;
  protocol: ProviderProtocol;
  metadataVendor: string | null;
  name?: string;
  // A manual Model keeps its name and only the fields the Admin changed.
  model: string;
  // A manual entry may name several Models at once; the first is the default.
  models?: string[];
  overrides?: ModelOverrides;
  // Live discovery connects all discovered Models, optionally keeping only a
  // named subset enabled while recording the rest as disabled.
  discover?: boolean;
  enabledModels?: string[];
  defaultModel?: string | null;
  // Legacy subset filter that imports only the chosen names.
  selectedModels?: string[];
  personal?: boolean;
}

// Settings and first run send the same sparse connection shape. Keeping the
// mapping here prevents either surface from turning an untouched manual field
// into an explicit override.
export function customProviderArguments(input: CustomProviderInput): ProviderAdd {
  const args: ProviderAdd = {
    protocol: input.protocol,
    base_url: input.baseUrl,
    api_key: input.apiKey,
    models: [],
  };
  if (input.personal) args.personal = true;
  if (input.name && input.name.trim() !== "") args.name = input.name.trim();
  if (input.metadataVendor) args.metadata_vendor = input.metadataVendor;
  if (input.discover) {
    args.discover = true;
    if (input.enabledModels && input.enabledModels.length > 0) {
      args.enabled_models = input.enabledModels;
    } else if (input.selectedModels && input.selectedModels.length > 0) {
      args.selected_models = input.selectedModels;
    }
    if (!input.personal && input.defaultModel) args.default_model = input.defaultModel;
    return args;
  }
  if (input.selectedModels && input.selectedModels.length > 0) {
    args.discover = true;
    args.selected_models = input.selectedModels;
    return args;
  }
  const overrides = input.overrides ?? {};
  const names = input.models && input.models.length > 0 ? input.models : [input.model];
  args.declarations = names.map((name) => {
    const declaration: ModelDeclaration = { name };
    if (Object.values(overrides).some((value) => value !== null && value !== undefined)) {
      declaration.overrides = overrides;
    }
    return declaration;
  });
  if (!input.personal) args.default_model = names[0] ?? input.model;
  return args;
}

export interface ProviderConnectFormProps {
  vendors: CatalogVendor[];
  busy: boolean;
  onConnect: (input: ProviderConnectInput) => Promise<boolean>;
  onProvider: (input: CustomProviderInput) => Promise<boolean>;
  // The Space's own words for a failed write, when the surface above the form
  // already knows them. The form shows them instead of a generic sentence.
  failure?: string | null;
  /** Retained for legacy callers; live vendor previews use `onPreviewProvider`. */
  onPreviewCatalog?: (vendor: string, protocol: ProviderProtocol | null) => Promise<CatalogPreview>;
  onPreviewProvider?: (input: ProviderPreviewInput) => Promise<ProviderPreviewResult>;
  // Probes the draft before it spends a key on a connection. The answer is
  // structured, so an unsupported /models endpoint is a non-blocking warning.
  onTestProvider?: (input: {
    baseUrl: string;
    apiKey: string;
    protocol: ProviderProtocol;
    model?: string;
  }) => Promise<ProviderTestResult>;
  onCancel: () => void;
  cancelInCustom?: boolean;
  submitLabel: string;
  /** First run keeps one quiet form: explanatory hints move to its help panel. */
  compact?: boolean;
  /** First-run conversational onboarding: quick provider choices under a greeting, then a focused step card. */
  onboarding?: boolean;
  /** Personal Provider mode: hides Space-default-only controls such as Space thinking level. */
  personal?: boolean;
  showCancel?: boolean;
  /** A vendor the surface already chose, such as a quick-add card. */
  initialVendor?: string;
  /** The mode a surface already chose; the catalog still wins without one. */
  initialMode?: "catalog" | "custom";
}

type ConnectMode = "catalog" | "custom";

function tokenCount(tokens: number): string {
  return tokens.toLocaleString();
}

function thinkingText(model: PreviewModel): string {
  if (!model.thinking) return t("level.off");
  return model.thinking.levels.map((option) => t(`level.${option.level}`)).join(" · ");
}

function previewMeta(model: PreviewModel): string {
  return [
    t("settings.models.preview.contextOutput", {
      context: tokenCount(model.context_limit),
      output: tokenCount(model.max_output),
    }),
    model.reads_images ? t("bot.model.meta.images") : t("bot.model.meta.noImages"),
    model.tools ? t("bot.model.meta.tools") : t("bot.model.meta.noTools"),
    t("settings.models.preview.thinking", { levels: thinkingText(model) }),
  ].join(" · ");
}

function PreviewMarks(props: { model: PreviewModel }) {
  return (
    <span class="model-marks">
      <Show when={deprecated(props.model)}>
        <span class="badge badge--warning">{t("model.deprecated")}</span>
      </Show>
      <Show when={metadataUnavailable(props.model)}>
        <span class="badge">{t("model.metadataUnavailable")}</span>
      </Show>
    </span>
  );
}

// One vendor a reader can choose from the catalog. It is a real control, so a
// press selects it and the form turns into that vendor's API key. Real model
// counts are discovered live after entering a key rather than claimed upfront.
function VendorCard(props: {
  vendor: CatalogVendor;
  quick?: boolean;
  onPick: (vendor: CatalogVendor) => void;
}) {
  return (
    <button
      class={`provider-catalog__card${props.quick ? " provider-catalog__card--quick" : ""}`}
      type="button"
      name={`vendor:${props.vendor.id}`}
      onClick={() => props.onPick(props.vendor)}
    >
      <ProviderMark name={props.vendor.name} vendor={props.vendor.id} size="sm" bare />
      <span class="provider-catalog__card-name">{props.vendor.name}</span>
    </button>
  );
}

// The two ways to connect a Provider. Settings and first run share the fields,
// mode choice, previews, and secret-handling rules; each page owns the surface
// around them.
export default function ProviderConnectForm(props: ProviderConnectFormProps) {
  const connectable = () => props.vendors.filter((entry) => entry.selectable);
  const initialVendorId = (() => {
    const id = props.initialVendor ?? "";
    if (id === "") return "";
    return connectable().some((entry) => entry.id === id) ? id : "";
  })();
  const startsCustom = props.initialMode === "custom";

  // Until the User chooses, the catalog wins as soon as its read lands. A
  // choice already made is never taken back by a late catalog answer.
  const [chosenMode, setChosenMode] = createSignal<ConnectMode | null>(
    startsCustom ? "custom" : initialVendorId === "" ? null : "catalog",
  );
  const [vendor, setVendor] = createSignal(startsCustom ? "" : initialVendorId);
  const [vendorQuery, setVendorQuery] = createSignal("");
  const [browseAll, setBrowseAll] = createSignal(false);
  const [apiKey, setApiKey] = createSignal("");
  const [providerName, setProviderName] = createSignal("");
  const [showKey, setShowKey] = createSignal(false);
  const [catalogAdvanced, setCatalogAdvanced] = createSignal(false);
  const [catalogBaseUrl, setCatalogBaseUrl] = createSignal("");
  const [catalogProtocol, setCatalogProtocol] = createSignal("");
  const [thinking, setThinking] = createSignal("");
  const [curateOpen, setCurateOpen] = createSignal(false);
  const [customAdvanced, setCustomAdvanced] = createSignal(false);
  const [customBaseUrl, setCustomBaseUrl] = createSignal("");
  const [customProtocol, setCustomProtocol] = createSignal<ProviderProtocol>("chat_completions");
  const [metadataVendor, setMetadataVendor] = createSignal("");
  const [manualOpen, setManualOpen] = createSignal(props.onPreviewProvider === undefined);
  const [model, setModel] = createSignal("");
  const [contextLimit, setContextLimit] = createSignal<number | "">(128_000);
  const [maxOutput, setMaxOutput] = createSignal<number | "">(8_192);
  const [manualOverrides, setManualOverrides] = createSignal<ModelOverrides>({});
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
  let form: HTMLFormElement | undefined;

  // The previous step's controls are unmounted. Restore focus only after an
  // explicit navigation, never when a late catalog updates the form.
  function focusStep(name: string, fallback?: string) {
    queueMicrotask(() => {
      const target =
        form?.elements.namedItem(name) ?? (fallback && form?.elements.namedItem(fallback));
      if (target instanceof HTMLElement) target.focus();
    });
  }

  const known = () => props.vendors.find((entry) => entry.id === vendor());
  const vendorDocUrl = () => safeDocUrl(known()?.doc);
  const mode = () => (connectable().length > 0 ? (chosenMode() ?? "catalog") : "custom");
  const isOnboardingQuick = () =>
    props.onboarding === true && mode() === "catalog" && known() === undefined && !browseAll();
  const showSubmit = () => mode() === "custom" || known() !== undefined;
  const discoveredModels = createMemo(() =>
    sortDiscoveredModels(discovery()?.models ?? [], discovery()?.default_model),
  );
  const pickedNames = createMemo(() =>
    (discovery()?.models ?? []).map((entry) => entry.name).filter((name) => picked().has(name)),
  );
  const isCuratedSubset = () => {
    const total = discovery()?.models.length ?? 0;
    const count = pickedNames().length;
    return total > 0 && count > 0 && count < total;
  };
  const activeDefaultModel = createMemo(() => {
    const preview = discovery();
    if (!preview) return null;
    if (preview.default_model && picked().has(preview.default_model)) {
      const matched = preview.models.find((entry) => entry.name === preview.default_model);
      if (matched?.tools) return matched.name;
    }
    const ordered = discoveredModels();
    return (
      ordered.find((entry) => picked().has(entry.name) && entry.tools && !deprecated(entry))
        ?.name ??
      ordered.find((entry) => picked().has(entry.name) && entry.tools)?.name ??
      null
    );
  });
  const missingToolModel = () =>
    discovery() !== null && pickedNames().length > 0 && activeDefaultModel() === null;
  const defaultCandidate = createMemo(() => {
    const preview = discovery();
    if (!preview) return null;
    return (
      preview.default_model ??
      discoveredModels().find((entry) => entry.tools && !deprecated(entry))?.name ??
      discoveredModels().find((entry) => entry.tools)?.name ??
      discoveredModels()[0]?.name ??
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
    const entries = connectable();
    // A small directory is its own shortlist: every vendor fits one screen, so
    // asking for a search first would only hide what the reader already sees.
    if (entries.length <= 12) {
      return [...entries].sort((left, right) => left.name.localeCompare(right.name));
    }
    const byId = new Map(entries.map((entry) => [entry.id, entry]));
    const popular: CatalogVendor[] = [];
    for (const id of POPULAR_VENDOR_ORDER) {
      const entry = byId.get(id);
      if (entry) popular.push(entry);
      if (popular.length === 6) break;
    }
    // A directory that no longer lists enough of the familiar six fills the
    // grid from its own order, so the shortlist never collapses to one card.
    if (popular.length < 6) {
      for (const entry of entries) {
        if (popular.length === 6) break;
        if (!popular.some((known) => known.id === entry.id)) popular.push(entry);
      }
    }
    return popular;
  });
  const allVendors = createMemo(() =>
    [...connectable()].sort((left, right) => left.name.localeCompare(right.name)),
  );
  const filteredVendors = createMemo(() => {
    const needle = vendorQuery().trim().toLowerCase();
    if (needle === "") return [];
    return connectable().filter(
      (entry) =>
        entry.name.toLowerCase().includes(needle) || entry.id.toLowerCase().includes(needle),
    );
  });
  const officialVendor = createMemo(() => {
    const address = customBaseUrl().trim().replace(/\/+$/, "");
    if (address === "") return undefined;
    return connectable().find((entry) => entry.api?.replace(/\/+$/, "") === address);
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
    setShowKey(false);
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
    props.onCancel();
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
      setDiscovery(preview);
      setPicked(new Set(preview.models.map((entry) => entry.name)));
      setDiscoveryLoading(false);
      setDiscoveryError(null);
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
    setDiscovery(preview);
    setPicked(new Set(preview.models.map((entry) => entry.name)));
    setCurateOpen(!options.automatic);
    setDiscoveryLoading(false);
    setDiscoveryError(null);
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
    const curated = isCuratedSubset();
    const defaultChoice = activeDefaultModel();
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
            ...(curated ? { enabledModels: chosenModels, defaultModel: defaultChoice } : {}),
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
                  ...(curated ? { enabledModels: chosenModels, defaultModel: defaultChoice } : {}),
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
    }
  }

  const addressId = createUniqueId();
  const showAddressError = () =>
    errorField() === "base_url" && (mode() === "custom" || catalogAdvanced());
  const addressField = (catalog: boolean) => (
    <div class="field">
      <label class="field__label" for={addressId}>
        {catalog ? t("settings.providers.baseUrl") : t("setup.baseUrl")}
      </label>
      <input
        id={addressId}
        class="input mono"
        name={catalog ? "connect_base_url" : "base_url"}
        inputmode="url"
        placeholder={catalog ? (known()?.api ?? "") : "http://127.0.0.1:8000/v1"}
        required={!catalog}
        aria-invalid={showAddressError() ? "true" : "false"}
        aria-describedby={showAddressError() ? `${addressId}-error` : undefined}
        value={catalog ? catalogBaseUrl() : customBaseUrl()}
        onInput={(event) => editAddress(event.currentTarget.value)}
      />
      <Show when={showAddressError()}>
        <span id={`${addressId}-error`} class="field__error" role="alert">
          {error()}
        </span>
      </Show>
      <Show when={!catalog}>
        <span class="field__hint">{t("setup.baseUrl.hint")}</span>
      </Show>
    </div>
  );

  const providerNameField = () => (
    <label class="field">
      <span class="field__label">{t("settings.providers.name")}</span>
      <input
        class="input"
        name="provider_name"
        type="text"
        autocomplete="off"
        placeholder={t("settings.providers.rename.placeholder")}
        value={providerName()}
        onInput={(event) => setProviderName(event.currentTarget.value)}
      />
      <span class="field__hint">{t("settings.providers.name.hint")}</span>
    </label>
  );

  return (
    <form
      ref={form}
      class={[
        "provider-connect",
        props.compact ? "provider-connect--compact" : "",
        props.onboarding ? "provider-connect--onboarding" : "",
        props.onboarding && !isOnboardingQuick() ? "provider-connect--step-card" : "",
      ]
        .filter(Boolean)
        .join(" ")}
      onSubmit={(event) => void connect(event)}
    >
      <Show when={connectable().length > 0 && !props.onboarding}>
        <div class="provider-modes">
          <SegmentedControl<ConnectMode>
            label={t("setup.provider.mode")}
            value={mode()}
            items={[
              { value: "catalog", label: t("setup.provider.catalog") },
              { value: "custom", label: t("setup.provider.custom") },
            ]}
            onChange={chooseMode}
          />
        </div>
      </Show>
      <Show when={mode() === "catalog" && !props.onboarding}>
        <p class="caption provider-connect__mode-hint">{t("settings.providers.addHint")}</p>
      </Show>

      <Show
        when={mode() === "catalog"}
        fallback={
          <>
            <Show when={props.onboarding && connectable().length > 0}>
              <div class="provider-catalog__picked">
                <span class="provider-catalog__picked-name">{t("setup.provider.custom")}</span>
                <button class="link-btn" type="button" onClick={() => chooseMode("catalog")}>
                  {t("setup.provider.back")}
                </button>
              </div>
            </Show>
            <div class="field-row">
              {addressField(false)}
              <label class="field">
                <span class="field__label">{t("settings.providers.protocol")}</span>
                <select
                  class="input"
                  name="protocol"
                  value={customProtocol()}
                  onChange={(event) => {
                    touchCustom();
                    setCustomProtocol(event.currentTarget.value as ProviderProtocol);
                    invalidateDiscovery();
                  }}
                >
                  <option value="chat_completions">
                    {t("settings.protocol.chat_completions")}
                  </option>
                  <option value="openai_responses">
                    {t("settings.protocol.openai_responses")}
                  </option>
                  <option value="anthropic_messages">
                    {t("settings.protocol.anthropic_messages")}
                  </option>
                </select>
              </label>
            </div>
            {/* An address that belongs to a catalog vendor gets its offer
                where the address is typed, not behind Advanced. Once taken,
                the same line names the choice and offers to change it. */}
            <Show when={officialVendor()}>
              {(entry) => (
                <div class="provider-preview-hint">
                  <Show
                    when={officialHint()}
                    fallback={
                      <>
                        <p class="caption">
                          {t("settings.providers.metadataVendor.adopted", {
                            vendor: entry().name,
                          })}
                        </p>
                        <button
                          class="link-btn"
                          type="button"
                          onClick={() => {
                            touchCustom();
                            setMetadataVendor("");
                            invalidateDiscovery();
                          }}
                        >
                          {t("settings.models.quick.change")}
                        </button>
                      </>
                    }
                  >
                    {(hint) => (
                      <>
                        <p class="caption">
                          {t("settings.providers.metadataVendor.official", {
                            vendor: hint().name,
                          })}
                        </p>
                        <button
                          class="link-btn"
                          type="button"
                          onClick={() => {
                            touchCustom();
                            setMetadataVendor(hint().id);
                            invalidateDiscovery();
                          }}
                        >
                          {t("settings.providers.metadataVendor.use", {
                            vendor: hint().name,
                          })}
                        </button>
                      </>
                    )}
                  </Show>
                </div>
              )}
            </Show>
          </>
        }
      >
        <Show
          when={known()}
          fallback={
            <Show
              when={!isOnboardingQuick()}
              fallback={
                <section class="provider-quick" aria-label={t("settings.providers.vendor")}>
                  <div class="provider-quick__choices">
                    <For each={popularVendors()}>
                      {(entry) => <VendorCard vendor={entry} quick onPick={pickVendor} />}
                    </For>
                  </div>
                  <div class="provider-quick__footer">
                    <Show when={connectable().length > popularVendors().length}>
                      <button
                        class="provider-quick__action"
                        name="more_providers"
                        type="button"
                        onClick={() => browseVendors(true)}
                      >
                        <Icon name="search" size="sm" />
                        <span>{t("setup.provider.more")}</span>
                      </button>
                    </Show>
                    <button
                      class="provider-quick__action"
                      name="custom_endpoint"
                      type="button"
                      onClick={() => chooseMode("custom")}
                    >
                      <Icon name="edit" size="sm" />
                      <span>{t("setup.provider.custom")}</span>
                    </button>
                  </div>
                </section>
              }
            >
              <section class="provider-catalog" aria-label={t("settings.providers.vendor")}>
                <Show when={props.onboarding}>
                  <div class="provider-catalog__picked">
                    <span class="provider-catalog__picked-name">
                      {t("settings.models.quick.all")}
                    </span>
                    <button class="link-btn" type="button" onClick={() => browseVendors(false)}>
                      {t("setup.provider.back")}
                    </button>
                  </div>
                </Show>
                <div class="provider-catalog__search">
                  <Icon name="search" size="sm" />
                  <input
                    class="input input--sm"
                    type="search"
                    name="vendor_search"
                    aria-label={t("settings.models.quick.search")}
                    placeholder={t("settings.models.quick.search")}
                    autocomplete="off"
                    value={vendorQuery()}
                    onInput={(event) => {
                      setVendorQuery(event.currentTarget.value);
                      if (!props.onboarding) setBrowseAll(false);
                    }}
                  />
                </div>
                <Show when={vendorQuery().trim() === ""}>
                  <Show
                    when={!browseAll()}
                    fallback={
                      <>
                        <Show when={!props.onboarding}>
                          <p class="provider-catalog__label">{t("settings.models.quick.all")}</p>
                        </Show>
                        <div class="provider-catalog__grid">
                          <For each={allVendors()}>
                            {(entry) => <VendorCard vendor={entry} onPick={pickVendor} />}
                          </For>
                        </div>
                        <Show when={!props.onboarding}>
                          <button
                            class="link-btn"
                            type="button"
                            onClick={() => browseVendors(false)}
                          >
                            {t("settings.models.quick.browsePopular")}
                          </button>
                        </Show>
                      </>
                    }
                  >
                    <p class="provider-catalog__label">{t("settings.models.quick.popular")}</p>
                    <div class="provider-catalog__grid">
                      <For each={popularVendors()}>
                        {(entry) => <VendorCard vendor={entry} onPick={pickVendor} />}
                      </For>
                    </div>
                    <Show when={connectable().length > popularVendors().length}>
                      <button class="link-btn" type="button" onClick={() => browseVendors(true)}>
                        {t("settings.models.quick.browseAll")}
                      </button>
                    </Show>
                  </Show>
                </Show>
                <Show when={vendorQuery().trim() !== "" && filteredVendors().length > 0}>
                  <p class="provider-catalog__label">{t("settings.models.quick.all")}</p>
                  <div class="provider-catalog__grid">
                    <For each={filteredVendors()}>
                      {(entry) => <VendorCard vendor={entry} onPick={pickVendor} />}
                    </For>
                  </div>
                </Show>
                <Show when={vendorQuery().trim() !== "" && filteredVendors().length === 0}>
                  <p class="caption" role="status">
                    {t("settings.models.quick.empty", { query: vendorQuery().trim() })}
                  </p>
                </Show>
              </section>
            </Show>
          }
        >
          {(entry) => (
            <div class="provider-catalog__picked">
              <ProviderMark name={entry().name} vendor={entry().id} size="sm" />
              <span class="provider-catalog__picked-name">{entry().name}</span>
              <button class="link-btn" type="button" onClick={changeVendor}>
                {t("settings.providers.change")}
              </button>
            </div>
          )}
        </Show>
      </Show>

      <Show when={mode() !== "catalog" || known() !== undefined}>
        <div class="field">
          <div class="provider-key-field__head">
            <span class="field__label">{t("setup.apiKey")}</span>
            <Show when={mode() === "catalog" && vendorDocUrl()}>
              {(doc) => (
                <a
                  class="link-btn provider-key-field__doc"
                  href={doc()}
                  target="_blank"
                  rel="noopener noreferrer"
                >
                  <span>{t("setup.apiKey.get")}</span>
                  <Icon name="arrow-up-right" size="sm" />
                </a>
              )}
            </Show>
          </div>
          <div class="provider-key-field">
            <input
              class="input"
              name="api_key"
              aria-label={t("setup.apiKey")}
              type={showKey() ? "text" : "password"}
              autocomplete="off"
              required={mode() === "custom"}
              aria-invalid={errorField() === "api_key" ? "true" : "false"}
              value={apiKey()}
              onInput={(event) => {
                if (mode() === "custom") touchCustom();
                setApiKey(event.currentTarget.value);
                invalidateDiscovery();
              }}
            />
            <button
              class="icon-btn provider-key-field__toggle"
              type="button"
              aria-label={showKey() ? t("setup.apiKey.hide") : t("setup.apiKey.show")}
              title={showKey() ? t("setup.apiKey.hide") : t("setup.apiKey.show")}
              aria-pressed={showKey() ? "true" : "false"}
              onClick={() => setShowKey((shown) => !shown)}
            >
              <Icon name={showKey() ? "eye-off" : "eye"} size="sm" />
            </button>
          </div>
          <span class="field__hint">{t("setup.apiKey.hint")}</span>
        </div>
      </Show>

      <Show
        when={
          mode() === "catalog" &&
          known() !== undefined &&
          (props.onTestProvider !== undefined || props.onPreviewProvider !== undefined)
        }
      >
        <div class="provider-model-entry">
          <Show when={props.onTestProvider}>
            <button
              class="btn btn--quiet btn--sm"
              type="button"
              disabled={props.busy || testing()}
              onClick={() => void testConnection()}
            >
              {testing() ? t("settings.providers.testing") : t("settings.providers.test")}
            </button>
          </Show>
          <Show when={props.onPreviewProvider}>
            <button
              class="btn btn--quiet btn--sm provider-model-entry__fetch"
              type="button"
              disabled={props.busy || discoveryLoading() || apiKey().trim() === ""}
              onClick={() => void runDiscovery({ automatic: false })}
            >
              {discoveryLoading()
                ? t("settings.models.preview.liveFetching")
                : t("settings.models.preview.fetch")}
            </button>
          </Show>
        </div>
      </Show>

      <Show when={mode() === "custom"}>
        <div class="provider-model-entry">
          <Show when={props.onTestProvider}>
            <button
              class="btn btn--quiet btn--sm"
              type="button"
              disabled={props.busy || testing()}
              onClick={() => void testConnection()}
            >
              {testing() ? t("settings.providers.testing") : t("settings.providers.test")}
            </button>
          </Show>
          <Show when={props.onPreviewProvider}>
            <button
              class="btn btn--quiet btn--sm provider-model-entry__fetch"
              type="button"
              disabled={props.busy || discoveryLoading()}
              onClick={() => void runDiscovery({ automatic: false })}
            >
              {discoveryLoading()
                ? t("settings.models.preview.fetching")
                : t("settings.models.preview.fetch")}
            </button>
          </Show>
        </div>
      </Show>

      <Show when={testResult()}>
        {(result) => (
          <div
            class={
              result().ok ? "provider-test provider-test--ok" : "provider-test provider-test--warn"
            }
            role="status"
          >
            <p class="provider-test__line">{providerTestMessage(result())}</p>
            <Show when={result().suggested_base_url}>
              {(suggested) => (
                <button
                  class="link-btn"
                  type="button"
                  onClick={() => {
                    if (mode() === "catalog") {
                      setCatalogAdvanced(true);
                      setCatalogBaseUrl(suggested());
                      invalidateDiscovery();
                    } else {
                      setCustomBaseUrl(suggested());
                      invalidateDiscovery();
                    }
                  }}
                >
                  {t("settings.providers.test.useSuggested", { url: suggested() })}
                </button>
              )}
            </Show>
          </div>
        )}
      </Show>

      <Show when={mode() !== "catalog" || known() !== undefined}>
        <Show when={discoveryLoading()}>
          <p class="caption" role="status">
            {t("settings.models.preview.liveFetching")}
          </p>
        </Show>
        <Show when={discoveryError()}>
          <p class="field__error" role="alert">
            {discoveryError()}
          </p>
          <Show when={mode() === "custom"}>
            <p class="caption">{t("settings.providers.retryHint")}</p>
          </Show>
        </Show>
        <Show when={discovery()}>
          {(preview) => (
            <section class="provider-preview" aria-label={t("settings.models.preview.curate")}>
              <div class="provider-preview__head">
                <p class="provider-preview__summary">
                  {preview().discovery_mode === "catalog"
                    ? t("settings.models.preview.catalogFallbackSummary", {
                        count: preview().models.length,
                        default: activeDefaultModel() ?? t("settings.models.default.none"),
                      })
                    : t("settings.models.preview.liveSummary", {
                        count: preview().models.length,
                        default: activeDefaultModel() ?? t("settings.models.default.none"),
                      })}
                </p>
                <Show when={preview().models.length > 0}>
                  <button
                    class="link-btn"
                    type="button"
                    aria-expanded={curateOpen() ? "true" : "false"}
                    onClick={() => setCurateOpen((open) => !open)}
                  >
                    <Icon name={curateOpen() ? "chevron-up" : "chevron-down"} size="sm" />
                    {isCuratedSubset()
                      ? t("settings.models.preview.curateActive", {
                          enabled: pickedNames().length,
                          total: preview().models.length,
                        })
                      : t("settings.models.preview.curate")}
                  </button>
                </Show>
              </div>
              <Show when={preview().suggested_base_url}>
                {(suggested) => (
                  <div class="provider-test provider-test--warn" role="status">
                    <p class="provider-test__line">{t("settings.providers.test.missingV1")}</p>
                    <button
                      class="link-btn"
                      type="button"
                      onClick={() => {
                        if (mode() === "catalog") {
                          setCatalogAdvanced(true);
                          setCatalogBaseUrl(suggested());
                        } else {
                          setCustomBaseUrl(suggested());
                        }
                        invalidateDiscovery();
                        void runDiscovery({ automatic: false });
                      }}
                    >
                      {t("settings.providers.test.useSuggested", { url: suggested() })}
                    </button>
                  </div>
                )}
              </Show>
              <Show when={missingToolModel()}>
                <p class="field__error" role="alert">
                  {t("settings.models.preview.atLeastOneTool")}
                </p>
              </Show>
              <Show when={curateOpen() && preview().models.length > 0}>
                <Show when={preview().models.length > MODEL_SEARCH_THRESHOLD}>
                  <div class="provider-preview__search">
                    <Icon name="search" size="sm" />
                    <input
                      class="input input--sm"
                      type="search"
                      name="discovery_search"
                      aria-label={t("settings.models.preview.search")}
                      placeholder={t("settings.models.preview.search")}
                      value={discoveryQuery()}
                      onInput={(event) => setDiscoveryQuery(event.currentTarget.value)}
                    />
                  </div>
                </Show>
                <div class="provider-preview__tools">
                  <span class="caption" role="status">
                    {t("settings.models.preview.selected", { count: pickedNames().length })}
                  </span>
                  <button
                    class="link-btn"
                    type="button"
                    disabled={filteredDiscovery().length === 0 || allFilteredPicked()}
                    onClick={selectAllFiltered}
                  >
                    {t("settings.models.preview.selectAll")}
                  </button>
                  <button
                    class="link-btn"
                    type="button"
                    disabled={onlyDefaultDisabled()}
                    onClick={keepOnlyDefaultModel}
                  >
                    {t("settings.models.preview.keepDefault")}
                  </button>
                  <button
                    class="link-btn"
                    type="button"
                    disabled={picked().size === 0}
                    onClick={() => setPicked(new Set<string>())}
                  >
                    {t("settings.models.preview.clearAll")}
                  </button>
                </div>
                <Show when={hiddenSelectedCount() > 0}>
                  <p class="caption" role="status">
                    {t("settings.models.preview.hiddenSelected", { count: hiddenSelectedCount() })}
                  </p>
                </Show>
                <Show
                  when={filteredDiscovery().length > 0}
                  fallback={
                    <Show when={discoveryQuery().trim() !== ""}>
                      <p class="caption" role="status">
                        {t("search.empty", { query: discoveryQuery().trim() })}
                      </p>
                    </Show>
                  }
                >
                  <div class="provider-preview__list">
                    <For each={filteredDiscovery()}>
                      {(entry) => (
                        <label class="check provider-preview__row provider-preview__row--pick">
                          <input
                            type="checkbox"
                            name={`discover_${entry.name}`}
                            checked={picked().has(entry.name)}
                            onChange={(event) =>
                              togglePicked(entry.name, event.currentTarget.checked)
                            }
                          />
                          <span class="provider-preview__name">
                            <span>{entry.display_name ?? entry.name}</span>
                            <Show when={entry.display_name && entry.display_name !== entry.name}>
                              <span class="provider-preview__id mono">{entry.name}</span>
                            </Show>
                            <Show when={activeDefaultModel() === entry.name}>
                              <span class="badge">{t("settings.models.preview.defaultBadge")}</span>
                            </Show>
                            <PreviewMarks model={entry} />
                          </span>
                          <span class="provider-preview__meta">{previewMeta(entry)}</span>
                        </label>
                      )}
                    </For>
                  </div>
                </Show>
              </Show>
            </section>
          )}
        </Show>
      </Show>

      <Show when={mode() === "custom"}>
        <div class="provider-manual">
          <button
            class="link-btn"
            type="button"
            aria-expanded={manualOpen() ? "true" : "false"}
            onClick={() => {
              touchCustom();
              setManualOpen((open) => !open);
            }}
          >
            <Icon name={manualOpen() ? "chevron-up" : "chevron-down"} size="sm" />
            {t("settings.models.preview.manualToggle")}
          </button>
          <Show when={manualOpen()}>
            <label class="field">
              <span class="field__label">{t("setup.model")}</span>
              <textarea
                class="input mono provider-manual__input"
                name="model"
                rows={2}
                placeholder="example-chat"
                aria-invalid={errorField() === "model" ? "true" : "false"}
                value={model()}
                onInput={(event) => {
                  touchCustom();
                  setModel(event.currentTarget.value);
                  invalidateTest();
                }}
              />
              <span class="field__hint">{t("settings.models.preview.manualHint")}</span>
            </label>
          </Show>
        </div>

        <button
          class="link-btn"
          type="button"
          aria-expanded={customAdvanced() ? "true" : "false"}
          onClick={() => {
            touchCustom();
            setCustomAdvanced((open) => !open);
          }}
        >
          <Icon name={customAdvanced() ? "chevron-up" : "chevron-down"} size="sm" />
          {t("setup.advanced")}
        </button>
        <Show when={customAdvanced()}>
          {providerNameField()}
          <div class="field">
            <span class="field__label">{t("settings.providers.metadataVendor")}</span>
            <VendorPicker
              name="metadata_vendor"
              ariaLabel={t("settings.providers.metadataVendor")}
              emptyLabel={t("settings.providers.metadataVendor.none")}
              searchPlaceholder={t("settings.models.quick.search")}
              value={metadataVendor()}
              options={connectable().map((entry) => ({ value: entry.id, label: entry.name }))}
              onChange={(value) => {
                touchCustom();
                setMetadataVendor(value);
                invalidateDiscovery();
              }}
            />
            <span class="field__hint">{t("settings.providers.metadataVendor.hint")}</span>
          </div>
          <div class="field-row">
            <label class="field">
              <span class="field__label">{t("setup.contextLimit")}</span>
              <input
                class="input mono"
                name="context_limit"
                type="number"
                min="1"
                placeholder={t("setup.inheritDefault")}
                value={contextLimit()}
                onInput={(event) => {
                  touchCustom();
                  const text = event.currentTarget.value;
                  // An empty field inherits again; it must never become an
                  // explicit zero-token override.
                  setContextLimit(text === "" ? "" : Number(text));
                  setManualOverrides((current) => {
                    const next = { ...current };
                    if (text === "") delete next.context_limit;
                    else next.context_limit = Number(text);
                    return next;
                  });
                }}
              />
            </label>
            <label class="field">
              <span class="field__label">{t("setup.maxOutput")}</span>
              <input
                class="input mono"
                name="max_output"
                type="number"
                min="1"
                placeholder={t("setup.inheritDefault")}
                value={maxOutput()}
                onInput={(event) => {
                  touchCustom();
                  const text = event.currentTarget.value;
                  setMaxOutput(text === "" ? "" : Number(text));
                  setManualOverrides((current) => {
                    const next = { ...current };
                    if (text === "") delete next.max_output;
                    else next.max_output = Number(text);
                    return next;
                  });
                }}
              />
            </label>
          </div>
        </Show>
      </Show>

      <Show when={mode() === "catalog" && known() !== undefined}>
        <button
          class="link-btn"
          type="button"
          aria-expanded={catalogAdvanced() ? "true" : "false"}
          onClick={() => setCatalogAdvanced((open) => !open)}
        >
          <Icon name={catalogAdvanced() ? "chevron-up" : "chevron-down"} size="sm" />
          {t("setup.advanced")}
        </button>

        <Show when={catalogAdvanced()}>
          {providerNameField()}
          <div class="field-row">
            {addressField(true)}
            <label class="field">
              <span class="field__label">{t("settings.providers.protocol")}</span>
              <select
                class="input"
                name="connect_protocol"
                value={catalogProtocol()}
                onChange={(event) => {
                  setCatalogProtocol(event.currentTarget.value);
                  invalidateDiscovery();
                }}
              >
                <option value="">{t("settings.providers.protocol.default")}</option>
                <option value="chat_completions">{t("settings.protocol.chat_completions")}</option>
                <option value="openai_responses">{t("settings.protocol.openai_responses")}</option>
                <option value="anthropic_messages">
                  {t("settings.protocol.anthropic_messages")}
                </option>
              </select>
            </label>
          </div>
          <Show when={!props.personal}>
            <label class="field">
              <span class="field__label">{t("settings.providers.thinking")}</span>
              <select
                class="input"
                name="connect_thinking"
                value={thinking()}
                onChange={(event) => setThinking(event.currentTarget.value)}
              >
                <option value="">{t("settings.providers.thinking.default")}</option>
                <For each={LEVELS}>
                  {(level) => <option value={level}>{t(`level.${level}`)}</option>}
                </For>
              </select>
              <span class="field__hint">{t("settings.providers.thinking.hint")}</span>
            </label>
          </Show>
        </Show>
      </Show>

      <Show when={error() && !showAddressError()}>
        <div class="provider-connect__error">
          <p class="field__error" role="alert">
            {error()}
          </p>
          <Show when={failed()}>
            <p class="caption">{t("settings.providers.retryHint")}</p>
          </Show>
        </div>
      </Show>

      <Show
        when={
          showSubmit() ||
          (props.showCancel !== false && (mode() === "catalog" || props.cancelInCustom === true))
        }
      >
        <div class="provider-connect__actions">
          <Show
            when={
              props.showCancel !== false && (mode() === "catalog" || props.cancelInCustom === true)
            }
          >
            <button class="btn btn--quiet" type="button" onClick={cancel}>
              {t("common.cancel")}
            </button>
          </Show>
          <Show when={showSubmit()}>
            <button class="btn btn--primary" type="submit" disabled={submitDisabled()}>
              {props.busy ? t("common.working") : submitText()}
              <Show when={mode() === "custom"}>
                <Icon name="arrow-right" size="sm" />
              </Show>
            </button>
          </Show>
        </div>
      </Show>
    </form>
  );
}

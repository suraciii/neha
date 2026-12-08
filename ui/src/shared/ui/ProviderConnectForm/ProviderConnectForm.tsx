import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import type {
  CatalogPreview,
  CatalogVendor,
  ModelDeclaration,
  ModelOverrides,
  PreviewModel,
  ProviderAdd,
  ProviderPreviewResult,
  ProviderProtocol,
  ThinkingLevel,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { deprecated, metadataUnavailable } from "@/shared/lib/domain";
import Icon from "@/shared/ui/Icon";
import "./ProviderConnectForm.css";

// How much thought a Model can give, cheapest first.
const LEVELS: ThinkingLevel[] = ["off", "minimal", "low", "medium", "high", "max"];

export interface ProviderConnectInput {
  vendor: string;
  apiKey: string;
  baseUrl: string | null;
  protocol: ProviderProtocol | null;
  thinking: ThinkingLevel | null;
  personal?: boolean;
}

export interface CustomProviderInput {
  baseUrl: string;
  apiKey: string;
  protocol: ProviderProtocol;
  metadataVendor: string | null;
  // A manual Model keeps its name and only the fields the Admin changed.
  model: string;
  overrides?: ModelOverrides;
  // A discovery picker connects the chosen names through the same resolved
  // endpoint snapshot the preview showed.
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
  if (input.metadataVendor) args.metadata_vendor = input.metadataVendor;
  if (input.selectedModels && input.selectedModels.length > 0) {
    args.discover = true;
    args.selected_models = input.selectedModels;
    return args;
  }
  const overrides = input.overrides ?? {};
  const declaration: ModelDeclaration = { name: input.model };
  if (Object.values(overrides).some((value) => value !== null && value !== undefined)) {
    declaration.overrides = overrides;
  }
  args.declarations = [declaration];
  if (!input.personal) args.default_model = input.model;
  return args;
}

export interface ProviderConnectFormProps {
  vendors: CatalogVendor[];
  busy: boolean;
  onConnect: (input: ProviderConnectInput) => Promise<boolean>;
  onProvider: (input: CustomProviderInput) => Promise<boolean>;
  // Previews are read-only. First run omits them; Settings supplies both.
  onPreviewCatalog?: (
    vendor: string,
    protocol: ProviderProtocol | null,
  ) => Promise<CatalogPreview | null>;
  onPreviewProvider?: (input: {
    baseUrl: string;
    apiKey: string;
    protocol: ProviderProtocol;
    metadataVendor: string | null;
  }) => Promise<ProviderPreviewResult | null>;
  onCancel: () => void;
  cancelInCustom?: boolean;
  submitLabel: string;
  /** First run keeps one quiet form: explanatory hints move to its help panel. */
  compact?: boolean;
  showCancel?: boolean;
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

// The two ways to connect a Provider. Settings and first run share the fields,
// mode choice, previews, and secret-handling rules; each page owns the surface
// around them.
export default function ProviderConnectForm(props: ProviderConnectFormProps) {
  // Until the User chooses, the catalog wins as soon as its read lands. A
  // choice already made is never taken back by a late catalog answer.
  const [chosenMode, setChosenMode] = createSignal<ConnectMode | null>(null);
  const [vendor, setVendor] = createSignal("");
  const [apiKey, setApiKey] = createSignal("");
  const [catalogAdvanced, setCatalogAdvanced] = createSignal(false);
  const [catalogBaseUrl, setCatalogBaseUrl] = createSignal("");
  const [catalogProtocol, setCatalogProtocol] = createSignal("");
  const [thinking, setThinking] = createSignal("");
  const [customAdvanced, setCustomAdvanced] = createSignal(false);
  const [customBaseUrl, setCustomBaseUrl] = createSignal("");
  const [customProtocol, setCustomProtocol] = createSignal<ProviderProtocol>("chat_completions");
  const [metadataVendor, setMetadataVendor] = createSignal("");
  const [model, setModel] = createSignal("");
  const [contextLimit, setContextLimit] = createSignal(128_000);
  const [maxOutput, setMaxOutput] = createSignal(8_192);
  const [manualOverrides, setManualOverrides] = createSignal<ModelOverrides>({});
  const [error, setError] = createSignal<string | null>(null);
  const [catalogPreview, setCatalogPreview] = createSignal<CatalogPreview | null>(null);
  const [catalogPreviewLoading, setCatalogPreviewLoading] = createSignal(false);
  const [catalogPreviewError, setCatalogPreviewError] = createSignal(false);
  const [discovery, setDiscovery] = createSignal<ProviderPreviewResult | null>(null);
  const [discoveryLoading, setDiscoveryLoading] = createSignal(false);
  const [discoveryError, setDiscoveryError] = createSignal(false);
  const [discoveryQuery, setDiscoveryQuery] = createSignal("");
  const [picked, setPicked] = createSignal<Set<string>>(new Set());
  const [selectedModels, setSelectedModels] = createSignal<string[] | null>(null);

  const connectable = () => props.vendors.filter((entry) => entry.selectable);
  const known = () => props.vendors.find((entry) => entry.id === vendor());
  const mode = () => (connectable().length > 0 ? (chosenMode() ?? "catalog") : "custom");
  const selectedPreviewModels = createMemo(() => {
    const chosen = selectedModels();
    if (chosen === null) return [];
    const names = new Set(chosen);
    return (discovery()?.models ?? []).filter((entry) => names.has(entry.name));
  });
  const filteredDiscovery = createMemo(() => {
    const needle = discoveryQuery().trim().toLowerCase();
    return (discovery()?.models ?? []).filter(
      (entry) =>
        entry.name.toLowerCase().includes(needle) ||
        (entry.display_name ?? "").toLowerCase().includes(needle),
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

  let catalogPreviewRequest = 0;
  let discoveryRequest = 0;
  onCleanup(() => {
    catalogPreviewRequest += 1;
    discoveryRequest += 1;
  });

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
      if (!modeChanged && !vendorRemoved) return;
      setApiKey("");
      setVendor("");
      setError(null);
      if (modeChanged) clearCatalog();
      else clearCatalogOverrides();
    },
  );

  function clearCatalogOverrides() {
    setCatalogBaseUrl("");
    setCatalogProtocol("");
    setThinking("");
  }

  function clearCatalog() {
    setVendor("");
    clearCatalogOverrides();
    setCatalogAdvanced(false);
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
    setApiKey("");
    setError(null);
    if (next === "catalog") clearCatalog();
  }

  function invalidateCustomPreview() {
    discoveryRequest += 1;
    setDiscovery(null);
    setDiscoveryLoading(false);
    setDiscoveryError(false);
    setDiscoveryQuery("");
    setPicked(new Set<string>());
    setSelectedModels(null);
  }

  function cancel() {
    setApiKey("");
    clearCatalog();
    invalidateCustomPreview();
    setError(null);
    // First run's Cancel chooses the other way to connect. Settings supplies
    // an onCancel that closes its add form instead.
    setChosenMode("custom");
    props.onCancel();
  }

  async function loadCatalogPreview(currentVendor: string, protocol: ProviderProtocol | null) {
    const request = ++catalogPreviewRequest;
    setCatalogPreview(null);
    setCatalogPreviewError(false);
    if (currentVendor === "" || !props.onPreviewCatalog) {
      setCatalogPreviewLoading(false);
      return;
    }
    setCatalogPreviewLoading(true);
    const preview = await props.onPreviewCatalog(currentVendor, protocol);
    if (request !== catalogPreviewRequest) return;
    setCatalogPreview(preview);
    setCatalogPreviewError(preview === null);
    setCatalogPreviewLoading(false);
  }

  // Selecting a catalog vendor reads its inherited values immediately. The
  // preview carries no key and writes nothing; a protocol override resolves it
  // again because thinking mappings are protocol-specific.
  createEffect(
    () => ({
      current: mode() === "catalog" ? vendor() : "",
      protocol: mode() === "catalog" ? catalogProtocol() : "",
    }),
    ({ current, protocol }) => {
      if (current !== "") {
        void loadCatalogPreview(current, protocol === "" ? null : (protocol as ProviderProtocol));
      } else {
        catalogPreviewRequest += 1;
        setCatalogPreview(null);
        setCatalogPreviewError(false);
        setCatalogPreviewLoading(false);
      }
    },
  );

  async function fetchModels() {
    if (props.busy || !props.onPreviewProvider) return;
    if (customBaseUrl().trim() === "" || apiKey().trim() === "") {
      setError(t("settings.models.preview.required"));
      return;
    }
    const request = ++discoveryRequest;
    setError(null);
    setDiscoveryError(false);
    setDiscoveryLoading(true);
    setDiscovery(null);
    setSelectedModels(null);
    setPicked(new Set<string>());
    setDiscoveryQuery("");
    const preview = await props.onPreviewProvider({
      baseUrl: customBaseUrl().trim(),
      apiKey: apiKey(),
      protocol: customProtocol(),
      metadataVendor: metadataVendor() === "" ? null : metadataVendor(),
    });
    if (request !== discoveryRequest) return;
    setDiscovery(preview);
    setDiscoveryLoading(false);
    setDiscoveryError(preview === null);
  }

  function togglePicked(name: string, checked: boolean) {
    setPicked((current) => {
      const next = new Set(current);
      if (checked) next.add(name);
      else next.delete(name);
      return next;
    });
  }

  function usePicked() {
    const names = (discovery()?.models ?? [])
      .map((entry) => entry.name)
      .filter((name) => picked().has(name));
    if (names.length === 0) return;
    setSelectedModels(names);
  }

  async function connect(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy) return;
    const current = mode();
    if (current === "catalog") {
      if (
        vendor() === "" ||
        !connectable().some((entry) => entry.id === vendor()) ||
        apiKey().trim() === ""
      ) {
        setError(t("settings.providers.connect.required"));
        return;
      }
    } else if (
      customBaseUrl().trim() === "" ||
      apiKey().trim() === "" ||
      (selectedModels() === null && model().trim() === "")
    ) {
      setError(t("setup.provider.required"));
      return;
    }
    setError(null);
    const done =
      current === "catalog"
        ? await props.onConnect({
            vendor: vendor(),
            apiKey: apiKey(),
            baseUrl:
              catalogAdvanced() && catalogBaseUrl().trim() !== "" ? catalogBaseUrl().trim() : null,
            protocol:
              catalogAdvanced() && catalogProtocol() !== ""
                ? (catalogProtocol() as ProviderProtocol)
                : null,
            thinking: catalogAdvanced() && thinking() !== "" ? (thinking() as ThinkingLevel) : null,
          })
        : await props.onProvider({
            baseUrl: customBaseUrl().trim(),
            apiKey: apiKey(),
            protocol: customProtocol(),
            metadataVendor: metadataVendor() === "" ? null : metadataVendor(),
            model: selectedModels()?.[0] ?? model().trim(),
            overrides: manualOverrides(),
            ...(selectedModels() === null ? {} : { selectedModels: selectedModels() ?? [] }),
          });
    // The key is never shown again, so the form starts over either way.
    setApiKey("");
    if (current === "catalog") {
      // A spent override is not kept for a retry; the vendor's protocol and
      // thinking choices remain until the vendor changes.
      setCatalogBaseUrl("");
      if (done) clearCatalog();
    } else if (done) {
      invalidateCustomPreview();
      setModel("");
      setManualOverrides({});
    }
  }

  return (
    <form
      class={`provider-connect${props.compact ? " provider-connect--compact" : ""}`}
      onSubmit={(event) => void connect(event)}
    >
      <Show when={connectable().length > 0}>
        <fieldset class="provider-modes" aria-label={t("setup.provider.mode")}>
          <button
            class="provider-mode"
            type="button"
            aria-pressed={mode() === "catalog" ? "true" : "false"}
            onClick={() => chooseMode("catalog")}
          >
            {t("setup.provider.catalog")}
          </button>
          <button
            class="provider-mode"
            type="button"
            aria-pressed={mode() === "custom" ? "true" : "false"}
            onClick={() => chooseMode("custom")}
          >
            {t("setup.provider.custom")}
          </button>
        </fieldset>
      </Show>
      <Show when={mode() === "catalog"}>
        <p class="caption provider-connect__mode-hint">{t("settings.providers.addHint")}</p>
      </Show>

      <Show
        when={mode() === "catalog"}
        fallback={
          <>
            <div class="field-row">
              <label class="field">
                <span class="field__label">{t("setup.baseUrl")}</span>
                <input
                  class="input mono"
                  name="base_url"
                  inputmode="url"
                  placeholder="http://127.0.0.1:8000/v1"
                  required
                  value={customBaseUrl()}
                  onInput={(event) => {
                    touchCustom();
                    setCustomBaseUrl(event.currentTarget.value);
                    invalidateCustomPreview();
                  }}
                />
                <span class="field__hint">{t("setup.baseUrl.hint")}</span>
              </label>
              <label class="field">
                <span class="field__label">{t("settings.providers.protocol")}</span>
                <select
                  class="input"
                  name="protocol"
                  value={customProtocol()}
                  onChange={(event) => {
                    touchCustom();
                    setCustomProtocol(event.currentTarget.value as ProviderProtocol);
                    invalidateCustomPreview();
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
            <label class="field">
              <span class="field__label">{t("settings.providers.metadataVendor")}</span>
              <select
                class="input"
                name="metadata_vendor"
                value={metadataVendor()}
                onChange={(event) => {
                  touchCustom();
                  setMetadataVendor(event.currentTarget.value);
                  invalidateCustomPreview();
                }}
              >
                <option value="">{t("settings.providers.metadataVendor.none")}</option>
                <For each={connectable()}>
                  {(entry) => <option value={entry.id}>{entry.name}</option>}
                </For>
              </select>
              <span class="field__hint">{t("settings.providers.metadataVendor.hint")}</span>
            </label>
            <Show when={officialHint()}>
              {(entry) => (
                <div class="provider-preview-hint">
                  <p class="caption">
                    {t("settings.providers.metadataVendor.official", { vendor: entry().name })}
                  </p>
                  <button
                    class="link-btn"
                    type="button"
                    onClick={() => setMetadataVendor(entry().id)}
                  >
                    {t("settings.providers.metadataVendor.use", { vendor: entry().name })}
                  </button>
                </div>
              )}
            </Show>
          </>
        }
      >
        <label class="field">
          <span class="field__label">{t("settings.providers.vendor")}</span>
          <select
            class="input"
            name="vendor"
            value={vendor()}
            onChange={(event) => {
              setVendor(event.currentTarget.value);
              setApiKey("");
              clearCatalogOverrides();
            }}
          >
            <option value="">{t("settings.providers.connect")}</option>
            <For each={connectable()}>
              {(entry) => <option value={entry.id}>{entry.name}</option>}
            </For>
          </select>
          <Show when={connectable().length === 0}>
            <span class="field__hint">{t("settings.providers.vendor.empty")}</span>
          </Show>
        </label>
      </Show>

      <label class="field">
        <span class="field__label">{t("setup.apiKey")}</span>
        <input
          class="input"
          name="api_key"
          type="password"
          autocomplete="off"
          required={mode() === "custom"}
          aria-invalid={error() !== null ? "true" : "false"}
          value={apiKey()}
          onInput={(event) => {
            if (mode() === "custom") touchCustom();
            setApiKey(event.currentTarget.value);
            if (mode() === "custom") invalidateCustomPreview();
          }}
        />
        <span class="field__hint">{t("setup.apiKey.hint")}</span>
      </label>

      <Show when={mode() === "catalog" && props.onPreviewCatalog}>
        <Show
          when={catalogPreviewLoading()}
          fallback={
            <Show when={catalogPreview()}>
              {(preview) => (
                <section class="provider-preview" aria-label={t("settings.models.preview.title")}>
                  <div class="provider-preview__head">
                    <div>
                      <h3 class="provider-preview__title">{t("settings.models.preview.title")}</h3>
                      <p class="caption">
                        {t("settings.models.preview.summary", {
                          vendor: known()?.name ?? preview().vendor,
                          count: preview().models.length,
                          default: preview().default_model ?? t("settings.models.default.none"),
                        })}
                      </p>
                    </div>
                    <span class="badge">{t("settings.models.preview.readOnly")}</span>
                  </div>
                  <div class="provider-preview__list">
                    <For each={preview().models}>
                      {(entry) => (
                        <div class="provider-preview__row">
                          <div class="provider-preview__name">
                            <span>{entry.display_name ?? entry.name}</span>
                            <Show when={entry.display_name && entry.display_name !== entry.name}>
                              <span class="provider-preview__id mono">{entry.name}</span>
                            </Show>
                            <PreviewMarks model={entry} />
                          </div>
                          <span class="provider-preview__meta">{previewMeta(entry)}</span>
                        </div>
                      )}
                    </For>
                  </div>
                </section>
              )}
            </Show>
          }
        >
          <p class="caption" role="status">
            {t("settings.models.preview.loading")}
          </p>
        </Show>
        <Show when={catalogPreviewError()}>
          <p class="field__error" role="alert">
            {t("settings.models.preview.catalogError")}
          </p>
        </Show>
      </Show>

      <Show when={mode() === "custom"}>
        <Show
          when={selectedModels()}
          fallback={
            <>
              <div class="provider-model-entry">
                <label class="field">
                  <span class="field__label">{t("setup.model")}</span>
                  <input
                    class="input mono"
                    name="model"
                    placeholder="example-chat"
                    value={model()}
                    onInput={(event) => {
                      touchCustom();
                      setModel(event.currentTarget.value);
                    }}
                  />
                  <span class="field__hint">{t("setup.model.hint")}</span>
                </label>
                <Show when={props.onPreviewProvider}>
                  <button
                    class="btn btn--quiet provider-model-entry__fetch"
                    type="button"
                    disabled={props.busy || discoveryLoading()}
                    onClick={() => void fetchModels()}
                  >
                    {discoveryLoading()
                      ? t("settings.models.preview.fetching")
                      : t("settings.models.preview.fetch")}
                  </button>
                </Show>
              </div>
              <Show when={discoveryLoading()}>
                <p class="caption" role="status">
                  {t("settings.models.preview.fetching")}
                </p>
              </Show>
              <Show when={discoveryError()}>
                <p class="field__error" role="alert">
                  {t("settings.models.preview.error")}
                </p>
              </Show>
              <Show when={discovery()}>
                {(preview) => (
                  <section class="provider-preview" aria-label={t("settings.models.preview.fetch")}>
                    <div class="provider-preview__head">
                      <div>
                        <h3 class="provider-preview__title">
                          {t("settings.models.preview.fetch")}
                        </h3>
                        <p class="caption">
                          {t("settings.models.preview.discovered", {
                            count: preview().models.length,
                          })}
                        </p>
                      </div>
                      <span class="badge">{t("settings.models.preview.readOnly")}</span>
                    </div>
                    <input
                      class="input"
                      type="search"
                      name="discovery_search"
                      aria-label={t("settings.models.preview.search")}
                      placeholder={t("settings.models.preview.search")}
                      value={discoveryQuery()}
                      onInput={(event) => setDiscoveryQuery(event.currentTarget.value)}
                    />
                    <div class="provider-preview__list">
                      <For each={filteredDiscovery()}>
                        {(entry) => (
                          <label class="provider-preview__row provider-preview__row--pick">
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
                              <PreviewMarks model={entry} />
                            </span>
                            <span class="provider-preview__meta">{previewMeta(entry)}</span>
                          </label>
                        )}
                      </For>
                    </div>
                    <div class="provider-preview__actions">
                      <span class="caption" role="status">
                        {t("settings.models.preview.selected", { count: picked().size })}
                      </span>
                      <button
                        class="btn btn--primary"
                        type="button"
                        disabled={picked().size === 0}
                        onClick={usePicked}
                      >
                        {t("settings.models.preview.use")}
                      </button>
                    </div>
                  </section>
                )}
              </Show>
            </>
          }
        >
          {(names) => (
            <section
              class="provider-preview"
              aria-label={t("settings.models.preview.selectedTitle")}
            >
              <div class="provider-preview__head">
                <div>
                  <h3 class="provider-preview__title">
                    {t("settings.models.preview.selectedTitle")}
                  </h3>
                  <p class="caption">
                    {t("settings.models.preview.selected", { count: names().length })}
                  </p>
                </div>
                <button class="link-btn" type="button" onClick={() => setSelectedModels(null)}>
                  {t("settings.models.preview.change")}
                </button>
              </div>
              <div class="provider-preview__list">
                <For each={selectedPreviewModels()}>
                  {(entry) => (
                    <div class="provider-preview__row">
                      <span class="provider-preview__name">{entry.display_name ?? entry.name}</span>
                      <span class="provider-preview__meta">{previewMeta(entry)}</span>
                    </div>
                  )}
                </For>
              </div>
            </section>
          )}
        </Show>

        <Show when={selectedModels() === null}>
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
            <div class="field-row">
              <label class="field">
                <span class="field__label">{t("setup.contextLimit")}</span>
                <input
                  class="input mono"
                  name="context_limit"
                  type="number"
                  min="1"
                  value={contextLimit()}
                  onInput={(event) => {
                    touchCustom();
                    const value = Number(event.currentTarget.value);
                    setContextLimit(value);
                    setManualOverrides((current) => ({ ...current, context_limit: value }));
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
                  value={maxOutput()}
                  onInput={(event) => {
                    touchCustom();
                    const value = Number(event.currentTarget.value);
                    setMaxOutput(value);
                    setManualOverrides((current) => ({ ...current, max_output: value }));
                  }}
                />
              </label>
            </div>
            <p class="caption provider-connect__advanced-hint">
              {t("settings.providers.manualOverrides.hint")}
            </p>
          </Show>
        </Show>
      </Show>

      <Show when={mode() === "catalog"}>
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
          <div class="field-row">
            <label class="field">
              <span class="field__label">{t("settings.providers.baseUrl")}</span>
              <input
                class="input mono"
                name="connect_base_url"
                inputmode="url"
                placeholder={known()?.api ?? ""}
                value={catalogBaseUrl()}
                onInput={(event) => setCatalogBaseUrl(event.currentTarget.value)}
              />
            </label>
            <label class="field">
              <span class="field__label">{t("settings.providers.protocol")}</span>
              <select
                class="input"
                name="connect_protocol"
                value={catalogProtocol()}
                onChange={(event) => setCatalogProtocol(event.currentTarget.value)}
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

      <Show when={error()}>
        <p class="field__error" role="alert">
          {error()}
        </p>
      </Show>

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
        <button class="btn btn--primary" type="submit" disabled={props.busy}>
          {props.busy ? t("common.working") : props.submitLabel}
          <Show when={mode() === "custom"}>
            <Icon name="arrow-right" size="sm" />
          </Show>
        </button>
      </div>
    </form>
  );
}

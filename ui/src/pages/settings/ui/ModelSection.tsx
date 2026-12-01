// The Model section: one screen for everything about the Space's Models. The
// Providers the Space connected are rows; a row opens in place into its own
// editor; the Space's default Model is the one value the section states at the
// top. Adding a Provider is one action under the list, never a form that sits
// open beside it.
import { createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import type { CatalogVendor, Model, Provider, ThinkingLevel } from "@/shared/api";
import { t } from "@/shared/i18n";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Icon from "@/shared/ui/Icon";

// How much thought a Model can give, cheapest first.
const LEVELS: ThinkingLevel[] = ["off", "minimal", "low", "medium", "high", "max"];

// One level of a Model's thinking mapping, as the Admin edits it.
interface ThinkingRow {
  offered: boolean;
  api: string;
}

function emptyThinkingRows(): Record<string, ThinkingRow> {
  const rows: Record<string, ThinkingRow> = {};
  for (const level of LEVELS) rows[level] = { offered: false, api: "" };
  return rows;
}

function thinkingRows(thinking: NonNullable<Model["thinking"]>): Record<string, ThinkingRow> {
  const rows = emptyThinkingRows();
  for (const option of thinking.levels) {
    rows[option.level] = { offered: true, api: option.api === null ? "" : String(option.api) };
  }
  return rows;
}

// The name a reader recognizes: the catalog vendor's name, else the host of a
// manual Provider's address.
function providerName(provider: Provider, vendors: CatalogVendor[]): string {
  const known = vendors.find((vendor) => vendor.id === provider.vendor);
  if (known) return known.name;
  try {
    return new URL(provider.base_url).host;
  } catch {
    return provider.base_url;
  }
}

export interface ModelSectionProps {
  providers: Provider[];
  models: Model[];
  vendors: CatalogVendor[];
  admin: boolean;
  busy: boolean;
  onConnect: (input: {
    vendor: string;
    apiKey: string;
    baseUrl: string | null;
    protocol: string | null;
    thinking: ThinkingLevel | null;
  }) => Promise<boolean>;
  onRefresh: (provider: string) => Promise<boolean>;
  onReplaceKey: (provider: string, apiKey: string) => Promise<boolean>;
  onRemove: (provider: string) => Promise<boolean>;
  onDefault: (model: string) => Promise<boolean>;
  onThinking: (
    model: string,
    levels: { level: ThinkingLevel; api: string | null }[] | null,
  ) => Promise<boolean>;
}

export default function ModelSection(props: ModelSectionProps) {
  // The Provider whose row is open. One at a time: opening another closes it.
  const [open, setOpen] = createSignal<string | null>(null);
  // Whether the add form is open, and what it holds.
  const [adding, setAdding] = createSignal(false);
  const [vendor, setVendor] = createSignal("");
  const [apiKey, setApiKey] = createSignal("");
  // An override travels only when the Admin opens Advanced and fills it.
  const [advanced, setAdvanced] = createSignal(false);
  const [baseUrl, setBaseUrl] = createSignal("");
  const [protocol, setProtocol] = createSignal("");
  const [thinking, setThinking] = createSignal("");
  const [addError, setAddError] = createSignal<string | null>(null);
  // Whether the default Model's chooser is open.
  const [picking, setPicking] = createSignal(false);
  // The Provider whose key is being replaced, the draft key, and the Provider
  // an Admin armed with a first press. Removing one drops every Model it
  // offers, so it asks twice.
  const [replacing, setReplacing] = createSignal<string | null>(null);
  const [replacement, setReplacement] = createSignal("");
  const [armedRemove, setArmedRemove] = createSignal<string | null>(null);
  // What the last accepted action did, so a quiet write still answers.
  const [note, setNote] = createSignal<string | null>(null);

  // The default Model's chooser covers the section while it is open, so Escape
  // closes it before it reaches the dialog that holds it.
  let removePicker: (() => void) | null = null;
  function showPicker(open: boolean) {
    setPicking(open);
    if (open) {
      removePicker = openShortcutLayer({ id: "model-picker", close: () => showPicker(false) });
    } else {
      removePicker?.();
      removePicker = null;
    }
  }
  onCleanup(() => removePicker?.());

  const defaultModel = createMemo(() => props.models.find((model) => model.is_default));
  const connectable = createMemo(() => props.vendors.filter((known) => known.selectable));
  const known = (id: string) => props.vendors.find((vendor) => vendor.id === id);

  const modelsOf = (provider: string) =>
    props.models.filter((model) => model.provider === provider);

  async function connect() {
    if (props.busy || !props.admin) return;
    if (vendor() === "" || apiKey() === "") {
      setAddError(t("settings.providers.connect.required"));
      return;
    }
    setAddError(null);
    setNote(null);
    const done = await props.onConnect({
      vendor: vendor(),
      apiKey: apiKey(),
      baseUrl: advanced() && baseUrl().trim() !== "" ? baseUrl().trim() : null,
      protocol: advanced() && protocol() !== "" ? protocol() : null,
      thinking: advanced() && thinking() !== "" ? (thinking() as ThinkingLevel) : null,
    });
    // The key is never shown again, so the form starts over either way.
    setApiKey("");
    setBaseUrl("");
    if (done) {
      setAdding(false);
      setAdvanced(false);
      setNote(t("settings.providers.added"));
    }
  }

  async function refresh(provider: string) {
    if (props.busy) return;
    setNote(null);
    if (await props.onRefresh(provider)) setNote(t("settings.providers.refreshed"));
  }

  async function replaceKey(provider: string) {
    if (props.busy || replacement().trim() === "") return;
    setNote(null);
    if (await props.onReplaceKey(provider, replacement().trim())) {
      setReplacing(null);
      setReplacement("");
      setNote(t("settings.providers.keySaved"));
    }
  }

  async function remove(provider: string) {
    if (props.busy) return;
    if (armedRemove() !== provider) {
      setArmedRemove(provider);
      return;
    }
    setArmedRemove(null);
    setNote(null);
    if (await props.onRemove(provider)) {
      setOpen(null);
      setNote(t("settings.providers.removed"));
    }
  }

  async function makeDefault(model: string) {
    if (props.busy) return;
    setNote(null);
    showPicker(false);
    if (await props.onDefault(model)) setNote(t("settings.models.setDefault.done"));
  }

  return (
    <section class="settings-section" aria-label={t("settings.section.models")}>
      <div class="model-head">
        <h2 class="settings-section__title">{t("settings.section.models")}</h2>
        <Show when={defaultModel()}>
          {(model) => (
            <button
              class="model-default"
              type="button"
              aria-haspopup="dialog"
              aria-expanded={picking() ? "true" : "false"}
              disabled={!props.admin}
              onClick={() => showPicker(!picking())}
            >
              <span class="model-default__label">{t("settings.models.default")}</span>
              <span>{model().name}</span>
              <Icon name={picking() ? "chevron-up" : "chevron-down"} size="sm" />
            </button>
          )}
        </Show>
        <Show when={picking()}>
          <div class="model-picker" role="dialog" aria-label={t("settings.models.default.title")}>
            <p class="model-picker__title">{t("settings.models.default.title")}</p>
            <div
              class="model-picker__list"
              role="radiogroup"
              aria-label={t("settings.models.default.title")}
            >
              <For each={props.providers}>
                {(provider) => (
                  <Show when={modelsOf(provider.id).length > 0}>
                    <p class="model-picker__group">{providerName(provider, props.vendors)}</p>
                    <For each={modelsOf(provider.id)}>
                      {(model) => (
                        <label
                          class={`model-picker__row${model.is_default ? " is-active" : ""}`}
                          title={model.tools ? undefined : t("settings.models.setDefault.noTools")}
                        >
                          <input
                            type="radio"
                            name="default_model"
                            value={model.id}
                            checked={model.is_default}
                            disabled={!model.tools || props.busy}
                            onChange={() => void makeDefault(model.id)}
                          />
                          <span>{model.name}</span>
                        </label>
                      )}
                    </For>
                  </Show>
                )}
              </For>
            </div>
          </div>
        </Show>
      </div>

      <Show when={note()}>
        <p class="dialog__note" role="status">
          {note()}
        </p>
      </Show>

      <Show
        when={props.providers.length > 0}
        fallback={
          <div class="side-empty">
            <p class="side-empty__title">{t("settings.providers.empty.title")}</p>
            <p class="side-empty__text">{t("settings.providers.empty.text")}</p>
          </div>
        }
      >
        <div class="rows">
          <For each={props.providers}>
            {(provider) => (
              <Show
                when={open() === provider.id}
                fallback={
                  <div class="row">
                    <span class="provider-line__name">
                      {providerName(provider, props.vendors)}
                      <Show when={modelsOf(provider.id).length === 0}>
                        <span class="provider-line__state">
                          {t("settings.models.empty.provider")}
                        </span>
                      </Show>
                    </span>
                    <Show
                      when={armedRemove() === provider.id}
                      fallback={
                        <>
                          <Show when={props.admin}>
                            <Show when={modelsOf(provider.id).some((model) => model.is_default)}>
                              <button
                                class="row-action row-action--danger"
                                type="button"
                                disabled
                                title={t("settings.providers.remove.default")}
                              >
                                {t("settings.providers.remove")}
                              </button>
                            </Show>
                            <Show when={!modelsOf(provider.id).some((model) => model.is_default)}>
                              <button
                                class="row-action row-action--danger"
                                type="button"
                                disabled={props.busy}
                                onClick={() => void remove(provider.id)}
                              >
                                {t("settings.providers.remove")}
                              </button>
                            </Show>
                          </Show>
                          <button
                            class="row-action"
                            type="button"
                            aria-expanded="false"
                            onClick={() => {
                              setNote(null);
                              setOpen(provider.id);
                            }}
                          >
                            {props.admin ? t("settings.models.edit") : t("settings.models.view")}
                          </button>
                        </>
                      }
                    >
                      <button
                        class="row-action row-action--danger"
                        type="button"
                        disabled={props.busy}
                        onClick={() => void remove(provider.id)}
                      >
                        {t("settings.providers.remove.confirm")}
                      </button>
                      <button class="row-action" type="button" onClick={() => setArmedRemove(null)}>
                        {t("common.cancel")}
                      </button>
                    </Show>
                  </div>
                }
              >
                <div class="provider-open">
                  <div class="provider-line">
                    <span class="provider-line__name">{providerName(provider, props.vendors)}</span>
                    <button
                      class="row-action"
                      type="button"
                      aria-expanded="true"
                      onClick={() => setOpen(null)}
                    >
                      {t("settings.models.collapse")}
                    </button>
                  </div>

                  <div class="provider-group">
                    <span class="provider-key">
                      <span class="provider-key__label">{t("setup.apiKey")}</span>
                      <span class="key-state">
                        <span class="dot" />
                        {t("settings.providers.configured")}
                      </span>
                      <Show when={props.admin && replacing() !== provider.id}>
                        <button
                          class="row-action"
                          type="button"
                          disabled={props.busy}
                          onClick={() => {
                            setNote(null);
                            setReplacement("");
                            setReplacing(provider.id);
                          }}
                        >
                          {t("settings.providers.replace")}
                        </button>
                      </Show>
                    </span>

                    <Show when={replacing() === provider.id}>
                      <form
                        class="provider-replace"
                        onSubmit={(event) => {
                          event.preventDefault();
                          void replaceKey(provider.id);
                        }}
                      >
                        <input
                          class="input"
                          name="replace_api_key"
                          type="password"
                          autocomplete="off"
                          aria-label={t("settings.providers.replace.label")}
                          value={replacement()}
                          onInput={(event) => setReplacement(event.currentTarget.value)}
                        />
                        <button
                          class="btn btn--quiet"
                          type="button"
                          onClick={() => {
                            setReplacing(null);
                            setReplacement("");
                          }}
                        >
                          {t("common.cancel")}
                        </button>
                        <button
                          class="btn btn--primary"
                          type="submit"
                          disabled={props.busy || replacement().trim() === ""}
                        >
                          {props.busy ? t("common.working") : t("common.save")}
                        </button>
                      </form>
                    </Show>

                    <div class="provider-models__head">
                      <span class="provider-group__title">{t("settings.models.group")}</span>
                      <Show when={props.admin}>
                        <button
                          class="row-action"
                          type="button"
                          disabled={props.busy}
                          onClick={() => void refresh(provider.id)}
                        >
                          {props.busy
                            ? t("settings.providers.refreshing")
                            : t("settings.providers.refresh")}
                        </button>
                      </Show>
                    </div>

                    <Show
                      when={modelsOf(provider.id).length > 0}
                      fallback={<p class="rows__empty">{t("settings.models.empty.provider")}</p>}
                    >
                      <For each={modelsOf(provider.id)}>
                        {(model) => (
                          <ModelLine
                            model={model}
                            vendors={props.vendors}
                            admin={props.admin}
                            manuals={provider.vendor == null}
                            busy={props.busy}
                            onThinking={props.onThinking}
                          />
                        )}
                      </For>
                    </Show>
                  </div>
                </div>
              </Show>
            )}
          </For>
        </div>
      </Show>

      <Show when={props.admin}>
        <Show
          when={adding()}
          fallback={
            <button
              class="btn btn--quiet btn--wide"
              type="button"
              onClick={() => {
                setNote(null);
                setAddError(null);
                setOpen(null);
                // Every form starts closed on its overrides and empty.
                setAdvanced(false);
                setAdding(true);
              }}
            >
              <Icon name="plus" size="sm" />
              {t("settings.providers.add")}
            </button>
          }
        >
          <form
            class="model-add"
            onSubmit={(event) => {
              event.preventDefault();
              void connect();
            }}
          >
            <span class="model-add__title">{t("settings.providers.add")}</span>
            <p class="caption">{t("settings.providers.addHint")}</p>

            <label class="field">
              <span class="field__label">{t("settings.providers.vendor")}</span>
              <select
                class="input"
                name="vendor"
                value={vendor()}
                onChange={(event) => {
                  setVendor(event.currentTarget.value);
                  // A key, a base URL, and an override belong to the vendor
                  // they were given for.
                  setApiKey("");
                  setBaseUrl("");
                  setProtocol("");
                  setThinking("");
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

            <label class="field">
              <span class="field__label">{t("setup.apiKey")}</span>
              <input
                class="input"
                name="api_key"
                type="password"
                autocomplete="off"
                aria-invalid={addError() !== null ? "true" : "false"}
                value={apiKey()}
                onInput={(event) => setApiKey(event.currentTarget.value)}
              />
              <span class="field__hint">{t("setup.apiKey.hint")}</span>
            </label>

            <button
              class="link-btn"
              type="button"
              aria-expanded={advanced() ? "true" : "false"}
              onClick={() => setAdvanced((open) => !open)}
            >
              <Icon name={advanced() ? "chevron-up" : "chevron-down"} size="sm" />
              {t("setup.advanced")}
            </button>

            <Show when={advanced()}>
              <div class="field-row">
                <label class="field">
                  <span class="field__label">{t("settings.providers.baseUrl")}</span>
                  <input
                    class="input mono"
                    name="connect_base_url"
                    inputmode="url"
                    placeholder={known(vendor())?.api ?? ""}
                    value={baseUrl()}
                    onInput={(event) => setBaseUrl(event.currentTarget.value)}
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("settings.providers.protocol")}</span>
                  <select
                    class="input"
                    name="connect_protocol"
                    value={protocol()}
                    onChange={(event) => setProtocol(event.currentTarget.value)}
                  >
                    <option value="">{t("settings.providers.protocol.default")}</option>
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
                <span class="field__label">{t("settings.providers.thinking")}</span>
                <select
                  class="input"
                  name="connect_thinking"
                  value={thinking()}
                  onChange={(event) => setThinking(event.currentTarget.value)}
                >
                  <option value="">{t("bot.model.default")}</option>
                  <For each={LEVELS}>
                    {(level) => <option value={level}>{t(`level.${level}`)}</option>}
                  </For>
                </select>
              </label>
            </Show>

            <Show when={addError()}>
              <p class="field__error" role="alert">
                {addError()}
              </p>
            </Show>

            <div class="model-add__actions">
              <button
                class="btn btn--quiet"
                type="button"
                onClick={() => {
                  setAdding(false);
                  setAdvanced(false);
                  setAddError(null);
                  setApiKey("");
                  setBaseUrl("");
                  setProtocol("");
                  setThinking("");
                }}
              >
                {t("common.cancel")}
              </button>
              <button class="btn btn--primary" type="submit" disabled={props.busy}>
                {props.busy ? t("setup.connecting") : t("setup.connect")}
              </button>
            </div>
          </form>
        </Show>
      </Show>

      <Show when={!props.admin}>
        <p class="panel__note">{t("settings.providers.adminOnly")}</p>
      </Show>
    </section>
  );
}

// One Model inside its Provider. A manual Provider's Model may state a thinking
// mapping, and an Admin edits it here; a catalog vendor's Model keeps the values
// its catalog entry derives, so no editor is offered for it.
function ModelLine(props: {
  model: Model;
  vendors: CatalogVendor[];
  admin: boolean;
  manuals: boolean;
  busy: boolean;
  onThinking: (
    model: string,
    levels: { level: ThinkingLevel; api: string | null }[] | null,
  ) => Promise<boolean>;
}) {
  const model = () => props.model;
  // A current Space always sends `thinking` (null for a Model without one); an
  // older Space omits it, and its omission is the only sign that this client
  // cannot edit the Model's thinking.
  const known = () => model() as Model & { thinking?: Model["thinking"] };
  const hasThinkingField = () => "thinking" in known();
  const [open, setOpen] = createSignal(false);
  const [rows, setRows] = createSignal<Record<string, ThinkingRow> | null>(null);
  const [saved, setSaved] = createSignal(false);

  const draft = createMemo(() => {
    const value = known();
    if (!("thinking" in value)) return null;
    return value.thinking == null ? emptyThinkingRows() : thinkingRows(value.thinking);
  });
  const row = (level: ThinkingLevel): ThinkingRow =>
    rows()?.[level] ?? draft()?.[level] ?? { offered: false, api: "" };
  const canSave = () => LEVELS.some((level) => level !== "off" && row(level).offered);

  function toggle() {
    const next = !open();
    setOpen(next);
    if (next) setRows(draft());
    setSaved(false);
  }

  async function save() {
    if (props.busy || !canSave()) return;
    const levels = LEVELS.filter((level) => row(level).offered).map((level) => {
      const value = row(level).api.trim();
      return { level, api: level === "off" || value === "" ? null : value };
    });
    if (await props.onThinking(model().id, levels)) setSaved(true);
  }

  async function reset() {
    if (props.busy) return;
    if (await props.onThinking(model().id, null)) setSaved(true);
  }

  const editable = () => props.admin && props.manuals && hasThinkingField();

  return (
    <div class="model-line">
      <span class="model-line__text">
        <span class="model-line__name">{model().name}</span>
        <Show when={editable()}>
          <button
            class="row-action"
            type="button"
            aria-expanded={open() ? "true" : "false"}
            onClick={toggle}
          >
            {t("settings.models.thinking")}
            <Icon name={open() ? "chevron-up" : "chevron-down"} size="sm" />
          </button>
        </Show>
      </span>

      <Show when={open()}>
        <div class="model-thinking">
          <span class="field__hint">{t("settings.models.thinking.hint")}</span>
          <div class="model-thinking__rows">
            <For each={LEVELS}>
              {(level) => (
                <div class="model-thinking__row">
                  <label class="check">
                    <input
                      type="checkbox"
                      name={`thinking_offered_${level}`}
                      checked={row(level).offered}
                      disabled={props.busy}
                      onChange={(event) =>
                        setRows({
                          ...(rows() ?? draft()),
                          [level]: { ...row(level), offered: event.currentTarget.checked },
                        })
                      }
                    />
                    <span>{t(`level.${level}`)}</span>
                  </label>
                  <input
                    class="input mono"
                    name={`thinking_api_${level}`}
                    value={level === "off" ? t("settings.models.thinking.off") : row(level).api}
                    placeholder={t("settings.models.thinking.value")}
                    aria-label={t("settings.models.thinking.valueFor", {
                      level: t(`level.${level}`),
                    })}
                    disabled={props.busy || level === "off" || !row(level).offered}
                    onInput={(event) =>
                      setRows({
                        ...(rows() ?? draft()),
                        [level]: { ...row(level), api: event.currentTarget.value },
                      })
                    }
                  />
                </div>
              )}
            </For>
          </div>
          <div class="row__actions">
            <Show when={known().thinking != null}>
              <button
                class="btn btn--quiet"
                type="button"
                disabled={props.busy}
                onClick={() => void reset()}
              >
                {t("settings.models.thinking.reset")}
              </button>
            </Show>
            <button
              class="btn btn--primary"
              type="button"
              disabled={props.busy || !canSave()}
              onClick={() => void save()}
            >
              {props.busy ? t("common.working") : t("common.save")}
            </button>
          </div>
          <Show when={saved()}>
            <span class="field__hint" role="status">
              {t("settings.models.thinking.done")}
            </span>
          </Show>
        </div>
      </Show>
    </div>
  );
}

// The Model section: one screen for everything about the Space's Models. The
// Providers the Space connected are rows; a row opens in place into its own
// editor; the Space's default Model is the one value the section states at the
// top. Adding a Provider is one action under the list, never a form that sits
// open beside it.
import { createEffect, createMemo, createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type {
  CatalogStatus,
  CatalogVendor,
  Model,
  Provider,
  ProviderProtocol,
  ThinkingLevel,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Icon from "@/shared/ui/Icon";
import ProviderConnectForm, { type CustomProviderInput } from "@/shared/ui/ProviderConnectForm";
import type { SettingsReadStatus } from "../model/store";
import InlineConfirm from "./InlineConfirm";
import CatalogSection from "./settings/CatalogSection";
import type { createModelSectionState } from "./settings/sectionState";

const USAGE_GUIDE =
  "https://github.com/suraciii/neha/blob/main/docs/usage.md#provider-costs-and-limits";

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
  state: ReturnType<typeof createModelSectionState>;
  providers: Provider[];
  models: Model[];
  vendors: CatalogVendor[];
  catalog: CatalogStatus | null;
  catalogLoadStatus: SettingsReadStatus;
  providersStatus: SettingsReadStatus;
  admin: boolean;
  busy: boolean;
  onCatalog: () => Promise<boolean>;
  onRefreshCatalog: () => Promise<void>;
  onRefreshProviders: () => Promise<void>;
  onNote: (note: MessageKey | null) => void;
  onConnect: (input: {
    vendor: string;
    apiKey: string;
    baseUrl: string | null;
    protocol: ProviderProtocol | null;
    thinking: ThinkingLevel | null;
  }) => Promise<boolean>;
  onProvider: (input: CustomProviderInput) => Promise<boolean>;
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
  const { armedRemove, setArmedRemove } = props.state;
  // The Provider whose row is open. One at a time: opening another closes it.
  const [open, setOpen] = createSignal<string | null>(null);
  // Whether the add form is open, and what it holds.
  const [adding, setAdding] = createSignal(false);
  // Whether the default Model's chooser is open.
  const [picking, setPicking] = createSignal(false);
  const [query, setQuery] = createSignal("");
  // Escape and a committed choice return focus to the value that opened the
  // chooser. A write disables that value for a moment, so the return waits.
  const [restoreFocus, setRestoreFocus] = createSignal(false);
  // The Provider whose key is being replaced and the draft key. The Provider an
  // Admin armed with a first press belongs to the dialog's section state, so a
  // phone's Back keeps that confirmation beside its row.
  const [replacing, setReplacing] = createSignal<string | null>(null);
  const [replacement, setReplacement] = createSignal("");
  // What the last accepted action did, so a quiet write still answers.
  const [note, setNote] = createSignal<string | null>(null);

  let trigger: HTMLButtonElement | undefined;
  let picker: HTMLDivElement | undefined;
  let search: HTMLInputElement | undefined;

  // The default Model's chooser covers the section while it is open, so Escape
  // closes it before it reaches the dialog that holds it.
  let removePicker: (() => void) | null = null;
  function showPicker(open: boolean, restore = false) {
    if (open === picking()) return;
    setRestoreFocus(false);
    setPicking(open);
    if (open) {
      setQuery("");
      removePicker = openShortcutLayer({
        id: "model-picker",
        close: () => showPicker(false, true),
      });
      queueMicrotask(() => {
        if (picking()) search?.focus();
      });
    } else {
      removePicker?.();
      removePicker = null;
      if (restore) setRestoreFocus(true);
    }
  }
  onCleanup(() => removePicker?.());

  createEffect(
    () => restoreFocus() && !picking() && !props.busy,
    (canRestore) => {
      if (!canRestore) return;
      queueMicrotask(() => {
        if (!restoreFocus() || picking() || props.busy) return;
        setRestoreFocus(false);
        if (trigger?.isConnected) trigger.focus();
      });
    },
  );

  // A press outside dismisses the chooser without taking the focus away from
  // the control the User pressed. It also cancels a return that is waiting for
  // an in-flight write to finish.
  onSettled(() => {
    const dismiss = (event: MouseEvent) => {
      const target = event.target;
      if (!(target instanceof Node)) return;
      if (trigger?.contains(target) || picker?.contains(target)) return;
      if (picking()) showPicker(false);
      else if (restoreFocus()) setRestoreFocus(false);
    };
    document.addEventListener("mousedown", dismiss);
    return () => document.removeEventListener("mousedown", dismiss);
  });

  const defaultModel = createMemo(() => props.models.find((model) => model.is_default));

  const modelsOf = (provider: string) =>
    props.models.filter((model) => model.provider === provider);

  const filteredGroups = createMemo(() => {
    const needle = query().trim().toLowerCase();
    return props.providers.flatMap((provider) => {
      const name = providerName(provider, props.vendors);
      const models = modelsOf(provider.id).filter(
        (model) =>
          model.name.trim().toLowerCase().includes(needle) ||
          name.trim().toLowerCase().includes(needle),
      );
      return models.length === 0 ? [] : [{ name, models }];
    });
  });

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
    setNote(null);
    if (await props.onRemove(provider)) {
      setArmedRemove(null);
      setOpen(null);
      setNote(t("settings.providers.removed"));
    }
  }

  function providerRemoval(provider: Provider) {
    return (
      <InlineConfirm
        armed={armedRemove() === provider.id}
        label={t("settings.providers.remove")}
        confirmLabel={t("settings.providers.remove.confirm")}
        hint={t("settings.providers.remove.hint")}
        disabled={props.busy}
        actionClass="row-action row-action--danger"
        onArm={() => setArmedRemove(provider.id)}
        onCancel={() => setArmedRemove(null)}
        onConfirm={() => remove(provider.id)}
      />
    );
  }

  async function makeDefault(model: string) {
    if (props.busy || !picking()) return;
    setNote(null);
    showPicker(false, true);
    if (await props.onDefault(model)) setNote(t("settings.models.setDefault.done"));
  }

  function enabledRadios(): HTMLInputElement[] {
    return Array.from(
      picker?.querySelectorAll<HTMLInputElement>('input[type="radio"]:not(:disabled)') ?? [],
    );
  }

  function pickerKeyDown(event: KeyboardEvent) {
    if (event.isComposing) return;
    const target = event.target;
    if (target instanceof HTMLInputElement && target.type === "search") {
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        const radios = enabledRadios();
        const next = event.key === "ArrowDown" ? radios[0] : radios.at(-1);
        if (!next) return;
        event.preventDefault();
        next.focus();
        return;
      }
      if (event.key === "Enter") {
        const matches = filteredGroups().reduce((count, group) => count + group.models.length, 0);
        const only = enabledRadios()[0];
        if (matches !== 1 || !only) return;
        event.preventDefault();
        void makeDefault(only.value);
      }
      return;
    }
    if (!(target instanceof HTMLInputElement) || target.type !== "radio" || target.disabled) {
      return;
    }
    if (event.key === " " || event.key === "Enter") {
      event.preventDefault();
      void makeDefault(target.value);
      return;
    }
    const step =
      event.key === "ArrowDown" || event.key === "ArrowRight"
        ? 1
        : event.key === "ArrowUp" || event.key === "ArrowLeft"
          ? -1
          : 0;
    if (step === 0) return;
    // The browser's own radio handling checks the next row, which would save
    // while the User is only moving through the choices. Move focus instead.
    event.preventDefault();
    const radios = enabledRadios();
    const at = radios.indexOf(target);
    if (at === -1) return;
    radios[(at + step + radios.length) % radios.length]?.focus();
  }

  return (
    <section class="settings-section" aria-label={t("settings.section.models")}>
      <div class="model-head">
        <h2 class="settings-section__title">{t("settings.section.models")}</h2>
        <button
          ref={trigger}
          class="model-default"
          type="button"
          aria-haspopup="dialog"
          aria-expanded={picking() ? "true" : "false"}
          disabled={!props.admin || props.models.length === 0 || props.busy}
          onClick={() => showPicker(!picking(), true)}
        >
          <span class="model-default__label">{t("settings.models.default")}</span>
          <span>{defaultModel()?.name ?? t("settings.models.default.none")}</span>
          <Icon name={picking() ? "chevron-up" : "chevron-down"} size="sm" />
        </button>
        <Show when={picking()}>
          <div
            ref={picker}
            class="model-picker"
            role="dialog"
            aria-label={t("settings.models.default.title")}
            tabindex="-1"
            onKeyDown={pickerKeyDown}
          >
            <p class="model-picker__title">{t("settings.models.default.title")}</p>
            <input
              ref={search}
              class="input model-picker__search"
              type="search"
              name="default_model_search"
              aria-label={t("settings.models.default.search")}
              placeholder={t("settings.models.default.search")}
              autocomplete="off"
              value={query()}
              onInput={(event) => setQuery(event.currentTarget.value)}
            />
            <Show
              when={filteredGroups().length > 0}
              fallback={
                <p class="model-picker__empty" role="status">
                  {t("settings.models.default.empty", { query: query().trim() })}
                </p>
              }
            >
              <div
                class="model-picker__list"
                role="radiogroup"
                aria-label={t("settings.models.default.title")}
              >
                <For each={filteredGroups()}>
                  {(group) => (
                    <>
                      <p class="model-picker__group">{group.name}</p>
                      <For each={group.models}>
                        {(model) => (
                          <label
                            class={`model-picker__row${model.is_default ? " is-active" : ""}`}
                            title={
                              model.tools ? undefined : t("settings.models.setDefault.noTools")
                            }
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
                    </>
                  )}
                </For>
              </div>
            </Show>
          </div>
        </Show>
      </div>

      <Show when={!defaultModel() && props.models.length > 0}>
        <p class="field__hint field__hint--warn">{t("settings.models.default.hint")}</p>
      </Show>

      <p class="panel__note settings-models__usage">
        {t("settings.models.usage.note")}{" "}
        <a href={USAGE_GUIDE} target="_blank" rel="noopener noreferrer">
          {t("settings.models.usage.link")}
        </a>
      </p>

      <Show when={note()}>
        <p class="dialog__note" role="status">
          {note()}
        </p>
      </Show>

      <Show when={props.providersStatus === "error"}>
        <div class="panel__foot panel__foot--end">
          <p class="panel__note">{t("settings.read.error")}</p>
          <button
            class="btn btn--quiet"
            type="button"
            disabled={props.busy || props.providersStatus === "loading"}
            onClick={() => void props.onRefreshProviders()}
          >
            {t("common.retry")}
          </button>
        </div>
      </Show>
      <Show when={props.providersStatus === "idle" || props.providersStatus === "loading"}>
        <p class="rows__empty" role="status">
          {t("common.loading")}
        </p>
      </Show>
      <Show when={props.providers.length > 0}>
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
                    <Show when={!props.admin || armedRemove() !== provider.id}>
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
                    </Show>
                    <Show when={props.admin}>{providerRemoval(provider)}</Show>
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
                          {props.busy ? t("common.working") : t("settings.providers.refresh")}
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

      <Show when={props.providersStatus === "ready" && props.providers.length === 0}>
        <div class="side-empty">
          <p class="side-empty__title">{t("settings.providers.empty.title")}</p>
          <p class="side-empty__text">{t("settings.providers.empty.text")}</p>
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
                setOpen(null);
                setAdding(true);
              }}
            >
              <Icon name="plus" size="sm" />
              {t("settings.providers.add")}
            </button>
          }
        >
          <div class="model-add">
            <span class="model-add__title">{t("settings.providers.add")}</span>
            <ProviderConnectForm
              vendors={props.vendors}
              busy={props.busy}
              cancelInCustom
              onConnect={async (input) => {
                setNote(null);
                const done = await props.onConnect(input);
                if (done) {
                  setAdding(false);
                  setNote(t("settings.providers.added"));
                }
                return done;
              }}
              onProvider={async (input) => {
                setNote(null);
                const done = await props.onProvider(input);
                if (done) {
                  setAdding(false);
                  setNote(t("settings.providers.added"));
                }
                return done;
              }}
              onCancel={() => setAdding(false)}
              submitLabel={t("setup.connect")}
            />
          </div>
        </Show>
      </Show>

      <Show when={!props.admin}>
        <p class="panel__note">{t("settings.providers.adminOnly")}</p>
      </Show>

      <CatalogSection
        catalog={props.catalog}
        status={props.catalogLoadStatus}
        admin={props.admin}
        busy={props.busy}
        onCatalog={props.onCatalog}
        onRefresh={props.onRefreshCatalog}
        onNote={(note) => {
          setNote(null);
          props.onNote(note);
        }}
      />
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

import { createEffect, createSignal, For, Show } from "solid-js";
import type {
  CatalogVendor,
  Model,
  ModelOverrideField,
  ModelOverrides,
  Provider,
  ProviderProtocol,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { modelEnabled, providerDisplayName, providerEnabled } from "@/shared/lib/modelPresentation";
import ActionMenu from "@/shared/ui/ActionMenu";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import ProviderMark from "@/shared/ui/ProviderMark";
import ModelRow from "./ModelRow";

// A Provider's state in the connected list: available, or paused by an Admin.
function ProviderStatus(props: { enabled: boolean }) {
  return (
    <span class={props.enabled ? "provider-card__state" : "provider-card__state is-paused"}>
      <span class="dot" aria-hidden="true" />
      {props.enabled ? t("settings.providers.configured") : t("settings.providers.paused")}
    </span>
  );
}

// One connected Provider: its identity in the head, its Models in the body. The
// head keeps the two frequent controls (open, more); the menu keeps the
// maintenance actions out of the row's way.
export default function ProviderCard(props: {
  provider: Provider;
  models: Model[];
  vendors: CatalogVendor[];
  admin: boolean;
  busy: boolean;
  armedRemove: string | null;
  onArmRemove: (provider: string) => void;
  onCancelRemove: () => void;
  onRemove: (provider: string) => Promise<unknown>;
  onRefresh: (provider: string) => Promise<unknown>;
  onReplaceKey: (provider: string, apiKey: string) => Promise<boolean>;
  onEdit: (
    provider: string,
    changes: { enabled?: boolean; name?: string; base_url?: string; protocol?: ProviderProtocol },
  ) => Promise<boolean>;
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onDefault?: (model: string) => Promise<boolean>;
  // How many of the Provider's Models are enabled, before the reader's filter.
  enabledCount?: number;
  // Whether this Provider holds the Space's default Model, which cannot be
  // paused out from under the Space.
  holdsDefault?: boolean;
  // Whether the caller is showing only enabled Models.
  onlyEnabled?: boolean;
  // The surface that lists the cards owns which one is open: a Provider write
  // replaces the record object, and the card must keep the state the reader
  // left it in rather than collapsing under them.
  open: boolean;
  onToggle: (open: boolean) => void;
  // A disabled Personal Provider may still be removed, but not edited or
  // refreshed until an Admin allows Personal Providers again.
  maintain?: boolean;
  // The number of Models the Provider holds, before the reader's filter.
  total?: number;
}) {
  const [query, setQuery] = createSignal("");
  const [replacing, setReplacing] = createSignal(false);
  const [replacement, setReplacement] = createSignal("");
  const [showReplacement, setShowReplacement] = createSignal(false);
  const [renaming, setRenaming] = createSignal(false);
  const [rename, setRename] = createSignal("");
  // A key draft belongs to the permission that opened it. When the Space stops
  // allowing Personal Provider maintenance, the draft goes with the form.
  createEffect(
    () => props.maintain,
    (maintain) => {
      if (maintain === false) {
        setReplacing(false);
        setReplacement("");
        setRenaming(false);
        setRename("");
      }
    },
  );
  const name = () => providerDisplayName(props.provider, props.vendors);
  const enabled = () => providerEnabled(props.provider);
  const total = () => props.total ?? props.models.length;
  const enabledCount = () =>
    props.enabledCount ?? props.models.filter((model) => modelEnabled(model)).length;
  const models = () => props.models;
  const shown = () => {
    const needle = query().trim().toLowerCase();
    if (needle === "") return models();
    return models().filter(
      (model) =>
        model.name.toLowerCase().includes(needle) ||
        (model.display_name ?? "").toLowerCase().includes(needle),
    );
  };

  async function renameProvider() {
    const next = rename().trim();
    if (props.busy) return;
    // An empty name clears the custom one and returns the catalog or endpoint
    // name the reader already knows.
    if (await props.onEdit(props.provider.id, { name: next })) {
      setRenaming(false);
      setRename("");
    }
  }

  async function replaceKey() {
    if (props.busy || replacement().trim() === "") return;
    if (await props.onReplaceKey(props.provider.id, replacement().trim())) {
      setReplacing(false);
      setReplacement("");
      setShowReplacement(false);
    }
  }

  return (
    <article
      class={["provider-card", props.open ? "is-open" : "", enabled() ? "" : "is-paused"]
        .filter(Boolean)
        .join(" ")}
    >
      <header class="provider-card__head">
        <ProviderMark name={name()} />
        <div class="provider-card__identity">
          <h3 class="provider-card__name">{name()}</h3>
          <p class="provider-card__meta">
            <ProviderStatus enabled={enabled()} />
            <span aria-hidden="true">·</span>
            <span>
              {enabledCount() === total()
                ? t("settings.models.providerModels", { count: total() })
                : t("settings.models.providerEnabledCount", {
                    enabled: enabledCount(),
                    total: total(),
                  })}
            </span>
          </p>
        </div>
        <div class="provider-card__actions">
          <Show
            when={props.armedRemove === props.provider.id}
            fallback={
              <>
                <button
                  class="row-action provider-card__expand"
                  type="button"
                  aria-expanded={props.open ? "true" : "false"}
                  aria-label={
                    props.open ? t("settings.models.collapse") : t("settings.models.group")
                  }
                  onClick={() => props.onToggle(!props.open)}
                >
                  <span>
                    {props.open ? t("settings.models.collapse") : t("settings.models.group")}
                  </span>
                  <Icon name={props.open ? "chevron-up" : "chevron-down"} size="sm" />
                </button>
                <Show when={props.admin}>
                  <ActionMenu
                    label={t("settings.models.provider.more", { name: name() })}
                    actionClass="icon-btn"
                    items={[
                      ...(props.maintain === false
                        ? []
                        : [
                            {
                              label: t("settings.providers.refresh"),
                              icon: "repeat" as const,
                              disabled: props.busy,
                              onSelect: () => {
                                props.onToggle(true);
                                void props.onRefresh(props.provider.id);
                              },
                            },
                            {
                              label: t("settings.providers.rename"),
                              icon: "edit" as const,
                              disabled: props.busy,
                              onSelect: () => {
                                props.onToggle(true);
                                setRename(props.provider.name ?? "");
                                setReplacing(false);
                                setReplacement("");
                                setShowReplacement(false);
                                setRenaming(true);
                              },
                            },
                            {
                              label: t("settings.providers.replace"),
                              icon: "key" as const,
                              disabled: props.busy,
                              onSelect: () => {
                                props.onToggle(true);
                                setRenaming(false);
                                setRename("");
                                setShowReplacement(false);
                                setReplacing(true);
                              },
                            },
                            {
                              label:
                                enabled() && props.holdsDefault
                                  ? t("settings.providers.pause.default")
                                  : enabled()
                                    ? t("settings.providers.pause")
                                    : t("settings.providers.enable"),
                              icon: enabled() ? ("pause" as const) : ("play" as const),
                              disabled: props.busy || (enabled() && props.holdsDefault === true),
                              onSelect: () =>
                                void props.onEdit(props.provider.id, { enabled: !enabled() }),
                            },
                          ]),
                      {
                        label: t("settings.providers.remove"),
                        icon: "trash" as const,
                        danger: true,
                        disabled: props.busy,
                        onSelect: () => props.onArmRemove(props.provider.id),
                      },
                    ]}
                  />
                </Show>
              </>
            }
          >
            <InlineConfirm
              armed
              label={t("settings.providers.remove")}
              confirmLabel={t("settings.providers.remove.confirm")}
              hint={t("settings.providers.remove.hint")}
              disabled={props.busy}
              actionClass="row-action row-action--danger"
              onArm={() => props.onArmRemove(props.provider.id)}
              onCancel={props.onCancelRemove}
              onConfirm={async () => {
                await props.onRemove(props.provider.id);
              }}
            />
          </Show>
        </div>
      </header>

      <Show when={props.open}>
        <div class="provider-card__body">
          <Show when={renaming() && props.maintain !== false}>
            <form
              class="provider-replace"
              onSubmit={(event) => {
                event.preventDefault();
                void renameProvider();
              }}
            >
              <input
                class="input"
                name="provider_name"
                type="text"
                autocomplete="off"
                aria-label={t("settings.providers.rename.label")}
                placeholder={t("settings.providers.rename.placeholder")}
                value={rename()}
                onInput={(event) => setRename(event.currentTarget.value)}
              />
              <button
                class="btn btn--quiet"
                type="button"
                onClick={() => {
                  setRenaming(false);
                  setRename("");
                }}
              >
                {t("common.cancel")}
              </button>
              <button class="btn btn--primary" type="submit" disabled={props.busy}>
                {props.busy ? t("common.working") : t("common.save")}
              </button>
              <span class="field__hint provider-replace__hint">
                {t("settings.providers.rename.clearHint")}
              </span>
            </form>
          </Show>

          <Show when={replacing() && props.maintain !== false}>
            <form
              class="provider-replace"
              onSubmit={(event) => {
                event.preventDefault();
                void replaceKey();
              }}
            >
              <input
                class="input"
                name="replace_api_key"
                type={showReplacement() ? "text" : "password"}
                autocomplete="off"
                aria-label={t("settings.providers.replace.label")}
                value={replacement()}
                onInput={(event) => setReplacement(event.currentTarget.value)}
              />
              <button
                class="icon-btn"
                type="button"
                aria-label={showReplacement() ? t("setup.apiKey.hide") : t("setup.apiKey.show")}
                title={showReplacement() ? t("setup.apiKey.hide") : t("setup.apiKey.show")}
                aria-pressed={showReplacement() ? "true" : "false"}
                onClick={() => setShowReplacement((shown) => !shown)}
              >
                <Icon name={showReplacement() ? "eye-off" : "eye"} size="sm" />
              </button>
              <button
                class="btn btn--quiet"
                type="button"
                onClick={() => {
                  setReplacing(false);
                  setReplacement("");
                  setShowReplacement(false);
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

          <div class="provider-card__tools">
            <label class="model-row__search">
              <Icon name="search" size="sm" />
              <input
                class="input"
                type="search"
                name={`model_search_${props.provider.id}`}
                aria-label={t("settings.models.search")}
                placeholder={t("settings.models.search")}
                autocomplete="off"
                value={query()}
                onInput={(event) => setQuery(event.currentTarget.value)}
              />
            </label>
          </div>

          <Show
            when={models().length > 0}
            fallback={
              <p class="rows__empty">
                {props.onlyEnabled === true && total() > 0
                  ? t("settings.models.filter.empty")
                  : t("settings.models.empty.provider")}
              </p>
            }
          >
            <div class="model-list">
              <For each={shown()}>
                {(model) => (
                  <ModelRow
                    model={model}
                    vendor={props.provider.vendor}
                    protocol={props.provider.protocol}
                    admin={props.admin}
                    busy={props.busy}
                    configurable={props.maintain !== false}
                    providerEnabled={enabled()}
                    onSet={props.onSet}
                    onReset={props.onReset}
                    onDefault={enabled() ? props.onDefault : undefined}
                  />
                )}
              </For>
              <Show when={shown().length === 0}>
                <p class="rows__empty" role="status">
                  {t("search.empty", { query: query().trim() })}
                </p>
              </Show>
            </div>
          </Show>
        </div>
      </Show>
    </article>
  );
}

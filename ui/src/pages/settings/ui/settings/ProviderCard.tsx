import { createEffect, createSignal, For, Show } from "solid-js";
import type {
  CatalogVendor,
  Model,
  ModelOverrideField,
  ModelOverrides,
  Provider,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { providerDisplayName } from "@/shared/lib/modelPresentation";
import ActionMenu from "@/shared/ui/ActionMenu";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import ProviderMark from "@/shared/ui/ProviderMark";
import ModelRow from "./ModelRow";

// A Provider's state in the connected list. PR-1 has no pause control yet, so a
// connected Provider states the one status it has.
function ProviderStatus() {
  return (
    <span class="provider-card__state">
      <span class="dot" aria-hidden="true" />
      {t("settings.providers.configured")}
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
  onSet: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onReset: (model: string, fields: ModelOverrideField[]) => Promise<boolean>;
  onDefault?: (model: string) => Promise<boolean>;
  // The surface that lists the cards owns which one is open: a Provider write
  // replaces the record object, and the card must keep the state the reader
  // left it in rather than collapsing under them.
  open: boolean;
  onToggle: (open: boolean) => void;
  // A disabled Personal Provider may still be removed, but not edited or
  // refreshed until an Admin allows Personal Providers again.
  maintain?: boolean;
}) {
  const [query, setQuery] = createSignal("");
  const [replacing, setReplacing] = createSignal(false);
  const [replacement, setReplacement] = createSignal("");
  // A key draft belongs to the permission that opened it. When the Space stops
  // allowing Personal Provider maintenance, the draft goes with the form.
  createEffect(
    () => props.maintain,
    (maintain) => {
      if (maintain === false) {
        setReplacing(false);
        setReplacement("");
      }
    },
  );
  const name = () => providerDisplayName(props.provider, props.vendors);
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

  async function replaceKey() {
    if (props.busy || replacement().trim() === "") return;
    if (await props.onReplaceKey(props.provider.id, replacement().trim())) {
      setReplacing(false);
      setReplacement("");
    }
  }

  return (
    <article class={props.open ? "provider-card is-open" : "provider-card"}>
      <header class="provider-card__head">
        <ProviderMark name={name()} />
        <div class="provider-card__identity">
          <h3 class="provider-card__name">{name()}</h3>
          <p class="provider-card__meta">
            <ProviderStatus />
            <span aria-hidden="true">·</span>
            <span>{t("settings.models.providerModels", { count: models().length })}</span>
          </p>
        </div>
        <div class="provider-card__actions">
          <Show
            when={props.armedRemove === props.provider.id}
            fallback={
              <>
                <button
                  class="row-action"
                  type="button"
                  aria-expanded={props.open ? "true" : "false"}
                  onClick={() => props.onToggle(!props.open)}
                >
                  {props.open ? t("settings.models.collapse") : t("settings.models.group")}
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
                              label: t("settings.providers.replace"),
                              icon: "key" as const,
                              disabled: props.busy,
                              onSelect: () => {
                                props.onToggle(true);
                                setReplacing(true);
                              },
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
                  setReplacing(false);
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
            fallback={<p class="rows__empty">{t("settings.models.empty.provider")}</p>}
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
                    onSet={props.onSet}
                    onReset={props.onReset}
                    onDefault={props.onDefault}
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

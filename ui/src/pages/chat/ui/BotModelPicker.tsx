// The Bot page's Model value: one line that names the Model and its thinking
// level, and the chooser that opens under it. The chooser is one surface for
// both choices, split into the Models on the left and the levels the chosen
// Model accepts on the right, because a level means nothing without its Model.
import { createMemo, createSignal, For, Show } from "solid-js";
import type { Model, Provider, ProviderScope, ThinkingLevel } from "@/shared/api";
import { t } from "@/shared/i18n";
import { deprecated, metadataUnavailable } from "@/shared/lib/domain";
import { formatModelRate } from "@/shared/lib/usage";
import Icon from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";

const SCOPE_ORDER: ProviderScope[] = ["deployment", "space", "personal"];

function scopeRank(scope?: ProviderScope): number {
  const rank = SCOPE_ORDER.indexOf(scope ?? "space");
  return rank === -1 ? 1 : rank;
}

function scopeLabel(scope: ProviderScope): string {
  if (scope === "deployment") return t("bot.model.scope.deployment");
  if (scope === "personal") return t("bot.model.scope.personal");
  return t("bot.model.scope.space");
}

interface BotModelPickerProps {
  // The Models the Space offers, in the order the catalog lists them.
  models: Model[];
  // The Providers those Models belong to, so the list can group by Provider.
  providers: Provider[];
  // Whether this Bot is strictly private (owner_only and not in any Group).
  // Personal Models are disabled when false.
  privateBot?: boolean;
  // The Bot's own Model and thinking level. Empty follows the Space's default.
  model: string;
  // The name of the Model the Bot holds when the Space no longer lists it.
  modelName?: string;
  thinking: string;
  // The Space's resolved default, when the Bot follows it.
  defaultThinking?: ThinkingLevel | null;
  // The levels the effective Model accepts, cheapest first.
  levels: ThinkingLevel[];
  busy: boolean;
  // Picks a Model; the panel keeps the level one the Model accepts and saves.
  onModel: (model: string) => void;
  // Picks a level; empty follows the Space's default.
  onThinking: (thinking: string) => void;
}

// The name a reader recognizes for a Provider: the host it speaks to, which is
// the one word a manual and a catalog Provider both have. A Provider the Space
// no longer lists keeps its identifier rather than vanishing.
function providerName(providers: Provider[], id: string): string {
  const provider = providers.find((known) => known.id === id);
  if (provider === undefined) return id;
  try {
    return new URL(provider.base_url).host || provider.vendor || id;
  } catch {
    return provider.vendor ?? id;
  }
}

// A Model's context window in the short form its row has room for.
function tokenCount(tokens: number): string {
  if (tokens >= 1_000_000) return `${Math.round(tokens / 100_000) / 10}M`;
  if (tokens >= 1_000) return `${Math.round(tokens / 1_000)}K`;
  return String(tokens);
}

// What one Model can do, in the gray words beside its name in the chooser.
function abilities(model: Model): string {
  const parts = [
    t("bot.model.context", { limit: tokenCount(model.context_limit) }),
    model.reads_images ? t("bot.model.meta.images") : t("bot.model.meta.noImages"),
    model.tools ? t("bot.model.meta.tools") : t("bot.model.meta.noTools"),
  ];
  const rate = formatModelRate(model.pricing);
  if (rate) parts.push(rate);
  return parts.join(" · ");
}

export default function BotModelPicker(props: BotModelPickerProps) {
  const [picking, setPicking] = createSignal(false);
  const [query, setQuery] = createSignal("");
  let trigger: HTMLButtonElement | undefined;
  let picker: HTMLDivElement | undefined;
  let search: HTMLInputElement | undefined;

  // Closing puts the keyboard back on the value that opened the chooser, the
  // way the chooser's own control does. The popover owns Escape and an outside
  // press, so both arrive here.
  function close(restoreFocus: boolean) {
    if (!picking()) return;
    setPicking(false);
    setQuery("");
    if (restoreFocus) queueMicrotask(() => trigger?.focus());
  }

  function toggle() {
    if (picking()) {
      close(true);
      return;
    }
    if (props.busy || props.models.length === 0) return;
    setQuery("");
    setPicking(true);
    // Opening lands on the search field, where a keyboard reader can narrow the
    // list before stepping into it.
    queueMicrotask(() => search?.focus());
  }

  // The Models grouped by scope (when more than one scope is available) and
  // Provider, in catalog order. The search narrows a group to the Models whose
  // name or identifier holds the typed words; the follow-default row is not a
  // Model and stays above the list.
  const multiScope = createMemo(() => {
    const scopes = new Set(props.models.map((model) => model.scope ?? "space"));
    return scopes.size > 1;
  });

  const groups = createMemo(() => {
    const needle = query().trim().toLowerCase();
    const grouped: { provider: string; scope: ProviderScope; models: Model[] }[] = [];
    for (const model of props.models) {
      if (
        needle !== "" &&
        !model.name.toLowerCase().includes(needle) &&
        !model.id.toLowerCase().includes(needle) &&
        !(model.display_name ?? "").toLowerCase().includes(needle)
      ) {
        continue;
      }
      const scope: ProviderScope = model.scope ?? "space";
      let group = grouped.find(
        (known) => known.provider === model.provider && known.scope === scope,
      );
      if (group === undefined) {
        group = { provider: model.provider, scope, models: [] };
        grouped.push(group);
      }
      group.models.push(model);
    }
    if (multiScope()) {
      grouped.sort((left, right) => scopeRank(left.scope) - scopeRank(right.scope));
    }
    return grouped;
  });

  const personalBlocked = (model: Model) =>
    (model.scope ?? "space") === "personal" && props.privateBot === false;

  const noMatch = () => query().trim() !== "" && groups().length === 0;

  const followsDefault = () => props.models.some((model) => model.is_default);
  const gone = () => props.model !== "" && !props.models.some((known) => known.id === props.model);

  // The value says what the Bot uses. A Bot that follows a Space default says
  // so rather than naming a Model the User never chose.
  function value(): string {
    if (gone()) {
      return props.modelName
        ? `${props.modelName} · ${t("bot.model.unavailable")}`
        : t("bot.model.unavailable");
    }
    if (props.model === "" && !followsDefault()) return t("bot.model.none");
    const model =
      props.model === ""
        ? t("bot.model.default")
        : (props.models.find((known) => known.id === props.model)?.display_name ??
          props.models.find((known) => known.id === props.model)?.name ??
          props.model);
    if (props.thinking === "") {
      return props.defaultThinking
        ? `${model} · ${t("bot.model.thinking.runsAt", {
            level: t(`level.${props.defaultThinking}`),
          })}`
        : model;
    }
    return `${model} · ${t(`level.${props.thinking as ThinkingLevel}`)}`;
  }

  function chooseModel(model: string) {
    if (!picking() || props.busy) return;
    props.onModel(model);
  }

  function chooseThinking(thinking: string) {
    if (!picking() || props.busy) return;
    props.onThinking(thinking);
  }

  // The browser's own arrow handling checks the next radio, which here would
  // save on every arrow: a keyboard reader could not look at the list. Move the
  // focus instead, and let Space commit the choice.
  function onPickerKeyDown(event: KeyboardEvent) {
    const step =
      event.key === "ArrowDown" || event.key === "ArrowRight"
        ? 1
        : event.key === "ArrowUp" || event.key === "ArrowLeft"
          ? -1
          : 0;
    if (step === 0) return;
    event.preventDefault();
    const radios = Array.from(
      picker?.querySelectorAll<HTMLInputElement>('input[type="radio"]:not(:disabled)') ?? [],
    );
    const at = radios.indexOf(document.activeElement as HTMLInputElement);
    if (at === -1) return;
    radios[(at + step + radios.length) % radios.length]?.focus();
  }

  return (
    <div class="bot-model">
      <button
        ref={trigger}
        class="bot-model__trigger"
        type="button"
        aria-haspopup="dialog"
        aria-expanded={picking() ? "true" : "false"}
        disabled={props.busy || props.models.length === 0}
        onClick={toggle}
      >
        <span>{value()}</span>
        <Icon name={picking() ? "chevron-up" : "chevron-down"} size="sm" />
      </button>
      <Popover
        anchor={trigger}
        open={picking()}
        onClose={() => close(true)}
        maxWidth={470}
        role="dialog"
        label={t("bot.model.picker")}
        class="bot-model__picker"
      >
        <div ref={picker} class="bot-model__body">
          <div class="bot-model__panes">
            <div class="bot-model__pane">
              <p class="bot-model__head">{t("bot.section.model")}</p>
              <input
                ref={search}
                class="input bot-model__search"
                type="search"
                name="bot_model_search"
                aria-label={t("search.placeholder")}
                placeholder={t("search.placeholder")}
                autocomplete="off"
                value={query()}
                onInput={(event) => setQuery(event.currentTarget.value)}
              />
              <div
                class="bot-model__list bot-model__list--models"
                role="radiogroup"
                aria-label={t("bot.section.model")}
              >
                <label class="bot-model__row">
                  <input
                    class="bot-model__radio"
                    type="radio"
                    name="bot_model"
                    value=""
                    checked={props.model === ""}
                    disabled={props.busy || !followsDefault()}
                    onChange={() => chooseModel("")}
                    onKeyDown={onPickerKeyDown}
                  />
                  <span class="bot-model__name">{t("bot.model.follow")}</span>
                  <Show when={props.model === ""}>
                    <Icon name="check" size="sm" />
                  </Show>
                </label>
                <Show when={!followsDefault()}>
                  <p class="bot-model__note">{t("bot.model.noDefault")}</p>
                </Show>
                <div class="bot-model__separator" />
                <For each={groups()}>
                  {(group, index) => (
                    <>
                      <Show
                        when={
                          multiScope() &&
                          (index() === 0 || groups()[index() - 1]?.scope !== group.scope)
                        }
                      >
                        <p class="bot-model__scope">{scopeLabel(group.scope)}</p>
                      </Show>
                      <p class="bot-model__group">
                        {providerName(props.providers, group.provider)}
                      </p>
                      <For each={group.models}>
                        {(model) => (
                          <label
                            class="bot-model__row"
                            title={
                              personalBlocked(model)
                                ? t("bot.model.personalPrivateOnly")
                                : model.tools
                                  ? undefined
                                  : t("bot.model.noTools")
                            }
                          >
                            <input
                              class="bot-model__radio"
                              type="radio"
                              name="bot_model"
                              value={model.id}
                              checked={props.model === model.id}
                              disabled={props.busy || !model.tools || personalBlocked(model)}
                              onChange={() => chooseModel(model.id)}
                              onKeyDown={onPickerKeyDown}
                            />
                            <span class="bot-model__name">
                              <span>{model.display_name ?? model.name}</span>
                              <Show when={model.display_name && model.display_name !== model.name}>
                                <span class="bot-model__id mono">{model.name}</span>
                              </Show>
                            </span>
                            <span class="bot-model__meta">{abilities(model)}</span>
                            <span class="bot-model__marks">
                              <Show when={personalBlocked(model)}>
                                <span class="badge">{t("bot.model.personalPrivateOnly")}</span>
                              </Show>
                              <Show when={deprecated(model)}>
                                <span class="badge badge--warning">{t("model.deprecated")}</span>
                              </Show>
                              <Show when={metadataUnavailable(model)}>
                                <span class="badge">{t("model.metadataUnavailable")}</span>
                              </Show>
                            </span>
                            <Show when={props.model === model.id}>
                              <Icon name="check" size="sm" />
                            </Show>
                          </label>
                        )}
                      </For>
                    </>
                  )}
                </For>
                <Show when={noMatch()}>
                  <p class="bot-model__note" role="status">
                    {t("search.empty", { query: query().trim() })}
                  </p>
                </Show>
              </div>
            </div>

            <div class="bot-model__pane bot-model__pane--effort">
              <p class="bot-model__head">{t("bot.model.thinking")}</p>
              <div
                class="bot-model__list bot-model__list--thinking"
                role="radiogroup"
                aria-label={t("bot.model.thinking")}
              >
                <label class="bot-model__row">
                  <input
                    class="bot-model__radio"
                    type="radio"
                    name="bot_thinking"
                    value=""
                    checked={props.thinking === ""}
                    disabled={props.busy}
                    onChange={() => chooseThinking("")}
                    onKeyDown={onPickerKeyDown}
                  />
                  <span class="bot-model__name">{t("bot.model.thinking.follow")}</span>
                  <Show when={props.defaultThinking}>
                    <span class="bot-model__meta">
                      {t("bot.model.thinking.runsAt", {
                        level: t(`level.${props.defaultThinking as ThinkingLevel}`),
                      })}
                    </span>
                  </Show>
                  <Show when={props.thinking === ""}>
                    <Icon name="check" size="sm" />
                  </Show>
                </label>
                <For each={props.levels}>
                  {(level) => (
                    <label class="bot-model__row">
                      <input
                        class="bot-model__radio"
                        type="radio"
                        name="bot_thinking"
                        value={level}
                        checked={props.thinking === level}
                        disabled={props.busy}
                        onChange={() => chooseThinking(level)}
                        onKeyDown={onPickerKeyDown}
                      />
                      <span class="bot-model__name">{t(`level.${level}`)}</span>
                      <Show when={props.thinking === level}>
                        <Icon name="check" size="sm" />
                      </Show>
                    </label>
                  )}
                </For>
                <Show when={props.levels.length === 0}>
                  <p class="bot-model__note">
                    {gone() ? t("bot.model.unavailable.hint") : t("bot.model.thinking.none")}
                  </p>
                </Show>
              </div>
            </div>
          </div>
          <footer class="bot-model__foot">
            <button class="btn btn--quiet" type="button" onClick={() => close(true)}>
              {t("plugins.add.done")}
            </button>
          </footer>
        </div>
      </Popover>
    </div>
  );
}

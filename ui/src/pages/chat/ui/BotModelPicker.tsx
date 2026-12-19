// A Bot's Model value and the chooser that opens under it. The chooser is one
// 420px column: a search field, the Space default first, then the Models the
// Space offers grouped by Provider, and the thinking levels of the chosen Model
// as one segmented row at the foot. Choosing a Model or a level saves at once,
// so the surface has no Done step; Escape or a press outside closes it.
import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type { CatalogVendor, Model, Provider, ProviderScope, ThinkingLevel } from "@/shared/api";
import { t } from "@/shared/i18n";
import { deprecated, metadataUnavailable } from "@/shared/lib/domain";
import {
  modelEnabled,
  modelLabel,
  modelNeedsSource,
  modelProviderSource,
  modelSourceLabel,
  modelThinks,
  modelUsable,
  providerEnabled,
  providerSourceName,
} from "@/shared/lib/models";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import ModelCaps from "@/shared/ui/ModelCaps";
import Popover from "@/shared/ui/Popover";
import Radio from "@/shared/ui/Radio";
import SearchInput from "@/shared/ui/SearchInput";
import SegmentedControl from "@/shared/ui/SegmentedControl";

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

// The kind of control this value wears: a Settings-style row, or the quiet
// capsule beside the composer.
export type BotModelPickerVariant = "row" | "pill";

// A handle the Chat view holds on the composer's Model chooser so its own
// prompt can open the same control. It stays empty while no chooser is
// mounted or the chooser cannot open.
export interface ModelPickerHandle {
  open?: () => boolean;
}

interface BotModelPickerProps {
  // The Models the Space offers, in the order the catalog lists them.
  models: Model[];
  // The Providers those Models belong to, so the list can group by Provider.
  providers: Provider[];
  // The catalog vendors, so a Provider groups under the name Readers know.
  vendors?: CatalogVendor[];
  // Whether this Bot is strictly private (owner_only and not in any Group).
  // Personal Models are disabled when false.
  privateBot?: boolean;
  // Whether the Space policy allows Personal Models. A false policy removes
  // them from the chooser instead of letting a pick fail at the Space.
  allowPersonalProviders?: boolean;
  // Whether the reader is a Space Admin, which chooses the empty state's exit.
  isAdmin?: boolean;
  // Opens Settings → Models from an empty chooser.
  onOpenModelsSettings?: () => void;
  // Opens Settings → Personal Models from an empty chooser.
  onOpenPersonalModelsSettings?: () => void;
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
  variant?: BotModelPickerVariant;
  // Filled with this chooser's opener while it is mounted.
  handle?: ModelPickerHandle;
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

  function openPicker(): boolean {
    if (picking()) return true;
    if (props.busy || props.models.length === 0) return false;
    setQuery("");
    setPicking(true);
    // Opening lands on the search field, where a keyboard reader can narrow the
    // list before stepping into it. An empty chooser has no search field, so
    // the keyboard lands on its exit or the empty state itself.
    queueMicrotask(() => {
      if (!picking()) return;
      const target = hasChoices()
        ? search
        : (picker?.querySelector<HTMLElement>(".bot-model__empty-actions button") ??
          picker?.querySelector<HTMLElement>(".bot-model__empty"));
      target?.focus();
    });
    return true;
  }

  function toggle() {
    if (picking()) {
      close(true);
      return;
    }
    openPicker();
  }

  // The Chat view may hand in a different handle object while the picker is
  // mounted; register the opener on whichever one is current and release only
  // the entry this picker wrote.
  createEffect(
    () => props.handle,
    (handle) => {
      if (handle === undefined) return;
      handle.open = openPicker;
      return () => {
        if (handle.open === openPicker) handle.open = undefined;
      };
    },
  );

  // The Models grouped by scope (when more than one scope is available) and
  // Provider, in catalog order. The search narrows a group to the Models whose
  // name or identifier holds the typed words; the follow-default row is not a
  // Model and stays above the list.
  const personalPolicyBlocked = (model: Model) =>
    (model.scope ?? "space") === "personal" && props.allowPersonalProviders === false;

  const multiScope = createMemo(() => {
    const scopes = new Set<ProviderScope>();
    for (const model of props.models) {
      if (!modelEnabled(model)) continue;
      if (personalPolicyBlocked(model)) continue;
      const provider = props.providers.find((known) => known.id === model.provider);
      if (provider !== undefined && !providerEnabled(provider)) continue;
      scopes.add(model.scope ?? "space");
    }
    return scopes.size > 1;
  });

  const providerName = (id: string) => {
    const provider = props.providers.find((known) => known.id === id);
    if (provider === undefined) return t("settings.models.provider.unknown");
    return providerSourceName(provider, props.vendors ?? [], props.providers);
  };

  // The Provider a row names when another Provider offers a Model with the
  // same label. A unique label keeps the group heading as its only source.
  const modelSource = (model: Model) =>
    modelNeedsSource(model, props.models)
      ? modelProviderSource(model, props.models, props.providers, props.vendors ?? [])
      : "";

  // The value a reader sees for a Model: its Provider joins it only when the
  // name alone would not say which Model is meant.
  const sourceLabel = (model: Model) =>
    modelSourceLabel(model, props.models, props.providers, props.vendors ?? []);

  const groups = createMemo(() => {
    const needle = query().trim().toLowerCase();
    const grouped: { provider: string; scope: ProviderScope; models: Model[] }[] = [];
    for (const model of props.models) {
      if (!modelEnabled(model)) continue;
      if (personalPolicyBlocked(model)) continue;
      const provider = props.providers.find((known) => known.id === model.provider);
      if (provider !== undefined && !providerEnabled(provider)) continue;
      if (
        needle !== "" &&
        !model.name.toLowerCase().includes(needle) &&
        !model.id.toLowerCase().includes(needle) &&
        !(model.display_name ?? "").toLowerCase().includes(needle) &&
        !providerName(model.provider).toLowerCase().includes(needle)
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
    return grouped.map((group) => ({
      ...group,
      heading: group.models.some((model) => !modelNeedsSource(model, props.models))
        ? providerName(group.provider)
        : null,
    }));
  });

  const personalBlocked = (model: Model) =>
    (model.scope ?? "space") === "personal" && props.privateBot === false;

  // A Model that cannot call tools, or a Personal Model this Bot may not use,
  // stays in the list but cannot be chosen. Every path that picks a Model asks
  // this one question, including Enter on the search field.
  const selectable = (model: Model) =>
    model.tools && modelEnabled(model) && !personalBlocked(model) && !personalPolicyBlocked(model);

  const noMatch = () => query().trim() !== "" && groups().length === 0;

  const followsDefault = () =>
    props.models.some((model) => model.is_default && !personalPolicyBlocked(model));
  const defaultModel = () =>
    props.models.find((model) => model.is_default && !personalPolicyBlocked(model));
  const gone = () => props.model !== "" && !props.models.some((known) => known.id === props.model);

  const chosen = () =>
    props.model === "" ? defaultModel() : props.models.find((known) => known.id === props.model);

  // Models this Bot can actually choose: enabled, on an enabled Provider, with
  // tools, and not a Personal Model blocked for a non-private Bot.
  const usableModels = createMemo(() =>
    props.models.filter((model) => selectable(model) && modelUsable(model, props.providers)),
  );

  // Whether the chooser has anything to offer: the Space default or at least
  // one usable Model. With neither, the popover shows a plain state and the
  // one way out instead of a search field and disabled controls.
  const hasChoices = createMemo(() => followsDefault() || usableModels().length > 0);

  type ModelMark = "paused" | "disabled" | "personalDisabled";

  // What is wrong with the pair the Bot holds now. A paused Provider hides its
  // Models from the list above but the value still names one, so the capsule
  // and the chooser's head must say why it cannot work.
  const currentMarks = createMemo(() => {
    const model = chosen();
    const marks: ModelMark[] = [];
    if (model === undefined) return marks;
    const provider = props.providers.find((known) => known.id === model.provider);
    if (provider !== undefined && !providerEnabled(provider)) marks.push("paused");
    if (!modelEnabled(model)) marks.push("disabled");
    if (personalPolicyBlocked(model)) marks.push("personalDisabled");
    return marks;
  });

  const markLabel = (mark: ModelMark) =>
    mark === "paused" ? t("settings.providers.paused") : t("model.disabled");

  // A mark names the next step when there is a choice to make, and the plain
  // state when the chooser has nothing to offer.
  const markHint = (mark: ModelMark, empty = false) => {
    if (mark === "paused") return t("bot.model.paused.hint");
    if (mark === "disabled") return t("bot.model.disabled.hint");
    return empty ? t("bot.model.personalDisabled.empty") : t("bot.model.personalDisabled.hint");
  };

  // The empty chooser names the one exit the reader can take: an Admin opens
  // Models settings, a Member with a private Bot can open Personal Models
  // settings, and anyone else is told to ask a Space Admin.
  const emptyKind = (): "admin" | "personal" | "member" => {
    if (props.isAdmin === true) return "admin";
    if (
      props.allowPersonalProviders !== false &&
      props.privateBot === true &&
      props.onOpenPersonalModelsSettings !== undefined
    ) {
      return "personal";
    }
    return "member";
  };
  const emptyText = () => {
    const kind = emptyKind();
    if (kind === "admin") return t("bot.model.empty.admin");
    if (kind === "personal") return t("bot.model.empty.personal");
    return t("bot.model.empty.member");
  };
  const emptyAction = () => {
    const kind = emptyKind();
    if (kind === "admin") {
      return props.onOpenModelsSettings === undefined
        ? undefined
        : { label: t("chat.onboarding.openModels"), run: props.onOpenModelsSettings };
    }
    if (kind === "personal" && props.onOpenPersonalModelsSettings !== undefined) {
      return {
        label: t("bot.model.openPersonalSettings"),
        run: props.onOpenPersonalModelsSettings,
      };
    }
    return undefined;
  };

  // Leaving the chooser for Settings hands the keyboard to the dialog there
  // instead of putting it back on the trigger behind it.
  function leaveTo(run: () => void) {
    close(false);
    run();
  }

  // The chooser names effort with short everyday words; the rest of the app
  // keeps the longer level labels.
  const levelName = (level: string) => t(`bot.model.thinking.short.${level as ThinkingLevel}`);

  // Follow default plus the levels the chosen Model accepts, cheapest first.
  // A segmented track holds at most four peers; a longer list degrades to one
  // compact column of radios instead of squeezing the row.
  const effortChoices = createMemo(() => [
    { value: "", label: t("bot.model.thinking.follow") },
    ...props.levels.map((level) => ({ value: level as string, label: levelName(level) })),
  ]);
  const segmentedEffort = () => effortChoices().length <= 4;

  // Fold an entirely inherited, usable pair, or a Bot whose Space offers just
  // one usable Model and holds it without warning. A level can be chosen
  // independently of the Model and must remain visible too.
  const compact = () =>
    props.variant === "pill" &&
    props.thinking === "" &&
    currentMarks().length === 0 &&
    !gone() &&
    ((props.model === "" && followsDefault()) ||
      (usableModels().length === 1 && chosen() === usableModels()[0]));

  // Offer effort only when the chosen Model reasons and lists at least one
  // level beside the inherited default.
  const offersThinking = () => {
    const model = chosen();
    return model !== undefined && modelThinks(model) && props.levels.length > 0;
  };

  // The row's value says what the Bot uses. A Bot that follows a Space default
  // says so rather than naming a Model the User never chose.
  function value(): string {
    if (gone()) {
      return props.modelName
        ? `${props.modelName} · ${t("bot.model.unavailable")}`
        : t("bot.model.unavailable");
    }
    if (props.model === "" && !followsDefault()) return t("bot.model.none");
    const held = props.models.find((known) => known.id === props.model);
    const model =
      props.model === "" ? t("bot.model.default") : held ? sourceLabel(held) : props.model;
    if (props.thinking === "") {
      return props.defaultThinking
        ? `${model} · ${t("bot.model.thinking.runsAt", {
            level: levelName(props.defaultThinking),
          })}`
        : model;
    }
    return `${model} · ${levelName(props.thinking)}`;
  }

  // The capsule names the effective Model the composer works with, and the
  // level it runs at, without the row's longer caption.
  function pillValue(compact = false): string {
    if (gone()) return props.modelName ?? t("bot.model.unavailable");
    const chosenModel = chosen();
    const name = chosenModel === undefined ? t("bot.model.default") : sourceLabel(chosenModel);
    const model =
      props.model === "" && !compact ? t("bot.model.follow.current", { model: name }) : name;
    const level = props.thinking !== "" ? props.thinking : (props.defaultThinking ?? "");
    const named = level === "" ? model : `${model} · ${levelName(level)}`;
    return currentMarks().length === 0
      ? named
      : `${named} · ${currentMarks().map(markLabel).join(" · ")}`;
  }

  function chooseModel(model: string) {
    if (!picking() || props.busy) return;
    if (model !== "") {
      const picked = props.models.find((known) => known.id === model);
      if (picked === undefined || !selectable(picked)) return;
    }
    props.onModel(model);
  }

  function chooseThinking(thinking: string) {
    if (!picking() || props.busy) return;
    props.onThinking(thinking);
  }

  // The browser's own arrow handling checks the next radio, which here would
  // save on every arrow: a keyboard reader could not look at the list. Move the
  // focus instead, and let Space or Enter commit the choice.
  function steppingRadios(event: KeyboardEvent, scope: ParentNode | undefined) {
    const step =
      event.key === "ArrowDown" || event.key === "ArrowRight"
        ? 1
        : event.key === "ArrowUp" || event.key === "ArrowLeft"
          ? -1
          : 0;
    if (step !== 0) {
      event.preventDefault();
      const radios = Array.from(
        scope?.querySelectorAll<HTMLInputElement>('input[type="radio"]:not(:disabled)') ?? [],
      );
      const at = radios.indexOf(document.activeElement as HTMLInputElement);
      if (at === -1) {
        radios[0]?.focus();
        return;
      }
      radios[(at + step + radios.length) % radios.length]?.focus();
      return;
    }
    if (event.key !== "Enter") return;
    const target = event.target;
    if (!(target instanceof HTMLInputElement) || target.type !== "radio" || target.disabled) {
      return;
    }
    event.preventDefault();
    target.click();
  }

  function onPickerKeyDown(event: KeyboardEvent) {
    steppingRadios(
      event,
      picker?.querySelector<HTMLElement>(".bot-model__list--models") ?? undefined,
    );
  }

  function onEffortKeyDown(event: KeyboardEvent & { currentTarget: HTMLElement }) {
    steppingRadios(event, event.currentTarget);
  }

  // Enter on the search field commits the only remaining Model, the way a
  // chooser with one answer behaves everywhere else.
  function onSearchKeyDown(event: KeyboardEvent) {
    if (event.isComposing) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      const radios = Array.from(
        picker?.querySelectorAll<HTMLInputElement>(
          '.bot-model__list--models input[type="radio"]:not(:disabled)',
        ) ?? [],
      );
      const next = event.key === "ArrowDown" ? radios[0] : radios.at(-1);
      if (!next) return;
      event.preventDefault();
      next.focus();
      return;
    }
    if (event.key !== "Enter") return;
    const matches = groups()
      .flatMap((group) => group.models)
      .filter((model) => selectable(model));
    const only = matches[0];
    if (matches.length !== 1 || only === undefined) return;
    event.preventDefault();
    chooseModel(only.id);
  }

  return (
    <div class={props.variant === "pill" ? "bot-model bot-model--pill" : "bot-model"}>
      <button
        ref={trigger}
        class={`bot-model__trigger${props.variant === "pill" ? " bot-model__trigger--capsule" : ""}${compact() ? " bot-model__trigger--compact" : ""}`}
        type="button"
        aria-haspopup="dialog"
        aria-expanded={picking() ? "true" : "false"}
        title={props.variant === "pill" ? pillValue() : undefined}
        aria-label={
          props.variant === "pill"
            ? t("bot.model.pill", { value: pillValue() })
            : t("bot.model.picker")
        }
        disabled={props.busy || props.models.length === 0}
        onClick={toggle}
      >
        <Show when={props.variant === "pill"}>
          <Icon
            name={currentMarks().length > 0 || gone() ? "alert" : "cpu"}
            class={
              currentMarks().length > 0 || gone()
                ? "bot-model__alert-icon"
                : "bot-model__compact-icon"
            }
          />
        </Show>
        <span>{props.variant === "pill" ? pillValue(true) : value()}</span>
        <Icon name={picking() ? "chevron-up" : "chevron-down"} size="sm" />
      </button>
      <Popover
        anchor={trigger}
        open={picking()}
        onClose={() => close(true)}
        maxWidth={420}
        role="dialog"
        label={t("bot.model.picker")}
        class="bot-model__picker"
      >
        <div ref={picker} class="bot-model__body">
          <Show when={currentMarks().length > 0 || (gone() && !hasChoices())}>
            <p class="bot-model__warn" role="status">
              <Icon name="alert" size="sm" />
              <span>
                {currentMarks().length > 0
                  ? currentMarks()
                      .map((mark) => markHint(mark, !hasChoices()))
                      .join(" ")
                  : t("bot.model.unavailable.hint")}
              </span>
            </p>
          </Show>
          <Show
            when={hasChoices()}
            fallback={
              <div class="bot-model__empty" tabindex="-1">
                <p class="bot-model__empty-text">{emptyText()}</p>
                <Show when={emptyAction()}>
                  {(action) => (
                    <div class="bot-model__empty-actions">
                      <Button variant="quiet" size="sm" onClick={() => leaveTo(action().run)}>
                        {action().label}
                      </Button>
                    </div>
                  )}
                </Show>
              </div>
            }
          >
            <div class="bot-model__search-row">
              <SearchInput
                ref={(el) => {
                  search = el;
                }}
                size="sm"
                class="bot-model__search"
                name="bot_model_search"
                ariaLabel={t("bot.model.search")}
                placeholder={t("bot.model.search")}
                value={query()}
                onInput={setQuery}
                onKeyDown={onSearchKeyDown}
              />
            </div>

            <div
              class="bot-model__list bot-model__list--models"
              role="radiogroup"
              aria-label={t("bot.model.picker")}
              onKeyDown={onPickerKeyDown}
            >
              <Radio
                class="bot-model__row bot-model__row--follow"
                inputClass="bot-model__radio sr-only"
                name="bot_model"
                value=""
                checked={props.model === ""}
                disabled={props.busy || !followsDefault()}
                onChange={() => chooseModel("")}
              >
                <span class="bot-model__text">
                  <span class="bot-model__name">{t("bot.model.follow")}</span>
                  <Show when={defaultModel()}>
                    {(model) => <span class="bot-model__meta">{sourceLabel(model())}</span>}
                  </Show>
                </span>
                <Show when={props.model === ""}>
                  <Icon name="check" size="sm" />
                </Show>
              </Radio>
              <Show when={!followsDefault()}>
                <p class="bot-model__note">{t("bot.model.noDefault")}</p>
              </Show>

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
                    <Show when={group.heading}>
                      <p class="bot-model__group">{group.heading}</p>
                    </Show>
                    <For each={group.models}>
                      {(model) => (
                        <Radio
                          class="bot-model__row"
                          inputClass="bot-model__radio sr-only"
                          title={
                            personalBlocked(model)
                              ? t("bot.model.personalPrivateOnly")
                              : model.tools
                                ? undefined
                                : t("bot.model.noTools")
                          }
                          name="bot_model"
                          value={model.id}
                          checked={props.model === model.id}
                          disabled={props.busy || !selectable(model)}
                          onChange={() => chooseModel(model.id)}
                        >
                          <span class="bot-model__text">
                            <span class="bot-model__name">{modelLabel(model)}</span>
                            <Show when={modelSource(model)}>
                              {(source) => (
                                <span class={source() === group.heading ? "sr-only" : "caption"}>
                                  {source()}
                                </span>
                              )}
                            </Show>
                            <span class="bot-model__meta-line">
                              <ModelCaps model={model} class="bot-model__meta" compact />
                              <Show when={metadataUnavailable(model)}>
                                <span
                                  class="model-note"
                                  role="img"
                                  aria-label={t("model.metadataUnavailable")}
                                  title={t("model.metadataUnavailable")}
                                >
                                  <Icon name="info" size="sm" />
                                </span>
                              </Show>
                            </span>
                            <Show when={deprecated(model) || personalBlocked(model)}>
                              <span class="bot-model__marks">
                                <Show when={deprecated(model)}>
                                  <Badge tone="warning">{t("model.deprecated")}</Badge>
                                </Show>
                                <Show when={personalBlocked(model)}>
                                  <Badge>{t("bot.model.personalPrivateOnly")}</Badge>
                                </Show>
                              </span>
                            </Show>
                          </span>
                          <Show when={props.model === model.id}>
                            <Icon name="check" size="sm" />
                          </Show>
                        </Radio>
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

            <Show when={offersThinking()}>
              <div class="bot-model__effort">
                <span class="bot-model__effort-label">{t("bot.model.thinking.levels")}</span>
                <Show
                  when={segmentedEffort()}
                  fallback={
                    <div
                      class="bot-model__levels"
                      role="radiogroup"
                      aria-label={t("bot.model.thinking.levels")}
                      onKeyDown={onEffortKeyDown}
                    >
                      <For each={effortChoices()}>
                        {(choice) => (
                          <Radio
                            class="bot-model__level-row"
                            inputClass="bot-model__radio sr-only"
                            name="bot_thinking"
                            value={choice.value}
                            checked={props.thinking === choice.value}
                            disabled={props.busy}
                            onChange={() => chooseThinking(choice.value)}
                          >
                            <span class="bot-model__level-label">{choice.label}</span>
                            <Show when={props.thinking === choice.value}>
                              <Icon name="check" size="sm" />
                            </Show>
                          </Radio>
                        )}
                      </For>
                    </div>
                  }
                >
                  <SegmentedControl<string>
                    class="bot-model__segmented"
                    label={t("bot.model.thinking.levels")}
                    value={props.thinking}
                    disabled={props.busy}
                    items={effortChoices()}
                    onChange={(next) => chooseThinking(next)}
                  />
                </Show>
                <Show when={props.thinking === "" && props.defaultThinking}>
                  <span class="bot-model__effort-note">
                    {t("bot.model.thinking.runsAt", {
                      level: levelName(props.defaultThinking as string),
                    })}
                  </span>
                </Show>
              </div>
            </Show>
            <Show when={!chosen() && props.model !== ""}>
              <p class="bot-model__note">{gone() ? t("bot.model.unavailable.hint") : null}</p>
            </Show>
          </Show>
        </div>
      </Popover>
    </div>
  );
}

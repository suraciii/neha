// A Bot's Model value and the chooser that opens under it. The chooser is one
// column: the Models the Space offers that this Bot can really use, a separate
// switch that follows the Space default, and the thinking levels the current
// Model supports. Choosing a Model or a level saves at once, so the surface has
// no Done step; Escape steps back one layer or closes, and an outside press
// closes it.
import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
} from "solid-js";
import ModelCaps from "@/entities/provider-model";
import type {
  AccountCreditSummary,
  CatalogVendor,
  Model,
  Provider,
  ProviderScope,
  ThinkingLevel,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { deprecated, metadataUnavailable } from "@/shared/lib/domain";
import {
  classifyDeploymentCreditState,
  deploymentCreditGateOf,
  deploymentCreditScopeForModel,
  isDeploymentModelBlocked,
  isFreeDeploymentModel,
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
import Popover from "@/shared/ui/Popover";
import ProviderMark from "@/shared/ui/ProviderMark";
import Radio from "@/shared/ui/Radio";
import SearchInput from "@/shared/ui/SearchInput";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import Switch from "@/shared/ui/Switch";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import { nearestLevel } from "../model/botPanel";
import "./BotModelPicker.css";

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

// A touch device raises its software keyboard the moment a text field takes
// focus, so the chooser opens the panel instead of the search field there and
// only a press on the field itself (or a hardware `/` on a fine pointer) types.
function coarsePointer(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(pointer: coarse)").matches
  );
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
  // The Account's Deployment credit status and Console Billing link, so Free
  // Deployment Models stay selectable at zero credits while paid ones stay
  // visible, disabled, and clearly labeled.
  deploymentCredit?: AccountCreditSummary | null;
  billingUrl?: string | null;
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
  // Fallback focus target when the opener capsule is hidden (A5 phone menu).
  returnFocus?: () => HTMLElement | null | undefined;
}

export default function BotModelPicker(props: BotModelPickerProps) {
  const [picking, setPicking] = createSignal(false);
  const [query, setQuery] = createSignal("");
  // A `/` on a short list summons the search field for this visit; a list of
  // six or more always shows it.
  const [forceSearch, setForceSearch] = createSignal(false);
  const [view, setView] = createSignal<"models" | "effort">("models");
  const [anchor, setAnchor] = createSignal<HTMLElement>();
  const uid = createUniqueId();
  const pickerId = `bot-model-picker-${uid}`;
  const followId = `bot-model-follow-${uid}`;
  const thinkingFollowId = `bot-model-thinking-follow-${uid}`;
  const radioName = `bot-model-${uid}`;
  let trigger: HTMLButtonElement | undefined;
  let picker: HTMLDivElement | undefined;
  let search: HTMLInputElement | undefined;
  let thinkRow: HTMLButtonElement | undefined;
  let boundSurface: HTMLElement | undefined;
  const surfaceListener = (event: KeyboardEvent) => onSurfaceKeyDown(event);

  function bindSurface(element: HTMLDivElement) {
    picker = element;
    if (boundSurface === element) return;
    boundSurface?.removeEventListener("keydown", surfaceListener);
    element.addEventListener("keydown", surfaceListener);
    boundSurface = element;
  }
  onCleanup(() => boundSurface?.removeEventListener("keydown", surfaceListener));

  // Closing puts the keyboard back on the value that opened the chooser, the
  // way the chooser's own control does. The popover owns Escape and an outside
  // press; both arrive here. An outside press already moved the keyboard to
  // what the reader pressed, so only a keyboard close takes it back.
  function close(restoreFocus: boolean) {
    if (!picking()) return;
    setPicking(false);
    setQuery("");
    setForceSearch(false);
    setView("models");
    if (restoreFocus) {
      queueMicrotask(() => {
        const fallback = props.returnFocus?.();
        (fallback ?? trigger)?.focus();
      });
    }
  }

  function openPicker(openedByKeyboard = false): boolean {
    if (picking()) return true;
    if (props.busy || props.models.length === 0) return false;
    setQuery("");
    setForceSearch(false);
    setView("models");
    // The composer's chooser sits over the whole input bar, not just over the
    // small capsule inside it.
    setAnchor(
      props.variant === "pill"
        ? (trigger?.closest<HTMLElement>(".composer__pill") ?? trigger)
        : trigger,
    );
    setPicking(true);
    // Opening lands on the panel or the current row, never in the search
    // field, so a phone raises no keyboard before the reader asks for one.
    queueMicrotask(() => {
      if (!picking()) return;
      if (!hasChoices()) {
        (
          picker?.querySelector<HTMLElement>(".bot-model__empty-actions button") ??
          picker?.querySelector<HTMLElement>(".bot-model__empty") ??
          picker
        )?.focus();
        return;
      }
      if (openedByKeyboard && !coarsePointer()) {
        const selected =
          picker?.querySelector<HTMLElement>(
            ".bot-model__list--models .bot-model__radio:checked:not(:disabled)",
          ) ??
          picker?.querySelector<HTMLElement>(
            ".bot-model__list--models .bot-model__radio:not(:disabled)",
          );
        if (selected) {
          selected.focus();
          return;
        }
      }
      picker?.focus();
    });
    return true;
  }

  function toggle(event: MouseEvent) {
    if (picking()) {
      close(true);
      return;
    }
    openPicker(event.detail === 0);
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
  // name, identifier, display name or Provider holds every typed word.
  const personalPolicyBlocked = (model: Model) =>
    (model.scope ?? "space") === "personal" && props.allowPersonalProviders === false;

  const personalBlocked = (model: Model) =>
    (model.scope ?? "space") === "personal" && props.privateBot === false;

  const creditGate = createMemo(() => deploymentCreditGateOf(props.deploymentCredit));
  const creditBlocked = (model: Model) => isDeploymentModelBlocked(model, creditGate());
  const creditStateOf = (model: Model) =>
    classifyDeploymentCreditState({
      conversationReady: true,
      connectionAvailable: true,
      quotaKnown: true,
      credit: props.deploymentCredit,
      scope: deploymentCreditScopeForModel(model),
    }).state;
  const isFreeModel = (model: Model) => isFreeDeploymentModel(model);

  // Displayed Models: tool-capable, enabled, and permitted for this Bot. Paid
  // Deployment Models blocked by zero credits stay visible (disabled, labeled)
  // so users see what is available and why it requires Credits.
  const displayable = (model: Model) =>
    model.tools && modelEnabled(model) && !personalBlocked(model) && !personalPolicyBlocked(model);

  // Selectable Models: displayable and not blocked by Deployment credit, pause,
  // or suspension. Every path that commits a choice checks this gate.
  const selectable = (model: Model) => displayable(model) && !creditBlocked(model);

  const displayedModels = createMemo(() =>
    props.models.filter((model) => displayable(model) && modelUsable(model, props.providers)),
  );

  // Models this Bot can actually choose: enabled, on an enabled Provider, with
  // tools, not a blocked Personal Model, and not blocked by Deployment credits.
  const selectableModels = createMemo(() =>
    displayedModels().filter((model) => !creditBlocked(model)),
  );

  const defaultModel = () =>
    props.models.find((model) => model.is_default && (model.scope ?? "space") !== "personal");

  // The default is usable only when its Provider is enabled, the Model is on,
  // it can call tools, and Deployment credits allow it. A default that exists
  // but cannot run still leaves the Bot following it; it just offers no switch
  // to turn following on.
  const effectiveDefault = () => {
    const model = defaultModel();
    return model !== undefined && selectable(model) && modelUsable(model, props.providers)
      ? model
      : undefined;
  };

  const providerName = (id: string) => {
    const provider = props.providers.find((known) => known.id === id);
    if (provider === undefined) return t("settings.models.provider.unknown");
    return providerSourceName(provider, props.vendors ?? [], props.providers);
  };

  const providerVendor = (id: string) => {
    const provider = props.providers.find((known) => known.id === id);
    return provider?.vendor ?? undefined;
  };

  // The Provider a row names when another Provider offers a Model with the
  // same label. A unique label needs no second line.
  const modelSource = (model: Model) =>
    modelNeedsSource(model, props.models)
      ? modelProviderSource(model, props.models, props.providers, props.vendors ?? [])
      : "";

  // The value a reader sees for a Model: its Provider joins it only when the
  // name alone would not say which Model is meant.
  const sourceLabel = (model: Model) =>
    modelSourceLabel(model, props.models, props.providers, props.vendors ?? []);

  const multiScope = createMemo(() => {
    const scopes = new Set<ProviderScope>();
    for (const model of displayedModels()) scopes.add(model.scope ?? "space");
    return scopes.size > 1;
  });

  const hasBlockedDeploymentModels = createMemo(() =>
    displayedModels().some(
      (model) => (model.scope ?? "space") === "deployment" && creditBlocked(model),
    ),
  );

  const words = () => query().trim().toLowerCase().split(/\s+/).filter(Boolean);

  const matches = (model: Model) => {
    const parts = words();
    if (parts.length === 0) return true;
    const haystack = [model.id, model.name, model.display_name ?? "", providerName(model.provider)]
      .join(" ")
      .toLowerCase();
    return parts.every((part) => haystack.includes(part));
  };

  const groups = createMemo(() => {
    const grouped: { provider: string; scope: ProviderScope; models: Model[] }[] = [];
    for (const model of displayedModels()) {
      if (!matches(model)) continue;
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

  const noMatch = () => query().trim() !== "" && groups().length === 0;

  // Whether the chooser has at least one selectable Model to pick right now.
  const hasChoices = () => effectiveDefault() !== undefined || selectableModels().length > 0;
  // Whether the chooser should render its list (including visible disabled
  // Deployment Models with a settings exit beneath when none are selectable).
  const hasDisplayed = () => hasChoices() || displayedModels().length > 0;

  const hasSearch = () => displayedModels().length > 5 || forceSearch();

  const chosen = () =>
    props.model === "" ? defaultModel() : props.models.find((known) => known.id === props.model);

  const gone = () => props.model !== "" && !props.models.some((known) => known.id === props.model);

  type ModelMark =
    | "paused"
    | "disabled"
    | "personalDisabled"
    | "needsCredits"
    | "deploymentPaused"
    | "deploymentSuspended";

  // What is wrong with the pair the Bot holds now.
  const currentMarks = createMemo(() => {
    const model = chosen();
    const marks: ModelMark[] = [];
    if (model === undefined) return marks;
    const provider = props.providers.find((known) => known.id === model.provider);
    if (provider !== undefined && !providerEnabled(provider)) marks.push("paused");
    if (!modelEnabled(model)) marks.push("disabled");
    if (personalPolicyBlocked(model)) marks.push("personalDisabled");
    if (creditBlocked(model)) {
      const state = creditStateOf(model);
      marks.push(
        state === "suspended"
          ? "deploymentSuspended"
          : state === "paused"
            ? "deploymentPaused"
            : "needsCredits",
      );
    }
    return marks;
  });

  const markLabel = (mark: ModelMark) => {
    if (mark === "paused") return t("settings.providers.paused");
    if (mark === "deploymentSuspended") return t("bot.model.suspended");
    if (mark === "deploymentPaused") return t("bot.model.paused");
    if (mark === "needsCredits") return t("bot.model.needsCredits");
    return t("model.disabled");
  };

  // A mark names the next step when there is a choice to make, and the plain
  // state when the chooser has nothing to offer.
  const markHint = (mark: ModelMark, empty = false) => {
    if (mark === "paused") return empty ? t("bot.model.paused.empty") : t("bot.model.paused.hint");
    if (mark === "disabled") {
      return empty ? t("bot.model.disabled.empty") : t("bot.model.disabled.hint");
    }
    if (mark === "deploymentSuspended") {
      return t(
        props.isAdmin === true
          ? "chat.quotaBanner.creditSuspendedAdmin"
          : "chat.quotaBanner.creditSuspendedMember",
      );
    }
    if (mark === "deploymentPaused") {
      return t(
        props.isAdmin === true
          ? "chat.quotaBanner.creditPausedAdmin"
          : "chat.quotaBanner.creditPausedMember",
      );
    }
    if (mark === "needsCredits") {
      const state = classifyDeploymentCreditState({
        conversationReady: true,
        connectionAvailable: true,
        quotaKnown: true,
        credit: props.deploymentCredit,
        scope: { kind: "paid_deployment" },
      }).state;
      return t(
        state === "unfunded"
          ? props.isAdmin === true
            ? "chat.quotaBanner.creditUnfundedAdmin"
            : "chat.quotaBanner.creditUnfundedMember"
          : props.isAdmin === true
            ? "chat.quotaBanner.creditExhaustedAdmin"
            : "chat.quotaBanner.creditExhaustedMember",
      );
    }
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

  // The pair the Bot holds cannot run: its Model is missing, switched off, on
  // a paused Provider, or a Personal Model the Space policy turned off.
  const unavailable = () => chosen() === undefined || currentMarks().length > 0;

  // With another Model to choose, the composer's one action is to choose it.
  const unavailableWithChoices = () => unavailable() && hasChoices();

  const chooseState = () => props.variant === "pill" && unavailableWithChoices();

  // The row that carries the check: the Model the Bot really uses, and only
  // while that Model is one the chooser can actually select.
  const currentRowId = () => {
    if (props.model === "") return effectiveDefault()?.id;
    return selectableModels().some((model) => model.id === props.model) ? props.model : undefined;
  };

  // The level a following Bot runs at, or the level a fixed thinking Model
  // resolves to when it names none.
  const levelName = (level: string) => t(`level.${level as ThinkingLevel}`);

  const resolvedThinking = () => {
    if (props.thinking !== "") return props.thinking;
    if (props.defaultThinking) return props.defaultThinking;
    return nearestLevel(props.levels, "medium") ?? "";
  };

  // Offer effort only when the current Model reasons and lists at least one
  // level. An unavailable Model has no effort to adjust until one is chosen.
  const offersThinking = () => {
    const model = chosen();
    if (model === undefined || unavailable()) return false;
    return modelThinks(model) && props.levels.length > 0;
  };

  const segmentedThinking = () => props.levels.length <= 3;

  const thinkingChoices = createMemo(() => [
    { value: "", label: t("bot.model.thinking.default") },
    ...props.levels.map((level) => ({ value: level as string, label: levelName(level) })),
  ]);

  const levelLabel = (level: string) => levelName(level);

  const thinkingRowValue = () => {
    if (props.thinking !== "") return levelName(props.thinking);
    const resolved = resolvedThinking();
    return resolved === ""
      ? t("bot.model.thinking.default")
      : t("bot.model.thinking.value", { level: levelName(resolved) });
  };

  // The row's value says what the Bot uses. A Bot that follows a Space default
  // says so rather than naming a Model the User never chose.
  function value(): string {
    if (gone()) {
      return props.modelName
        ? `${props.modelName} · ${t("bot.model.unavailable")}`
        : t("bot.model.unavailable");
    }
    if (props.model === "" && defaultModel() === undefined) return t("bot.model.none");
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
    const marks = currentMarks();
    return marks.length === 0 ? named : `${named} · ${marks.map(markLabel).join(" · ")}`;
  }

  function chooseModel(model: string) {
    if (!picking() || props.busy) return;
    if (model === "") {
      if (effectiveDefault() === undefined) return;
    } else {
      const picked = props.models.find((known) => known.id === model);
      if (picked === undefined || !selectable(picked)) return;
    }
    props.onModel(model);
  }

  function chooseThinking(thinking: string) {
    if (!picking() || props.busy) return;
    props.onThinking(thinking);
  }

  // Turning following off pins the Model the Bot actually uses (the effective
  // default); turning it on returns the Bot to following (null). The switch
  // is an immediate value of its own, never a list option.
  function toggleFollow(on: boolean) {
    if (props.busy) return;
    const pinned = effectiveDefault();
    if (pinned === undefined) return;
    chooseModel(on ? "" : pinned.id);
  }

  function toggleThinkingFollow(on: boolean) {
    if (props.busy) return;
    if (on) {
      chooseThinking("");
      return;
    }
    const level = resolvedThinking();
    if (level !== "") chooseThinking(level);
  }

  function clearSearch() {
    setQuery("");
    search?.focus();
  }

  function backToModels() {
    setView("models");
    queueMicrotask(() => {
      if (picking()) thinkRow?.focus();
    });
  }

  function openEffort() {
    if (!offersThinking()) return;
    setQuery("");
    setView("effort");
    queueMicrotask(() => {
      if (!picking()) return;
      (
        picker?.querySelector<HTMLElement>(
          ".bot-model__list--levels .bot-model__radio:checked:not(:disabled)",
        ) ??
        picker?.querySelector<HTMLElement>(
          ".bot-model__list--levels .bot-model__radio:not(:disabled)",
        ) ??
        picker
      )?.focus();
    });
  }

  // Picking a level returns to the Model list and puts the keyboard on the
  // thinking row it came from; a level chosen in the short segmented bar
  // stays beside the Models.
  function chooseLevel(level: string) {
    if (!picking() || props.busy) return;
    props.onThinking(level);
    setView("models");
    queueMicrotask(() => {
      if (picking()) thinkRow?.focus();
    });
  }

  // The browser's own arrow handling checks the next radio, which here would
  // save on every arrow: a keyboard reader could not look at the list. Move the
  // focus instead, and let Space or Enter commit the choice.
  function steppingRadios(event: KeyboardEvent, scope: ParentNode | undefined) {
    if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
    if (event.key === "Home" || event.key === "End") {
      event.preventDefault();
      const radios = Array.from(
        scope?.querySelectorAll<HTMLInputElement>('input[type="radio"]:not(:disabled)') ?? [],
      );
      radios[event.key === "Home" ? 0 : radios.length - 1]?.focus();
      return;
    }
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

  function onModelListKeyDown(event: KeyboardEvent) {
    steppingRadios(
      event,
      picker?.querySelector<HTMLElement>(".bot-model__list--models") ?? undefined,
    );
  }

  function onLevelListKeyDown(event: KeyboardEvent & { currentTarget: HTMLElement }) {
    steppingRadios(event, event.currentTarget);
  }

  // Enter on the search field commits the only remaining Model, the way a
  // chooser with one answer behaves everywhere else.
  function onSearchKeyDown(event: KeyboardEvent) {
    if (event.isComposing || event.keyCode === 229) return;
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
      .filter((model) => !creditBlocked(model));
    const only = matches[0];
    if (matches.length !== 1 || only === undefined) return;
    event.preventDefault();
    chooseModel(only.id);
  }

  // Escape steps back one layer at a time: the effort list returns to the
  // Model list, a search word clears, and only then does the chooser close.
  // The listener sits on the panel itself so it answers before the client's
  // document shortcut layer; a handled press never reaches that layer.
  function onSurfaceKeyDown(event: KeyboardEvent) {
    if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
    if (event.key === "Escape") {
      if (view() === "effort") {
        event.preventDefault();
        event.stopPropagation();
        backToModels();
        return;
      }
      if (query() !== "") {
        event.preventDefault();
        event.stopPropagation();
        setQuery("");
        search?.focus();
      }
      return;
    }
    if (event.key !== "/" || view() !== "models" || coarsePointer()) return;
    // A single Model has nothing to narrow; every other short list can summon
    // the search field, while six or more keep it on screen.
    if (displayedModels().length < 2) return;
    const target = event.target;
    if (
      target instanceof HTMLInputElement &&
      target.type !== "checkbox" &&
      target.type !== "radio"
    ) {
      return;
    }
    if (
      target instanceof HTMLTextAreaElement ||
      (target instanceof HTMLElement && target.isContentEditable)
    ) {
      return;
    }
    event.preventDefault();
    if (hasSearch()) {
      search?.focus();
      return;
    }
    setForceSearch(true);
    queueMicrotask(() => {
      if (picking()) search?.focus();
    });
  }

  // Fold an entirely inherited, usable pair, or a Bot whose Space offers just
  // one usable Model and holds it without warning. A level can be chosen
  // independently of the Model and must remain visible too.
  const compact = () =>
    props.variant === "pill" &&
    props.thinking === "" &&
    currentMarks().length === 0 &&
    !gone() &&
    !unavailableWithChoices() &&
    ((props.model === "" && effectiveDefault() !== undefined) ||
      (selectableModels().length === 1 && chosen() === selectableModels()[0]));

  const triggerText = () =>
    props.variant === "pill" ? (chooseState() ? t("bot.model.choose") : pillValue(true)) : value();

  const triggerName = () =>
    props.variant === "pill"
      ? chooseState()
        ? t("bot.model.choose")
        : t("bot.model.pill", { value: pillValue() })
      : t("bot.model.picker");

  const [triggerAnchor, setTriggerAnchor] = createSignal<HTMLButtonElement>();
  const triggerTooltip = () =>
    props.variant === "pill" && !chooseState() ? pillValue() : undefined;
  const triggerTip = useTooltip({
    content: triggerTooltip,
    anchor: triggerAnchor,
    disabled: () => props.busy || props.models.length === 0 || picking(),
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <div class={props.variant === "pill" ? "bot-model bot-model--pill" : "bot-model"}>
      <button
        ref={(element) => {
          trigger = element;
          setTriggerAnchor(element);
        }}
        class={`bot-model__trigger${props.variant === "pill" ? " bot-model__trigger--capsule" : ""}${compact() ? " bot-model__trigger--compact" : ""}${chooseState() ? " bot-model__trigger--choose" : ""}`}
        type="button"
        aria-haspopup="dialog"
        aria-expanded={picking() ? "true" : "false"}
        aria-controls={picking() ? pickerId : undefined}
        aria-label={triggerName()}
        disabled={props.busy || props.models.length === 0}
        onMouseEnter={triggerTip.onMouseEnter}
        onMouseLeave={triggerTip.onMouseLeave}
        onPointerDown={triggerTip.onPointerDown}
        onFocus={triggerTip.onFocusIn}
        onBlur={triggerTip.onFocusOut}
        onClick={toggle}
      >
        <Show when={props.variant === "pill" && !chooseState()}>
          <Icon
            name={currentMarks().length > 0 || gone() ? "alert" : "cpu"}
            class={
              currentMarks().length > 0 || gone()
                ? "bot-model__alert-icon"
                : "bot-model__compact-icon"
            }
          />
        </Show>
        <span>{triggerText()}</span>
        <Icon name={picking() ? "chevron-up" : "chevron-down"} size="sm" />
      </button>
      <TooltipPopover
        anchor={triggerAnchor()}
        open={triggerTip.open()}
        tooltipId={triggerTip.tooltipId}
        content={triggerTooltip()}
        onClose={triggerTip.hide}
      />
      <Popover
        anchor={anchor()}
        open={picking()}
        onClose={(reason) => close(reason !== "outside")}
        align="end"
        placement={props.variant === "pill" ? "above" : "below"}
        gap={props.variant === "pill" ? 8 : 6}
        maxWidth={336}
        role="dialog"
        id={pickerId}
        label={view() === "effort" ? t("bot.model.thinking") : t("bot.model.picker")}
        class={`bot-model__picker${view() === "models" && hasSearch() ? " bot-model__picker--many" : ""}`}
      >
        <div ref={bindSurface} class="bot-model__body" tabindex="-1">
          <Show
            when={hasDisplayed()}
            fallback={
              <div class="bot-model__empty" tabindex="-1">
                <Show when={currentMarks().length > 0 || gone()}>
                  <p class="bot-model__warn" role="status">
                    <Icon name="alert" size="sm" />
                    <span>
                      {currentMarks().length > 0
                        ? currentMarks()
                            .map((mark) => markHint(mark, true))
                            .join(" ")
                        : t("bot.model.unavailable.empty")}
                    </span>
                  </p>
                </Show>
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
            <Show when={view() === "models"}>
              <Show when={hasSearch()}>
                <div class="bot-model__search-row">
                  <SearchInput
                    ref={(el) => {
                      search = el;
                    }}
                    size="sm"
                    class="bot-model__search"
                    name="bot_model_search"
                    shortcut="/"
                    ariaLabel={t("bot.model.search")}
                    placeholder={t("bot.model.search")}
                    value={query()}
                    onInput={setQuery}
                    onKeyDown={onSearchKeyDown}
                  />
                </div>
              </Show>

              <div class="bot-model__results">
                <Show
                  when={groups().length > 0}
                  fallback={
                    <Show when={noMatch()}>
                      <div class="bot-model__no-match">
                        <p class="bot-model__no-match-text" role="status">
                          {t("bot.model.noMatch")}
                        </p>
                        <Button variant="quiet" size="sm" onClick={clearSearch}>
                          {t("common.clearSearch")}
                        </Button>
                      </div>
                    </Show>
                  }
                >
                  <div
                    class="bot-model__list bot-model__list--models"
                    role="radiogroup"
                    aria-label={t("bot.model.picker")}
                    onKeyDown={onModelListKeyDown}
                  >
                    <For each={groups()}>
                      {(group, groupIndex) => {
                        const showScopeHead = () => {
                          const isFirstOfScope =
                            groupIndex() === 0 || groups()[groupIndex() - 1]?.scope !== group.scope;
                          if (!isFirstOfScope) return false;
                          return (
                            multiScope() ||
                            (group.scope === "deployment" && hasBlockedDeploymentModels())
                          );
                        };
                        return (
                          <fieldset
                            class="bot-model__group"
                            aria-label={
                              multiScope()
                                ? `${scopeLabel(group.scope)} · ${providerName(group.provider)}`
                                : providerName(group.provider)
                            }
                          >
                            <Show when={showScopeHead()}>
                              <div class="bot-model__group-head">
                                <span>{scopeLabel(group.scope)}</span>
                                <Show
                                  when={
                                    group.scope === "deployment" &&
                                    hasBlockedDeploymentModels() &&
                                    creditGate().paidBlocked &&
                                    !creditGate().hardBlocked &&
                                    props.billingUrl
                                  }
                                >
                                  {(url) => (
                                    <Button
                                      variant="link"
                                      size="sm"
                                      class="bot-model__group-link"
                                      href={url()}
                                    >
                                      {t("chat.quotaBanner.openBilling")}
                                    </Button>
                                  )}
                                </Show>
                              </div>
                            </Show>
                            <For each={group.models}>
                              {(model) => {
                                const blocked = () => creditBlocked(model);
                                const blockedState = () =>
                                  blocked() ? creditStateOf(model) : "none";
                                return (
                                  <Radio
                                    class={`bot-model__row${blocked() ? " bot-model__row--blocked" : ""}`}
                                    inputClass="bot-model__radio sr-only"
                                    title={`${modelLabel(model)} · ${providerName(model.provider)}`}
                                    name={radioName}
                                    value={model.id}
                                    checked={currentRowId() === model.id}
                                    disabled={props.busy || blocked()}
                                    onChange={() => chooseModel(model.id)}
                                  >
                                    <ProviderMark
                                      name={providerName(model.provider)}
                                      vendor={providerVendor(model.provider)}
                                      size="sm"
                                      bare
                                    />
                                    <span class="bot-model__text">
                                      <span class="bot-model__name">{modelLabel(model)}</span>
                                      <Show when={modelSource(model)}>
                                        {(source) => (
                                          <span class="bot-model__source">{source()}</span>
                                        )}
                                      </Show>
                                      <span class="sr-only">
                                        <ModelCaps model={model} compact />
                                        <Show when={deprecated(model)}>
                                          <Badge tone="warning">{t("model.deprecated")}</Badge>
                                        </Show>
                                        <Show when={metadataUnavailable(model)}>
                                          <span
                                            class="model-note"
                                            role="img"
                                            aria-label={t("model.metadataUnavailable")}
                                          >
                                            <Icon name="info" size="sm" />
                                          </span>
                                        </Show>
                                      </span>
                                    </span>
                                    <Show
                                      when={blocked()}
                                      fallback={
                                        <Show when={isFreeModel(model)}>
                                          <Badge>{t("bot.model.free")}</Badge>
                                        </Show>
                                      }
                                    >
                                      <Badge>
                                        {blockedState() === "suspended"
                                          ? t("bot.model.suspended")
                                          : blockedState() === "paused"
                                            ? t("bot.model.paused")
                                            : t("bot.model.needsCredits")}
                                      </Badge>
                                    </Show>
                                    <Show
                                      when={
                                        !blocked() &&
                                        selectableModels().length > 1 &&
                                        props.model !== "" &&
                                        model.id === defaultModel()?.id
                                      }
                                    >
                                      <span class="bot-model__default">
                                        {t("bot.model.default")}
                                      </span>
                                    </Show>
                                    <Show when={currentRowId() === model.id}>
                                      <span class="bot-model__check">
                                        <Icon name="check" size="sm" />
                                      </span>
                                    </Show>
                                  </Radio>
                                );
                              }}
                            </For>
                          </fieldset>
                        );
                      }}
                    </For>
                  </div>
                </Show>
              </div>

              <Show when={!hasChoices()}>
                <hr class="bot-model__sep" />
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
              </Show>

              <Show when={effectiveDefault() || offersThinking()}>
                <hr class="bot-model__sep" />
                <div class="bot-model__prefs">
                  <Show when={effectiveDefault()}>
                    <label class="bot-model__setting" for={followId}>
                      <Icon name="repeat" size="sm" />
                      <span class="bot-model__setting-label">{t("bot.model.follow")}</span>
                      <Switch
                        id={followId}
                        embedded
                        checked={props.model === ""}
                        disabled={props.busy}
                        ariaLabel={t("bot.model.follow")}
                        onChange={(on) => toggleFollow(on)}
                      />
                    </label>
                  </Show>
                  <Show when={offersThinking()}>
                    <Show
                      when={segmentedThinking()}
                      fallback={
                        <button
                          ref={thinkRow}
                          class="bot-model__think"
                          type="button"
                          onClick={openEffort}
                        >
                          <Icon name="sparkles" size="sm" />
                          <span class="bot-model__setting-label">{t("bot.model.thinking")}</span>
                          <span class="bot-model__muted">{thinkingRowValue()}</span>
                          <Icon name="chevron-right" size="sm" />
                        </button>
                      }
                    >
                      <div class="bot-model__thinking">
                        <div class="bot-model__thinking-head">
                          <Icon name="sparkles" size="sm" />
                          <span class="bot-model__setting-label">{t("bot.model.thinking")}</span>
                          <Show when={props.thinking === "" && resolvedThinking() !== ""}>
                            <span class="bot-model__muted">{levelName(resolvedThinking())}</span>
                          </Show>
                        </div>
                        <SegmentedControl<string>
                          class="bot-model__segmented"
                          label={t("bot.model.thinking.levels")}
                          value={props.thinking}
                          disabled={props.busy}
                          items={thinkingChoices()}
                          onChange={(next) => chooseThinking(next)}
                        />
                      </div>
                    </Show>
                  </Show>
                </div>
              </Show>
            </Show>

            <Show when={view() === "effort"}>
              <button
                class="bot-model__back"
                type="button"
                aria-label={t("bot.model.thinking.back")}
                onClick={backToModels}
              >
                <Icon name="chevron-left" size="sm" />
                <span class="bot-model__back-title">{t("bot.model.thinking")}</span>
                <span class="bot-model__back-model">
                  {chosen() === undefined ? "" : sourceLabel(chosen() as Model)}
                </span>
              </button>
              <hr class="bot-model__sep" />
              <div class="bot-model__results bot-model__results--levels">
                <div
                  class="bot-model__list bot-model__list--levels"
                  role="radiogroup"
                  aria-label={t("bot.model.thinking.levels")}
                  onKeyDown={onLevelListKeyDown}
                >
                  <For each={props.levels}>
                    {(level) => (
                      <Radio
                        class="bot-model__row bot-model__row--level"
                        inputClass="bot-model__radio sr-only"
                        name={`${radioName}-thinking`}
                        value={level}
                        checked={resolvedThinking() === level}
                        disabled={props.busy}
                        onChange={() => chooseLevel(level)}
                        onClick={() => {
                          // A checked radio fires no change, so a press on the
                          // level the default currently resolves to is the
                          // explicit choice the click itself carries. The
                          // label's forwarded click lands here once, on the
                          // input, which keeps the press from counting twice.
                          if (props.thinking === "" && resolvedThinking() === level) {
                            chooseLevel(level);
                          }
                        }}
                      >
                        <span class="bot-model__text">
                          <span class="bot-model__name">{levelLabel(level)}</span>
                        </span>
                        <Show when={resolvedThinking() === level}>
                          <span class="bot-model__check">
                            <Icon name="check" size="sm" />
                          </span>
                        </Show>
                      </Radio>
                    )}
                  </For>
                </div>
              </div>
              <hr class="bot-model__sep" />
              <div class="bot-model__prefs">
                <label class="bot-model__setting" for={thinkingFollowId}>
                  <Icon name="repeat" size="sm" />
                  <span class="bot-model__setting-label">
                    {t("bot.model.thinking.followSwitch")}
                  </span>
                  <Switch
                    id={thinkingFollowId}
                    embedded
                    checked={props.thinking === ""}
                    disabled={props.busy}
                    ariaLabel={t("bot.model.thinking.followSwitch")}
                    onChange={(on) => toggleThinkingFollow(on)}
                  />
                </label>
              </div>
            </Show>
          </Show>
        </div>
      </Popover>
    </div>
  );
}

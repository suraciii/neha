// The Model the open Chat's Bot works with, beside the composer. The Bot's
// owner changes it in place; another User the Bot is shared with reads the same
// value without a control that would refuse the write. A Group has no single
// Bot, so the Group composer shows no value at all.
import {
  createEffect,
  createMemo,
  createSignal,
  createTrackedEffect,
  createUniqueId,
  Show,
} from "solid-js";
import type {
  Account,
  AccountCreditSummary,
  Bot,
  CatalogVendor,
  Model,
  Provider,
  ThinkingLevel,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  classifyDeploymentCreditState,
  deploymentCreditGateOf,
  deploymentCreditScopeForModel,
  isDeploymentModelBlocked,
  modelSourceLabel,
} from "@/shared/lib/models";
import Icon from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import { accepted, inUse, nearestLevel } from "../model/botPanel";
import BotModelPicker, { type ModelPickerHandle } from "./BotModelPicker";

export default function ChatModelValue(props: {
  account: Account;
  bot: Bot;
  models: Model[];
  providers: Provider[];
  vendors: CatalogVendor[];
  deploymentCredit?: AccountCreditSummary | null;
  billingUrl?: string | null;
  // Whether this Bot is strictly private (owner_only and not in any Group).
  // A Personal Model is usable only from such a Bot.
  privateBot?: boolean;
  // Whether the Space policy allows Personal Models. A false policy removes
  // Personal Models from the chooser instead of letting a pick fail at the Space.
  allowPersonalProviders?: boolean;
  // The Space's resolved default thinking level, when the Bot follows the
  // default Model.
  defaultThinking?: ThinkingLevel | null;
  // The Space's own thinking preference, which a fixed thinking Model resolves
  // against its own levels.
  defaultThinkingPreference?: ThinkingLevel | null;
  busy: boolean;
  // Saves the pair and answers after the Space accepted it and the page read
  // the Bot back, so a later choice starts from the record's value.
  onModel: (model: string | null, thinking: ThinkingLevel | null) => Promise<boolean>;
  // Lets the Chat view open this value's chooser from its own prompt.
  modelPicker?: ModelPickerHandle;
  // The composer shows a refused save above its pill instead of inside the
  // capsule; a standalone mount keeps the quiet inline alert.
  onError?: (message: string | null) => void;
  // Where the chooser returns keyboard focus when its trigger is hidden on
  // the A5 phone composer; desktop keeps the trigger itself.
  returnFocus?: () => HTMLElement | null | undefined;
  // Opens Settings → Models from an empty Model chooser.
  onOpenModelsSettings?: () => void;
  // Opens Settings → Personal Models from an empty Model chooser.
  onOpenPersonalModelsSettings?: () => void;
}) {
  const owner = () => props.bot.owner === props.account.id;
  const [saving, setSaving] = createSignal(false);
  const [readOnlyOpen, setReadOnlyOpen] = createSignal(false);
  const readOnlyPanelId = createUniqueId();
  let readOnlyTrigger: HTMLButtonElement | undefined;
  let readOnlyContent: HTMLDivElement | undefined;
  // The record confirms a pending pair only after the Space accepted the
  // write; before that, the live value can still be the value we started from.
  const [acknowledged, setAcknowledged] = createSignal(false);
  // Only the newest write may clear or restore the value: a slower earlier
  // answer must not overwrite the choice the reader made after it.
  let saveRequest = 0;
  // The pair the record showed when the first pending write started. A pair
  // arriving from another writer means our write lost the race; the composer
  // shows what the record holds instead of the stale pending value.
  let base: { model: string; thinking: string } | null = null;
  // The pairs this composer has already asked for. The record reports each of
  // them in turn, so an earlier one is an expected intermediate value while a
  // later choice is still pending, not a foreign write.
  const written = new Set<string>();
  const pairKey = (pair: { model: string; thinking: string }) =>
    `${pair.model}\u0000${pair.thinking}`;
  // The value answers the press at once. The record's event may take a moment
  // to replace the Bot the page holds, so the chosen pair stands in until the
  // record agrees; a refused write puts the Bot's own value back.
  const [pending, setPending] = createSignal<{ model: string; thinking: string } | null>(null);
  const [refused, setRefused] = createSignal(false);
  // The pair the record holds. One memo reads the Bot's compiled prop once per
  // change: the tracked effect below must not be the first reader of a lazy
  // prop getter, which Solid's dev runtime refuses inside a tracked effect.
  const live = createMemo(() => ({
    model: props.bot.model ?? "",
    thinking: props.bot.thinking ?? "",
  }));

  createEffect(
    () => (refused() ? t("bot.model.saveFailed") : null),
    (message) => {
      props.onError?.(message);
    },
  );
  createEffect(
    () => readOnlyOpen(),
    (open) => {
      if (!open) return;
      queueMicrotask(() => {
        if (readOnlyOpen()) readOnlyContent?.focus();
      });
    },
  );
  createEffect(
    () => owner(),
    (isOwner) => {
      if (isOwner) setReadOnlyOpen(false);
    },
  );
  createEffect(
    () => props.onError,
    (onError) => (onError ? () => onError(null) : undefined),
  );

  createTrackedEffect(() => {
    const held = pending();
    const accepted = acknowledged();
    if (!held) return;
    const key = pairKey(live());
    if (key === pairKey(held)) {
      // An unacknowledged write may still be looking at the value it began
      // from; only the Space's answer confirms it.
      if (!accepted) return;
      setPending(null);
      setAcknowledged(false);
      written.clear();
      base = null;
      return;
    }
    if (written.has(key)) return;
    if (base !== null && key !== pairKey(base)) {
      setPending(null);
      setAcknowledged(false);
      written.clear();
      base = null;
    }
  });

  const current = () => pending() ?? live();

  const chosen = createMemo(() => inUse(props.models, current().model));
  const levels = createMemo(() => accepted(chosen()));

  const gone = () =>
    current().model !== "" && !props.models.some((known) => known.id === current().model);

  // A read-only reader still needs the reason the value cannot run. The Space
  // may withhold its Model list from them, in which case there is nothing to
  // name; when the list is there, state the pause.
  const currentAvailability = ():
    | "paused"
    | "disabled"
    | "personalDisabled"
    | "needsCredits"
    | "deploymentPaused"
    | "deploymentSuspended"
    | null => {
    const model =
      current().model === ""
        ? props.models.find((known) => known.is_default)
        : props.models.find((known) => known.id === current().model);
    if (model === undefined) return null;
    const provider = props.providers.find((known) => known.id === model.provider);
    if (provider !== undefined && provider.enabled === false) return "paused";
    if (model.overrides?.enabled === false) return "disabled";
    if ((model.scope ?? "space") === "personal" && props.allowPersonalProviders === false) {
      return "personalDisabled";
    }
    const gate = deploymentCreditGateOf(props.deploymentCredit);
    if (isDeploymentModelBlocked(model, gate)) {
      const state = classifyDeploymentCreditState({
        conversationReady: true,
        connectionAvailable: true,
        quotaKnown: true,
        credit: props.deploymentCredit,
        scope: deploymentCreditScopeForModel(model),
      }).state;
      return state === "suspended"
        ? "deploymentSuspended"
        : state === "paused"
          ? "deploymentPaused"
          : "needsCredits";
    }
    return null;
  };

  // A Bot that follows the default Model runs at the Space's resolved level. A
  // Bot fixed to a thinking Model and stating no level runs at the nearest
  // level that Model accepts to the Space's preference; a fixed Model that
  // does not think runs at None.
  const inheritedThinking = () => {
    if (current().model === "") return props.defaultThinking ?? null;
    const model = inUse(props.models, current().model);
    if (!model?.thinks) return null;
    const wanted = props.defaultThinkingPreference ?? "medium";
    return nearestLevel(accepted(model), wanted) ?? wanted;
  };

  // The reader can still inspect the full inherited pair without a write control.
  const compactReadOnly = () =>
    current().model === "" &&
    current().thinking === "" &&
    props.models.some((known) => known.is_default) &&
    currentAvailability() === null;

  const readOnlyHint = () => {
    const mark = currentAvailability();
    if (mark === "paused") return t("bot.model.paused.hint");
    if (mark === "disabled") return t("bot.model.disabled.hint");
    if (mark === "personalDisabled") return t("bot.model.personalDisabled.empty");
    if (mark === "deploymentSuspended") return t("chat.quotaBanner.creditSuspendedMember");
    if (mark === "deploymentPaused") return t("chat.quotaBanner.creditPausedMember");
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
          ? "chat.quotaBanner.creditUnfundedMember"
          : "chat.quotaBanner.creditExhaustedMember",
      );
    }
    return t("bot.model.ownerOnly");
  };

  const availabilityLabel = (mark: NonNullable<ReturnType<typeof currentAvailability>>) => {
    if (mark === "paused") return t("settings.providers.paused");
    if (mark === "deploymentSuspended") return t("bot.model.suspended");
    if (mark === "deploymentPaused") return t("bot.model.paused");
    if (mark === "needsCredits") return t("bot.model.needsCredits");
    return t("model.disabled");
  };

  // The button's visible text (or its sr-only replacement when compact) is
  // exactly this pair, so folding the visible capsule on a phone must not
  // shorten the accessible name.
  const readOnlyName = () => {
    const mark = currentAvailability();
    if (mark === null) return value();
    return `${value()} · ${availabilityLabel(mark)}`;
  };

  // The value names the Provider only when another Provider offers a Model with
  // the same label, so a same-named Model never looks like this one.
  const labelOf = (model: Model | undefined, fallback: string) =>
    model === undefined
      ? fallback
      : modelSourceLabel(model, props.models, props.providers, props.vendors);

  function value(): string {
    if (gone()) return props.bot.model_name ?? t("bot.model.unavailable");
    const followed = props.models.find((known) => known.is_default);
    const held = props.models.find((known) => known.id === current().model);
    const model =
      current().model === ""
        ? t("bot.model.follow.current", {
            model: labelOf(followed, t("bot.model.default")),
          })
        : labelOf(held, props.bot.model_name ?? current().model);
    const level = current().thinking || inheritedThinking() || "";
    return level === "" ? model : `${model} · ${t(`level.${level as ThinkingLevel}`)}`;
  }

  async function save(model: string, thinking: string) {
    if (props.busy || saving() || !owner()) return;
    const request = ++saveRequest;
    // The first optimistic value starts from the record; a later choice in the
    // same burst must not treat the earlier optimistic one as the record.
    if (pending() === null) base = current();
    setRefused(false);
    setAcknowledged(false);
    setPending({ model, thinking });
    written.add(pairKey({ model, thinking }));
    setSaving(true);
    const saved = await props.onModel(
      model === "" ? null : model,
      thinking === "" ? null : (thinking as ThinkingLevel),
    );
    if (request !== saveRequest) return;
    setSaving(false);
    if (!saved) {
      setPending(null);
      setAcknowledged(false);
      written.clear();
      base = null;
      setRefused(true);
      return;
    }
    setAcknowledged(true);
    // The page answers only after it read the Bot back (or kept the accepted
    // pair when that read failed), so the live value is authoritative even if
    // another writer changed it between the write and the read.
    setPending(null);
    setAcknowledged(false);
    written.clear();
    base = null;
  }

  // Choosing a Model keeps the level one the new Model accepts: the nearest
  // level it offers to the one the Bot holds, or the Space default when the
  // Bot follows it. Choosing a Model never names a level the Bot did not pick.
  function pickModel(model: string) {
    const next = inUse(props.models, model);
    const held = current().thinking;
    const thinking = held === "" ? "" : (nearestLevel(accepted(next), held) ?? "");
    void save(model, thinking);
  }

  function pickThinking(thinking: string) {
    void save(current().model, thinking);
  }

  // Closing returns the keyboard to the value only while the popover still
  // holds it; an outside press has already moved focus where the reader chose.
  function closeReadOnly(reason?: "escape" | "outside") {
    const panel = document.getElementById(readOnlyPanelId);
    const restore = reason === "escape" || panel?.contains(document.activeElement) === true;
    setReadOnlyOpen(false);
    if (restore) queueMicrotask(() => readOnlyTrigger?.focus());
  }

  const [readOnlyAnchor, setReadOnlyAnchor] = createSignal<HTMLButtonElement>();
  const readOnlyTooltip = () => `${value()} — ${readOnlyHint()}`;
  const readOnlyTip = useTooltip({
    content: readOnlyTooltip,
    anchor: readOnlyAnchor,
    disabled: () => owner() || readOnlyOpen(),
    keyboardFocusOnly: true,
  });

  return (
    <div class="chat-model">
      <Show
        when={owner()}
        fallback={
          <>
            <button
              ref={(element) => {
                readOnlyTrigger = element;
                setReadOnlyAnchor(element);
              }}
              class={`chat-model__value chat-model__value--readonly${compactReadOnly() ? " chat-model__value--compact" : ""}`}
              type="button"
              aria-haspopup="dialog"
              aria-expanded={readOnlyOpen() ? "true" : "false"}
              aria-controls={readOnlyOpen() ? readOnlyPanelId : undefined}
              aria-label={readOnlyName()}
              onMouseEnter={readOnlyTip.onMouseEnter}
              onMouseLeave={readOnlyTip.onMouseLeave}
              onPointerDown={readOnlyTip.onPointerDown}
              onFocus={readOnlyTip.onFocusIn}
              onBlur={readOnlyTip.onFocusOut}
              onClick={() => setReadOnlyOpen((open) => !open)}
            >
              <Show
                when={compactReadOnly()}
                fallback={
                  <>
                    <Icon name="cpu" size="sm" class="chat-model__value-readonly-icon" />
                    <span class="chat-model__value-text">{value()}</span>
                  </>
                }
              >
                <Icon name="cpu" size="sm" />
                <span class="sr-only">{value()}</span>
              </Show>
              <Show when={currentAvailability()}>
                {(mark) => (
                  <span class="chat-model__mark">
                    {" · "}
                    {availabilityLabel(mark())}
                  </span>
                )}
              </Show>
            </button>
            <TooltipPopover
              anchor={readOnlyAnchor()}
              open={readOnlyTip.open()}
              tooltipId={readOnlyTip.tooltipId}
              content={readOnlyTooltip()}
              onClose={readOnlyTip.hide}
            />
            <Popover
              anchor={readOnlyAnchor()}
              open={readOnlyOpen()}
              onClose={closeReadOnly}
              align="start"
              placement="above"
              gap={8}
              maxWidth={320}
              role="dialog"
              label={t("bot.model.picker")}
              id={readOnlyPanelId}
              class="chat-model__readonly-panel"
            >
              <div class="chat-model__readonly" ref={readOnlyContent} tabindex="-1">
                <p class="chat-model__readonly-value">{value()}</p>
                <p class="chat-model__readonly-hint">{readOnlyHint()}</p>
              </div>
            </Popover>
          </>
        }
      >
        <BotModelPicker
          variant="pill"
          models={props.models}
          providers={props.providers}
          vendors={props.vendors}
          deploymentCredit={props.deploymentCredit}
          billingUrl={props.billingUrl}
          privateBot={props.privateBot}
          allowPersonalProviders={props.allowPersonalProviders !== false}
          model={current().model}
          modelName={props.bot.model_name ?? undefined}
          thinking={current().thinking}
          defaultThinking={inheritedThinking()}
          levels={levels()}
          busy={props.busy || saving()}
          onModel={pickModel}
          onThinking={pickThinking}
          handle={props.modelPicker}
          isAdmin={props.account.is_admin}
          onOpenModelsSettings={props.onOpenModelsSettings}
          onOpenPersonalModelsSettings={props.onOpenPersonalModelsSettings}
          returnFocus={props.returnFocus}
        />
      </Show>
      <Show when={refused() && props.onError === undefined}>
        <span class="chat-model__error" role="alert">
          {t("bot.model.saveFailed")}
        </span>
      </Show>
    </div>
  );
}

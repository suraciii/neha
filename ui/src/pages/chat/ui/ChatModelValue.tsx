// The Model the open Chat's Bot works with, beside the composer. The Bot's
// owner changes it in place; another User the Bot is shared with reads the same
// value without a control that would refuse the write. A Group has no single
// Bot, so the Group composer shows no value at all.
import { createMemo, createSignal, createTrackedEffect, Show } from "solid-js";
import type { Account, Bot, CatalogVendor, Model, Provider, ThinkingLevel } from "@/shared/api";
import { t } from "@/shared/i18n";
import { accepted, inUse, nearestLevel } from "../model/botPanel";
import BotModelPicker from "./BotModelPicker";

export default function ChatModelValue(props: {
  account: Account;
  bot: Bot;
  models: Model[];
  providers: Provider[];
  vendors: CatalogVendor[];
  // Whether this Bot is strictly private (owner_only and not in any Group).
  // A Personal Model is usable only from such a Bot.
  privateBot?: boolean;
  // The Space's resolved default thinking level, when the Bot follows it.
  defaultThinking?: ThinkingLevel | null;
  busy: boolean;
  onModel: (model: string | null, thinking: ThinkingLevel | null) => Promise<boolean>;
}) {
  const owner = () => props.bot.owner === props.account.id;
  const [saving, setSaving] = createSignal(false);
  // Only the newest write may clear or restore the value: a slower earlier
  // answer must not overwrite the choice the reader made after it.
  let saveRequest = 0;
  // The pair the record showed when the pending write started. A different
  // pair arriving from another writer means that write lost the race; the
  // composer shows what the record now holds instead of the stale pending one.
  let base: { model: string; thinking: string } | null = null;
  // The value answers the press at once. The record's event may take a moment
  // to replace the Bot the page holds, so the chosen pair stands in until the
  // record agrees; a refused write puts the Bot's own value back.
  const [pending, setPending] = createSignal<{ model: string; thinking: string } | null>(null);
  const [refused, setRefused] = createSignal(false);

  createTrackedEffect(() => {
    const held = pending();
    if (!held) return;
    const live = { model: props.bot.model ?? "", thinking: props.bot.thinking ?? "" };
    if (live.model === held.model && live.thinking === held.thinking) {
      setPending(null);
      base = null;
      return;
    }
    if (base !== null && (live.model !== base.model || live.thinking !== base.thinking)) {
      setPending(null);
      base = null;
    }
  });

  const current = () =>
    pending() ?? { model: props.bot.model ?? "", thinking: props.bot.thinking ?? "" };

  const chosen = createMemo(() => inUse(props.models, current().model));
  const levels = createMemo(() => accepted(chosen()));

  const gone = () =>
    current().model !== "" && !props.models.some((known) => known.id === current().model);

  // The Space default thinking belongs to a Bot that follows the default
  // Model. A Bot fixed to another Model runs at None when it states no level,
  // so the default must not be shown for it.
  const inheritedThinking = () => (current().model === "" ? (props.defaultThinking ?? null) : null);

  function value(): string {
    if (gone()) return props.bot.model_name ?? t("bot.model.unavailable");
    const model =
      current().model === ""
        ? t("bot.model.follow.current", {
            model:
              props.models.find((known) => known.is_default)?.display_name ??
              props.models.find((known) => known.is_default)?.name ??
              t("bot.model.default"),
          })
        : (props.models.find((known) => known.id === current().model)?.display_name ??
          props.models.find((known) => known.id === current().model)?.name ??
          props.bot.model_name ??
          current().model);
    const level = current().thinking || inheritedThinking() || "";
    return level === "" ? model : `${model} · ${t(`level.${level as ThinkingLevel}`)}`;
  }

  async function save(model: string, thinking: string) {
    if (props.busy || saving() || !owner()) return;
    const request = ++saveRequest;
    base = current();
    setRefused(false);
    setPending({ model, thinking });
    setSaving(true);
    const saved = await props.onModel(
      model === "" ? null : model,
      thinking === "" ? null : (thinking as ThinkingLevel),
    );
    if (request !== saveRequest) return;
    setSaving(false);
    if (!saved) {
      setPending(null);
      setRefused(true);
    }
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

  return (
    <div class="chat-model">
      <Show
        when={owner()}
        fallback={
          <span
            class="chat-model__value chat-model__value--readonly"
            title={t("bot.model.ownerOnly")}
          >
            {value()}
          </span>
        }
      >
        <BotModelPicker
          variant="pill"
          models={props.models}
          providers={props.providers}
          vendors={props.vendors}
          privateBot={props.privateBot}
          model={current().model}
          modelName={props.bot.model_name ?? undefined}
          thinking={current().thinking}
          defaultThinking={inheritedThinking()}
          levels={levels()}
          busy={props.busy || saving()}
          onModel={pickModel}
          onThinking={pickThinking}
        />
      </Show>
      <Show when={refused()}>
        <span class="chat-model__error" role="alert">
          {t("bot.model.saveFailed")}
        </span>
      </Show>
    </div>
  );
}

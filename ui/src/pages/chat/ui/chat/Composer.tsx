import { createMemo, For, Show } from "solid-js";
import type { ThinkingLevel } from "@/shared/api";
import { formatBytes } from "@/shared/api";
import { t } from "@/shared/i18n";
import Avatar from "@/shared/ui/Avatar";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import { canPostGroup } from "../../model/groupAuthority";
import ChatModelValue from "../ChatModelValue";
import type { ChatIdentity } from "./identity";
import type { ChatViewProps } from "./props";
import type { ChatStatusView } from "./status";
import type { ComposerController } from "./useComposer";

type ComposerProps = Pick<
  ChatViewProps,
  | "account"
  | "group"
  | "bot"
  | "models"
  | "providers"
  | "vendors"
  | "groups"
  | "submitting"
  | "draft"
  | "mobile"
  | "busy"
  | "activity"
  | "onBotModel"
> & {
  identity: ChatIdentity;
  status: ChatStatusView;
  composer: ComposerController;
  placeholder?: string;
  // When set, the Bot has no usable Model yet: the composer stays visible in
  // place but locked with this calm placeholder until a Model is ready.
  modelBlockedPlaceholder?: string;
  // The Space's resolved default thinking level, when the Chat's Bot follows
  // the default Model.
  defaultThinking?: ThinkingLevel | null;
  // The Space's own thinking preference, which a fixed thinking Model resolves
  // against its own levels.
  defaultThinkingPreference?: ThinkingLevel | null;
};

// The Chat's one Message composer: draft field, File attachment, Group mention
// picker and reply target, queue/send captions, and send control. The page
// owns the draft; the composer controller owns everything local to this visit.
export default function Composer(props: ComposerProps) {
  const modelBlocked = () => Boolean(props.modelBlockedPlaceholder);
  const canPost = () =>
    !modelBlocked() && (!props.group || canPostGroup(props.group, props.account));
  const { composer, identity, status } = props;
  // The Chat's Model value sits under the composer's pill, beside the field it
  // affects. Its one stable pair of inputs lets the element below mount once:
  // a Bot or Model read-back updates it in place and never remounts the
  // chooser the reader has open. Only reacting with no Bot, no Models, or no
  // write path at all (a Group, an unread Space) hides it.
  const modelValue = createMemo(() => {
    const bot = props.bot;
    const models = props.models;
    const onModel = props.onBotModel;
    if (props.group || !bot || !models || models.length === 0 || !onModel) return undefined;
    return { bot, models, onModel };
  });
  // A Personal Model is usable only from a Bot no Group can reach.
  const privateBot = () =>
    props.bot?.access.kind === "owner_only" &&
    !(props.groups ?? []).some((group) =>
      group.members.some(
        (member) => member.member.kind === "bot" && member.member.id === props.bot?.id,
      ),
    );
  // The visible placeholder is the field's name too, stated explicitly so the
  // control never relies on a placeholder for its accessible name.
  const fieldLabel = () =>
    props.modelBlockedPlaceholder ??
    props.placeholder ??
    (props.group
      ? t("group.composer.newThread")
      : props.bot
        ? t(props.mobile ? "chat.placeholder.ask" : "chat.placeholder", { name: props.bot.name })
        : t(props.mobile ? "chat.placeholder.ask.empty" : "chat.placeholder.empty"));
  // The Run's current focus. The client receives no model reasoning text, so
  // the plan is the one place the Bot writes a step in the reader's language:
  // name the entry it marks doing, and fall back to the step it holds. The
  // strip is a still summary; the Activity Card keeps the live announcement.
  const focus = (): string | null => {
    // Without an activity the record names no step, and a bare "Working" line
    // would only repeat the header; a Thread always has none.
    if (!props.busy || !props.activity || status.waitingForAnswer() || status.failed()) {
      return null;
    }
    const doing = (props.activity?.plan ?? []).find((entry) => entry.state === "doing");
    if (doing && doing.title.trim() !== "") return doing.title;
    const step = props.activity?.step ?? 0;
    return step > 0
      ? `${t("chat.working")} · ${t("chat.activity.step", { count: step })}`
      : t("chat.working");
  };
  // A Group's Runs name their own Bot; a Chat's Run is the Chat's Bot.
  const focusBot = () =>
    (props.activity?.bot ? identity.botOf(props.activity.bot) : undefined) ?? props.bot;
  // A Group's header names the wait and its Question wording names the Group,
  // not the Bot, so the Chat-only notice stays out of a Group composer.
  const notice = () => (props.group || status.queueLabel() ? null : status.sendNotice());

  return (
    <form
      ref={composer.setForm}
      class={`composer${composer.dragging() ? " composer--dragging" : ""}${modelBlocked() ? " composer--blocked" : ""}`}
      onSubmit={(event) => void composer.send(event)}
      onDragOver={(event) => {
        if (canPost()) composer.onDragOver(event);
      }}
      onDragLeave={composer.onDragLeave}
      onDrop={(event) => {
        if (canPost()) composer.onDrop(event);
      }}
    >
      <Show when={composer.reply()}>
        {(message) => (
          <div class="composer__reply">
            <span>{t("group.reply.to", { name: identity.authorName(message()) })}</span>
            <button
              class="attachment__remove"
              type="button"
              aria-label={t("group.reply.cancel")}
              onClick={() => composer.setReply(null)}
            >
              <Icon name="x" size="sm" />
            </button>
          </div>
        )}
      </Show>
      <Show when={composer.attachment()} keyed>
        {(file) => (
          <div class="attachment">
            <Icon name="file" size="sm" />
            <span class="attachment__name">{file.name}</span>
            <span class="attachment__size">{formatBytes(file.size)}</span>
            <button
              class="attachment__remove"
              type="button"
              aria-label={t("chat.attachment.remove", { name: file.name })}
              onClick={() => composer.setAttachment(null)}
            >
              <Icon name="x" size="sm" />
            </button>
          </div>
        )}
      </Show>
      <Show when={focus()}>
        {(text) => (
          <div class="composer__focus">
            <Show when={focusBot()}>
              {(bot) => (
                <BotAvatar
                  name={bot().name}
                  shape={bot().picture?.shape}
                  colour={bot().picture?.colour}
                  value={bot().picture?.value ?? undefined}
                  size="sm"
                />
              )}
            </Show>
            <Show when={props.group && focusBot()}>
              <span class="composer__focus-bot">{focusBot()?.name}</span>
              <span class="composer__focus-sep" aria-hidden="true">
                ·
              </span>
            </Show>
            <span class="composer__focus-text" title={text()}>
              {text()}
            </span>
          </div>
        )}
      </Show>
      <Show when={props.busy && (status.queueLabel() || notice())}>
        <div class="composer__status">
          <Show when={status.queueLabel()}>
            {(label) => (
              <p class="composer__queue" role="status">
                {label()}
              </p>
            )}
          </Show>
          <Show when={notice()}>
            {(notice) => (
              <p class="composer__pending" role="status">
                {notice()}
              </p>
            )}
          </Show>
        </div>
      </Show>
      <div class="composer__pill">
        <button
          class="composer__attach"
          type="button"
          aria-label={t("chat.attach")}
          title={t("chat.attach")}
          disabled={(!props.bot && !props.group) || props.submitting || !canPost()}
          onClick={composer.attach}
        >
          <Icon name="plus" size="sm" />
        </button>
        <Show when={props.group}>
          <button
            class="composer__mention"
            type="button"
            aria-label={t("group.mention.open")}
            title={t("group.mention.open")}
            aria-haspopup="listbox"
            aria-expanded={composer.mentionOpen() ? "true" : "false"}
            aria-controls={composer.mentionOpen() ? composer.mentionId : undefined}
            disabled={props.submitting || !canPost()}
            onClick={() => {
              composer.setMentionQuery("");
              composer.setMentionActive(0);
              composer.setMentionOpen(!composer.mentionOpen());
              queueMicrotask(() => composer.focus());
            }}
          >
            <Icon name="at" size="sm" />
          </button>
        </Show>
        {/* On a phone the field and the `+` share one pill, as the reference
            draws them; the wide composer keeps the same one pill, so the
            wrapper generates no box there. */}
        <div class="composer__field">
          <Show
            when={props.group}
            fallback={
              <textarea
                ref={composer.setComposer}
                class="composer__input"
                name="message"
                rows={1}
                placeholder={fieldLabel()}
                aria-label={fieldLabel()}
                value={props.draft}
                disabled={!props.bot || !canPost()}
                aria-describedby={composer.hintId}
                onInput={(event) => composer.edit(event.currentTarget.value)}
                onKeyDown={composer.onKeyDown}
                onPaste={(event) => {
                  if (canPost()) composer.onPaste(event);
                }}
              />
            }
          >
            <textarea
              ref={composer.setComposer}
              class="composer__input"
              name="message"
              rows={1}
              placeholder={fieldLabel()}
              aria-label={fieldLabel()}
              value={props.draft}
              disabled={!canPost()}
              aria-describedby={composer.hintId}
              role="combobox"
              aria-autocomplete="list"
              aria-expanded={composer.mentionOpen() ? "true" : "false"}
              aria-controls={composer.mentionOpen() ? composer.mentionId : undefined}
              aria-activedescendant={composer.activeMentionOptionId()}
              onInput={(event) => composer.edit(event.currentTarget.value)}
              onKeyDown={composer.onKeyDown}
              onPaste={(event) => {
                if (canPost()) composer.onPaste(event);
              }}
            />
          </Show>
          {/* The hint is for assistive tech only: the pill shows the field
              and its two controls, as the reference does. */}
          <span class="composer__hint" id={composer.hintId}>
            {t("chat.hint")}
          </span>
          <button
            class="btn btn--primary btn--icon-only composer__send"
            type="submit"
            aria-label={t("chat.send")}
            disabled={!composer.canSend() || !canPost()}
          >
            <Icon name="arrow-up" size="sm" />
          </button>
        </div>
      </div>
      <Show when={modelValue()}>
        {(value) => (
          <div class="composer__meta">
            <ChatModelValue
              account={props.account}
              bot={value().bot}
              models={value().models}
              providers={props.providers ?? []}
              vendors={props.vendors ?? []}
              privateBot={privateBot()}
              defaultThinking={props.defaultThinking}
              defaultThinkingPreference={props.defaultThinkingPreference}
              busy={props.submitting}
              onModel={value().onModel}
            />
          </div>
        )}
      </Show>
      <Show when={props.group && composer.mentionOpen()}>
        <div
          class="mention"
          id={composer.mentionId}
          role="listbox"
          aria-label={t("group.mention.title")}
        >
          <Show
            when={composer.mentionMatches().length > 0}
            fallback={<p class="mention__empty">{t("group.mention.empty")}</p>}
          >
            <For each={composer.mentionMatches()}>
              {(member, index) => (
                <button
                  id={`${composer.mentionId}-${index()}`}
                  class="mention__row"
                  type="button"
                  role="option"
                  tabindex={-1}
                  aria-selected={composer.mentionActive() === index() ? "true" : "false"}
                  onClick={() => composer.chooseMention(member)}
                >
                  <Show
                    when={member.kind === "bot" && identity.botOf(member.id)}
                    keyed
                    fallback={<Avatar name={member.name} small />}
                  >
                    {(bot) => (
                      <BotAvatar
                        name={bot.name}
                        shape={bot.picture?.shape}
                        colour={bot.picture?.colour}
                        value={bot.picture?.value ?? undefined}
                      />
                    )}
                  </Show>
                  <span>{member.name}</span>
                </button>
              )}
            </For>
          </Show>
          <button
            id={`${composer.mentionId}-all`}
            class="mention__row mention__row--all"
            type="button"
            role="option"
            tabindex={-1}
            aria-selected={
              composer.mentionActive() >= composer.mentionMatches().length ? "true" : "false"
            }
            onClick={composer.chooseAllBots}
          >
            <Icon name="at" size="sm" />
            <span>{t("group.mention.all")}</span>
          </button>
        </div>
      </Show>
      <input
        ref={composer.setPicker}
        type="file"
        hidden
        disabled={(!props.bot && !props.group) || props.submitting || !canPost()}
        onChange={composer.pick}
      />
    </form>
  );
}

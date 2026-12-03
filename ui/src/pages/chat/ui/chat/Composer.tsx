import { For, Show } from "solid-js";
import { formatBytes } from "@/shared/api";
import { t } from "@/shared/i18n";
import Avatar from "@/shared/ui/Avatar";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import type { ChatIdentity } from "./identity";
import type { ChatViewProps } from "./props";
import type { ChatStatusView } from "./status";
import type { ComposerController } from "./useComposer";

type ComposerProps = Pick<
  ChatViewProps,
  "account" | "group" | "bot" | "submitting" | "draft" | "mobile" | "busy"
> & {
  identity: ChatIdentity;
  status: ChatStatusView;
  composer: ComposerController;
  placeholder?: string;
};

// The Chat's one Message composer: draft field, File attachment, Group mention
// picker and reply target, queue/send captions, and send control. The page
// owns the draft; the composer controller owns everything local to this visit.
export default function Composer(props: ComposerProps) {
  const canPost = () => {
    const group = props.group;
    if (!group) return true;
    if (group.owner === props.account.id) return true;
    const member = group.members.find(
      (known) => known.member.kind === "user" && known.member.id === props.account.id,
    );
    if (member?.role === "post" || member?.role === "manage") return true;
    return group.everyone === "post";
  };
  const { composer, identity, status } = props;

  return (
    <form class="composer" onSubmit={(event) => void composer.send(event)}>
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
      <Show when={props.busy}>
        <div class="composer__status">
          <Show when={status.queueLabel()}>
            {(label) => (
              <p class="composer__queue" role="status">
                {label()}
              </p>
            )}
          </Show>
          <Show when={!props.group && !status.queueLabel()}>
            <p class="composer__pending" role="status">
              {status.sendReason(composer.mode())}
            </p>
          </Show>
          {/* The mode stays available while the Chat follows a queued sibling:
              the next Message can still join the working predecessor. */}
          <button
            class="composer__mode"
            type="button"
            title={t("chat.composer.mode.hint")}
            aria-label={t("chat.composer.mode", {
              mode: t(
                composer.mode() === "queue" ? "settings.sending.queue" : "settings.sending.steer",
              ),
            })}
            aria-pressed={composer.mode() === "queue" ? "true" : "false"}
            disabled={props.submitting}
            onClick={composer.toggleMode}
          >
            {t(composer.mode() === "queue" ? "settings.sending.queue" : "settings.sending.steer")}
          </button>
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
        {/* On a phone the field is the pill and the `+` floats beside it,
            as the reference draws them; the wide composer keeps one pill
            around both, so the wrapper generates no box there. */}
        <div class="composer__field">
          <textarea
            ref={composer.setComposer}
            class="composer__input"
            name="message"
            rows={1}
            placeholder={
              props.placeholder ??
              (props.group
                ? t("group.composer.newThread")
                : props.bot
                  ? t(props.mobile ? "chat.placeholder.ask" : "chat.placeholder", {
                      name: props.bot.name,
                    })
                  : t(props.mobile ? "chat.placeholder.ask.empty" : "chat.placeholder.empty"))
            }
            value={props.draft}
            disabled={(!props.bot && !props.group) || !canPost()}
            aria-describedby={composer.hintId}
            onInput={(event) => composer.edit(event.currentTarget.value)}
            onKeyDown={composer.onKeyDown}
          />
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
              composer.mentionActive() === composer.mentionMatches().length ? "true" : "false"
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

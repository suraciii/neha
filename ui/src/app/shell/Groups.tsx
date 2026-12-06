import { createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type { Account, Bot, ChatStatus, Group, PlanProgress, Preview, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { timeOfDay } from "@/shared/lib/format";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Avatar from "@/shared/ui/Avatar";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import MemberPictures from "@/shared/ui/MemberPictures";

interface GroupRowProps {
  group: Group;
  account: Account;
  bots: Bot[];
  users: User[];
  active: boolean;
  status: ChatStatus;
  progress?: PlanProgress;
  preview?: Preview;
  unread: boolean;
  waitingOn: string | null | undefined;
  onOpen: () => void;
}

export function GroupRow(props: GroupRowProps) {
  const state = (): "waiting" | "working" | "unread" | null =>
    props.status === "waiting" ||
    (props.group.background ?? []).some((item) => item.status === "waiting")
      ? "waiting"
      : props.status === "working"
        ? "working"
        : props.unread
          ? "unread"
          : null;
  const userName = (id: string) =>
    props.users.find((known) => known.id === id)?.display_name ?? t("group.member");
  const stateLabel = () => {
    const current = state();
    if (current === "waiting") {
      if (props.waitingOn === props.account.id) return t("group.waiting.you");
      if (props.waitingOn) return t("group.waiting.other", { name: userName(props.waitingOn) });
      return t("group.waiting.another");
    }
    if (current === "unread") return t("roster.unread");
    if (current === "working") {
      const progress = props.progress;
      return progress
        ? t("chat.working.plan", { done: progress.done, total: progress.total })
        : t("chat.working");
    }
    return "";
  };
  const backgroundLabel = () => {
    const count = props.group.background?.length ?? 0;
    if (count === 0) return "";
    return t(count === 1 ? "chat.background.count.one" : "chat.background.count.other", {
      count,
    });
  };
  const preview = () => {
    const recorded = props.preview;
    if (recorded && "text" in recorded) {
      if (recorded.text) return recorded.text;
      if (recorded.card) return t("roster.app");
      if (recorded.file) return t("roster.file");
      return t("group.empty.preview");
    }
    if (recorded && "error" in recorded) return t("group.open");
    return t("group.empty.preview");
  };
  const time = () => {
    const recorded = props.preview;
    return recorded && "text" in recorded && recorded.at ? timeOfDay(recorded.at) : null;
  };

  return (
    <button
      class={`roster__row roster__row--group${props.active ? " is-active" : ""}`}
      type="button"
      aria-current={props.active ? "page" : undefined}
      onClick={props.onOpen}
    >
      <span class="roster__avatar">
        <MemberPictures group={props.group} bots={props.bots} users={props.users} />
      </span>
      <span class="roster__text">
        <span class="roster__top">
          <span class="roster__name">{props.group.name}</span>
          <Show when={props.group.everyone}>
            <span class="roster__badge">{t("group.public")}</span>
          </Show>
          <Show when={time()}>{(at) => <span class="roster__time">{at()}</span>}</Show>
        </span>
        <Show
          when={state() !== null}
          fallback={
            backgroundLabel() ? (
              <span class="roster__preview">{backgroundLabel()}</span>
            ) : (
              <span class="roster__preview">{preview()}</span>
            )
          }
        >
          <span class={`roster__state roster__state--${state()}`}>{stateLabel()}</span>
        </Show>
      </span>
    </button>
  );
}

interface NewGroupSheetProps {
  account: Account;
  users: User[];
  bots: Bot[];
  onCreate: (
    name: string,
    users: string[],
    bots: string[],
    isPublic: boolean,
  ) => Promise<string | null>;
  onClose: () => void;
}

// Naming a Group and choosing its first members. The creator is always a member;
// the sheet offers the other Users and every Bot the caller may use.
export function NewGroupSheet(props: NewGroupSheetProps) {
  const [name, setName] = createSignal("");
  const [users, setUsers] = createSignal<string[]>([]);
  const [bots, setBots] = createSignal<string[]>([]);
  const [isPublic, setIsPublic] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let panel: HTMLDivElement | undefined;
  let input: HTMLInputElement | undefined;
  const otherUsers = () => props.users.filter((known) => known.id !== props.account.id);

  onSettled(() => {
    input?.focus();
    const remove = openShortcutLayer({ id: "new-group", close: props.onClose });
    return () => remove();
  });
  onCleanup(holdFocusIn({ panel: () => panel, fallback: () => input }));

  function toggle(id: string, selected: string[], set: (next: string[]) => void) {
    set(selected.includes(id) ? selected.filter((known) => known !== id) : [...selected, id]);
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy() || name().trim() === "") return;
    setBusy(true);
    setError(null);
    const refused = await props.onCreate(name().trim(), users(), bots(), isPublic());
    setBusy(false);
    if (refused === null) props.onClose();
    else setError(refused);
  }

  return (
    <div class="dialog-layer">
      <div
        class="dialog group-sheet"
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-label={t("group.new.title")}
      >
        <header class="dialog__head">
          <h2 class="dialog__title">{t("group.new.title")}</h2>
          <button
            class="dialog__close"
            type="button"
            aria-label={t("group.new.close")}
            disabled={busy()}
            onClick={props.onClose}
          >
            <Icon name="x" size="sm" />
          </button>
        </header>
        <form class="group-sheet__form" onSubmit={(event) => void submit(event)}>
          <label class="field">
            <span class="field__label">{t("group.new.name")}</span>
            <input
              class="input"
              ref={input}
              type="text"
              value={name()}
              placeholder={t("group.new.nameHint")}
              onInput={(event) => setName(event.currentTarget.value)}
            />
          </label>
          <label class="group-sheet__choice">
            <input
              type="checkbox"
              checked={isPublic()}
              onChange={(event) => setIsPublic(event.currentTarget.checked)}
            />
            <span>{t("group.new.public")}</span>
          </label>
          <Show when={otherUsers().length > 0}>
            <fieldset class="group-sheet__members">
              <legend class="group-sheet__legend">{t("group.new.users")}</legend>
              <For each={otherUsers()}>
                {(user) => (
                  <label class="group-sheet__choice">
                    <input
                      type="checkbox"
                      checked={users().includes(user.id)}
                      onChange={() => toggle(user.id, users(), setUsers)}
                    />
                    <Avatar name={user.display_name} small />
                    <span>{user.display_name}</span>
                  </label>
                )}
              </For>
            </fieldset>
          </Show>
          <fieldset class="group-sheet__members">
            <legend class="group-sheet__legend">{t("group.new.bots")}</legend>
            <For each={props.bots}>
              {(bot) => (
                <label class="group-sheet__choice">
                  <input
                    type="checkbox"
                    checked={bots().includes(bot.id)}
                    onChange={() => toggle(bot.id, bots(), setBots)}
                  />
                  <BotAvatar
                    name={bot.name}
                    shape={bot.picture?.shape}
                    colour={bot.picture?.colour}
                    value={bot.picture?.value ?? undefined}
                  />
                  <span>{bot.name}</span>
                </label>
              )}
            </For>
          </fieldset>
          <Show when={error()}>
            {(said) => (
              <p class="roster__form-error" role="alert">
                {said()}
              </p>
            )}
          </Show>
          <div class="group-sheet__actions">
            <button class="btn btn--quiet" type="button" disabled={busy()} onClick={props.onClose}>
              {t("common.cancel")}
            </button>
            <button
              class="btn btn--primary"
              type="submit"
              disabled={busy() || name().trim() === ""}
            >
              {busy() ? t("group.new.creating") : t("group.new.create")}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}

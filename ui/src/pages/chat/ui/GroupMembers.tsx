import { createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type { Account, Bot, Group, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Avatar from "@/shared/ui/Avatar";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";

interface GroupMembersProps {
  account: Account;
  group: Group;
  users: User[];
  bots: Bot[];
  onChange: (member: Group["members"][number]["member"], add: boolean) => Promise<string | null>;
  onClose: () => void;
}

// The Group's membership sheet. Authority is shown by the controls offered:
// the Owner manages Users, any member adds a Bot, and a Bot leaves only through
// its owner, adder, or the Group Owner.
export default function GroupMembers(props: GroupMembersProps) {
  const [user, setUser] = createSignal("");
  const [bot, setBot] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let panel: HTMLDivElement | undefined;
  let close: HTMLButtonElement | undefined;
  const restore = document.activeElement instanceof HTMLElement ? document.activeElement : null;

  onSettled(() => {
    close?.focus();
    const remove = openShortcutLayer({ id: "group-members", close: props.onClose });
    return () => remove();
  });
  const releaseFocus = holdFocusIn({ panel: () => panel, fallback: () => close });
  onCleanup(() => {
    releaseFocus();
    if (restore?.isConnected) restore.focus();
  });

  const userName = (id: string) =>
    props.users.find((known) => known.id === id)?.display_name ?? t("group.member");
  const botOf = (id: string) => props.bots.find((known) => known.id === id);
  const hasUser = (id: string) =>
    props.group.members.some((known) => known.member.kind === "user" && known.member.id === id);
  const hasBot = (id: string) =>
    props.group.members.some((known) => known.member.kind === "bot" && known.member.id === id);
  const availableUsers = () =>
    props.users.filter((known) => known.id !== props.account.id && !hasUser(known.id));
  const availableBots = () => props.bots.filter((known) => !hasBot(known.id));
  const canRemoveUser = (id: string) =>
    props.group.owner === props.account.id && id !== props.group.owner;
  const canRemoveBot = (id: string) => {
    if (props.group.owner === props.account.id || botOf(id)?.owner === props.account.id)
      return true;
    return props.group.members.some(
      (known) =>
        known.member.kind === "bot" &&
        known.member.id === id &&
        known.added_by === props.account.id,
    );
  };

  async function change(
    member: Group["members"][number]["member"],
    add: boolean,
  ): Promise<string | null> {
    if (busy()) return null;
    setBusy(true);
    setError(null);
    const refused = await props.onChange(member, add);
    setBusy(false);
    if (refused) {
      setError(refused);
      return refused;
    }
    setUser("");
    setBot("");
    return null;
  }

  return (
    <div class="dialog-layer">
      <div
        class="dialog group-sheet"
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-label={t("group.members.title", { name: props.group.name })}
      >
        <header class="dialog__head">
          <h2 class="dialog__title">{t("group.members.title", { name: props.group.name })}</h2>
          <button
            class="dialog__close"
            type="button"
            ref={close}
            aria-label={t("group.members.close")}
            onClick={props.onClose}
          >
            <Icon name="x" size="sm" />
          </button>
        </header>
        <div class="group-sheet__form">
          <section class="group-members__section" aria-labelledby="group-members-users">
            <h3 class="group-sheet__legend" id="group-members-users">
              {t("group.members.users")}
            </h3>
            <For each={props.group.members.filter((known) => known.member.kind === "user")}>
              {(known) => (
                <div class="group-members__row">
                  <Avatar name={userName(known.member.id)} small />
                  <span class="group-members__name">
                    {userName(known.member.id)}
                    {known.member.id === props.group.owner ? (
                      <span class="group-members__note">{t("group.members.owner")}</span>
                    ) : null}
                  </span>
                  <Show when={canRemoveUser(known.member.id)}>
                    <button
                      class="btn btn--quiet"
                      type="button"
                      disabled={busy()}
                      aria-label={t("group.members.removeUser", {
                        name: userName(known.member.id),
                      })}
                      onClick={() => void change(known.member, false)}
                    >
                      {t("common.remove")}
                    </button>
                  </Show>
                </div>
              )}
            </For>
            <Show when={props.group.owner === props.account.id && availableUsers().length > 0}>
              <div class="group-members__add">
                <select
                  class="input"
                  aria-label={t("group.members.chooseUser")}
                  value={user()}
                  onChange={(event) => setUser(event.currentTarget.value)}
                >
                  <option value="">{t("group.members.chooseUser")}</option>
                  <For each={availableUsers()}>
                    {(known) => <option value={known.id}>{known.display_name}</option>}
                  </For>
                </select>
                <button
                  class="btn btn--quiet"
                  type="button"
                  disabled={busy() || user() === ""}
                  onClick={() => {
                    const id = user();
                    if (id) void change({ kind: "user", id }, true);
                  }}
                >
                  {t("common.add")}
                </button>
              </div>
            </Show>
          </section>

          <section class="group-members__section" aria-labelledby="group-members-bots">
            <h3 class="group-sheet__legend" id="group-members-bots">
              {t("group.members.bots")}
            </h3>
            <For each={props.group.members.filter((known) => known.member.kind === "bot")}>
              {(known) => (
                <div class="group-members__row">
                  <Show when={botOf(known.member.id)} keyed>
                    {(knownBot) => (
                      <BotAvatar
                        name={knownBot.name}
                        shape={knownBot.picture?.shape}
                        colour={knownBot.picture?.colour}
                        value={knownBot.picture?.value ?? undefined}
                      />
                    )}
                  </Show>
                  <span class="group-members__name">
                    {botOf(known.member.id)?.name ?? t("group.member")}
                    <Show when={known.added_by}>
                      {(adder) => (
                        <span class="group-members__note">
                          {t("group.members.addedBy", { name: userName(adder()) })}
                        </span>
                      )}
                    </Show>
                  </span>
                  <Show when={canRemoveBot(known.member.id)}>
                    <button
                      class="btn btn--quiet"
                      type="button"
                      disabled={busy()}
                      aria-label={t("group.members.removeBot", {
                        name: botOf(known.member.id)?.name ?? t("group.member"),
                      })}
                      onClick={() => void change(known.member, false)}
                    >
                      {t("common.remove")}
                    </button>
                  </Show>
                </div>
              )}
            </For>
            <Show when={availableBots().length > 0}>
              <div class="group-members__add">
                <select
                  class="input"
                  aria-label={t("group.members.chooseBot")}
                  value={bot()}
                  onChange={(event) => setBot(event.currentTarget.value)}
                >
                  <option value="">{t("group.members.chooseBot")}</option>
                  <For each={availableBots()}>
                    {(known) => <option value={known.id}>{known.name}</option>}
                  </For>
                </select>
                <button
                  class="btn btn--quiet"
                  type="button"
                  disabled={busy() || bot() === ""}
                  onClick={() => {
                    const id = bot();
                    if (id) void change({ kind: "bot", id }, true);
                  }}
                >
                  {t("common.add")}
                </button>
              </div>
            </Show>
          </section>
          <Show when={error()}>
            {(said) => (
              <p class="roster__form-error" role="alert">
                {said()}
              </p>
            )}
          </Show>
        </div>
      </div>
    </div>
  );
}

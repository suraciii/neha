import { createSignal, For, Show } from "solid-js";
import type { Account, Bot, Computer, Group, GroupPrincipal, GroupRole, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { botDisplayName, botHomeIsLocal } from "@/shared/lib/computerIdentity";
import { canManageGroup } from "@/shared/lib/domain";
import Avatar from "@/shared/ui/Avatar";
import BotAvatar from "@/shared/ui/BotAvatar";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";

interface GroupMembersProps {
  account: Account;
  // A one-person Local Deployment has no other people to manage, so the sheet
  // keeps the Threads link and the Group's Bots only.
  soloLocal?: boolean;
  group: Group;
  users: User[];
  bots: Bot[];
  computers: Computer[];
  onChange: (member: Group["members"][number]["member"], add: boolean) => Promise<string | null>;
  onChangeGrant: (principal: GroupPrincipal, role: GroupRole | null) => Promise<string | null>;
  onChangeSubscription: (
    bot: string,
    subscription: "mentions" | "new_threads",
  ) => Promise<string | null>;
  onOpenThreads: () => void;
  onClose: () => void;
}

// The Group's membership sheet. Authority is shown by the controls offered:
// the Owner and User managers change roles, any member adds a Bot, and a Bot
// leaves only through its owner, adder, or a Group manager.
export default function GroupMembers(props: GroupMembersProps) {
  const [user, setUser] = createSignal("");
  const [bot, setBot] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  const userName = (id: string) =>
    props.users.find((known) => known.id === id)?.display_name ?? t("group.member");
  const botOf = (id: string) => props.bots.find((known) => known.id === id);
  // A Bot the viewer cannot see has no name of its own. Number the unlisted
  // members in record order so each label differs without an identifier.
  const unlistedBotIds = () =>
    props.group.members.flatMap((known) =>
      known.member.kind === "bot" && !botOf(known.member.id) ? [known.member.id] : [],
    );
  const botName = (id: string) => {
    const known = botOf(id);
    // Same-named Bots keep an ID tail so each row reads apart.
    if (known) return botDisplayName(known, props.bots, []);
    return t("bot.unlisted", { number: Math.max(unlistedBotIds().indexOf(id) + 1, 1) });
  };
  const hasUser = (id: string) =>
    props.group.members.some((known) => known.member.kind === "user" && known.member.id === id);
  const hasBot = (id: string) =>
    props.group.members.some((known) => known.member.kind === "bot" && known.member.id === id);
  const availableUsers = () =>
    props.users.filter((known) => known.id !== props.account.id && !hasUser(known.id));
  const availableBots = () => props.bots.filter((known) => !hasBot(known.id));
  // A Local Bot shared with other people raises this one gentle line. The Bot
  // may already be a member or be the one just chosen to join; the Group is
  // shared when someone else is in it, its selected add is another User, or
  // Everyone has a role.
  const localBotInvolved = () => {
    const chosen = bot();
    const ids = [
      ...props.group.members.flatMap((known) =>
        known.member.kind === "bot" ? [known.member.id] : [],
      ),
      ...(chosen === "" ? [] : [chosen]),
    ];
    return ids.some((id) => {
      const known = botOf(id);
      return known !== undefined && botHomeIsLocal(known, props.computers);
    });
  };
  const groupShared = () =>
    props.group.everyone !== undefined ||
    user() !== "" ||
    props.group.members.some(
      (known) => known.member.kind === "user" && known.member.id !== props.account.id,
    );
  const canManage = () => canManageGroup(props.group, props.account);
  const roleOf = (known: Group["members"][number]): GroupRole | null => {
    if (known.member.kind === "user" && known.member.id === props.group.owner) return "manage";
    return known.role ?? (known.member.kind === "bot" ? "post" : null);
  };
  const roleLabel = (role: GroupRole | null) => (role === null ? "—" : t(`group.role.${role}`));
  const canRevokeUser = (id: string) =>
    canManage() &&
    id !== props.group.owner &&
    !(id === props.account.id && props.group.everyone !== undefined);
  const canRevokeBot = (id: string) => {
    if (canManage() || botOf(id)?.owner === props.account.id) return true;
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

  async function grant(principal: GroupPrincipal, role: GroupRole | null): Promise<string | null> {
    if (busy()) return null;
    setBusy(true);
    setError(null);
    const refused = await props.onChangeGrant(principal, role);
    setBusy(false);
    if (refused) setError(refused);
    return refused;
  }

  async function subscription(
    bot: string,
    value: "mentions" | "new_threads",
  ): Promise<string | null> {
    if (busy()) return null;
    setBusy(true);
    setError(null);
    const refused = await props.onChangeSubscription(bot, value);
    setBusy(false);
    if (refused) setError(refused);
    return refused;
  }

  return (
    <DialogShell
      title={t("group.members.title", { name: props.group.name })}
      closeLabel={t("group.members.close")}
      size="md"
      class="group-sheet"
      busy={busy()}
      onClose={props.onClose}
    >
      <div class="group-sheet__form">
        <div class="group-members__links">
          <button class="link-btn" type="button" onClick={props.onOpenThreads}>
            <Icon name="message" size="sm" />
            {t("group.threads.label")}
          </button>
        </div>
        <Show when={!props.soloLocal}>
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
                  <Show
                    when={canManage() && known.member.id !== props.group.owner}
                    fallback={<span class="badge">{roleLabel(roleOf(known))}</span>}
                  >
                    <select
                      class="input group-members__role-select"
                      aria-label={t("group.members.roleFor", { name: userName(known.member.id) })}
                      value={known.role ?? ""}
                      disabled={busy()}
                      onChange={(event) => {
                        const role = event.currentTarget.value;
                        if (role === "read" || role === "post" || role === "manage") {
                          void grant(known.member, role);
                        }
                      }}
                    >
                      <option value="read">{t("group.role.read")}</option>
                      <option value="post">{t("group.role.post")}</option>
                      <option value="manage">{t("group.role.manage")}</option>
                    </select>
                  </Show>
                  <Show when={canRevokeUser(known.member.id)}>
                    <button
                      class="btn btn--quiet"
                      type="button"
                      disabled={busy()}
                      aria-label={t("group.members.revokeUser", {
                        name: userName(known.member.id),
                      })}
                      onClick={() => void grant(known.member, null)}
                    >
                      {t("group.members.revoke")}
                    </button>
                  </Show>
                </div>
              )}
            </For>
            <Show when={canManage() && availableUsers().length > 0}>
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
        </Show>

        <section class="group-members__section" aria-labelledby="group-members-bots">
          <h3 class="group-sheet__legend" id="group-members-bots">
            {t("group.members.bots")}
          </h3>
          <For each={props.group.members.filter((known) => known.member.kind === "bot")}>
            {(known) => (
              <div class="group-members__row">
                <Show when={botOf(known.member.id)} keyed>
                  {(knownBot) => <BotAvatar name={knownBot.name} picture={knownBot.picture} />}
                </Show>
                <span class="group-members__name">
                  {botName(known.member.id)}
                  <Show when={known.added_by}>
                    {(adder) => (
                      <span class="group-members__note">
                        {t("group.members.addedBy", { name: userName(adder()) })}
                      </span>
                    )}
                  </Show>
                </span>
                <span class="badge">{roleLabel(roleOf(known))}</span>
                <Show
                  when={canManage()}
                  fallback={
                    <span class="badge">
                      {known.subscription === "new_threads"
                        ? t("group.members.subscription.new")
                        : t("group.members.subscription.mentions")}
                    </span>
                  }
                >
                  <select
                    class="input group-members__role-select"
                    aria-label={t("group.members.subscriptionFor", {
                      name: botName(known.member.id),
                    })}
                    value={known.subscription ?? "mentions"}
                    disabled={busy()}
                    onChange={(event) => {
                      const value = event.currentTarget.value;
                      if (value === "mentions" || value === "new_threads") {
                        void subscription(known.member.id, value);
                      }
                    }}
                  >
                    <option value="mentions">{t("group.members.subscription.mentions")}</option>
                    <option value="new_threads">{t("group.members.subscription.new")}</option>
                  </select>
                </Show>
                <Show when={canRevokeBot(known.member.id)}>
                  <button
                    class="btn btn--quiet"
                    type="button"
                    disabled={busy()}
                    aria-label={
                      canManage()
                        ? t("group.members.revokeBot", {
                            name: botName(known.member.id),
                          })
                        : t("group.members.removeBot", {
                            name: botName(known.member.id),
                          })
                    }
                    onClick={() =>
                      canManage()
                        ? void grant(known.member, null)
                        : void change(known.member, false)
                    }
                  >
                    {canManage() ? t("group.members.revoke") : t("common.remove")}
                  </button>
                </Show>
              </div>
            )}
          </For>
          <Show when={canManage() && availableBots().length > 0}>
            <div class="group-members__add">
              <select
                class="input"
                aria-label={t("group.members.chooseBot")}
                value={bot()}
                onChange={(event) => setBot(event.currentTarget.value)}
              >
                <option value="">{t("group.members.chooseBot")}</option>
                <For each={availableBots()}>
                  {(known) => <option value={known.id}>{botName(known.id)}</option>}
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
        <Show when={!props.soloLocal && localBotInvolved() && groupShared()}>
          <p class="field__hint" data-local-bot-note>
            {t("collaboration.localBotNote")}
          </p>
        </Show>
        <Show when={!props.soloLocal}>
          <Show when={props.group.everyone}>
            {(everyone) => (
              <section class="group-members__section" aria-labelledby="group-members-everyone">
                <h3 class="group-sheet__legend" id="group-members-everyone">
                  {t("group.members.everyone")}
                </h3>
                <div class="group-members__row">
                  <span class="group-members__everyone" aria-hidden="true">
                    <Icon name="users" size="sm" />
                  </span>
                  <span class="group-members__name">{t("group.members.everyone")}</span>
                  <Show
                    when={canManage()}
                    fallback={<span class="badge">{roleLabel(everyone())}</span>}
                  >
                    <select
                      class="input group-members__role-select"
                      aria-label={t("group.members.roleFor", {
                        name: t("group.members.everyone"),
                      })}
                      value={everyone()}
                      disabled={busy()}
                      onChange={(event) => {
                        const role = event.currentTarget.value;
                        if (role === "read" || role === "post") {
                          void grant({ kind: "everyone" }, role);
                        }
                      }}
                    >
                      <option value="read">{t("group.role.read")}</option>
                      <option value="post">{t("group.role.post")}</option>
                    </select>
                    <button
                      class="btn btn--quiet"
                      type="button"
                      disabled={busy()}
                      aria-label={t("group.members.revokeEveryone")}
                      onClick={() => void grant({ kind: "everyone" }, null)}
                    >
                      {t("group.members.revoke")}
                    </button>
                  </Show>
                </div>
              </section>
            )}
          </Show>
          <Show when={canManage() && !props.group.everyone}>
            <section class="group-members__section">
              <button
                class="btn btn--quiet"
                type="button"
                disabled={busy()}
                onClick={() => void grant({ kind: "everyone" }, "read")}
              >
                {t("group.members.makePublic")}
              </button>
            </section>
          </Show>
        </Show>
        <Show when={error()}>
          {(said) => (
            <p class="roster__form-error" role="alert">
              {said()}
            </p>
          )}
        </Show>
      </div>
    </DialogShell>
  );
}

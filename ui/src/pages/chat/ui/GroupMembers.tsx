import { createSignal, For, Show } from "solid-js";
import type { Account, Bot, Computer, Group, GroupPrincipal, GroupRole, User } from "@/shared/api";
import { api } from "@/shared/api";
import { t } from "@/shared/i18n";
import { botDisplayName, botHomeIsLocal } from "@/shared/lib/computers";
import { canManageGroup } from "@/shared/lib/domain";
import { createCopyFeedback } from "@/shared/lib/interaction";
import { freshRequestId } from "@/shared/lib/primitives";
import Avatar from "@/shared/ui/Avatar";
import Badge from "@/shared/ui/Badge";
import BotAvatar from "@/shared/ui/BotAvatar";
import Button from "@/shared/ui/Button";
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
  // Optional navigation to a Bot's memory or model settings. Callers without
  // the route see the same notice pointing to those settings.
  onOpenBotMemory?: (botId: string) => void;
  onOpenBotModel?: (botId: string) => void;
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
  const [inviting, setInviting] = createSignal(false);
  const [inviteError, setInviteError] = createSignal<string | null>(null);
  const inviteCopy = createCopyFeedback();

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
  // The Bots this add already affects or is about to affect: current Bot
  // members and the Bot chosen in the picker.
  const involvedBots = () => {
    const ids = [
      ...props.group.members.flatMap((known) =>
        known.member.kind === "bot" ? [known.member.id] : [],
      ),
      ...(bot() === "" ? [] : [bot()]),
    ];
    return [...new Set(ids)]
      .map((id) => botOf(id))
      .filter((known): known is Bot => known !== undefined);
  };
  const sharedMemoryBots = () => {
    if (!groupShared()) return [];
    return involvedBots().filter(
      (known) =>
        known.owner === props.account.id &&
        known.primary !== true &&
        (known.owner_memory_count ?? 0) > 0,
    );
  };
  const sharedPersonalModelBots = () => {
    if (!groupShared()) return [];
    return involvedBots().filter(
      (known) => known.owner === props.account.id && known.uses_personal_model === true,
    );
  };
  const canManage = () => canManageGroup(props.group, props.account);
  // Outside-Space invitations need a Space Owner or Admin who also manages the
  // Group, matching the Host's invitation write authority.
  const canInviteOutside = () => !props.soloLocal && props.account.is_admin && canManage();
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

  async function copyInvite(): Promise<void> {
    if (inviting() || !canInviteOutside()) return;
    setInviting(true);
    setInviteError(null);
    try {
      const label = Array.from(props.group.name.trim()).slice(0, 64).join("");
      const answer = await api.createSpaceInvitation(label, freshRequestId(), 1, undefined, {
        kind: "group",
        id: props.group.id,
      });
      const url = typeof answer?.url === "string" ? answer.url.trim() : "";
      if (url === "") {
        setInviteError(t("settings.invite.createFailed"));
        return;
      }
      const outcome = await inviteCopy.copy(url);
      if (outcome === "failed") setInviteError(t("settings.invite.copyFailed"));
    } catch {
      setInviteError(t("settings.invite.createFailed"));
    } finally {
      setInviting(false);
    }
  }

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
          <Button variant="link" onClick={props.onOpenThreads}>
            <Icon name="message" size="sm" />
            {t("group.threads.label")}
          </Button>
        </div>
        <Show when={canInviteOutside()}>
          <div class="group-members__invite">
            <Button
              variant="quiet"
              icon={inviteCopy.state() === "copied" ? "check" : "copy"}
              loading={inviting()}
              disabled={busy() || inviting()}
              onClick={() => void copyInvite()}
            >
              {inviteCopy.state() === "copied"
                ? t("settings.people.copied")
                : t("settings.invite.copy")}
            </Button>
            <Show when={inviteError()}>
              {(message) => (
                <p class="group-members__invite-note" role="status">
                  {message()}
                </p>
              )}
            </Show>
            <span class="sr-only" role="status" aria-live="polite">
              {inviteCopy.state() === "copied" ? t("settings.people.copied") : ""}
            </span>
          </div>
        </Show>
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
                    fallback={<Badge>{roleLabel(roleOf(known))}</Badge>}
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
                    <Button
                      disabled={busy()}
                      ariaLabel={t("group.members.revokeUser", {
                        name: userName(known.member.id),
                      })}
                      onClick={() => void grant(known.member, null)}
                    >
                      {t("group.members.revoke")}
                    </Button>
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
                <Button
                  disabled={busy() || user() === ""}
                  onClick={() => {
                    const id = user();
                    if (id) void change({ kind: "user", id }, true);
                  }}
                >
                  {t("common.add")}
                </Button>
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
                  <Show when={props.soloLocal === true ? null : known.added_by}>
                    {(adder) => (
                      <span class="group-members__note">
                        {t("group.members.addedBy", { name: userName(adder()) })}
                      </span>
                    )}
                  </Show>
                </span>
                <Show when={!props.soloLocal}>
                  <Badge>{roleLabel(roleOf(known))}</Badge>
                </Show>
                <Show
                  when={canManage()}
                  fallback={
                    <Badge>
                      {known.subscription === "new_threads"
                        ? t("group.members.subscription.new")
                        : t("group.members.subscription.mentions")}
                    </Badge>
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
                  <Button
                    disabled={busy()}
                    ariaLabel={
                      props.soloLocal || !canManage()
                        ? t("group.members.removeBot", {
                            name: botName(known.member.id),
                          })
                        : t("group.members.revokeBot", {
                            name: botName(known.member.id),
                          })
                    }
                    onClick={() =>
                      canManage()
                        ? void grant(known.member, null)
                        : void change(known.member, false)
                    }
                  >
                    {props.soloLocal || !canManage()
                      ? t("common.remove")
                      : t("group.members.revoke")}
                  </Button>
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
              <Button
                disabled={busy() || bot() === ""}
                onClick={() => {
                  const id = bot();
                  if (id) void change({ kind: "bot", id }, true);
                }}
              >
                {t("common.add")}
              </Button>
            </div>
          </Show>
        </section>
        <Show when={!props.soloLocal && localBotInvolved() && groupShared()}>
          <p class="field__hint" data-local-bot-note>
            {t("collaboration.localBotNote")}
          </p>
        </Show>
        <Show when={!props.soloLocal}>
          <For each={sharedMemoryBots()}>
            {(known) => (
              <p class="field__hint" data-shared-memory-note data-bot-id={known.id}>
                <Show when={sharedMemoryBots().length > 1}>
                  <strong>{botName(known.id)}: </strong>
                </Show>
                {props.onOpenBotMemory
                  ? t("bot.share.memoryNote", { count: known.owner_memory_count ?? 0 })
                  : t("bot.share.memoryNoteWhere", {
                      count: known.owner_memory_count ?? 0,
                    })}
                <Show when={props.onOpenBotMemory}>
                  {" "}
                  <Button variant="link" onClick={() => props.onOpenBotMemory?.(known.id)}>
                    {t("bot.share.memoryAction")}
                  </Button>
                </Show>
              </p>
            )}
          </For>
          <For each={sharedPersonalModelBots()}>
            {(known) => (
              <p class="field__hint" data-shared-personal-model-note data-bot-id={known.id}>
                <Show when={sharedPersonalModelBots().length > 1}>
                  <strong>{botName(known.id)}: </strong>
                </Show>
                {props.onOpenBotModel
                  ? t("bot.share.personalModelNote")
                  : t("bot.share.personalModelNoteWhere")}
                <Show when={props.onOpenBotModel}>
                  {" "}
                  <Button variant="link" onClick={() => props.onOpenBotModel?.(known.id)}>
                    {t("bot.share.switchModel")}
                  </Button>
                </Show>
              </p>
            )}
          </For>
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
                  <Show when={canManage()} fallback={<Badge>{roleLabel(everyone())}</Badge>}>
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
                    <Button
                      disabled={busy()}
                      ariaLabel={t("group.members.revokeEveryone")}
                      onClick={() => void grant({ kind: "everyone" }, null)}
                    >
                      {t("group.members.revoke")}
                    </Button>
                  </Show>
                </div>
              </section>
            )}
          </Show>
          <Show when={canManage() && !props.group.everyone}>
            <section class="group-members__section">
              <Button disabled={busy()} onClick={() => void grant({ kind: "everyone" }, "read")}>
                {t("group.members.makePublic")}
              </Button>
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

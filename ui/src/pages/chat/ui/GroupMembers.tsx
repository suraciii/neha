import { createSignal, For, Show } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { Account, Bot, Computer, Group, GroupPrincipal, GroupRole, User } from "@/shared/api";
import { api } from "@/shared/http";

import { t } from "@/shared/i18n";
import { botDisplayName, botHomeIsLocal } from "@/shared/lib/computers";
import { canManageGroup } from "@/shared/lib/domain";
import { createCopyFeedback } from "@/shared/lib/interaction";
import { freshRequestId } from "@/shared/lib/primitives";
import Avatar from "@/shared/ui/Avatar";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import { Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";
import "./GroupMembers.css";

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

const ROLES: GroupRole[] = ["read", "post", "manage"];
const ROLE_RANK: Record<GroupRole, number> = { read: 1, post: 2, manage: 3 };

function roleLabel(role: GroupRole | null | undefined): string {
  return role ? t(`group.role.${role}`) : "";
}

// The actual role is the higher of the individual Grant and Everyone; only the
// individual Grant is checked in the role menu.
function effectiveRole(
  personal: GroupRole | null | undefined,
  everyone: GroupRole | null | undefined,
): GroupRole | null {
  if (!personal) return everyone ?? null;
  if (!everyone) return personal;
  return ROLE_RANK[personal] >= ROLE_RANK[everyone] ? personal : everyone;
}

function followsEveryone(
  personal: GroupRole | null | undefined,
  everyone: GroupRole | null | undefined,
): boolean {
  return personal !== null && personal !== undefined && everyone !== null && everyone !== undefined
    ? ROLE_RANK[personal] < ROLE_RANK[everyone]
    : false;
}

function GroupRoleMenu(props: {
  name: string;
  container: string;
  personal: GroupRole | null;
  effective: GroupRole | null;
  everyone?: GroupRole;
  busy: boolean;
  canRemove: boolean;
  onPick: (role: GroupRole) => void;
  onRemove: () => void;
}) {
  const [open, setOpen] = createSignal(false);
  let trigger: HTMLButtonElement | undefined;
  const title = () => t("grants.roleMenu.title", { name: props.container });
  const menuLabel = () => t("group.members.roleFor", { name: props.name });
  const options = () =>
    ROLES.map((role) => ({
      role,
      checked: props.personal === role,
      busy: props.busy,
    }));
  return (
    <>
      <button
        ref={trigger}
        type="button"
        class="group-members__role-trigger"
        data-group-role=""
        aria-haspopup="menu"
        aria-expanded={open() ? "true" : "false"}
        aria-label={menuLabel()}
        disabled={props.busy}
        onClick={() => setOpen((value) => !value)}
      >
        <span>{roleLabel(props.effective) || "—"}</span>
        <Icon name="chevron-down" size="sm" />
      </button>
      <MenuPanel
        anchor={trigger}
        open={open()}
        label={menuLabel()}
        onClose={() => setOpen(false)}
        align="end"
        minWidth={240}
        maxWidth={320}
        class="group-members__role-menu"
        header={
          <>
            <span class="action-menu__name">{props.name}</span>
            <span class="action-menu__role">{title()}</span>
            <Show when={props.everyone}>
              {(everyone) => (
                <span class="action-menu__role">
                  {t("grants.roleMenu.everyoneNote", { role: roleLabel(everyone()) })}
                </span>
              )}
            </Show>
          </>
        }
      >
        <For each={options()}>
          {(option) => (
            <MenuItem
              label={roleLabel(option.role)}
              hint={t(`group.members.roleHint.${option.role}`)}
              checked={option.checked}
              iconEnd={option.checked ? "check" : undefined}
              ariaDisabled={option.busy}
              data-group-role-option={option.role}
              onSelect={() => {
                if (!option.busy) props.onPick(option.role);
              }}
            />
          )}
        </For>
        <Show when={props.canRemove}>
          <MenuSeparator />
          <MenuItem
            label={t("grants.roleMenu.remove")}
            icon="minus"
            danger
            ariaDisabled={props.busy}
            data-group-role-remove=""
            onSelect={() => {
              if (!props.busy) props.onRemove();
            }}
          />
        </Show>
      </MenuPanel>
    </>
  );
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
  // One row asks for confirmation at a time; Cancel or a successful revoke
  // closes it, so a late answer never opens another row's confirmation.
  const [revokeArmed, setRevokeArmed] = createSignal<string | null>(null);
  let sheetRoot: HTMLDivElement | undefined;
  const inviteCopy = createCopyFeedback();

  const userName = (id: string) =>
    props.users.find((known) => known.id === id)?.display_name ?? t("group.member");
  // The reader's own row names them so its role and removal controls say who
  // they act on when read aloud.
  const memberName = (id: string) =>
    id === props.account.id ? t("grants.you", { name: userName(id) }) : userName(id);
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
    props.users.filter(
      (known) =>
        known.id !== props.account.id && known.id !== props.group.owner && !hasUser(known.id),
    );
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
  const individualUsers = () =>
    props.group.members.filter(
      (known) => known.member.kind === "user" && known.member.id !== props.group.owner,
    );
  const botMembers = () => props.group.members.filter((known) => known.member.kind === "bot");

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
    // Clear only the picker that still names the member this write was for.
    if (member.kind === "user" && user() === member.id) setUser("");
    if (member.kind === "bot" && bot() === member.id) setBot("");
    return null;
  }

  async function grant(principal: GroupPrincipal, role: GroupRole | null): Promise<string | null> {
    if (busy()) return null;
    setBusy(true);
    setError(null);
    const refused = await props.onChangeGrant(principal, role);
    setBusy(false);
    if (refused) {
      setError(refused);
      return refused;
    }
    // A role change refreshes the row; removal leaves focus to InlineConfirm's
    // fallback so the keyboard follows the row that remains.
    if (role !== null) refocusRow(grantKey(principal));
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
    if (refused) {
      setError(refused);
      return refused;
    }
    refocusRow(`bot:${bot}`);
    return refused;
  }

  function removalHint(name: string, everyone: GroupRole | undefined): string {
    if (everyone !== undefined) {
      return t("grants.remove.stillEveryone", { name, role: roleLabel(everyone) });
    }
    return t("grants.remove.loses", { name, container: t("grants.container.group") });
  }

  // After a row disappears the keyboard lands on the nearest remaining member
  // control, or on the dialog's Close when nothing else is left.
  function focusAfterRevoke(key?: string): HTMLElement | null {
    const dialog = sheetRoot?.isConnected ? sheetRoot : null;
    if (key !== undefined) {
      const ownRow = [...(dialog?.querySelectorAll<HTMLElement>("[data-member-row]") ?? [])].find(
        (row) => row.dataset.memberRow === key,
      );
      const own = ownRow?.querySelector<HTMLElement>(
        "[data-group-role]:not([hidden]), .group-members__role-select, .group-members__remove:not([hidden])",
      );
      if (own?.isConnected && !(own as HTMLButtonElement).disabled) return own;
    }
    const groups = [
      "[data-group-role]:not([hidden]), .group-members__role-select:not([hidden]), .group-members__remove:not([hidden])",
      ".group-members__add select, .group-members__add button, .group-members__make-public, .dialog__close",
    ];
    for (const selector of groups) {
      for (const candidate of dialog?.querySelectorAll<HTMLElement>(selector) ?? []) {
        if (candidate.isConnected && !(candidate as HTMLButtonElement).disabled) return candidate;
      }
    }
    return dialog?.querySelector<HTMLElement>(".dialog__close") ?? null;
  }

  function grantKey(principal: GroupPrincipal): string {
    return principal.kind === "everyone" ? "everyone" : `${principal.kind}:${principal.id}`;
  }

  // A successful role or subscription change rebuilds the row from the
  // refreshed Group, so put the keyboard back on the row's own control.
  function refocusRow(key: string): void {
    const focus = () => {
      const target = focusAfterRevoke(key);
      if (target?.isConnected) target.focus({ preventScroll: true });
    };
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(focus);
    else setTimeout(focus, 0);
  }

  async function revokeUserRow(member: Group["members"][number], key: string): Promise<void> {
    if (busy()) return;
    const refused = await grant(member.member, null);
    if (refused === null) setRevokeArmed((current) => (current === key ? null : current));
  }

  async function revokeBotRow(member: Group["members"][number], key: string): Promise<void> {
    if (busy()) return;
    const manager = canManage();
    const refused = manager ? await grant(member.member, null) : await change(member.member, false);
    if (refused === null) setRevokeArmed((current) => (current === key ? null : current));
  }

  async function revokeEveryoneRow(): Promise<void> {
    if (busy()) return;
    const refused = await grant({ kind: "everyone" }, null);
    if (refused === null) {
      setRevokeArmed((current) => (current === "everyone" ? null : current));
    }
  }

  function memberRow(known: Group["members"][number]) {
    const id = () => known.member.id;
    const key = () => `user:${id()}`;
    const name = () => memberName(id());
    const personal = () => known.role ?? null;
    const effective = () => effectiveRole(personal(), props.group.everyone);
    return (
      <div class="group-members__row" data-member-row={key()}>
        <Avatar name={userName(id())} small />
        <span class="group-members__name">
          <span>{name()}</span>
          <Show when={followsEveryone(personal(), props.group.everyone)}>
            <span class="group-members__note">
              {t("grants.source.everyone", {
                personal: roleLabel(personal()),
                everyone: roleLabel(props.group.everyone),
              })}
            </span>
          </Show>
        </span>
        <Show when={canManage()} fallback={<Badge>{roleLabel(effective()) || "—"}</Badge>}>
          <GroupRoleMenu
            name={name()}
            container={props.group.name}
            personal={personal()}
            effective={effective()}
            everyone={props.group.everyone}
            busy={busy()}
            canRemove={canRevokeUser(id())}
            onPick={(role) => void grant(known.member, role)}
            onRemove={() => setRevokeArmed(key())}
          />
          <Show when={canRevokeUser(id())}>
            <InlineConfirm
              armed={revokeArmed() === key()}
              label={t("grants.roleMenu.remove")}
              ariaLabel={t("group.members.revokeUser", { name: name() })}
              confirmLabel={t("grants.roleMenu.remove")}
              hint={removalHint(name(), props.group.everyone)}
              hiddenTrigger
              disabled={busy()}
              working={busy()}
              fallback={() => focusAfterRevoke(key())}
              onArm={() => setRevokeArmed(key())}
              onCancel={() => setRevokeArmed((current) => (current === key() ? null : current))}
              onConfirm={() => revokeUserRow(known, key())}
            />
          </Show>
        </Show>
      </div>
    );
  }

  function botRow(known: Group["members"][number]) {
    const id = () => known.member.id;
    const key = () => `bot:${id()}`;
    const visibleBot = () => botOf(id());
    const removableByRemove = () => props.soloLocal === true || !canManage();
    return (
      <div class="group-members__row" data-member-row={key()}>
        <Show
          when={visibleBot()}
          keyed
          fallback={
            <span class="group-members__bot-mark" aria-hidden="true">
              <Icon name="sparkles" size="sm" />
            </span>
          }
        >
          {(shown) => <BotAvatar name={shown.name} picture={shown.picture} size="sm" />}
        </Show>
        <span class="group-members__name">
          <span>{botName(id())}</span>
          <Show when={props.soloLocal === true ? null : known.added_by}>
            {(adder) => (
              <span class="group-members__note">
                {t("group.members.addedBy", {
                  name:
                    adder() === props.account.id
                      ? t("grants.you", { name: userName(adder()) })
                      : userName(adder()),
                })}
              </span>
            )}
          </Show>
        </span>
        <Show when={!props.soloLocal}>
          <Badge>{t("group.role.post")}</Badge>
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
          <Select
            class="group-members__role-select"
            ariaLabel={t("group.members.subscriptionFor", {
              name: botName(id()),
            })}
            value={known.subscription ?? "mentions"}
            disabled={busy()}
            onChange={(event) => {
              const value = event.currentTarget.value;
              if (value === "mentions" || value === "new_threads") {
                void subscription(id(), value);
              }
            }}
          >
            <option value="mentions">{t("group.members.subscription.mentions")}</option>
            <option value="new_threads">{t("group.members.subscription.new")}</option>
          </Select>
        </Show>
        <Show when={canRevokeBot(id())}>
          <InlineConfirm
            armed={revokeArmed() === key()}
            label={removableByRemove() ? t("common.remove") : t("group.members.revoke")}
            ariaLabel={
              removableByRemove()
                ? t("group.members.removeBot", { name: botName(id()) })
                : t("group.members.revokeBot", { name: botName(id()) })
            }
            confirmLabel={removableByRemove() ? t("common.remove") : t("group.members.revoke")}
            hint={
              removableByRemove()
                ? t("group.members.removeBotHint", { name: botName(id()) })
                : t("group.members.revokeBotHint", { name: botName(id()) })
            }
            disabled={busy()}
            working={busy()}
            actionClass="group-members__remove"
            fallback={() => focusAfterRevoke(key())}
            onArm={() => setRevokeArmed(key())}
            onCancel={() => setRevokeArmed((current) => (current === key() ? null : current))}
            onConfirm={() => revokeBotRow(known, key())}
          />
        </Show>
      </div>
    );
  }

  return (
    <DialogShell
      title={t("group.members.heading")}
      closeLabel={t("group.members.close")}
      size="md"
      class="group-sheet"
      busy={busy()}
      panelRef={(element) => {
        sheetRoot = element;
      }}
      onClose={props.onClose}
    >
      <div class="group-sheet__form">
        <section class="group-sheet__summary" aria-label={props.group.name}>
          <div class="group-members__row group-members__summary-row">
            <span class="group-members__mark" aria-hidden="true">
              <Icon name="users" size="sm" />
            </span>
            <span class="group-members__name">
              <strong class="group-members__group-name">{props.group.name}</strong>
              <Show when={!props.soloLocal}>
                <span class="group-members__note">
                  {userName(props.group.owner)} · {t("group.members.owner")}
                </span>
              </Show>
              <Show when={props.group.description}>
                {(description) => (
                  <span class="group-members__description" data-group-description>
                    {description()}
                  </span>
                )}
              </Show>
            </span>
            <Show when={!props.soloLocal}>
              <Badge>{t("group.role.manage")}</Badge>
            </Show>
            <div class="group-members__links">
              <Button variant="link" onClick={props.onOpenThreads}>
                <Icon name="message" size="sm" />
                {t("group.threads.label")}
              </Button>
            </div>
          </div>
        </section>

        <Show when={!props.soloLocal}>
          <Show when={props.group.everyone}>
            {(everyone) => (
              <section class="group-members__section" aria-labelledby="group-members-everyone">
                <h3 class="group-sheet__legend" id="group-members-everyone">
                  {t("group.members.everyone")}
                </h3>
                <div
                  class="group-members__row group-members__row--everyone"
                  data-member-row="everyone"
                >
                  <span class="group-members__everyone" aria-hidden="true">
                    <Icon name="globe" size="sm" />
                  </span>
                  <span class="group-members__name">{t("group.members.everyone")}</span>
                  <Show when={canManage()} fallback={<Badge>{roleLabel(everyone())}</Badge>}>
                    <Select
                      class="group-members__role-select"
                      ariaLabel={t("group.members.roleFor", {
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
                    </Select>
                    <InlineConfirm
                      armed={revokeArmed() === "everyone"}
                      label={t("group.members.revoke")}
                      ariaLabel={t("group.members.revokeEveryone")}
                      confirmLabel={t("group.members.revokeEveryone")}
                      hint={t("grants.removeEveryone.hint", {
                        container: t("grants.container.group"),
                      })}
                      disabled={busy()}
                      working={busy()}
                      actionClass="group-members__remove"
                      fallback={() => focusAfterRevoke("everyone")}
                      onArm={() => setRevokeArmed("everyone")}
                      onCancel={() =>
                        setRevokeArmed((current) => (current === "everyone" ? null : current))
                      }
                      onConfirm={() => revokeEveryoneRow()}
                    />
                  </Show>
                </div>
              </section>
            )}
          </Show>
          <Show when={canManage() && !props.group.everyone}>
            <section class="group-members__section">
              <Button
                class="group-members__make-public"
                disabled={busy()}
                onClick={() => void grant({ kind: "everyone" }, "read")}
              >
                {t("group.members.makePublic")}
              </Button>
            </section>
          </Show>

          <section class="group-members__section" aria-labelledby="group-members-users">
            <h3 class="group-sheet__legend" id="group-members-users">
              {t("group.members.individual")}
            </h3>
            <For each={individualUsers()}>{(known) => memberRow(known)}</For>
            <Show when={canManage() && availableUsers().length > 0}>
              <div class="group-members__add">
                <Select
                  ariaLabel={t("group.members.chooseUser")}
                  value={user()}
                  disabled={busy()}
                  onChange={(event) => {
                    setError(null);
                    setUser(event.currentTarget.value);
                  }}
                >
                  <option value="">{t("group.members.chooseUser")}</option>
                  <For each={availableUsers()}>
                    {(known) => <option value={known.id}>{known.display_name}</option>}
                  </For>
                </Select>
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
              <Show when={user() !== ""}>
                <p class="field__hint group-members__preview" role="status">
                  {t("grants.add.userPreview", {
                    name: userName(user()),
                    container: t("grants.container.group"),
                  })}
                </p>
              </Show>
            </Show>
          </section>
        </Show>

        <section class="group-members__section" aria-labelledby="group-members-bots">
          <h3 class="group-sheet__legend" id="group-members-bots">
            {canManage() && !props.soloLocal
              ? t("group.members.botsReplies")
              : t("group.members.bots")}
          </h3>
          <For each={botMembers()}>{(known) => botRow(known)}</For>
          <Show when={canManage() && availableBots().length > 0}>
            <div class="group-members__add">
              <Select
                ariaLabel={t("group.members.chooseBot")}
                value={bot()}
                disabled={busy()}
                onChange={(event) => {
                  setError(null);
                  setBot(event.currentTarget.value);
                }}
              >
                <option value="">{t("group.members.chooseBot")}</option>
                <For each={availableBots()}>
                  {(known) => <option value={known.id}>{botName(known.id)}</option>}
                </For>
              </Select>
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
            <Show when={bot() !== ""}>
              <p class="field__hint group-members__preview" role="status">
                {t("grants.add.botPreview", {
                  name: botName(bot()),
                  container: t("grants.container.group"),
                })}
              </p>
            </Show>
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
        <Show when={canInviteOutside()}>
          <div class="group-members__invite">
            <p class="field__hint group-members__invite-note">{t("group.members.inviteNote")}</p>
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

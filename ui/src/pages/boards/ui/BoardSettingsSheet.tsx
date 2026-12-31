import { createEffect, createSignal, For, Show, untrack } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type {
  Account,
  BoardView,
  Bot,
  Commands,
  Computer,
  GroupPrincipal,
  GroupRole,
  User,
} from "@/shared/api";
import { api } from "@/shared/http";

import { t } from "@/shared/i18n";
import { botDisplayName, botHomeIsLocal } from "@/shared/lib/computers";
import { canManageBoard, taskTags } from "@/shared/lib/domain";
import { dateTimeLabel } from "@/shared/lib/format";
import { createCopyFeedback } from "@/shared/lib/interaction";
import { freshRequestId } from "@/shared/lib/primitives";
import Avatar from "@/shared/ui/Avatar";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import DialogShell from "@/shared/ui/DialogShell";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input, Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";
import TabBar, { Tab } from "@/shared/ui/TabBar";
import { ContainerAutomations } from "@/widgets/container-automations";
import { boardCommandError } from "../model/errors";
import "./BoardSettingsSheet.css";

interface BoardSettingsSheetProps {
  board: () => BoardView;
  account: Account;
  // A one-person Local Deployment keeps Board settings and Bots while dropping
  // every human sharing surface; its settings entry says what it opens.
  soloLocal?: boolean;
  users: User[];
  bots: Bot[];
  computers: Computer[];
  commands: Commands;
  /** Entry names the panel the reader came for; both share one sheet. */
  initialTab?: "settings" | "share";
  // Re-reads the Board after a write so the sheet shows the record's answer.
  onRefresh: () => Promise<void>;
  // Optional navigation to a Bot's memory or model settings, or Automations.
  onOpenBotMemory?: (botId: string) => void;
  onOpenBotModel?: (botId: string) => void;
  onOpenAutomations?: () => void;
  onClose: () => void;
}

type BoardSettingsTab = "settings" | "share";

const ROLES: GroupRole[] = ["read", "post", "manage"];
const ROLE_RANK: Record<GroupRole, number> = { read: 1, post: 2, manage: 3 };

function sameSet(left: readonly string[], right: readonly string[]): boolean {
  return [...left].sort().join("\u0000") === [...right].sort().join("\u0000");
}

function roleLabel(role: GroupRole | null | undefined): string {
  return role ? t(`group.role.${role}`) : "";
}

// What a User can actually do is the higher of their individual Grant and
// Everyone; a Board row shows that result, while its role menu marks the
// individual Grant it would change.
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

// One User row's role trigger. The label is the effective role; the menu
// checks the individual Grant and explains that Everyone already grants more.
function BoardRoleMenu(props: {
  name: string;
  container: string;
  personal: GroupRole | null;
  effective: GroupRole | null;
  everyone?: GroupRole;
  busy: boolean;
  archived: boolean;
  canRemove: boolean;
  onPick: (role: GroupRole) => void;
  onRemove: () => void;
}) {
  const [open, setOpen] = createSignal(false);
  let trigger: HTMLButtonElement | undefined;
  const title = () => t("grants.roleMenu.title", { name: props.container });
  const menuLabel = () => t("boards.grants.roleFor", { name: props.name });
  const options = () =>
    ROLES.map((role) => ({
      role,
      checked: props.personal === role,
      locked: props.archived || props.busy,
    }));
  return (
    <>
      <button
        ref={trigger}
        type="button"
        class="board-settings__role-trigger"
        data-board-role=""
        aria-haspopup="menu"
        aria-expanded={open() ? "true" : "false"}
        aria-label={menuLabel()}
        disabled={props.busy}
        onClick={() => setOpen((value) => !value)}
      >
        <span>{roleLabel(props.effective)}</span>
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
        class="board-settings__role-menu"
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
              hint={t(`boards.grants.roleHint.${option.role}`)}
              checked={option.checked}
              iconEnd={option.checked ? "check" : undefined}
              ariaDisabled={option.locked}
              data-board-role-option={option.role}
              onSelect={() => {
                if (!option.locked) props.onPick(option.role);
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
            data-board-role-remove=""
            onSelect={() => {
              if (!props.busy) props.onRemove();
            }}
          />
        </Show>
      </MenuPanel>
    </>
  );
}

// One Board's management sheet: Profile and Claimants save together on the
// settings tab, while Grants on the share tab are immediate. A manager reaches
// either tab without walking through the other form first.
export default function BoardSettingsSheet(props: BoardSettingsSheetProps) {
  // Seed editable fields once when the sheet opens so member grant refreshes do
  // not overwrite unsaved edits to the Board's name, description, labels, or
  // claimants. Only an explicit save or discard replaces that draft.
  const initial = untrack(() => props.board());
  const initialTab = untrack<BoardSettingsTab>(() =>
    props.soloLocal ? "settings" : (props.initialTab ?? "settings"),
  );
  const [name, setName] = createSignal(initial.name);
  const [description, setDescription] = createSignal(initial.description ?? "");
  const [claimants, setClaimants] = createSignal<string[]>([...initial.claimants]);
  const [tags, setTags] = createSignal(initial.tags.join(", "));
  const [tab, setTab] = createSignal<BoardSettingsTab>(initialTab);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [addUser, setAddUser] = createSignal("");
  const [addBot, setAddBot] = createSignal("");
  // One Grant row asks for confirmation at a time; Cancel or a successful
  // revoke closes it.
  const [revokeArmed, setRevokeArmed] = createSignal<string | null>(null);
  // These Bots were granted Post by an earlier save attempt whose Board update
  // failed. Keep them visible until the save is retried or the grant revoked.
  const [partialGrants, setPartialGrants] = createSignal<string[]>([]);
  const [partialArmed, setPartialArmed] = createSignal(false);
  const [closeArmed, setCloseArmed] = createSignal(false);
  // The invite link is fetched and copied in one gesture; its URL never enters
  // the sheet's text. A failed clipboard write keeps this URL so the retry does
  // not create a second invitation.
  const [inviting, setInviting] = createSignal(false);
  const [inviteError, setInviteError] = createSignal<string | null>(null);
  let sheetRoot: HTMLDivElement | undefined;
  let closeCancelButton: HTMLButtonElement | undefined;
  let partialTriggerButton: HTMLButtonElement | undefined;
  let partialCancelButton: HTMLButtonElement | undefined;
  let pendingInviteUrl: string | null = null;
  const inviteCopy = createCopyFeedback();
  const afterRender = (focus: () => void) => {
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(focus);
    else setTimeout(focus, 0);
  };

  let closeReturnFocus: HTMLElement | null = null;

  createEffect(
    () => closeArmed(),
    (armed, previous) => {
      let active = true;
      if (armed) {
        const current = document.activeElement;
        closeReturnFocus =
          current instanceof HTMLElement && sheetRoot?.contains(current) ? current : null;
        afterRender(() => {
          if (active && closeCancelButton?.isConnected) closeCancelButton.focus();
        });
      } else if (previous === true) {
        const target = closeReturnFocus;
        closeReturnFocus = null;
        afterRender(() => {
          if (!active) return;
          if (target?.isConnected && !(target as HTMLButtonElement).disabled) {
            target.focus();
            return;
          }
          const fallback =
            sheetRoot?.querySelector<HTMLElement>(".dialog__close") ?? sheetRoot ?? null;
          if (fallback?.isConnected) fallback.focus();
        });
      }
      return () => {
        active = false;
      };
    },
  );

  createEffect(
    () => partialArmed(),
    (armed, previous) => {
      let active = true;
      if (armed) {
        afterRender(() => {
          if (active && partialCancelButton?.isConnected) partialCancelButton.focus();
        });
      } else if (previous === true) {
        afterRender(() => {
          if (active && partialTriggerButton?.isConnected && !partialTriggerButton.disabled) {
            partialTriggerButton.focus();
          }
        });
      }
      return () => {
        active = false;
      };
    },
  );
  // Outside-Space invitations are created by a Space Owner or Admin, and only
  // for a Board that caller also manages. A Member's container Grant alone is
  // not enough authority for the Host's invitation write.
  const canShareOutside = () =>
    !props.soloLocal &&
    !props.board().archived &&
    props.account.is_admin &&
    canManageBoard(props.board(), props.account);
  const manage = () => canManageBoard(props.board(), props.account);

  const owner = () => props.board().owner;
  const archived = () => props.board().archived;
  const userName = (id: string) => props.users.find((known) => known.id === id)?.display_name ?? id;
  // The sheet names Bots without their Computers, so same-named Bots are told
  // apart by ID tail.
  const botLabel = (known: Bot) => botDisplayName(known, props.bots, []);
  const botName = (id: string) => {
    const known = props.bots.find((bot) => bot.id === id);
    return known ? botLabel(known) : id;
  };
  const memberIds = () =>
    props
      .board()
      .members.filter((known) => known.member.kind === "bot")
      .map((known) => known.member.id);
  const botMembers = () => props.board().members.filter((known) => known.member.kind === "bot");
  const userMembers = () =>
    props
      .board()
      .members.filter((known) => known.member.kind === "user" && known.member.id !== owner());
  const grantableUsers = () =>
    props.users.filter(
      (known) =>
        known.id !== owner() &&
        !props
          .board()
          .members.some((member) => member.member.kind === "user" && member.member.id === known.id),
    );
  const grantableBots = () =>
    props.bots.filter(
      (known) =>
        !props
          .board()
          .members.some((member) => member.member.kind === "bot" && member.member.id === known.id),
    );
  // The Bots the advanced claiming switch can speak for: every Bot already on
  // the Board, plus a claimant the record still names without a Grant.
  const boardBots = () => {
    const ids = new Set([...memberIds(), ...claimants()]);
    return props.bots.filter((known) => ids.has(known.id));
  };
  // A Local Bot joining a Board with other people or Everyone access gets one
  // gentle note. A Bot member, a chosen claimant, or a Bot about to be granted
  // counts as involved.
  const localBotInvolved = () => {
    const ids = [
      ...botMembers().map((known) => known.member.id),
      ...claimants(),
      ...(addBot() === "" ? [] : [addBot()]),
    ];
    return ids.some((id) => {
      const known = props.bots.find((bot) => bot.id === id);
      return known !== undefined && botHomeIsLocal(known, props.computers);
    });
  };
  const boardShared = () =>
    props.board().everyone !== undefined ||
    addUser() !== "" ||
    owner() !== props.account.id ||
    props
      .board()
      .members.some(
        (known) => known.member.kind === "user" && known.member.id !== props.account.id,
      );
  // The Bots this Board already carries or is about to carry: Bot members,
  // chosen claimants, and the Bot selected in the add picker.
  const involvedBots = () => {
    const ids = [
      ...botMembers().map((known) => known.member.id),
      ...claimants(),
      ...(addBot() === "" ? [] : [addBot()]),
    ];
    return [...new Set(ids)]
      .map((id) => props.bots.find((bot) => bot.id === id))
      .filter((known): known is Bot => known !== undefined);
  };
  const sharedMemoryBots = () => {
    if (!boardShared()) return [];
    return involvedBots().filter(
      (known) =>
        known.owner === props.account.id &&
        known.primary !== true &&
        (known.owner_memory_count ?? 0) > 0,
    );
  };
  const sharedPersonalModelBots = () => {
    if (!boardShared()) return [];
    return involvedBots().filter(
      (known) => known.owner === props.account.id && known.uses_personal_model === true,
    );
  };

  const dirty = () => {
    const current = props.board();
    return (
      name().trim() !== current.name ||
      description().trim() !== (current.description ?? "") ||
      !sameSet(taskTags(tags()), current.tags) ||
      !sameSet(claimants(), current.claimants)
    );
  };
  const pendingGrantIds = () => claimants().filter((id) => !memberIds().includes(id));
  const changedPermissions = () => pendingGrantIds().filter((id) => !partialGrants().includes(id));

  async function refreshQuietly(): Promise<void> {
    try {
      await props.onRefresh();
    } catch {
      // The write already has a clear error; a stale list can be retried next.
    }
  }

  // Runs one immediate Grant write and re-reads the Board on success. The
  // sheet treats every refusal the same way: it stays open with the reason.
  async function apply(write: () => Promise<unknown>): Promise<boolean> {
    if (busy()) return false;
    setBusy(true);
    setError(null);
    try {
      await write();
      await props.onRefresh();
      return true;
    } catch (reason) {
      setError(boardCommandError(reason));
      return false;
    } finally {
      setBusy(false);
    }
  }

  function setClaiming(id: string, on: boolean): void {
    if (archived() || partialGrants().includes(id)) return;
    setClaimants((known) => {
      if (on) return known.includes(id) ? known : [...known, id];
      return known.filter((candidate) => candidate !== id);
    });
  }

  async function save(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (busy() || archived() || name().trim() === "") return;
    setBusy(true);
    setError(null);
    setCloseArmed(false);
    const board = props.board().board;
    const grants = changedPermissions();
    const grantedNow: string[] = [];
    let wrote = false;
    try {
      for (const id of grants) {
        await props.commands.command("board_grant_set", {
          board,
          principal: { kind: "bot", id },
          role: "post",
        });
        grantedNow.push(id);
      }
      const trimmedDescription = description().trim();
      const heldDescription = props.board().description ?? "";
      const trimmedName = name().trim();
      const normalizedTags = taskTags(tags());
      await props.commands.command("board_update", {
        board,
        name: trimmedName,
        ...(trimmedDescription === heldDescription
          ? {}
          : trimmedDescription === ""
            ? { clear_description: true }
            : { description: trimmedDescription }),
        claimants: claimants(),
        tags: normalizedTags,
      });
      setName(trimmedName);
      setDescription(trimmedDescription);
      setTags(normalizedTags.join(", "));
      setPartialGrants((known) => known.filter((id) => !claimants().includes(id)));
      setPartialArmed(false);
      wrote = true;
    } catch (reason) {
      const stillPending = [...new Set([...partialGrants(), ...grantedNow])].filter((id) =>
        claimants().includes(id),
      );
      setPartialGrants(stillPending);
      setError(
        stillPending.length > 0
          ? `${t("boards.settings.partialTitle")} ${boardCommandError(reason)}`
          : boardCommandError(reason),
      );
    } finally {
      setBusy(false);
    }
    // Re-read after releasing the busy state so a read failure is never
    // mistaken for a failed write or mistaken for a granted permission.
    if (wrote) {
      try {
        await props.onRefresh();
      } catch {
        setError(t("settings.read.error"));
      }
    } else {
      await refreshQuietly();
    }
  }

  function grant(principal: GroupPrincipal, role: GroupRole) {
    if (busy() || archived() || !manage()) return;
    void apply(() =>
      props.commands.command("board_grant_set", {
        board: props.board().board,
        principal,
        role,
      }),
    ).then((saved) => {
      if (saved) refocusRow(grantKey(principal));
    });
  }

  async function revoke(principal: GroupPrincipal): Promise<void> {
    if (busy() || !manage()) return;
    const board = props.board().board;
    const key = principal.kind === "everyone" ? "everyone" : `${principal.kind}:${principal.id}`;
    const saved = await apply(() =>
      props.commands.command("board_grant_revoke", {
        board,
        principal,
      }),
    );
    if (!saved) return;
    setRevokeArmed((current) => (current === key ? null : current));
    if (principal.kind === "bot") {
      setClaimants((known) => known.filter((id) => id !== principal.id));
      setPartialGrants((known) => known.filter((id) => id !== principal.id));
    }
  }

  async function revokeNewGrants(): Promise<void> {
    if (busy()) return;
    setBusy(true);
    setError(null);
    const remaining: string[] = [];
    try {
      for (const id of partialGrants()) {
        try {
          await props.commands.command("board_grant_revoke", {
            board: props.board().board,
            principal: { kind: "bot", id },
          });
          setClaimants((known) => known.filter((candidate) => candidate !== id));
        } catch (reason) {
          remaining.push(id);
          setError(boardCommandError(reason));
        }
      }
      setPartialGrants(remaining);
      setPartialArmed(false);
      await refreshQuietly();
    } finally {
      setBusy(false);
    }
  }

  async function copyInvite(): Promise<void> {
    if (inviting() || !canShareOutside()) return;
    setInviting(true);
    setInviteError(null);
    try {
      if (pendingInviteUrl === null) {
        const board = props.board();
        const label = Array.from(board.name.trim()).slice(0, 64).join("");
        const answer = await api.createSpaceInvitation(label, freshRequestId(), 1, undefined, {
          kind: "board",
          id: board.board,
        });
        const url = typeof answer?.url === "string" ? answer.url.trim() : "";
        if (url === "") {
          setInviteError(t("settings.invite.createFailed"));
          return;
        }
        pendingInviteUrl = url;
      }
      const outcome = await inviteCopy.copy(pendingInviteUrl);
      if (outcome === "failed") {
        setInviteError(t("settings.invite.copyFailed"));
        return;
      }
      pendingInviteUrl = null;
    } catch {
      setInviteError(t("settings.invite.createFailed"));
    } finally {
      setInviting(false);
    }
  }

  function requestClose(): void {
    if (busy()) return;
    if (dirty() || partialGrants().length > 0) {
      setCloseArmed(true);
      return;
    }
    props.onClose();
  }

  // After a row disappears the keyboard lands on the nearest remaining Grant
  // control, or on the dialog's Close when the list is empty.
  function focusAfterRevoke(key?: string): HTMLElement | null {
    const dialog = sheetRoot?.isConnected ? sheetRoot : null;
    if (key !== undefined) {
      const ownRow = [...(dialog?.querySelectorAll<HTMLElement>("[data-grant-row]") ?? [])].find(
        (row) => row.dataset.grantRow === key,
      );
      const own = ownRow?.querySelector<HTMLElement>(
        "[data-board-role]:not([hidden]), .board-settings__role, .board-settings__remove:not([hidden])",
      );
      if (own?.isConnected && !(own as HTMLButtonElement).disabled) return own;
    }
    const groups = [
      "[data-board-role]:not([hidden]), .board-settings__remove:not([hidden])",
      ".board-settings__role, .board-settings__add select, .board-settings__add button",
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

  // A successful role change rebuilds the row from the refreshed Board, so the
  // menu's own focus return lands on a replaced trigger. Once the new row is in
  // place, put the keyboard back on its role control.
  function refocusRow(key: string): void {
    const focus = () => {
      const target = focusAfterRevoke(key);
      if (target?.isConnected) target.focus({ preventScroll: true });
    };
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(focus);
    else setTimeout(focus, 0);
  }

  function removalHint(name: string, everyone: GroupRole | undefined): string {
    if (everyone !== undefined) {
      return t("grants.remove.stillEveryone", { name, role: roleLabel(everyone) });
    }
    return t("grants.remove.loses", { name, container: t("grants.container.board") });
  }

  function everyoneRole(value: string) {
    if (busy()) return;
    if (value === "none") {
      setRevokeArmed("everyone");
      return;
    }
    if (archived()) return;
    if (value === "read" || value === "post") {
      setRevokeArmed(null);
      grant({ kind: "everyone" }, value);
    }
  }

  // A Bot added on the Share tab joins with Post and claims ready Tasks by
  // default, the same as one chosen in the Board form. Keep the sheet busy
  // through the whole write-and-read sequence: a concurrent add or save that
  // wrote from a stale claimant list could overwrite this claim.
  async function addBotMember(id: string): Promise<void> {
    setBusy(true);
    setError(null);
    const board = props.board().board;
    try {
      try {
        await props.commands.command("board_grant_set", {
          board,
          principal: { kind: "bot", id },
          role: "post",
        });
      } catch (reason) {
        setError(boardCommandError(reason));
        return;
      }
      // The Grant landed, so the Bot is on the Board; stop previewing it as
      // waiting to join even if claiming cannot be turned on next.
      if (addBot() === id) setAddBot("");
      // Read the record directly rather than through the Board view: an event
      // read can supersede the view's own refresh and leave its props stale,
      // and writing claimants from stale props would overwrite claims
      // accepted since the sheet opened.
      let fresh: BoardView | null = null;
      try {
        fresh = await props.commands.command("board_show", { board });
      } catch {
        fresh = null;
      }
      if (
        fresh === null ||
        !fresh.members.some((member) => member.member.kind === "bot" && member.member.id === id)
      ) {
        setError(t("boards.grants.addBotClaimFailed", { name: botName(id) }));
        await refreshQuietly();
        return;
      }
      const held = fresh.claimants;
      const claimants = held.includes(id) ? [...held] : [...held, id];
      try {
        await props.commands.command("board_update", { board, claimants });
      } catch {
        // The Bot stays on the Board. Re-read so its row shows, and point the
        // reader at the one place that can still turn claiming on.
        setError(t("boards.grants.addBotClaimFailed", { name: botName(id) }));
        await refreshQuietly();
        return;
      }
      // The claim is saved: fold it into the local draft before the final read
      // so a later Settings save cannot overwrite it with the old list.
      setClaimants((known) => (known.includes(id) ? known : [...known, id]));
      // A partial Grant for this Bot is now fully saved; retire its warning
      // and the disabled switch and close confirmation that came with it.
      setPartialGrants((known) => known.filter((candidate) => candidate !== id));
      setPartialArmed(false);
      // Best effort for the Board view; the claim is already accepted, so a
      // superseded or failed read must not turn it into a failure.
      await refreshQuietly();
    } finally {
      setBusy(false);
    }
  }

  function addMember(kind: "user" | "bot") {
    if (busy() || archived() || !manage()) return;
    const id = kind === "user" ? addUser() : addBot();
    if (id === "") return;
    if (kind === "bot") {
      void addBotMember(id);
      return;
    }
    const board = props.board().board;
    void apply(() =>
      props.commands.command("board_grant_set", {
        board,
        principal: { kind, id },
        role: "post",
      }),
    ).then((saved) => {
      if (!saved) return;
      // A late answer clears only the target it was actually for.
      if (addUser() === id) setAddUser("");
    });
  }

  function summarySection() {
    return (
      <div class="board-settings__grant board-settings__grant--owner board-settings__summary">
        <span class="board-settings__mark" aria-hidden="true">
          <Icon name="kanban" size="sm" />
        </span>
        <span class="board-settings__person board-settings__summary-text">
          <strong class="board-settings__container">{props.board().name}</strong>
          <span class="board-settings__source">
            {userName(owner())} · {t("boards.grants.owner")}
          </span>
        </span>
      </div>
    );
  }

  function everyoneRow() {
    const name = t("boards.grants.everyone");
    const role = () => props.board().everyone;
    return (
      <div class="board-settings__grant board-settings__grant--everyone" data-grant-row="everyone">
        <span class="board-settings__everyone-mark" aria-hidden="true">
          <Icon name="globe" size="sm" />
        </span>
        <span class="board-settings__who">{name}</span>
        <Show
          when={manage()}
          fallback={<Badge>{role() ? roleLabel(role()) : t("boards.grants.noneRole")}</Badge>}
        >
          <Show
            when={!archived()}
            fallback={<Badge>{role() ? roleLabel(role()) : t("boards.grants.noneRole")}</Badge>}
          >
            <Select
              class="board-settings__role"
              ariaLabel={t("boards.grants.roleFor", { name })}
              value={role() ?? "none"}
              disabled={busy()}
              onChange={(event) => {
                const select = event.currentTarget;
                everyoneRole(select.value);
                // Keep the held role visible until a removal is confirmed.
                select.value = role() ?? "none";
              }}
            >
              <option value="none">{t("boards.grants.noneRole")}</option>
              <option value="read">{t("group.role.read")}</option>
              <option value="post">{t("group.role.post")}</option>
            </Select>
          </Show>
          <Show when={!archived()}>
            <InlineConfirm
              armed={revokeArmed() === "everyone"}
              label={t("boards.grants.removeShort")}
              ariaLabel={t("boards.grants.removeEveryone")}
              confirmLabel={t("boards.grants.removeEveryone")}
              hint={t("grants.removeEveryone.hint", { container: t("grants.container.board") })}
              hiddenTrigger
              disabled={busy()}
              working={busy()}
              fallback={() => focusAfterRevoke("everyone")}
              onArm={() => setRevokeArmed("everyone")}
              onCancel={() =>
                setRevokeArmed((current) => (current === "everyone" ? null : current))
              }
              onConfirm={() => revoke({ kind: "everyone" })}
            />
          </Show>
          <Show when={archived() && role()}>
            <InlineConfirm
              armed={revokeArmed() === "everyone"}
              label={t("boards.grants.removeShort")}
              ariaLabel={t("boards.grants.removeEveryone")}
              confirmLabel={t("boards.grants.removeEveryone")}
              hint={t("grants.removeEveryone.hint", { container: t("grants.container.board") })}
              disabled={busy()}
              working={busy()}
              actionClass="board-settings__remove"
              fallback={() => focusAfterRevoke("everyone")}
              onArm={() => setRevokeArmed("everyone")}
              onCancel={() =>
                setRevokeArmed((current) => (current === "everyone" ? null : current))
              }
              onConfirm={() => revoke({ kind: "everyone" })}
            />
          </Show>
        </Show>
      </div>
    );
  }

  function userRow(member: BoardView["members"][number]) {
    const id = () => member.member.id;
    const key = () => `user:${id()}`;
    const personal = () => member.role ?? null;
    const effective = () => effectiveRole(personal(), props.board().everyone);
    return (
      <div class="board-settings__grant" data-grant-row={key()}>
        <Avatar name={userName(id())} small />
        <span class="board-settings__person">
          <span class="board-settings__who">{userName(id())}</span>
          <Show when={followsEveryone(personal(), props.board().everyone)}>
            <span class="board-settings__source">
              {t("grants.source.everyone", {
                personal: roleLabel(personal()),
                everyone: roleLabel(props.board().everyone),
              })}
            </span>
          </Show>
        </span>
        <Show when={manage()} fallback={<Badge>{roleLabel(effective())}</Badge>}>
          <BoardRoleMenu
            name={userName(id())}
            container={props.board().name}
            personal={personal()}
            effective={effective()}
            everyone={props.board().everyone}
            busy={busy()}
            archived={archived()}
            canRemove={id() !== owner()}
            onPick={(role) => grant({ kind: "user", id: id() }, role)}
            onRemove={() => setRevokeArmed(key())}
          />
          <InlineConfirm
            armed={revokeArmed() === key()}
            label={t("grants.roleMenu.remove")}
            ariaLabel={t("boards.grants.remove", { name: userName(id()) })}
            confirmLabel={t("grants.roleMenu.remove")}
            hint={removalHint(userName(id()), props.board().everyone)}
            hiddenTrigger
            disabled={busy()}
            working={busy()}
            fallback={() => focusAfterRevoke(key())}
            onArm={() => setRevokeArmed(key())}
            onCancel={() => setRevokeArmed((current) => (current === key() ? null : current))}
            onConfirm={() => revoke({ kind: "user", id: id() })}
          />
        </Show>
      </div>
    );
  }

  function botRow(member: BoardView["members"][number]) {
    const id = () => member.member.id;
    const key = () => `bot:${id()}`;
    const known = () => props.bots.find((bot) => bot.id === id());
    return (
      <div class="board-settings__grant" data-grant-row={key()}>
        <Show
          when={known()}
          fallback={
            <span class="board-settings__mark" aria-hidden="true">
              <Icon name="sparkles" size="sm" />
            </span>
          }
        >
          {(bot) => <BotAvatar name={bot().name} picture={bot().picture} size="sm" />}
        </Show>
        <span class="board-settings__person">
          <span class="board-settings__who">{botName(id())}</span>
        </span>
        <Show when={!props.soloLocal}>
          <Badge>{t("group.role.post")}</Badge>
        </Show>
        <Show when={manage()}>
          <InlineConfirm
            armed={revokeArmed() === key()}
            label={t("boards.grants.removeShort")}
            ariaLabel={t("boards.grants.remove", { name: botName(id()) })}
            confirmLabel={t("boards.grants.removeShort")}
            hint={removalHint(botName(id()), undefined)}
            disabled={busy()}
            working={busy()}
            actionClass="board-settings__remove"
            fallback={() => focusAfterRevoke(key())}
            onArm={() => setRevokeArmed(key())}
            onCancel={() => setRevokeArmed((current) => (current === key() ? null : current))}
            onConfirm={() => revoke({ kind: "bot", id: id() })}
          />
        </Show>
      </div>
    );
  }

  function grantsSection() {
    return (
      <section
        class="board-settings__grants"
        aria-label={props.soloLocal ? t("group.members.bots") : t("boards.grants")}
      >
        <Show when={!props.soloLocal}>
          {summarySection()}
          {everyoneRow()}
          <h3 class="board-settings__title">{t("boards.grants.individual")}</h3>
          <For each={userMembers()}>{(member) => userRow(member)}</For>
          <Show when={userMembers().length === 0}>
            <p class="field__hint">{t("boards.grants.none")}</p>
          </Show>
          <Show when={manage() && !archived() && grantableUsers().length > 0}>
            <div class="board-settings__add">
              <Field
                class="board-settings__pick"
                label={t("boards.grants.addUser")}
                forId="board-add-user"
              >
                <Select
                  id="board-add-user"
                  value={addUser()}
                  disabled={busy()}
                  onChange={(event) => {
                    setError(null);
                    setAddUser(event.currentTarget.value);
                  }}
                >
                  <option value="">{t("boards.grants.chooseUser")}</option>
                  <For each={grantableUsers()}>
                    {(user) => <option value={user.id}>{user.display_name}</option>}
                  </For>
                </Select>
              </Field>
              <Button
                variant="quiet"
                ariaLabel={t("boards.grants.addUser")}
                disabled={busy() || addUser() === ""}
                onClick={() => addMember("user")}
              >
                {t("boards.grants.add")}
              </Button>
              <Show when={addUser() !== ""}>
                <p class="board-settings__preview field__hint" role="status">
                  {t("grants.add.userPreview", {
                    name: userName(addUser()),
                    container: t("grants.container.board"),
                  })}
                </p>
              </Show>
            </div>
          </Show>
        </Show>

        <h3 class="board-settings__title">{t("boards.settings.bots")}</h3>
        <For each={botMembers()}>{(member) => botRow(member)}</For>
        <Show when={manage() && !archived() && grantableBots().length > 0}>
          <div class="board-settings__add">
            <Field
              class="board-settings__pick"
              label={t("boards.grants.addBot")}
              forId="board-add-bot"
            >
              <Select
                id="board-add-bot"
                value={addBot()}
                disabled={busy()}
                onChange={(event) => {
                  setError(null);
                  setAddBot(event.currentTarget.value);
                }}
              >
                <option value="">{t("boards.grants.chooseBot")}</option>
                <For each={grantableBots()}>
                  {(bot) => <option value={bot.id}>{botLabel(bot)}</option>}
                </For>
              </Select>
            </Field>
            <Button
              variant="quiet"
              ariaLabel={t("boards.grants.addBot")}
              disabled={busy() || addBot() === ""}
              onClick={() => addMember("bot")}
            >
              {t("boards.grants.add")}
            </Button>
            <Show when={addBot() !== ""}>
              <p class="board-settings__preview field__hint" role="status">
                {t("boards.grants.addBotPreview", { name: botName(addBot()) })}
              </p>
            </Show>
          </div>
        </Show>
        <Show when={!props.soloLocal && !manage()}>
          <p class="field__hint">{t("boards.grants.readOnly")}</p>
        </Show>
      </section>
    );
  }

  return (
    <DialogShell
      title={
        tab() === "share" && !props.soloLocal ? t("boards.share.title") : t("boards.settings.title")
      }
      closeLabel={t("common.close")}
      size="md"
      class="board-settings"
      busy={busy()}
      panelRef={(element) => {
        sheetRoot = element;
      }}
      onClose={requestClose}
      onEscape={() => {
        if (closeArmed()) {
          setCloseArmed(false);
          return false;
        }
        if (partialArmed()) {
          setPartialArmed(false);
          return false;
        }
        if (dirty() || partialGrants().length > 0) {
          setCloseArmed(true);
          return false;
        }
        return true;
      }}
      footer={{
        cancel: { label: t("common.close"), onClick: requestClose, disabled: busy() },
      }}
    >
      <Show when={archived()}>
        <Banner tone="info" class="board-settings__note">
          {t("boards.archivedManage")}
        </Banner>
      </Show>

      <Show when={closeArmed()}>
        <Banner
          tone="warning"
          class="board-settings__leave"
          action={
            <div class="board-settings__leave-actions">
              <Button
                ref={(element) => {
                  closeCancelButton = element;
                }}
                variant="quiet"
                size="sm"
                onClick={() => setCloseArmed(false)}
              >
                {t("boards.settings.keepEditing")}
              </Button>
              <Button variant="danger" size="sm" onClick={props.onClose}>
                {t("boards.settings.discard")}
              </Button>
            </div>
          }
        >
          <strong>{t("boards.settings.closeDirtyTitle")}</strong>
          <small class="field__hint">
            {partialGrants().length > 0
              ? t("boards.settings.closePartialHint")
              : t("boards.settings.closeDirtyHint")}
          </small>
        </Banner>
      </Show>

      <Show when={!props.soloLocal}>
        <TabBar class="board-settings__tabs" label={t("boards.settings.title")}>
          <Tab
            selected={tab() === "settings"}
            onClick={() => {
              setTab("settings");
              setCloseArmed(false);
            }}
          >
            {t("boards.settings.tabSettings")}
          </Tab>
          <Tab
            selected={tab() === "share"}
            onClick={() => {
              setTab("share");
              setCloseArmed(false);
            }}
          >
            {t("boards.settings.tabShare")}
          </Tab>
        </TabBar>
      </Show>

      <Show when={tab() === "settings"}>
        <form class="board-settings__form" onSubmit={(event) => void save(event)}>
          <p class="field__hint board-settings__meta">
            <Show when={!props.soloLocal}>
              {t("boards.owner")}: {userName(owner())} ·{" "}
            </Show>
            {t("boards.created", { when: dateTimeLabel(props.board().created) })}
          </p>
          <Field label={t("boards.name")}>
            <Input
              name="settings_name"
              value={name()}
              disabled={busy() || archived()}
              onInput={(event) => setName(event.currentTarget.value)}
            />
          </Field>
          <Field label={t("boards.description")}>
            <Input
              name="settings_description"
              maxlength={280}
              value={description()}
              disabled={busy() || archived()}
              placeholder={t("boards.descriptionPlaceholder")}
              onInput={(event) => setDescription(event.currentTarget.value)}
            />
          </Field>
          {/* A Bot on the Board claims ready Tasks unless its switch is turned
              off here; the Board form's single Bot list always starts with
              claiming on. */}
          <Show when={boardBots().length > 0}>
            <Disclosure class="board-settings__advanced" title={t("boards.advanced.title")}>
              <span class="field__hint">{t("boards.advanced.claimantsHint")}</span>
              <fieldset class="board-settings__choices">
                <legend class="field__label">{t("boards.advanced.claimants")}</legend>
                <For each={boardBots()}>
                  {(bot) => {
                    const pending = () => partialGrants().includes(bot.id);
                    return (
                      <div class="board-settings__choice">
                        <span class="board-settings__who">{botLabel(bot)}</span>
                        <Checkbox
                          class="board-settings__claim-switch"
                          checked={claimants().includes(bot.id) || pending()}
                          disabled={busy() || archived() || pending()}
                          ariaLabel={t("boards.advanced.claimFor", { name: botLabel(bot) })}
                          onChange={(on) => setClaiming(bot.id, on)}
                        >
                          {t("boards.advanced.claim")}
                        </Checkbox>
                      </div>
                    );
                  }}
                </For>
                <Show when={archived()}>
                  <span class="field__hint">{t("boards.archivedManage")}</span>
                </Show>
              </fieldset>
            </Disclosure>
          </Show>
          <Field label={t("boards.tags")}>
            <Input
              name="settings_tags"
              value={tags()}
              disabled={busy() || archived()}
              placeholder={t("boards.tagsPlaceholder")}
              onInput={(event) => setTags(event.currentTarget.value)}
            />
          </Field>

          <Show
            when={partialGrants().length > 0}
            fallback={
              <Show
                when={changedPermissions().length > 0}
                fallback={
                  <div class="board-settings__actions">
                    <span class="field__hint">
                      {dirty() ? t("boards.settings.unsaved") : t("boards.settings.saved")}
                    </span>
                    <Button
                      variant="primary"
                      type="submit"
                      disabled={busy() || archived() || !dirty() || name().trim() === ""}
                    >
                      {busy() ? t("boards.saving") : t("boards.save")}
                    </Button>
                  </div>
                }
              >
                <div class="board-settings__grant-warning" role="note">
                  <strong>
                    {t("boards.claimantsGrantHint", {
                      name: changedPermissions().map(botName).join("、"),
                    })}
                  </strong>
                </div>
                <div class="board-settings__actions">
                  <span class="field__hint">
                    {dirty() ? t("boards.settings.unsaved") : t("boards.settings.saved")}
                  </span>
                  <Button
                    variant="primary"
                    type="submit"
                    disabled={busy() || archived() || !dirty() || name().trim() === ""}
                  >
                    {busy() ? t("boards.saving") : t("boards.settings.saveGrant")}
                  </Button>
                </div>
              </Show>
            }
          >
            <Banner tone="warning" class="board-settings__partial">
              <strong>{t("boards.settings.partialTitle")}</strong>
              <small class="field__hint">{t("boards.settings.partialHint")}</small>
            </Banner>
            <Show when={changedPermissions().length > 0}>
              <div class="board-settings__grant-warning" role="note">
                <strong>
                  {t("boards.claimantsGrantHint", {
                    name: changedPermissions().map(botName).join("、"),
                  })}
                </strong>
              </div>
            </Show>
            <div class="board-settings__actions">
              <span class="field__hint">{t("boards.settings.partialHint")}</span>
              <Button
                variant={changedPermissions().length > 0 ? "primary" : "quiet"}
                type="button"
                disabled={busy() || archived() || name().trim() === ""}
                onClick={() => {
                  const form = document.querySelector<HTMLFormElement>(".board-settings__form");
                  form?.requestSubmit();
                }}
              >
                {busy()
                  ? t("boards.saving")
                  : changedPermissions().length > 0
                    ? t("boards.settings.saveGrant")
                    : t("boards.settings.retrySave")}
              </Button>
            </div>
            <Show
              when={partialArmed()}
              fallback={
                <Button
                  ref={(element) => {
                    partialTriggerButton = element;
                  }}
                  variant="quiet"
                  type="button"
                  disabled={busy()}
                  onClick={() => setPartialArmed(true)}
                >
                  {t("boards.settings.revokeGranted")}
                </Button>
              }
            >
              <fieldset class="confirm board-settings__partial-confirm">
                <legend class="sr-only">{t("boards.settings.revokeGrantedConfirm")}</legend>
                <strong aria-hidden="true">{t("boards.settings.revokeGrantedConfirm")}</strong>
                <small class="field__hint">{t("boards.settings.revokeGrantedHint")}</small>
                <div class="actions">
                  <Button
                    ref={(element) => {
                      partialCancelButton = element;
                    }}
                    variant="quiet"
                    size="sm"
                    onClick={() => setPartialArmed(false)}
                  >
                    {t("common.cancel")}
                  </Button>
                  <Button variant="danger" size="sm" onClick={() => void revokeNewGrants()}>
                    {t("boards.settings.revokeGranted")}
                  </Button>
                </div>
              </fieldset>
            </Show>
          </Show>

          <Show when={props.soloLocal}>{grantsSection()}</Show>
        </form>
        <Show when={props.onOpenAutomations}>
          {(openAutomations) => (
            <ContainerAutomations
              containerId={props.board().board}
              commands={props.commands}
              onManage={openAutomations()}
            />
          )}
        </Show>
      </Show>

      <Show when={tab() === "share" && !props.soloLocal}>
        {grantsSection()}
        <Show when={localBotInvolved() && boardShared()}>
          <p class="field__hint" data-local-bot-note>
            {t("collaboration.localBotNote")}
          </p>
        </Show>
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
        <Show when={canShareOutside()}>
          <div class="board-settings__invite">
            <p class="field__hint board-settings__invite-note">{t("settings.invite.boardNote")}</p>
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
                <p class="board-settings__invite-note" role="status">
                  {message()}
                </p>
              )}
            </Show>
            <span class="sr-only" role="status" aria-live="polite">
              {inviteCopy.state() === "copied" ? t("settings.people.copied") : ""}
            </span>
          </div>
        </Show>
      </Show>

      <Show when={error()}>
        {(said) => (
          <Banner tone="error" class="board-settings__error">
            {said()}
          </Banner>
        )}
      </Show>
    </DialogShell>
  );
}

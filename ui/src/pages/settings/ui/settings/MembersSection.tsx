import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import { roleLabel } from "@/shared/account";
import type {
  Account,
  CreatedSpaceInvitation,
  DepartureImpact,
  DeploymentConfig,
  SpaceInvitation,
  SpaceMember,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { openShortcutLayer } from "@/shared/lib/interaction";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import Avatar from "@/shared/ui/Avatar";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Disclosure from "@/shared/ui/Disclosure";
import { Input, Select } from "@/shared/ui/Field";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import type { SettingsReadStatus } from "../../model/store";
import type { SettingsSectionHead } from "../SettingsDialog";
import InvitationsSection from "./InvitationsSection";
import type { SectionProps } from "./SectionProps";
import type { createInvitationsSectionState, createMembersSectionState } from "./sectionState";
import "./SettingsGroup.css";
import "./MembersSection.css";

// The Space's name enters the departure confirmation, so the reader sees that
// losing access to this Space leaves their Account and other Spaces alone.
function ownedBotsLabel(impact: DepartureImpact): string {
  if (impact.owned_bots === 1) {
    return impact.shared_bots > 0
      ? t("settings.members.impact.ownedBots.sharedOne")
      : t("settings.members.impact.ownedBots.one");
  }
  return impact.shared_bots > 0
    ? t("settings.members.impact.ownedBots.shared", {
        count: impact.owned_bots,
        shared: impact.shared_bots,
      })
    : t("settings.members.impact.ownedBots.many", { count: impact.owned_bots });
}

// One line per returned count: the confirmation never estimates from the
// roster, and every affected resource has its own labelled row.
function impactRows(impact: DepartureImpact): string {
  return [
    `${t("settings.members.impact.ownedBots")}: ${ownedBotsLabel(impact)}`,
    `${t("settings.members.impact.otherWork")}: ${t("settings.members.impact.otherWork.count", {
      count: impact.affected_other_standing_work,
    })}`,
    `${t("settings.members.impact.sharedPages")}: ${t("settings.members.impact.sharedPages.count", {
      count: impact.shared_pages_to_archive,
    })}`,
    `${t("settings.members.impact.privatePages")}: ${t(
      "settings.members.impact.privatePages.count",
      { count: impact.private_pages_deleted },
    )}`,
    `${t("settings.members.impact.groups")}: ${
      impact.groups_needing_successor === 1
        ? t("settings.members.impact.groups.one")
        : t("settings.members.impact.groups.many", { count: impact.groups_needing_successor })
    }`,
    `${t("settings.members.impact.tasks")}: ${t("settings.members.impact.tasks.count", {
      count: impact.open_tasks_to_cancel ?? 0,
    })}`,
  ].join("\n");
}

function impactDetail(impact: DepartureImpact, footnote: string): string {
  return `${impactRows(impact)}\n\n${footnote}`;
}

function countLabel(count: number): string {
  return count === 1
    ? t("settings.members.count.one", { count })
    : t("settings.members.count", { count });
}

export default function MembersSection(
  props: SectionProps & {
    state: ReturnType<typeof createMembersSectionState>;
    account: Account;
    members: SpaceMember[];
    status: SettingsReadStatus;
    canManage: boolean;
    busy: boolean;
    onRefresh: () => Promise<void>;
    onSetRole: (user: string, role: "admin" | "member") => Promise<boolean>;
    onTransfer: (user: string) => Promise<boolean>;
    onRemoveImpact: (user: string) => Promise<DepartureImpact | null>;
    onRemove: (user: string) => Promise<"removed" | "cleanup_pending" | false>;
    onLeaveImpact: () => Promise<DepartureImpact | null>;
    onLeave: () => Promise<"left" | "cleanup_pending" | false>;
    onLeaveSpace: (outcome: "left" | "cleanup_pending") => void;
    deployment?: DeploymentConfig | null;
    // The Space identity card at the top: its name, which the Owner may
    // rename inline, beside the member count and the reader's role.
    spaceName?: string | null;
    onRenameSpace?: (name: string) => Promise<boolean>;
    // The shell's Member count, known before the roster read lands.
    memberCount?: number;
    invitationsState?: ReturnType<typeof createInvitationsSectionState>;
    onInvitationHead?: (head: SettingsSectionHead | null) => void;
    canManageInvitations?: boolean;
    invitations?: SpaceInvitation[];
    invitationsStatus?: SettingsReadStatus;
    onRefreshInvitations?: () => Promise<void>;
    onInvite?: (
      label: string,
      maxUses?: number,
      recipient?: string,
    ) => Promise<CreatedSpaceInvitation | null>;
    onRevokeInvitation?: (invitation: string) => Promise<boolean>;
  },
) {
  const owns = () => props.canManage && props.account.role === "owner";
  const ownerViewer = () => props.account.role === "owner";
  // The Space's identity: the name the deployment answers, the people in it,
  // and what the reader is called here. Only the Owner renames the Space.
  const spaceName = () => props.spaceName ?? props.deployment?.space_name ?? null;
  const canRenameSpace = () => ownerViewer() && props.onRenameSpace !== undefined;
  const spaceNameChanged = () => {
    const trimmed = props.state.spaceNameDraft()?.trim() ?? "";
    return trimmed !== "" && trimmed !== (spaceName() ?? "").trim();
  };
  const identityLine = () => {
    const count = props.memberCount ?? props.members.length;
    const self = props.members.some((entry) => entry.local_user_id === props.account.id);
    return `${countLabel(count)} · ${roleLabel(props.account.role)}${
      self ? ` ${t("settings.people.you")}` : ""
    }`;
  };
  let nameEdit: HTMLButtonElement | undefined;
  let nameInput: HTMLInputElement | undefined;
  const finishRename = () => {
    props.state.setSpaceNameDraft(null);
    queueMicrotask(() => nameEdit?.focus());
  };
  async function saveSpaceName(event: SubmitEvent) {
    event.preventDefault();
    const name = props.state.spaceNameDraft()?.trim();
    if (!name || props.busy || !canRenameSpace() || !spaceNameChanged()) return;
    props.onNote(null);
    if (await props.onRenameSpace?.(name)) {
      finishRename();
      props.onNote("settings.general.spaceName.saved");
    }
  }
  // The new Owner the ownership disclosure chooses. No choice yet means the
  // first eligible Member, so the control always names someone.
  const [transferChoice, setTransferChoice] = createSignal<string | null>(null);
  const transferable = () =>
    props.members.filter(
      (member) => member.role !== "owner" && member.local_user_id !== props.account.id,
    );
  const transferTo = () => {
    const eligible = transferable();
    return (
      eligible.find((member) => member.local_user_id === transferChoice()) ?? eligible[0] ?? null
    );
  };
  const member = (userId: string) =>
    props.members.find((entry) => entry.local_user_id === userId) ?? null;
  const roleTarget = () => member(props.state.armedPromote() ?? props.state.armedDemote() ?? "");
  const removeTarget = () => member(props.state.armedRemove() ?? "");
  const nextRole = () => (props.state.armedPromote() !== null ? "admin" : "member");
  const canChangeRole = (entry: SpaceMember) =>
    owns() && entry.role !== "owner" && entry.local_user_id !== props.account.id;
  // The Owner or Admin who removes, leaves, or transfers acts on the Space as
  // it was when they asked. A role, permission, or target change in the
  // meantime voids the pending confirmation instead of letting it write
  // against a different roster.
  interface RemovalGuard {
    userId: string;
    role: string;
    viewerRole: string;
    canManage: boolean;
  }
  interface LeaveGuard {
    viewerRole: string;
  }
  interface TransferGuard {
    userId: string;
    role: string;
    viewerRole: string;
  }
  const [removePreviewFailure, setRemovePreviewFailure] = createSignal<string | null>(null);
  const [leavePreviewFailure, setLeavePreviewFailure] = createSignal(false);
  const [removePreviewing, setRemovePreviewing] = createSignal(false);
  const [leavePreviewing, setLeavePreviewing] = createSignal(false);
  const [removeGuard, setRemoveGuard] = createSignal<RemovalGuard | null>(null);
  const [leaveGuard, setLeaveGuard] = createSignal<LeaveGuard | null>(null);
  const [transferGuard, setTransferGuard] = createSignal<TransferGuard | null>(null);
  // A Member whose cleanup is still finishing has already left; the roster
  // read can lag behind, so the row must not offer removal again.
  const [pendingCleanup, setPendingCleanup] = createSignal<Record<string, true>>({});
  const removeFailureTarget = () => {
    const target = removePreviewFailure();
    return target === null ? null : member(target);
  };
  const canRemove = (entry: SpaceMember) =>
    props.canManage &&
    pendingCleanup()[entry.local_user_id] !== true &&
    entry.role !== "owner" &&
    entry.local_user_id !== props.account.id &&
    (props.account.role === "owner" || entry.role === "member");
  const removalStillValid = (entry: SpaceMember, guard: RemovalGuard) =>
    canRemove(entry) &&
    entry.role === guard.role &&
    props.account.role === guard.viewerRole &&
    props.canManage === guard.canManage;
  const leaveStillValid = (guard: LeaveGuard) =>
    !ownerViewer() && props.account.role === guard.viewerRole;
  const transferStillValid = (entry: SpaceMember, guard: TransferGuard) =>
    owns() &&
    guard.userId === entry.local_user_id &&
    guard.role === entry.role &&
    guard.viewerRole === props.account.role;
  const canInvite = () => props.canManageInvitations === true && props.deployment != null;
  const invitationPage = () => {
    const state = props.invitationsState;
    return state !== undefined && (state.composing() || state.created() !== null);
  };

  // The menu closes before its choice opens a confirmation. Remembering each
  // Member's own trigger lets Cancel put the keyboard back on that row, even
  // when another row's menu was the last one mounted.
  const manageTriggers = new Map<string, HTMLButtonElement>();
  let focusBackTo: string | null = null;
  let roleConfirm: HTMLElement | undefined;
  let removeConfirm: HTMLElement | undefined;
  let removeFailureCancel: HTMLButtonElement | undefined;
  let leaveFailureCancel: HTMLButtonElement | undefined;
  let sectionRoot: HTMLElement | undefined;
  // One token orders the asynchronous impact previews: a preview that settles
  // after the User moved on, or after the member stopped being removable, must
  // not arm a confirmation over the new state.
  let intent = 0;

  // Leaving the section cancels any impact preview still in flight: its answer
  // belongs to a roster the User is no longer looking at.
  onCleanup(() => {
    intent += 1;
  });

  function dialogClose(): HTMLElement | null {
    return (
      sectionRoot?.closest<HTMLElement>(".dialog")?.querySelector<HTMLElement>(".dialog__close") ??
      null
    );
  }

  function leaveTrigger(): HTMLElement | null {
    return sectionRoot?.querySelector<HTMLElement>(".settings-members__leave .btn") ?? null;
  }

  function transferTrigger(): HTMLElement | null {
    return sectionRoot?.querySelector<HTMLElement>(".settings-members__transfer summary") ?? null;
  }

  // When the item holding focus disappears (its target left the roster or the
  // reader lost the ability to act), put the keyboard on a control that still
  // exists instead of letting it fall to the page body.
  function restoreFocusIfLost(preferred: () => HTMLElement | null | undefined) {
    // Wait for the render that removes the focused confirmation before moving
    // the keyboard; the active element only falls to <body> after that commit.
    setTimeout(() => {
      const active = document.activeElement;
      if (active !== null && active !== document.body && active.isConnected) return;
      const candidates = [preferred(), dialogClose()];
      for (const target of candidates) {
        if (!target?.isConnected) continue;
        if (target instanceof HTMLButtonElement && target.disabled) continue;
        target.focus();
        return;
      }
    }, 0);
  }

  function focusConfirmation(box: HTMLElement | undefined) {
    queueMicrotask(() => {
      box?.querySelector<HTMLButtonElement>(".inline-confirm__actions .btn")?.focus();
    });
  }

  function focusFailureCancel(button: HTMLButtonElement | undefined) {
    queueMicrotask(() => {
      if (button?.isConnected && !button.disabled) button.focus();
    });
  }

  createEffect(
    () => roleTarget()?.local_user_id ?? null,
    (target) => {
      if (target !== null) focusConfirmation(roleConfirm);
    },
  );
  createEffect(
    () => removeTarget()?.local_user_id ?? null,
    (target) => {
      if (target !== null) focusConfirmation(removeConfirm);
    },
  );
  createEffect(
    () => ({ failed: removePreviewFailure(), pending: removePreviewing() }),
    (current) => {
      if (current.failed !== null && !current.pending) focusFailureCancel(removeFailureCancel);
    },
  );
  createEffect(
    () => ({ failed: leavePreviewFailure(), pending: leavePreviewing() }),
    (current) => {
      if (current.failed && !current.pending) focusFailureCancel(leaveFailureCancel);
    },
  );

  function disarmOthers(state: ReturnType<typeof createMembersSectionState> = props.state) {
    intent += 1;
    state.setArmedPromote(null);
    state.setArmedDemote(null);
    state.setArmedRemove(null);
    state.setRemoveImpact(null);
    state.setArmedTransfer(null);
    state.setArmedLeave(false);
    state.setLeaveImpact(null);
    setRemovePreviewFailure(null);
    setLeavePreviewFailure(false);
    setRemovePreviewing(false);
    setLeavePreviewing(false);
    setRemoveGuard(null);
    setLeaveGuard(null);
    setTransferGuard(null);
  }

  // Leaving the section or opening the invitation page abandons any member
  // confirmation or failed preview: returning later must not inherit an armed
  // action aimed at a roster the reader already left.
  createEffect(
    () => ({ shown: props.shown, state: props.state }),
    (current) => {
      if (!current.shown) disarmOthers(current.state);
    },
  );
  createEffect(
    () => ({ open: invitationPage(), state: props.state }),
    (current) => {
      if (current.open) disarmOthers(current.state);
    },
  );
  // The one-time invitation answer belongs to the open Members section. Once
  // the reader switches away or loses the invitation entry, only the pending
  // list may remain when they return.
  createEffect(
    () => ({
      shown: props.shown,
      access: canInvite(),
      invitations: props.invitationsState,
    }),
    (current) => {
      if (current.shown && current.access) return;
      const invitations = current.invitations;
      if (!invitations) return;
      invitations.setCreated(null);
      invitations.setArmedRevoke(null);
    },
  );

  // Escape cancels a failed preview before it can close the whole dialog.
  createEffect(
    () => removePreviewFailure() !== null || leavePreviewFailure(),
    (failed) => {
      if (!failed) return;
      let release = () => {};
      const layer = {
        id: "member-preview-failure",
        close: () => {
          if (props.busy || removePreviewing() || leavePreviewing()) {
            release = openShortcutLayer(layer);
            return;
          }
          if (removePreviewFailure() !== null) cancelRemoveFailure();
          else if (leavePreviewFailure()) cancelLeaveFailure();
        },
      };
      release = openShortcutLayer(layer);
      return () => release();
    },
  );

  function armRole(entry: SpaceMember, role: "admin" | "member") {
    if (props.busy) return;
    props.onNote(null);
    disarmOthers();
    focusBackTo = entry.local_user_id;
    if (role === "admin") props.state.setArmedPromote(entry.local_user_id);
    else props.state.setArmedDemote(entry.local_user_id);
  }

  async function changeRole() {
    const entry = roleTarget();
    if (entry === null || props.busy) return;
    const role = nextRole();
    // Another admin may have changed this member while the confirmation was
    // open. The write must match what the confirmation described, so a stale
    // target (already at that role, promoted away from the Owner's control, or
    // seen by an account that lost its own role) only disarms.
    if (!canChangeRole(entry) || entry.role === role) {
      props.state.setArmedPromote(null);
      props.state.setArmedDemote(null);
      return;
    }
    props.onNote(null);
    if (await props.onSetRole(entry.local_user_id, role)) {
      props.state.setArmedPromote(null);
      props.state.setArmedDemote(null);
      props.onNote("settings.people.role.done");
    }
  }

  async function transfer() {
    const entry = transferTo();
    if (entry === null || props.busy) return;
    const guard = transferGuard();
    if (
      !owns() ||
      props.state.armedTransfer() !== entry.local_user_id ||
      guard === null ||
      !transferStillValid(entry, guard)
    ) {
      props.state.setArmedTransfer(null);
      setTransferGuard(null);
      return;
    }
    props.onNote(null);
    if (await props.onTransfer(entry.local_user_id)) {
      props.state.setArmedTransfer(null);
      setTransferGuard(null);
      props.onNote("settings.people.transfer.done");
    }
  }

  async function loadRemoveImpact(
    entry: SpaceMember,
    guard: RemovalGuard,
    ticket: number,
  ): Promise<void> {
    setRemovePreviewing(true);
    let impact: DepartureImpact | null = null;
    try {
      impact = await props.onRemoveImpact(entry.local_user_id);
    } catch {
      impact = null;
    }
    const current = member(guard.userId);
    const valid =
      ticket === intent &&
      props.shown &&
      !props.busy &&
      removeGuard() === guard &&
      current !== null &&
      removalStillValid(current, guard);
    if (!valid) {
      if (ticket === intent) {
        setRemovePreviewing(false);
        if (removeGuard() === guard) setRemoveGuard(null);
      }
      return;
    }
    if (impact === null) {
      setRemovePreviewFailure(guard.userId);
      setRemovePreviewing(false);
      return;
    }
    setRemovePreviewFailure(null);
    props.state.setRemoveImpact(impact);
    props.state.setArmedRemove(guard.userId);
    setRemovePreviewing(false);
  }

  async function armRemove(entry: SpaceMember) {
    if (props.busy || !canRemove(entry)) return;
    props.onNote(null);
    disarmOthers();
    focusBackTo = entry.local_user_id;
    const guard: RemovalGuard = {
      userId: entry.local_user_id,
      role: entry.role,
      viewerRole: props.account.role,
      canManage: props.canManage,
    };
    setRemoveGuard(guard);
    await loadRemoveImpact(entry, guard, intent);
  }

  async function retryRemove() {
    if (props.busy || removePreviewing()) return;
    const failure = removePreviewFailure();
    const entry = failure === null ? null : member(failure);
    const previous = removeGuard();
    if (entry === null || previous === null || !removalStillValid(entry, previous)) {
      setRemovePreviewFailure(null);
      setRemoveGuard(null);
      return;
    }
    props.onNote(null);
    const guard: RemovalGuard = {
      userId: entry.local_user_id,
      role: entry.role,
      viewerRole: props.account.role,
      canManage: props.canManage,
    };
    setRemoveGuard(guard);
    await loadRemoveImpact(entry, guard, ++intent);
  }

  function cancelRemoveFailure() {
    setRemovePreviewFailure(null);
    setRemoveGuard(null);
    setRemovePreviewing(false);
    restoreFocusIfLost(() => triggerFor(focusBackTo));
  }

  async function remove() {
    const entry = removeTarget();
    if (entry === null || props.busy) return;
    const guard = removeGuard();
    if (!canRemove(entry) || guard === null || !removalStillValid(entry, guard)) {
      props.state.setArmedRemove(null);
      props.state.setRemoveImpact(null);
      setRemoveGuard(null);
      return;
    }
    props.onNote(null);
    const result = await props.onRemove(entry.local_user_id);
    if (result === false) return;
    if (result === "cleanup_pending") {
      setPendingCleanup((known) => ({ ...known, [entry.local_user_id]: true }));
    }
    props.state.setArmedRemove(null);
    props.state.setRemoveImpact(null);
    setRemovePreviewFailure(null);
    setRemoveGuard(null);
    setRemovePreviewing(false);
    props.onNote(
      result === "cleanup_pending"
        ? "settings.members.remove.pending"
        : "settings.members.remove.done",
    );
  }

  async function loadLeaveImpact(guard: LeaveGuard, ticket: number): Promise<void> {
    setLeavePreviewing(true);
    let impact: DepartureImpact | null = null;
    try {
      impact = await props.onLeaveImpact();
    } catch {
      impact = null;
    }
    const valid =
      ticket === intent &&
      props.shown &&
      !props.busy &&
      leaveGuard() === guard &&
      leaveStillValid(guard);
    if (!valid) {
      if (ticket === intent) {
        setLeavePreviewing(false);
        if (leaveGuard() === guard) setLeaveGuard(null);
      }
      return;
    }
    if (impact === null) {
      setLeavePreviewFailure(true);
      setLeavePreviewing(false);
      return;
    }
    setLeavePreviewFailure(false);
    props.state.setLeaveImpact(impact);
    props.state.setArmedLeave(true);
    setLeavePreviewing(false);
  }

  async function armLeave() {
    if (props.busy || ownerViewer()) return;
    props.onNote(null);
    disarmOthers();
    const guard: LeaveGuard = { viewerRole: props.account.role };
    setLeaveGuard(guard);
    await loadLeaveImpact(guard, intent);
  }

  async function retryLeave() {
    if (props.busy || leavePreviewing()) return;
    const previous = leaveGuard();
    if (previous === null || !leaveStillValid(previous)) {
      setLeavePreviewFailure(false);
      setLeaveGuard(null);
      return;
    }
    props.onNote(null);
    const guard: LeaveGuard = { viewerRole: props.account.role };
    setLeaveGuard(guard);
    await loadLeaveImpact(guard, ++intent);
  }

  function cancelLeaveFailure() {
    setLeavePreviewFailure(false);
    setLeaveGuard(null);
    setLeavePreviewing(false);
    restoreFocusIfLost(() => leaveTrigger());
  }

  async function leave() {
    if (props.busy || !props.state.armedLeave()) return;
    const guard = leaveGuard();
    if (ownerViewer() || guard === null || !leaveStillValid(guard)) {
      props.state.setArmedLeave(false);
      props.state.setLeaveImpact(null);
      setLeaveGuard(null);
      return;
    }
    props.onNote(null);
    const result = await props.onLeave();
    if (result === false) return;
    props.state.setArmedLeave(false);
    props.state.setLeaveImpact(null);
    setLeavePreviewFailure(false);
    setLeaveGuard(null);
    setLeavePreviewing(false);
    props.onNote(
      result === "cleanup_pending"
        ? "settings.members.leave.pending"
        : "settings.members.leave.done",
    );
    props.onLeaveSpace(result);
  }

  function menuItems(entry: SpaceMember): ActionMenuItem[] {
    const items: ActionMenuItem[] = [];
    if (canChangeRole(entry)) {
      const role = entry.role === "admin" ? "member" : "admin";
      items.push({
        label: t(
          role === "admin" ? "settings.people.role.makeAdmin" : "settings.people.role.makeMember",
        ),
        ariaLabel: t("settings.rowAction", {
          action: t(
            role === "admin" ? "settings.people.role.makeAdmin" : "settings.people.role.makeMember",
          ),
          name: entry.display_name,
        }),
        icon: "users",
        onSelect: () => armRole(entry, role),
      });
    }
    if (canRemove(entry)) {
      items.push({
        label: t("settings.members.remove"),
        ariaLabel: t("settings.rowAction", {
          action: t("settings.members.remove"),
          name: entry.display_name,
        }),
        icon: "trash",
        danger: true,
        onSelect: () => void armRemove(entry),
      });
    }
    return items;
  }

  // A confirmation describes the roster as it was armed. When the target's
  // role or removability changes underneath it, the description is no longer
  // true, so the confirmation closes instead of writing something else.
  createEffect(
    () => {
      const state = props.state;
      const role = roleTarget();
      const removal = removeTarget();
      const removalGuardState = removeGuard();
      const failure = removePreviewFailure();
      const failureTarget = failure === null ? null : member(failure);
      const transferId = state.armedTransfer();
      const transferMember = transferId === null ? null : member(transferId);
      const transferGuardState = transferGuard();
      const leaveGuardState = leaveGuard();
      return {
        state,
        invalidRole:
          (state.armedPromote() !== null || state.armedDemote() !== null) &&
          (!role || !canChangeRole(role) || role.role === nextRole()),
        invalidRemoval:
          state.armedRemove() !== null &&
          (removal === null ||
            removalGuardState === null ||
            !removalStillValid(removal, removalGuardState)),
        invalidRemovalFailure:
          failure !== null &&
          (failureTarget === null ||
            removalGuardState === null ||
            !removalStillValid(failureTarget, removalGuardState)),
        invalidTransfer:
          state.armedTransfer() !== null &&
          (!owns() ||
            state.armedTransfer() !== transferTo()?.local_user_id ||
            transferGuardState === null ||
            transferMember === null ||
            !transferStillValid(transferMember, transferGuardState)),
        invalidLeave:
          state.armedLeave() && (leaveGuardState === null || !leaveStillValid(leaveGuardState)),
        invalidLeaveFailure:
          leavePreviewFailure() && (leaveGuardState === null || !leaveStillValid(leaveGuardState)),
      };
    },
    (current) => {
      if (current.invalidRole) {
        current.state.setArmedPromote(null);
        current.state.setArmedDemote(null);
        restoreFocusIfLost(() => triggerFor(focusBackTo));
      }
      if (current.invalidRemoval) {
        current.state.setArmedRemove(null);
        current.state.setRemoveImpact(null);
        setRemoveGuard(null);
        setRemovePreviewing(false);
        restoreFocusIfLost(() => triggerFor(focusBackTo));
      }
      if (current.invalidRemovalFailure) {
        setRemovePreviewFailure(null);
        setRemoveGuard(null);
        setRemovePreviewing(false);
        restoreFocusIfLost(() => triggerFor(focusBackTo));
      }
      if (current.invalidTransfer) {
        current.state.setArmedTransfer(null);
        setTransferGuard(null);
        restoreFocusIfLost(() => transferTrigger());
      }
      if (current.invalidLeave) {
        current.state.setArmedLeave(false);
        current.state.setLeaveImpact(null);
        setLeaveGuard(null);
        setLeavePreviewing(false);
        restoreFocusIfLost(() => leaveTrigger());
      }
      if (current.invalidLeaveFailure) {
        setLeavePreviewFailure(false);
        setLeaveGuard(null);
        setLeavePreviewing(false);
        restoreFocusIfLost(() => leaveTrigger());
      }
    },
  );

  function triggerFor(userId: string | null): HTMLButtonElement | null {
    const trigger = userId === null ? undefined : manageTriggers.get(userId);
    return trigger?.isConnected ? trigger : null;
  }

  const roleHint = () => {
    const entry = roleTarget();
    if (entry === null) return "";
    return t(
      props.state.armedPromote() !== null
        ? "settings.people.role.makeAdmin.hint"
        : "settings.people.role.makeMember.hint",
      { name: entry.display_name },
    );
  };
  const removeHint = () => {
    const entry = removeTarget();
    return entry === null
      ? ""
      : t("settings.members.remove.confirm.hint", {
          name: entry.display_name,
          space: spaceName() ?? t("settings.members.thisSpace"),
        });
  };
  const removeDetail = () => {
    const impact = props.state.removeImpact();
    return impact ? impactDetail(impact, t("settings.members.remove.confirm.footnote")) : undefined;
  };
  const leaveHint = () =>
    t("settings.members.leave.confirm.hint", {
      space: spaceName() ?? t("settings.members.thisSpace"),
    });
  const leaveDetail = () => {
    const impact = props.state.leaveImpact();
    return impact ? impactDetail(impact, t("settings.members.leave.confirm.footnote")) : undefined;
  };

  return (
    <Show when={props.shown}>
      <section
        class="settings-section settings-members"
        ref={(element) => {
          sectionRoot = element;
        }}
      >
        <h2 class="settings-section__title">{t("settings.section.members")}</h2>
        <Show when={props.status === "error"}>
          <Banner
            tone="error"
            retryLabel={t("common.retry")}
            retryDisabled={props.busy || props.status === "loading"}
            onRetry={() => void props.onRefresh()}
          >
            {t("settings.read.error")}
          </Banner>
        </Show>
        <Show when={props.status === "idle" || props.status === "loading"}>
          <p class="rows__empty" role="status">
            {t("common.loading")}
          </p>
        </Show>

        <Show when={spaceName() !== null}>
          <div class="settings-group settings-members__space">
            <Show
              when={canRenameSpace() && props.state.spaceNameDraft() !== null}
              fallback={
                <div class="settings-members__name-row">
                  <div class="row__text">
                    <span class="row__meta">{t("settings.general.spaceName")}</span>
                    <span class="row__name">{spaceName()}</span>
                    <span class="row__meta">{identityLine()}</span>
                  </div>
                  <Show when={canRenameSpace()}>
                    <Button
                      variant="quiet"
                      size="sm"
                      ref={(element) => {
                        nameEdit = element;
                      }}
                      disabled={props.busy}
                      onClick={() => {
                        props.state.setSpaceNameDraft(spaceName());
                        queueMicrotask(() => nameInput?.select());
                      }}
                    >
                      {t("settings.models.edit")}
                    </Button>
                  </Show>
                </div>
              }
            >
              <form class="settings-members__name-row" onSubmit={(e) => void saveSpaceName(e)}>
                <Input
                  ref={(element) => {
                    nameInput = element;
                  }}
                  ariaLabel={t("settings.general.spaceName")}
                  name="space_name"
                  maxlength={64}
                  value={props.state.spaceNameDraft() ?? ""}
                  disabled={props.busy}
                  onInput={(event) => props.state.setSpaceNameDraft(event.currentTarget.value)}
                />
                <Button variant="ghost" disabled={props.busy} onClick={finishRename}>
                  {t("common.cancel")}
                </Button>
                <Button
                  variant="primary"
                  type="submit"
                  disabled={props.busy || !spaceNameChanged()}
                >
                  {props.busy ? t("common.working") : t("common.save")}
                </Button>
              </form>
            </Show>
          </div>
        </Show>

        <div class="settings-members__head">
          <h3 class="panel__subtitle">{t("settings.members.list")}</h3>
          <Show when={props.members.length > 0}>
            <span class="settings-members__count">{countLabel(props.members.length)}</span>
          </Show>
        </div>
        <Show when={props.members.length > 0}>
          <div class="rows">
            <For each={props.members}>
              {(entry) => {
                const items = () => menuItems(entry);
                // The handle earns its line only when it says something the
                // name does not: a username equal to the display name is noise.
                const handle = () => {
                  const values = [entry.username, entry.email].filter(
                    (value): value is string => typeof value === "string" && value.trim() !== "",
                  );
                  return values.find((value) => value !== entry.display_name) ?? null;
                };
                return (
                  <div class="row settings-member">
                    <Avatar name={entry.display_name} />
                    <span class="row__text">
                      <span class="row__name">
                        {entry.display_name}
                        <Show when={entry.local_user_id === props.account.id}>
                          <span class="row__meta"> {t("settings.people.you")}</span>
                        </Show>
                      </span>
                      <Show when={handle()}>
                        {(value) => <span class="row__meta">{value()}</span>}
                      </Show>
                    </span>
                    <span class="settings-member__role">
                      {roleLabel(
                        entry.role === "owner" || entry.role === "admin" ? entry.role : "member",
                      )}
                    </span>
                    <Show when={items().length > 0}>
                      <ActionMenu
                        label={t("settings.rowAction", {
                          action: t("settings.members.manage"),
                          name: entry.display_name,
                        })}
                        items={items()}
                        disabled={props.busy}
                        onTrigger={(trigger) => {
                          manageTriggers.set(entry.local_user_id, trigger);
                        }}
                      />
                    </Show>
                  </div>
                );
              }}
            </For>
          </div>
        </Show>
        <Show when={props.status === "ready" && props.members.length === 0}>
          <p class="rows__empty">{t("settings.people.empty")}</p>
        </Show>

        <Show when={roleTarget()}>
          <div
            class="settings-members__confirm"
            ref={(element) => {
              roleConfirm = element;
            }}
          >
            <InlineConfirm
              armed
              hiddenTrigger
              label={t("settings.people.role.makeAdmin")}
              confirmLabel={t("settings.people.role.confirm")}
              hint={roleHint()}
              tone="neutral"
              disabled={props.busy}
              onArm={() => {}}
              onCancel={() => {
                props.state.setArmedPromote(null);
                props.state.setArmedDemote(null);
              }}
              onConfirm={changeRole}
              fallback={() => triggerFor(focusBackTo)}
            />
          </div>
        </Show>
        <Show when={removeFailureTarget()}>
          {(entry) => (
            <div class="settings-members__confirm">
              <fieldset
                class="inline-confirm inline-confirm--neutral settings-members__preview-failed"
                aria-busy={removePreviewing() ? "true" : undefined}
              >
                <legend class="inline-confirm__hint" role="alert">
                  {t("settings.members.remove.preview.failed", { name: entry().display_name })}
                </legend>
                <div class="inline-confirm__actions">
                  <Button
                    ref={(element) => {
                      removeFailureCancel = element;
                    }}
                    disabled={props.busy || removePreviewing()}
                    onClick={cancelRemoveFailure}
                  >
                    {t("common.cancel")}
                  </Button>
                  <Button
                    variant="primary"
                    disabled={props.busy || removePreviewing()}
                    ariaBusy={removePreviewing() || undefined}
                    onClick={() => void retryRemove()}
                  >
                    {t("common.retry")}
                  </Button>
                </div>
              </fieldset>
            </div>
          )}
        </Show>
        <Show when={removeTarget()}>
          <div
            class="settings-members__confirm"
            ref={(element) => {
              removeConfirm = element;
            }}
          >
            <InlineConfirm
              armed
              hiddenTrigger
              label={t("settings.members.remove")}
              confirmLabel={t("settings.members.remove.confirm")}
              hint={removeHint()}
              detail={removeDetail()}
              disabled={props.busy}
              onArm={() => {}}
              onCancel={() => {
                props.state.setArmedRemove(null);
                props.state.setRemoveImpact(null);
                setRemoveGuard(null);
              }}
              onConfirm={remove}
              fallback={() => triggerFor(focusBackTo)}
            />
          </div>
        </Show>

        <Show when={props.invitationsState} keyed>
          {(state) => (
            <InvitationsSection
              embedded
              shown={props.shown && canInvite()}
              state={state}
              onHead={props.onInvitationHead}
              invitations={props.invitations ?? []}
              status={props.invitationsStatus ?? "idle"}
              busy={props.busy}
              deployment={props.deployment}
              spaceName={spaceName()}
              onRefresh={props.onRefreshInvitations ?? (async () => {})}
              onInvite={props.onInvite ?? (async () => null)}
              onRevokeInvitation={props.onRevokeInvitation ?? (async () => false)}
              onNote={props.onNote}
            />
          )}
        </Show>

        <Show when={owns() && transferTo()}>
          <div class="settings-section__block settings-members__ownership">
            <h3 class="panel__subtitle">{t("settings.members.ownership")}</h3>
            <Disclosure
              class="settings-members__transfer"
              title={t("settings.people.transfer.summary")}
              onToggle={(open) => {
                if (!open) {
                  props.state.setArmedTransfer(null);
                  setTransferGuard(null);
                }
              }}
            >
              <div class="settings-members__transfer-body">
                <label class="field" for="members-transfer-to">
                  <span class="field__label">{t("settings.people.transfer.to")}</span>
                  <Select
                    id="members-transfer-to"
                    value={transferTo()?.local_user_id ?? ""}
                    disabled={props.busy || props.state.armedTransfer() !== null}
                    onChange={(event) => setTransferChoice(event.currentTarget.value)}
                  >
                    <For each={transferable()}>
                      {(member) => (
                        <option value={member.local_user_id}>{member.display_name}</option>
                      )}
                    </For>
                  </Select>
                </label>
                <Show when={transferTo()}>
                  {(entry) => (
                    <div class="panel__foot panel__foot--end">
                      <InlineConfirm
                        armed={props.state.armedTransfer() === entry().local_user_id}
                        label={t("settings.people.transfer")}
                        confirmLabel={t("settings.people.transfer.armed", {
                          name: entry().display_name,
                        })}
                        hint={t("settings.people.transfer.hint", { name: entry().display_name })}
                        disabled={props.busy}
                        onArm={() => {
                          disarmOthers();
                          setTransferGuard({
                            userId: entry().local_user_id,
                            role: entry().role,
                            viewerRole: props.account.role,
                          });
                          props.state.setArmedTransfer(entry().local_user_id);
                        }}
                        onCancel={() => {
                          props.state.setArmedTransfer(null);
                          setTransferGuard(null);
                        }}
                        onConfirm={transfer}
                      />
                    </div>
                  )}
                </Show>
              </div>
            </Disclosure>
          </div>
        </Show>

        <Show when={props.account.role !== "owner"}>
          <div class="settings-section__block settings-members__leave">
            <Show
              when={leavePreviewFailure()}
              fallback={
                <InlineConfirm
                  armed={props.state.armedLeave()}
                  label={t("settings.members.leave")}
                  confirmLabel={t("settings.members.leave.confirm")}
                  hint={leaveHint()}
                  detail={leaveDetail()}
                  disabled={props.busy}
                  onArm={() => void armLeave()}
                  onCancel={() => {
                    props.state.setArmedLeave(false);
                    props.state.setLeaveImpact(null);
                    setLeaveGuard(null);
                  }}
                  onConfirm={leave}
                />
              }
            >
              <fieldset
                class="inline-confirm inline-confirm--neutral settings-members__preview-failed"
                aria-busy={leavePreviewing() ? "true" : undefined}
              >
                <legend class="inline-confirm__hint" role="alert">
                  {t("settings.members.leave.preview.failed")}
                </legend>
                <div class="inline-confirm__actions">
                  <Button
                    ref={(element) => {
                      leaveFailureCancel = element;
                    }}
                    disabled={props.busy || leavePreviewing()}
                    onClick={cancelLeaveFailure}
                  >
                    {t("common.cancel")}
                  </Button>
                  <Button
                    variant="primary"
                    disabled={props.busy || leavePreviewing()}
                    ariaBusy={leavePreviewing() || undefined}
                    onClick={() => void retryLeave()}
                  >
                    {t("common.retry")}
                  </Button>
                </div>
              </fieldset>
            </Show>
          </div>
        </Show>
      </section>
    </Show>
  );
}

import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import { roleLabel } from "@/shared/account";
import type {
  Account,
  CreatedSpaceInvitation,
  DepartureImpact,
  SpaceInvitation,
  SpaceMember,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import Avatar from "@/shared/ui/Avatar";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import type { SettingsReadStatus } from "../../model/store";
import type { SettingsSectionHead } from "../SettingsDialog";
import InvitationsSection from "./InvitationsSection";
import type { SectionProps } from "./SectionProps";
import type { createInvitationsSectionState, createMembersSectionState } from "./sectionState";
import "./MembersSection.css";

function impactSummary(impact: DepartureImpact): string {
  return t("settings.members.impact.summary", {
    bots: impact.owned_bots,
    sharedBots: impact.shared_bots,
    standing: impact.affected_other_standing_work,
    sharedPages: impact.shared_pages_to_archive,
    privatePages: impact.private_pages_deleted,
    groups: impact.groups_needing_successor,
  });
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
    isLocalDeployment?: boolean;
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
    invitationsState?: ReturnType<typeof createInvitationsSectionState>;
    onInvitationHead?: (head: SettingsSectionHead | null) => void;
    canManageInvitations?: boolean;
    invitations?: SpaceInvitation[];
    invitationsStatus?: SettingsReadStatus;
    onRefreshInvitations?: () => Promise<void>;
    onInvite?: (label: string, maxUses?: number) => Promise<CreatedSpaceInvitation | null>;
    onRevokeInvitation?: (invitation: string) => Promise<boolean>;
  },
) {
  const {
    armedTransfer,
    setArmedTransfer,
    armedPromote,
    setArmedPromote,
    armedDemote,
    setArmedDemote,
    armedRemove,
    setArmedRemove,
    removeImpact,
    setRemoveImpact,
    armedLeave,
    setArmedLeave,
    leaveImpact,
    setLeaveImpact,
  } = props.state;
  const owns = () => props.canManage && props.account.role === "owner";
  const ownerViewer = () => props.account.role === "owner";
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
  const roleTarget = () => member(armedPromote() ?? armedDemote() ?? "");
  const removeTarget = () => member(armedRemove() ?? "");
  const nextRole = () => (armedPromote() !== null ? "admin" : "member");
  const canChangeRole = (entry: SpaceMember) =>
    owns() && entry.role !== "owner" && entry.local_user_id !== props.account.id;
  const canRemove = (entry: SpaceMember) =>
    props.canManage &&
    entry.role !== "owner" &&
    entry.local_user_id !== props.account.id &&
    (props.account.role === "owner" || entry.role === "member");

  // The menu closes before its choice opens a confirmation. Remembering each
  // Member's own trigger lets Cancel put the keyboard back on that row, even
  // when another row's menu was the last one mounted.
  const manageTriggers = new Map<string, HTMLButtonElement>();
  let focusBackTo: string | null = null;
  let roleConfirm: HTMLElement | undefined;
  let removeConfirm: HTMLElement | undefined;
  // One token orders the asynchronous impact previews: a preview that settles
  // after the User moved on, or after the member stopped being removable, must
  // not arm a confirmation over the new state.
  let intent = 0;

  // Leaving the section cancels any impact preview still in flight: its answer
  // belongs to a roster the User is no longer looking at.
  onCleanup(() => {
    intent += 1;
  });

  function focusConfirmation(box: HTMLElement | undefined) {
    queueMicrotask(() => {
      box?.querySelector<HTMLButtonElement>(".inline-confirm__actions .btn")?.focus();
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

  function disarmOthers() {
    intent += 1;
    setArmedPromote(null);
    setArmedDemote(null);
    setArmedRemove(null);
    setRemoveImpact(null);
    setArmedTransfer(null);
    setArmedLeave(false);
    setLeaveImpact(null);
  }

  function armRole(entry: SpaceMember, role: "admin" | "member") {
    if (props.busy) return;
    props.onNote(null);
    disarmOthers();
    focusBackTo = entry.local_user_id;
    if (role === "admin") setArmedPromote(entry.local_user_id);
    else setArmedDemote(entry.local_user_id);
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
      setArmedPromote(null);
      setArmedDemote(null);
      return;
    }
    props.onNote(null);
    if (await props.onSetRole(entry.local_user_id, role)) {
      setArmedPromote(null);
      setArmedDemote(null);
      props.onNote("settings.people.role.done");
    }
  }

  async function transfer() {
    const entry = transferTo();
    if (entry === null || props.busy) return;
    if (!owns() || armedTransfer() !== entry.local_user_id) {
      setArmedTransfer(null);
      return;
    }
    props.onNote(null);
    if (await props.onTransfer(entry.local_user_id)) {
      setArmedTransfer(null);
      props.onNote("settings.people.transfer.done");
    }
  }

  async function armRemove(entry: SpaceMember) {
    if (props.busy || !canRemove(entry)) return;
    props.onNote(null);
    disarmOthers();
    const ticket = intent;
    const impact = await props.onRemoveImpact(entry.local_user_id);
    if (impact === null || ticket !== intent || !props.shown || props.busy || !canRemove(entry)) {
      return;
    }
    focusBackTo = entry.local_user_id;
    setRemoveImpact(impact);
    setArmedRemove(entry.local_user_id);
  }

  async function remove() {
    const entry = removeTarget();
    if (entry === null || props.busy) return;
    if (!canRemove(entry)) {
      setArmedRemove(null);
      setRemoveImpact(null);
      return;
    }
    props.onNote(null);
    const result = await props.onRemove(entry.local_user_id);
    if (result === false) return;
    setArmedRemove(null);
    setRemoveImpact(null);
    props.onNote(
      result === "cleanup_pending"
        ? "settings.members.remove.pending"
        : "settings.members.remove.done",
    );
  }

  async function armLeave() {
    if (props.busy || ownerViewer()) return;
    props.onNote(null);
    disarmOthers();
    const ticket = intent;
    const impact = await props.onLeaveImpact();
    if (impact === null || ticket !== intent || !props.shown || props.busy || ownerViewer()) {
      return;
    }
    setLeaveImpact(impact);
    setArmedLeave(true);
  }

  async function leave() {
    if (props.busy || !armedLeave()) return;
    if (ownerViewer()) {
      setArmedLeave(false);
      setLeaveImpact(null);
      return;
    }
    props.onNote(null);
    const result = await props.onLeave();
    if (result === false) return;
    setArmedLeave(false);
    setLeaveImpact(null);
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
      const role = roleTarget();
      const removal = removeTarget();
      return {
        invalidRole:
          (armedPromote() !== null || armedDemote() !== null) &&
          (!role || !canChangeRole(role) || role.role === nextRole()),
        invalidRemoval: armedRemove() !== null && (!removal || !canRemove(removal)),
        invalidTransfer:
          armedTransfer() !== null && (!owns() || armedTransfer() !== transferTo()?.local_user_id),
        invalidLeave: armedLeave() && ownerViewer(),
      };
    },
    (current) => {
      if (current.invalidRole) {
        setArmedPromote(null);
        setArmedDemote(null);
      }
      if (current.invalidRemoval) {
        setArmedRemove(null);
        setRemoveImpact(null);
      }
      if (current.invalidTransfer) setArmedTransfer(null);
      if (current.invalidLeave) {
        setArmedLeave(false);
        setLeaveImpact(null);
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
      armedPromote() !== null
        ? "settings.people.role.makeAdmin.hint"
        : "settings.people.role.makeMember.hint",
      { name: entry.display_name },
    );
  };
  const removeHint = () => {
    const entry = removeTarget();
    return entry === null
      ? ""
      : t("settings.members.remove.confirm.hint", { name: entry.display_name });
  };

  return (
    <Show when={props.shown}>
      <section class="settings-section settings-members">
        <h2 class="settings-section__title">{t("settings.section.members")}</h2>
        <Show when={props.status === "error"}>
          <div class="settings-error-bar">
            <p class="panel__note">{t("settings.read.error")}</p>
            <button
              class="btn btn--quiet"
              type="button"
              disabled={props.busy || props.status === "loading"}
              onClick={() => void props.onRefresh()}
            >
              {t("common.retry")}
            </button>
          </div>
        </Show>
        <Show when={props.status === "idle" || props.status === "loading"}>
          <p class="rows__empty" role="status">
            {t("common.loading")}
          </p>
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
                      <Show
                        when={
                          (entry.is_operator && !props.isLocalDeployment) || entry.has_authenticator
                        }
                      >
                        <span class="settings-member__marks">
                          <Show when={entry.is_operator && !props.isLocalDeployment}>
                            <span class="chip chip--default">{t("settings.members.operator")}</span>
                          </Show>
                          <Show when={entry.has_authenticator}>
                            <span class="row__meta">
                              <Icon name="key" size="sm" /> {t("settings.members.authenticator.on")}
                            </span>
                          </Show>
                        </span>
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
                setArmedPromote(null);
                setArmedDemote(null);
              }}
              onConfirm={changeRole}
              fallback={() => triggerFor(focusBackTo)}
            />
          </div>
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
              detail={removeImpact() ? impactSummary(removeImpact() as DepartureImpact) : undefined}
              disabled={props.busy}
              onArm={() => {}}
              onCancel={() => {
                setArmedRemove(null);
                setRemoveImpact(null);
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
              shown={props.shown && props.canManageInvitations === true}
              state={state}
              onHead={props.onInvitationHead}
              invitations={props.invitations ?? []}
              status={props.invitationsStatus ?? "idle"}
              busy={props.busy}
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
            <details
              class="settings-members__transfer"
              onToggle={(event) => {
                if (!event.currentTarget.open) setArmedTransfer(null);
              }}
            >
              <summary>{t("settings.people.transfer.summary")}</summary>
              <div class="settings-members__transfer-body">
                <label class="field">
                  <span class="field__label">{t("settings.people.transfer.to")}</span>
                  <select
                    class="input"
                    value={transferTo()?.local_user_id ?? ""}
                    disabled={props.busy || armedTransfer() !== null}
                    onChange={(event) => setTransferChoice(event.currentTarget.value)}
                  >
                    <For each={transferable()}>
                      {(member) => (
                        <option value={member.local_user_id}>{member.display_name}</option>
                      )}
                    </For>
                  </select>
                </label>
                <Show when={transferTo()}>
                  {(entry) => (
                    <div class="panel__foot panel__foot--end">
                      <InlineConfirm
                        armed={armedTransfer() === entry().local_user_id}
                        label={t("settings.people.transfer")}
                        confirmLabel={t("settings.people.transfer.armed", {
                          name: entry().display_name,
                        })}
                        hint={t("settings.people.transfer.hint", { name: entry().display_name })}
                        disabled={props.busy}
                        onArm={() => {
                          disarmOthers();
                          setArmedTransfer(entry().local_user_id);
                        }}
                        onCancel={() => setArmedTransfer(null)}
                        onConfirm={transfer}
                      />
                    </div>
                  )}
                </Show>
              </div>
            </details>
          </div>
        </Show>

        <Show when={props.account.role !== "owner"}>
          <div class="settings-section__block settings-members__leave">
            <InlineConfirm
              armed={armedLeave()}
              label={t("settings.members.leave")}
              confirmLabel={t("settings.members.leave.confirm")}
              hint={
                leaveImpact()
                  ? impactSummary(leaveImpact() as DepartureImpact)
                  : t("settings.members.leave.hint")
              }
              disabled={props.busy}
              onArm={() => void armLeave()}
              onCancel={() => {
                setArmedLeave(false);
                setLeaveImpact(null);
              }}
              onConfirm={leave}
            />
          </div>
        </Show>
      </section>
    </Show>
  );
}

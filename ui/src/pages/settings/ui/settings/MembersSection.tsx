import { createSignal, For, Show } from "solid-js";
import { roleLabel } from "@/shared/account";
import type {
  Account,
  CreatedSpaceInvitation,
  DepartureImpact,
  SpaceInvitation,
  SpaceMember,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import type { SettingsReadStatus } from "../../model/store";
import InvitationsSection from "./InvitationsSection";
import type { SectionProps } from "./SectionProps";
import type { createInvitationsSectionState, createMembersSectionState } from "./sectionState";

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
    onAuthenticatorReset: (user: string) => Promise<boolean>;
    onRemoveImpact: (user: string) => Promise<DepartureImpact | null>;
    onRemove: (user: string) => Promise<"removed" | "cleanup_pending" | false>;
    onLeaveImpact: () => Promise<DepartureImpact | null>;
    onLeave: () => Promise<"left" | "cleanup_pending" | false>;
    onLeaveSpace: (outcome: "left" | "cleanup_pending") => void;
    invitationsState?: ReturnType<typeof createInvitationsSectionState>;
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
    armedAuthenticatorReset,
    setArmedAuthenticatorReset,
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
  // The new Owner the footer's transfer chooses. No choice yet means the first
  // eligible Member, so the control always names someone.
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
  const self = () => props.members.find((member) => member.local_user_id === props.account.id);
  const viewerOperator = () => self()?.is_operator === true;
  const canRemove = (member: SpaceMember) =>
    props.canManage &&
    member.role !== "owner" &&
    member.local_user_id !== props.account.id &&
    (props.account.role === "owner" || member.role === "member");

  async function changeRole(member: SpaceMember, role: "admin" | "member") {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onSetRole(member.local_user_id, role))
      props.onNote("settings.people.role.done");
  }

  async function transfer(member: SpaceMember) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onTransfer(member.local_user_id)) {
      setArmedTransfer(null);
      props.onNote("settings.people.transfer.done");
    }
  }

  async function resetAuthenticator(member: SpaceMember) {
    if (props.busy || !viewerOperator() || member.local_user_id === props.account.id) return;
    props.onNote(null);
    if (await props.onAuthenticatorReset(member.local_user_id)) {
      setArmedAuthenticatorReset(null);
      props.onNote("settings.members.authenticator.reset.done");
    }
  }

  async function armRemove(member: SpaceMember) {
    if (props.busy || !canRemove(member)) return;
    props.onNote(null);
    setArmedAuthenticatorReset(null);
    setArmedTransfer(null);
    const impact = await props.onRemoveImpact(member.local_user_id);
    if (impact === null) return;
    setRemoveImpact(impact);
    setArmedRemove(member.local_user_id);
  }

  async function remove(member: SpaceMember) {
    if (props.busy || armedRemove() !== member.local_user_id) return;
    props.onNote(null);
    const result = await props.onRemove(member.local_user_id);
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
    if (props.busy || props.account.role === "owner") return;
    props.onNote(null);
    const impact = await props.onLeaveImpact();
    if (impact === null) return;
    setLeaveImpact(impact);
    setArmedLeave(true);
  }

  async function leave() {
    if (props.busy || !armedLeave()) return;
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

  return (
    <Show when={props.shown}>
      <section class="settings-section">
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
        <Show when={props.members.length > 0}>
          <div class="rows">
            <For each={props.members}>
              {(member) => (
                <div class="row">
                  <span class="row__text">
                    <span class="row__name">
                      {member.display_name}
                      <Show when={member.local_user_id === props.account.id}>
                        <span class="row__meta"> {t("settings.people.you")}</span>
                      </Show>
                    </span>
                    <span class="row__meta">{member.username ?? member.email ?? ""}</span>
                    <span class="row__meta">
                      {roleLabel(
                        member.role === "owner" || member.role === "admin" ? member.role : "member",
                      )}
                    </span>
                    <Show when={member.is_operator && !props.isLocalDeployment}>
                      <span class="chip chip--default">{t("settings.members.operator")}</span>
                    </Show>
                    <Show when={member.has_authenticator}>
                      <span class="row__meta">
                        <Icon name="key" size="sm" /> {t("settings.members.authenticator.on")}
                      </span>
                    </Show>
                  </span>
                  <Show
                    when={
                      owns() && member.role !== "owner" && member.local_user_id !== props.account.id
                    }
                  >
                    <button
                      class="btn btn--quiet"
                      type="button"
                      disabled={props.busy}
                      onClick={() =>
                        void changeRole(member, member.role === "admin" ? "member" : "admin")
                      }
                    >
                      {member.role === "admin"
                        ? t("settings.people.role.makeMember")
                        : t("settings.people.role.makeAdmin")}
                    </button>
                  </Show>
                  <Show when={canRemove(member)}>
                    <InlineConfirm
                      armed={armedRemove() === member.local_user_id}
                      label={t("settings.members.remove")}
                      ariaLabel={t("settings.rowAction", {
                        action: t("settings.members.remove"),
                        name: member.display_name,
                      })}
                      confirmLabel={t("settings.members.remove.confirm")}
                      hint={
                        removeImpact()
                          ? impactSummary(removeImpact() as DepartureImpact)
                          : t("settings.members.remove.hint")
                      }
                      disabled={props.busy}
                      onArm={() => void armRemove(member)}
                      onCancel={() => {
                        setArmedRemove(null);
                        setRemoveImpact(null);
                      }}
                      onConfirm={() => remove(member)}
                    />
                  </Show>
                  <Show
                    when={
                      viewerOperator() &&
                      member.has_authenticator &&
                      member.local_user_id !== props.account.id
                    }
                  >
                    <InlineConfirm
                      armed={armedAuthenticatorReset() === member.local_user_id}
                      label={t("settings.members.authenticator.reset")}
                      confirmLabel={t("settings.members.authenticator.reset.armed")}
                      hint={t("settings.members.authenticator.reset.hint", {
                        name: member.display_name,
                      })}
                      disabled={props.busy}
                      onArm={() => {
                        setArmedRemove(null);
                        setArmedTransfer(null);
                        setArmedAuthenticatorReset(member.local_user_id);
                      }}
                      onCancel={() => setArmedAuthenticatorReset(null)}
                      onConfirm={() => resetAuthenticator(member)}
                    />
                  </Show>
                </div>
              )}
            </For>
          </div>
        </Show>
        <Show when={props.status === "ready" && props.members.length === 0}>
          <p class="rows__empty">{t("settings.people.empty")}</p>
        </Show>
        <Show when={owns() && transferTo()}>
          <div class="panel__foot panel__foot--end settings-members__transfer">
            <label class="field">
              <span class="field__label">{t("settings.people.transfer")}</span>
              <select
                class="input"
                value={transferTo()?.local_user_id ?? ""}
                disabled={props.busy || armedTransfer() !== null}
                onChange={(event) => setTransferChoice(event.currentTarget.value)}
              >
                <For each={transferable()}>
                  {(member) => <option value={member.local_user_id}>{member.display_name}</option>}
                </For>
              </select>
            </label>
            <Show when={transferTo()}>
              {(member) => (
                <InlineConfirm
                  armed={armedTransfer() === member().local_user_id}
                  label={t("settings.people.transfer")}
                  confirmLabel={t("settings.people.transfer.armed", {
                    name: member().display_name,
                  })}
                  hint={t("settings.people.transfer.hint", { name: member().display_name })}
                  disabled={props.busy}
                  onArm={() => setArmedTransfer(member().local_user_id)}
                  onCancel={() => setArmedTransfer(null)}
                  onConfirm={() => transfer(member())}
                />
              )}
            </Show>
          </div>
        </Show>
        <Show when={props.account.role !== "owner"}>
          <div class="panel__foot panel__foot--end">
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
        <Show when={props.invitationsState}>
          <InvitationsSection
            embedded
            shown={props.shown && props.canManageInvitations === true}
            state={props.invitationsState!}
            invitations={props.invitations ?? []}
            status={props.invitationsStatus ?? "idle"}
            busy={props.busy}
            onRefresh={props.onRefreshInvitations ?? (async () => {})}
            onInvite={props.onInvite ?? (async () => null)}
            onRevokeInvitation={props.onRevokeInvitation ?? (async () => false)}
            onNote={props.onNote}
          />
        </Show>
      </section>
    </Show>
  );
}

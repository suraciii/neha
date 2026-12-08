import { createSignal, For, Show } from "solid-js";
import type { Account, User } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import type { DepartureImpact, DirectoryMember, SettingsReadStatus } from "../../model/store";
import { roleLabel } from "./labels";
import type { SectionProps } from "./SectionProps";
import type { createMembersSectionState } from "./sectionState";

/** One Member as the section lists them, whichever deployment answered. */
interface MemberRow {
  id: string;
  name: string;
  role: "owner" | "admin" | "member";
  authenticator: boolean;
  email?: string;
  isOwner: boolean;
  isOperator: boolean;
}

// The counts a removal preview names, in the order the directory reports them.
const IMPACT_FIELDS = [
  { key: "owned_bots", label: "host.departure_impact.owned_bots" },
  { key: "shared_bots", label: "host.departure_impact.shared_bots" },
  {
    key: "affected_other_standing_work",
    label: "host.departure_impact.affected_other_standing_work",
  },
  {
    key: "shared_pages_to_archive",
    label: "host.departure_impact.shared_pages_to_archive",
  },
  { key: "private_pages_deleted", label: "host.departure_impact.private_pages_deleted" },
  { key: "groups_needing_successor", label: "host.departure_impact.groups_needing_successor" },
] as const;

function hasImpact(impact: DepartureImpact): boolean {
  return IMPACT_FIELDS.some(({ key }) => impact[key] > 0);
}

export default function MembersSection(
  props: SectionProps & {
    state: ReturnType<typeof createMembersSectionState>;
    account: Account;
    users: User[];
    directoryMembers: DirectoryMember[];
    status: SettingsReadStatus;
    hosted: boolean | null;
    canManage: boolean;
    busy: boolean;
    onRefresh: () => Promise<void>;
    onSetRole: (user: string, role: "admin" | "member") => Promise<boolean>;
    onTransfer: (user: string) => Promise<boolean>;
    onAuthenticatorReset: (user: string) => Promise<boolean>;
    /** The directory is finishing a removed Member's cleanup in the background. */
    managePending: boolean;
    onMemberRemoveImpact: (user: string) => Promise<DepartureImpact | null>;
    onMemberRemove: (user: string) => Promise<boolean>;
  },
) {
  const {
    armedTransfer,
    setArmedTransfer,
    armedAuthenticatorReset,
    setArmedAuthenticatorReset,
    armedMemberRemove,
    setArmedMemberRemove,
  } = props.state;
  // The member a Hosted removal preview is loading for, and the preview it
  // answered. One removal is armed at a time.
  const [impact, setImpact] = createSignal<DepartureImpact | null>(null);
  const [impactLoading, setImpactLoading] = createSignal(false);
  const [impactFailed, setImpactFailed] = createSignal(false);
  const [removing, setRemoving] = createSignal<string | null>(null);
  // The new Owner the footer's transfer chooses. No choice yet means the first
  // eligible Member, so the control always names someone.
  const [transferChoice, setTransferChoice] = createSignal<string | null>(null);
  let impactRequest = 0;

  // The same list in two shapes: a Local Space reads its Record's Users, and a
  // Hosted Space reads its Control Plane directory, which also carries sign-in
  // identity, Operator authority, and the Account's Authenticator state.
  const rows = (): MemberRow[] => {
    if (props.hosted === true) {
      return props.directoryMembers.map((member) => ({
        id: member.local_user_id,
        name: member.display_name,
        role: member.role,
        authenticator: member.has_authenticator,
        email: member.email ?? undefined,
        isOwner: member.is_owner,
        isOperator: member.is_operator,
      }));
    }
    return props.users.map((user) => ({
      id: user.id,
      name: user.display_name,
      role: user.role,
      authenticator: user.authenticator,
      isOwner: user.role === "owner",
      isOperator: false,
    }));
  };
  // Only the Space Owner changes a role or transfers the Space. A Hosted
  // roster follows the same Record as a Local one.
  const owns = () => props.canManage && props.account.role === "owner";
  // Only a Deployment Operator resets another Account's Authenticator. The
  // reader's own directory row says whether they are one.
  const viewerIsOperator = () =>
    props.hosted !== true ||
    props.directoryMembers.some(
      (member) => member.local_user_id === props.account.id && member.is_operator,
    );
  // A transfer needs another Member to receive the Space: the Owner never
  // transfers to themselves.
  const transferable = () => rows().filter((row) => !row.isOwner && row.id !== props.account.id);
  const transferTo = () => {
    const eligible = transferable();
    return eligible.find((row) => row.id === transferChoice()) ?? eligible[0] ?? null;
  };
  // A removal targets a non-Owner Member. An Admin may remove only a Member,
  // while the Space Owner may remove an Admin too.
  const removable = (row: MemberRow) =>
    props.hosted === true &&
    props.canManage &&
    !row.isOwner &&
    row.id !== props.account.id &&
    (owns() || row.role === "member");
  // The reset is for another User's Authenticator; a User's own is changed in
  // Account with a code. Hosted Accounts hold theirs in the Control Plane, so
  // only an Operator's reset reaches it.
  const resettable = (row: MemberRow) =>
    row.id !== props.account.id &&
    row.authenticator &&
    (props.hosted === true ? viewerIsOperator() : props.canManage);

  async function changeRole(row: MemberRow) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onSetRole(row.id, row.role === "admin" ? "member" : "admin")) {
      props.onNote("settings.people.role.done");
    }
  }

  async function transfer(row: MemberRow) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onTransfer(row.id)) {
      setArmedTransfer(null);
      props.onNote("settings.people.transfer.done");
    }
  }

  async function resetAuthenticator(row: MemberRow) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onAuthenticatorReset(row.id)) {
      setArmedAuthenticatorReset(null);
      props.onNote("settings.members.authenticator.reset.done");
    }
  }

  function cancelRemove() {
    if (removing() !== null) return;
    impactRequest += 1;
    setImpact(null);
    setImpactLoading(false);
    setImpactFailed(false);
    setArmedMemberRemove(null);
  }

  async function loadImpact(row: MemberRow) {
    const request = ++impactRequest;
    setImpact(null);
    setImpactLoading(true);
    setImpactFailed(false);
    const answer = await props.onMemberRemoveImpact(row.id);
    if (request !== impactRequest) return;
    setImpact(answer);
    setImpactFailed(answer === null);
    setImpactLoading(false);
  }

  function armRemove(row: MemberRow) {
    if (props.busy) return;
    props.onNote(null);
    setArmedMemberRemove(row.id);
    void loadImpact(row);
  }

  async function remove(row: MemberRow) {
    if (props.busy || removing() !== null) return;
    setRemoving(row.id);
    props.onNote(null);
    try {
      if (await props.onMemberRemove(row.id)) {
        impactRequest += 1;
        setImpact(null);
        setArmedMemberRemove(null);
        if (props.managePending) props.onNote("settings.members.remove.pending");
      }
    } finally {
      setRemoving(null);
    }
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.members")}</h2>
        <Show when={props.status === "error"}>
          <div class="panel__foot panel__foot--end">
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
        <Show when={rows().length > 0}>
          <div class="rows">
            <For each={rows()}>
              {(row) => (
                <div class="row">
                  <span class="row__text">
                    <span class="row__name">
                      {row.name}
                      <Show when={row.id === props.account.id}>
                        <span class="row__meta"> {t("settings.people.you")}</span>
                      </Show>
                    </span>
                    <span class="row__meta">{roleLabel(row.role)}</span>
                    <span class="row__meta">
                      <Icon name="key" size="sm" /> {t("settings.account.authenticator.title")} ·{" "}
                      {row.authenticator
                        ? t("settings.account.authenticator.on")
                        : t("settings.account.authenticator.off")}
                    </span>
                    <Show when={row.email}>
                      {(email) => <span class="row__meta">{email()}</span>}
                    </Show>
                  </span>
                  <div class="row__actions">
                    {/* The Space Owner's role changes only by transfer, and a
                        User never changes its own: both controls stay off the
                        Owner's row and the reader's own. */}
                    <Show when={owns() && !row.isOwner && row.id !== props.account.id}>
                      <button
                        class="btn btn--quiet"
                        type="button"
                        disabled={props.busy}
                        onClick={() => void changeRole(row)}
                      >
                        {row.role === "admin"
                          ? t("settings.people.role.makeMember")
                          : t("settings.people.role.makeAdmin")}
                      </button>
                    </Show>
                    <Show when={resettable(row)}>
                      <InlineConfirm
                        armed={armedAuthenticatorReset() === row.id}
                        label={t("settings.members.authenticator.reset")}
                        confirmLabel={t("settings.members.authenticator.reset.armed")}
                        hint={t("settings.members.authenticator.reset.hint", { name: row.name })}
                        disabled={props.busy}
                        onArm={() => setArmedAuthenticatorReset(row.id)}
                        onCancel={() => setArmedAuthenticatorReset(null)}
                        onConfirm={() => resetAuthenticator(row)}
                      />
                    </Show>
                    <Show when={removable(row)}>
                      <InlineConfirm
                        armed={armedMemberRemove() === row.id}
                        label={t("host.space_members.remove")}
                        ariaLabel={t("settings.rowAction", {
                          action: t("host.space_members.remove"),
                          name: row.name,
                        })}
                        confirmLabel={t("host.space_members.remove_confirm")}
                        hint={t("settings.members.remove.hint")}
                        disabled={props.busy || removing() !== null}
                        onArm={() => armRemove(row)}
                        onCancel={cancelRemove}
                        onConfirm={() => remove(row)}
                      />
                    </Show>
                  </div>
                  <Show when={armedMemberRemove() === row.id}>
                    <div class="settings-members__impact">
                      <Show when={impactLoading()}>
                        <p class="panel__note" role="status">
                          {t("host.departure_impact.loading")}
                        </p>
                      </Show>
                      <Show when={!impactLoading() && impactFailed()}>
                        <div class="panel__foot panel__foot--end">
                          <p class="panel__note" role="alert">
                            {t("host.departure_impact.unavailable")}
                          </p>
                          <button
                            class="btn btn--quiet"
                            type="button"
                            onClick={() => void loadImpact(row)}
                          >
                            {t("common.retry")}
                          </button>
                        </div>
                      </Show>
                      <Show when={!impactLoading() && !impactFailed() && impact()}>
                        {(known) => (
                          <div role="status">
                            <Show
                              when={hasImpact(known())}
                              fallback={
                                <p class="panel__note">{t("host.departure_impact.empty")}</p>
                              }
                            >
                              <For each={IMPACT_FIELDS.filter(({ key }) => known()[key] > 0)}>
                                {(field) => (
                                  <p class="panel__note">
                                    {t(field.label as MessageKey, { count: known()[field.key] })}
                                  </p>
                                )}
                              </For>
                            </Show>
                          </div>
                        )}
                      </Show>
                    </div>
                  </Show>
                </div>
              )}
            </For>
          </div>
        </Show>
        <Show when={props.status === "ready" && rows().length === 0}>
          <p class="rows__empty">{t("settings.people.empty")}</p>
        </Show>
        <Show when={owns() && transferTo() !== null}>
          <div class="panel__foot panel__foot--end settings-members__transfer">
            <label class="field">
              <span class="field__label">{t("settings.people.transfer")}</span>
              <select
                class="input"
                value={transferTo()?.id ?? ""}
                disabled={props.busy || armedTransfer() !== null}
                onChange={(event) => setTransferChoice(event.currentTarget.value)}
              >
                <For each={transferable()}>
                  {(row) => <option value={row.id}>{row.name}</option>}
                </For>
              </select>
            </label>
            <Show when={transferTo()}>
              {(row) => (
                <InlineConfirm
                  armed={armedTransfer() === row().id}
                  label={t("settings.people.transfer")}
                  confirmLabel={t("settings.people.transfer.armed", { name: row().name })}
                  hint={t("settings.people.transfer.hint", { name: row().name })}
                  disabled={props.busy}
                  onArm={() => setArmedTransfer(row().id)}
                  onCancel={() => setArmedTransfer(null)}
                  onConfirm={() => transfer(row())}
                />
              )}
            </Show>
          </div>
        </Show>
      </section>
    </Show>
  );
}
